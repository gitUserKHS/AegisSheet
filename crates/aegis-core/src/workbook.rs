//! Workbook: sheets of sparse cells, defined names, dependency-ordered recalculation with cycle
//! detection, and dynamic-array spills.
//!
//! Recalculation builds a dependency graph between formula cells from their references (ranges,
//! whole columns, spill references `A1#` and defined names), orders it topologically (Kahn) and
//! evaluates each formula once. Cells left in a cycle show `#CYCLE!`. Spill ranges are only
//! known after evaluation, so the pass repeats until the spill layout is stable.

use crate::date::IsoDate;
use crate::formula::eval::{Evaluator, Host, R};
use crate::formula::functions::read_typed;
use crate::formula::numfmt::is_date_format;
use crate::formula::parser::{parse_formula, parse_name_formula, Expr, RefExpr, StructRef, INTERSECT, INVOKE, RANGE, UNION};
use crate::formula::registry::{FunctionProvider, FunctionRegistry};
use crate::iterate::Group;
use crate::json::Json;
use crate::packages::{ExtensionMap, PackageRequirement};
use crate::present::{self, Chart, ChartData, Look};
use crate::unit::Unit;
use crate::value::{col_name, parse_typed, plain_number, Array, CellCoord, ErrorCode, StrongType, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// Largest spill a formula may produce.
pub const MAX_SPILL_CELLS: u64 = 4_000_000;
const MAX_PASSES: usize = 8;

#[derive(Clone, Debug)]
pub struct Cell {
    /// Text as typed (`=...` for formulas)
    pub input: String,
    pub value: Value,
    pub formula: Option<Arc<Expr>>,
    /// Array result of a formula that spilled (anchored at this cell)
    pub spill: Option<Arc<Array>>,
    /// True when a loaded formula calls a function from an uninstalled package and we kept its
    /// cached result from the file instead of overwriting it with `#NAME?`.
    pub cached_preserved: bool,
    /// Unregistered function names encountered in this cell's formula.
    pub missing_functions: Vec<String>,
}

/// AES-256-GCM ciphertext of one cell (12-byte nonce, 16-byte tag).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EncryptedBlob {
    pub nonce: Vec<u8>,
    pub ct: Vec<u8>,
    pub tag: Vec<u8>,
}

/// What an encrypted cell shows while its key is locked.
pub const LOCKED_TEXT: &str = "****";

/// Per-column schema: name, strict type, unit and encryption identity.
#[derive(Clone, Debug)]
pub struct ColumnSchema {
    pub name: String,
    pub ty: StrongType,
    pub unit: Option<Unit>,
    pub encrypted: bool,
    pub key_id: String,
    /// Encryption identity bound into the AAD (empty = legacy v1 AAD)
    pub enc_uid: String,
    pub width_px: u32,
    /// Fields this engine does not model yet (data contracts ...) as raw JSON, kept for round-trips
    pub extra: Vec<(String, String)>,
}

impl ColumnSchema {
    /// Default schema of column `idx`: its letter as name, Any type, 110 px.
    pub fn new(idx: u32) -> ColumnSchema {
        ColumnSchema {
            name: col_name(idx),
            ty: StrongType::Any,
            unit: None,
            encrypted: false,
            key_id: String::new(),
            enc_uid: String::new(),
            width_px: 110,
            extra: Vec::new(),
        }
    }
}

/// Field of `ColumnSchema::extra` with the title cell an encrypted column keeps readable. The
/// ciphertext of that cell is stored too, so versions that do not know the field show `****` there.
const TITLE_KEY: &str = "enc_title";

impl ColumnSchema {
    /// The title cell an encrypted column keeps readable: its row and text. Ask
    /// `Sheet::is_encrypted_cell` whether a cell still is that title.
    pub fn title_cell(&self) -> Option<(u64, String)> {
        let j = Json::parse(&self.extra.iter().find(|(k, _)| k == TITLE_KEY)?.1).ok()?;
        Some((u64::try_from(j.get("row")?.as_i64()?).ok()?, j.str_of("text")?.to_string()))
    }

    pub fn set_title_cell(&mut self, title: Option<(u64, &str)>) {
        self.extra.retain(|(k, _)| k != TITLE_KEY);
        if let Some((row, text)) = title {
            let mut j = Json::obj();
            j.set("row", Json::Int(row as i64));
            j.set("text", Json::str(text));
            self.extra.push((TITLE_KEY.into(), j.dump()));
        }
    }
}

/// A workbook-level defined name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinedName {
    /// Name as written (lookups ignore case)
    pub name: String,
    /// Formula without the leading `=`
    pub formula: String,
    pub comment: String,
    /// its references without `$` count from the cell that uses the name, as in Excel (written as
    /// seen from A1); names made here mean the cells they say
    pub relative: bool,
    /// Excel does not list it
    pub hidden: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub name: String,
    pub(crate) cells: BTreeMap<CellCoord, Cell>,
    /// Cells covered by a spill -> anchor
    pub(crate) ghosts: HashMap<CellCoord, CellCoord>,
    /// Column schemas (columns past the end use `ColumnSchema::new`)
    pub columns: Vec<ColumnSchema>,
    pub frozen_rows: u64,
    pub frozen_cols: u32,
    /// Sheet data this engine does not model yet (styles, charts ...) as raw JSON, kept for round-trips
    pub extras: Vec<(String, String)>,
    /// Ciphertexts of encrypted cells
    pub(crate) blobs: BTreeMap<CellCoord, EncryptedBlob>,
    /// Styles, merges, notes, conditional formats, filter, charts ...
    pub look: crate::present::Look,
    /// Package-owned sheet data (`extensions: { "<pkg>": { "version": "...", "data": ... } }`),
    /// preserved verbatim even when the package is not installed.
    pub extensions: ExtensionMap,
}

impl Sheet {
    pub fn new(name: &str) -> Sheet {
        Sheet { name: name.to_string(), ..Default::default() }
    }

    /// Schema of a column (None past the defined columns).
    pub fn column(&self, col: u32) -> Option<&ColumnSchema> {
        self.columns.get(col as usize)
    }

    /// Column names kept only in the column settings, as CSV and JSONL imports leave them: row 0
    /// is already data then. `None` when there are no such names, or when row 0 repeats them (an
    /// ordinary header row).
    pub fn schema_header(&self) -> Option<Vec<String>> {
        let named = |c: u32| self.column(c).map(|s| s.name.as_str()).filter(|n| !n.is_empty() && *n != crate::value::col_name(c));
        // most sheets have no names, and the used area takes a look at every cell
        if !(0..self.columns.len() as u32).any(|c| named(c).is_some()) {
            return None;
        }
        let (rows, cols) = self.used_size();
        if rows == 0 || !(0..cols).any(|c| named(c).is_some()) {
            return None;
        }
        let first: Vec<(u32, Value)> = (0..cols).filter(|&c| !self.is_encrypted(c)).map(|c| (c, self.value(CellCoord::new(0, c)))).collect();
        let same = |c: u32, v: &Value| matches!(v, Value::Text(t) if named(c).is_some_and(|n| n.eq_ignore_ascii_case(t)));
        // a title over a column without a name does not make the row a record
        let repeats = first.iter().any(|(c, v)| same(*c, v))
            && first.iter().all(|(c, v)| v.is_empty() || same(*c, v) || (named(*c).is_none() && matches!(v, Value::Text(_))));
        (!repeats).then(|| (0..cols).map(|c| named(c).map_or_else(|| crate::value::col_name(c), str::to_string)).collect())
    }

    /// True when the titles of the sheet's table are the names of its columns and row 0 is a record
    /// like any other. Stricter than `schema_header`: where some columns have no title of their
    /// own, a row 0 that looks like titles is taken for them.
    pub fn names_are_titles(&self) -> bool {
        let Some(names) = self.schema_header() else { return false };
        let cols = names.len() as u32;
        (0..cols).all(|c| self.has_title(c) || self.value(CellCoord::new(0, c)).is_empty()) || !self.looks_like_titles(0, 0, cols.saturating_sub(1))
    }

    /// True when the block from `row` down in columns `c0..=c1` has its titles in the names of its
    /// columns (see `names_are_titles`): its first row is a record then.
    pub fn titled_by_names(&self, row: u64, c0: u32, c1: u32) -> bool {
        self.names_title_block(self.names_are_titles(), row, c0, c1)
    }

    /// A block beside the table, over columns without names, has its titles in cells.
    fn names_title_block(&self, names_are_titles: bool, row: u64, c0: u32, c1: u32) -> bool {
        let named = |c: u32| self.column(c).is_some_and(|s| !s.name.is_empty() && s.name != col_name(c));
        names_are_titles && (c0..=c1.min(self.columns.len() as u32)).any(named) && (row == 0 || !self.looks_like_titles(row, c0, c1))
    }

    /// What a chart of this sheet plots.
    pub fn chart_data(&self, chart: &Chart) -> ChartData {
        self.chart_data_with(chart, self.names_are_titles())
    }

    /// `chart_data` for callers that know whether `names_are_titles`. For a chart over another sheet
    /// (`Chart::sheet`), call it on that sheet.
    pub fn chart_data_with(&self, chart: &Chart, names_are_titles: bool) -> ChartData {
        let a = chart.data;
        let name = |c: u32| self.column_title(c);
        let named = self.names_title_block(names_are_titles, a.r0, a.c0, a.c1);
        Look::chart_data(chart, named.then_some(&name as &dyn Fn(u32) -> String), &|at| self.value(at))
    }

    /// True when a column has a name of its own: not its letter, nor the "Col3" that a file without
    /// titles gets.
    pub fn has_title(&self, col: u32) -> bool {
        self.column(col).is_some_and(|c| !c.name.is_empty() && c.name != col_name(col) && c.name != format!("Col{}", col + 1))
    }

    /// The name of a column, or its letter.
    pub fn column_title(&self, col: u32) -> String {
        self.column(col).map(|c| c.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| col_name(col))
    }

    /// Mutable schema of a column, defining default columns up to it.
    pub fn column_mut(&mut self, col: u32) -> &mut ColumnSchema {
        while self.columns.len() <= col as usize {
            let idx = self.columns.len() as u32;
            self.columns.push(ColumnSchema::new(idx));
        }
        &mut self.columns[col as usize]
    }

    /// True when the cell's column is encrypted.
    pub fn is_encrypted(&self, col: u32) -> bool {
        self.column(col).is_some_and(|c| c.encrypted)
    }

    /// True when the cell holds a value of an encrypted column: every cell of the column but the
    /// title kept readable. That is a title only while the cell still says what the title says.
    pub fn is_encrypted_cell(&self, at: CellCoord) -> bool {
        self.is_encrypted(at.col) && self.readable_title(at.col).is_none_or(|(row, _)| row != at.row)
    }

    /// Row and text of the readable title of an encrypted column.
    pub fn readable_title(&self, col: u32) -> Option<(u64, String)> {
        let (row, text) = self.column(col).filter(|c| c.encrypted)?.title_cell()?;
        matches!(self.value(CellCoord::new(row, col)), Value::Text(t) if *t == *text).then_some((row, text))
    }

    /// The row of the topmost cell of `col` when that cell is clearly the title of the column: its
    /// row looks like titles, and it has no digits while almost every value under it does (or is not
    /// text at all). `None` when in doubt, so that a first record is never taken for a title.
    pub fn sure_title_row(&self, col: u32) -> Option<u64> {
        if self.names_are_titles() {
            return None;
        }
        let digits = |v: &Value| !matches!(v, Value::Text(t) if !t.chars().any(|c| c.is_ascii_digit() || c == '@'));
        let mut cells = self.cells.iter().filter(|(at, c)| at.col == col && !c.value.is_empty());
        let (at, first) = cells.next()?;
        if digits(&first.value) || !self.looks_like_titles(at.row, 0, self.used_size().1.saturating_sub(1)) {
            return None;
        }
        let (mut n, mut like) = (0u64, 0u64);
        for (_, c) in cells {
            n += 1;
            like += u64::from(digits(&c.value));
        }
        (n > 0 && like * 10 >= n * 9).then_some(at.row)
    }

