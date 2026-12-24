//! What a script can reach outside itself: the workbook (read), the pending changes, files (when
//! allowed) and figures, which become sheet charts when the script ends.

use aegis_core::changes::{ChangeSet, FileAccess};
use aegis_core::present::{Area, Chart, ChartKind, Mark};
use aegis_core::value::{col_name, parse_input, CellCoord, Value};
use aegis_core::workbook::{SecretResults, Workbook};
use std::collections::BTreeMap;

const MAX_SERIES: usize = 20;
const MAX_POINTS: usize = 20_000;

#[derive(Clone, Debug)]
pub struct Series {
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub name: String,
    pub mark: Mark,
    pub color: Option<u32>,
}

impl Series {
    pub fn new(x: Vec<f64>, y: Vec<f64>) -> Series {
        Series { x, y, name: String::new(), mark: Mark::Usual, color: None }
    }
}

#[derive(Clone, Debug)]
pub struct Figure {
    pub kind: ChartKind,
    pub title: String,
    pub xlabel: String,
    pub ylabel: String,
    pub series: Vec<Series>,
    /// category names of bar and pie charts
    pub categories: Vec<String>,
}

impl Default for Figure {
    fn default() -> Figure {
        Figure { kind: ChartKind::ScatterLine, title: String::new(), xlabel: String::new(), ylabel: String::new(), series: Vec::new(), categories: Vec::new() }
    }
}

pub struct Host<'a> {
    pub workbook: Option<&'a Workbook>,
    /// the sheet an address without a sheet name refers to
    pub sheet: String,
    pub files: FileAccess,
    pub changes: ChangeSet,
    /// results of formulas that read encrypted columns
    secret: SecretResults,
    figures: Vec<Figure>,
    current: Option<usize>,
    holding: bool,
}

/// A rectangle read from a sheet.
pub struct Block {
    pub rows: usize,
    pub cols: usize,
    /// row-major
    pub values: Vec<Value>,
    pub warning: Option<String>,
}

