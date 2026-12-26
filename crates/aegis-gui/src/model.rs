//! What the window shows and edits, without any Win32: the active sheet, the selection, the
//! scroll position, row and column geometry (heights, hidden and filtered rows, merged cells),
//! edits with undo/redo (cell edits are recorded as `User` commits; formatting and structural
//! changes are undone from snapshots), the clipboard as tab-separated text, fill, find and
//! replace, sorting, pivot summaries, charts and the status-bar totals. Unit tests run on every OS.

use crate::nav::{Nav, Place};
use crate::recent::Recent;
use aegis_core::autofill::{cycle_index, fill_value, FillMode, Seed};
use aegis_core::autofilter::Condition;
use aegis_core::changes::ChangeSet;
use aegis_core::contract::{Contract, ContractReport};
use aegis_core::formula::ops;
use aegis_core::formula::rewrite::{translate, transpose};
use aegis_core::history::{AuditMeta, CellChange, RawCellState, ENCRYPTED_TEXT};
use aegis_core::iterate::Iteration;
use aegis_core::lineage::FormulaGraph;
use aegis_core::optimize::{self, OptimizeOptions, OptimizeReport};
use aegis_core::outline::SmartOutline;
use aegis_core::packages::ExtensionMap;
use aegis_core::page::SheetState;
use aegis_core::pivot::{PivotPlan, PivotTable};
use aegis_core::present::{Area, AutoFilter, CellStyle, Chart, ChartData, ChartKind, CondLook, CondRule, Extents, HAlign, Look, Validation, ValidationKind};
use aegis_core::sql::SqlResult;
use aegis_core::structure::Layout;
use aegis_core::tidy::TidyResult;
use aegis_core::value::{col_index, col_name};
use aegis_core::{CellCoord, Decimal128, Sheet, StrongType, Value, Workbook, LOCKED_TEXT};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_ROWS: u64 = 1_048_576;
pub const MAX_COLS: u32 = 16_384;
/// Default row height and the width of columns without a schema, in device-independent pixels at 100%
pub const ROW_H: f32 = 25.0;
pub const DEFAULT_COL_W: f32 = 110.0;
const UNDO_LIMIT: usize = 200;
/// Most cells one formatting command touches.
const FORMAT_LIMIT: u64 = 2_000_000;

static REV: AtomicU64 = AtomicU64::new(1);

fn next_rev() -> u64 {
    REV.fetch_add(1, Ordering::Relaxed)
}

/// Cell formats picked up by the format painter.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Formats {
    pub rows: u64,
    pub cols: u32,
    /// row-major
    pub styles: Vec<Option<CellStyle>>,
}

/// A change of the presentation made together with cell edits.
type LookFn<'a> = &'a dyn Fn(&mut Look) -> Result<(), String>;

/// The most different values the list of a filter shows.
pub const FILTER_VALUES: usize = 10_000;

/// Revision, sheet and the rows and columns in use then.
type UsedSize = (u64, usize, (u64, u32));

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

pub use aegis_core::pivot::PivotOp;

/// One undoable step. Cell edits are replayed through the workbook (and recorded as commits);
/// formatting restores the sheet's presentation; structural edits restore a full snapshot.
#[derive(Clone, Debug)]
struct Step {
    label: String,
    sheet: String,
    cells: Vec<(CellCoord, String, String)>,
    look: Option<Box<(Look, Look)>>,
    layout: Option<Box<(Layout, Layout)>>,
    /// package data (the database schema) before and after, when the step changed it
    data: Option<Box<(ExtensionMap, ExtensionMap)>>,
    /// cells a script wrote, so that undo and redo reach the history too
    written: Vec<(String, CellCoord)>,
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
    /// the values as input text (Paste Special > Values)
    values: Vec<Vec<String>>,
    styles: Vec<Vec<Option<CellStyle>>>,
    origin: CellCoord,
}

/// What Paste Special takes from the copied cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteMode {
    Values,
    Formulas,
    Formats,
    Transpose,
}

/// Turns of a wheel in whole lines. A touch pad and a fine wheel send many small turns: what is less
/// than a line is kept for the next one.
#[derive(Clone, Copy, Debug, Default)]
pub struct Turns(f32);

impl Turns {
    pub fn lines(&mut self, turned: f32) -> i64 {
        // turning back starts anew
        if self.0 * turned < 0.0 {
            self.0 = 0.0;
        }
        self.0 += turned;
        // 40 / 120 three times over is a line
        let whole = (self.0 + 0.001 * self.0.signum()).trunc();
        self.0 -= whole;
        whole as i64
    }
}

/// What painting works out from the active sheet, kept while nothing changes.
#[derive(Default)]
struct Painted {
    /// revisions of the view and of the workbook, and the sheet
    key: (u64, u64, usize),
    /// points of the scales and icon sets
    extents: Extents,
    /// what the conditional formats add to the cells shown lately
    looks: Recent<CellCoord, CondLook>,
    charts: Vec<(Chart, Rc<ChartData>)>,
}

type KeptGraph = ((u64, u64), Rc<FormulaGraph>);

/// Cells whose conditional formats are kept before the older ones go
const KEPT_LOOKS: usize = 10_000;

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
    /// Changes with every edit; views and caches of the data key on it
    pub rev: u64,
    /// the used size of a sheet at a revision, for painting
    used: std::cell::Cell<Option<UsedSize>>,
    /// whether the names of a sheet's columns are its titles at a revision, for painting charts
    named: std::cell::Cell<Option<(u64, usize, bool)>>,
    /// what painting worked out from the sheet
    painted: std::cell::RefCell<Painted>,
    /// the formula graph at a revision of the view and of the workbook
    graph: std::cell::RefCell<Option<KeptGraph>>,
    /// Smart Outline (runs of one column folded into summary rows) of one sheet
    pub outline: Option<SmartOutline>,
    /// Colour new borders get (None = automatic)
    pub border_rgb: Option<u32>,
    /// Back / forward through the places visited
    pub nav: Nav,
}

/// What the chart editor changes in one step.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartEdit {
    pub title: String,
    pub kind: ChartKind,
    /// sheet the data is on; empty = the chart's own sheet
    pub sheet: String,
    pub data: Area,
    /// columns (rows when switched) of the data that are not drawn
    pub skip: Vec<u64>,
    pub series_names: Vec<String>,
    pub width: u32,
    pub height: u32,
    pub legend: bool,
    pub grid: bool,
    pub labels: bool,
    pub switch_rc: bool,
    /// titles of the category and the value axis
    pub axis_titles: (String, String),
}

/// `A1:C10` (also `$A$1:$C$10`, `Sheet!A1:C10`) as the sheet it is on (empty = `own`, the chart's
/// sheet) and an area.
pub fn parse_area(text: &str, own: &str, wb: &Workbook) -> Result<(String, Area), String> {
    let t = text.trim();
    let (sheet, addr) = match t.rsplit_once('!') {
        Some((s, a)) => {
            let s = s.trim();
            let s = s.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')).map_or_else(|| s.to_string(), |s| s.replace("''", "'"));
            let s = wb.sheet(&s).map(|s| s.name.clone()).ok_or_else(|| format!("'{s}' 시트가 없습니다"))?;
            (if s.eq_ignore_ascii_case(own) { String::new() } else { s }, a.replace('$', ""))
        }
        None => (String::new(), t.replace('$', "")),
    };
    let (a, b) = addr.split_once(':').unwrap_or((&addr, &addr));
    match (CellCoord::from_a1(a.trim()), CellCoord::from_a1(b.trim())) {
        (Some(a), Some(b)) if Area::new(a, b).cell_count() >= 2 => Ok((sheet, Area::new(a, b))),
        (Some(_), Some(_)) => Err("데이터 범위는 두 칸 이상이어야 합니다".into()),
        _ => Err(format!("'{}'은(는) 셀 범위가 아닙니다 (예: A1:C10)", text.trim())),
    }
}

/// The range of a chart as `parse_area` reads it.
pub fn area_text(ch: &Chart) -> String {
    match ch.sheet.as_str() {
        "" => ch.data.label(),
        s => format!("'{}'!{}", s.replace('\'', "''"), ch.data.label()),
    }
}

/// `C, E` as columns of `data`, or `3, 5` as rows when each series is a row.
pub fn parse_skip(text: &str, data: Area, by_row: bool) -> Result<Vec<u64>, String> {
    let mut out = Vec::new();
    for w in text.split([',', ' ']).filter(|w| !w.is_empty()) {
        let line = if by_row { w.parse::<u64>().ok().and_then(|r| r.checked_sub(1)) } else { col_index(&w.to_ascii_uppercase()).map(u64::from) };
        let (a, z) = if by_row { (data.r0, data.r1) } else { (data.c0 as u64, data.c1 as u64) };
        match line {
            Some(l) if (a..=z).contains(&l) => out.push(l),
            _ if by_row => return Err(format!("그리지 않을 행 '{w}'이(가) 데이터 범위에 없습니다 (행 번호를 쉼표로 구분해 적으세요)")),
            _ => return Err(format!("그리지 않을 열 '{w}'이(가) 데이터 범위에 없습니다 (열 문자를 쉼표로 구분해 적으세요)")),
        }
    }
    Ok(out)
}

/// The inverse of `parse_skip`.
pub fn skip_text(ch: &Chart) -> String {
    let by_row = ch.by_row();
    ch.skip.iter().map(|l| if by_row { (l + 1).to_string() } else { col_name(*l as u32) }).collect::<Vec<_>>().join(", ")
}

/// `480 x 300` (also `480,300` or `480*300`) as a chart size within 120..4000 px.
pub fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let nums: Vec<u32> = text.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    match nums[..] {
        [w, h] if (120..=4000).contains(&w) && (120..=4000).contains(&h) => Ok((w, h)),
        _ => Err("크기는 '너비 x 높이'로, 각각 120~4000 픽셀로 적으세요 (예: 480 x 300)".into()),
    }
}