    pub fn blob(&self, at: CellCoord) -> Option<&EncryptedBlob> {
        self.blobs.get(&at)
    }

    pub fn blobs(&self) -> impl Iterator<Item = (&CellCoord, &EncryptedBlob)> {
        self.blobs.iter()
    }

    /// Stores ciphertext for a cell; `None` removes it.
    pub fn set_blob(&mut self, at: CellCoord, blob: Option<EncryptedBlob>) {
        match blob {
            Some(b) => self.blobs.insert(at, b),
            None => self.blobs.remove(&at),
        };
    }

    /// Stores a literal cell exactly as given (loaders and the key store use this; it does not
    /// check types or encryption).
    pub fn put_value(&mut self, at: CellCoord, input: String, value: Value) {
        self.cells.insert(at, Cell { input, value, formula: None, spill: None, cached_preserved: false, missing_functions: Vec::new() });
    }

    /// Shows a cell of a locked column: `****`, or the text of the column's title.
    pub fn put_locked(&mut self, at: CellCoord) {
        let title = self.column(at.col).and_then(ColumnSchema::title_cell).filter(|(row, _)| *row == at.row);
        let v = Value::text(title.map_or_else(|| LOCKED_TEXT.to_string(), |(_, text)| text));
        self.put_value(at, crate::value::input_text(&v), v);
        self.look.kept.rich.remove(&at);
    }

    /// Stores a formula; text that does not parse is kept as written and shows `#NAME?`.
    /// Returns false for such a formula.
    pub fn put_formula(&mut self, at: CellCoord, text: &str) -> bool {
        self.put_formula_cached(at, text, Value::err(ErrorCode::Name))
    }

    /// `put_formula`, showing `cached` (e.g. Excel's last result) when the text does not parse.
    pub fn put_formula_cached(&mut self, at: CellCoord, text: &str, cached: Value) -> bool {
        self.put_formula_with_cache(at, text, cached, None)
    }

    /// Stores a formula together with its last cached value and optional spilled array from file.
    /// If a called function is not installed on this machine, `recalc` keeps this cached result
    /// intact instead of clobbering it with `#NAME?`.
    pub fn put_formula_with_cache(&mut self, at: CellCoord, text: &str, cached: Value, cached_spill: Option<Arc<Array>>) -> bool {
        let text = if text.starts_with('=') { text.to_string() } else { format!("={text}") };
        let has_cache = !cached.is_empty() || cached_spill.is_some();
        match parse_formula(&text) {
            Ok(expr) => {
                self.cells.insert(
                    at,
                    Cell {
                        input: text,
                        value: cached,
                        formula: Some(Arc::new(expr)),
                        spill: cached_spill,
                        cached_preserved: has_cache,
                        missing_functions: Vec::new(),
                    },
                );
                true
            }
            Err(_) => {
                self.cells.insert(
                    at,
                    Cell { input: text, value: cached, formula: None, spill: cached_spill, cached_preserved: has_cache, missing_functions: Vec::new() },
                );
                false
            }
        }
    }

    /// Removes a cell (and its ciphertext).
    pub fn remove(&mut self, at: CellCoord) {
        self.cells.remove(&at);
        self.blobs.remove(&at);
        self.look.kept.rich.remove(&at);
    }

    pub fn cell(&self, at: CellCoord) -> Option<&Cell> {
        self.cells.get(&at)
    }

    pub fn cells(&self) -> impl Iterator<Item = (&CellCoord, &Cell)> {
        self.cells.iter()
    }

    /// The cells inside an area in row order, without a look at those outside it.
    pub fn cells_in(&self, area: &present::Area) -> impl Iterator<Item = (&CellCoord, &Cell)> {
        let (from, to) = (CellCoord::new(area.r0, area.c0), CellCoord::new(area.r1, area.c1));
        let empty = area.r1 < area.r0 || area.c1 < area.c0;
        let (c0, c1) = (area.c0, area.c1);
        let mut next = (!empty).then(|| self.cells.range(from..=to));
        let mut outside = 0;
        std::iter::from_fn(move || loop {
            let (at, cell) = next.as_mut()?.next()?;
            if (c0..=c1).contains(&at.col) {
                outside = 0;
                return Some((at, cell));
            }
            // a few cells beside the area are passed one by one; many are jumped over
            outside += 1;
            if outside > 8 {
                outside = 0;
                let start = CellCoord::new(if at.col > c1 { at.row + 1 } else { at.row }, c0);
                next = (start <= to).then(|| self.cells.range(start..=to));
            }
        })
    }

    /// Displayed value at a coordinate (inputs, formula results and spilled values).
    pub fn value(&self, at: CellCoord) -> Value {
        if let Some(c) = self.cells.get(&at) {
            return match &c.spill {
                Some(arr) => arr.at(0, 0).clone(),
                None => c.value.clone(),
            };
        }
        if let Some(anchor) = self.ghosts.get(&at) {
            if let Some(arr) = self.cells.get(anchor).and_then(|c| c.spill.as_ref()) {
                return arr.at((at.row - anchor.row) as usize, (at.col - anchor.col) as usize).clone();
            }
        }
        Value::Empty
    }

