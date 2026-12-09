//! What the window shows and edits, without any Win32: the active sheet, the selection, the
//! scroll position, column geometry, edits with undo/redo (each recorded as a `User` commit),
//! the clipboard as tab-separated text and the status-bar totals. Unit tests run on every OS.

use aegis_core::history::{AuditMeta, CellChange, RawCellState, ENCRYPTED_TEXT};
use aegis_core::{CellCoord, Decimal128, Sheet, Value, Workbook, LOCKED_TEXT};
use std::collections::HashMap;
use std::path::PathBuf;

pub const MAX_ROWS: u64 = 1_048_576;
pub const MAX_COLS: u32 = 16_384;
/// Row height and the width of columns without a schema, in device-independent pixels at 100%
pub const ROW_H: f32 = 25.0;
pub const DEFAULT_COL_W: f32 = 110.0;
const UNDO_LIMIT: usize = 200;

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
}

/// How a value sits in its cell, as in Excel: numbers right, logical values and errors centred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// One undoable step: the cells it changed, before and after.
#[derive(Clone, Debug)]
struct Batch {
    sheet: String,
    label: String,
    cells: Vec<(CellCoord, String, String)>,
}

#[derive(Clone, Copy, Debug, Default)]
struct SheetPos {
    anchor: CellCoord,
    corner: CellCoord,
    cursor: CellCoord,
    top: u64,
    left: u32,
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
    undo: Vec<Batch>,
    redo: Vec<Batch>,
    /// What the last copy put on the clipboard and the inputs (formulas) behind it
    clip: Option<(String, Vec<Vec<String>>)>,
    positions: HashMap<String, SheetPos>,
}

