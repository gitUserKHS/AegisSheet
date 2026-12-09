//! What the window shows and edits, without any Win32: the active sheet, the selection, the
//! scroll position, row and column geometry (heights, hidden and filtered rows, merged cells),
//! edits with undo/redo (cell edits are recorded as `User` commits; formatting and structural
//! changes are undone from snapshots), the clipboard as tab-separated text, fill, find and
//! replace, sorting, pivot summaries, charts and the status-bar totals. Unit tests run on every OS.

use aegis_core::formula::rewrite::translate;
use aegis_core::history::{AuditMeta, CellChange, RawCellState, ENCRYPTED_TEXT};
use aegis_core::present::{Area, AutoFilter, CellStyle, Chart, ChartKind, CondRule, DataBar, HAlign, Look, Validation, ValidationKind};
use aegis_core::sql::{SqlOptions, SqlResult};
use aegis_core::structure::Layout;
use aegis_core::tidy::TidyResult;
use aegis_core::value::parse_input;
use aegis_core::{CellCoord, Decimal128, Sheet, Value, Workbook, LOCKED_TEXT};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

pub const MAX_ROWS: u64 = 1_048_576;
pub const MAX_COLS: u32 = 16_384;
/// Default row height and the width of columns without a schema, in device-independent pixels at 100%
pub const ROW_H: f32 = 25.0;
pub const DEFAULT_COL_W: f32 = 110.0;
const UNDO_LIMIT: usize = 200;
/// Most cells one formatting command touches.
const FORMAT_LIMIT: u64 = 2_000_000;

/// A change of the presentation made together with cell edits.
type LookFn<'a> = &'a dyn Fn(&mut Look) -> Result<(), String>;

/// A rectangle of cells, corners included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub r0: u64,
    pub c0: u32,
    pub r1: u64,
    pub c1: u32,
}

impl Rect {
    pub fn of(a: CellCoord, b: CellCoord) -> Rect {
        Rect { r0: a.row.min(b.row), c0: a.col.min(b.col), r1: a.row.max(b.row), c1: a.col.max(b.col) }
    }

    pub fn contains(&self, at: CellCoord) -> bool {
        (self.r0..=self.r1).contains(&at.row) && (self.c0..=self.c1).contains(&at.col)
    }

    pub fn rows(&self) -> u64 {
        self.r1 - self.r0 + 1
    }

    pub fn cols(&self) -> u32 {
        self.c1 - self.c0 + 1
    }

    pub fn cell_count(&self) -> u64 {
        self.rows() * self.cols() as u64
    }

    pub fn label(&self) -> String {
        let a = CellCoord::new(self.r0, self.c0).to_a1();
        if self.cell_count() == 1 {
            a
        } else {
            format!("{a}:{}", CellCoord::new(self.r1, self.c1).to_a1())
        }
    }

    pub fn area(&self) -> Area {
        Area { r0: self.r0, c0: self.c0, r1: self.r1, c1: self.c1 }
    }

    pub fn from_area(a: Area) -> Rect {
        Rect { r0: a.r0, c0: a.c0, r1: a.r1, c1: a.c1 }
    }

    fn cells(&self) -> impl Iterator<Item = CellCoord> + '_ {
        (self.r0..=self.r1).flat_map(move |r| (self.c0..=self.c1).map(move |c| CellCoord::new(r, c)))
    }
}

/// How a value sits in its cell, as in Excel: numbers right, logical values and errors centred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Aggregation of a pivot summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PivotOp {
    Sum,
    Count,
    Average,
}

/// One undoable step. Cell edits are replayed through the workbook (and recorded as commits);
/// formatting restores the sheet's presentation; structural edits restore a full snapshot.
#[derive(Clone, Debug)]
struct Step {
    label: String,
    sheet: String,
    cells: Vec<(CellCoord, String, String)>,
    look: Option<Box<(Look, Look)>>,
    layout: Option<Box<(Layout, Layout)>>,
    sel: Option<Rect>,
}

#[derive(Clone, Copy, Debug, Default)]
struct SheetPos {
    anchor: CellCoord,
    corner: CellCoord,
    cursor: CellCoord,
    top: u64,
    left: u32,
}

/// What the last copy put on the clipboard: its text, the inputs and styles behind it and where
/// it came from (formulas are moved by the distance to where they are pasted).
#[derive(Clone, Debug)]
struct Clip {
    text: String,
    inputs: Vec<Vec<String>>,
    styles: Vec<Vec<Option<CellStyle>>>,
    origin: CellCoord,
}

pub struct View {
    pub wb: Workbook,
    pub sheet: usize,
    /// The selection runs from `anchor` to `corner`; `cursor` is the active cell inside it
    pub anchor: CellCoord,
    pub corner: CellCoord,
    pub cursor: CellCoord,
    /// The cell the last move went to: scrolling keeps it on screen
    focus: CellCoord,
    /// First row and column of the scrolling pane (frozen rows and columns always show)
    pub top: u64,
    pub left: u32,
    pub zoom: f32,
    pub path: Option<PathBuf>,
    pub modified: bool,
    /// Author written into the commits of edits made here
    pub author: String,
    undo: Vec<Step>,
    redo: Vec<Step>,
    clip: Option<Clip>,
    positions: HashMap<String, SheetPos>,
    /// Rows the AutoFilter of the active sheet hides
    filtered: BTreeSet<u64>,
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        v if v.is_numeric() => v.as_f64().is_some_and(|x| x != 0.0),
        _ => false,
    }
}