    /// Text written into a cell by a person, an agent or a query: a plain number in a cell that shows a date
    /// is the serial number of a date, as in Excel. A small number over a date without a format is
    /// left alone: nothing on the sheet says that it would become a day in 1900.
    pub fn as_typed<'t>(&self, at: CellCoord, text: &'t str) -> Cow<'t, str> {
        let any = self.column(at.col).is_none_or(|c| matches!(c.ty, StrongType::Any | StrongType::IsoDate) && !c.encrypted);
        let Some(serial) = plain_number(text).filter(|n| any && *n >= 0.0) else { return Cow::Borrowed(text) };
        let format = self.look.style(at).map_or("", |s| s.num_format.as_str());
        let dated = is_date_format(format) || (format.is_empty() && serial >= 10_000.0 && matches!(self.value(at), Value::Date(_)));
        match IsoDate::from_excel_serial(serial).filter(|_| dated) {
            Some(d) => Cow::Owned(d.to_string()),
            None => Cow::Borrowed(text),
        }
    }

    /// `as_typed` for what a person types or pastes from another program. Text that Excel reads as a
    /// number (`1,000`, `12:30`, `2026-1-5`) is that number; the second part is the number format it
    /// brings along when the cell has none. Queries and saved drafts keep such text as it is.
    pub fn as_entered<'t>(&self, at: CellCoord, text: &'t str) -> (Cow<'t, str>, Option<String>) {
        let any = self.column(at.col).is_none_or(|c| c.ty == StrongType::Any && !c.encrypted);
        let format = self.look.style(at).map_or("", |s| s.num_format.as_str());
        if any && format != "@" {
            if let Some((number, own)) = read_typed(text) {
                return (Cow::Owned(number), Some(own).filter(|f| !f.is_empty() && matches!(format, "" | "General")));
            }
        }
        (self.as_typed(at, text), None)
    }

    /// Every value of an area, those a formula spills there included; blank cells are left out.
    pub fn for_values_in(&self, r0: u64, c0: u32, r1: u64, c1: u32, f: &mut dyn FnMut(CellCoord, &Value)) {
        let inside = |at: &CellCoord| (r0..=r1).contains(&at.row) && (c0..=c1).contains(&at.col);
        for (at, c) in self.cells.range(CellCoord::new(r0, 0)..=CellCoord::new(r1, u32::MAX)).filter(|(at, _)| inside(at)) {
            f(*at, c.spill.as_ref().map_or(&c.value, |a| a.at(0, 0)));
        }
        let mut spilled: Vec<CellCoord> = self.ghosts.keys().filter(|at| inside(at)).copied().collect();
        spilled.sort_unstable();
        spilled.into_iter().for_each(|at| f(at, &self.value(at)));
    }

    /// True when a row has only text and the row below it does not, or when it names years over
    /// amounts (`구분 | 2024 | 2025`).
    pub fn looks_like_titles(&self, row: u64, c0: u32, c1: u32) -> bool {
        let text = |r: u64, c: u32| matches!(self.value(CellCoord::new(r, c)), Value::Text(_) | Value::Empty);
        if (c0..=c1).all(|c| text(row, c)) {
            return (c0..=c1).any(|c| !text(row + 1, c));
        }
        self.has_year_titles(row, c0, c1)
    }

    /// The year a title cell names as a number.
    pub(crate) fn year_title(&self, at: CellCoord) -> Option<i64> {
        match self.value(at) {
            v @ (Value::Int(_, None) | Value::Decimal(_, None) | Value::Double(_, None)) => {
                v.as_f64().filter(|y| y.fract() == 0.0 && (1900.0..=2100.0).contains(y)).map(|y| y as i64)
            }
            _ => None,
        }
    }

    /// Text beside years that count up or down one by one (or any years in bold over plain cells),
    /// over columns that hold something other than years.
    fn has_year_titles(&self, row: u64, c0: u32, c1: u32) -> bool {
        const LOOK_AT: u64 = 50;
        let mut years: Vec<(u32, i64)> = Vec::new();
        let mut texts = 0;
        for c in c0..=c1 {
            let at = CellCoord::new(row, c);
            match (self.year_title(at), self.value(at)) {
                (Some(y), _) if !years.iter().any(|(_, k)| *k == y) => years.push((c, y)),
                (None, Value::Text(_)) => texts += 1,
                (None, Value::Empty) => texts += usize::from(c == c0),
                _ => return false,
            }
        }
        let step = |d: i64| years.len() > 1 && years.windows(2).all(|w| w[1].1 - w[0].1 == d);
        let bold = |r: u64, c: u32| self.look.styles.get(CellCoord::new(r, c)).is_some_and(|s| s.bold);
        let stands_out = || years.iter().all(|&(c, _)| bold(row, c) && !bold(row + 1, c));
        if years.is_empty() || texts == 0 || !(step(1) || step(-1) || stands_out()) {
            return false;
        }
        years.iter().all(|&(c, _)| {
            let mut below = (row + 1..=row + LOOK_AT).map(|r| CellCoord::new(r, c)).filter(|at| !self.value(*at).is_empty()).peekable();
            below.peek().is_none() || below.any(|at| self.year_title(at).is_none())
        }) && years.iter().any(|&(c, _)| (row + 1..=row + LOOK_AT).any(|r| !self.value(CellCoord::new(r, c)).is_empty()))
    }

    /// (rows, cols) of the used area including spills.
    pub fn used_size(&self) -> (u64, u32) {
        let mut rows = 0;
        let mut cols = 0;
        for (at, c) in &self.cells {
            let (h, w) = c.spill.as_ref().map_or((1, 1), |a| (a.rows as u64, a.cols as u32));
            rows = rows.max(at.row + h);
            cols = cols.max(at.col + w);
        }
        (rows, cols)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Workbook {
    pub(crate) sheets: Vec<Sheet>,
    /// UPPERCASE name -> definition
    pub(crate) names: BTreeMap<String, DefinedName>,
    pub(crate) dirty: bool,
    /// see [`Workbook::revision`]
    pub(crate) revision: u64,
    /// Key ids whose encrypted columns are open for editing
    pub(crate) unlocked: HashSet<String>,
    /// Workbook data this engine does not model yet (VBA, WASM modules ...) as raw JSON
    pub extras: Vec<(String, String)>,
    /// Edit history, AI drafts awaiting review and scenario branches
    pub history: crate::history::History,
    /// Sandboxed WASM modules and the UDFs formulas call
    pub wasm: crate::wasm::WasmSandbox,
    /// Microseconds each formula took in the last recalculation (Formula X-Ray bottlenecks)
    pub(crate) eval_us: HashMap<(usize, CellCoord), f64>,
    /// Areas formulas read through computed references (OFFSET, INDIRECT ...) in the last
    /// recalculation, as (sheet index, r0, c0, r1, c1)
    pub(crate) dynamic_refs: HashMap<(usize, CellCoord), Vec<Area>>,
    /// What the circles of the last recalculation read (`iterate`), by their first cell
    pub(crate) settled: HashMap<(usize, CellCoord), u64>,
    /// How many data tables this copy is calculated for, one inside the other
    pub(crate) nested: u8,
    /// Exchange rates `CONVERT_FX` uses
    pub fx: crate::fx::FxTable,
    /// Extensible function provider registry (core + optional packages)
    pub registry: FunctionRegistry,
    /// Package-owned workbook data (`extensions: { "<pkg>": { "version": "...", "data": ... } }`),
    /// preserved verbatim even when the package is not installed.
    pub extensions: ExtensionMap,
    /// Packages required by this workbook (`requires: [{"id":"stem","min":"2.1"}]`),
    /// preserved even when saved on a machine without those packages.
    pub requires: Vec<PackageRequirement>,
}

/// Sheet index and the corners r0, c0, r1, c1.
pub(crate) type Area = (usize, u64, u32, u64, u32);

/// Formula node identity in the dependency graph.
pub(crate) type Node = (usize, CellCoord);

/// An area with more formulas than this is one node of the dependency graph for everyone who reads
/// it: 10,000 lookups in a table of 10,000 formulas would be 100 million edges otherwise.
const SHARED_AREA: usize = 16;

/// Where the formulas are and how far their results spill.
pub(crate) struct FormulaMap {
    /// per sheet: column -> sorted rows of formula cells
    by_col: Vec<BTreeMap<u32, Vec<u64>>>,
    /// per sheet: anchor, rows, columns
    spills: Vec<Vec<(CellCoord, u64, u32)>>,
}

impl FormulaMap {
    pub(crate) fn new(sheets: &[Sheet], nodes: &[Node]) -> FormulaMap {
        let mut by_col: Vec<BTreeMap<u32, Vec<u64>>> = vec![BTreeMap::new(); sheets.len()];
        for &(si, at) in nodes {
            by_col[si].entry(at.col).or_default().push(at.row);
        }
        by_col.iter_mut().flat_map(|m| m.values_mut()).for_each(|rows| rows.sort_unstable());
        let spills =
            sheets.iter().map(|s| s.cells.iter().filter_map(|(at, c)| c.spill.as_ref().map(|a| (*at, a.rows as u64, a.cols as u32))).collect()).collect();
        FormulaMap { by_col, spills }
    }

    /// The formulas whose results an area shows; one can come twice.
    pub(crate) fn read_by(&self, (rs, r0, c0, r1, c1): Area, f: &mut dyn FnMut(Node)) {
        for (col, rows) in self.by_col[rs].range(c0..=c1) {
            let from = rows.partition_point(|r| *r < r0);
            rows[from..].iter().take_while(|r| **r <= r1).for_each(|row| f((rs, CellCoord::new(*row, *col))));
        }
        for &(a, h, w) in &self.spills[rs] {
            if a.row <= r1 && a.row + h > r0 && a.col <= c1 && a.col + w > c0 {
                f((rs, a));
            }
        }
    }
}

/// The formulas whose results come from encrypted columns, directly or through other formulas
/// (`Workbook::secret_results`). What leaves the program shows `****` for them, as it does for the
/// columns themselves: `=A2` would give away what A2 hides.
#[derive(Clone, Debug, Default)]
pub struct SecretResults(HashMap<String, HashSet<CellCoord>>);

impl SecretResults {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// True when the cell shows such a result, or a part of one that spills over it.
    pub fn has(&self, sh: &Sheet, at: CellCoord) -> bool {
        self.0.get(&sh.name).is_some_and(|set| set.contains(&at) || sh.ghosts.get(&at).is_some_and(|anchor| set.contains(anchor)))
    }

    /// The columns of `sh` that hold such results. Queries and scripts treat them like encrypted
    /// columns: a sum over `****` would be wrong without a word.
    pub fn columns(&self, sh: &Sheet) -> BTreeSet<u32> {
        let width = |at: &CellCoord| sh.cells.get(at).and_then(|c| c.spill.as_ref()).map_or(1, |s| s.cols as u32);
        self.0.get(&sh.name).into_iter().flatten().flat_map(|at| at.col..at.col + width(at)).collect()
    }

    /// True when a cell of `sh` from `a` to `b` (its first and last corner) shows such a result.
    pub fn any_in(&self, sh: &Sheet, a: CellCoord, b: CellCoord) -> bool {
        self.0.get(&sh.name).is_some_and(|set| {
            set.iter().any(|at| {
                let (h, w) = sh.cells.get(at).and_then(|c| c.spill.as_ref()).map_or((1, 1), |s| (s.rows as u64, s.cols as u32));
                at.row <= b.row && at.row + h > a.row && at.col <= b.col && at.col + w > a.col
            })
        })
    }
}

impl Workbook {
    pub fn new() -> Workbook {
        let mut wb = Workbook::default();
        wb.add_sheet("Sheet1").ok();
        wb
    }

    pub fn empty() -> Workbook {
        Workbook::default()
    }

    /// Creates a workbook with a single `Sheet1` using an explicit `FunctionRegistry`.
    pub fn with_registry(registry: FunctionRegistry) -> Workbook {
        let mut wb = Workbook { registry, ..Default::default() };
        wb.add_sheet("Sheet1").ok();
        wb
    }

    /// Creates an empty workbook using an explicit `FunctionRegistry`.
    pub fn empty_with_registry(registry: FunctionRegistry) -> Workbook {
        Workbook { registry, ..Default::default() }
    }

    /// Registers a function provider on this workbook.
    pub fn register_provider(&mut self, provider: Arc<dyn FunctionProvider>) {
        self.registry.register(provider);
    }

    /// Returns packages of any functions referenced by a cell's formula that are currently hidden
    /// by the active profile (empty if none or not a formula).
    pub fn hidden_packages_for_cell(&self, sheet: &str, at: CellCoord) -> Vec<String> {
        let Some(expr) = self.sheet(sheet).and_then(|s| s.cell(at)).and_then(|c| c.formula.as_ref()) else {
            return Vec::new();
        };
        let mut pkgs = Vec::new();
        expr.visit_calls(&mut |name| {
            if let Some(pkg) = self.registry.package_of(name) {
                if !self.registry.is_package_visible(pkg) && !pkgs.iter().any(|p| p == pkg) {
                    pkgs.push(pkg.to_string());
                }
            }
        });
        pkgs
    }

    /// Returns unregistered function names referenced by `expr` (excluding LAMBDA/LET locals,
    /// defined-name lambdas, WASM.* calls, and registered core/package functions).
    pub fn unknown_functions_in(&self, expr: &Expr) -> Vec<String> {
        let mut locals: HashSet<String> = HashSet::new();
        expr.visit(&mut |node| {
            if let Expr::Call(name, args) = node {
                if name.eq_ignore_ascii_case("LET") {
                    for pair in args.chunks_exact(2) {
                        if let Expr::Name(n) = &pair[0] {
                            locals.insert(n.to_ascii_uppercase());
                        }
                    }
                } else if name.eq_ignore_ascii_case("LAMBDA") && args.len() >= 2 {
                    for p in &args[..args.len() - 1] {
                        if let Expr::Name(n) = p {
                            locals.insert(n.to_ascii_uppercase());
                        }
                    }
                }
            }
        });
        let mut unknown = Vec::new();
        expr.visit_calls(&mut |name| {
            let up = name.to_ascii_uppercase();
            if up == "LAMBDA" || up == INVOKE || up == RANGE || up == UNION || up == INTERSECT || up == "WASM" || up.starts_with("WASM.") {
                return;
            }
            if locals.contains(&up) || self.names.contains_key(&up) {
                return;
            }
            if self.registry.info(&up).is_some() {
                return;
            }
            // Legacy core aliases (NORMDIST, etc.) not listed in NAMES
            if matches!(up.as_str(), "NORMDIST" | "NORMSDIST" | "NORMINV" | "NORMSINV" | "AVG" | "CONVERT_FX") {
                return;
            }
            if !unknown.iter().any(|u| u == &up) {
                unknown.push(up);
            }
        });
        unknown
    }

    /// Non-core package IDs used by a cell's formula (including `"unknown"` if the cell uses an
    /// uninstalled package function).
    pub fn packages_for_cell(&self, sheet: &str, at: CellCoord) -> Vec<String> {
        let Some(cell) = self.sheet(sheet).and_then(|s| s.cell(at)) else {
            return Vec::new();
        };
        let Some(expr) = cell.formula.as_ref() else {
            return Vec::new();
        };
        let mut pkgs = Vec::new();
        expr.visit_calls(&mut |name| {
            if let Some(pkg) = self.registry.package_of(name) {
                if pkg != "core" && !pkgs.iter().any(|p| p == pkg) {
                    pkgs.push(pkg.to_string());
                }
            }
        });
        if !cell.missing_functions.is_empty() && pkgs.is_empty() {
            if let Some(req) = self.requires.first() {
                pkgs.push(req.id.clone());
            } else {
                pkgs.push("external".to_string());
            }
        }
        pkgs
    }

    /// Merges existing `self.requires` with any non-core packages used in formulas or `extensions`.
    pub fn effective_requires(&self) -> Vec<PackageRequirement> {
        let mut out: Vec<PackageRequirement> = self.requires.clone();
        let mut add = |id: &str| {
            if id.is_empty() || id == "core" {
                return;
            }
            if !out.iter().any(|r| r.id.eq_ignore_ascii_case(id)) {
                out.push(PackageRequirement::new(id, env!("CARGO_PKG_VERSION")));
            }
        };
        for sh in &self.sheets {
            for (_, cell) in sh.cells() {
                if let Some(expr) = &cell.formula {
                    expr.visit_calls(&mut |name| {
                        if let Some(pkg) = self.registry.package_of(name) {
                            add(pkg);
                        }
                    });
                }
            }
            for k in sh.extensions.keys() {
                add(k);
            }
        }
        for k in self.extensions.keys() {
            add(k);
        }
        out
    }

    /// Packages listed in `requires` that are not currently registered in `self.registry`.
    /// Note: built-in non-function packages (`db`, `bi`) are considered available only if
    /// registered or explicitly checked; this checks `self.registry.has_package(&r.id)`.
    pub fn missing_packages(&self) -> Vec<PackageRequirement> {
        self.requires.iter().filter(|r| r.id != "core" && !self.registry.has_package(&r.id)).cloned().collect()
    }

    /// Human-readable Korean notice when a cell shows a preserved cached value for a missing package.
    pub fn missing_package_notice_for_cell(&self, sheet: &str, at: CellCoord) -> Option<String> {
        let cell = self.sheet(sheet)?.cell(at)?;
        if !cell.cached_preserved || cell.missing_functions.is_empty() {
            return None;
        }
        let missing = self.missing_packages();
        let pkg_text = if missing.is_empty() {
            cell.missing_functions.join(", ")
        } else {
            missing.iter().map(|r| format!("{} ≥ {}", r.id, r.min)).collect::<Vec<_>>().join(", ")
        };
        Some(format!("패키지 필요: {pkg_text} — 마지막 저장 값 표시 ({})", cell.missing_functions.join(", ")))
    }

    pub fn sheets(&self) -> &[Sheet] {
        &self.sheets
    }

    pub fn sheet(&self, name: &str) -> Option<&Sheet> {
        self.sheet_index(name).map(|i| &self.sheets[i])
    }

    pub fn sheet_mut(&mut self, name: &str) -> Option<&mut Sheet> {
        let i = self.sheet_index(name)?;
        self.changed();
        Some(&mut self.sheets[i])
    }

    pub fn sheets_mut(&mut self) -> &mut [Sheet] {
        self.changed();
        &mut self.sheets
    }

    /// Defined names in name order.
    pub fn names(&self) -> impl Iterator<Item = &DefinedName> {
        self.names.values()
    }

    /// Marks the columns encrypted with `key_id` as editable (the key store calls this).
    pub fn set_key_unlocked(&mut self, key_id: &str, unlocked: bool) {
        self.revision += 1;
        if unlocked {
            self.unlocked.insert(key_id.to_string());
        } else {
            self.unlocked.remove(key_id);
        }
    }

    pub fn is_key_unlocked(&self, key_id: &str) -> bool {
        self.unlocked.contains(key_id)
    }

    pub fn sheet_index(&self, name: &str) -> Option<usize> {
        self.sheets.iter().position(|s| s.name.eq_ignore_ascii_case(name) || s.name == name)
    }

    /// Empties the sheet `name` (keeping its position) or adds it; used by imports that replace a sheet.
    pub fn replace_sheet(&mut self, name: &str) -> Result<usize, String> {
        match self.sheet_index(name) {
            Some(i) => {
                let n = self.sheets[i].name.clone();
                self.sheets[i] = Sheet::new(&n);
                self.changed();
                Ok(i)
            }
            None => self.add_sheet(name),
        }
    }

    /// Adds a sheet built elsewhere (an imported workbook): a sheet of the same name is
    /// replaced when `replace` is set, else the new one is renamed `Name (2)`. Returns its name.
    pub fn adopt_sheet(&mut self, mut sheet: Sheet, replace: bool) -> String {
        let leaving = self.sheet_index(&sheet.name).filter(|_| replace);
        for k in 0..sheet.look.tables.len() {
            let old = sheet.look.tables[k].name.clone();
            if self.table(&old).is_none_or(|t| Some(t.0) == leaving) && !self.names.contains_key(&old.to_uppercase()) {
                continue;
            }
            let new = self.free_table_name(&old);
            let changed: Vec<(CellCoord, String)> = sheet
                .cells
                .iter()
                .filter(|(_, c)| c.formula.is_some())
                .map(|(at, c)| (*at, crate::formula::rewrite::rename_table(&c.input, &old, &new)))
                .filter(|(at, text)| sheet.cells[at].input != *text)
                .collect();
            for (at, text) in changed {
                let cached = sheet.value(at);
                sheet.put_formula_cached(at, &text, cached);
            }
            sheet.look.tables[k].name = new;
        }
        if let Some(i) = self.sheet_index(&sheet.name) {
            if replace {
                sheet.name = self.sheets[i].name.clone();
                let name = sheet.name.clone();
                self.sheets[i] = sheet;
                self.changed();
                return name;
            }
            let base: String = sheet.name.chars().take(26).collect();
            let mut n = 2;
            while self.sheet_index(&format!("{base} ({n})")).is_some() {
                n += 1;
            }
            sheet.name = format!("{base} ({n})");
        }
        let name = sheet.name.clone();
        self.sheets.push(sheet);
        self.changed();
        name
    }

    /// Takes the sheets out of a workbook (to adopt them into another).
    pub fn into_sheets(self) -> Vec<Sheet> {
        self.sheets
    }

    pub fn add_sheet(&mut self, name: &str) -> Result<usize, String> {
        let n = name.trim();
        if n.is_empty() || n.chars().count() > 31 || n.contains(['[', ']', ':', '*', '?', '/', '\\']) {
            return Err(format!("invalid sheet name '{n}'"));
        }
        if self.sheet_index(n).is_some() {
            return Err(format!("sheet '{n}' already exists"));
        }
        self.sheets.push(Sheet::new(n));
        Ok(self.sheets.len() - 1)
    }

    /// Defines (or with empty text removes) a workbook-level name such as `rate` = `0.05`.
    pub fn define_name(&mut self, name: &str, formula: &str) -> Result<(), String> {
        self.define_name_with_comment(name, formula, "")
    }

    /// `define_name` with a comment.
    pub fn define_name_with_comment(&mut self, name: &str, formula: &str, comment: &str) -> Result<(), String> {
        let up = name.trim().to_uppercase();
        let ok = up.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && up.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
        if !ok || CellCoord::from_a1(&up).is_some() {
            return Err(format!("invalid name '{name}'"));
        }
        if formula.trim().is_empty() {
            self.names.remove(&up);
        } else {
            parse_name_formula(formula).map_err(|e| e.to_string())?;
            let def = DefinedName {
                name: name.trim().to_string(),
                formula: formula.trim().trim_start_matches('=').to_string(),
                comment: comment.to_string(),
                relative: false,
                hidden: false,
            };
            self.names.insert(up, def);
        }
        self.changed();
        Ok(())
    }

    /// Stores a defined name from a file without checking its formula (one this engine cannot
    /// parse is kept and written back; using it gives `#NAME?`).
    pub fn load_name(&mut self, name: &str, formula: &str, comment: &str) -> Result<(), String> {
        let up = name.trim().to_uppercase();
        if up.is_empty() || formula.trim().is_empty() {
            return Err(format!("invalid name '{name}'"));
        }
        let def = DefinedName {
            name: name.trim().to_string(),
            formula: formula.trim().trim_start_matches('=').to_string(),
            comment: comment.to_string(),
            relative: false,
            hidden: false,
        };
        self.names.insert(up, def);
        Ok(())
    }

    /// Whether the references of a name count from the cell that uses it, and whether Excel lists it.
    pub fn set_name_kind(&mut self, name: &str, relative: bool, hidden: bool) {
        if let Some(d) = self.names.get_mut(&name.trim().to_uppercase()) {
            (d.relative, d.hidden) = (relative, hidden);
        }
    }

    /// Sets a cell from typed text: `=formula`, a literal (strictly typed by its column) or
    /// `'text`. An invalid formula or a value that does not fit the column type is rejected and
    /// the cell is left unchanged. Encrypted columns accept values only while their key is unlocked.
    pub fn set(&mut self, sheet: &str, at: CellCoord, text: &str) -> Result<(), String> {
        let si = self.sheet_index(sheet).ok_or_else(|| format!("no sheet '{sheet}'"))?;
        let s = &mut self.sheets[si];
        let schema = s.column(at.col).cloned();
        if let Some(cs) = schema.as_ref().filter(|c| c.encrypted) {
            if !self.unlocked.contains(&cs.key_id) {
                return Err(format!("column '{}' is encrypted and locked", cs.name));
            }
            if text.starts_with('=') && text.len() > 1 {
                return Err(format!("column '{}' is encrypted: formulas cannot be stored in it", cs.name));
            }
        }
        (self.dirty, self.revision) = (true, self.revision + 1);
        if text.is_empty() {
            s.remove(at);
            return Ok(());
        }
        let cell = if text.starts_with('=') && text.len() > 1 {
            let expr = parse_formula(text).map_err(|e| format!("{}: {e}", at.to_a1()))?;
            Cell {
                input: text.to_string(),
                value: Value::Empty,
                formula: Some(Arc::new(expr)),
                spill: None,
                cached_preserved: false,
                missing_functions: Vec::new(),
            }
        } else {
            let (ty, unit) = schema.as_ref().map_or((StrongType::Any, None), |c| (c.ty, c.unit.as_ref()));
            let value = match parse_typed(text, ty, unit) {
                Ok(v) => v,
                Err(e) if ty != StrongType::Any => return Err(format!("{}: {e}", at.to_a1())),
                Err(_) => Value::text(text),
            };
            Cell { input: text.to_string(), value, formula: None, spill: None, cached_preserved: false, missing_functions: Vec::new() }
        };
        s.cells.insert(at, cell);
        s.look.kept.rich.remove(&at);
        // new plaintext in an encrypted column is encrypted again on save
        s.blobs.remove(&at);
        Ok(())
    }

    /// `set` with an A1 address.
    pub fn set_a1(&mut self, sheet: &str, a1: &str, text: &str) -> Result<(), String> {
        let at = CellCoord::from_a1(a1).ok_or_else(|| format!("bad cell address '{a1}'"))?;
        self.set(sheet, at, text)
    }

    pub fn value(&self, sheet: &str, at: CellCoord) -> Value {
        self.sheet(sheet).map_or(Value::err(ErrorCode::Ref), |s| s.value(at))
    }

    pub fn value_a1(&self, sheet: &str, a1: &str) -> Value {
        CellCoord::from_a1(a1).map_or(Value::err(ErrorCode::Ref), |at| self.value(sheet, at))
    }

    pub fn input(&self, sheet: &str, at: CellCoord) -> Option<&str> {
        self.sheet(sheet).and_then(|s| s.cell(at)).map(|c| c.input.as_str())
    }

    pub(crate) fn changed(&mut self) {
        self.dirty = true;
        self.revision += 1;
    }

    /// Goes up whenever values, formats or keys may have changed, also by a recalculation. What is
    /// worked out from this workbook stays right while it is the same.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Evaluates a formula against the workbook without storing it.
    pub fn evaluate(&self, sheet: &str, formula: &str) -> Result<Value, String> {
        let expr = parse_formula(formula).map_err(|e| e.to_string())?;
        let mut ev = Evaluator::new(self, sheet, None);
        let v = ev.eval(&expr);
        if self.has_locked_columns() {
            let mut areas: Vec<Area> = ev.take_dynamic().iter().filter_map(|r| Some((self.sheet_index(&r.sheet)?, r.r0, r.c0, r.r1, r.c1))).collect();
            let mut spills = Vec::new();
            if let Some(si) = self.sheet_index(sheet) {
                self.collect_refs(&expr, si, None, &mut areas, &mut spills, &mut Vec::new());
            }
            if spills.iter().any(|(si, at)| self.shows_locked(*si, *at)) || areas.iter().any(|a| self.reads_locked(a)) {
                return Ok(Value::text(LOCKED_TEXT));
            }
        }
        Ok(if self.keeps_blanks(&expr) { v } else { blank_as_zero(v) })
    }

    /// True when a column is encrypted with a key that is not unlocked: its cells hold `****`.
    fn has_locked_columns(&self) -> bool {
        self.sheets.iter().flat_map(|s| &s.columns).any(|c| c.encrypted && !self.unlocked.contains(&c.key_id))
    }

    fn shows_locked(&self, si: usize, at: CellCoord) -> bool {
        self.sheets[si].cells.get(&at).is_some_and(|c| matches!(&c.value, Value::Text(t) if &**t == LOCKED_TEXT))
    }

    /// True when an area holds a locked cell, or the result of a formula that reads one.
    fn reads_locked(&self, &(si, r0, c0, r1, c1): &Area) -> bool {
        let rows = CellCoord::new(r0, 0)..=CellCoord::new(r1, u32::MAX);
        let s = &self.sheets[si];
        s.cells.range(rows).any(|(at, _)| (c0..=c1).contains(&at.col) && self.shows_locked(si, *at))
            || s.ghosts.iter().any(|(at, anchor)| (r0..=r1).contains(&at.row) && (c0..=c1).contains(&at.col) && self.shows_locked(si, *anchor))
    }

    /// Package functions (`DB.SQL`, `STATA.RUN`) return tables whose blanks mean missing values.
    fn keeps_blanks(&self, expr: &Expr) -> bool {
        let mut package = false;
        expr.visit_calls(&mut |n| package |= !n.starts_with('#') && !crate::formula::functions::is_core(n) && !self.names.contains_key(&n.to_uppercase()));
        package
    }

    // ---- recalculation -----------------------------------------------------------------------

    /// Recalculates every formula. Returns the number of formula evaluations.
    pub fn recalc(&mut self) -> usize {
        self.revision += 1;
        let nodes: Vec<Node> =
            self.sheets.iter().enumerate().flat_map(|(si, s)| s.cells.iter().filter(|(_, c)| c.formula.is_some()).map(move |(at, _)| (si, *at))).collect();
        let mut evaluations = 0;
        self.eval_us.clear();
        self.dynamic_refs.clear();
        let mut layout = self.spill_layout();
        let mut filtered: Vec<Vec<CellCoord>> = self.sheets.iter().map(Sheet::formulas_filtered).collect();
        let iteration = self.iteration();
        for _ in 0..MAX_PASSES {
            // formulas whose computed references are new, with their place in this pass
            let mut moved: Vec<(usize, Node)> = Vec::new();
            let (mut order, mut groups) = self.plan(&nodes);
            if iteration.on {
                self.note_saved_circles(&groups);
            }
            // results over several cells of circles that may stay as they are
            let mut held: HashMap<Node, Arc<Array>> = groups
                .iter()
                .filter(|g| g.circular && iteration.on)
                .flat_map(|g| &g.nodes)
                .filter_map(|&(si, at)| Some(((si, at), self.sheets[si].cells.get(&at)?.spill.clone()?)))
                .collect();
            // clear previous results, keeping cached spills for cells awaiting an uninstalled package
            for s in &mut self.sheets {
                s.ghosts.clear();
                for c in s.cells.values_mut() {
                    if !c.cached_preserved {
                        c.spill = None;
                    }
                }
            }
            if !iteration.on {
                for (si, at) in groups.drain(..).flat_map(|g| g.nodes) {
                    let Some(c) = self.sheets[si].cells.get(&at) else { continue };
                    let missing = c.formula.as_ref().map_or_else(Vec::new, |f| self.unknown_functions_in(f));
                    let Some(c) = self.sheets[si].cells.get_mut(&at) else { continue };
                    // what an unknown function has saved is all there is of it
                    if missing.is_empty() || !c.cached_preserved {
                        c.value = Value::err(ErrorCode::Cycle);
                        (c.spill, c.cached_preserved) = (None, false);
                    }
                    c.missing_functions = missing;
                }
            }
            for (place, &node) in order.iter().enumerate() {
                evaluations += usize::from(self.calculate_in(node, place, &mut moved));
            }
            let mut place = order.len();
            for g in &groups {
                if g.circular {
                    self.iterate(g, iteration, &mut |wb, node| evaluations += usize::from(wb.calculate_in(node, place, &mut moved)));
                    self.show_spills(&g.nodes, &mut held);
                } else {
                    evaluations += usize::from(self.calculate_in(g.nodes[0], place, &mut moved));
                }
                place += g.nodes.len();
            }
            order.extend(groups.iter().flat_map(|g| &g.nodes));
            let next = self.spill_layout();
            let hides: Vec<Vec<CellCoord>> = self.sheets.iter().map(Sheet::formulas_filtered).collect();
            if next == layout && hides == filtered && !self.read_too_early(&nodes, &order, &moved) {
                break;
            }
            (layout, filtered) = (next, hides);
        }
        // a sum over `****` would be 0, and read as a real result
        if self.has_locked_columns() {
            let secret = self.results_of(&|c| !self.unlocked.contains(&c.key_id));
            self.hide(&secret);
        }
        self.dirty = false;
        evaluations
    }

    /// Calculates one formula; false when it keeps the saved result of a function this computer
    /// does not have. A formula whose computed references are new goes to `moved`.
    fn calculate_in(&mut self, node: Node, place: usize, moved: &mut Vec<(usize, Node)>) -> bool {
        let (si, at) = node;
        let Some((expr, preserved)) = self.sheets[si].cells.get(&at).and_then(|c| Some((c.formula.clone()?, c.cached_preserved))) else { return false };
        let missing = self.unknown_functions_in(&expr);
        if !missing.is_empty() && preserved {
            // Keep the cached value & spilled array from file instead of clobbering with #NAME?
            let Some(c) = self.sheets[si].cells.get_mut(&at) else { return false };
            c.missing_functions = missing;
            let saved = c.spill.take().map_or_else(|| c.value.clone(), Value::Array);
            self.store(si, at, saved);
            return false;
        }
        if let Some(c) = self.sheets[si].cells.get_mut(&at) {
            c.cached_preserved = false;
            c.missing_functions = missing;
            c.spill = None;
        }
        let name = self.sheets[si].name.clone();
        let started = std::time::Instant::now();
        let (v, dynamic) = {
            let mut ev = Evaluator::new(&*self, &name, Some(at));
            let v = ev.eval(&expr);
            let v = if self.keeps_blanks(&expr) { v } else { blank_as_zero(v) };
            let areas: Vec<Area> = ev.take_dynamic().iter().filter_map(|r| Some((self.sheet_index(&r.sheet)?, r.r0, r.c0, r.r1, r.c1))).collect();
            (v, areas)
        };
        if self.dynamic_refs.get(&node).map_or(&[][..], |d| d) != dynamic {
            moved.push((place, node));
            self.dynamic_refs.insert(node, dynamic);
        }
        self.eval_us.insert(node, started.elapsed().as_secs_f64() * 1e6);
        self.clear_ghosts(si, at);
        self.store(si, at, v);
        true
    }

    /// Calculates one formula of a copy (`data_table`).
    pub(crate) fn calculate(&mut self, node: Node) {
        self.calculate_in(node, 0, &mut Vec::new());
    }

    /// Takes back the cells an earlier result of the same formula covered.
    fn clear_ghosts(&mut self, si: usize, at: CellCoord) {
        let s = &mut self.sheets[si];
        if s.ghosts.get(&CellCoord::new(at.row, at.col + 1)) == Some(&at) || s.ghosts.get(&CellCoord::new(at.row + 1, at.col)) == Some(&at) {
            s.ghosts.retain(|_, anchor| *anchor != at);
        }
    }

    /// Shows the results over several cells again that a circle did not calculate anew.
    fn show_spills(&mut self, nodes: &[Node], held: &mut HashMap<Node, Arc<Array>>) {
        for &(si, at) in nodes {
            let bare = self.sheets[si].cells.get(&at).is_some_and(|c| c.spill.is_none() && c.formula.is_some());
            if let Some(a) = held.remove(&(si, at)).filter(|a| bare && self.sheets[si].value(at) == a.at(0, 0).clone()) {
                self.store(si, at, Value::Array(a));
            }
        }
    }

    /// True when a computed reference of `moved` read a formula that was not calculated before it.
    fn read_too_early(&self, nodes: &[Node], order: &[Node], moved: &[(usize, Node)]) -> bool {
        if moved.is_empty() {
            return false;
        }
        let map = FormulaMap::new(&self.sheets, nodes);
        let place: HashMap<Node, usize> = order.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        // the place from which everything in an area is calculated (never, for a circle)
        let mut ready: HashMap<Area, usize> = HashMap::new();
        moved.iter().any(|(at, node)| {
            self.dynamic_refs.get(node).into_iter().flatten().any(|area| {
                let from = *ready.entry(*area).or_insert_with(|| {
                    let mut from = 0;
                    map.read_by(*area, &mut |n| from = from.max(place.get(&n).map_or(usize::MAX, |p| p + 1)));
                    from
                });
                *at < from
            })
        })
    }

    fn spill_layout(&self) -> Vec<(usize, CellCoord, usize, usize)> {
        let mut out = Vec::new();
        for (si, s) in self.sheets.iter().enumerate() {
            for (at, c) in &s.cells {
                if let Some(a) = &c.spill {
                    out.push((si, *at, a.rows, a.cols));
                }
            }
        }
        out
    }

    fn store(&mut self, si: usize, at: CellCoord, v: Value) {
        let s = &mut self.sheets[si];
        let arr = match v {
            Value::Array(arr) if arr.rows * arr.cols > 1 => arr,
            Value::Array(arr) => {
                let v = arr.data.first().cloned().unwrap_or(Value::Empty);
                if let Some(c) = s.cells.get_mut(&at) {
                    c.value = spill_scalar(v);
                }
                return;
            }
            v => {
                if let Some(c) = s.cells.get_mut(&at) {
                    c.value = v;
                }
                return;
            }
        };
        let (rows, cols) = (arr.rows as u64, arr.cols as u32);
        let fits = rows * cols as u64 <= MAX_SPILL_CELLS && at.row.checked_add(rows).is_some() && at.col + cols <= 16_384;
        let mut blocked = !fits;
        if !blocked {
            'scan: for r in at.row..at.row + rows {
                for c in at.col..at.col + cols {
                    let p = CellCoord::new(r, c);
                    if p == at {
                        continue;
                    }
                    if s.cells.contains_key(&p) || s.ghosts.contains_key(&p) {
                        blocked = true;
                        break 'scan;
                    }
                }
            }
        }
        if blocked {
            if let Some(c) = s.cells.get_mut(&at) {
                c.value = Value::err(ErrorCode::Spill);
            }
            return;
        }
        for r in at.row..at.row + rows {
            for c in at.col..at.col + cols {
                let p = CellCoord::new(r, c);
                if p != at {
                    s.ghosts.insert(p, at);
                }
            }
        }
        if let Some(c) = s.cells.get_mut(&at) {
            c.value = spill_scalar(arr.at(0, 0).clone());
            c.spill = Some(arr);
        }
    }

    /// Topological order of formula cells, plus the cells that are part of (or wait on) a cycle.
    pub(crate) fn order(&self, nodes: &[Node]) -> (Vec<Node>, Vec<Node>) {
        let (order, groups) = self.plan(nodes);
        (order, groups.into_iter().flat_map(|g| g.nodes).collect())
    }

    /// The same, with those cells in the groups that are calculated together.
    fn plan(&self, nodes: &[Node]) -> (Vec<Node>, Vec<Group>) {
        let index: HashMap<Node, usize> = nodes.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        // spills are those of the previous pass
        let map = FormulaMap::new(&self.sheets, nodes);
        // areas with a node of their own, after the formulas
        let mut shared: HashMap<Area, usize> = HashMap::new();
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
        let mut indeg = vec![0usize; nodes.len()];
        for (i, &(si, at)) in nodes.iter().enumerate() {
            let Some(expr) = self.sheets[si].cells.get(&at).and_then(|c| c.formula.clone()) else { continue };
            let mut deps: Vec<usize> = Vec::new();
            let mut rects: Vec<(usize, u64, u32, u64, u32)> = Vec::new();
            let mut spills: Vec<(usize, CellCoord)> = Vec::new();
            self.collect_refs(&expr, si, Some(at), &mut rects, &mut spills, &mut Vec::new());
            rects.extend(self.dynamic_refs.get(&(si, at)).into_iter().flatten().copied());
            for area in rects {
                if let Some(&k) = shared.get(&area) {
                    deps.push(k);
                    continue;
                }
                let start = deps.len();
                map.read_by(area, &mut |n| deps.extend(index.get(&n)));
                if deps.len() - start > SHARED_AREA {
                    let mut members = deps.split_off(start);
                    members.sort_unstable();
                    members.dedup();
                    let k = succ.len();
                    succ.push(Vec::new());
                    indeg.push(members.len());
                    members.into_iter().for_each(|j| succ[j].push(k));
                    shared.insert(area, k);
                    deps.push(k);
                }
            }
            for (rs, a) in spills {
                if let Some(&j) = index.get(&(rs, a)) {
                    deps.push(j);
                }
            }
            deps.sort_unstable();
            deps.dedup();
            for j in deps {
                succ[j].push(i);
                indeg[i] += 1;
            }
        }
        let mut queue: VecDeque<usize> = (0..succ.len()).filter(|&i| indeg[i] == 0).collect();
        let mut order = Vec::with_capacity(nodes.len());
        while let Some(i) = queue.pop_front() {
            order.extend(nodes.get(i));
            for &k in &succ[i] {
                indeg[k] -= 1;
                if indeg[k] == 0 {
                    queue.push_back(k);
                }
            }
        }
        let groups = if order.len() == nodes.len() { Vec::new() } else { crate::iterate::groups(nodes, &succ, &|i| indeg[i] > 0) };
        (order, groups)
    }

    #[allow(clippy::type_complexity)]
    /// Areas a formula cell reads, as (sheet index, r0, c0, r1, c1); `A1#` covers its current spill.
    pub(crate) fn formula_inputs(&self, si: usize, at: CellCoord) -> Vec<(usize, u64, u32, u64, u32)> {
        let Some(expr) = self.sheets.get(si).and_then(|s| s.cells.get(&at)).and_then(|c| c.formula.clone()) else { return Vec::new() };
        let mut rects = Vec::new();
        let mut spills = Vec::new();
        self.collect_refs(&expr, si, Some(at), &mut rects, &mut spills, &mut Vec::new());
        rects.extend(self.dynamic_refs.get(&(si, at)).into_iter().flatten().copied());
        for (rs, a) in spills {
            let (h, w) = self.sheets[rs].cells.get(&a).and_then(|c| c.spill.as_ref()).map_or((1, 1), |arr| (arr.rows as u64, arr.cols as u32));
            rects.push((rs, a.row, a.col, a.row + h - 1, a.col + w - 1));
        }
        rects
    }

    /// The formulas that show what encrypted columns hold, whether their keys are unlocked or not.
    /// Reading only the title of such a column is no secret.
    pub fn secret_results(&self) -> SecretResults {
        self.results_of(&|_| true)
    }

    /// The same for the encrypted columns that `of` picks.
    fn results_of(&self, of: &dyn Fn(&ColumnSchema) -> bool) -> SecretResults {
        let encrypted: Vec<Vec<(u32, Option<u64>)>> = self
            .sheets
            .iter()
            .map(|s| {
                let cols = s.columns.iter().enumerate().filter(|(_, c)| c.encrypted && of(c));
                cols.map(|(i, _)| (i as u32, s.readable_title(i as u32).map(|(row, _)| row))).collect()
            })
            .collect();
        if encrypted.iter().all(Vec::is_empty) {
            return SecretResults::default();
        }
        let nodes: Vec<Node> =
            self.sheets.iter().enumerate().flat_map(|(si, s)| s.cells.iter().filter(|(_, c)| c.formula.is_some()).map(move |(at, _)| (si, *at))).collect();
        let (mut order, cyclic) = self.order(&nodes);
        order.extend(cyclic);
        let inputs: Vec<(Vec<Area>, Vec<usize>)> = order.iter().map(|&(si, at)| (self.formula_inputs(si, at), self.tables_by_name(si, at))).collect();
        // per sheet: the cells found (column -> rows) and the areas their results spill over
        let mut found: Vec<BTreeMap<u32, BTreeSet<u64>>> = vec![BTreeMap::new(); self.sheets.len()];
        let mut spills: Vec<Vec<(u64, u32, u64, u32)>> = vec![Vec::new(); self.sheets.len()];
        loop {
            let mut grew = false;
            for (&(si, at), (areas, tables)) in order.iter().zip(&inputs) {
                if found[si].get(&at.col).is_some_and(|rows| rows.contains(&at.row)) {
                    continue;
                }
                let secret = areas.iter().any(|&(rs, r0, c0, r1, c1)| {
                    encrypted[rs].iter().any(|&(c, title)| (c0..=c1).contains(&c) && !(r0 == r1 && title == Some(r0)))
                        || found[rs].range(c0..=c1).any(|(_, rows)| rows.range(r0..=r1).next().is_some())
                        || spills[rs].iter().any(|&(a0, b0, a1, b1)| a0 <= r1 && a1 >= r0 && b0 <= c1 && b1 >= c0)
                }) || tables.iter().any(|&t| !found[t].is_empty());
                if secret {
                    grew = true;
                    found[si].entry(at.col).or_default().insert(at.row);
                    if let Some(a) = self.sheets[si].cells.get(&at).and_then(|c| c.spill.as_ref()) {
                        spills[si].push((at.row, at.col, at.row + a.rows as u64 - 1, at.col + a.cols as u32 - 1));
                    }
                }
            }
            // the order does not know the tables that are read by name
            if !grew {
                break;
            }
        }
        let cells = |cols: BTreeMap<u32, BTreeSet<u64>>| cols.into_iter().flat_map(|(c, rows)| rows.into_iter().map(move |r| CellCoord::new(r, c))).collect();
        SecretResults(self.sheets.iter().zip(found).filter(|(_, f)| !f.is_empty()).map(|(s, f)| (s.name.clone(), cells(f))).collect())
    }

    /// Shows `****` for those results until the next recalculation. A `DB.` function can be
    /// calculated before the table it reads by name, and must not find the old results there.
    pub fn hide_secret_results(&mut self) {
        let secret = self.secret_results();
        self.hide(&secret);
    }

    fn hide(&mut self, secret: &SecretResults) {
        for s in &mut self.sheets {
            for at in secret.0.get(&s.name).into_iter().flatten() {
                let Some(c) = s.cells.get_mut(at) else { continue };
                // an unknown function has calculated nothing
                if !c.missing_functions.is_empty() && matches!(c.value, Value::Error(_)) {
                    continue;
                }
                c.value = Value::text(LOCKED_TEXT);
                c.spill = c.spill.take().map(|a| Arc::new(Array::new(a.rows, a.cols, vec![c.value.clone(); a.rows * a.cols])));
            }
        }
    }

    /// The sheets the `DB.` functions of a formula, and of the names it uses, read by name instead
    /// of a reference: every sheet when the name is calculated (`DB.SUM(H1, ...)`).
    ///
    /// Once calculated, such a function has noted the very columns it read (`dynamic_refs`).
    fn tables_by_name(&self, si: usize, at: CellCoord) -> Vec<usize> {
        let Some(c) = self.sheets[si].cells.get(&at).filter(|c| !c.missing_functions.is_empty()) else { return Vec::new() };
        let Some(expr) = &c.formula else { return Vec::new() };
        let (mut every, mut named, mut seen) = (false, Vec::new(), Vec::new());
        self.collect_tables(expr, &mut every, &mut named, &mut seen);
        if every {
            (0..self.sheets.len()).collect()
        } else {
            named
        }
    }

    pub(crate) fn collect_tables(&self, expr: &Expr, every: &mut bool, named: &mut Vec<usize>, seen: &mut Vec<String>) {
        let mut names = Vec::new();
        expr.visit(&mut |e| match e {
            Expr::Name(n) => names.push(n.to_uppercase()),
            Expr::Call(n, args) => {
                let n = n.to_uppercase();
                // the first argument of DB.SQL is the query; its tables are ranges
                if n.starts_with("DB.") && n != "DB.SQL" {
                    match args.first() {
                        Some(Expr::Lit(Value::Text(t))) => named.extend(self.sheet_index(t)),
                        // the cells are the table
                        Some(Expr::Ref(r)) if r.end.is_some() || r.whole_col => {}
                        Some(Expr::Lit(_) | Expr::Array(_)) | None => {}
                        Some(_) => *every = true,
                    }
                }
                names.push(n);
            }
            _ => {}
        });
        for n in names {
            if seen.contains(&n) {
                continue;
            }
            if let Some(e) = self.names.get(&n).and_then(|def| parse_name_formula(&def.formula).ok()) {
                seen.push(n);
                self.collect_tables(&e, every, named, seen);
            }
        }
    }

    /// Forgets the saved results of formulas that need a package this machine lacks when they show
    /// what an encrypted column holds (files of older versions have them in plain text).
    pub fn drop_saved_secrets(&mut self) {
        if !self.sheets.iter().any(|s| s.cells.values().any(|c| c.cached_preserved)) {
            return;
        }
        let secret = self.secret_results();
        let mut dropped = false;
        for s in &mut self.sheets {
            let Some(set) = secret.0.get(&s.name) else { continue };
            for (_, c) in s.cells.iter_mut().filter(|(at, c)| c.cached_preserved && set.contains(at)) {
                c.cached_preserved = false;
                c.spill = None;
                dropped = true;
            }
        }
        if dropped {
            self.recalc();
        }
    }

    pub(crate) fn collect_refs(
        &self,
        expr: &Expr,
        si: usize,
        at: Option<CellCoord>,
        rects: &mut Vec<(usize, u64, u32, u64, u32)>,
        spills: &mut Vec<(usize, CellCoord)>,
        names_seen: &mut Vec<String>,
    ) {
        expr.visit_read_refs(&mut |r, spill| {
            // the cells of a reference over several sheets are read on each of them
            let sheets = match (&r.sheet, r.sheet_span()) {
                (None, _) => Some((si, si)),
                (_, Some((a, b))) => self.sheet_index(a).zip(self.sheet_index(b)).map(|(a, b)| (a.min(b), a.max(b))),
                (Some(n), None) => self.sheet_index(n).map(|i| (i, i)),
            };
            let Some((first, last)) = sheets else { return };
            if spill {
                spills.extend((first..=last).map(|rs| (rs, CellCoord::new(r.start.row, r.start.col))));
                return;
            }
            let (mut r0, mut c0) = (r.start.row, r.start.col);
            let (mut r1, mut c1) = r.end.map_or((r0, c0), |e| (e.row, e.col));
            if r.whole_col {
                r0 = 0;
                r1 = u64::MAX;
            }
            if r1 < r0 {
                std::mem::swap(&mut r0, &mut r1);
            }
            if c1 < c0 {
                std::mem::swap(&mut c0, &mut c1);
            }
            rects.extend((first..=last).map(|rs| (rs, r0, c0, r1, c1)));
        });
        expr.visit(&mut |e| {
            if let Expr::Struct(s) = e {
                if let Some((rs, found)) = self.table_cells(si, at, s) {
                    if let Ok(a) = found {
                        rects.push((rs, a.r0, a.c0, a.r1, a.c1));
                        return;
                    }
                    if at.is_some() {
                        return;
                    }
                }
                let rs = match &s.table {
                    Some(t) => self.sheet_index(t),
                    None => Some(si),
                };
                if let Some(rs) = rs {
                    let find = |n: &str| self.column_index(&self.sheets[rs].name, n);
                    if let Some(a) = find(&s.column) {
                        let b = s.last.as_deref().and_then(find).unwrap_or(a);
                        rects.push((rs, 0, a.min(b), u64::MAX, a.max(b)));
                    }
                }
            }
        });
        let mut names = Vec::new();
        expr.visit_names(&mut |n| names.push(n.to_uppercase()));
        // a name defined as a LAMBDA is used as a function
        expr.visit_calls(&mut |n| names.push(n.to_uppercase()));
        for n in names {
            if names_seen.contains(&n) || names_seen.len() > 32 {
                continue;
            }
            if let Some(text) = self.name_formula_at(&n, at) {
                if let Ok(e) = parse_name_formula(&text) {
                    names_seen.push(n);
                    self.collect_refs(&e, si, at, rects, spills, names_seen);
                }
            }
        }
    }

    // ---- export ----------------------------------------------------------------------------

    /// The used area of a sheet as rows of displayed text.
    pub fn grid(&self, sheet: &str) -> Vec<Vec<String>> {
        let Some(s) = self.sheet(sheet) else { return Vec::new() };
        let (rows, cols) = s.used_size();
        (0..rows).map(|r| (0..cols).map(|c| s.value(CellCoord::new(r, c)).display()).collect()).collect()
    }

    /// CSV (RFC 4180) of a sheet's displayed values.
    pub fn to_csv(&self, sheet: &str) -> String {
        let mut out = String::new();
        for row in self.grid(sheet) {
            let line: Vec<String> =
                row.iter().map(|v| if v.contains([',', '"', '\n', '\r']) { format!("\"{}\"", v.replace('"', "\"\"")) } else { v.clone() }).collect();
            out.push_str(&line.join(","));
            out.push('\n');
        }
        out
    }
}