impl View {
    pub fn new(wb: Workbook) -> View {
        let author = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "user".into());
        let mut wb = wb;
        if wb.sheets().is_empty() {
            let _ = wb.add_sheet("Sheet1");
        }
        View {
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
        }
    }

    pub fn sheet(&self) -> &Sheet {
        &self.wb.sheets()[self.sheet]
    }

    pub fn sheet_name(&self) -> String {
        self.sheet().name.clone()
    }

    pub fn select_sheet(&mut self, i: usize) {
        if i >= self.wb.sheets().len() || i == self.sheet {
            return;
        }
        let here = SheetPos { anchor: self.anchor, corner: self.corner, cursor: self.cursor, top: self.top, left: self.left };
        self.positions.insert(self.sheet_name(), here);
        self.sheet = i;
        let p = self.positions.get(&self.sheet_name()).copied().unwrap_or_default();
        (self.anchor, self.corner, self.cursor, self.top, self.left) = (p.anchor, p.corner, p.cursor, p.top, p.left);
        self.focus = self.cursor;
    }

    /// Adds "SheetN" after the last sheet and shows it.
    pub fn add_sheet(&mut self) -> Result<String, String> {
        let mut n = self.wb.sheets().len() + 1;
        while self.wb.sheet(&format!("Sheet{n}")).is_some() {
            n += 1;
        }
        let name = format!("Sheet{n}");
        let i = self.wb.add_sheet(&name)?;
        self.modified = true;
        self.select_sheet(i);
        Ok(name)
    }

    // ---- selection and navigation ------------------------------------------------------------

    pub fn selection(&self) -> Rect {
        Rect::of(self.anchor, self.corner)
    }

    /// Moves the active cell (`extend`: moves the far corner of the selection instead).
    pub fn set_cursor(&mut self, at: CellCoord, extend: bool) {
        let at = CellCoord::new(at.row.min(MAX_ROWS - 1), at.col.min(MAX_COLS - 1));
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

    pub fn move_by(&mut self, dr: i64, dc: i64, extend: bool) {
        let b = self.base(extend);
        let row = (b.row as i64 + dr).clamp(0, MAX_ROWS as i64 - 1) as u64;
        let col = (b.col as i64 + dc).clamp(0, MAX_COLS as i64 - 1) as u32;
        self.set_cursor(CellCoord::new(row, col), extend);
    }

    /// Enter / Tab inside a multi-cell selection walk through it without losing it.
    pub fn step_within(&mut self, dr: i64, dc: i64) {
        let sel = self.selection();
        if sel.cell_count() == 1 {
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

    // ---- geometry (device-independent pixels, zoom applied) ----------------------------------

    pub fn col_w(&self, c: u32) -> f32 {
        self.sheet().columns.get(c as usize).map_or(DEFAULT_COL_W, |s| s.width_px.clamp(8, 2000) as f32) * self.zoom
    }

    pub fn set_col_w(&mut self, c: u32, w: f32) {
        let px = (w / self.zoom).round().clamp(8.0, 2000.0) as u32;
        let name = self.sheet_name();
        if let Some(sh) = self.wb.sheet_mut(&name) {
            while sh.columns.len() <= c as usize {
                let i = sh.columns.len() as u32;
                sh.columns.push(aegis_core::ColumnSchema::new(i));
            }
            sh.columns[c as usize].width_px = px;
            self.modified = true;
        }
    }

    pub fn row_h(&self) -> f32 {
        ROW_H * self.zoom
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
            out.push((c, x, w));
            x += w;
            c += 1;
        }
        let mut c = self.left.max(fc);
        while x < width && c < MAX_COLS {
            let w = self.col_w(c);
            out.push((c, x, w));
            x += w;
            c += 1;
        }
        out
    }

    /// Rows on screen for a pane `height` tall: (row, y), frozen rows first.
    pub fn visible_rows(&self, height: f32) -> Vec<(u64, f32)> {
        let (fr, _) = self.frozen();
        let h = self.row_h();
        let mut out = Vec::new();
        let mut y = 0.0;
        let rows = (0..fr).chain(self.top.max(fr)..MAX_ROWS);
        for r in rows {
            if y >= height {
                break;
            }
            out.push((r, y));
            y += h;
        }
        out
    }

    /// The cell under a point of the cell area (origin at its top-left corner).
    pub fn hit(&self, x: f32, y: f32, width: f32, height: f32) -> Option<CellCoord> {
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let col = self.visible_cols(width).into_iter().find(|&(_, cx, w)| x >= cx && x < cx + w)?.0;
        let h = self.row_h();
        let row = self.visible_rows(height).into_iter().find(|&(_, ry)| y >= ry && y < ry + h)?.0;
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
            let per_page = (((height / self.row_h()).floor() as u64).saturating_sub(fr)).max(1);
            if at.row < self.top {
                self.top = at.row;
            } else if at.row >= self.top + per_page {
                self.top = at.row + 1 - per_page;
            }
        }
    }

    pub fn scroll_by(&mut self, rows: i64, cols: i64) {
        let (fr, fc) = self.frozen();
        self.top = (self.top as i64 + rows).clamp(fr as i64, MAX_ROWS as i64 - 1) as u64;
        self.left = (self.left as i64 + cols).clamp(fc as i64, MAX_COLS as i64 - 1) as u32;
    }

    /// Rows that fit in a cell area `height` tall (Page Up / Page Down).
    pub fn page_rows(&self, height: f32) -> i64 {
        (((height / self.row_h()).floor() as i64) - self.frozen().0 as i64 - 1).max(1)
    }

    // ---- cell content -------------------------------------------------------------------------

    /// What the formula bar and the in-cell editor start with.
    pub fn input(&self, at: CellCoord) -> String {
        let s = self.sheet();
        if let Some(cs) = s.column(at.col).filter(|c| c.encrypted) {
            if !self.wb.is_key_unlocked(&cs.key_id) && (s.cell(at).is_some() || s.blob(at).is_some()) {
                return LOCKED_TEXT.into();
            }
        }
        s.cell(at).map(|c| c.input.clone()).unwrap_or_default()
    }

    /// Text shown in a cell and how it is aligned.
    pub fn shown(&self, at: CellCoord) -> (String, Align) {
        let s = self.sheet();
        if s.is_encrypted(at.col) && (s.cell(at).is_some() || s.blob(at).is_some()) && self.input(at) == LOCKED_TEXT {
            return (LOCKED_TEXT.into(), Align::Left);
        }
        let v = s.value(at);
        let align = match &v {
            Value::Int(..) | Value::Double(..) | Value::Decimal(..) | Value::Date(_) => Align::Right,
            Value::Bool(_) | Value::Error(_) => Align::Center,
            _ => Align::Left,
        };
        (v.display(), align)
    }

    pub fn is_error(&self, at: CellCoord) -> bool {
        self.sheet().value(at).is_error()
    }

    // ---- edits, undo and redo ----------------------------------------------------------------

    /// Sets several cells of the active sheet as one undoable step and one commit. Either every
    /// cell is accepted or nothing changes. Returns the number of cells that changed.
    pub fn apply(&mut self, edits: Vec<(CellCoord, String)>, label: &str) -> Result<usize, String> {
        let sheet = self.sheet_name();
        let cells = self.write(&sheet, edits)?;
        if cells.is_empty() {
            return Ok(0);
        }
        let n = cells.len();
        self.undo.push(Batch { sheet, label: label.to_string(), cells });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        Ok(n)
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
        let Some(b) = (if back { self.undo.pop() } else { self.redo.pop() }) else { return Ok(None) };
        let edits = b.cells.iter().map(|(at, before, after)| (*at, if back { before.clone() } else { after.clone() })).collect();
        if let Err(e) = self.write(&b.sheet, edits) {
            if back {
                self.undo.push(b)
            } else {
                self.redo.push(b)
            };
            return Err(e);
        }
        if let Some(i) = self.wb.sheet_index(&b.sheet) {
            self.select_sheet(i);
        }
        let first = b.cells.first().map(|c| c.0).unwrap_or_default();
        let last = b.cells.last().map(|c| c.0).unwrap_or_default();
        let (r0, c0) = b.cells.iter().fold((first.row, first.col), |(r, c), x| (r.min(x.0.row), c.min(x.0.col)));
        let (r1, c1) = b.cells.iter().fold((last.row, last.col), |(r, c), x| (r.max(x.0.row), c.max(x.0.col)));
        self.select(CellCoord::new(r0, c0), CellCoord::new(r1, c1));
        let label = b.label.clone();
        if back {
            self.redo.push(b)
        } else {
            self.undo.push(b)
        };
        Ok(Some(label))
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|b| b.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|b| b.label.as_str())
    }

    // ---- clipboard ---------------------------------------------------------------------------

    /// Tab-separated values of the selection (what other programs get) and remembers the inputs
    /// behind it, so pasting back here keeps formulas.
    pub fn copy(&mut self) -> String {
        let sel = self.clip_rect(self.selection());
        let mut shown = Vec::new();
        let mut inputs = Vec::new();
        for r in sel.r0..=sel.r1 {
            let at = |c| CellCoord::new(r, c);
            shown.push((sel.c0..=sel.c1).map(|c| self.shown(at(c)).0).collect::<Vec<_>>());
            inputs.push((sel.c0..=sel.c1).map(|c| self.input(at(c))).collect::<Vec<_>>());
        }
        let text = to_tsv(&shown);
        self.clip = Some((text.clone(), inputs));
        text
    }

    /// Pastes clipboard text at the active cell. A single value fills the whole selection.
    pub fn paste(&mut self, text: &str) -> Result<usize, String> {
        let grid = match &self.clip {
            Some((t, inputs)) if normalize(t) == normalize(text) => inputs.clone(),
            _ => parse_tsv(text),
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
        let mut edits = Vec::new();
        if single {
            for r in target.r0..=target.r1 {
                for c in target.c0..=target.c1 {
                    edits.push((CellCoord::new(r, c), grid[0][0].clone()));
                }
            }
        } else {
            for (dr, row) in grid.iter().enumerate() {
                for (dc, text) in row.iter().enumerate() {
                    let (r, c) = (sel.r0 + dr as u64, sel.c0 as u64 + dc as u64);
                    if r < MAX_ROWS && c < MAX_COLS as u64 {
                        edits.push((CellCoord::new(r, c as u32), text.clone()));
                    }
                }
            }
            let (h, w) = (grid.len() as u64, grid.iter().map(Vec::len).max().unwrap_or(1) as u32);
            self.select(CellCoord::new(sel.r0, sel.c0), CellCoord::new(sel.r0 + h - 1, sel.c0 + w - 1));
        }
        self.apply(edits, &format!("Paste into {}", CellCoord::new(sel.r0, sel.c0).to_a1()))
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
        for (at, _) in s.cells().filter(|(at, _)| sel.contains(**at)) {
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
        let text = v.copy();
        assert_eq!(text, "1\r\n2\r\n3\r\n");
        v.set_cursor(at("C1"), false);
        assert_eq!(v.paste(&text).unwrap(), 3);
        assert_eq!(v.input(at("C3")), "=A1+A2", "pasting our own copy keeps the formula");
        assert_eq!(v.selection(), Rect::of(at("C1"), at("C3")));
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
        v.add_sheet().unwrap();
        assert_eq!((v.sheet_name().as_str(), v.cursor), ("Sheet2", CellCoord::default()));
        v.select_sheet(0);
        assert_eq!(v.cursor, at("Z100"), "each sheet keeps its own selection");
    }
}