impl<'a> Host<'a> {
    pub fn new(workbook: Option<&'a Workbook>, sheet: &str, files: FileAccess) -> Host<'a> {
        let secret = workbook.map(Workbook::secret_results).unwrap_or_default();
        Host { workbook, sheet: sheet.to_string(), files, changes: ChangeSet::default(), secret, figures: Vec::new(), current: None, holding: false }
    }

    // ---- sheet addresses ----------------------------------------------------------------------

    /// Splits `Sheet!A1:B2` into the sheet name and the address (either may be missing).
    pub fn split_reference(&self, text: &str) -> (String, Option<String>) {
        let unquote = |s: &str| s.trim().trim_matches('\'').to_string();
        match text.rsplit_once('!') {
            Some((s, a)) => (unquote(s), Some(a.trim().to_string())),
            None => {
                let t = text.trim();
                let is_sheet = self.workbook.is_some_and(|w| w.sheet_index(t).is_some());
                if !is_sheet && parse_area(t, (1, 1)).is_ok() {
                    (self.sheet.clone(), Some(t.to_string()))
                } else if t.is_empty() {
                    (self.sheet.clone(), None)
                } else {
                    (unquote(t), None)
                }
            }
        }
    }

    /// The titles of a sheet, or of a block of it, that are only the names of its columns.
    pub fn schema_header(&self, sheet: &str, address: Option<&str>) -> Option<Vec<String>> {
        let s = self.workbook?.sheet(sheet)?;
        let Some(address) = address else { return s.schema_header() };
        let a = parse_area(address, s.used_size()).ok()?;
        s.titled_by_names(a.r0, a.c0, a.c1).then(|| (a.c0..=a.c1).map(|c| s.column_title(c)).collect())
    }

    pub fn read_block(&self, sheet: &str, address: Option<&str>) -> Result<Block, String> {
        let wb = self.workbook.ok_or("reading sheets is not available inside a formula; pass ranges as arguments")?;
        // cells this script has already written, which are not in the workbook yet
        let pending: BTreeMap<CellCoord, Value> =
            self.changes.cells.iter().filter(|w| w.sheet.eq_ignore_ascii_case(sheet)).map(|w| (w.at, parse_input(&w.input))).collect();
        let s = wb.sheet(sheet);
        if s.is_none() && !self.changes.has_sheet(wb, sheet) {
            return Err(format!("there is no sheet '{sheet}'"));
        }
        let replaced = self.changes.replaced_sheets.iter().any(|n| n.eq_ignore_ascii_case(sheet));
        let s = if replaced { None } else { s };
        let mut used = s.map_or((0, 0), |s| s.used_size());
        for at in pending.keys() {
            used = (used.0.max(at.row + 1), used.1.max(at.col + 1));
        }
        let area = match address {
            Some(a) => parse_area(a, used)?,
            None if used.0 == 0 || used.1 == 0 => return Ok(Block { rows: 0, cols: 0, values: Vec::new(), warning: None }),
            None => Area::new(CellCoord::new(0, 0), CellCoord::new(used.0 - 1, used.1 - 1)),
        };
        let rows = (area.r1 - area.r0 + 1) as usize;
        let cols = (area.c1 - area.c0 + 1) as usize;
        crate::value::check_size(rows, cols)?;
        let mut hidden = Vec::new();
        let mut values = Vec::with_capacity(rows * cols);
        for r in area.r0..=area.r1 {
            for c in area.c0..=area.c1 {
                let at = CellCoord::new(r, c);
                if s.is_some_and(|s| s.is_encrypted(c) || (!pending.contains_key(&at) && self.secret.has(s, at))) {
                    if !hidden.contains(&c) {
                        hidden.push(c);
                    }
                    values.push(Value::text("****"));
                    continue;
                }
                values.push(match pending.get(&at) {
                    Some(v) => v.clone(),
                    None => s.map_or(Value::Empty, |s| s.value(at)),
                });
            }
        }
        let warning = (!hidden.is_empty()).then(|| {
            let names: Vec<String> = hidden.iter().map(|&c| col_name(c)).collect();
            format!("column {} of '{sheet}' is encrypted or shows results of encrypted columns; scripts see '****' instead of its values", names.join(", "))
        });
        Ok(Block { rows, cols, values, warning })
    }

    /// Queues a table at a sheet address, creating the sheet if needed.
    pub fn write_table(&mut self, reference: &str, rows: &[Vec<Value>]) -> Result<(), String> {
        let (sheet, address) = self.split_reference(reference);
        let start = match &address {
            Some(a) => parse_area(a, (1, 1))?.start(),
            None => CellCoord::new(0, 0),
        };
        let wb = self.workbook.ok_or("there is no workbook to write to (a formula cannot write to sheets; on the command line add --book FILE)")?;
        if !self.changes.has_sheet(wb, &sheet) {
            self.changes.new_sheets.push(sheet.clone());
        }
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        if start.col as usize + width > 1024 {
            return Err("the table is wider than the 1024 columns of a sheet".into());
        }
        if self.changes.cells.len() + rows.len() * width > aegis_core::changes::MAX_CHANGE_CELLS {
            return Err("the script writes too many cells".into());
        }
        self.changes.write_rows(&sheet, start, rows);
        Ok(())
    }

    // ---- figures --------------------------------------------------------------------------------

    pub fn new_figure(&mut self) {
        self.figures.push(Figure::default());
        self.current = Some(self.figures.len() - 1);
        self.holding = false;
    }

    pub fn close_figures(&mut self) {
        self.current = None;
        self.holding = false;
    }

    pub fn hold(&mut self, mode: Option<&str>) {
        self.holding = match mode {
            Some("on") => true,
            Some("off") => false,
            _ => !self.holding,
        };
    }

    pub fn figure(&mut self) -> &mut Figure {
        let i = match self.current {
            Some(i) => i,
            None => {
                self.figures.push(Figure::default());
                self.figures.len() - 1
            }
        };
        self.current = Some(i);
        &mut self.figures[i]
    }

    /// Adds series to the current figure; without `hold on` a drawn figure is replaced by a new one.
    pub fn plot(&mut self, kind: ChartKind, series: Vec<Series>, categories: Vec<String>) -> Result<(), String> {
        if self.workbook.is_none() {
            return Err("plots are not available inside a formula".into());
        }
        let drawn = self.current.is_some_and(|i| !self.figures[i].series.is_empty());
        if drawn && !self.holding {
            self.figures.push(Figure::default());
            self.current = Some(self.figures.len() - 1);
        }
        let fig = self.figure();
        if fig.series.is_empty() {
            fig.kind = kind;
        }
        if !categories.is_empty() {
            fig.categories = categories;
        }
        for s in series {
            if s.y.len() > MAX_POINTS {
                return Err(format!("a plot may have at most {MAX_POINTS} points per series"));
            }
            fig.series.push(s);
        }
        if fig.series.len() > MAX_SERIES {
            return Err(format!("a plot may have at most {MAX_SERIES} series"));
        }
        if self.figures.len() > 20 {
            return Err("a script may draw at most 20 figures".into());
        }
        Ok(())
    }

    /// Turns the figures into data sheets with charts.
    pub fn finish(&mut self) {
        let Some(wb) = self.workbook else { return };
        let figures = std::mem::take(&mut self.figures);
        self.current = None;
        for fig in figures.into_iter().filter(|f| !f.series.is_empty()) {
            let sheet = (1..).map(|n| format!("Figure{n}")).find(|n| !self.changes.has_sheet(wb, n)).unwrap_or_else(|| "Figure".into());
            self.changes.new_sheets.push(sheet.clone());
            let table = figure_table(&fig);
            let rows = table.len() as u64;
            let cols = table.first().map_or(0, Vec::len) as u32;
            if rows < 2 || cols < 2 {
                continue;
            }
            self.changes.write_rows(&sheet, CellCoord::new(0, 0), &table);
            let mut chart = Chart::new(fig.kind, Area::new(CellCoord::new(0, 0), CellCoord::new(rows - 1, cols - 1)), CellCoord::new(1, cols + 1));
            chart.title = fig.title.clone();
            chart.width = 640;
            chart.height = 380;
            chart.legend = fig.series.len() > 1 || fig.kind == ChartKind::Pie;
            if fig.kind != ChartKind::Pie {
                chart.x_title = fig.xlabel.clone();
                chart.y_title = fig.ylabel.clone();
                if fig.series.iter().any(|s| s.color.is_some()) {
                    chart.colors = fig.series.iter().map(|s| s.color).collect();
                }
            }
            if fig.kind.is_xy() {
                let points = fig.series.iter().all(|s| s.mark == Mark::Points);
                chart.kind = if points { ChartKind::Scatter } else { ChartKind::ScatterLine };
                chart.marks = if points { Vec::new() } else { fig.series.iter().map(|s| s.mark).collect() };
            }
            self.changes.charts.push((sheet, chart));
        }
    }
}

/// Header row, then the x values (or categories) and one column per series. Series with x values of
/// their own follow each other, so that every line stays in one piece and in the order it was given.
fn figure_table(fig: &Figure) -> Vec<Vec<Value>> {
    let xy = fig.kind.is_xy();
    let mut header = vec![Value::text(if fig.xlabel.is_empty() { "x" } else { fig.xlabel.as_str() })];
    for (i, s) in fig.series.iter().enumerate() {
        let name = if !s.name.is_empty() {
            s.name.clone()
        } else if fig.series.len() == 1 && !fig.ylabel.is_empty() {
            fig.ylabel.clone()
        } else {
            format!("series {}", i + 1)
        };
        // a header that reads as a number would be taken for data
        header.push(if matches!(parse_input(&name), Value::Text(_)) { Value::text(name) } else { Value::text(format!("series {name}")) });
    }
    let mut out = vec![header];
    let cell = |v: f64| if v.is_finite() { Value::num(v) } else { Value::Empty };
    // the series of an XY chart that share their x values share the rows; a category has one row
    let mut blocks: Vec<Vec<usize>> = Vec::new();
    for (k, s) in fig.series.iter().enumerate() {
        match blocks.iter_mut().find(|b| !xy || fig.series[b[0]].x == s.x) {
            Some(b) => b.push(k),
            None => blocks.push(vec![k]),
        }
    }
    for members in blocks {
        let longest = members.iter().map(|&k| &fig.series[k].x).max_by_key(|x| x.len()).map_or(&[][..], Vec::as_slice);
        for (i, x) in longest.iter().enumerate() {
            let mut row = vec![Value::Empty; fig.series.len() + 1];
            row[0] = match fig.categories.get(i) {
                Some(c) if !xy => Value::text(c.clone()),
                _ => cell(*x),
            };
            for &k in &members {
                row[k + 1] = fig.series[k].y.get(i).map_or(Value::Empty, |y| cell(*y));
            }
            out.push(row);
        }
    }
    out
}

/// `A1`, `A1:C10`, `B:D` or `2:5`; open ends stop at the used size `(rows, cols)`.
pub fn parse_area(text: &str, used: (u64, u32)) -> Result<Area, String> {
    let bad = || format!("'{text}' is not a cell range");
    let t = text.trim().replace('$', "").to_ascii_uppercase();
    let (a, b) = match t.split_once(':') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (t.clone(), t.clone()),
    };
    let letters = |s: &str| !s.is_empty() && s.len() <= 3 && s.chars().all(|c| c.is_ascii_uppercase());
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    if t.contains(':') && letters(&a) && letters(&b) {
        let col = |s: &str| CellCoord::from_a1(&format!("{s}1")).map(|c| c.col).ok_or_else(bad);
        return Ok(Area::new(CellCoord::new(0, col(&a)?), CellCoord::new(used.0.saturating_sub(1), col(&b)?)));
    }
    if t.contains(':') && digits(&a) && digits(&b) {
        let row = |s: &str| s.parse::<u64>().ok().filter(|r| (1..=10_000_000).contains(r)).map(|r| r - 1).ok_or_else(bad);
        return Ok(Area::new(CellCoord::new(row(&a)?, 0), CellCoord::new(row(&b)?, used.1.saturating_sub(1))));
    }
    Ok(Area::new(CellCoord::from_a1(&a).ok_or_else(bad)?, CellCoord::from_a1(&b).ok_or_else(bad)?))
}