/// A formula never results in a blank: `=A1` of a blank cell is 0, as in Excel.
fn blank_as_zero(v: Value) -> Value {
    match v {
        Value::Empty => Value::int(0),
        Value::Array(a) if a.data.iter().any(Value::is_empty) => {
            let data = a.data.iter().map(|v| if v.is_empty() { Value::int(0) } else { v.clone() }).collect();
            Value::array(Array::new(a.rows, a.cols, data))
        }
        v => v,
    }
}

fn spill_scalar(v: Value) -> Value {
    match v {
        Value::Array(a) => a.data.first().cloned().unwrap_or(Value::Empty),
        v => v,
    }
}

impl Host for Workbook {
    fn cell(&self, sheet: &str, at: CellCoord) -> Value {
        match self.sheet(sheet) {
            Some(s) => s.value(at),
            None => Value::err(ErrorCode::Ref),
        }
    }

    fn spill_extent(&self, sheet: &str, anchor: CellCoord) -> Option<(u64, u32)> {
        let s = self.sheet(sheet)?;
        let c = s.cell(anchor)?;
        match &c.spill {
            Some(a) => Some((a.rows as u64, a.cols as u32)),
            None if c.formula.is_some() => Some((1, 1)),
            None => None,
        }
    }

    fn used_rows(&self, sheet: &str) -> u64 {
        self.sheet(sheet).map_or(0, |s| s.used_size().0)
    }