impl View {
    pub fn new(wb: Workbook) -> View {
        let author = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "user".into());
        let mut wb = wb;
        if wb.sheets().is_empty() {
            let _ = wb.add_sheet("Sheet1");
        }
        let mut v = View {
            wb,
            sheet: 0,
            anchor: CellCoord::default(),
            corner: CellCoord::default(),
            cursor: CellCoord::default(),
            focus: CellCoord::default(),
            top: 0,
            left: 0,
            zoom: 1.0,
            path: None,
            modified: false,
            author,
            undo: Vec::new(),
            redo: Vec::new(),
            clip: None,
            positions: HashMap::new(),
            filtered: BTreeSet::new(),
        };
        v.refilter();
        v
    }

    pub fn sheet(&self) -> &Sheet {
        &self.wb.sheets()[self.sheet.min(self.wb.sheets().len() - 1)]
    }

    pub fn sheet_name(&self) -> String {
        self.sheet().name.clone()
    }

    pub fn look(&self) -> &Look {
        &self.sheet().look
    }

    pub fn select_sheet(&mut self, i: usize) {
        if i >= self.wb.sheets().len() || i == self.sheet {
            return;
        }
        if self.sheet < self.wb.sheets().len() {
            let here = SheetPos { anchor: self.anchor, corner: self.corner, cursor: self.cursor, top: self.top, left: self.left };
            self.positions.insert(self.sheet_name(), here);
        }
        self.sheet = i;
        let p = self.positions.get(&self.sheet_name()).copied().unwrap_or_default();
        (self.anchor, self.corner, self.cursor, self.top, self.left) = (p.anchor, p.corner, p.cursor, p.top, p.left);
        self.focus = self.cursor;
        self.refilter();
    }

    /// Adds "SheetN" after the last sheet and shows it.
    pub fn add_sheet(&mut self) -> Result<String, String> {
        let mut n = self.wb.sheets().len() + 1;
        while self.wb.sheet(&format!("Sheet{n}")).is_some() {
            n += 1;
        }
        let name = format!("Sheet{n}");
        self.change_layout(&format!("Insert sheet {name}"), |wb| wb.add_sheet(&name).map(|_| ()))?;
        if let Some(i) = self.wb.sheet_index(&name) {
            self.select_sheet(i);
        }
        Ok(name)
    }

    pub fn rename_sheet(&mut self, i: usize, name: &str) -> Result<(), String> {
        let old = self.wb.sheets().get(i).map(|s| s.name.clone()).ok_or("No such sheet")?;
        self.change_layout(&format!("Rename sheet {old}"), |wb| wb.rename_sheet(&old, name))?;
        if let Some(p) = self.positions.remove(&old) {
            self.positions.insert(name.trim().to_string(), p);
        }
        Ok(())
    }

    pub fn delete_sheet(&mut self, i: usize) -> Result<(), String> {
        let name = self.wb.sheets().get(i).map(|s| s.name.clone()).ok_or("No such sheet")?;
        self.change_layout(&format!("Delete sheet {name}"), |wb| wb.delete_sheet(&name))?;
        self.sheet = self.sheet.min(self.wb.sheets().len() - 1);
        let keep = self.sheet;
        self.sheet = usize::MAX;
        self.select_sheet(keep);
        Ok(())
    }

    pub fn move_sheet(&mut self, from: usize, to: usize) -> Result<(), String> {
        self.change_layout("Move sheet", |wb| wb.move_sheet(from, to))?;
        self.sheet = to;
        self.refilter();
        Ok(())
    }

    // ---- selection and navigation ------------------------------------------------------------

    /// The selection, grown to cover every merged block it touches.
    pub fn selection(&self) -> Rect {
        let mut r = Rect::of(self.anchor, self.corner);
        let merges = &self.look().merges;
        if merges.is_empty() || r.cell_count() > 4_000_000 {
            return r;
        }
        for _ in 0..4 {
            let mut grown = r;
            for m in merges.iter().filter(|m| m.overlaps(&r.area())) {
                grown = Rect { r0: grown.r0.min(m.r0), c0: grown.c0.min(m.c0), r1: grown.r1.max(m.r1), c1: grown.c1.max(m.c1) };
            }
            if grown == r {
                break;
            }
            r = grown;
        }
        r
    }

    /// The merged block a cell belongs to.
    pub fn merge_at(&self, at: CellCoord) -> Option<Area> {
        self.look().merge_at(at)
    }

    /// Moves the active cell (`extend`: moves the far corner of the selection instead).
    pub fn set_cursor(&mut self, at: CellCoord, extend: bool) {
        let mut at = CellCoord::new(at.row.min(MAX_ROWS - 1), at.col.min(MAX_COLS - 1));
        if !extend {
            if let Some(m) = self.merge_at(at) {
                at = m.start();
            }
        }
        self.corner = at;
        self.focus = at;
        if !extend {
            self.anchor = at;
            self.cursor = at;
        }
    }

    /// Selects a rectangle with the active cell at `from`.
    pub fn select(&mut self, from: CellCoord, to: CellCoord) {
        self.set_cursor(from, false);
        self.set_cursor(to, true);
        self.focus = from;
    }

    pub fn select_all(&mut self) {
        self.select(CellCoord::new(0, 0), CellCoord::new(MAX_ROWS - 1, MAX_COLS - 1));
    }

    fn base(&self, extend: bool) -> CellCoord {
        if extend {
            self.corner
        } else {
            self.cursor
        }
    }

    pub fn row_hidden(&self, r: u64) -> bool {
        self.look().hidden_rows.contains(&r) || self.filtered.contains(&r)
    }

    pub fn col_hidden(&self, c: u32) -> bool {
        self.look().hidden_cols.contains(&c)
    }

    pub fn move_by(&mut self, dr: i64, dc: i64, extend: bool) {
        let mut b = self.base(extend);
        if !extend {
            if let Some(m) = self.merge_at(b) {
                b = CellCoord::new(if dr > 0 { m.r1 } else { m.r0 }, if dc > 0 { m.c1 } else { m.c0 });
            }
        }
        let mut row = (b.row as i64 + dr).clamp(0, MAX_ROWS as i64 - 1) as u64;
        let mut col = (b.col as i64 + dc).clamp(0, MAX_COLS as i64 - 1) as u32;
        // step over hidden rows and columns
        for _ in 0..100_000 {
            if dr != 0 && self.row_hidden(row) {
                let n = row as i64 + dr.signum();
                if n < 0 || n >= MAX_ROWS as i64 {
                    break;
                }
                row = n as u64;
            } else if dc != 0 && self.col_hidden(col) {
                let n = col as i64 + dc.signum();
                if n < 0 || n >= MAX_COLS as i64 {
                    break;
                }
                col = n as u32;
            } else {
                break;
            }
        }
        self.set_cursor(CellCoord::new(row, col), extend);
    }

    /// Enter / Tab inside a multi-cell selection walk through it without losing it.
    pub fn step_within(&mut self, dr: i64, dc: i64) {
        let sel = self.selection();
        if sel.cell_count() == 1 || self.merge_at(self.cursor).is_some_and(|m| Rect::from_area(m) == sel) {
            self.move_by(dr, dc, false);
            return;
        }
        let (mut r, mut c) = (self.cursor.row as i64 + dr, self.cursor.col as i64 + dc);
        if c > sel.c1 as i64 {
            (c, r) = (sel.c0 as i64, r + 1);
        } else if c < sel.c0 as i64 {
            (c, r) = (sel.c1 as i64, r - 1);
        }
        if r > sel.r1 as i64 {
            (r, c) = (sel.r0 as i64, if dr > 0 { c + 1 } else { c });
        } else if r < sel.r0 as i64 {
            (r, c) = (sel.r1 as i64, if dr < 0 { c - 1 } else { c });
        }
        if c > sel.c1 as i64 {
            c = sel.c0 as i64;
        } else if c < sel.c0 as i64 {
            c = sel.c1 as i64;
        }
        self.cursor = CellCoord::new(r as u64, c as u32);
        self.focus = self.cursor;
    }

    fn filled(&self, at: CellCoord) -> bool {
        let s = self.sheet();
        s.cell(at).is_some() || s.blob(at).is_some() || !s.value(at).is_empty()
    }

    /// Ctrl+Arrow: to the edge of the current block of data, or to the next filled cell.
    pub fn jump(&mut self, dr: i64, dc: i64, extend: bool) {
        let (rows, cols) = self.sheet().used_size();
        let step = |p: CellCoord| -> Option<CellCoord> {
            let r = p.row as i64 + dr;
            let c = p.col as i64 + dc;
            (r >= 0 && c >= 0 && (r as u64) < MAX_ROWS && (c as u32) < MAX_COLS).then(|| CellCoord::new(r as u64, c as u32))
        };
        let beyond = |p: CellCoord| (dr > 0 && p.row >= rows) || (dc > 0 && p.col >= cols);
        let mut p = self.base(extend);
        let Some(next) = step(p) else { return };
        if self.filled(p) && self.filled(next) {
            while let Some(n) = step(p) {
                if !self.filled(n) {
                    break;
                }
                p = n;
            }
        } else {
            p = next;
            while !self.filled(p) {
                if beyond(p) {
                    p = CellCoord::new(if dr > 0 { MAX_ROWS - 1 } else { p.row }, if dc > 0 { MAX_COLS - 1 } else { p.col });
                    break;
                }
                match step(p) {
                    Some(n) => p = n,
                    None => break,
                }
            }
        }
        self.set_cursor(p, extend);
    }

    /// Ctrl+End: the last used cell.
    pub fn last_cell(&self) -> CellCoord {
        let (r, c) = self.sheet().used_size();
        CellCoord::new(r.saturating_sub(1), c.saturating_sub(1))
    }

    /// The block of data around the active cell (what a single-cell sort, filter or chart uses).
    pub fn current_region(&self) -> Rect {
        let sel = self.selection();
        if sel.cell_count() > 1 {
            return self.clip_rect(sel);
        }
        let mut r = Rect::of(self.cursor, self.cursor);
        let filled_row = |row: u64, c0: u32, c1: u32| (c0..=c1).any(|c| self.filled(CellCoord::new(row, c)));
        let filled_col = |col: u32, r0: u64, r1: u64| (r0..=r1.min(r0 + 100_000)).any(|row| self.filled(CellCoord::new(row, col)));
        for _ in 0..10_000 {
            let mut grown = r;
            if grown.r0 > 0 && filled_row(grown.r0 - 1, grown.c0.saturating_sub(1), grown.c1 + 1) {
                grown.r0 -= 1;
            }
            if grown.r1 + 1 < MAX_ROWS && filled_row(grown.r1 + 1, grown.c0.saturating_sub(1), grown.c1 + 1) {
                grown.r1 += 1;
            }
            if grown.c0 > 0 && filled_col(grown.c0 - 1, grown.r0, grown.r1) {
                grown.c0 -= 1;
            }
            if grown.c1 + 1 < MAX_COLS && filled_col(grown.c1 + 1, grown.r0, grown.r1) {
                grown.c1 += 1;
            }
            if grown == r {
                break;
            }
            r = grown;
        }
        r
    }

    // ---- geometry (device-independent pixels, zoom applied) ----------------------------------

    pub fn col_w(&self, c: u32) -> f32 {
        if self.col_hidden(c) {
            return 0.0;
        }
        self.sheet().columns.get(c as usize).map_or(DEFAULT_COL_W, |s| s.width_px.clamp(8, 2000) as f32) * self.zoom
    }

    pub fn set_col_w(&mut self, c: u32, w: f32) {
        let px = (w / self.zoom).round().clamp(8.0, 2000.0) as u32;
        let name = self.sheet_name();
        if let Some(sh) = self.wb.sheet_mut(&name) {
            sh.column_mut(c).width_px = px;
            self.modified = true;
        }
    }

    /// Height of a row (0 when hidden or filtered out).
    pub fn row_h(&self, r: u64) -> f32 {
        if self.row_hidden(r) {
            return 0.0;
        }
        self.look().row_height(r) as f32 * self.zoom
    }

    pub fn default_row_h(&self) -> f32 {
        ROW_H * self.zoom
    }

    pub fn set_row_h(&mut self, r: u64, h: f32) {
        let px = (h / self.zoom).round().clamp(2.0, 2000.0) as u32;
        let name = self.sheet_name();
        if let Some(sh) = self.wb.sheet_mut(&name) {
            if px == 25 {
                sh.look.row_heights.remove(&r);
            } else {
                sh.look.row_heights.insert(r, px);
            }
            self.modified = true;
        }
    }

    pub fn frozen(&self) -> (u64, u32) {
        let s = self.sheet();
        (s.frozen_rows.min(50), s.frozen_cols.min(20))
    }

    /// Columns on screen for a pane `width` wide: (column, x, width), frozen columns first.
    pub fn visible_cols(&self, width: f32) -> Vec<(u32, f32, f32)> {
        let (_, fc) = self.frozen();
        let mut out = Vec::new();
        let mut x = 0.0;
        let mut c = 0;
        while c < fc && x < width {
            let w = self.col_w(c);
            if w > 0.0 {
                out.push((c, x, w));
            }
            x += w;
            c += 1;
        }
        let mut c = self.left.max(fc);
        while x < width && c < MAX_COLS {
            let w = self.col_w(c);
            if w > 0.0 {
                out.push((c, x, w));
            }
            x += w;
            c += 1;
        }
        out
    }

    /// Rows on screen for a pane `height` tall: (row, y, height), frozen rows first.
    pub fn visible_rows(&self, height: f32) -> Vec<(u64, f32, f32)> {
        let (fr, _) = self.frozen();
        let mut out = Vec::new();
        let mut y = 0.0;
        for (guard, r) in (0..fr).chain(self.top.max(fr)..MAX_ROWS).enumerate() {
            if y >= height || guard > 2_000_000 {
                break;
            }
            let h = self.row_h(r);
            if h > 0.0 {
                out.push((r, y, h));
                y += h;
            }
        }
        out
    }

    /// The cell under a point of the cell area (origin at its top-left corner).
    pub fn hit(&self, x: f32, y: f32, width: f32, height: f32) -> Option<CellCoord> {
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let col = self.visible_cols(width).into_iter().find(|&(_, cx, w)| x >= cx && x < cx + w)?.0;
        let row = self.visible_rows(height).into_iter().find(|&(_, ry, h)| y >= ry && y < ry + h)?.0;
        Some(CellCoord::new(row, col))
    }

    /// Scrolls so that the active cell is fully inside a `width` x `height` cell area.
    pub fn ensure_visible(&mut self, width: f32, height: f32) {
        let (fr, fc) = self.frozen();
        let at = self.focus;
        if at.col >= fc {
            self.left = self.left.max(fc);
            if at.col < self.left {
                self.left = at.col;
            } else {
                let fixed: f32 = (0..fc).map(|c| self.col_w(c)).sum();
                loop {
                    let x: f32 = fixed + (self.left..=at.col).map(|c| self.col_w(c)).sum::<f32>();
                    if x <= width || self.left >= at.col {
                        break;
                    }
                    self.left += 1;
                }
            }
        }
        if at.row >= fr {
            self.top = self.top.max(fr);
            if at.row < self.top {
                self.top = at.row;
            } else {
                let fixed: f32 = (0..fr).map(|r| self.row_h(r)).sum();
                let mut y: f32 = fixed + (self.top..=at.row.min(self.top + 400)).map(|r| self.row_h(r)).sum::<f32>();
                if at.row > self.top + 400 {
                    self.top = at.row.saturating_sub(40).max(fr);
                    y = fixed + (self.top..=at.row).map(|r| self.row_h(r)).sum::<f32>();
                }
                while y > height && self.top < at.row {
                    y -= self.row_h(self.top);
                    self.top += 1;
                }
            }
        }
    }

    pub fn scroll_by(&mut self, rows: i64, cols: i64) {
        let (fr, fc) = self.frozen();
        let mut top = self.top as i64;
        // count only rows that are shown
        let (dir, mut n) = (rows.signum(), rows.unsigned_abs());
        while n > 0 {
            let next = top + dir;
            if next < fr as i64 || next >= MAX_ROWS as i64 {
                break;
            }
            top = next;
            if !self.row_hidden(top as u64) {
                n -= 1;
            }
        }
        self.top = top.clamp(fr as i64, MAX_ROWS as i64 - 1) as u64;
        self.left = (self.left as i64 + cols).clamp(fc as i64, MAX_COLS as i64 - 1) as u32;
    }

    /// Rows that fit in a cell area `height` tall (Page Up / Page Down).
    pub fn page_rows(&self, height: f32) -> i64 {
        (((height / self.default_row_h()).floor() as i64) - self.frozen().0 as i64 - 1).max(1)
    }

    // ---- cell content -------------------------------------------------------------------------

    fn locked(&self, at: CellCoord) -> bool {
        let s = self.sheet();
        s.column(at.col).filter(|c| c.encrypted).is_some_and(|cs| !self.wb.is_key_unlocked(&cs.key_id) && (s.cell(at).is_some() || s.blob(at).is_some()))
    }

    /// What the formula bar and the in-cell editor start with.
    pub fn input(&self, at: CellCoord) -> String {
        if self.locked(at) {
            return LOCKED_TEXT.into();
        }
        self.sheet().cell(at).map(|c| c.input.clone()).unwrap_or_default()
    }

    /// Text shown in a cell (its number format applied) and how it is aligned.
    pub fn shown(&self, at: CellCoord) -> (String, Align) {
        if self.locked(at) {
            return (LOCKED_TEXT.into(), Align::Left);
        }
        let s = self.sheet();
        let v = s.value(at);
        let st = s.look.style(at);
        let natural = match &v {
            Value::Int(..) | Value::Double(..) | Value::Decimal(..) | Value::Date(_) => Align::Right,
            Value::Bool(_) | Value::Error(_) => Align::Center,
            _ => Align::Left,
        };
        let align = match st.map_or(HAlign::General, |s| s.align) {
            HAlign::Left => Align::Left,
            HAlign::Center => Align::Center,
            HAlign::Right => Align::Right,
            HAlign::General => natural,
        };
        (st.map_or_else(|| v.display(), |st| st.display(&v)), align)
    }

    pub fn is_error(&self, at: CellCoord) -> bool {
        self.sheet().value(at).is_error()
    }

    pub fn style(&self, at: CellCoord) -> CellStyle {
        self.look().style(at).cloned().unwrap_or_default()
    }

    /// The style a cell is drawn with: its own plus what conditional formats add, and a data bar.
    /// `extents` caches colour-scale ranges for one paint.
    pub fn paint_style(&self, at: CellCoord, extents: &mut HashMap<usize, (f64, f64, f64)>) -> (CellStyle, Option<DataBar>) {
        let s = self.sheet();
        let mut st = s.look.style(at).cloned().unwrap_or_default();
        if s.look.cond_rules.is_empty() {
            return (st, None);
        }
        let v = s.value(at);
        let name = s.name.clone();
        let formula = |crit: &str, origin: CellCoord, cell: CellCoord| {
            let src = if crit.starts_with('=') { crit.to_string() } else { format!("={crit}") };
            let moved = translate(&src, cell.row as i64 - origin.row as i64, cell.col as i64 - origin.col as i64);
            self.wb.evaluate(&name, &moved).is_ok_and(|v| truthy(&v))
        };
        let (cs, bar) = s.look.cond_style(at, &v, &|c| s.value(c), &formula, extents);
        if let Some(c) = cs {
            st.bold |= c.bold;
            st.italic |= c.italic;
            st.underline |= c.underline;
            if c.font_color.is_some() {
                st.font_color = c.font_color;
            }
            if c.fill_color.is_some() {
                st.fill_color = c.fill_color;
            }
        }
        (st, bar)
    }

    // ---- edits, undo and redo ----------------------------------------------------------------

    fn push(&mut self, step: Step) {
        self.undo.push(step);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.modified = true;
    }

    /// Sets several cells of the active sheet as one undoable step and one commit. Either every
    /// cell is accepted or nothing changes. Returns the number of cells that changed.
    pub fn apply(&mut self, edits: Vec<(CellCoord, String)>, label: &str) -> Result<usize, String> {
        self.apply_full(edits, label, None)
    }

    /// `apply` that also changes the presentation in the same undo step.
    fn apply_full(&mut self, edits: Vec<(CellCoord, String)>, label: &str, look_fn: Option<LookFn<'_>>) -> Result<usize, String> {
        {
            let look = self.look();
            for (at, text) in &edits {
                if text.starts_with('=') {
                    continue;
                }
                if let Some(v) = look.validation_at(*at) {
                    v.check(text).map_err(|e| format!("{}: {e}", at.to_a1()))?;
                }
            }
        }
        let sheet = self.sheet_name();
        let before_look = look_fn.map(|_| self.look().clone());
        let cells = self.write(&sheet, edits)?;
        let mut look = None;
        if let (Some(f), Some(before)) = (look_fn, before_look) {
            let sh = self.wb.sheet_mut(&sheet).ok_or("sheet vanished")?;
            if let Err(e) = f(&mut sh.look) {
                sh.look = before;
                return Err(e);
            }
            look = Some(Box::new((before, sh.look.clone())));
        }
        if cells.is_empty() && look.is_none() {
            return Ok(0);
        }
        let n = cells.len();
        self.push(Step { label: label.to_string(), sheet, cells, look, layout: None, sel: None });
        self.refilter();
        Ok(n)
    }

    /// Changes the active sheet's presentation as one undoable step.
    pub fn change_look(&mut self, label: &str, f: impl FnOnce(&mut Look) -> Result<(), String>) -> Result<(), String> {
        let name = self.sheet_name();
        let sel = self.selection();
        let sh = self.wb.sheet_mut(&name).ok_or("no sheet")?;
        let before = sh.look.clone();
        if let Err(e) = f(&mut sh.look) {
            sh.look = before;
            return Err(e);
        }
        let after = sh.look.clone();
        self.push(Step { label: label.to_string(), sheet: name, cells: Vec::new(), look: Some(Box::new((before, after))), layout: None, sel: Some(sel) });
        self.refilter();
        Ok(())
    }

    /// A structural edit (rows, columns, sheets) as one undoable step.
    pub fn change_layout(&mut self, label: &str, f: impl FnOnce(&mut Workbook) -> Result<(), String>) -> Result<(), String> {
        let before = self.wb.capture_layout();
        if let Err(e) = f(&mut self.wb) {
            self.wb.restore_layout(before);
            return Err(e);
        }
        let after = self.wb.capture_layout();
        let sel = self.selection();
        self.push(Step {
            label: label.to_string(),
            sheet: self.sheet_name(),
            cells: Vec::new(),
            look: None,
            layout: Some(Box::new((before, after))),
            sel: Some(sel),
        });
        self.sheet = self.sheet.min(self.wb.sheets().len() - 1);
        self.refilter();
        Ok(())
    }

    pub fn set_input(&mut self, at: CellCoord, text: &str) -> Result<usize, String> {
        let text = if text.trim_start().starts_with('=') { text.trim() } else { text };
        self.apply(vec![(at, text.to_string())], &format!("Edit {}", at.to_a1()))
    }

    pub fn clear_selection(&mut self) -> Result<usize, String> {
        let sel = self.clip_rect(self.selection());
        let edits = self.filled_in(sel).into_iter().map(|at| (at, String::new())).collect();
        self.apply(edits, &format!("Clear {}", sel.label()))
    }

    /// Clears contents and formats.
    pub fn clear_all(&mut self) -> Result<usize, String> {
        let sel = self.clip_rect(self.selection());
        let edits = self.filled_in(sel).into_iter().map(|at| (at, String::new())).collect();
        let area = sel.area();
        self.apply_full(
            edits,
            &format!("Clear all {}", sel.label()),
            Some(&|look: &mut Look| {
                let styled: Vec<CellCoord> = look.styles.in_area(area).map(|(k, _)| *k).collect();
                for at in styled {
                    look.styles.remove(at);
                }
                look.notes.retain(|k, _| !area.contains(*k));
                look.links.retain(|k, _| !area.contains(*k));
                Ok(())
            }),
        )
    }

    /// The selection cut down to the used part of the sheet (select-all stays cheap).
    fn clip_rect(&self, r: Rect) -> Rect {
        let (rows, cols) = self.sheet().used_size();
        Rect { r0: r.r0, c0: r.c0, r1: r.r1.min(rows.max(1) - 1).max(r.r0), c1: r.c1.min(cols.max(1) - 1).max(r.c0) }
    }

    fn filled_in(&self, r: Rect) -> Vec<CellCoord> {
        let s = self.sheet();
        let mut out: Vec<CellCoord> = s.cells().map(|(at, _)| *at).filter(|at| r.contains(*at)).collect();
        out.extend(s.blobs().map(|(at, _)| *at).filter(|at| r.contains(*at) && s.cell(*at).is_none()));
        out
    }

    /// Writes cells, recalculates once and records a `User` commit. Returns (cell, before, after)
    /// for the cells that changed; on a rejected value everything written so far is put back.
    fn write(&mut self, sheet: &str, edits: Vec<(CellCoord, String)>) -> Result<Vec<(CellCoord, String, String)>, String> {
        let mut done: Vec<(CellCoord, String, String)> = Vec::new();
        let mut changes = Vec::new();
        for (at, text) in edits {
            let before = self.wb.input(sheet, at).unwrap_or("").to_string();
            if before == text {
                continue;
            }
            let state_before = self.wb.history_state(sheet, at);
            if let Err(e) = self.wb.set(sheet, at, &text) {
                for (at, before, _) in done.iter().rev() {
                    let _ = self.wb.set(sheet, *at, before);
                }
                return Err(e);
            }
            changes.push((at, state_before));
            done.push((at, before, text));
        }
        if done.is_empty() {
            return Ok(done);
        }
        self.wb.recalc();
        let changes = changes.into_iter().map(|(at, before)| self.change(sheet, at, before)).collect::<Vec<_>>();
        let msg = if done.len() == 1 {
            format!("Set {sheet}!{} = {}", done[0].0.to_a1(), self.redacted(sheet, done[0].0, &done[0].2))
        } else {
            format!("Set {} cells in {sheet}", done.len())
        };
        let meta = AuditMeta { actor_id: self.author.clone(), ..Default::default() };
        self.wb.history.record_commit("main", &self.author, "User", msg, changes, meta);
        self.modified = true;
        Ok(done)
    }

    fn redacted(&self, sheet: &str, at: CellCoord, text: &str) -> String {
        if self.wb.sheet(sheet).is_some_and(|s| s.is_encrypted(at.col)) {
            ENCRYPTED_TEXT.into()
        } else {
            text.to_string()
        }
    }

    fn change(&self, sheet: &str, at: CellCoord, before: RawCellState) -> CellChange {
        let mut ch = CellChange { sheet: sheet.to_string(), at, before, after: self.wb.history_state(sheet, at), ..Default::default() };
        if self.wb.sheet(sheet).is_some_and(|s| s.is_encrypted(at.col)) {
            ch.encrypted = true;
            for st in [&mut ch.before, &mut ch.after] {
                if st.exists {
                    st.raw_input = ENCRYPTED_TEXT.into();
                    st.value = Value::text(ENCRYPTED_TEXT);
                }
            }
        }
        ch
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Undoes the last step and returns its label.
    pub fn undo(&mut self) -> Result<Option<String>, String> {
        self.replay(true)
    }

    pub fn redo(&mut self) -> Result<Option<String>, String> {
        self.replay(false)
    }

    fn replay(&mut self, back: bool) -> Result<Option<String>, String> {
        let Some(st) = (if back { self.undo.pop() } else { self.redo.pop() }) else { return Ok(None) };
        if let Some(l) = &st.layout {
            self.wb.restore_layout(if back { l.0.clone() } else { l.1.clone() });
            self.sheet = self.sheet.min(self.wb.sheets().len() - 1);
        } else {
            if !st.cells.is_empty() {
                let edits = st.cells.iter().map(|(at, before, after)| (*at, if back { before.clone() } else { after.clone() })).collect();
                if let Err(e) = self.write(&st.sheet, edits) {
                    if back {
                        self.undo.push(st)
                    } else {
                        self.redo.push(st)
                    };
                    return Err(e);
                }
            }
            if let Some(lk) = &st.look {
                if let Some(sh) = self.wb.sheet_mut(&st.sheet) {
                    sh.look = if back { lk.0.clone() } else { lk.1.clone() };
                }
            }
        }
        if let Some(i) = self.wb.sheet_index(&st.sheet) {
            self.select_sheet(i);
        }
        let area = st.sel.or_else(|| {
            let first = st.cells.first()?.0;
            let (mut r0, mut c0, mut r1, mut c1) = (first.row, first.col, first.row, first.col);
            for (at, _, _) in &st.cells {
                (r0, c0, r1, c1) = (r0.min(at.row), c0.min(at.col), r1.max(at.row), c1.max(at.col));
            }
            Some(Rect { r0, c0, r1, c1 })
        });
        if let Some(a) = area {
            self.select(CellCoord::new(a.r0, a.c0), CellCoord::new(a.r1, a.c1));
        }
        self.modified = true;
        self.refilter();
        let label = st.label.clone();
        if back {
            self.redo.push(st)
        } else {
            self.undo.push(st)
        };
        Ok(Some(label))
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|b| b.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|b| b.label.as_str())
    }

    // ---- formatting --------------------------------------------------------------------------

    /// The cells a formatting command changes: the selection, with whole rows or columns cut
    /// down to the used part of the sheet.
    fn format_rect(&self) -> Rect {
        let mut r = self.selection();
        let (rows, cols) = self.sheet().used_size();
        if r.r1 == MAX_ROWS - 1 {
            r.r1 = rows.saturating_sub(1).max(r.r0);
        }
        if r.c1 == MAX_COLS - 1 {
            r.c1 = cols.saturating_sub(1).max(r.c0);
        }
        r
    }

    /// Changes the style of every selected cell as one undoable step.
    pub fn format(&mut self, label: &str, f: impl Fn(&mut CellStyle)) -> Result<(), String> {
        let r = self.format_rect();
        if r.cell_count() > FORMAT_LIMIT {
            return Err(format!("Format at most {FORMAT_LIMIT} cells at once"));
        }
        self.change_look(label, |look| {
            for at in r.cells() {
                let mut st = look.style(at).cloned().unwrap_or_default();
                f(&mut st);
                look.styles.set(at, st);
            }
            Ok(())
        })
    }

    /// Turns a flag on for the selection, or off when the active cell already has it (Ctrl+B).
    pub fn toggle(&mut self, label: &str, get: fn(&CellStyle) -> bool, set: fn(&mut CellStyle, bool)) -> Result<(), String> {
        let on = !get(&self.style(self.cursor));
        self.format(label, |st| set(st, on))
    }

    /// Borders: "all", "outside", "thick", "bottom", "top", "left", "right", "none".
    pub fn set_borders(&mut self, kind: &str) -> Result<(), String> {
        use aegis_core::present::{Pen, BORDER_BOTTOM, BORDER_LEFT, BORDER_RIGHT, BORDER_TOP};
        let r = self.format_rect();
        if r.cell_count() > FORMAT_LIMIT {
            return Err(format!("Format at most {FORMAT_LIMIT} cells at once"));
        }
        let kind = kind.to_string();
        self.change_look(&format!("Borders: {kind}"), |look| {
            for at in r.cells() {
                let mut st = look.style(at).cloned().unwrap_or_default();
                let edge = |bit: u8| match bit {
                    BORDER_LEFT => at.col == r.c0,
                    BORDER_RIGHT => at.col == r.c1,
                    BORDER_TOP => at.row == r.r0,
                    _ => at.row == r.r1,
                };
                let mut put = |bit: u8, pattern: u8| {
                    let i = [BORDER_LEFT, BORDER_RIGHT, BORDER_TOP, BORDER_BOTTOM].iter().position(|b| *b == bit).unwrap_or(0);
                    st.borders |= bit;
                    st.pens[i] = Pen { pattern, rgb: None };
                };
                match kind.as_str() {
                    "none" => {
                        st.borders = 0;
                        st.pens = Default::default();
                    }
                    "all" => [BORDER_LEFT, BORDER_RIGHT, BORDER_TOP, BORDER_BOTTOM].into_iter().for_each(|b| put(b, 1)),
                    "outside" | "thick" => {
                        let p = if kind == "thick" { 5 } else { 1 };
                        for b in [BORDER_LEFT, BORDER_RIGHT, BORDER_TOP, BORDER_BOTTOM] {
                            if edge(b) {
                                put(b, p);
                            }
                        }
                    }
                    side => {
                        let b = match side {
                            "top" => BORDER_TOP,
                            "left" => BORDER_LEFT,
                            "right" => BORDER_RIGHT,
                            _ => BORDER_BOTTOM,
                        };
                        if edge(b) {
                            put(b, 1);
                        }
                    }
                }
                look.styles.set(at, st);
            }
            Ok(())
        })
    }

    /// Adds or removes decimal places of the selection's number format (based on the active cell).
    pub fn step_decimals(&mut self, more: bool) -> Result<(), String> {
        let cur = self.style(self.cursor).num_format;
        let shown = self.shown(self.cursor).0;
        let base = if cur.is_empty() {
            let decimals = shown.split_once('.').map_or(0, |(_, f)| f.chars().take_while(|c| c.is_ascii_digit()).count());
            if decimals == 0 {
                "0".to_string()
            } else {
                format!("0.{}", "0".repeat(decimals))
            }
        } else {
            cur
        };
        let fmt = match base.find('.') {
            Some(i) if !more => {
                let digits = base[i + 1..].chars().take_while(|c| *c == '0').count();
                let rest = &base[i + 1 + digits..];
                if digits <= 1 {
                    format!("{}{rest}", &base[..i])
                } else {
                    format!("{}.{}{rest}", &base[..i], "0".repeat(digits - 1))
                }
            }
            Some(i) => format!("{}.0{}", &base[..i], &base[i + 1..]),
            None if more => match base.find(|c: char| c != '0' && c != '#' && c != ',') {
                Some(j) => format!("{}.0{}", &base[..j], &base[j..]),
                None => format!("{base}.0"),
            },
            None => base,
        };
        self.format("Decimal places", |st| st.num_format = fmt.clone())
    }

    pub fn merge_selection(&mut self) -> Result<(), String> {
        let sel = self.selection();
        if sel.cell_count() > 1_000_000 {
            return Err("Merge at most 1,000,000 cells".into());
        }
        let top_left = CellCoord::new(sel.r0, sel.c0);
        let edits: Vec<(CellCoord, String)> = self.filled_in(sel).into_iter().filter(|at| *at != top_left).map(|at| (at, String::new())).collect();
        let area = sel.area();
        self.apply_full(edits, &format!("Merge {}", sel.label()), Some(&|look: &mut Look| look.merge(area)))?;
        self.select(top_left, CellCoord::new(sel.r1, sel.c1));
        Ok(())
    }

    pub fn unmerge_selection(&mut self) -> Result<bool, String> {
        let area = self.selection().area();
        if !self.look().merges.iter().any(|m| m.overlaps(&area)) {
            return Ok(false);
        }
        self.change_look("Unmerge", |look| {
            look.unmerge(area);
            Ok(())
        })?;
        Ok(true)
    }

    pub fn set_rows_hidden(&mut self, hidden: bool) -> Result<(), String> {
        let r = self.format_rect();
        self.change_look(if hidden { "Hide rows" } else { "Unhide rows" }, |look| {
            for row in r.r0..=r.r1 {
                if hidden {
                    look.hidden_rows.insert(row);
                } else {
                    look.hidden_rows.remove(&row);
                }
            }
            Ok(())
        })
    }

    pub fn set_cols_hidden(&mut self, hidden: bool) -> Result<(), String> {
        let sel = self.selection();
        let (c0, c1) = (sel.c0, sel.c1.min(sel.c0 + 16_383));
        self.change_look(if hidden { "Hide columns" } else { "Unhide columns" }, |look| {
            for c in c0..=c1 {
                if hidden {
                    look.hidden_cols.insert(c);
                } else {
                    look.hidden_cols.remove(&c);
                }
            }
            Ok(())
        })
    }

    // ---- rows, columns ------------------------------------------------------------------------

    pub fn insert_rows(&mut self) -> Result<(), String> {
        let sel = self.selection();
        let n = sel.rows().min(aegis_core::structure::MAX_INSERT);
        let name = self.sheet_name();
        self.change_layout(&format!("Insert {n} row(s)"), |wb| wb.insert_rows(&name, sel.r0, n))
    }

    pub fn delete_rows(&mut self) -> Result<(), String> {
        let sel = self.format_rect();
        let name = self.sheet_name();
        self.change_layout(&format!("Delete {} row(s)", sel.rows()), |wb| wb.delete_rows(&name, sel.r0, sel.rows()))?;
        self.set_cursor(CellCoord::new(sel.r0, self.cursor.col), false);
        Ok(())
    }

    pub fn insert_cols(&mut self) -> Result<(), String> {
        let sel = self.selection();
        let n = sel.cols().min(aegis_core::structure::MAX_INSERT as u32);
        let name = self.sheet_name();
        self.change_layout(&format!("Insert {n} column(s)"), |wb| wb.insert_cols(&name, sel.c0, n))
    }

    pub fn delete_cols(&mut self) -> Result<(), String> {
        let sel = self.format_rect();
        let name = self.sheet_name();
        self.change_layout(&format!("Delete {} column(s)", sel.cols()), |wb| wb.delete_cols(&name, sel.c0, sel.cols()))?;
        self.set_cursor(CellCoord::new(self.cursor.row, sel.c0), false);
        Ok(())
    }

    // ---- clipboard ---------------------------------------------------------------------------

    /// Tab-separated values of the selection (what other programs get) and remembers the inputs
    /// and formats behind it, so pasting back here keeps formulas (moved) and formatting.
    pub fn copy(&mut self) -> String {
        let sel = self.clip_rect(self.selection());
        let mut shown = Vec::new();
        let mut inputs = Vec::new();
        let mut styles = Vec::new();
        for r in sel.r0..=sel.r1 {
            let at = |c| CellCoord::new(r, c);
            shown.push((sel.c0..=sel.c1).map(|c| self.shown(at(c)).0).collect::<Vec<_>>());
            inputs.push((sel.c0..=sel.c1).map(|c| self.input(at(c))).collect::<Vec<_>>());
            styles.push((sel.c0..=sel.c1).map(|c| self.look().style(at(c)).cloned()).collect::<Vec<_>>());
        }
        let text = to_tsv(&shown);
        self.clip = Some(Clip { text: text.clone(), inputs, styles, origin: CellCoord::new(sel.r0, sel.c0) });
        text
    }

    /// Pastes clipboard text at the active cell. A single value fills the whole selection.
    pub fn paste(&mut self, text: &str) -> Result<usize, String> {
        let own = self.clip.as_ref().filter(|c| normalize(&c.text) == normalize(text)).cloned();
        let grid = match &own {
            Some(c) => c.inputs.clone(),
            None => parse_tsv(text),
        };
        if grid.is_empty() {
            return Ok(0);
        }
        if grid.iter().flatten().any(|t| t == LOCKED_TEXT) {
            return Err("locked encrypted cells (****) cannot be pasted; unlock the key first".into());
        }
        let sel = self.selection();
        let single = grid.len() == 1 && grid[0].len() == 1;
        let target = if single && sel.cell_count() > 1 { self.clip_rect(sel) } else { Rect { r0: sel.r0, c0: sel.c0, r1: sel.r0, c1: sel.c0 } };
        let moved = |text: &str, src: CellCoord, dst: CellCoord| -> String {
            if own.is_some() && text.starts_with('=') {
                translate(text, dst.row as i64 - src.row as i64, dst.col as i64 - src.col as i64)
            } else {
                text.to_string()
            }
        };
        let origin = own.as_ref().map_or(CellCoord::default(), |c| c.origin);
        let mut edits = Vec::new();
        let mut styles: Vec<(CellCoord, Option<CellStyle>)> = Vec::new();
        if single {
            for at in target.cells() {
                edits.push((at, moved(&grid[0][0], origin, at)));
                if let Some(c) = &own {
                    styles.push((at, c.styles[0][0].clone()));
                }
            }
        } else {
            for (dr, row) in grid.iter().enumerate() {
                for (dc, text) in row.iter().enumerate() {
                    let (r, c) = (sel.r0 + dr as u64, sel.c0 as u64 + dc as u64);
                    if r < MAX_ROWS && c < MAX_COLS as u64 {
                        let at = CellCoord::new(r, c as u32);
                        edits.push((at, moved(text, CellCoord::new(origin.row + dr as u64, origin.col + dc as u32), at)));
                        if let Some(cl) = &own {
                            styles.push((at, cl.styles[dr][dc].clone()));
                        }
                    }
                }
            }
            let (h, w) = (grid.len() as u64, grid.iter().map(Vec::len).max().unwrap_or(1) as u32);
            self.select(CellCoord::new(sel.r0, sel.c0), CellCoord::new(sel.r0 + h - 1, sel.c0 + w - 1));
        }
        let label = format!("Paste into {}", CellCoord::new(sel.r0, sel.c0).to_a1());
        if styles.is_empty() {
            return self.apply(edits, &label);
        }
        self.apply_full(
            edits,
            &label,
            Some(&move |look: &mut Look| {
                for (at, st) in &styles {
                    match st {
                        Some(s) => look.styles.set(*at, s.clone()),
                        None => look.styles.remove(*at),
                    }
                }
                Ok(())
            }),
        )
    }

    // ---- fill, find, sort --------------------------------------------------------------------

    /// Extends `src` over `dst` (which contains it and shares its rows or columns): two or more
    /// numbers continue as a linear series, anything else repeats, formulas move along and
    /// formats are copied.
    pub fn fill(&mut self, src: Rect, dst: Rect) -> Result<usize, String> {
        let vertical = dst.c0 == src.c0 && dst.c1 == src.c1;
        if !vertical && !(dst.r0 == src.r0 && dst.r1 == src.r1) {
            return Err("Fill extends the selection down, up, left or right".into());
        }
        if dst.cell_count() > 1_000_000 {
            return Err("Fill at most 1,000,000 cells at once".into());
        }
        let (s0, s1, d0, d1) = if vertical { (src.r0, src.r1, dst.r0, dst.r1) } else { (src.c0 as u64, src.c1 as u64, dst.c0 as u64, dst.c1 as u64) };
        let (x0, x1) = if vertical { (src.c0 as u64, src.c1 as u64) } else { (src.r0, src.r1) };
        let coord = |along: u64, across: u64| if vertical { CellCoord::new(along, across as u32) } else { CellCoord::new(across, along as u32) };
        let n = s1 - s0 + 1;
        let mut edits = Vec::new();
        let mut styles = Vec::new();
        for x in x0..=x1 {
            let inputs: Vec<String> = (s0..=s1).map(|p| self.input(coord(p, x))).collect();
            let nums: Vec<Option<f64>> =
                inputs.iter().map(|t| if t.starts_with('=') { None } else { parse_input(t).as_f64().filter(|_| parse_input(t).is_numeric()) }).collect();
            let series = n >= 2 && nums.iter().all(Option::is_some);
            let (first, last) = (nums[0].unwrap_or(0.0), nums[n as usize - 1].unwrap_or(0.0));
            let step = if series { (last - first) / (n - 1) as f64 } else { 0.0 };
            for p in d0..=d1 {
                if (s0..=s1).contains(&p) {
                    continue;
                }
                let at = coord(p, x);
                let idx = ((p as i64 - s0 as i64).rem_euclid(n as i64)) as u64;
                let from = coord(s0 + idx, x);
                let text = if series {
                    let k = p as f64 - s1 as f64;
                    let v = if p > s1 { last + step * k } else { first + step * (p as f64 - s0 as f64) };
                    let v = (v * 1e10).round() / 1e10;
                    Value::num(v).display()
                } else {
                    let t = &inputs[idx as usize];
                    if t.starts_with('=') {
                        translate(t, at.row as i64 - from.row as i64, at.col as i64 - from.col as i64)
                    } else {
                        t.clone()
                    }
                };
                edits.push((at, text));
                styles.push((at, self.look().style(from).cloned()));
            }
        }
        let label = format!("Fill {}", dst.label());
        let n = self.apply_full(
            edits,
            &label,
            Some(&move |look: &mut Look| {
                for (at, st) in &styles {
                    match st {
                        Some(s) => look.styles.set(*at, s.clone()),
                        None => look.styles.remove(*at),
                    }
                }
                Ok(())
            }),
        )?;
        self.select(CellCoord::new(dst.r0, dst.c0), CellCoord::new(dst.r1, dst.c1));
        Ok(n)
    }

    /// Ctrl+D / Ctrl+R: copies the first row (column) of the selection over the rest.
    pub fn fill_down_right(&mut self, down: bool) -> Result<usize, String> {
        let sel = self.clip_rect(self.selection());
        let src = if down { Rect { r1: sel.r0, ..sel } } else { Rect { c1: sel.c0, ..sel } };
        if src == sel {
            return Ok(0);
        }
        // a single source line always repeats (no series)
        self.fill(src, sel)
    }

    /// The next cell after the active one (row by row, wrapping) whose shown text or formula
    /// contains `needle`, ignoring case.
    pub fn find(&self, needle: &str, back: bool) -> Option<CellCoord> {
        let n = needle.to_lowercase();
        if n.is_empty() {
            return None;
        }
        let s = self.sheet();
        let hits: Vec<CellCoord> = s
            .cells()
            .map(|(at, _)| *at)
            .filter(|at| !self.locked(*at))
            .filter(|at| self.shown(*at).0.to_lowercase().contains(&n) || self.input(*at).to_lowercase().contains(&n))
            .collect();
        if back {
            hits.iter().rev().find(|a| **a < self.cursor).or(hits.last()).copied()
        } else {
            hits.iter().find(|a| **a > self.cursor).or(hits.first()).copied()
        }
    }

    /// Replaces `needle` (ignoring case) in every cell's input; returns the number of cells changed.
    pub fn replace_all(&mut self, needle: &str, with: &str) -> Result<usize, String> {
        if needle.is_empty() {
            return Ok(0);
        }
        let s = self.sheet();
        let edits: Vec<(CellCoord, String)> = s
            .cells()
            .filter(|(at, _)| !s.is_encrypted(at.col))
            .filter_map(|(at, c)| {
                let n = replace_ignore_case(&c.input, needle, with);
                (n != c.input).then_some((*at, n))
            })
            .collect();
        self.apply(edits, &format!("Replace '{needle}'"))
    }

    /// Sorts the rows of the current region by the active column. A first row of titles stays put.
    pub fn sort(&mut self, ascending: bool) -> Result<usize, String> {
        let region = self.current_region();
        let key = self.cursor.col.clamp(region.c0, region.c1);
        let header = region.r1 > region.r0
            && (region.c0..=region.c1).all(|c| matches!(self.sheet().value(CellCoord::new(region.r0, c)), Value::Text(_) | Value::Empty))
            && (region.c0..=region.c1).any(|c| !matches!(self.sheet().value(CellCoord::new(region.r0 + 1, c)), Value::Text(_) | Value::Empty));
        let r0 = if header { region.r0 + 1 } else { region.r0 };
        if r0 >= region.r1 {
            return Ok(0);
        }
        if region.rows() > 1_000_000 {
            return Err("Sort at most 1,000,000 rows".into());
        }
        if (region.c0..=region.c1).any(|c| self.sheet().is_encrypted(c)) {
            return Err("The block has encrypted columns; sort is not available for them".into());
        }
        let rank = |v: &Value| match v {
            v if v.is_numeric() => 0,
            Value::Date(_) => 0,
            Value::Text(_) => 1,
            Value::Bool(_) => 2,
            Value::Error(_) => 3,
            _ => 4,
        };
        let mut rows: Vec<u64> = (r0..=region.r1).collect();
        let s = self.sheet();
        rows.sort_by(|a, b| {
            let (va, vb) = (s.value(CellCoord::new(*a, key)), s.value(CellCoord::new(*b, key)));
            let (ra, rb) = (rank(&va), rank(&vb));
            if ra == 4 || rb == 4 || ra != rb {
                return ra.cmp(&rb);
            }
            let o = match (&va, &vb) {
                (Value::Text(x), Value::Text(y)) => x.to_lowercase().cmp(&y.to_lowercase()),
                _ => va.as_f64().unwrap_or(0.0).total_cmp(&vb.as_f64().unwrap_or(0.0)),
            };
            if ascending {
                o
            } else {
                o.reverse()
            }
        });
        let mut edits = Vec::new();
        let mut styles = Vec::new();
        for (i, &from) in rows.iter().enumerate() {
            let to = r0 + i as u64;
            for c in region.c0..=region.c1 {
                let (src, dst) = (CellCoord::new(from, c), CellCoord::new(to, c));
                let t = self.input(src);
                edits.push((dst, if t.starts_with('=') { translate(&t, to as i64 - from as i64, 0) } else { t }));
                styles.push((dst, self.look().style(src).cloned()));
            }
        }
        let label = format!("Sort by column {}", aegis_core::value::col_name(key));
        self.apply_full(
            edits,
            &label,
            Some(&move |look: &mut Look| {
                for (at, st) in &styles {
                    match st {
                        Some(s) => look.styles.set(*at, s.clone()),
                        None => look.styles.remove(*at),
                    }
                }
                Ok(())
            }),
        )
    }

    // ---- filter ------------------------------------------------------------------------------

    /// Recomputes the rows the AutoFilter hides.
    pub fn refilter(&mut self) {
        let s = self.sheet();
        self.filtered = match &s.look.filter {
            Some(_) => {
                let last = s.used_size().0.saturating_sub(1);
                s.look.filtered_rows(last, &|c| s.value(c))
            }
            None => BTreeSet::new(),
        };
    }

    pub fn filtered_count(&self) -> usize {
        self.filtered.len()
    }

    /// Turns the AutoFilter on over the current region (titles in its first row), or off.
    pub fn toggle_filter(&mut self) -> Result<bool, String> {
        if self.look().filter.is_some() {
            self.change_look("Turn off filter", |look| {
                look.filter = None;
                Ok(())
            })?;
            return Ok(false);
        }
        let r = self.current_region();
        self.change_look("Turn on filter", |look| {
            look.filter = Some(AutoFilter { header_row: r.r0, c0: r.c0, c1: r.c1, ..Default::default() });
            Ok(())
        })?;
        Ok(true)
    }

    /// Filters a column by a COUNTIF criterion (None clears the column's filter).
    pub fn filter_column(&mut self, col: u32, criterion: Option<&str>, values: Option<BTreeSet<String>>) -> Result<(), String> {
        let crit = criterion.map(str::to_string);
        self.change_look(&format!("Filter column {}", aegis_core::value::col_name(col)), |look| {
            let f = look.filter.as_mut().ok_or("Turn on the filter first")?;
            if col < f.c0 || col > f.c1 {
                return Err("The column is outside the filter".into());
            }
            f.second.remove(&col);
            f.values.remove(&col);
            match (crit, values) {
                (_, Some(v)) => {
                    f.criteria.insert(col, String::new());
                    f.values.insert(col, v);
                }
                (Some(c), None) if !c.is_empty() => {
                    f.criteria.insert(col, c);
                }
                _ => {
                    f.criteria.remove(&col);
                }
            }
            Ok(())
        })
    }

    /// Distinct shown values of a filter column (at most 500), sorted.
    pub fn filter_values(&self, col: u32) -> Vec<String> {
        let Some(f) = &self.look().filter else { return Vec::new() };
        let s = self.sheet();
        let last = s.used_size().0;
        let mut set = BTreeSet::new();
        for r in f.header_row + 1..last {
            set.insert(s.value(CellCoord::new(r, col)).display());
            if set.len() >= 500 {
                break;
            }
        }
        set.into_iter().collect()
    }

    // ---- pivot summary and charts ------------------------------------------------------------

    /// Groups the current region by `group_col` and aggregates `value_col` into a new sheet
    /// (a static summary). Returns the new sheet's name.
    pub fn pivot(&mut self, group_col: u32, value_col: u32, op: PivotOp) -> Result<String, String> {
        let r = self.current_region();
        if r.rows() < 2 {
            return Err("Select a block with a title row and data below it".into());
        }
        if !(r.c0..=r.c1).contains(&group_col) || !(r.c0..=r.c1).contains(&value_col) {
            return Err("Both columns must be inside the block".into());
        }
        if self.sheet().is_encrypted(group_col) || self.sheet().is_encrypted(value_col) {
            return Err("Encrypted columns cannot be summarised".into());
        }
        let s = self.sheet();
        let title = |c: u32| s.value(CellCoord::new(r.r0, c)).display();
        let mut groups: std::collections::BTreeMap<String, (Decimal128, u64, u64)> = std::collections::BTreeMap::new();
        let mut grand = (Decimal128::default(), 0u64, 0u64);
        for row in r.r0 + 1..=r.r1 {
            let key = s.value(CellCoord::new(row, group_col)).display();
            let v = s.value(CellCoord::new(row, value_col));
            let g = groups.entry(key).or_insert((Decimal128::default(), 0, 0));
            if !v.is_empty() {
                g.2 += 1;
                grand.2 += 1;
            }
            if let (true, Some(d)) = (v.is_numeric(), v.as_decimal()) {
                g.0 = g.0.checked_add(&d).ok_or("The sum is too large")?;
                g.1 += 1;
                grand.0 = grand.0.checked_add(&d).ok_or("The sum is too large")?;
                grand.1 += 1;
            }
        }
        if groups.len() > 100_000 {
            return Err("More than 100,000 groups".into());
        }
        let result = |g: &(Decimal128, u64, u64)| -> String {
            match op {
                PivotOp::Sum => g.0.to_string(),
                PivotOp::Count => g.2.to_string(),
                PivotOp::Average if g.1 == 0 => "#DIV/0!".into(),
                PivotOp::Average => {
                    g.0.checked_div(&Decimal128::from_i64(g.1 as i64)).map_or_else(|| (g.0.to_f64() / g.1 as f64).to_string(), |d| d.to_string())
                }
            }
        };
        let opname = match op {
            PivotOp::Sum => "Sum",
            PivotOp::Count => "Count",
            PivotOp::Average => "Average",
        };
        let mut rows: Vec<(String, String)> = vec![(title(group_col), format!("{opname} of {}", title(value_col)))];
        rows.extend(groups.iter().map(|(k, g)| (if k.is_empty() { "(blank)".to_string() } else { k.clone() }, result(g))));
        rows.push(("Grand total".into(), result(&grand)));
        let mut n = 1;
        while self.wb.sheet(&format!("Pivot{n}")).is_some() {
            n += 1;
        }
        let name = format!("Pivot{n}");
        let source = self.sheet_name();
        let quote = |t: &str| {
            if t.starts_with('=') || parse_input(t).is_numeric() && !t.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') {
                format!("'{t}")
            } else {
                t.to_string()
            }
        };
        self.change_layout(&format!("Pivot summary of {source}"), |wb| {
            wb.add_sheet(&name)?;
            for (i, (k, v)) in rows.iter().enumerate() {
                let label = if i == 0 || i == rows.len() - 1 { k.clone() } else { quote(k) };
                wb.set(&name, CellCoord::new(i as u64, 0), &label)?;
                wb.set(&name, CellCoord::new(i as u64, 1), v)?;
            }
            let sh = wb.sheet_mut(&name).ok_or("pivot sheet missing")?;
            let bold = CellStyle { bold: true, fill_color: Some(0xE2EFDA), ..Default::default() };
            sh.look.styles.set(CellCoord::new(0, 0), bold.clone());
            sh.look.styles.set(CellCoord::new(0, 1), bold.clone());
            sh.look.styles.set(CellCoord::new(rows.len() as u64 - 1, 0), CellStyle { bold: true, ..Default::default() });
            sh.look.styles.set(CellCoord::new(rows.len() as u64 - 1, 1), CellStyle { bold: true, ..Default::default() });
            sh.column_mut(0).width_px = 160;
            sh.column_mut(1).width_px = 140;
            wb.recalc();
            Ok(())
        })?;
        if let Some(i) = self.wb.sheet_index(&name) {
            self.select_sheet(i);
        }
        Ok(name)
    }

    /// Adds a chart of the current region next to it; returns its index.
    pub fn add_chart(&mut self, kind: ChartKind) -> Result<usize, String> {
        let r = self.current_region();
        if r.cell_count() < 2 {
            return Err("Select the data to chart (titles in the first row, labels in the first column)".into());
        }
        let mut anchor = CellCoord::new(r.r0, (r.c1 + 2).min(MAX_COLS - 1));
        // a new chart does not cover an earlier one at the same place
        while self.look().charts.iter().any(|c| c.anchor == anchor) && anchor.row + 14 < MAX_ROWS {
            anchor.row += 14;
        }
        let mut ch = Chart::new(kind, r.area(), anchor);
        ch.title = String::new();
        self.change_look(&format!("Insert {} chart", kind.label()), |look| {
            look.charts.push(ch);
            Ok(())
        })?;
        Ok(self.look().charts.len() - 1)
    }

    pub fn update_chart(&mut self, i: usize, label: &str, f: impl FnOnce(&mut Chart)) -> Result<(), String> {
        self.change_look(label, |look| {
            let ch = look.charts.get_mut(i).ok_or("No such chart")?;
            f(ch);
            Ok(())
        })
    }

    pub fn remove_chart(&mut self, i: usize) -> Result<(), String> {
        self.change_look("Delete chart", |look| {
            if i >= look.charts.len() {
                return Err("No such chart".into());
            }
            look.charts.remove(i);
            Ok(())
        })
    }

    // ---- notes, links, validation, conditional formats --------------------------------------

    /// Sets (or with empty text removes) the note of a cell.
    pub fn set_note(&mut self, at: CellCoord, text: &str) -> Result<(), String> {
        let text = text.trim().to_string();
        self.change_look(&format!("Note {}", at.to_a1()), |look| {
            if text.is_empty() {
                look.notes.remove(&at);
            } else {
                look.notes.insert(at, text);
            }
            Ok(())
        })
    }

    /// Sets (or with empty text removes) the link of a cell: http, https and mailto only.
    pub fn set_link(&mut self, at: CellCoord, url: &str) -> Result<(), String> {
        let url = url.trim().to_string();
        if !url.is_empty() && !aegis_core::present::link_allowed(&url) {
            return Err("Links must start with http://, https:// or mailto:".into());
        }
        self.change_look(&format!("Link {}", at.to_a1()), |look| {
            if url.is_empty() {
                look.links.remove(&at);
            } else {
                look.links.insert(at, url);
            }
            Ok(())
        })
    }

    /// Validation of the selection: "a,b,c" (list), "1~100" (decimal), "정수 1~10" / "whole 1~10";
    /// empty removes the rules that overlap the selection.
    pub fn set_validation(&mut self, spec: &str) -> Result<(), String> {
        let area = self.format_rect().area();
        let rule = if spec.trim().is_empty() {
            None
        } else {
            Some(Validation::parse(spec, area).ok_or("Use a list (a,b,c), a range (1~100) or whole numbers (whole 1~10)")?)
        };
        self.change_look("Data validation", |look| {
            look.validations.retain(|v| !v.area.overlaps(&area));
            look.validations.extend(rule);
            Ok(())
        })
    }

    /// The list a list-validated cell offers.
    pub fn list_choices(&self, at: CellCoord) -> Option<Vec<String>> {
        let v = self.look().validation_at(at)?;
        (v.kind == ValidationKind::List).then(|| v.items.clone())
    }

    pub fn add_cond_rule(&mut self, mut rule: CondRule) -> Result<(), String> {
        rule.area = self.format_rect().area();
        self.change_look("Conditional format", |look| {
            look.cond_rules.push(rule);
            Ok(())
        })
    }

    /// Removes the conditional formats that overlap the selection; returns how many.
    pub fn clear_cond_rules(&mut self) -> Result<usize, String> {
        let area = self.selection().area();
        let n = self.look().cond_rules.iter().filter(|r| r.area.overlaps(&area)).count();
        if n > 0 {
            self.change_look("Clear conditional formats", |look| {
                look.cond_rules.retain(|r| !r.area.overlaps(&area));
                Ok(())
            })?;
        }
        Ok(n)
    }

    /// Clears formats (not values) of the selection.
    pub fn clear_formats(&mut self) -> Result<(), String> {
        let area = self.format_rect().area();
        self.change_look("Clear formats", |look| {
            let styled: Vec<CellCoord> = look.styles.in_area(area).map(|(k, _)| *k).collect();
            for at in styled {
                look.styles.remove(at);
            }
            Ok(())
        })
    }

    // ---- names, SQL, tidy, scenarios -----------------------------------------------------------

    /// Defines a name (`formula` empty removes it), undoable.
    pub fn define_name(&mut self, name: &str, formula: &str) -> Result<(), String> {
        self.change_layout(&format!("Name {name}"), |wb| {
            wb.define_name(name, formula)?;
            wb.recalc();
            Ok(())
        })
    }

    fn free_name(&self, prefix: &str) -> String {
        let mut n = 1;
        while self.wb.sheet(&format!("{prefix}{n}")).is_some() {
            n += 1;
        }
        format!("{prefix}{n}")
    }

    /// Runs a query and writes its result into a new sheet "QueryN", which is shown.
    pub fn run_sql(&mut self, sql: &str) -> Result<(String, SqlResult), String> {
        let target = self.free_name("Query");
        let opts = SqlOptions { mask_encrypted: true, ..Default::default() };
        let author = self.author.clone();
        let mut out = None;
        self.change_layout(&format!("SQL into {target}"), |wb| {
            out = Some(wb.materialize_query(&target, sql, &opts, &author)?);
            Ok(())
        })?;
        if let Some(i) = self.wb.sheet_index(&target) {
            self.select_sheet(i);
        }
        Ok((target, out.ok_or("no result")?))
    }

    /// Turns a report-style sheet (titles, subtotals, periods across) into a tidy table and a
    /// digest; shows the tidy sheet.
    pub fn tidy(&mut self) -> Result<TidyResult, String> {
        let sheet = self.sheet_name();
        let mut out = None;
        self.change_layout(&format!("Tidy {sheet}"), |wb| {
            out = Some(wb.tidy_auto(&sheet)?);
            Ok(())
        })?;
        let res = out.ok_or("no result")?;
        if let Some(i) = self.wb.sheet_index(&res.tidy_sheet) {
            self.select_sheet(i);
        }
        Ok(res)
    }

    /// After a change undo cannot step back over (scenario switch, merge, review).
    pub fn forget_undo(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.modified = true;
        self.sheet = self.sheet.min(self.wb.sheets().len() - 1);
        self.refilter();
    }

    // ---- status bar --------------------------------------------------------------------------

    /// "Average  Count  Sum" of the numbers in a multi-cell selection.
    pub fn stats(&self) -> Option<String> {
        let sel = self.selection();
        if sel.cell_count() < 2 {
            return None;
        }
        let s = self.sheet();
        let (mut count, mut nums) = (0u64, 0u64);
        let mut sum = Decimal128::default();
        let mut exact = true;
        for (at, _) in s.cells().filter(|(at, _)| sel.contains(**at) && !self.row_hidden(at.row)) {
            if s.is_encrypted(at.col) && self.input(*at) == LOCKED_TEXT {
                count += 1;
                continue;
            }
            let v = s.value(*at);
            if v.is_empty() {
                continue;
            }
            count += 1;
            if let (true, Some(d)) = (v.is_numeric(), v.as_decimal()) {
                nums += 1;
                match sum.checked_add(&d) {
                    Some(t) => sum = t,
                    None => exact = false,
                }
            }
        }
        if count == 0 {
            return None;
        }
        if nums == 0 || !exact {
            return Some(format!("Count: {count}"));
        }
        let avg = sum.checked_div(&Decimal128::from_i64(nums as i64)).map_or_else(|| format!("{}", sum.to_f64() / nums as f64), |d| d.to_string());
        Some(format!("Average: {avg}    Count: {count}    Sum: {sum}"))
    }

    pub fn mark_saved(&mut self, path: PathBuf) {
        self.path = Some(path);
        self.modified = false;
    }
}