/// Series names typed as a comma-separated list (empty entries keep the header of the data).
pub fn parse_series_names(text: &str) -> Vec<String> {
    let names: Vec<String> = text.split(',').map(|s| s.trim().to_string()).collect();
    if names.iter().all(String::is_empty) {
        Vec::new()
    } else {
        names
    }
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
            rev: next_rev(),
            used: Default::default(),
            named: Default::default(),
            painted: Default::default(),
            graph: Default::default(),
            outline: None,
            border_rgb: None,
            nav: Nav::default(),
        };
        v.sheet = v.shown_sheets().first().copied().unwrap_or(0);
        v.refilter();
        v
    }

    /// The sheets with a tab: all but the hidden ones, and the active one even when it is hidden.
    pub fn shown_sheets(&self) -> Vec<usize> {
        self.wb.sheets().iter().enumerate().filter(|(i, s)| *i == self.sheet || !s.look.page.hidden()).map(|(i, _)| i).collect()
    }

    /// Hides the active sheet and moves to a neighbour, or shows it again.
    pub fn hide_sheet(&mut self, hide: bool) -> Result<(), String> {
        let next = self.wb.sheets().iter().enumerate().filter(|(i, s)| *i != self.sheet && !s.look.page.hidden()).map(|(i, _)| i);
        let next = next.min_by_key(|i| (i.abs_diff(self.sheet), *i < self.sheet));
        if hide && next.is_none() {
            return Err("마지막으로 보이는 시트는 숨길 수 없습니다".into());
        }
        self.change_look(if hide { "Hide sheet" } else { "Show sheet" }, |l| {
            l.page.state = if hide { SheetState::Hidden } else { SheetState::Visible };
            Ok(())
        })?;
        if let Some(i) = next.filter(|_| hide) {
            self.select_sheet(i);
        }
        Ok(())
    }

    /// Shows every hidden sheet; returns how many there were.
    pub fn show_all_sheets(&mut self) -> Result<usize, String> {
        let hidden: Vec<String> = self.wb.sheets().iter().filter(|s| s.look.page.hidden()).map(|s| s.name.clone()).collect();
        if !hidden.is_empty() {
            self.change_layout("Show sheets", |wb| {
                hidden.iter().filter_map(|n| wb.sheet_mut(n).map(|s| s.look.page.state = SheetState::Visible)).for_each(drop);
                Ok(())
            })?;
        }
        Ok(hidden.len())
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
        self.change_layout(&format!("Rename sheet {old}"), |wb| {
            wb.rename_sheet(&old, name)?;
            #[cfg(windows)]
            {
                aegis_bi::rename_sheet_references(wb, &old, name.trim())?;
                aegis_db::schema::rename_table_references(wb, &old, name.trim());
            }
            Ok(())
        })?;
        if let Some(p) = self.positions.remove(&old) {
            self.positions.insert(name.trim().to_string(), p);
        }
        self.nav.rename(&old, name.trim());
        Ok(())
    }

    pub fn delete_sheet(&mut self, i: usize) -> Result<(), String> {
        let name = self.wb.sheets().get(i).map(|s| s.name.clone()).ok_or("No such sheet")?;
        self.change_layout(&format!("Delete sheet {name}"), |wb| {
            #[cfg(windows)]
            {
                if aegis_bi::load_dashboard(wb, &name).is_some() {
                    aegis_bi::remove_dashboard(wb, &name)?;
                }
                if aegis_db::load_schema(wb).table(&name).is_some() {
                    aegis_db::unregister_table(wb, &name)?;
                }
            }
            wb.delete_sheet(&name)
        })?;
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

    // ---- back and forward --------------------------------------------------------------------

    /// Where the view is now: sheet, selection and scroll position.
    pub fn place(&self) -> Place {
        Place { sheet: self.sheet_name(), anchor: self.anchor, corner: self.corner, cursor: self.cursor, top: self.top, left: self.left }
    }

    /// Remembers the current place (a new sheet or a long jump becomes a step to go back to).
    pub fn note_place(&mut self) {
        let p = self.place();
        self.nav.note(p);
    }

    /// Goes back (`forward` false) or forward to a remembered place; returns its label.
    pub fn go(&mut self, forward: bool) -> Option<String> {
        let now = self.place();
        let sheets: Vec<String> = self.wb.sheets().iter().map(|s| s.name.clone()).collect();
        let exists = |s: &str| sheets.iter().any(|n| n == s);
        let p = if forward { self.nav.forward(now, exists) } else { self.nav.back(now, exists) }?;
        if let Some(i) = self.wb.sheet_index(&p.sheet) {
            self.select_sheet(i);
        }
        (self.anchor, self.corner, self.cursor, self.top, self.left) = (p.anchor, p.corner, p.cursor, p.top, p.left);
        self.focus = p.cursor;
        Some(p.label())
    }

    /// Changes everything the chart editor shows in one undoable step.
    pub fn edit_chart(&mut self, i: usize, e: ChartEdit) -> Result<(), String> {
        self.update_chart(i, "Edit chart", |c| {
            let by_row = c.by_row();
            let pie = |k: ChartKind| matches!(k, ChartKind::Pie | ChartKind::Doughnut);
            let (moved, was_pie) = ((&c.sheet, c.data) != (&e.sheet, e.data), pie(c.kind));
            c.title = e.title.trim().to_string();
            (c.x_title, c.y_title) = (e.axis_titles.0.trim().to_string(), e.axis_titles.1.trim().to_string());
            if c.kind != e.kind {
                // the type asked for holds for every series
                c.marks.clear();
            }
            c.kind = e.kind;
            (c.sheet, c.data) = (e.sheet, e.data);
            c.skip = e.skip;
            c.series_names = e.series_names;
            (c.width, c.height) = (e.width, e.height);
            (c.legend, c.grid, c.labels, c.switch_rc) = (e.legend, e.grid, e.labels, e.switch_rc);
            // what an imported chart said about its cells holds for those cells only
            if moved || c.by_row() != by_row {
                c.titles = None;
            }
            if c.by_row() != by_row || pie(c.kind) != was_pie {
                c.colors.clear();
            }
        })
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
        self.look().hidden_rows.contains(&r) || self.filtered.contains(&r) || self.outline_here().is_some_and(|o| o.hides(r))
    }

    /// The Smart Outline when it belongs to the active sheet.
    pub fn outline_here(&self) -> Option<&SmartOutline> {
        self.outline.as_ref().filter(|o| o.sheet == self.sheet().name)
    }

    /// The used size of the sheet as painted last: counting goes through every cell, so it is done
    /// once per change.
    pub fn used_size(&self) -> (u64, u32) {
        if let Some((rev, sheet, size)) = self.used.get() {
            if (rev, sheet) == (self.rev, self.sheet) {
                return size;
            }
        }
        let size = self.sheet().used_size();
        self.used.set(Some((self.rev, self.sheet, size)));
        size
    }

    /// What painting worked out before, emptied if anything changed since.
    fn painted(&self) -> std::cell::RefMut<'_, Painted> {
        let mut p = self.painted.borrow_mut();
        let key = (self.rev, self.wb.revision(), self.sheet);
        if p.key != key {
            *p = Painted { key, ..Default::default() };
        }
        p
    }

    /// The graph of the formulas as they are now.
    pub fn graph(&self) -> Rc<FormulaGraph> {
        let key = (self.rev, self.wb.revision());
        let mut kept = self.graph.borrow_mut();
        match kept.as_ref() {
            Some((k, g)) if *k == key => g.clone(),
            _ => {
                let g = Rc::new(self.wb.formula_graph());
                *kept = Some((key, g.clone()));
                g
            }
        }
    }

    /// Painting works everything out again, after a change that is not in the workbook.
    pub fn forget_painted(&self) {
        *self.painted.borrow_mut() = Painted::default();
    }

    /// What a chart of the sheet plots, for painting.
    pub fn plotted(&self, chart: &Chart) -> Rc<ChartData> {
        if let Some((_, d)) = self.painted().charts.iter().find(|(c, _)| c == chart) {
            return d.clone();
        }
        let d = Rc::new(self.chart_data(chart));
        let mut p = self.painted();
        // a chart being changed leaves its earlier forms behind
        if p.charts.len() > 100 {
            p.charts.clear();
        }
        p.charts.push((chart.clone(), d.clone()));
        d
    }

    /// What a chart of the sheet plots.
    pub fn chart_data(&self, chart: &Chart) -> ChartData {
        let i = if chart.sheet.is_empty() { Some(self.sheet) } else { self.wb.sheets().iter().position(|s| s.name.eq_ignore_ascii_case(&chart.sheet)) };
        let Some((i, sh)) = i.and_then(|i| Some((i, self.wb.sheets().get(i)?))) else { return ChartData::default() };
        let named = match self.named.get() {
            Some((rev, sheet, named)) if (rev, sheet) == (self.rev, i) => named,
            _ => sh.names_are_titles(),
        };
        self.named.set(Some((self.rev, i, named)));
        sh.chart_data_with(chart, named)
    }

    /// After an edit: marks the workbook changed, moves the revision on and regroups the outline.
    pub fn touch(&mut self) {
        self.modified = true;
        self.rev = next_rev();
        if let Some(o) = &self.outline {
            self.outline = o.rebuilt(&self.wb);
        }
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
        loop {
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

    /// A cell with content of any kind.
    pub fn filled(&self, at: CellCoord) -> bool {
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
        let filled_row = |row: u64, r: &Rect| (r.c0.saturating_sub(1)..=(r.c1 + 1).min(MAX_COLS - 1)).any(|c| self.filled(CellCoord::new(row, c)));
        let filled_col = |col: u32, r: &Rect| (r.r0..=r.r1).any(|row| self.filled(CellCoord::new(row, col)));
        loop {
            // rows as far as they go, then a column on each side, until neither finds anything
            while r.r0 > 0 && filled_row(r.r0 - 1, &r) {
                r.r0 -= 1;
            }
            while r.r1 + 1 < MAX_ROWS && filled_row(r.r1 + 1, &r) {
                r.r1 += 1;
            }
            let left = r.c0 > 0 && filled_col(r.c0 - 1, &r);
            let right = r.c1 + 1 < MAX_COLS && filled_col(r.c1 + 1, &r);
            if !left && !right {
                return r;
            }
            r.c0 -= u32::from(left);
            r.c1 += u32::from(right);
        }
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
                // Work backwards from the target. Jumping to XFD used to re-sum
                // the entire remaining range for every column scrolled.
                let fixed: f32 = (0..fc).map(|c| self.col_w(c)).sum();
                let mut x = fixed + self.col_w(at.col);
                let mut left = at.col;
                while left > self.left {
                    x += self.col_w(left - 1);
                    if x > width {
                        break;
                    }
                    left -= 1;
                }
                self.left = left;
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
        s.column(at.col)
            .filter(|c| c.encrypted)
            .is_some_and(|cs| !self.wb.is_key_unlocked(&cs.key_id) && (s.cell(at).is_some() || s.blob(at).is_some()) && s.is_encrypted_cell(at))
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

    /// The style a cell is drawn with, its own plus what conditional formats add, and the data bar
    /// and icon they ask for.
    pub fn paint_style(&self, at: CellCoord) -> (CellStyle, CondLook) {
        let s = self.sheet();
        let mut st = s.look.style(at).cloned().unwrap_or_default();
        if s.look.cond_rules.is_empty() {
            return (st, CondLook::default());
        }
        let mut painted = self.painted();
        let Painted { extents, looks, .. } = &mut *painted;
        looks.turn(KEPT_LOOKS);
        let formula = |crit: &str, origin: CellCoord, cell: CellCoord| {
            let src = if crit.starts_with('=') { crit.to_string() } else { format!("={crit}") };
            let moved = translate(&src, cell.row as i64 - origin.row as i64, cell.col as i64 - origin.col as i64);
            self.wb.evaluate(&s.name, &moved).is_ok_and(|v| truthy(&v))
        };
        let make = || Some(s.look.cond_style(at, &s.value(at), &|c| s.value(c), &formula, extents));
        let look = looks.get_or(at, |_| true, make).cloned().unwrap_or_default();
        if let Some(c) = &look.style {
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
        (st, look)
    }

    // ---- edits, undo and redo ----------------------------------------------------------------

    fn push(&mut self, step: Step) {
        self.undo.push(step);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.touch();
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
            let after = sh.look.clone();
            if before.filter != after.filter || before.hidden_rows != after.hidden_rows {
                self.wb.recalc();
            }
            look = Some(Box::new((before, after)));
        }
        if cells.is_empty() && look.is_none() {
            return Ok(0);
        }
        let n = cells.len();
        self.push(Step { label: label.to_string(), sheet, cells, look, layout: None, data: None, written: Vec::new(), sel: None });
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
        if before.filter != after.filter || before.hidden_rows != after.hidden_rows {
            self.wb.recalc();
        }
        let look = Some(Box::new((before, after)));
        self.push(Step { label: label.to_string(), sheet: name, cells: Vec::new(), look, layout: None, data: None, written: Vec::new(), sel: Some(sel) });
        self.refilter();
        Ok(())
    }

    /// Turns the calculation of circular references on with `count, change`, or off with nothing.
    pub fn set_iteration(&mut self, text: &str) -> Result<String, String> {
        let old = self.wb.iteration();
        let it = Iteration::parse(text, old)?;
        self.wb.set_iteration(it);
        self.wb.restart_iterations();
        self.wb.recalc();
        self.touch();
        Ok(if it.on {
            format!("순환 참조를 최대 {}번, 변화가 {} 미만일 때까지 계산합니다", it.count, it.delta)
        } else {
            "반복 계산을 껐습니다. 순환 참조는 #CYCLE!로 보입니다".into()
        })
    }

    /// A structural edit (rows, columns, sheets) as one undoable step.
    pub fn change_layout(&mut self, label: &str, f: impl FnOnce(&mut Workbook) -> Result<(), String>) -> Result<(), String> {
        let before = self.wb.capture_layout();
        let data_before = self.wb.extensions.clone();
        if let Err(e) = f(&mut self.wb) {
            self.wb.extensions = data_before;
            self.wb.restore_layout(before);
            return Err(e);
        }
        let after = self.wb.capture_layout();
        let data = (self.wb.extensions != data_before).then(|| Box::new((data_before, self.wb.extensions.clone())));
        let sel = self.selection();
        self.push(Step {
            label: label.to_string(),
            sheet: self.sheet_name(),
            cells: Vec::new(),
            look: None,
            layout: Some(Box::new((before, after))),
            data,
            written: Vec::new(),
            sel: Some(sel),
        });
        self.sheet = self.sheet.min(self.wb.sheets().len() - 1);
        self.refilter();
        Ok(())
    }

    /// Applies what a script or query produced (cells, new sheets, charts) as one undoable step
    /// and records the written cells in the history. Returns the number of cells written.
    pub fn apply_changes(&mut self, label: &str, changes: &ChangeSet) -> Result<usize, String> {
        let mut seen = BTreeSet::new();
        let written: Vec<(String, CellCoord)> =
            changes.cells.iter().filter(|w| seen.insert((w.sheet.clone(), w.at.row, w.at.col))).map(|w| (w.sheet.clone(), w.at)).collect();
        let states = self.states(&written);
        self.change_layout(label, |wb| changes.apply(wb).map(|_| ()))?;
        let n = written.len();
        self.record(label, states);
        if let Some(step) = self.undo.last_mut() {
            step.written = written;
        }
        self.touch();
        Ok(n)
    }

    fn states(&self, cells: &[(String, CellCoord)]) -> Vec<(String, CellCoord, RawCellState)> {
        cells.iter().map(|(sheet, at)| (sheet.clone(), *at, self.wb.history_state(sheet, *at))).collect()
    }

    /// Commits to the history the cells that differ from the captured states.
    fn record(&mut self, label: &str, before: Vec<(String, CellCoord, RawCellState)>) {
        let changes: Vec<CellChange> = before
            .into_iter()
            .map(|(sheet, at, state)| self.change(&sheet, at, state))
            .filter(|c| c.encrypted || c.before.exists != c.after.exists || c.before.raw_input != c.after.raw_input)
            .collect();
        if changes.is_empty() {
            return;
        }
        let msg = format!("{label} ({} cells)", changes.len());
        let meta = AuditMeta { actor_id: self.author.clone(), ..Default::default() };
        self.wb.history.record_commit("main", &self.author, "User", msg, changes, meta);
    }

    pub fn set_input(&mut self, at: CellCoord, text: &str) -> Result<usize, String> {
        let text = if text.trim_start().starts_with('=') { text.trim() } else { text };
        self.apply_typed(vec![(at, text.to_string())], &format!("Edit {}", at.to_a1()))
    }

    /// `apply` for text as people type it: `1,000` is a number, and is shown that way.
    fn apply_typed(&mut self, mut edits: Vec<(CellCoord, String)>, label: &str) -> Result<usize, String> {
        let mut formats = Vec::new();
        for (at, text) in &mut edits {
            let (typed, format) = self.sheet().as_entered(*at, text);
            formats.extend(format.map(|f| (*at, f)));
            *text = typed.into_owned();
        }
        if formats.is_empty() {
            return self.apply(edits, label);
        }
        self.apply_full(
            edits,
            label,
            Some(&move |look: &mut Look| {
                for (at, f) in &formats {
                    look.styles.set(*at, CellStyle { num_format: f.clone(), ..look.style(*at).cloned().unwrap_or_default() });
                }
                Ok(())
            }),
        )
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
        self.touch();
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
            let states = self.states(&st.written);
            if let Some(d) = &st.data {
                self.wb.extensions = if back { d.0.clone() } else { d.1.clone() };
            }
            self.wb.restore_layout(if back { l.0.clone() } else { l.1.clone() });
            self.sheet = self.sheet.min(self.wb.sheets().len() - 1);
            let verb = if back { "Undo" } else { "Redo" };
            self.record(&format!("{verb} {}", st.label), states);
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
                    if lk.0.filter != lk.1.filter || lk.0.hidden_rows != lk.1.hidden_rows {
                        self.wb.recalc();
                    }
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
        self.touch();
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

    /// The selected cells, with whole rows or columns cut
    /// down to the used part of the sheet.
    fn edit_rect(&self) -> Rect {
        let mut r = self.selection();
        let (rows, cols) = self.sheet().used_size();
        if r.rows() == MAX_ROWS {
            r.r1 = rows.saturating_sub(1).max(r.r0);
        }
        if r.cols() == MAX_COLS {
            r.c1 = cols.saturating_sub(1).max(r.c0);
        }
        r
    }

    /// Changes the style of every selected cell as one undoable step.
    pub fn format(&mut self, label: &str, f: impl Fn(&mut CellStyle)) -> Result<(), String> {
        let r = self.edit_rect();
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
        let r = self.edit_rect();
        if r.cell_count() > FORMAT_LIMIT {
            return Err(format!("Format at most {FORMAT_LIMIT} cells at once"));
        }
        let kind = kind.to_string();
        let rgb = self.border_rgb;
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
                    st.pens[i] = Pen { pattern, rgb };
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
        let r = self.edit_rect();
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
        let sel = self.edit_rect();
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
        let sel = self.edit_rect();
        let name = self.sheet_name();
        self.change_layout(&format!("Delete {} column(s)", sel.cols()), |wb| wb.delete_cols(&name, sel.c0, sel.cols()))?;
        self.set_cursor(CellCoord::new(self.cursor.row, sel.c0), false);
        Ok(())
    }

    // ---- clipboard ---------------------------------------------------------------------------

    /// Tab-separated values of the selection (what other programs get) and remembers the inputs
    /// and formats behind it, so pasting back here keeps formulas (moved) and formatting.
    pub fn copy(&mut self) -> Result<String, String> {
        let sel = self.edit_rect();
        if sel.cell_count() > FORMAT_LIMIT {
            return Err(format!("한 번에 복사할 수 있는 셀은 최대 {FORMAT_LIMIT}개입니다"));
        }
        let mut shown = Vec::new();
        let mut inputs = Vec::new();
        let mut styles = Vec::new();
        let mut values = Vec::new();
        for r in sel.r0..=sel.r1 {
            let at = |c| CellCoord::new(r, c);
            shown.push((sel.c0..=sel.c1).map(|c| self.shown(at(c)).0).collect::<Vec<_>>());
            inputs.push((sel.c0..=sel.c1).map(|c| self.input(at(c))).collect::<Vec<_>>());
            values.push(
                (sel.c0..=sel.c1)
                    .map(|c| if self.sheet().is_encrypted(c) { self.input(at(c)) } else { aegis_core::value::input_text(&self.sheet().value(at(c))) })
                    .collect::<Vec<_>>(),
            );
            styles.push((sel.c0..=sel.c1).map(|c| self.look().style(at(c)).cloned()).collect::<Vec<_>>());
        }
        let text = to_tsv(&shown);
        self.clip = Some(Clip { text: text.clone(), inputs, values, styles, origin: CellCoord::new(sel.r0, sel.c0) });
        Ok(text)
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
        let target = self.edit_rect();
        let height = grid.len() as u64;
        let width = grid.iter().map(Vec::len).max().unwrap_or(1) as u32;
        if height > MAX_ROWS - sel.r0 || width > MAX_COLS - sel.c0 {
            return Err("붙여넣을 범위가 시트 끝을 넘어갑니다. 시작 셀을 바꿔 주세요.".into());
        }
        if single && target.cell_count() > FORMAT_LIMIT {
            return Err(format!("한 번에 채울 수 있는 셀은 최대 {FORMAT_LIMIT}개입니다"));
        }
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
                    let at = CellCoord::new(r, c as u32);
                    edits.push((at, moved(text, CellCoord::new(origin.row + dr as u64, origin.col + dc as u32), at)));
                    if let Some(cl) = &own {
                        styles.push((at, cl.styles[dr][dc].clone()));
                    }
                }
            }
        }
        let label = format!("Paste into {}", CellCoord::new(sel.r0, sel.c0).to_a1());
        let changed = if own.is_none() {
            self.apply_typed(edits, &label)?
        } else if styles.is_empty() {
            self.apply(edits, &label)?
        } else {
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
            )?
        };
        if !single {
            self.select(CellCoord::new(sel.r0, sel.c0), CellCoord::new(sel.r0 + height - 1, sel.c0 + width - 1));
        }
        Ok(changed)
    }

    // ---- fill, find, sort --------------------------------------------------------------------

    /// Extends `src` over `dst` (which contains it and shares its rows or columns) the way the
    /// automatic fill does: patterns continue as series, formulas move along, formats are copied.
    pub fn fill(&mut self, src: Rect, dst: Rect) -> Result<usize, String> {
        self.fill_mode(src, dst, FillMode::Automatic)
    }

    /// `fill` with an explicit mode (series, copy, formats only, values without formats).
    pub fn fill_mode(&mut self, src: Rect, dst: Rect, mode: FillMode) -> Result<usize, String> {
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
            let seeds: Vec<Seed> = (s0..=s1).map(|p| Seed { origin: coord(p, x), raw: self.input(coord(p, x)), clock: self.is_clock(coord(p, x)) }).collect();
            for p in d0..=d1 {
                if (s0..=s1).contains(&p) {
                    continue;
                }
                let at = coord(p, x);
                let k = p as i64 - s0 as i64;
                let from = coord(s0 + cycle_index(k, n as usize) as u64, x);
                if mode != FillMode::Formats {
                    edits.push((at, fill_value(&seeds, k, at, mode)));
                }
                if mode != FillMode::WithoutFormats {
                    styles.push((at, self.look().style(from).cloned()));
                }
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

    /// True for a number shown as a time of day.
    fn is_clock(&self, at: CellCoord) -> bool {
        let f = self.look().style(at).map_or("", |s| s.num_format.as_str());
        let f = f.to_ascii_lowercase();
        (f.contains("h:") || f.contains("h]:") || f.contains("m:s")) && !f.contains(['y', 'd'])
    }

    /// Ctrl+D / Ctrl+R: copies the first row (column) of the selection over the rest.
    pub fn fill_down_right(&mut self, down: bool) -> Result<usize, String> {
        let sel = self.edit_rect();
        let src = if down { Rect { r1: sel.r0, ..sel } } else { Rect { c1: sel.c0, ..sel } };
        if src == sel {
            return Ok(0);
        }
        // a single source line always repeats (no series)
        self.fill_mode(src, sel, FillMode::Copy)
    }

    /// The next cell after the active one (row by row, wrapping) whose shown text or formula
    /// contains `needle`, ignoring case.
    pub fn find(&self, needle: &str, back: bool) -> Option<CellCoord> {
        let hits = self.find_all(needle, usize::MAX);
        if back {
            hits.iter().rev().find(|a| **a < self.cursor).or(hits.last()).copied()
        } else {
            hits.iter().find(|a| **a > self.cursor).or(hits.first()).copied()
        }
    }

    /// The cells whose shown text or formula contains `needle`, ignoring case (the first `most`).
    pub fn find_all(&self, needle: &str, most: usize) -> Vec<CellCoord> {
        let n = needle.to_lowercase();
        if n.is_empty() {
            return Vec::new();
        }
        let cells = self.sheet().cells().map(|(at, _)| *at).filter(|at| !self.locked(*at));
        cells.filter(|at| self.shown(*at).0.to_lowercase().contains(&n) || self.input(*at).to_lowercase().contains(&n)).take(most).collect()
    }

    /// Replaces `needle` (ignoring case) in the active cell; false when it is not in its input.
    pub fn replace_here(&mut self, needle: &str, with: &str) -> Result<bool, String> {
        let at = self.cursor;
        if needle.is_empty() || self.sheet().is_encrypted(at.col) {
            return Ok(false);
        }
        let old = self.input(at);
        let new = replace_ignore_case(&old, needle, with);
        if new == old {
            return Ok(false);
        }
        self.apply(vec![(at, new)], &format!("Replace '{needle}'")).map(|_| true)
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

    /// AutoSum. For one cell: the formula to offer in it, over the numbers right above or, when
    /// there are none, to the left. For a block: totals of its columns (of its row when it is one
    /// row) in its empty last row or in the row below; returns None then.
    pub fn autosum(&mut self, function: &str) -> Result<Option<String>, String> {
        let number = |v: &View, r: u64, c: u32| v.sheet().value(CellCoord::new(r, c)).is_numeric();
        let sel = self.selection();
        if sel.cell_count() == 1 {
            let at = self.cursor;
            let (mut r, mut c) = (at.row, at.col);
            while r > 0 && number(self, r - 1, at.col) {
                r -= 1;
            }
            while c > 0 && number(self, at.row, c - 1) {
                c -= 1;
            }
            let numbers = if r < at.row {
                Rect { r0: r, c0: at.col, r1: at.row - 1, c1: at.col }.label()
            } else if c < at.col {
                Rect { r0: at.row, c0: c, r1: at.row, c1: at.col - 1 }.label()
            } else {
                String::new()
            };
            return Ok(Some(format!("={function}({numbers})")));
        }
        let b = self.clip_rect(sel);
        let mut edits = Vec::new();
        if b.r0 == b.r1 && b.c1 > b.c0 && sel.rows() == 1 {
            let last = if self.filled(CellCoord::new(b.r0, sel.c1)) { sel.c1 } else { sel.c1.saturating_sub(1).min(b.c1) };
            let to = CellCoord::new(b.r0, if last == sel.c1 { last + 1 } else { sel.c1 });
            if last >= b.c0 && to.col < MAX_COLS && (b.c0..=last).any(|c| number(self, b.r0, c)) {
                edits.push((to, format!("={function}({})", Rect { c1: last, ..b }.label())));
            }
        } else {
            let empty_last = sel.r1 < MAX_ROWS - 1 && (sel.c0..=b.c1).all(|c| !self.filled(CellCoord::new(sel.r1, c)));
            let last = if empty_last { (sel.r1.max(1) - 1).min(b.r1) } else { b.r1 };
            let row = if empty_last { sel.r1 } else { b.r1 + 1 };
            if last >= b.r0 && row < MAX_ROWS {
                for c in (b.c0..=b.c1).filter(|c| (b.r0..=last).any(|r| number(self, r, *c))) {
                    edits.push((CellCoord::new(row, c), format!("={function}({})", Rect { r0: b.r0, r1: last, c0: c, c1: c }.label())));
                }
            }
        }
        if edits.is_empty() {
            return Err("선택한 영역에 숫자가 없습니다".into());
        }
        if let Some((at, _)) = edits.iter().find(|(at, _)| self.filled(*at)) {
            return Err(format!("{}에 이미 값이 있어 합계를 넣지 않았습니다", at.to_a1()));
        }
        self.apply(edits, "AutoSum").map(|_| None)
    }

    /// How far a double-click on the fill handle fills: down along the data in the column beside
    /// the selection, and not over anything that is there already.
    pub fn fill_extent(&self) -> Option<Rect> {
        let sel = self.selection();
        let below = |r: u64, c: u32| self.filled(CellCoord::new(r, c));
        if sel.r1 + 1 >= MAX_ROWS {
            return None;
        }
        let side = [sel.c0.checked_sub(1), Some(sel.c1 + 1).filter(|c| *c < MAX_COLS)].into_iter().flatten().find(|c| below(sel.r1 + 1, *c))?;
        let end = (sel.r1 + 1..MAX_ROWS.min(sel.r1 + 1_000_000)).take_while(|r| below(*r, side) && (sel.c0..=sel.c1).all(|c| !below(*r, c))).last()?;
        Some(Rect { r1: end, ..sel })
    }

    /// Sorts the rows of the current region by the active column. A first row of titles stays put.
    pub fn sort(&mut self, ascending: bool) -> Result<usize, String> {
        let region = self.current_region();
        let key = self.cursor.col.clamp(region.c0, region.c1);
        let header = region.r1 > region.r0 && self.starts_with_titles(&region);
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
            // blank cells come last either way
            if ra == 4 || rb == 4 {
                return ra.cmp(&rb);
            }
            // errors keep their order, amounts of units that do not mix go by their numbers
            let o = ra.cmp(&rb).then_with(|| match ops::compare(&va, &vb) {
                Ok(o) => o,
                Err(_) if ra == 3 => std::cmp::Ordering::Equal,
                Err(_) => va.as_f64().unwrap_or(0.0).total_cmp(&vb.as_f64().unwrap_or(0.0)),
            });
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
        // notes and links go along with their cells
        let to_row: HashMap<u64, u64> = rows.iter().enumerate().map(|(i, from)| (*from, r0 + i as u64)).collect();
        let moved = move |at: &CellCoord| match to_row.get(&at.row) {
            Some(r) if (region.c0..=region.c1).contains(&at.col) => CellCoord::new(*r, at.col),
            _ => *at,
        };
        let label = format!("Sort by column {}", aegis_core::value::col_name(key));
        self.apply_full(
            edits,
            &label,
            Some(&move |look: &mut Look| {
                // the rows a condition of the file hides stay hidden where they are now
                for (a, b) in look.held_spans() {
                    let hides = |r: &u64| (a..=b).contains(r) && look.hidden_rows.contains(r);
                    let new: Vec<u64> = rows.iter().enumerate().filter(|(_, from)| hides(from)).map(|(i, _)| r0 + i as u64).collect();
                    look.hidden_rows.retain(|r| !((a..=b).contains(r) && (r0..r0 + rows.len() as u64).contains(r)));
                    look.hidden_rows.extend(new);
                }
                for (at, st) in &styles {
                    match st {
                        Some(s) => look.styles.set(*at, s.clone()),
                        None => look.styles.remove(*at),
                    }
                }
                look.notes = std::mem::take(&mut look.notes).into_iter().map(|(at, v)| (moved(&at), v)).collect();
                look.links = std::mem::take(&mut look.links).into_iter().map(|(at, v)| (moved(&at), v)).collect();
                Ok(())
            }),
        )
    }

    // ---- filter ------------------------------------------------------------------------------

    /// True when the first row of a block holds its titles.
    fn starts_with_titles(&self, r: &Rect) -> bool {
        let s = self.sheet();
        if r.r0 == 0 && s.titled_by_names(0, r.c0, r.c1) {
            return false;
        }
        let filter = s.look.filter.as_ref();
        filter.is_some_and(|f| !f.names_as_titles && f.header_row == r.r0 && f.c0 <= r.c1 && r.c0 <= f.c1)
            || s.looks_like_titles(r.r0, r.c0, r.c1)
            || self.stands_out(r)
    }

    /// True for a first row of texts over a column that mostly holds something else, or in bold or
    /// filled cells over plain ones: the titles of a table whose first line happens to be all text.
    fn stands_out(&self, r: &Rect) -> bool {
        const LOOK_AT: u64 = 50;
        let kind = |row: u64, c: u32| match self.sheet().value(CellCoord::new(row, c)) {
            Value::Empty => 0,
            Value::Text(_) => 1,
            _ => 2,
        };
        if r.r1 <= r.r0 || (r.c0..=r.c1).any(|c| kind(r.r0, c) != 1) {
            return false;
        }
        let marked = |row: u64| (r.c0..=r.c1).all(|c| self.look().style(CellCoord::new(row, c)).is_some_and(|s| s.bold || s.fill_color.is_some()));
        (marked(r.r0) && !marked(r.r0 + 1))
            || (r.c0..=r.c1).any(|c| {
                let below: Vec<i32> = (r.r0 + 1..=r.r1.min(r.r0 + LOOK_AT)).map(|row| kind(row, c)).filter(|k| *k > 0).collect();
                below.iter().filter(|k| **k == 2).count() * 2 > below.len()
            })
    }

    /// Recomputes the rows the AutoFilter hides.
    pub fn refilter(&mut self) {
        self.filtered = self.sheet().filtered_rows();
    }

    pub fn filtered_count(&self) -> usize {
        self.filtered.len()
    }

    /// Turns the AutoFilter on over the current region (titles in its first row, or in the names of
    /// the columns), or off.
    pub fn toggle_filter(&mut self) -> Result<bool, String> {
        if self.look().filter.is_some() {
            self.change_look("Turn off filter", |look| {
                look.change_filters(|f, _| *f = None);
                Ok(())
            })?;
            return Ok(false);
        }
        let r = self.current_region();
        let s = self.sheet();
        let names_as_titles = s.titled_by_names(r.r0, r.c0, r.c1);
        self.change_look("Turn on filter", |look| {
            look.filter = Some(AutoFilter {
                header_row: if names_as_titles { 0 } else { r.r0 },
                names_as_titles,
                c0: r.c0,
                c1: r.c1,
                last_row: Some(r.r1),
                ..Default::default()
            });
            Ok(())
        })?;
        Ok(true)
    }

    /// Clear every criterion in a single undo step, keeping the filter buttons.
    pub fn clear_filters(&mut self) -> Result<(), String> {
        if !self.look().is_filtered() {
            return Ok(());
        }
        self.change_look("모든 필터 해제", |look| {
            look.clear_filters();
            Ok(())
        })
    }

    /// Filters a column by a COUNTIF criterion (None clears the column's filter).
    pub fn filter_column(&mut self, col: u32, criterion: Option<&str>, values: Option<BTreeSet<String>>) -> Result<(), String> {
        let mut new = match (criterion, values) {
            (_, Some(v)) => Some(Condition { values: Some(v), ..Default::default() }),
            (Some(c), None) if !c.is_empty() => Some(Condition { criterion: c.to_string(), ..Default::default() }),
            _ => None,
        };
        if let (Some(n), Some(old)) = (&mut new, self.sheet().condition(col)) {
            n.keep_periods(&old, &self.filter_values(col));
        }
        // the other conditions of a file are worked out again as well, as Excel does
        let others = self.sheet().held_conditions(col);
        self.change_look(&format!("Filter column {}", aegis_core::value::col_name(col)), |look| {
            look.change_filters(|f, _| {
                let f = f.as_mut().ok_or("Turn on the filter first")?;
                if col < f.c0 || col > f.c1 {
                    return Err("The column is outside the filter".to_string());
                }
                f.clear(col);
                others.into_iter().chain(new.map(|n| (col, n))).for_each(|(c, cond)| f.put(c, cond));
                Ok(())
            })
        })?;
        // the active cell stays in sight
        let mut at = self.cursor;
        while self.filtered.contains(&at.row) {
            at.row += 1;
        }
        if at != self.cursor {
            self.set_cursor(at, false);
        }
        Ok(())
    }

    /// True when the filter can be opened from a cell: on its title, or anywhere in the column when
    /// no row holds the titles.
    pub fn filter_opens_at(&self, at: CellCoord) -> bool {
        self.look().filter.as_ref().is_some_and(|f| (f.c0..=f.c1).contains(&at.col) && (f.names_as_titles || f.header_row == at.row))
    }

    /// Distinct shown values of a filter column (at most `FILTER_VALUES`), sorted.
    pub fn filter_values(&self, col: u32) -> Vec<String> {
        let Some(f) = &self.look().filter else { return Vec::new() };
        let s = self.sheet();
        let last = s.filter_end(f).min(s.used_size().0.max(1) - 1);
        let mut set = BTreeSet::new();
        for r in f.first_row()..=last {
            set.insert(s.value(CellCoord::new(r, col)).display());
            if set.len() >= FILTER_VALUES {
                break;
            }
        }
        let mut out: Vec<(Option<f64>, String)> = set.into_iter().map(|v| (v.replace(',', "").parse().ok().filter(|n: &f64| n.is_finite()), v)).collect();
        // numbers by size and before text; the set already put the text in order
        out.sort_by(|a, b| match (a.0, b.0) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (x, y) => y.is_some().cmp(&x.is_some()),
        });
        out.into_iter().map(|v| v.1).collect()
    }

    // ---- pivot summary and charts ------------------------------------------------------------

    /// Creates a live pivot table of the current region on a new sheet (`group_col` grouped,
    /// `value_col` summed, counted or averaged); returns the sheet's name.
    pub fn pivot(&mut self, group_col: u32, value_col: u32, op: PivotOp) -> Result<String, String> {
        let r = self.current_region();
        let names_as_titles = self.sheet().titled_by_names(r.r0, r.c0, r.c1);
        if r.rows() < 1 + u64::from(!names_as_titles) {
            return Err("Select a block with a title row and data below it".into());
        }
        if !(r.c0..=r.c1).contains(&group_col) || !(r.c0..=r.c1).contains(&value_col) {
            return Err("Both columns must be inside the block".into());
        }
        let name = self.free_name("Pivot");
        let p = PivotTable {
            name: String::new(),
            source_sheet: self.sheet_name(),
            source: Area::new(CellCoord::new(r.r0, r.c0), CellCoord::new(r.r1, r.c1)),
            names_as_titles,
            output: Area::cell(CellCoord::new(0, 0)),
            group_col,
            value_col,
            op,
            caption: String::new(),
            more: Default::default(),
        };
        self.change_layout(&format!("Pivot table {name}"), |wb| {
            wb.create_pivot(&name, p)?;
            let sh = wb.sheet_mut(&name).ok_or("pivot sheet missing")?;
            let bold = CellStyle { bold: true, fill_color: Some(0xE2EFDA), ..Default::default() };
            sh.look.styles.set(CellCoord::new(0, 0), bold.clone());
            sh.look.styles.set(CellCoord::new(0, 1), bold);
            // a pivot has widened the columns its numbers need
            for (c, width) in [(0, 160), (1, 140)] {
                let column = sh.column_mut(c);
                column.width_px = column.width_px.max(width);
            }
            Ok(())
        })?;
        if let Some(i) = self.wb.sheet_index(&name) {
            self.select_sheet(i);
        }
        Ok(name)
    }

    /// Titles of the current region, for choosing the fields of a pivot table.
    pub fn region_titles(&self) -> Vec<String> {
        let r = self.current_region();
        let sh = self.sheet();
        let named = sh.titled_by_names(r.r0, r.c0, r.c1);
        (r.c0..=r.c1).map(|c| if named { sh.column_title(c) } else { sh.value(CellCoord::new(r.r0, c)).display() }).collect()
    }

    /// Creates a live pivot table of the current region with the fields named in `plan` on a new
    /// sheet; returns the sheet's name.
    pub fn pivot_plan(&mut self, plan: PivotPlan) -> Result<String, String> {
        let r = self.current_region();
        let p = self.wb.plan_pivot(&self.sheet_name(), Area::new(CellCoord::new(r.r0, r.c0), CellCoord::new(r.r1, r.c1)), plan)?;
        if p.is_plain() {
            return self.pivot(p.group_col, p.value_col, p.op);
        }
        let name = self.free_name("Pivot");
        self.change_layout(&format!("Pivot table {name}"), |wb| {
            wb.create_pivot(&name, p)?;
            let sh = wb.sheet_mut(&name).ok_or("pivot sheet missing")?;
            let width = sh.used_size().1;
            for c in 0..width {
                let column = sh.column_mut(c);
                column.width_px = column.width_px.max(if c == 0 { 160 } else { 110 });
            }
            Ok(())
        })?;
        if let Some(i) = self.wb.sheet_index(&name) {
            self.select_sheet(i);
        }
        Ok(name)
    }

    /// Recomputes every live pivot table of the workbook from its source.
    pub fn refresh_pivots(&mut self) -> Result<usize, String> {
        let mut n = 0;
        self.change_layout("Refresh pivot tables", |wb| {
            let (done, errs) = wb.refresh_all_pivots();
            n = done;
            match errs.first() {
                Some(e) if done == 0 => Err(e.clone()),
                _ => Ok(()),
            }
        })?;
        Ok(n)
    }

    /// Pastes AegisSheet's own clipboard as values, formulas, formats only or transposed.
    pub fn paste_special(&mut self, mode: PasteMode) -> Result<usize, String> {
        let c = self.clip.clone().ok_or("Copy cells in AegisSheet first (Paste Special uses its own clipboard)")?;
        let sel = self.selection();
        let mut edits = Vec::new();
        let mut styles: Vec<(CellCoord, Option<CellStyle>)> = Vec::new();
        let single = c.inputs.len() == 1 && c.inputs[0].len() == 1;
        let rect = self.edit_rect();
        if single && rect.cell_count() > FORMAT_LIMIT {
            return Err(format!("한 번에 채울 수 있는 셀은 최대 {FORMAT_LIMIT}개입니다"));
        }
        let (rows, cols) = if single { (rect.rows() as usize, rect.cols() as usize) } else { (c.inputs.len(), c.inputs[0].len()) };
        for row in 0..rows {
            for col in 0..cols {
                let (dr, dc) = if single { (0, 0) } else { (row, col) };
                let input = &c.inputs[dr][dc];
                let (tr, tc) = if !single && mode == PasteMode::Transpose { (col as u64, row as u32) } else { (row as u64, col as u32) };
                let (r, col) = (sel.r0 + tr, sel.c0 as u64 + tc as u64);
                if r >= MAX_ROWS || col >= MAX_COLS as u64 {
                    return Err("붙여넣을 범위가 시트 끝을 넘어갑니다. 시작 셀을 바꿔 주세요.".into());
                }
                let at = CellCoord::new(r, col as u32);
                let src = CellCoord::new(c.origin.row + dr as u64, c.origin.col + dc as u32);
                let moved =
                    || if input.starts_with('=') { translate(input, at.row as i64 - src.row as i64, at.col as i64 - src.col as i64) } else { input.clone() };
                match mode {
                    PasteMode::Values => edits.push((at, c.values[dr][dc].clone())),
                    PasteMode::Formulas => edits.push((at, moved())),
                    PasteMode::Formats => styles.push((at, c.styles[dr][dc].clone())),
                    PasteMode::Transpose => {
                        edits.push((at, if input.starts_with('=') { transpose(input, src, at) } else { input.clone() }));
                        styles.push((at, c.styles[dr][dc].clone()));
                    }
                }
            }
        }
        if edits.iter().any(|(_, t)| t == LOCKED_TEXT) {
            return Err("locked encrypted cells (****) cannot be pasted; unlock the key first".into());
        }
        let n = edits.len().max(styles.len());
        let label = format!("Paste special into {}", CellCoord::new(sel.r0, sel.c0).to_a1());
        if mode == PasteMode::Formats {
            self.change_look(&label, |look| {
                for (at, st) in &styles {
                    match st {
                        Some(s) => look.styles.set(*at, s.clone()),
                        None => look.styles.remove(*at),
                    }
                }
                Ok(())
            })?;
            return Ok(n);
        }
        if styles.is_empty() {
            self.apply(edits, &label)?;
        } else {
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
            )?;
        }
        Ok(n)
    }

    /// Copies the current sheet (cells, formatting, charts) to a new sheet after it.
    pub fn duplicate_sheet(&mut self) -> Result<String, String> {
        let mut copy = self.sheet().clone();
        let base: String = copy.name.chars().take(24).collect();
        let mut n = 2;
        while self.wb.sheet(&format!("{base} ({n})")).is_some() {
            n += 1;
        }
        copy.name = format!("{base} ({n})");
        copy.extras.retain(|(k, _)| k != "pivots" && k != "pivot_tables" && k != "sql_binding");
        let at = self.sheet + 1;
        let mut name = String::new();
        self.change_layout("Duplicate sheet", |wb| {
            name = wb.adopt_sheet(copy, false);
            let from = wb.sheets().len() - 1;
            wb.move_sheet(from, at)?;
            wb.recalc();
            Ok(())
        })?;
        if let Some(i) = self.wb.sheet_index(&name) {
            self.select_sheet(i);
        }
        Ok(name)
    }

    /// Renames column `col` of the current sheet; `Sheet[Column]` references follow.
    pub fn rename_column(&mut self, col: u32, new: &str) -> Result<(), String> {
        let sheet = self.sheet_name();
        self.change_layout("Rename column", |wb| wb.rename_column(&sheet, col, new))
    }

    /// Sets the type, unit and contract of column `col` (empty strings leave a part unset).
    pub fn set_column_schema(&mut self, col: u32, ty: StrongType, unit: Option<aegis_core::Unit>, contract: &Contract) -> Result<(), String> {
        let sheet = self.sheet_name();
        self.change_layout("Column settings", |wb| {
            let sh = wb.sheet_mut(&sheet).ok_or("no sheet")?;
            let c = sh.column_mut(col);
            c.ty = ty;
            c.unit = unit;
            c.set_contract(contract);
            if let Some(why) = aegis_core::contract::validate_definition(c) {
                return Err(why);
            }
            Ok(())
        })
    }

    /// Checks the current sheet's column contracts below `header_rows`; with `quarantine` the
    /// rows that break them move to `_Quarantine_<Sheet>`.
    pub fn check_contracts(&mut self, header_rows: u64, quarantine: bool) -> Result<ContractReport, String> {
        let sheet = self.sheet_name();
        if !self.sheet().columns.iter().any(|c| c.has_contract()) {
            return Err("No column of this sheet has a contract (Data > Column settings)".into());
        }
        if !quarantine {
            let mut wb = self.wb.clone();
            return wb.enforce_contract(&sheet, header_rows, false, None);
        }
        let mut out = None;
        self.change_layout("Check data contract", |wb| {
            out = Some(wb.enforce_contract(&sheet, header_rows, true, None)?);
            Ok(())
        })?;
        out.ok_or_else(|| "no result".into())
    }

    /// Replaces the exchange-rate table (`기준일 YYYY-MM-DD` and `YYYY-MM-DD USD KRW 1350.25`
    /// lines); currency arithmetic and CONVERT_FX use it. Not undoable.
    pub fn set_fx(&mut self, text: &str) -> Result<usize, String> {
        let t = aegis_core::fx::FxTable::parse_text(text)?;
        let n = t.rates().len();
        self.wb.fx = t;
        self.wb.recalc();
        self.touch();
        Ok(n)
    }

    /// Runs the optimizer; `apply` keeps the result when every value stays the same.
    pub fn optimize(&mut self, apply: bool) -> Result<OptimizeReport, String> {
        if !apply {
            let mut wb = self.wb.clone();
            return Ok(optimize::run(&mut wb, &OptimizeOptions { dry_run: true, ..Default::default() }));
        }
        let mut rep = None;
        self.change_layout("Optimize workbook", |wb| {
            let r = optimize::run(wb, &OptimizeOptions { dry_run: false, ..Default::default() });
            let ok = r.ok && r.all_values_match;
            let err = r.error.clone();
            rep = Some(r);
            if ok {
                Ok(())
            } else {
                Err(if err.is_empty() { "Some values would change; nothing was applied".into() } else { err })
            }
        })?;
        rep.ok_or_else(|| "no result".into())
    }

    /// Re-runs the SQL query bound to every query sheet.
    pub fn refresh_queries(&mut self) -> Result<usize, String> {
        let author = self.author.clone();
        let mut n = 0;
        self.change_layout("Refresh SQL sheets", |wb| {
            let (done, errs) = wb.refresh_all_queries(&aegis_db::sql_options(), &author);
            n = done;
            match errs.first() {
                Some(e) if done == 0 => Err(e.clone()),
                _ => Ok(()),
            }
        })?;
        Ok(n)
    }

    /// Freezes the first row (`rows`) or the first column.
    pub fn freeze_first(&mut self, rows: bool) {
        let name = self.sheet_name();
        if let Some(sh) = self.wb.sheet_mut(&name) {
            if rows {
                sh.frozen_rows = 1;
                sh.frozen_cols = 0;
            } else {
                sh.frozen_rows = 0;
                sh.frozen_cols = 1;
            }
            self.modified = true;
        }
    }

    /// Records the inputs of the selection as input macro `name`.
    pub fn record_macro(&mut self, name: &str) -> Result<(), String> {
        let sheet = self.sheet_name();
        let a = self.selection().area();
        self.change_layout("Record input macro", |wb| wb.record_macro(&sheet, a, name))
    }

    /// Replays input macro `name` at the active cell.
    pub fn play_macro(&mut self, name: &str) -> Result<usize, String> {
        let edits = self.wb.macro_edits(&self.sheet_name(), name, self.cursor)?;
        let n = edits.len();
        self.apply(edits, &format!("Play macro {name}"))?;
        Ok(n)
    }

    /// Fills the selection from its first row (or column, for a one-row selection) with `mode`.
    pub fn fill_series(&mut self, mode: FillMode) -> Result<usize, String> {
        let sel = self.selection();
        if sel.r1 > sel.r0 {
            let src = Rect { r0: sel.r0, c0: sel.c0, r1: sel.r0, c1: sel.c1 };
            let dst = Rect { r0: sel.r0, c0: sel.c0, r1: sel.r1, c1: sel.c1 };
            self.fill_mode(src, dst, mode)
        } else if sel.c1 > sel.c0 {
            let src = Rect { r0: sel.r0, c0: sel.c0, r1: sel.r1, c1: sel.c0 };
            self.fill_mode(src, sel, mode)
        } else {
            Err("Select the cells to fill, starting with the first value".into())
        }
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
        let area = self.edit_rect().area();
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
        rule.area = self.edit_rect().area();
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
        let area = self.edit_rect().area();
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
        let opts = aegis_db::sql_options();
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

    // ---- smart outline, format painter, border colour ------------------------------------------

    /// Groups the rows below the title row by runs of equal values in the active cell's column.
    pub fn outline_by_column(&mut self) -> Result<String, String> {
        let header = self.look().filter.as_ref().map_or_else(|| u64::from(!self.sheet().names_are_titles()), |f| f.first_row());
        let o = SmartOutline::build(&self.wb, &self.sheet_name(), self.cursor.col, header)?;
        let msg = format!("{} 열 기준 그룹 {}개 (행 머리글의 ▼/▶로 접고 펼칩니다)", aegis_core::value::col_name(o.group_col), o.groups.len());
        self.outline = Some(o);
        Ok(msg)
    }

    /// Folds or unfolds the group whose first row is `r`.
    pub fn outline_toggle(&mut self, r: u64) -> bool {
        let here = self.sheet_name();
        let Some(o) = self.outline.as_mut().filter(|o| o.sheet == here) else { return false };
        let done = o.toggle(r);
        if done && self.row_hidden(self.cursor.row) {
            self.set_cursor(CellCoord::new(r, self.cursor.col), false);
        }
        done
    }

    pub fn outline_all(&mut self, collapsed: bool) {
        let here = self.sheet_name();
        if let Some(o) = self.outline.as_mut().filter(|o| o.sheet == here) {
            o.set_all(collapsed);
        }
        if self.row_hidden(self.cursor.row) {
            if let Some(g) = self.outline_here().and_then(|o| o.groups.iter().find(|g| (g.start..=g.end).contains(&self.cursor.row))) {
                let at = CellCoord::new(g.start, self.cursor.col);
                self.set_cursor(at, false);
            }
        }
    }

    /// The formats of the selection (at most 100,000 cells), for the format painter.
    pub fn copy_formats(&self) -> Formats {
        let r = self.clip_rect(self.selection());
        let rows = (r.r1 - r.r0 + 1).min(1000);
        let cols = (r.c1 - r.c0 + 1).min(100);
        let look = self.look();
        let mut styles = Vec::with_capacity((rows * cols as u64) as usize);
        for dr in 0..rows {
            for dc in 0..cols {
                styles.push(look.style(CellCoord::new(r.r0 + dr, r.c0 + dc)).cloned());
            }
        }
        Formats { rows, cols, styles }
    }

    /// Paints `f` over the selection, repeating it across a larger one (one undoable step).
    pub fn apply_formats(&mut self, f: &Formats) -> Result<usize, String> {
        let sel = self.selection();
        let target = if sel.cell_count() == 1 {
            Rect { r0: sel.r0, c0: sel.c0, r1: (sel.r0 + f.rows - 1).min(MAX_ROWS - 1), c1: (sel.c0 + f.cols - 1).min(MAX_COLS - 1) }
        } else {
            self.edit_rect()
        };
        if target.cell_count() > FORMAT_LIMIT {
            return Err(format!("Format at most {FORMAT_LIMIT} cells at once"));
        }
        let f = f.clone();
        self.change_look("Format painter", |look| {
            for at in target.cells() {
                let (dr, dc) = ((at.row - target.r0) % f.rows, (at.col - target.c0) % f.cols);
                match &f.styles[(dr * f.cols as u64 + dc as u64) as usize] {
                    Some(st) => look.styles.set(at, st.clone()),
                    None => look.styles.remove(at),
                }
            }
            Ok(())
        })?;
        self.select(CellCoord::new(target.r0, target.c0), CellCoord::new(target.r1, target.c1));
        Ok(target.cell_count() as usize)
    }

    /// The colour of borders drawn from now on; the borders already in the selection take it too.
    pub fn set_border_color(&mut self, rgb: Option<u32>) -> Result<usize, String> {
        self.border_rgb = rgb;
        let r = self.edit_rect();
        if r.cell_count() > FORMAT_LIMIT {
            return Err(format!("Format at most {FORMAT_LIMIT} cells at once"));
        }
        let mut n = 0;
        let cells: Vec<CellCoord> = r.cells().filter(|at| self.look().style(*at).is_some_and(|s| s.borders != 0)).collect();
        if cells.is_empty() {
            return Ok(0);
        }
        self.change_look("Border colour", |look| {
            for at in &cells {
                if let Some(mut st) = look.style(*at).cloned() {
                    for p in st.pens.iter_mut().filter(|p| p.pattern > 0) {
                        p.rgb = rgb;
                    }
                    look.styles.set(*at, st);
                    n += 1;
                }
            }
            Ok(())
        })?;
        Ok(n)
    }

    /// The clipboard text came from this view's own copy (Paste Special can redo it).
    pub fn clip_is_own(&self, text: &str) -> bool {
        self.clip.as_ref().is_some_and(|c| normalize(&c.text) == normalize(text))
    }

    /// Reapply the in-app copy, even if the system clipboard changed.
    pub fn paste_original(&mut self) -> Result<usize, String> {
        let text = self.clip.as_ref().ok_or("다시 붙여넣을 내용이 없습니다")?.text.clone();
        self.paste(&text)
    }

    /// After a change undo cannot step back over (scenario switch, merge, review).
    pub fn forget_undo(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.touch();
        self.sheet = self.sheet.min(self.wb.sheets().len() - 1);
        self.refilter();
    }

    // ---- status bar --------------------------------------------------------------------------

    /// Average, count, sum, least and greatest of a multi-cell selection.
    pub fn stats(&self) -> Vec<(&'static str, String)> {
        let sel = self.selection();
        if sel.cell_count() < 2 {
            return Vec::new();
        }
        let s = self.sheet();
        let (mut count, mut nums) = (0u64, 0u64);
        let mut sum = Decimal128::default();
        let mut exact = true;
        let mut least: Option<(f64, &Value)> = None;
        let mut most: Option<(f64, &Value)> = None;
        let mut row = (u64::MAX, false);
        for (at, cell) in s.cells_in(&sel.area()) {
            if row.0 != at.row {
                row = (at.row, self.row_hidden(at.row));
            }
            if row.1 {
                continue;
            }
            if s.is_encrypted(at.col) && self.input(*at) == LOCKED_TEXT {
                count += 1;
                continue;
            }
            let v = cell.spill.as_ref().map_or(&cell.value, |a| a.at(0, 0));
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
                let x = v.as_f64().unwrap_or(0.0);
                if least.is_none_or(|l| x < l.0) {
                    least = Some((x, v));
                }
                if most.is_none_or(|m| x > m.0) {
                    most = Some((x, v));
                }
            }
        }
        if count == 0 {
            return Vec::new();
        }
        let counted = ("개수", count.to_string());
        if nums == 0 || !exact {
            return vec![counted];
        }
        let avg = sum.checked_div(&Decimal128::from_i64(nums as i64)).map_or_else(|| format!("{}", sum.to_f64() / nums as f64), |d| d.to_string());
        let shown = |v: Option<(f64, &Value)>| v.map(|v| v.1.display()).unwrap_or_default();
        vec![("평균", avg), counted, ("합계", sum.to_string()), ("최소", shown(least)), ("최대", shown(most))]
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
                        // the line break of a cell is one line feed
                        Some('\r') if chars.peek() == Some(&'\n') => {}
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

    fn filled_view(cells: &[(&str, &str)]) -> View {
        let mut v = View::new(Workbook::new());
        let edits = cells.iter().map(|(a, t)| (CellCoord::from_a1(a).unwrap(), t.to_string())).collect();
        v.apply(edits, "test").unwrap();
        v
    }

    fn at(a: &str) -> CellCoord {
        CellCoord::from_a1(a).unwrap()
    }

    /// The order of Excel: dates among the numbers, everything but blanks turned round when descending.
    #[test]
    fn sorting_mixed_columns() {
        let mut wb = Workbook::empty();
        wb.add_sheet("S").unwrap();
        let mut v = View::new(wb);
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        let rows = ["값", "2026-05-01", "가", "TRUE", "=1/0", "", "3", "2026-01-31", "b", "FALSE", "-", "50000"];
        for (r, t) in rows.iter().enumerate() {
            v.set_input(CellCoord::new(r as u64, 0), t).unwrap();
            v.set_input(CellCoord::new(r as u64, 1), if r == 0 { "번호" } else { "1" }).unwrap();
        }
        v.set_note(at("A8"), "월말").unwrap();
        v.set_cursor(at("A2"), false);
        let shown = |v: &View| (1..12).map(|r| v.shown(CellCoord::new(r, 0)).0).collect::<Vec<_>>().join(" ");
        v.sort(true).unwrap();
        assert_eq!(shown(&v), "3 2026-01-31 2026-05-01 50000 - b 가 FALSE TRUE #DIV/0! ");
        assert_eq!(v.look().notes.keys().copied().collect::<Vec<_>>(), [at("A3")], "the note goes along");
        v.sort(false).unwrap();
        assert_eq!(shown(&v), "#DIV/0! TRUE FALSE 가 b - 50000 2026-05-01 2026-01-31 3 ");
        v.undo().unwrap();
        v.undo().unwrap();
        assert_eq!((shown(&v), v.look().notes.contains_key(&at("A8"))), (rows[1..].join(" ").replace("=1/0", "#DIV/0!"), true));
    }

    /// The first line of data has no amount yet, or the table is all text under bold titles.
    #[test]
    fn titles_over_a_line_of_texts_stay_on_top() {
        let mut wb = Workbook::empty();
        wb.add_sheet("S").unwrap();
        let mut v = View::new(wb);
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        let column = |v: &View| (1..5).map(|r| v.shown(CellCoord::new(r, 1)).0).collect::<Vec<_>>().join(" ");
        v.set_cursor(at("B2"), false);
        v.paste("이름\t점수\n하나\t\n둘\t90\n가\t80\n").unwrap();
        v.set_cursor(at("B3"), false);
        v.sort(true).unwrap();
        assert_eq!(column(&v), "이름 가 둘 하나");
        v.set_cursor(at("B2"), false);
        v.paste("이름\t부서\n하나\t총무\n둘\t영업\n가\t개발\n").unwrap();
        v.select(at("B2"), at("C2"));
        v.toggle("굵게", |s| s.bold, |s, b| s.bold = b).unwrap();
        v.set_cursor(at("B3"), false);
        v.sort(false).unwrap();
        assert_eq!(column(&v), "이름 하나 둘 가");
    }

    #[test]
    fn typed_and_pasted_amounts_are_numbers() {
        let mut wb = Workbook::empty();
        wb.add_sheet("S").unwrap();
        let mut v = View::new(wb);
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        v.set_input(at("A1"), "1,000").unwrap();
        assert_eq!((v.input(at("A1")), v.shown(at("A1")).0), ("1000".into(), "1,000".into()));
        v.undo().unwrap();
        assert_eq!((v.input(at("A1")), v.style(at("A1")).num_format), (String::new(), String::new()));
        // what Excel puts on the clipboard
        v.set_cursor(at("A1"), false);
        v.paste("₩2,500\t2026-1-5\t12:30\n(300)\t007\t5원\n").unwrap();
        v.set_input(at("A3"), "=SUM(A1:A2)").unwrap();
        let shown = |a: &str| v.shown(at(a)).0;
        assert_eq!((shown("A1"), shown("B1"), shown("C1"), shown("A3")), ("₩2,500".into(), "2026-01-05".into(), "12:30".into(), "2200".into()));
        assert_eq!((shown("B2"), shown("C2")), ("007".into(), "5원".into()));
        // a time goes on by the hour, a transposed formula follows its cells
        let c = Rect::of(at("C1"), at("C1"));
        v.fill(c, Rect::of(at("C1"), at("E1"))).unwrap();
        assert_eq!((v.shown(at("D1")).0, v.shown(at("E1")).0), ("13:30".into(), "14:30".into()));
        v.set_input(at("B5"), "=A5+$A$1").unwrap();
        v.select(at("B5"), at("B5"));
        v.copy().unwrap();
        v.set_cursor(at("D8"), false);
        v.paste_special(PasteMode::Transpose).unwrap();
        assert_eq!(v.input(at("D8")), "=D7+$A$1");
    }

    #[test]
    fn filters_of_a_file_can_be_changed() {
        use aegis_core::keep::Node;
        use aegis_core::present::Area;
        let node = |name: &str, attrs: &[(&str, &str)], items: Vec<Node>| Node {
            name: name.into(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            items,
            ..Default::default()
        };
        let mut v = filled_view(&[
            ("A1", "부서"),
            ("A2", "나"),
            ("A3", "가"),
            ("A4", "나"),
            ("A5", "다"),
            ("A6", "합계"),
            ("B1", "금액"),
            ("B2", "100"),
            ("B3", "200"),
            ("B4", "300"),
            ("B5", "400"),
            ("B6", "1000"),
        ]);
        let file = |v: &mut View, hidden: &[u64], col: u32, inside: Node| {
            let sh = v.wb.sheet_mut("Sheet1").unwrap();
            sh.look.hidden_rows = hidden.iter().copied().collect();
            let column = node("filterColumn", &[("colId", &col.to_string())], vec![inside]);
            sh.take_filter(Area::new(at("A1"), at("B5")), true, [(col, column)].into());
            v.refilter();
        };
        let hidden = |v: &View| (0..7).filter(|r| v.row_hidden(*r)).collect::<Vec<u64>>();
        file(&mut v, &[1, 2], 1, node("top10", &[("val", "2")], vec![]));
        assert_eq!((hidden(&v), v.filter_values(0)), (vec![1, 2], vec!["가".to_string(), "나".into(), "다".into()]));
        // another column is filtered as well, then the one of the file is let go
        v.filter_column(0, Some("나"), None).unwrap();
        assert_eq!(hidden(&v), [1, 2, 4]);
        v.filter_column(1, None, None).unwrap();
        assert_eq!(hidden(&v), [2, 4]);
        v.undo().unwrap();
        assert_eq!(hidden(&v), [1, 2, 4]);
        v.clear_filters().unwrap();
        assert!(hidden(&v).is_empty() && v.look().filter.is_some());
        v.undo().unwrap();
        v.toggle_filter().unwrap();
        assert!(hidden(&v).is_empty() && v.look().filter.is_none());
        // a filter turned on here has an end too
        v.set_cursor(at("A1"), false);
        v.toggle_filter().unwrap();
        assert_eq!(v.look().filter.as_ref().unwrap().last_row, Some(5));
        // records that move take their being hidden along
        let mut v = filled_view(&[("A1", "값"), ("A2", "3"), ("A3", "1"), ("A4", "2"), ("C1", "=SUBTOTAL(9,A2:A4)")]);
        let sh = v.wb.sheet_mut("Sheet1").unwrap();
        sh.look.hidden_rows.insert(1);
        sh.take_filter(
            Area::new(at("A1"), at("A4")),
            false,
            [(0, node("filterColumn", &[("colId", "0")], vec![node("top10", &[("top", "0")], vec![])]))].into(),
        );
        v.refilter();
        v.set_cursor(at("A2"), false);
        v.sort(true).unwrap();
        assert_eq!((v.input(at("A4")), hidden(&v), v.wb.value_a1("Sheet1", "C1").display()), ("3".into(), vec![3], "3".into()));
    }

    #[test]
    fn autosum_finds_the_numbers() {
        let mut v = filled_view(&[("A1", "매출"), ("A2", "1"), ("A3", "2"), ("B2", "10"), ("B3", "20"), ("D3", "5")]);
        v.set_cursor(at("A4"), false);
        assert_eq!(v.autosum("SUM").unwrap().as_deref(), Some("=SUM(A2:A3)"));
        v.set_cursor(at("C3"), false);
        assert_eq!(v.autosum("AVERAGE").unwrap().as_deref(), Some("=AVERAGE(A3:B3)"));
        v.set_cursor(at("H9"), false);
        assert_eq!(v.autosum("SUM").unwrap().as_deref(), Some("=SUM()"));
        // a block: totals below it, or in its own empty last row
        v.select(at("A2"), at("B3"));
        assert_eq!(v.autosum("SUM").unwrap(), None);
        assert_eq!((v.input(at("A4")).as_str(), v.shown(at("B4")).0.as_str()), ("=SUM(A2:A3)", "30"));
        assert!(v.autosum("SUM").is_err(), "the totals are there already");
        v.undo().unwrap();
        v.select(at("A2"), at("B5"));
        v.autosum("MAX").unwrap();
        assert_eq!(v.input(at("B5")), "=MAX(B2:B3)");
        // one row: the total goes to its right
        v.select(at("A2"), at("B2"));
        v.autosum("SUM").unwrap();
        assert_eq!(v.input(at("C2")), "=SUM(A2:B2)");
        v.select(at("F1"), at("G4"));
        assert!(v.autosum("SUM").is_err());
    }

    #[test]
    fn double_click_fill_follows_the_neighbour() {
        let mut v = filled_view(&[("A1", "a"), ("A2", "b"), ("A3", "c"), ("A5", "e"), ("B1", "=A1"), ("C3", "x")]);
        v.set_cursor(at("B1"), false);
        assert_eq!(v.fill_extent().map(|r| r.label()), Some("B1:B3".into()));
        v.set_cursor(at("C1"), false);
        assert_eq!(v.fill_extent(), None, "nothing beside it");
        v.set_cursor(at("B3"), false);
        assert_eq!(v.fill_extent(), None, "the neighbour ends here");
    }

    #[test]
    fn finding_and_replacing_one_by_one() {
        let mut v = filled_view(&[("A1", "Apple"), ("B1", "pineapple"), ("A2", "=A1&\"!\""), ("A3", "pear")]);
        assert_eq!(v.find_all("apple", 10), [at("A1"), at("B1"), at("A2")]);
        assert_eq!(v.find_all("apple", 2).len(), 2);
        assert!(v.find_all("", 10).is_empty());
        v.set_cursor(at("B1"), false);
        assert!(v.replace_here("APPLE", "tree").unwrap());
        assert_eq!(v.input(at("B1")), "pinetree");
        assert!(!v.replace_here("apple", "x").unwrap());
        v.select(at("A1"), at("B3"));
        assert_eq!(v.stats(), [("개수", "4".to_string())]);
        v.apply(vec![(at("C1"), "3".into()), (at("C2"), "8".into())], "n").unwrap();
        v.select(at("C1"), at("C2"));
        let s: Vec<String> = v.stats().into_iter().map(|(k, x)| format!("{k} {x}")).collect();
        assert_eq!(s, ["평균 5.5", "개수 2", "합계 11", "최소 3", "최대 8"]);
    }

    #[test]
    fn script_changes_are_one_step_and_reach_the_history() {
        let mut v = View::new(Workbook::new());
        v.set_input(CellCoord::new(0, 0), "1").unwrap();
        let commits = |v: &View| v.wb.history.commits().len();
        let start = commits(&v);
        let mut set = ChangeSet { new_sheets: vec!["Out".into()], ..Default::default() };
        set.write_input("Sheet1", CellCoord::new(0, 0), "5");
        set.write_input("Out", CellCoord::new(0, 0), "=Sheet1!A1*2");
        assert_eq!(v.apply_changes("script", &set).unwrap(), 2);
        assert_eq!(v.wb.value_a1("Out", "A1").display(), "10");
        assert_eq!(commits(&v), start + 1);
        v.undo().unwrap();
        assert!(v.wb.sheet("Out").is_none());
        assert_eq!(v.wb.value_a1("Sheet1", "A1").display(), "1");
        assert_eq!(commits(&v), start + 2);
        v.redo().unwrap();
        assert_eq!(v.wb.value_a1("Out", "A1").display(), "10");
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
    fn back_and_forward_between_sheets_and_jumps() {
        let mut v = view();
        v.add_sheet().unwrap(); // shows Sheet2
        v.note_place();
        v.set_cursor(at("B500"), false);
        v.note_place();
        assert_eq!(v.nav.back_label().as_deref(), Some("Sheet2!A1"));
        assert_eq!(v.go(false).as_deref(), Some("Sheet2!A1"));
        assert_eq!(v.cursor, at("A1"));
        v.note_place();
        // Sheet1 was never noted in this test: nothing further back
        assert!(v.go(false).is_none());
        assert_eq!(v.go(true).as_deref(), Some("Sheet2!B500"));
        assert_eq!(v.cursor, at("B500"));
        v.rename_sheet(1, "Data").unwrap();
        v.select_sheet(0);
        v.note_place();
        assert_eq!(v.go(false).as_deref(), Some("Data!B500"));
        assert_eq!(v.sheet_name(), "Data");
    }

    #[test]
    fn chart_editor_input() {
        let mut wb = Workbook::new();
        for n in ["S", "It's"] {
            wb.add_sheet(n).unwrap();
        }
        let own = |a, b| (String::new(), Area::new(at(a), at(b)));
        assert_eq!(parse_area("$A$1:$C$10", "S", &wb).unwrap(), own("A1", "C10"));
        assert_eq!(parse_area("'S'!B2:A1", "S", &wb).unwrap(), own("A1", "B2"));
        assert_eq!(parse_area("sheet1!A1:$B$2", "S", &wb).unwrap(), ("Sheet1".to_string(), Area::new(at("A1"), at("B2"))));
        for bad in ["Other!A1:B2", "A1", "hello"] {
            assert!(parse_area(bad, "S", &wb).is_err());
        }
        let mut c = Chart::new(ChartKind::Column, Area::new(at("A1"), at("E9")), at("G1"));
        c.sheet = "It's".into();
        assert_eq!(parse_area(&area_text(&c), "S", &wb).unwrap(), (c.sheet.clone(), c.data));
        c.skip = parse_skip("c, D", c.data, false).unwrap();
        assert_eq!((c.skip.as_slice(), skip_text(&c).as_str()), ([2, 3].as_slice(), "C, D"));
        assert!(parse_skip("F", c.data, false).is_err() && parse_skip("10", c.data, true).is_err());
        assert_eq!(parse_skip("3", c.data, true).unwrap(), [2]);
        assert_eq!(parse_size("640 x 360").unwrap(), (640, 360));
        assert_eq!(parse_size("640,360").unwrap(), (640, 360));
        assert!(parse_size("10 x 10").is_err());
        assert_eq!(parse_series_names(" , "), Vec::<String>::new());
        assert_eq!(parse_series_names("Sales, , Cost"), vec!["Sales", "", "Cost"]);
        let mut v = view();
        v.select(at("A1"), at("A3"));
        let i = v.add_chart(ChartKind::Column).unwrap();
        let e = ChartEdit {
            title: " Totals ".into(),
            kind: ChartKind::Line,
            sheet: String::new(),
            data: Area::new(at("A1"), at("A2")),
            skip: Vec::new(),
            series_names: vec!["Amount".into()],
            width: 640,
            height: 360,
            legend: false,
            grid: true,
            labels: true,
            switch_rc: false,
            axis_titles: ("Month".into(), String::new()),
        };
        v.edit_chart(i, e).unwrap();
        let c = &v.look().charts[i];
        assert_eq!((c.x_title.as_str(), c.y_title.as_str()), ("Month", ""));
        assert_eq!((c.title.as_str(), c.kind, c.width, c.labels, c.legend), ("Totals", ChartKind::Line, 640, true, false));
        assert_eq!(c.series_names, vec!["Amount"]);
        assert_eq!(v.undo().unwrap().as_deref(), Some("Edit chart"));
        assert_eq!(v.look().charts[i].kind, ChartKind::Column);
    }

    #[test]
    fn paste_and_fill_extend_beyond_used_cells() {
        let mut v = View::new(Workbook::new());
        v.select(at("C3"), at("E5"));
        assert_eq!(v.paste("7").unwrap(), 9);
        assert_eq!(v.input(at("E5")), "7");
        v.undo().unwrap();
        v.set_input(at("A1"), "3").unwrap();
        v.select(at("A1"), at("A5"));
        assert_eq!(v.fill_down_right(true).unwrap(), 4);
        v.select(at("A5"), at("E5"));
        assert_eq!(v.fill_down_right(false).unwrap(), 4);
        assert_eq!(v.input(at("E5")), "3");
    }

    #[test]
    fn paste_special_repeats_a_single_source_and_moves_formulas() {
        let mut v = View::new(Workbook::new());
        v.set_input(at("A1"), "4").unwrap();
        v.set_input(at("B1"), "=A1+1").unwrap();
        v.select(at("B1"), at("B1"));
        v.copy().unwrap();
        v.select(at("B2"), at("B4"));
        assert_eq!(v.paste_special(PasteMode::Values).unwrap(), 3);
        assert_eq!(v.input(at("B4")), "5");
        v.undo().unwrap();
        v.paste_original().unwrap();
        assert_eq!(v.input(at("B4")), "=A4+1");
    }

    #[test]
    fn rejected_paste_keeps_contents_and_selection() {
        let mut v = View::new(Workbook::new());
        v.select(at("A1"), at("B1"));
        v.paste("1\t2").unwrap();
        let clip = v.copy().unwrap();
        v.set_cursor(at("XFD1"), false);
        assert!(v.paste(&clip).is_err());
        assert!(v.paste_special(PasteMode::Values).is_err());
        assert_eq!(v.input(at("XFD1")), "");
        v.set_cursor(at("A1048576"), false);
        assert!(v.paste_special(PasteMode::Transpose).is_err());
        assert_eq!(v.input(at("A1048576")), "");
        v.set_cursor(at("B1"), false);
        v.set_validation("서울,부산").unwrap();
        v.set_cursor(at("A1"), false);
        assert!(v.paste("5\t6").is_err());
        assert_eq!(v.selection(), Rect::of(at("A1"), at("A1")));
        assert_eq!(v.input(at("A1")), "1");
    }

    #[test]
    fn clipboard_round_trip() {
        let mut v = view();
        v.select(at("A1"), at("A3"));
        v.format("Bold", |s| s.bold = true).unwrap();
        let text = v.copy().unwrap();
        assert_eq!(text, "1\r\n2\r\n3\r\n");
        v.set_cursor(at("C1"), false);
        assert_eq!(v.paste(&text).unwrap(), 3);
        assert_eq!(v.input(at("C3")), "=C1+C2", "pasting our own copy moves the formula");
        assert!(v.style(at("C2")).bold, "and keeps the format");
        assert_eq!(v.selection(), Rect::of(at("C1"), at("C3")));
        v.undo().unwrap();
        assert!(!v.style(at("C2")).bold && v.input(at("C3")).is_empty(), "one undo step");
        v.set_cursor(at("D1"), false);
        assert_eq!(parse_tsv("\"a\r\nb\"\tc\r\n"), [["a\nb", "c"]]);
        v.paste("x\t\"a\tb\"\r\n\"say \"\"hi\"\"\"\t2\r\n").unwrap();
        assert_eq!((v.input(at("E1")), v.input(at("D2"))), ("a\tb".into(), "say \"hi\"".into()));
        // one value fills the selection
        v.select(at("F1"), at("F3"));
        assert_eq!(v.paste("7").unwrap(), 3);
        let shown: Vec<String> = v.stats().into_iter().map(|(k, x)| format!("{k} {x}")).collect();
        assert_eq!(shown[..3], ["평균 7", "개수 3", "합계 21"]);
        v.clear_selection().unwrap();
        assert_eq!(v.input(at("F2")), "");
        assert_eq!(parse_tsv("a\nb\n"), vec![vec!["a".to_string()], vec!["b".to_string()]]);
    }

    #[test]
    fn small_turns_of_the_wheel_add_up() {
        let turn = |t: &mut Turns, delta: i32| t.lines(delta as f32 / 40.0);
        let mut t = Turns::default();
        assert_eq!((turn(&mut t, 120), turn(&mut t, -240)), (3, -6), "a notch is three lines");
        for delta in [1, 7, 15, 30, -10] {
            let moved: i64 = (0..240).map(|_| turn(&mut t, delta)).sum();
            assert_eq!(moved, delta as i64 * 6, "{delta}");
        }
        assert_eq!((turn(&mut t, 30), turn(&mut t, -30), turn(&mut t, -10)), (0, 0, -1), "the other way at once");
    }

    #[test]
    fn what_painting_keeps_follows_every_change() {
        let mut v = view();
        v.apply((0..4).map(|r| (CellCoord::new(r, 5), (r * 10).to_string())).collect(), "values").unwrap();
        v.select(at("F1"), at("F4"));
        let bar = CondRule::highlight(v.selection().area(), "", CellStyle::default());
        v.add_cond_rule(CondRule { kind: aegis_core::present::CondKind::DataBar, ..bar }).unwrap();
        v.change_look("chart", |l| {
            l.charts.push(Chart::new(ChartKind::Column, Area::new(at("F1"), at("F4")), at("H1")));
            Ok(())
        })
        .unwrap();
        let bar = |v: &View| v.paint_style(at("F3")).1.bar.unwrap().fraction;
        let last = |v: &View| v.plotted(&v.look().charts[0]).series[0].1[3];
        assert!((bar(&v) - 2.0 / 3.0).abs() < 1e-9, "{}", bar(&v));
        assert_eq!((last(&v), last(&v)), (Some(30.0), Some(30.0)));
        // another cell changes the scale; also without the steps of the view, and by a calculation
        v.apply(vec![(at("F4"), "40".into())], "edit").unwrap();
        assert_eq!((bar(&v), last(&v)), (0.5, Some(40.0)));
        v.wb.set("Sheet1", at("F4"), "=A100+80").unwrap();
        v.wb.recalc();
        assert_eq!((bar(&v), last(&v)), (0.25, Some(80.0)));
        v.undo().unwrap();
        assert!((bar(&v) - 2.0 / 3.0).abs() < 1e-9);
        // a sheet of its own
        v.add_sheet().unwrap();
        assert_eq!(v.paint_style(at("F3")).1.bar, None);
        v.select_sheet(0);
        assert!(v.paint_style(at("F3")).1.bar.is_some());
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
    fn hiding_and_showing_sheets() {
        let mut v = view();
        assert!(v.hide_sheet(true).is_err(), "the last visible sheet stays");
        v.add_sheet().unwrap();
        v.select_sheet(1);
        v.hide_sheet(true).unwrap();
        assert_eq!((v.sheet, v.shown_sheets()), (0, vec![0]));
        v.undo().unwrap();
        assert_eq!(v.shown_sheets(), [0, 1]);
        v.redo().unwrap();
        // a jump to a hidden sheet shows its tab while it is open
        v.select_sheet(1);
        assert_eq!(v.shown_sheets(), [0, 1]);
        v.select_sheet(0);
        assert_eq!(v.show_all_sheets().unwrap(), 1);
        assert_eq!(v.shown_sheets(), [0, 1]);
        assert_eq!(v.show_all_sheets().unwrap(), 0);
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
        // a CSV file keeps its titles in the column names: its first record is filtered and sorted too
        let mut wb = Workbook::new();
        let csv = "지역,담당,매출\n서울,김,\n부산,이,5\n서울,박,7\n".as_bytes();
        aegis_io::csv::import(&mut wb, "Sheet1", csv, &Default::default()).unwrap();
        let mut c = View::new(wb);
        c.toggle_filter().unwrap();
        assert!(c.look().filter.as_ref().is_some_and(|f| f.names_as_titles && f.header_row == 0));
        assert_eq!(c.filter_values(1), ["김", "박", "이"]);
        c.filter_column(0, None, Some(["부산".to_string()].into())).unwrap();
        assert!(c.row_hidden(0) && !c.row_hidden(1) && c.row_hidden(2));
        assert_eq!(c.cursor, at("A2"), "the active cell stays in sight");
        c.filter_column(0, None, None).unwrap();
        c.filter_column(2, Some(">=7"), None).unwrap();
        assert!(c.row_hidden(0) && c.row_hidden(1) && !c.row_hidden(2));
        c.set_cursor(at("A1"), false);
        c.insert_rows().unwrap();
        assert!(c.look().filter.as_ref().is_some_and(|f| f.header_row == 0), "a row on top is a record, not a title");
        c.undo().unwrap();
        c.clear_filters().unwrap();
        c.set_cursor(at("A1"), false);
        c.sort(true).unwrap();
        assert_eq!((c.input(at("A1")), c.input(at("A3"))), ("부산".into(), "서울".into()));
        // ... summarized, plotted and checked too
        let sheet = c.sheet;
        let name = c.pivot(0, 2, PivotOp::Sum).unwrap();
        let shown = |c: &View, a: &str| c.wb.value_a1(&name, a).display();
        assert_eq!((shown(&c, "B1"), shown(&c, "A2"), shown(&c, "B2"), shown(&c, "B4")), ("합계: 매출".into(), "부산".into(), "5".into(), "12".into()));
        c.select_sheet(sheet);
        c.set_cursor(at("A1"), false);
        let i = c.add_chart(ChartKind::Column).unwrap();
        let plotted = c.chart_data(&c.look().charts[i]);
        assert_eq!((plotted.categories.len(), plotted.series.last().unwrap().0.as_str()), (3, "매출"));
        c.wb.sheet_mut("Sheet1").unwrap().column_mut(1).set_contract(&aegis_core::contract::Contract { regex: "김|박".into(), ..Default::default() });
        assert_eq!(c.check_contracts(1, false).unwrap().rows[0].source_row, 1);
        // a title row above text only stays on top when the filter says it is one
        let mut words = filled_view(&[("A1", "이름"), ("A2", "나"), ("A3", "가")]);
        words.toggle_filter().unwrap();
        words.set_cursor(at("A2"), false);
        words.sort(true).unwrap();
        assert_eq!((words.input(at("A1")), words.input(at("A2"))), ("이름".into(), "가".into()));
        // a table longer than 10,000 rows is one table
        let mut long = View::new(Workbook::new());
        let cells = (0..12_000u64).flat_map(|r| {
            [(CellCoord::new(r, 0), if r == 0 { "Title".to_string() } else { (12_000 - r).to_string() }), (CellCoord::new(r, 1), format!("row {r}"))]
        });
        long.apply(cells.collect(), "seed").unwrap();
        long.set_cursor(at("A1"), false);
        let r = long.current_region();
        assert_eq!((r.r0, r.r1, r.c0, r.c1), (0, 11_999, 0, 1));
        long.set_cursor(at("A2"), false);
        long.sort(true).unwrap();
        assert_eq!((long.input(at("A2")), long.input(at("B2")), long.input(at("A12000"))), ("1".into(), "row 11999".into(), "11999".into()));
        let mut mixed = View::new(Workbook::new());
        let cells = ["Title", "10", "9", "b", "-2", "100", "a"];
        mixed.apply(cells.iter().enumerate().map(|(r, v)| (CellCoord::new(r as u64, 0), v.to_string())).collect(), "seed").unwrap();
        mixed.toggle_filter().unwrap();
        assert_eq!(mixed.filter_values(0), ["-2", "9", "10", "100", "a", "b"], "numbers by size, then text");
        t.filter_column(1, Some(">8"), None).unwrap();
        let prior = t.look().filter.clone();
        t.clear_filters().unwrap();
        assert_eq!(t.filtered_count(), 0);
        t.undo().unwrap();
        assert_eq!(t.look().filter, prior);
        assert_eq!(t.filtered_count(), 3);
        t.redo().unwrap();
        assert_eq!(t.filtered_count(), 0);
        t.filter_column(0, None, None).unwrap();
        assert_eq!(t.filtered_count(), 0);

        let p = t.pivot(0, 1, PivotOp::Sum).unwrap();
        assert_eq!(t.sheet_name(), p);
        assert_eq!(t.input(at("B1")), "합계: Sales");
        assert_eq!(aegis_core::pivot::pivots(t.sheet()).len(), 1, "the pivot is live");
        let shown: Vec<(String, String)> = (1..5).map(|r| (t.input(CellCoord::new(r, 0)), t.input(CellCoord::new(r, 1)))).collect();
        assert!(shown.contains(&("North".into(), "17".into())), "{shown:?}");
        assert_eq!(t.input(at("A5")), "총합계");
        assert_eq!(t.input(at("B5")), "23");
        t.select_sheet(0);
        t.set_cursor(at("B2"), false);
        t.set_input(at("B2"), "100").unwrap();
        assert_eq!(t.refresh_pivots().unwrap(), 1);
        t.select_sheet(0);
        assert_eq!(t.region_titles().len(), t.current_region().c1 as usize + 1);
        let title = t.region_titles()[0].clone();
        let plan = PivotPlan { rows: &title, values: "B, 평균:B", filters: "", ..Default::default() };
        let many = t.pivot_plan(plan).unwrap();
        assert_eq!((t.sheet_name(), t.sheet().value(at("C1")).display().starts_with("평균: ")), (many, true));
        assert!(t.sheet().look.style(at("A1")).unwrap().bold);
        assert!(t.pivot_plan(PivotPlan { rows: "없는 열", values: "B", ..Default::default() }).is_err());
        let pi = t.wb.sheet_index(&p).unwrap();
        t.select_sheet(pi);
        assert_ne!(t.input(at("B5")), "23", "refresh reads the new source");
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
        assert!(!v.paint_style(at("A1")).0.bold);
        assert!(v.paint_style(at("A3")).0.bold, "the rule covers the selection");
        let rule = CondRule {
            kind: aegis_core::present::CondKind::Formula,
            criterion: "=A1>1".into(),
            ..CondRule::highlight(Area::cell(at("A1")), "", CellStyle { italic: true, ..Default::default() })
        };
        v.add_cond_rule(rule).unwrap();
        assert!(v.paint_style(at("A2")).0.italic && !v.paint_style(at("A1")).0.italic, "formulas move with the cell");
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

    #[test]
    fn painter_border_colour_and_outline() {
        let mut v = View::new(Workbook::new());
        let rows = [["지역", "매출"], ["서울", "10"], ["서울", "20"], ["부산", "5"]];
        let edits = rows.iter().enumerate().flat_map(|(r, row)| row.iter().enumerate().map(move |(c, x)| (CellCoord::new(r as u64, c as u32), x.to_string())));
        v.apply(edits.collect(), "seed").unwrap();
        // format painter: a 1x2 pattern repeated over a 2x4 selection
        v.select(at("A1"), at("A1"));
        v.format("bold", |s| s.bold = true).unwrap();
        v.select(at("A1"), at("B1"));
        let f = v.copy_formats();
        assert_eq!((f.rows, f.cols), (1, 2));
        v.select(at("D1"), at("G2"));
        assert_eq!(v.apply_formats(&f).unwrap(), 8);
        assert!(v.style(at("D2")).bold && !v.style(at("E2")).bold && v.style(at("F1")).bold);
        v.undo().unwrap();
        assert!(!v.style(at("D2")).bold);
        // border colour: existing borders and new ones
        v.select(at("A1"), at("B2"));
        v.set_borders("all").unwrap();
        assert_eq!(v.set_border_color(Some(0xFF0000)).unwrap(), 4);
        assert_eq!(v.style(at("B2")).pens[0].rgb, Some(0xFF0000));
        v.select(at("C3"), at("C3"));
        v.set_borders("bottom").unwrap();
        assert_eq!(v.style(at("C3")).pens[3].rgb, Some(0xFF0000));
        // outline: folding hides the group's other rows and follows edits
        v.select(at("A2"), at("A2"));
        let rev = v.rev;
        v.outline_by_column().unwrap();
        assert!(v.outline_toggle(1));
        assert!(v.row_hidden(2) && !v.row_hidden(1) && !v.row_hidden(3));
        v.set_input(at("B4"), "7").unwrap();
        assert!(v.rev != rev && v.row_hidden(2), "the outline is rebuilt and stays folded");
        v.outline_all(false);
        assert!(!v.row_hidden(2));
        v.add_sheet().unwrap();
        assert!(v.outline_here().is_none());
    }
}