    fn has_sheet(&self, sheet: &str) -> bool {
        self.sheet_index(sheet).is_some()
    }

    fn used_cols(&self, sheet: &str) -> u32 {
        self.sheet(sheet).map_or(0, |s| s.used_size().1)
    }

    fn sheet_number(&self, sheet: &str) -> Option<usize> {
        self.sheet_index(sheet)
    }

    fn sheet_count(&self) -> usize {
        self.sheets.len()
    }

    fn sheet_name(&self, i: usize) -> Option<String> {
        self.sheets.get(i).map(|s| s.name.clone())
    }

    fn formula_text(&self, sheet: &str, at: CellCoord) -> Option<String> {
        self.sheet(sheet)?.cell(at).filter(|c| c.formula.is_some()).map(|c| if c.input.starts_with('=') { c.input.clone() } else { format!("={}", c.input) })
    }

    fn is_aggregate_cell(&self, sheet: &str, at: CellCoord) -> bool {
        let formula = self.sheet(sheet).and_then(|s| s.cell(at)).and_then(|c| c.formula.as_deref());
        matches!(formula, Some(Expr::Call(name, _)) if matches!(name.as_str(), "SUBTOTAL" | "AGGREGATE"))
    }

    fn pivot_table(&self, sheet: &str, at: CellCoord) -> Option<crate::pivot::PivotTable> {
        crate::pivot::pivots(self.sheet(sheet)?).into_iter().find(|p| p.output.contains(at))
    }