/// `RawCellState` of a cell as the history records it.
trait HistoryState {
    fn history_state(&self, sheet: &str, at: CellCoord) -> RawCellState;
}

impl HistoryState for Workbook {
    fn history_state(&self, sheet: &str, at: CellCoord) -> RawCellState {
        self.capture_raw_state(sheet, at)
    }
}

fn normalize(t: &str) -> String {
    t.replace("\r\n", "\n").trim_end_matches('\n').to_string()
}

/// Replaces every occurrence of `needle`, ignoring case where lower-casing keeps byte offsets.
fn replace_ignore_case(text: &str, needle: &str, with: &str) -> String {
    let (lt, ln) = (text.to_lowercase(), needle.to_lowercase());
    if lt.len() != text.len() || ln.len() != needle.len() {
        return text.replace(needle, with);
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(p) = lt[i..].find(&ln) {
        out.push_str(&text[i..i + p]);
        out.push_str(with);
        i += p + ln.len();
    }
    out.push_str(&text[i..]);
    out
}

/// Tab-separated text; fields holding tabs, line breaks or quotes are quoted.
pub fn to_tsv(grid: &[Vec<String>]) -> String {
    let mut out = String::new();
    for row in grid {
        let cells: Vec<String> =
            row.iter().map(|c| if c.contains(['\t', '\n', '\r', '"']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c.clone() }).collect();
        out.push_str(&cells.join("\t"));
        out.push_str("\r\n");
    }
    out
}

/// Parses tab-separated clipboard text (Excel quoting: "a""b", line breaks inside quotes).
pub fn parse_tsv(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n')).unwrap_or(text);
    if text.is_empty() {
        return Vec::new();
    }
    let mut rows = vec![Vec::new()];
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut at_start = true;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if at_start => {
                // quoted field
                loop {
                    match chars.next() {
                        Some('"') if chars.peek() == Some(&'"') => {
                            chars.next();
                            field.push('"');
                        }
                        Some('"') | None => break,
                        Some(c) => field.push(c),
                    }
                }
                at_start = false;
            }
            '\t' => {
                rows.last_mut().unwrap().push(std::mem::take(&mut field));
                at_start = true;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                rows.last_mut().unwrap().push(std::mem::take(&mut field));
                rows.push(Vec::new());
                at_start = true;
            }
            c => {
                field.push(c);
                at_start = false;
            }
        }
    }
    rows.last_mut().unwrap().push(field);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(a1: &str) -> CellCoord {
        CellCoord::from_a1(a1).unwrap()
    }

    fn view() -> View {
        let mut v = View::new(Workbook::new());
        v.apply(vec![(at("A1"), "1".into()), (at("A2"), "2".into()), (at("A3"), "=A1+A2".into())], "seed").unwrap();
        v
    }

    #[test]
    fn edits_undo_redo_and_commits() {
        let mut v = view();
        assert_eq!(v.shown(at("A3")), ("3".into(), Align::Right));
        let commits = v.wb.history.commits().len();
        v.set_input(at("A1"), "10").unwrap();
        assert_eq!(v.shown(at("A3")).0, "12");
        assert_eq!(v.wb.history.commits().len(), commits + 1);
        assert_eq!(v.wb.history.commits().last().unwrap().author, v.author);
        assert_eq!(v.undo().unwrap().as_deref(), Some("Edit A1"));
        assert_eq!(v.shown(at("A3")).0, "3");
        v.redo().unwrap();
        assert_eq!(v.shown(at("A3")).0, "12");
        // a bad formula changes nothing and is not undoable
        assert!(v.apply(vec![(at("B1"), "5".into()), (at("B2"), "=SUM(".into())], "bad").is_err());
        assert_eq!(v.input(at("B1")), "");
        assert_eq!(v.undo_label(), Some("Edit A1"));
        assert!(v.wb.history.verify_chain());
    }

    #[test]
    fn clipboard_round_trip() {
        let mut v = view();
        v.select(at("A1"), at("A3"));
        v.format("Bold", |s| s.bold = true).unwrap();
        let text = v.copy();
        assert_eq!(text, "1\r\n2\r\n3\r\n");
        v.set_cursor(at("C1"), false);
        assert_eq!(v.paste(&text).unwrap(), 3);
        assert_eq!(v.input(at("C3")), "=C1+C2", "pasting our own copy moves the formula");
        assert!(v.style(at("C2")).bold, "and keeps the format");
        assert_eq!(v.selection(), Rect::of(at("C1"), at("C3")));
        v.undo().unwrap();
        assert!(!v.style(at("C2")).bold && v.input(at("C3")).is_empty(), "one undo step");
        v.set_cursor(at("D1"), false);
        v.paste("x\t\"a\tb\"\r\n\"say \"\"hi\"\"\"\t2\r\n").unwrap();
        assert_eq!((v.input(at("E1")), v.input(at("D2"))), ("a\tb".into(), "say \"hi\"".into()));
        // one value fills the selection
        v.select(at("F1"), at("F3"));
        assert_eq!(v.paste("7").unwrap(), 3);
        assert_eq!(v.stats().unwrap(), "Average: 7    Count: 3    Sum: 21");
        v.clear_selection().unwrap();
        assert_eq!(v.input(at("F2")), "");
        assert_eq!(parse_tsv("a\nb\n"), vec![vec!["a".to_string()], vec!["b".to_string()]]);
    }

    #[test]
    fn navigation_and_geometry() {
        let mut v = view();
        v.set_cursor(at("A1"), false);
        v.jump(1, 0, false);
        assert_eq!(v.cursor, at("A3"), "end of the block");
        v.jump(1, 0, false);
        assert_eq!(v.cursor.row, MAX_ROWS - 1, "no more data: the last row");
        v.jump(-1, 0, true);
        assert_eq!((v.corner, v.anchor.row, v.cursor.row), (at("A3"), MAX_ROWS - 1, MAX_ROWS - 1));
        v.set_cursor(at("B2"), false);
        v.step_within(0, 1);
        assert_eq!(v.cursor, at("C2"));
        v.select(at("A1"), at("B2"));
        v.step_within(0, 1);
        assert_eq!(v.cursor, at("B1"));
        v.step_within(0, 1);
        assert_eq!(v.cursor, at("A2"), "Tab wraps inside the selection");
        v.step_within(1, 0);
        assert_eq!(v.cursor, at("B1"), "Enter past the last row goes to the top of the next column");
        assert_eq!(v.selection().label(), "A1:B2");

        assert_eq!(v.visible_cols(250.0).iter().map(|c| c.0).collect::<Vec<_>>(), vec![0, 1, 2]);
        assert_eq!(v.hit(115.0, 30.0, 500.0, 300.0), Some(at("B2")));
        v.set_cursor(at("Z100"), false);
        v.ensure_visible(500.0, 300.0);
        assert!(v.hit(10.0, 10.0, 500.0, 300.0).unwrap().row > 80);
        assert_eq!(v.visible_rows(300.0).last().unwrap().0, 99);
        v.wb.sheet_mut("Sheet1").unwrap().frozen_rows = 1;
        assert_eq!(v.visible_rows(300.0)[0].0, 0, "a frozen row stays on top");
        v.set_col_w(1, 200.0);
        assert_eq!(v.col_w(1), 200.0);
        v.zoom = 1.5;
        assert_eq!(v.col_w(1), 300.0);
        v.zoom = 1.0;
        v.add_sheet().unwrap();
        assert_eq!((v.sheet_name().as_str(), v.cursor), ("Sheet2", CellCoord::default()));
        v.select_sheet(0);
        assert_eq!(v.cursor, at("Z100"), "each sheet keeps its own selection");

        // hidden and taller rows
        v.select(at("A2"), at("A3"));
        v.set_rows_hidden(true).unwrap();
        (v.top, v.left) = (0, 0);
        v.wb.sheet_mut("Sheet1").unwrap().frozen_rows = 0;
        let rows: Vec<u64> = v.visible_rows(100.0).iter().map(|r| r.0).collect();
        assert_eq!(&rows[..3], &[0, 3, 4]);
        v.set_cursor(at("A1"), false);
        v.move_by(1, 0, false);
        assert_eq!(v.cursor, at("A4"), "arrows skip hidden rows");
        v.set_row_h(0, 50.0);
        assert_eq!(v.hit(5.0, 49.0, 500.0, 300.0), Some(at("A1")));
        v.undo().unwrap();
        assert!(!v.row_hidden(1));
    }

    #[test]
    fn formatting_merges_and_structure() {
        let mut v = view();
        v.select(at("A1"), at("A2"));
        v.toggle("Bold", |s| s.bold, |s, on| s.bold = on).unwrap();
        assert!(v.style(at("A2")).bold);
        v.format("Percent", |s| s.num_format = "0.0%".into()).unwrap();
        assert_eq!(v.shown(at("A1")).0, "100.0%");
        v.step_decimals(false).unwrap();
        assert_eq!(v.shown(at("A1")).0, "100%");
        v.step_decimals(true).unwrap();
        assert_eq!(v.style(at("A1")).num_format, "0.0%");
        v.set_borders("outside").unwrap();
        assert_eq!(v.style(at("A1")).borders, aegis_core::present::BORDER_LEFT | aegis_core::present::BORDER_RIGHT | aegis_core::present::BORDER_TOP);
        v.undo().unwrap();
        assert_eq!(v.style(at("A1")).borders, 0);

        // merge keeps the top-left value and the cursor snaps to it
        v.set_input(at("B1"), "x").unwrap();
        v.set_input(at("C1"), "y").unwrap();
        v.select(at("B1"), at("C2"));
        v.merge_selection().unwrap();
        assert_eq!(v.input(at("C1")), "");
        v.set_cursor(at("C2"), false);
        assert_eq!(v.cursor, at("B1"));
        assert_eq!(v.selection(), Rect::of(at("B1"), at("C2")));
        v.move_by(0, 1, false);
        assert_eq!(v.cursor, at("D1"), "moving right leaves the merged block");
        v.undo().unwrap();
        assert_eq!(v.input(at("C1")), "y");
        assert!(v.look().merges.is_empty());

        // rows inserted above move formulas and formats; undo restores
        v.set_cursor(at("A1"), false);
        v.insert_rows().unwrap();
        assert_eq!(v.input(at("A4")), "=A2+A3");
        assert!(v.style(at("A2")).bold);
        v.undo().unwrap();
        assert_eq!(v.input(at("A3")), "=A1+A2");
        v.redo().unwrap();
        assert_eq!(v.input(at("A4")), "=A2+A3");
        v.set_cursor(at("A1"), false);
        v.delete_rows().unwrap();
        assert_eq!(v.input(at("A3")), "=A1+A2");

        // validation rejects
        v.change_look("Validate", |l| {
            l.validations.push(Validation::parse("1~10", Area::new(at("D1"), at("D9"))).unwrap());
            Ok(())
        })
        .unwrap();
        assert!(v.set_input(at("D2"), "11").is_err());
        assert!(v.set_input(at("D2"), "5").is_ok());

        // sheets
        let name = v.add_sheet().unwrap();
        v.rename_sheet(v.sheet, "Data").unwrap();
        assert_eq!(v.sheet_name(), "Data");
        v.undo().unwrap();
        assert_eq!(v.wb.sheets()[1].name, name);
    }

    #[test]
    fn fill_find_sort_filter_pivot_chart() {
        let mut v = View::new(Workbook::new());
        v.apply(vec![(at("A1"), "1".into()), (at("A2"), "3".into()), (at("B1"), "=A1*2".into())], "seed").unwrap();
        v.fill(Rect::of(at("A1"), at("A2")), Rect::of(at("A1"), at("A5"))).unwrap();
        assert_eq!(v.input(at("A5")), "9", "a linear series");
        v.fill(Rect::of(at("B1"), at("B1")), Rect::of(at("B1"), at("B3"))).unwrap();
        assert_eq!(v.input(at("B3")), "=A3*2", "formulas move");
        v.select(at("C1"), at("C3"));
        v.set_input(at("C1"), "k").unwrap();
        v.fill_down_right(true).unwrap();
        assert_eq!(v.input(at("C3")), "k");

        v.set_cursor(at("A1"), false);
        assert_eq!(v.find("=a3", false), Some(at("B3")));
        assert_eq!(v.replace_all("K", "z").unwrap(), 3);
        assert_eq!(v.input(at("C2")), "z");

        // a table with titles
        let mut t = View::new(Workbook::new());
        let rows = [["Region", "Sales"], ["North", "10"], ["South", "5"], ["North", "7"], ["East", "1"]];
        let mut edits = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            for (c, x) in row.iter().enumerate() {
                edits.push((CellCoord::new(r as u64, c as u32), x.to_string()));
            }
        }
        t.apply(edits, "seed").unwrap();
        t.set_cursor(at("B2"), false);
        t.sort(false).unwrap();
        assert_eq!((t.input(at("A1")), t.input(at("B2")), t.input(at("B5"))), ("Region".into(), "10".into(), "1".into()));
        assert!(t.toggle_filter().unwrap());
        t.filter_column(0, Some("North"), None).unwrap();
        assert_eq!(t.filtered_count(), 2);
        assert!(t.row_hidden(3) || t.row_hidden(2));
        assert_eq!(t.filter_values(0), vec!["East", "North", "South"]);
        t.filter_column(0, None, None).unwrap();
        assert_eq!(t.filtered_count(), 0);

        let p = t.pivot(0, 1, PivotOp::Sum).unwrap();
        assert_eq!(t.sheet_name(), p);
        assert_eq!(t.input(at("B1")), "Sum of Sales");
        assert_eq!((t.input(at("A3")), t.input(at("B3"))), ("North".into(), "17".into()));
        assert_eq!(t.input(at("B5")), "23");
        t.select_sheet(0);
        t.set_cursor(at("A1"), false);
        let i = t.add_chart(ChartKind::Column).unwrap();
        assert_eq!(t.look().charts[i].data, Area::new(at("A1"), at("B5")));
        t.update_chart(i, "Title", |c| c.title = "Sales".into()).unwrap();
        t.remove_chart(i).unwrap();
        assert!(t.look().charts.is_empty());
    }

    #[test]
    fn notes_links_rules_names_and_sql() {
        let mut v = view();
        v.set_note(at("A1"), "check").unwrap();
        assert_eq!(v.look().notes.get(&at("A1")).map(String::as_str), Some("check"));
        assert!(v.set_link(at("A2"), "javascript:alert(1)").is_err());
        v.set_link(at("A2"), "https://example.com").unwrap();
        v.select(at("B1"), at("B3"));
        v.set_validation("yes,no").unwrap();
        assert_eq!(v.list_choices(at("B2")), Some(vec!["yes".to_string(), "no".to_string()]));
        assert!(v.set_input(at("B2"), "maybe").is_err());
        v.set_validation("").unwrap();
        assert!(v.look().validations.is_empty());

        v.select(at("A1"), at("A3"));
        v.add_cond_rule(CondRule::highlight(Area::cell(at("A1")), ">=2", CellStyle { bold: true, ..Default::default() })).unwrap();
        let mut ext = HashMap::new();
        assert!(!v.paint_style(at("A1"), &mut ext).0.bold);
        assert!(v.paint_style(at("A3"), &mut ext).0.bold, "the rule covers the selection");
        let rule = CondRule {
            kind: aegis_core::present::CondKind::Formula,
            criterion: "=A1>1".into(),
            ..CondRule::highlight(Area::cell(at("A1")), "", CellStyle { italic: true, ..Default::default() })
        };
        v.add_cond_rule(rule).unwrap();
        assert!(v.paint_style(at("A2"), &mut ext).0.italic && !v.paint_style(at("A1"), &mut ext).0.italic, "formulas move with the cell");
        assert_eq!(v.clear_cond_rules().unwrap(), 2);

        v.define_name("rate", "0.5").unwrap();
        v.set_input(at("C1"), "=A3*rate").unwrap();
        assert_eq!(v.shown(at("C1")).0, "1.5");
        v.undo().unwrap();
        v.undo().unwrap();
        assert!(v.wb.names().next().is_none());

        let (sheet, res) = v.run_sql("SELECT A FROM Sheet1 WHERE A > 1").unwrap();
        assert_eq!((sheet.as_str(), v.sheet_name().as_str(), res.rows.len()), ("Query1", "Query1", 2));
        v.undo().unwrap();
        assert!(v.wb.sheet("Query1").is_none());
    }
}