    fn rows_hidden(&self, sheet: &str, r0: u64, r1: u64, include_manual: bool) -> std::collections::BTreeSet<u64> {
        self.sheet(sheet).map(|s| s.rows_hidden(r0, r1, include_manual)).unwrap_or_default()
    }

    fn name_formula(&self, name: &str) -> Option<String> {
        self.name_formula_at(name, None)
    }

    fn name_formula_at(&self, name: &str, at: Option<CellCoord>) -> Option<String> {
        if let Some(d) = self.names.get(&name.to_uppercase()) {
            return Some(match at.filter(|_| d.relative) {
                Some(at) => crate::formula::rewrite::seen_from(&d.formula, at),
                None => d.formula.clone(),
            });
        }
        // the name of a table stands for its records
        let (si, t) = self.table(name)?;
        let cells = t.cells_of(&self.sheets[si], &StructRef::default(), at).ok()?;
        Some(crate::formula::rewrite::ref_text(&crate::table::reference(Some(self.sheets[si].name.clone()), cells)))
    }

    fn table_ref(&self, sheet: &str, at: Option<CellCoord>, s: &StructRef) -> Option<Result<RefExpr, ErrorCode>> {
        let (si, cells) = self.table_cells(self.sheet_index(sheet)?, at, s)?;
        Some(cells.map(|a| crate::table::reference(Some(self.sheets[si].name.clone()), a)))
    }

    fn wasm_call(&self, module: &str, func: &str, args: &[Value]) -> Value {
        self.wasm.formula_call(module, func, args)
    }

    fn fx(&self) -> Option<&crate::fx::FxTable> {
        Some(&self.fx)
    }

    fn column_index(&self, sheet: &str, name: &str) -> Option<u32> {
        self.sheet(sheet)?.columns.iter().position(|c| c.name.eq_ignore_ascii_case(name.trim())).map(|i| i as u32)
    }

    fn cell_look(&self, sheet: &str, at: CellCoord, what: &str) -> Option<Value> {
        let s = self.sheet(sheet)?;
        let st = s.look.style(at).cloned().unwrap_or_default();
        let width = s.column(at.col).map_or(110, |c| c.width_px);
        crate::formula::functions_db::look_info(what, &st, width, &s.value(at))
    }

    fn titled_by_names(&self, sheet: &str, row: u64, c0: u32, c1: u32) -> bool {
        self.sheet(sheet).is_some_and(|s| s.titled_by_names(row, c0, c1))
    }

    fn column_title(&self, sheet: &str, col: u32) -> String {
        self.sheet(sheet).map_or_else(|| col_name(col), |s| s.column_title(col))
    }

    fn is_encrypted(&self, sheet: &str, col: u32) -> bool {
        self.sheet(sheet).is_some_and(|s| s.is_encrypted(col))
    }

    fn any_encrypted(&self, sheet: &str, c0: u32, c1: u32) -> bool {
        self.sheet(sheet).is_some_and(|s| s.columns.iter().take(c1 as usize + 1).skip(c0 as usize).any(|c| c.encrypted))
    }

    fn data_table(&self, t: &crate::data_table::DataTable) -> R {
        self.run_data_table(t)
    }

    fn registry(&self) -> Option<&FunctionRegistry> {
        Some(&self.registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_in_the_names_or_in_the_first_row() {
        let sheet = |names: &[&str], cells: &[&str]| {
            let mut wb = Workbook::new();
            for (a1, v) in ["A1", "B1", "A2", "B2"].iter().zip(cells) {
                wb.set("Sheet1", CellCoord::from_a1(a1).unwrap(), v).unwrap();
            }
            for (c, n) in names.iter().enumerate() {
                wb.sheet_mut("Sheet1").unwrap().column_mut(c as u32).name = n.to_string();
            }
            wb.sheet("Sheet1").unwrap().names_are_titles()
        };
        assert!(sheet(&["지역", "매출"], &["서울", "3", "부산", "5"]), "a CSV file with titles");
        assert!(sheet(&["지역", "담당"], &["서울", "김", "부산", "이"]), "a CSV file with text only");
        assert!(sheet(&["지역", "매출"], &["서울", "미정", "부산", "5"]), "a record without its number");
        assert!(sheet(&["Col1", "Col2"], &["서울", "3", "부산", "5"]), "a CSV file without titles");
        assert!(!sheet(&["Col1", "Col2"], &["지역", "매출", "부산", "5"]), "titles kept as a row");
        assert!(!sheet(&["A", "B"], &["지역", "매출", "부산", "5"]), "an ordinary sheet");
        assert!(!sheet(&["지역", "매출"], &["지역", "매출", "부산", "5"]), "names repeated in the first row");
        assert!(!sheet(&["A", "Sales"], &["지역", "매출", "부산", "5"]), "one column renamed");
        assert!(!sheet(&["지역"], &["지역", "비고", "부산", "좋음"]), "a title over a column without a name");
    }

    #[test]
    fn charts_over_column_names_plot_the_first_record() {
        use crate::present::{Area, Chart, ChartKind};
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        // a table with its titles in cells stands beside the records
        let mut wb = book(&[("A1", "부산"), ("B1", "5"), ("A2", "서울"), ("B2", "7"), ("E1", "월"), ("F1", "목표"), ("E2", "1월"), ("F2", "9")]);
        for (c, n) in ["지역", "매출"].iter().enumerate() {
            wb.sheet_mut("Sheet1").unwrap().column_mut(c as u32).name = n.to_string();
        }
        let look = &mut wb.sheet_mut("Sheet1").unwrap().look;
        look.charts.push(Chart::new(ChartKind::Column, Area::new(at("A1"), at("B2")), at("H1")));
        look.charts.push(Chart::new(ChartKind::Column, Area::new(at("E1"), at("F2")), at("H9")));
        let plotted = |wb: &Workbook, i: usize| {
            let sh = wb.sheet("Sheet1").unwrap();
            let d = sh.chart_data(&sh.look.charts[i]);
            (d.categories, d.series)
        };
        assert_eq!(plotted(&wb, 0), (vec!["부산".into(), "서울".into()], vec![("매출".into(), vec![Some(5.0), Some(7.0)])]));
        assert_eq!(plotted(&wb, 1), (vec!["1월".into()], vec![("목표".into(), vec![Some(9.0)])]));
        // a record typed into a new row on top is plotted too
        wb.insert_rows("Sheet1", 0, 1).unwrap();
        wb.set_a1("Sheet1", "A1", "대구").unwrap();
        wb.set_a1("Sheet1", "B1", "1").unwrap();
        assert_eq!(plotted(&wb, 0).1[0].1, [Some(1.0), Some(5.0), Some(7.0)]);
        // an ordinary sheet: the first row has the titles
        let mut wb = book(&[("A1", "지역"), ("B1", "매출"), ("A2", "서울"), ("B2", "7")]);
        wb.sheet_mut("Sheet1").unwrap().look.charts.push(Chart::new(ChartKind::Column, Area::new(at("A1"), at("B2")), at("H1")));
        assert_eq!(plotted(&wb, 0), (vec!["서울".into()], vec![("매출".into(), vec![Some(7.0)])]));
    }

    #[test]
    fn lambda_structured_refs_avg_and_fx() {
        let mut wb = book(&[
            ("A1", "Qty"),
            ("A2", "2"),
            ("A3", "3"),
            ("B2", "=[@Qty]*10"),
            ("B3", "=[@Qty]*10"),
            ("C1", "=SUM([Qty])"),
            ("C2", "=LAMBDA(x,y,x*y+1)(3,4)"),
            ("C3", "=LET(sq,LAMBDA(n,n*n),sq(5)+sq(2))"),
            ("C4", "=dbl(21)"),
            ("C5", "=AVG(A2:A3)"),
            ("C6", "=LAMBDA(x,x)"),
            ("D1", "=CONVERT_FX(2,\"USD\",\"KRW\")"),
            ("D2", "=CONVERT_FX(5,\"KRW\",\"KRW\")"),
            ("D3", "=CONVERT_FX(1,\"USD\",\"EUR\")"),
        ]);
        wb.sheet_mut("Sheet1").unwrap().column_mut(0).name = "Qty".into();
        wb.define_name("dbl", "=LAMBDA(_xlpm.v,_xlpm.v*2)").unwrap();
        wb.fx = crate::fx::FxTable::parse_text("2026-01-31 USD KRW 1350.25").unwrap();
        wb.recalc();
        assert_eq!(v(&wb, "B3"), "30");
        assert_eq!(v(&wb, "C1"), "5");
        assert_eq!(v(&wb, "C2"), "13");
        assert_eq!(v(&wb, "C3"), "29");
        assert_eq!(v(&wb, "C4"), "42");
        assert_eq!(v(&wb, "C5"), "2.5");
        assert_eq!(v(&wb, "C6"), "#CALC!");
        assert!(v(&wb, "D1").starts_with("2700.5"), "{}", v(&wb, "D1"));
        assert!(v(&wb, "D2").starts_with('5'));
        assert_eq!(v(&wb, "D3"), "#N/A");
        // the column total follows a changed input
        wb.set_a1("Sheet1", "A3", "10").unwrap();
        wb.recalc();
        assert_eq!(v(&wb, "C1"), "12");
    }

    fn book(cells: &[(&str, &str)]) -> Workbook {
        let mut wb = Workbook::new();
        for (a, t) in cells {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        wb
    }

    fn v(wb: &Workbook, a1: &str) -> String {
        wb.value_a1("Sheet1", a1).display()
    }

    #[test]
    fn sums_keep_units() {
        let wb = book(&[("A1", "120 kg"), ("A2", "0.5 kg"), ("A3", "3 kg"), ("B1", "=SUM(A1:A3)"), ("B2", "=SUM(A1,A3)"), ("B3", "=SUM(A5:A9)")]);
        assert_eq!(v(&wb, "B1"), "123.5 kg");
        assert_eq!(v(&wb, "B2"), "123 kg");
        assert_eq!(v(&wb, "B3"), "0");
    }

    #[test]
    fn conditional_counts_and_visible_aggregates() {
        let mut wb = book(&[
            ("A1", "1"),
            ("A2", "2"),
            ("A3", "=SUBTOTAL(9,A1:A2)"),
            ("A4", "=1/0"),
            ("A5", "=\"\""),
            ("B1", "=SUBTOTAL(9,A1:A3)"),
            ("B2", "=AGGREGATE(9,6,A1:A4)"),
            ("B3", "=AGGREGATE(9,2,A1:A4)"),
            ("B4", "=AGGREGATE(9,4,A1:A4)"),
            ("B5", "=AGGREGATE(14,6,A1:A4,2)"),
            ("B6", "=COUNTIF(A1:A6,\"\")"),
            ("B7", "=COUNTIF(A1:A6,\"<>\")"),
            ("B8", "=SUBTOTAL(109,A1:A3)"),
        ]);
        for (at, expected) in [("B1", "3"), ("B2", "6"), ("B3", "3"), ("B4", "#DIV/0!"), ("B5", "2"), ("B6", "2"), ("B7", "5")] {
            assert_eq!(v(&wb, at), expected, "{at}");
        }
        wb.sheet_mut("Sheet1").unwrap().look.hidden_rows.insert(1);
        wb.recalc();
        assert_eq!(v(&wb, "B1"), "3");
        assert_eq!(v(&wb, "B8"), "1");
    }

    #[test]
    fn dependency_order_and_cycles() {
        // written in reverse dependency order
        let wb = book(&[("A1", "=A2*2"), ("A2", "=A3+1"), ("A3", "5"), ("B1", "=B2"), ("B2", "=B1"), ("C1", "=SUM(A1:A3)")]);
        assert_eq!(v(&wb, "A1"), "12");
        assert_eq!(v(&wb, "C1"), "23");
        assert_eq!(v(&wb, "B1"), "#CYCLE!");
        assert_eq!(v(&wb, "B2"), "#CYCLE!");
    }

    #[test]
    fn spills_and_spill_refs() {
        let wb = book(&[("A1", "=SEQUENCE(3)"), ("B1", "=SUM(A1#)"), ("C1", "=A2*10"), ("D1", "=SEQUENCE(2,2)"), ("E1", "x")]);
        assert_eq!(v(&wb, "A3"), "3");
        assert_eq!(v(&wb, "B1"), "6");
        assert_eq!(v(&wb, "C1"), "20");
        assert_eq!(v(&wb, "D1"), "#SPILL!");
    }

    #[test]
    fn whole_columns_names_and_exact_decimals() {
        let mut wb = book(&[("A1", "0.1"), ("A2", "0.2"), ("B1", "=SUM(A:A)"), ("B2", "=B1=0.3")]);
        assert_eq!(v(&wb, "B1"), "0.3");
        assert_eq!(v(&wb, "B2"), "TRUE");
        wb.define_name("rate", "=0.05").unwrap();
        wb.set_a1("Sheet1", "C1", "=1000*(1+rate)^2").unwrap();
        wb.recalc();
        assert_eq!(v(&wb, "C1"), "1102.5");
    }

    #[test]
    fn the_cells_of_an_area() {
        let mut s = Sheet::new("S");
        for i in 0..4000u64 {
            // full rows, short rows, gaps and one very wide row
            let (row, col) = (i * 7 % 97, (i * i % if i % 97 == 5 { 300 } else { 23 }) as u32);
            s.put_value(CellCoord::new(row, col), i.to_string(), Value::int(i as i64));
        }
        let last = (u64::MAX, u32::MAX);
        for (r0, c0, r1, c1) in [(0, 0, last.0, last.1), (3, 2, 90, 2), (0, 22, 96, 40), (5, 0, 5, 9), (0, 0, 96, 0), (10, 250, 60, last.1), (200, 0, 300, 9)] {
            let a = present::Area { r0, c0, r1, c1 };
            let all: Vec<CellCoord> = s.cells().map(|c| *c.0).filter(|at| a.contains(*at)).collect();
            assert_eq!(s.cells_in(&a).map(|c| *c.0).collect::<Vec<_>>(), all, "{a:?}");
        }
        assert_eq!(s.cells_in(&present::Area { r0: 5, c0: 5, r1: 4, c1: 9 }).count(), 0);
    }

    #[test]
    fn excel_function_sample() {
        let wb = book(&[
            ("A1", "서울"),
            ("A2", "부산"),
            ("A3", "서울"),
            ("B1", "10"),
            ("B2", "20"),
            ("B3", "30"),
            ("C1", "=SUMIF(A1:A3,\"서울\",B1:B3)"),
            ("C2", "=VLOOKUP(\"부산\",A1:B3,2,FALSE)"),
            ("C3", "=XLOOKUP(\"없음\",A1:A3,B1:B3,\"-\")"),
            ("C4", "=TEXT(1234.5,\"#,##0.00\")"),
            ("C5", "=IFERROR(1/0,\"div\")"),
            ("C6", "=ROUND(2.675,2)"),
            ("C7", "=DATE(2024,2,29)+1"),
            ("C8", "=COUNTIFS(A1:A3,\"서울\",B1:B3,\">15\")"),
            ("C9", "=LET(x,3,y,4,SQRT(x^2+y^2))"),
            ("C10", "=TEXTJOIN(\"-\",TRUE,UNIQUE(A1:A3))"),
            ("C11", "=PMT(0.05/12,360,300000)"),
        ]);
        assert_eq!(v(&wb, "C1"), "40");
        assert_eq!(v(&wb, "C2"), "20");
        assert_eq!(v(&wb, "C3"), "-");
        assert_eq!(v(&wb, "C4"), "1,234.50");
        assert_eq!(v(&wb, "C5"), "div");
        assert_eq!(v(&wb, "C6"), "2.68");
        assert_eq!(v(&wb, "C7"), "2024-03-01");
        assert_eq!(v(&wb, "C8"), "1");
        assert_eq!(v(&wb, "C9"), "5");
        assert_eq!(v(&wb, "C10"), "서울-부산");
        let pmt: f64 = v(&wb, "C11").parse().unwrap();
        assert!((pmt + 1610.46).abs() < 0.01, "{pmt}");
    }

    #[test]
    fn numbers_typed_over_dates() {
        let mut wb = Workbook::empty();
        wb.add_sheet("S").unwrap();
        wb.set_a1("S", "A1", "2026-03-01").unwrap();
        let sheet = wb.sheet_mut("S").unwrap();
        sheet.look.styles.set(CellCoord::new(0, 1), present::CellStyle { num_format: "m/d".into(), ..Default::default() });
        let sheet = wb.sheet("S").unwrap();
        let typed = |col: u32, text: &str| sheet.as_typed(CellCoord::new(0, col), text).to_string();
        assert_eq!(typed(0, "46112"), "2026-03-31");
        assert_eq!(typed(0, "5"), "5", "nothing says that it is a date");
        assert_eq!(typed(1, "5"), "1900-01-05");
        assert_eq!(typed(1, "46112.5"), "2026-03-31 12:00");
        assert_eq!((typed(2, "46112"), typed(1, "'46112"), typed(1, "=1+1")), ("46112".into(), "'46112".into(), "=1+1".into()));
        assert_eq!(wb.validate_patch("S", CellCoord::new(0, 0), "46112").unwrap().raw_input, "2026-03-31");
    }

    /// Answers of Excel 2016 (Korean), without the readings it only guesses at.
    #[test]
    fn numbers_typed_the_way_people_write_them() {
        let mut wb = Workbook::empty();
        wb.add_sheet("S").unwrap();
        let sheet = wb.sheet_mut("S").unwrap();
        sheet.look.styles.set(CellCoord::new(0, 1), present::CellStyle { num_format: "@".into(), ..Default::default() });
        let sheet = wb.sheet("S").unwrap();
        for (text, input, format) in [
            ("1,000", "1000", "#,##0"),
            ("-1,234.5", "-1234.5", "#,##0.00"),
            ("₩1,000", "1000", "₩#,##0"),
            ("-₩1,000", "-1000", "₩#,##0"),
            ("$5", "5", "$#,##0"),
            ("(100)", "-100", ""),
            ("1e3", "1000", "0.00E+00"),
            ("1E-12", "0.000000000001", "0.00E+00"),
            ("1 1/2", "1.5", "# ?/?"),
            ("0 1/16", "0.0625", "# ??/??"),
            ("12:00", "0.5", "h:mm"),
            ("1:30 PM", "0.5625", "h:mm AM/PM"),
            ("36:00", "1.5", "[h]:mm:ss"),
            ("2026-1-5", "2026-01-05", ""),
            ("2026/1/5", "2026-01-05", ""),
            ("2026년 3월 5일", "2026-03-05", "yyyy\"년\" m\"월\" d\"일\""),
            ("2026-1-5 12:00", "2026-01-05 12:00", ""),
            ("１２", "12", ""),
        ] {
            let (value, own) = sheet.as_entered(CellCoord::new(0, 0), text);
            assert_eq!((&*value, own.as_deref().unwrap_or("")), (input, format), "{text}");
            assert_eq!(sheet.as_entered(CellCoord::new(0, 1), text).0, text, "a cell formatted as text");
        }
        for text in [
            "007",
            "00,123",
            "1-5",
            "1/3",
            "13/1",
            "1:2",
            "60:75",
            "1,00",
            "12,34,567",
            "5원",
            "2026.1.5",
            "2026-13-1",
            "2026-02-30",
            "2026-03",
            "'1,000",
            "@1,000",
            "5-",
            "3월 5일",
            "010-1234-5678",
            "A1,000",
            "No. 1,000",
            "1,000 x",
        ] {
            assert_eq!(sheet.as_entered(CellCoord::new(0, 0), text), (text.into(), None), "{text}");
        }
    }
}
