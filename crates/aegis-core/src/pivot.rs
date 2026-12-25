//! Live pivot tables and input macros, stored in a sheet's JSON like the C++ app (`pivots`,
//! `cell_macros`).
//!
//! A pivot table groups columns of a source block and sums, counts or averages others; its
//! result block is rewritten by `refresh_pivot`. Tables with more than one field or another way of
//! summing up (`fields`) are saved under a key of their own (`pivot_tables`), which versions that
//! do not know them leave alone. An input macro records the raw inputs of a block
//! and replays them elsewhere with relative references moved.

use crate::formula::rewrite::translate;
use crate::json::Json;
use crate::present::Area;
use crate::value::{input_text, CellCoord, ErrorCode, Value};
use crate::workbook::{ColumnSchema, Sheet, Workbook};
use crate::Decimal128;
use std::collections::{BTreeMap, HashMap};

mod fields;
pub use fields::{label_order, label_text, Cube, Line, LineKind, PivotMore, PivotOrder, PivotPlan, PivotValue, Side};

/// Most source cells a pivot reads.
pub const PIVOT_MAX_CELLS: u64 = 2_000_000;
/// Most cells an input macro records.
pub const MACRO_MAX_CELLS: u64 = 10_000;
const LAST_COL: u32 = 16_383;
const LAST_ROW: u64 = 1_048_575;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PivotOp {
    #[default]
    Sum = 0,
    Count = 1,
    Average = 2,
    Max = 3,
    Min = 4,
    Product = 5,
    CountNumbers = 6,
    StdDev = 7,
    StdDevP = 8,
    Var = 9,
    VarP = 10,
}

impl PivotOp {
    pub const ALL: [PivotOp; 11] = [
        PivotOp::Sum,
        PivotOp::Count,
        PivotOp::Average,
        PivotOp::Max,
        PivotOp::Min,
        PivotOp::Product,
        PivotOp::CountNumbers,
        PivotOp::StdDev,
        PivotOp::StdDevP,
        PivotOp::Var,
        PivotOp::VarP,
    ];

    pub fn from_i64(v: i64) -> Option<PivotOp> {
        PivotOp::ALL.get(usize::try_from(v).ok()?).copied()
    }

    /// Its name in Excel files.
    pub fn excel_name(self) -> &'static str {
        match self {
            PivotOp::Sum => "sum",
            PivotOp::Count => "count",
            PivotOp::Average => "average",
            PivotOp::Max => "max",
            PivotOp::Min => "min",
            PivotOp::Product => "product",
            PivotOp::CountNumbers => "countNums",
            PivotOp::StdDev => "stdDev",
            PivotOp::StdDevP => "stdDevp",
            PivotOp::Var => "var",
            PivotOp::VarP => "varp",
        }
    }

    /// The operation a person names: `합계`, `sum`, `평균`, `avg` ...
    pub fn parse(name: &str) -> Option<PivotOp> {
        let n = name.trim().to_lowercase();
        let other = match n.as_str() {
            "avg" | "mean" => Some(PivotOp::Average),
            "최대값" => Some(PivotOp::Max),
            "최소값" => Some(PivotOp::Min),
            _ => None,
        };
        other.or_else(|| PivotOp::ALL.into_iter().find(|o| o.label() == n || o.excel_name().eq_ignore_ascii_case(&n)))
    }

    pub fn label(self) -> &'static str {
        match self {
            PivotOp::Sum => "합계",
            PivotOp::Count => "개수",
            PivotOp::Average => "평균",
            PivotOp::Max => "최대",
            PivotOp::Min => "최소",
            PivotOp::Product => "곱",
            PivotOp::CountNumbers => "숫자 개수",
            PivotOp::StdDev => "표본 표준 편차",
            PivotOp::StdDevP => "표준 편차",
            PivotOp::Var => "표본 분산",
            PivotOp::VarP => "분산",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PivotTable {
    pub name: String,
    pub source_sheet: String,
    /// title row and data rows; data rows alone when the titles are the names of the columns
    pub source: Area,
    /// the titles are the names of the source columns, so `source` starts with a record
    pub names_as_titles: bool,
    /// result block: labels and values (two columns)
    pub output: Area,
    /// absolute columns of the source sheet
    pub group_col: u32,
    pub value_col: u32,
    pub op: PivotOp,
    /// title of the value column ("합계: 매출")
    pub caption: String,
    pub more: PivotMore,
}

impl PivotTable {
    /// The first record of the source.
    pub fn first_row(&self) -> u64 {
        self.source.r0 + u64::from(!self.names_as_titles)
    }

    /// The caption a pivot gets when it is made without one.
    fn default_caption(&self, title: &str) -> String {
        format!("{}: {title}", self.op.label())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CellMacro {
    pub origin: CellCoord,
    pub columns: u32,
    /// row-major; formulas are relative to `origin`
    pub inputs: Vec<String>,
}

fn a1(at: CellCoord) -> Json {
    Json::str(at.to_a1())
}

fn coord(v: Option<&Json>) -> Option<CellCoord> {
    v.and_then(Json::as_str).and_then(CellCoord::from_a1)
}

fn extra(sh: &Sheet, key: &str) -> Option<Json> {
    sh.extras.iter().find(|(k, _)| k == key).and_then(|(_, v)| Json::parse(v).ok())
}

fn set_extra(sh: &mut Sheet, key: &str, v: Option<Json>) {
    sh.extras.retain(|(k, _)| k != key);
    if let Some(v) = v {
        sh.extras.push((key.to_string(), v.dump()));
    }
}

/// The pivot tables whose results are on `sh`.
pub fn pivots(sh: &Sheet) -> Vec<PivotTable> {
    [("pivots", false), ("pivot_tables", true)].into_iter().filter_map(|(k, more)| Some(read_list(&extra(sh, k)?, more))).flatten().collect()
}

fn read_list(j: &Json, further: bool) -> Vec<PivotTable> {
    let mut out = Vec::new();
    for t in j.as_arr().unwrap_or(&[]) {
        let (Some(a), Some(b), Some(x), Some(y)) = (coord(t.get("from")), coord(t.get("to")), coord(t.get("out_from")), coord(t.get("out_to"))) else {
            continue;
        };
        let num = |k: &str| t.get(k).and_then(Json::as_i64).unwrap_or(-1);
        let (g, v, op) = (num("group"), num("value"), num("op"));
        let names_as_titles = t.get("names_as_titles").and_then(Json::as_bool).unwrap_or(false);
        if a.row + u64::from(!names_as_titles) > b.row
            || b.col > LAST_COL
            || (!further && y.col != x.col + 1)
            || y.row < x.row
            || g < a.col as i64
            || g > b.col as i64
            || v < a.col as i64
            || v > b.col as i64
            || !(0..if further { 11 } else { 3 }).contains(&op)
        {
            continue;
        }
        let more = if further { fields::from_json(t) } else { PivotMore::default() };
        let mut p = PivotTable {
            name: t.str_of("name").unwrap_or_default().to_string(),
            source_sheet: t.str_of("sheet").unwrap_or_default().to_string(),
            source: Area::new(a, b),
            names_as_titles,
            output: Area::new(x, y),
            group_col: g as u32,
            value_col: v as u32,
            op: PivotOp::from_i64(op).unwrap_or_default(),
            caption: t.str_of("caption").unwrap_or_default().to_string(),
            more,
        };
        if p.fields_mut().iter().all(|c| (a.col..=b.col).contains(*c)) {
            out.push(p);
        }
    }
    out
}

pub fn set_pivots(sh: &mut Sheet, list: &[PivotTable]) {
    let one = |p: &PivotTable| {
        let mut t = Json::obj();
        t.set("name", Json::str(&p.name));
        t.set("sheet", Json::str(&p.source_sheet));
        t.set("caption", Json::str(&p.caption));
        t.set("from", a1(p.source.start()));
        t.set("to", a1(p.source.end()));
        t.set("out_from", a1(p.output.start()));
        t.set("out_to", a1(p.output.end()));
        t.set("group", Json::Int(p.group_col as i64));
        t.set("value", Json::Int(p.value_col as i64));
        t.set("op", Json::Int(p.op as i64));
        if p.names_as_titles {
            t.set("names_as_titles", Json::Bool(true));
        }
        if !p.is_plain() {
            fields::to_json(&p.more, &mut t);
        }
        t
    };
    let (plain, other): (Vec<_>, Vec<_>) = list.iter().partition(|p| p.is_plain());
    set_extra(sh, "pivots", Some(Json::Arr(plain.into_iter().map(one).collect())));
    set_extra(sh, "pivot_tables", (!other.is_empty()).then(|| Json::Arr(other.into_iter().map(one).collect())));
}

/// The `extras` of `sh` without the labels its pivot tables name of columns that are `secret`
/// (source sheet, column); None when they name none. Such a table cannot be refreshed anyway.
pub fn extras_without_labels(sh: &Sheet, secret: &dyn Fn(&str, u32) -> bool) -> Option<Vec<(String, String)>> {
    let mut list = pivots(sh);
    let before = list.clone();
    for p in &mut list {
        let told = |c: u32| secret(&p.source_sheet, c);
        p.more.hidden.retain(|h| !told(h.0));
        p.more.orders.retain(|o| !(matches!(o.1, PivotOrder::Listed(_)) && told(o.0)));
        p.more.pages.iter_mut().filter(|x| told(x.0)).for_each(|x| x.1 = None);
    }
    (list != before).then(|| {
        let mut bare = Sheet::new("");
        bare.extras.clone_from(&sh.extras);
        set_pivots(&mut bare, &list);
        bare.extras
    })
}

/// The input macros of `sh` by name.
pub fn macros(sh: &Sheet) -> BTreeMap<String, CellMacro> {
    let mut out = BTreeMap::new();
    let Some(j) = extra(sh, "cell_macros") else { return out };
    for t in j.as_arr().unwrap_or(&[]) {
        let (Some(origin), Some(cols), Some(name)) = (coord(t.get("origin")), t.get("columns").and_then(Json::as_i64), t.str_of("name")) else { continue };
        let inputs: Vec<String> = t.get("inputs").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(str::to_string).collect();
        if !(1..=1024).contains(&cols) || inputs.is_empty() || inputs.len() as u64 > MACRO_MAX_CELLS || !inputs.len().is_multiple_of(cols as usize) {
            continue;
        }
        out.insert(name.to_string(), CellMacro { origin, columns: cols as u32, inputs });
    }
    out
}

pub fn set_macros(sh: &mut Sheet, list: &BTreeMap<String, CellMacro>) {
    let arr = list
        .iter()
        .map(|(name, m)| {
            let mut t = Json::obj();
            t.set("name", Json::str(name));
            t.set("origin", a1(m.origin));
            t.set("columns", Json::Int(m.columns as i64));
            t.set("inputs", Json::Arr(m.inputs.iter().map(Json::str).collect()));
            t
        })
        .collect();
    set_extra(sh, "cell_macros", Some(Json::Arr(arr)));
}

/// One group of a pivot: label, sum, count of numbers, count of non-empty cells.
struct Group {
    label: Value,
    total: Decimal128,
    numbers: u64,
    present: u64,
    float: f64,
    product: f64,
    least: f64,
    most: f64,
    /// mean and sum of squared differences from it
    mean: f64,
    spread: f64,
}

impl Group {
    fn new(label: Value) -> Group {
        Group {
            label,
            total: Decimal128::default(),
            numbers: 0,
            present: 0,
            float: 0.0,
            product: 1.0,
            least: f64::INFINITY,
            most: f64::NEG_INFINITY,
            mean: 0.0,
            spread: 0.0,
        }
    }

    fn add(&mut self, v: &Value) {
        if !v.is_empty() {
            self.present += 1;
        }
        if v.is_numeric() {
            self.numbers += 1;
            match v.as_decimal().and_then(|d| self.total.checked_add(&d)) {
                Some(t) => self.total = t,
                None => self.float += v.as_f64().unwrap_or(0.0),
            }
            let x = v.as_f64().unwrap_or(0.0);
            self.product *= x;
            self.least = self.least.min(x);
            self.most = self.most.max(x);
            let d = x - self.mean;
            self.mean += d / self.numbers as f64;
            self.spread += d * (x - self.mean);
        }
    }

    fn result(&self, op: PivotOp) -> Value {
        let sum = || if self.float == 0.0 { Value::dec(self.total) } else { Value::num(self.total.to_f64() + self.float) };
        // records without a value in the field leave the cell empty, as in Excel
        if self.present == 0 {
            return Value::Empty;
        }
        match op {
            PivotOp::Count => Value::int(self.present as i64),
            PivotOp::Sum => sum(),
            PivotOp::Average if self.numbers == 0 => Value::err(ErrorCode::DivZero),
            PivotOp::Average => match (self.float == 0.0).then(|| self.total.checked_div(&Decimal128::from_i64(self.numbers as i64))).flatten() {
                Some(d) => Value::dec(d),
                None => Value::num((self.total.to_f64() + self.float) / self.numbers as f64),
            },
            PivotOp::CountNumbers => Value::int(self.numbers as i64),
            PivotOp::Max | PivotOp::Min | PivotOp::Product if self.numbers == 0 => Value::int(0),
            PivotOp::Max => Value::num(self.most),
            PivotOp::Min => Value::num(self.least),
            PivotOp::Product => Value::num(self.product),
            PivotOp::StdDev | PivotOp::StdDevP | PivotOp::Var | PivotOp::VarP => {
                let sample = matches!(op, PivotOp::StdDev | PivotOp::Var);
                let n = self.numbers as f64 - f64::from(u8::from(sample));
                if n <= 0.0 {
                    return Value::err(ErrorCode::DivZero);
                }
                let var = self.spread / n;
                Value::num(if matches!(op, PivotOp::StdDev | PivotOp::StdDevP) { var.sqrt() } else { var })
            }
        }
    }
}

impl Workbook {
    /// Whether the source of a pivot can be read into ordinary cells.
    fn check_pivot(&self, p: &PivotTable) -> Result<(), String> {
        let src = self.sheet(&p.source_sheet).ok_or_else(|| format!("pivot source sheet '{}' is missing", p.source_sheet))?;
        let (s, first) = (p.source, p.first_row());
        let mut sides: Vec<u32> = p.row_fields().into_iter().chain(p.more.cols.iter().copied()).chain(p.more.pages.iter().map(|x| x.0)).collect();
        sides.sort_unstable();
        let twice = sides.windows(2).any(|w| w[0] == w[1]) || (p.is_plain() && p.group_col == p.value_col);
        if first > s.r1 || twice || p.fields().iter().any(|c| !(s.c0..=s.c1).contains(c)) {
            return Err("Invalid pivot source or fields".into());
        }
        if (s.c0..=s.c1).any(|c| src.is_encrypted(c)) {
            return Err("Pivot sources must use unencrypted columns".into());
        }
        // the result, with the title in its caption, is written into ordinary cells
        let secret = self.secret_results();
        let shows = |c: u32| secret.any_in(src, CellCoord::new(s.r0, c), CellCoord::new(s.r1, c));
        if p.fields().into_iter().any(shows) {
            return Err("Pivot fields must not hold results of formulas that read encrypted columns".into());
        }
        if (s.r1.min(src.used_size().0).max(first) - first + 1) * (s.c1 - s.c0 + 1) as u64 > PIVOT_MAX_CELLS {
            return Err("Pivot cache exceeds 2,000,000 source cells".into());
        }
        Ok(())
    }

    /// The rows of a plain pivot's result: (label, value) per group in first-seen order, then the
    /// grand total.
    pub fn pivot_rows(&self, p: &PivotTable) -> Result<(Vec<(Value, Value)>, Value), String> {
        self.check_pivot(p)?;
        let src = self.sheet(&p.source_sheet).ok_or("pivot source sheet is missing")?;
        let p = &p.clone().within(src.used_size().0);
        let (s, first) = (p.source, p.first_row());
        let mut groups: Vec<Group> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut grand = Group::new(Value::Empty);
        for r in first..=s.r1 {
            let label = src.value(CellCoord::new(r, p.group_col));
            let v = src.value(CellCoord::new(r, p.value_col));
            let i = *index.entry(fields::label_key(&label)).or_insert_with(|| {
                groups.push(Group::new(label.clone()));
                groups.len() - 1
            });
            groups[i].add(&v);
            grand.add(&v);
        }
        let rows = groups.iter().map(|g| (g.label.clone(), g.result(p.op))).collect();
        Ok((rows, grand.result(p.op)))
    }

    /// Writes a pivot's result at its output corner; `p.output` becomes the new block.
    fn write_pivot(&mut self, sheet: &str, p: &mut PivotTable) -> Result<(), String> {
        let plain = p.is_plain();
        self.read_pages(sheet, p);
        let g = if plain {
            let (rows, grand) = self.pivot_rows(p)?;
            let mut cells = vec![vec![Value::text(fields::ROW_LABELS), Value::text(p.caption.clone())]];
            cells.extend(rows.into_iter().map(|(label, v)| vec![if label.is_empty() { Value::text(fields::BLANK) } else { label }, v]));
            cells.push(vec![Value::text(fields::GRAND_TOTAL), grand]);
            fields::Grid { cells, titles: 1, rows: Vec::new() }
        } else {
            let cube = self.pivot_cube(p)?;
            fields::grid(p, &cube, &|c| self.pivot_title(p, c))
        };
        let start = p.output.start();
        let (h, w) = (g.cells.len() as u64, g.cells.first().map_or(0, Vec::len) as u64);
        if start.col as u64 + w > LAST_COL as u64 + 1 || h > LAST_ROW + 1 - start.row || h * w > PIVOT_MAX_CELLS {
            return Err("Pivot result exceeds worksheet limits".into());
        }
        let next = Area::new(start, CellCoord::new(start.row + h - 1, start.col + w as u32 - 1));
        let sh = self.sheet(sheet).ok_or("pivot sheet is missing")?;
        if sh.look.merges.iter().any(|m| m.overlaps(&next)) {
            return Err("Pivot result overlaps merged cells".into());
        }
        for c in next.c0..=next.c1 {
            if sh.is_encrypted(c) {
                return Err("Pivot output needs unencrypted columns".into());
            }
            for r in next.r0..=next.r1 {
                let at = CellCoord::new(r, c);
                if !p.output.contains(at) && sh.cell(at).is_some() {
                    return Err("Move cells below the pivot before refreshing".into());
                }
            }
        }
        let old = p.output;
        let sh = self.sheet_mut(sheet).ok_or("pivot sheet is missing")?;
        for r in old.r0..=old.r1 {
            for c in old.c0..=old.c1 {
                sh.remove(CellCoord::new(r, c));
            }
        }
        // numbers wider than the column would show as ####
        for c in 0..w as usize {
            let numbers = g.cells.iter().map(|line| &line[c]).filter(|v| v.is_numeric());
            let need = numbers.map(|v| v.display().len() as u32 * 8 + 20).max().unwrap_or(0).min(400);
            let column = start.col + c as u32;
            if sh.column(column).map_or(ColumnSchema::new(column).width_px, |s| s.width_px) < need {
                sh.column_mut(column).width_px = need;
            }
        }
        for (r, line) in g.cells.into_iter().enumerate() {
            for (c, v) in line.into_iter().enumerate().filter(|x| !x.1.is_empty()) {
                sh.put_value(CellCoord::new(start.row + r as u64, start.col + c as u32), input_text(&v), v);
            }
        }
        if !plain {
            self.dress_pivot(sheet, &old, &next, g.titles, &g.rows, p.more.tabular);
        }
        p.output = next;
        Ok(())
    }

    /// Creates a new sheet `output_sheet` holding a live pivot of `p` (its `output` is ignored).
    pub fn create_pivot(&mut self, output_sheet: &str, mut p: PivotTable) -> Result<(), String> {
        self.check_pivot(&p)?;
        if self.sheet(output_sheet).is_some() {
            return Err("Choose a new pivot sheet name".into());
        }
        if p.caption.is_empty() {
            p.caption = p.default_caption(&self.pivot_title(&p, p.value_col));
        }
        for i in 0..p.more.values.len() {
            let v = &p.more.values[i];
            if v.caption.is_empty() {
                p.more.values[i].caption = format!("{}: {}", v.op.label(), self.pivot_title(&p, v.col));
            }
        }
        if p.name.is_empty() {
            p.name = format!("피벗 테이블{}", self.sheets().iter().map(|s| pivots(s).len()).sum::<usize>() + 1);
        }
        self.add_sheet(output_sheet)?;
        p.output = Area::cell(CellCoord::new(p.page_rows(), 0));
        self.write_pages(output_sheet, &p);
        if let Err(e) = self.write_pivot(output_sheet, &mut p) {
            let _ = self.delete_sheet(output_sheet);
            return Err(e);
        }
        let sh = self.sheet_mut(output_sheet).ok_or("pivot sheet is missing")?;
        set_pivots(sh, &[p]);
        self.recalc();
        Ok(())
    }

    /// Recomputes pivot `index` of `sheet` from its source.
    pub fn refresh_pivot(&mut self, sheet: &str, index: usize) -> Result<(), String> {
        let sh = self.sheet(sheet).ok_or("unknown sheet")?;
        let mut list = pivots(sh);
        let mut p = list.get(index).cloned().ok_or("Select a pivot table")?;
        self.write_pivot(sheet, &mut p)?;
        list[index] = p;
        if let Some(sh) = self.sheet_mut(sheet) {
            set_pivots(sh, &list);
        }
        self.recalc();
        Ok(())
    }

    /// Refreshes every pivot of the workbook; returns how many were refreshed and the errors.
    pub fn refresh_all_pivots(&mut self) -> (usize, Vec<String>) {
        let mut n = 0;
        let mut errs = Vec::new();
        let names: Vec<String> = self.sheets().iter().map(|s| s.name.clone()).collect();
        for name in names {
            let count = self.sheet(&name).map_or(0, |s| pivots(s).len());
            for i in 0..count {
                match self.refresh_pivot(&name, i) {
                    Ok(()) => n += 1,
                    Err(e) => errs.push(format!("{name}: {e}")),
                }
            }
        }
        (n, errs)
    }

    /// Versions up to 2.2 took the first record of a sheet whose titles are the names of its columns
    /// (a CSV file) for the titles of its filter and pivot tables. Marks those a file still has the
    /// way new ones are; returns the names of the pivot tables marked: their results lack that
    /// record until they are refreshed.
    pub fn adopt_column_titles(&mut self) -> Vec<String> {
        let by_names = |s: &Sheet, a: &Area| a.r0 == 0 && s.titled_by_names(0, a.c0, a.c1) && !s.looks_like_titles(0, a.c0, a.c1);
        let mut found = Vec::new();
        for i in 0..self.sheets.len() {
            let sh = &self.sheets[i];
            let old_filter = sh.look.filter.as_ref().filter(|f| !f.names_as_titles && f.header_row == 0);
            let named = old_filter.is_some_and(|f| by_names(sh, &Area { r0: 0, c0: f.c0, r1: 0, c1: f.c1 }));
            let mut list = pivots(sh);
            let before = found.len();
            for p in list.iter_mut().filter(|p| !p.names_as_titles) {
                let Some(src) = self.sheet(&p.source_sheet).filter(|s| by_names(s, &p.source)) else { continue };
                if p.caption == p.default_caption(&src.value(CellCoord::new(0, p.value_col)).display()) {
                    p.caption = p.default_caption(&src.column_title(p.value_col));
                }
                p.names_as_titles = true;
                found.push(if p.name.is_empty() { sh.name.clone() } else { p.name.clone() });
            }
            let sh = &mut self.sheets[i];
            if found.len() > before {
                set_pivots(sh, &list);
            }
            if let Some(f) = sh.look.filter.as_mut().filter(|_| named) {
                f.names_as_titles = true;
            }
        }
        found
    }

    /// The pivot whose result block contains `at` on `sheet`.
    pub fn pivot_at(&self, sheet: &str, at: CellCoord) -> Option<usize> {
        pivots(self.sheet(sheet)?).iter().position(|p| p.output.contains(at))
    }

    /// Records the raw inputs of `area` as input macro `name`.
    pub fn record_macro(&mut self, sheet: &str, area: Area, name: &str) -> Result<(), String> {
        let name = name.trim();
        let sh = self.sheet(sheet).ok_or("unknown sheet")?;
        if name.is_empty() || area.cell_count() > MACRO_MAX_CELLS || area.c1 > LAST_COL {
            return Err("Select up to 10,000 cells and enter a macro name".into());
        }
        if (area.c0..=area.c1).any(|c| sh.is_encrypted(c)) {
            return Err("Encrypted inputs cannot be recorded".into());
        }
        let mut inputs = Vec::new();
        for r in area.r0..=area.r1 {
            for c in area.c0..=area.c1 {
                inputs.push(sh.cell(CellCoord::new(r, c)).map(|x| x.input.clone()).unwrap_or_default());
            }
        }
        let m = CellMacro { origin: area.start(), columns: area.c1 - area.c0 + 1, inputs };
        let sh = self.sheet_mut(sheet).ok_or("unknown sheet")?;
        let mut list = macros(sh);
        list.insert(name.to_string(), m);
        set_macros(sh, &list);
        Ok(())
    }

    /// The edits that replay macro `name` with its first cell at `target`.
    pub fn macro_edits(&self, sheet: &str, name: &str, target: CellCoord) -> Result<Vec<(CellCoord, String)>, String> {
        let m = macros(self.sheet(sheet).ok_or("unknown sheet")?).remove(name).ok_or("Unknown cell macro")?;
        let rows = (m.inputs.len() / m.columns as usize) as u64;
        if target.col as u64 + m.columns as u64 > LAST_COL as u64 + 1 || target.row + rows > LAST_ROW + 1 {
            return Err("Macro exceeds worksheet limits".into());
        }
        let (dr, dc) = (target.row as i64 - m.origin.row as i64, target.col as i64 - m.origin.col as i64);
        Ok(m.inputs
            .iter()
            .enumerate()
            .map(|(i, input)| {
                let at = CellCoord::new(target.row + i as u64 / m.columns as u64, target.col + (i as u32 % m.columns));
                let text = if input.starts_with('=') { translate(input, dr, dc) } else { input.clone() };
                (at, text)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(a: &str) -> CellCoord {
        CellCoord::from_a1(a).unwrap()
    }

    #[test]
    fn columns_have_room_for_the_numbers() {
        let mut wb = Workbook::new();
        for (a, t) in [("A1", "지역"), ("B1", "매출"), ("A2", "서울"), ("B2", "123456789012345.25"), ("A3", "부산"), ("B3", "1")] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        let plan = PivotPlan { rows: "지역", values: "매출", ..Default::default() };
        let p = wb.plan_pivot("Sheet1", Area::new(at("A1"), at("B3")), plan).unwrap();
        wb.create_pivot("P", p).unwrap();
        let sheet = wb.sheet("P").unwrap();
        assert!(sheet.column(1).unwrap().width_px > 150);
        // a column the person has made wider stays
        wb.sheet_mut("P").unwrap().column_mut(1).width_px = 300;
        wb.refresh_pivot("P", 0).unwrap();
        assert_eq!(wb.sheet("P").unwrap().column(1).unwrap().width_px, 300);
    }

    #[test]
    fn pivot_create_refresh_and_json() {
        let mut wb = Workbook::new();
        let sh = wb.sheet_mut("Sheet1").unwrap();
        for (r, (g, v)) in [("지역", "매출"), ("서울", "10"), ("부산", "5"), ("서울", "2.5"), ("", "1")].iter().enumerate() {
            for (c, t) in [g, v].iter().enumerate() {
                if !t.is_empty() {
                    let val = crate::value::parse_input(t);
                    sh.put_value(CellCoord::new(r as u64, c as u32), t.to_string(), val);
                }
            }
        }
        let p = PivotTable {
            name: String::new(),
            names_as_titles: false,
            source_sheet: "Sheet1".into(),
            source: Area::new(at("A1"), at("B5")),
            output: Area::cell(at("A1")),
            group_col: 0,
            value_col: 1,
            op: PivotOp::Sum,
            caption: String::new(),
            more: PivotMore::default(),
        };
        wb.create_pivot("Pivot", p).unwrap();
        let v = |wb: &Workbook, a: &str| wb.value("Pivot", at(a)).display();
        assert_eq!((v(&wb, "A1"), v(&wb, "B1")), ("행 레이블".into(), "합계: 매출".into()));
        assert_eq!((v(&wb, "A2"), v(&wb, "B2")), ("서울".into(), "12.5".into()));
        assert_eq!((v(&wb, "A4"), v(&wb, "B4")), ("(비어 있음)".into(), "1".into()));
        assert_eq!((v(&wb, "A5"), v(&wb, "B5")), ("총합계".into(), "18.5".into()));
        // the source changes; refresh picks it up and the table survives a JSON round trip
        wb.sheet_mut("Sheet1").unwrap().put_value(at("B3"), "7".into(), Value::int(7));
        assert_eq!(wb.pivot_at("Pivot", at("B3")), Some(0));
        wb.refresh_pivot("Pivot", 0).unwrap();
        assert_eq!(v(&wb, "B5"), "20.5");
        let list = pivots(wb.sheet("Pivot").unwrap());
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].output, Area::new(at("A1"), at("B5")));
        assert!(wb.create_pivot("Pivot", list[0].clone()).is_err());
    }

    /// The book Excel 2016 was asked about; the expected cells and results are its own.
    fn sales() -> Workbook {
        let mut wb = Workbook::new();
        let rows = "지역,제품,분기,매출,수량;서울,사과,1,100,3;서울,배,1,50,2;부산,사과,1,70,1;서울,사과,2,120,4;부산,배,2,30,5;부산,사과,2,75,2;대구,감,1,11,1;서울,감,2,13,7";
        for (r, row) in rows.split(';').enumerate() {
            for (c, t) in row.split(',').enumerate() {
                wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
            }
        }
        wb
    }

    fn pivot(rows: &[u32], cols: &[u32], values: &[(u32, PivotOp)], more: PivotMore) -> PivotTable {
        let value = |v: &(u32, PivotOp)| PivotValue { col: v.0, op: v.1, caption: String::new() };
        PivotTable {
            name: "P".into(),
            source_sheet: "Sheet1".into(),
            source: Area::new(at("A1"), at("E9")),
            names_as_titles: false,
            output: Area::cell(at("A1")),
            group_col: rows[0],
            value_col: values[0].0,
            op: values[0].1,
            caption: String::new(),
            more: PivotMore { rows: rows[1..].to_vec(), cols: cols.to_vec(), values: values[1..].iter().map(value).collect(), ..more },
        }
    }

    fn text_of(wb: &Workbook, sheet: &str) -> Vec<String> {
        let sh = wb.sheet(sheet).unwrap();
        let (rows, cols) = sh.used_size();
        (0..rows).map(|r| (0..cols).map(|c| sh.value(CellCoord::new(r, c)).display()).collect::<Vec<_>>().join("|")).collect()
    }

    #[test]
    fn several_fields_are_laid_out_as_in_excel() {
        let mut wb = sales();
        let sum = (3, PivotOp::Sum);
        wb.create_pivot("압축", pivot(&[0, 1], &[2], &[sum], PivotMore::default())).unwrap();
        let expected = "합계: 매출|열 레이블||;행 레이블|1|2|총합계;대구|11||11;감|11||11;부산|70|105|175;배||30|30;사과|70|75|145;서울|150|133|283;감||13|13;배|50||50;사과|100|120|220;총합계|231|238|469";
        assert_eq!(text_of(&wb, "압축").join(";"), expected);
        assert_eq!(wb.sheet("압축").unwrap().look.style(at("A4")).unwrap().indent, 1);

        let tab = PivotMore { tabular: true, ..Default::default() };
        wb.create_pivot("표", pivot(&[0, 1], &[], &[sum, (4, PivotOp::Max)], tab.clone())).unwrap();
        let expected = "지역|제품|합계: 매출|최대: 수량;대구|감|11|1;대구 요약||11|1;부산|배|30|5;|사과|145|2;부산 요약||175|5;서울|감|13|7;|배|50|2;|사과|220|4;서울 요약||283|7;총합계||469|7";
        assert_eq!(text_of(&wb, "표").join(";"), expected);

        let more = PivotMore { pages: vec![(1, Some("사과".into()))], ..Default::default() };
        wb.create_pivot("필터", pivot(&[0], &[2], &[sum, (4, PivotOp::Count)], more)).unwrap();
        let expected = "제품|사과|||||;||||||;|열 레이블|||||;|1||2||전체 합계: 매출|전체 개수: 수량;행 레이블|합계: 매출|개수: 수량|합계: 매출|개수: 수량||;부산|70|1|75|1|145|2;서울|100|1|120|1|220|2;총합계|170|2|195|2|365|4";
        assert_eq!(text_of(&wb, "필터").join(";"), expected);

        let more = PivotMore { hidden: vec![(0, "대구".into())], no_subtotals: true, no_total_col: true, ..tab };
        wb.create_pivot("숨김", pivot(&[0, 1], &[2], &[sum], more)).unwrap();
        let expected = "합계: 매출||분기|;지역|제품|1|2;부산|배||30;|사과|70|75;서울|감||13;|배|50|;|사과|100|120;총합계||220|238";
        assert_eq!(text_of(&wb, "숨김").join(";"), expected);

        for (f, expected) in [
            (r#"=GETPIVOTDATA("매출",압축!$A$1)"#, "469"),
            (r#"=GETPIVOTDATA("합계: 매출",압축!$A$1)"#, "469"),
            (r#"=GETPIVOTDATA("매출",압축!$A$1,"지역","서울")"#, "283"),
            (r#"=GETPIVOTDATA("매출",압축!$B$6,"지역","서울","제품","사과")"#, "220"),
            (r#"=GETPIVOTDATA("매출",압축!$A$1,"제품","사과")"#, "#REF!"),
            (r#"=GETPIVOTDATA("매출",압축!$A$1,"제품","사과","지역","서울","분기",2)"#, "120"),
            (r#"=GETPIVOTDATA("매출",압축!$A$1,"분기",1)"#, "231"),
            (r#"=GETPIVOTDATA("매출",압축!$A$1,"분기","1")"#, "231"),
            (r#"=GETPIVOTDATA("매출",압축!$A$1,"지역","대구","분기",2)"#, "0"),
            (r#"=GETPIVOTDATA("매출",압축!$A$1,"지역","대구","제품","사과")"#, "#REF!"),
            (r#"=GETPIVOTDATA("매출",압축!$A$1,"지역","광주")"#, "#REF!"),
            (r#"=GETPIVOTDATA("수량",압축!$A$1)"#, "#REF!"),
            (r#"=GETPIVOTDATA("매출",Sheet1!$A$3)"#, "#REF!"),
            (r#"=GETPIVOTDATA("수량",표!$A$1,"지역","서울")"#, "7"),
            (r#"=GETPIVOTDATA("매출",표!$A$1,"지역","부산","제품","배")"#, "30"),
            (r#"=GETPIVOTDATA("매출",필터!$A$3)"#, "365"),
            (r#"=GETPIVOTDATA("수량",필터!$A$3,"분기",2)"#, "2"),
            (r#"=GETPIVOTDATA("매출",필터!$A$3,"제품","사과")"#, "365"),
            (r#"=GETPIVOTDATA("매출",필터!$A$3,"제품","배")"#, "#REF!"),
            (r#"=GETPIVOTDATA("매출",숨김!$A$1)"#, "#REF!"),
            (r#"=GETPIVOTDATA("매출",숨김!$A$1,"분기",2)"#, "238"),
            (r#"=GETPIVOTDATA("매출",숨김!$A$1,"지역","서울")"#, "#REF!"),
            (r#"=GETPIVOTDATA("매출",숨김!$A$1,"지역","서울","제품","배","분기",1)"#, "50"),
            (r#"=GETPIVOTDATA("매출",숨김!$A$1,"지역","서울","제품","배","분기",2)"#, "0"),
            (r#"=GETPIVOTDATA("매출",압축!$A$1,"지역"," 서울")"#, "#REF!"),
            (r#"=SUM(GETPIVOTDATA("매출",압축!$A$1,"지역",{"서울","부산"}))"#, "458"),
        ] {
            assert_eq!(wb.evaluate("Sheet1", f).unwrap().display(), expected, "{f}");
        }
        // whoever checks what a formula reads sees the source, not only the cell it names
        let reads = |wb: &Workbook, f: &str| wb.formula_footprint("압축", f).unwrap();
        assert!(reads(&wb, r#"=GETPIVOTDATA("매출",$A$1)"#).0.iter().any(|(s, c0, c1)| s == "Sheet1" && *c0 == 0 && *c1 >= 3));
        assert!(reads(&wb, r#"=GETPIVOTDATA("매출",OFFSET(A1,0,0))"#).1.iter().any(|c| c == "INDIRECT"));
        // nor does it tell what a column holds that was encrypted later
        let mut locked = wb.clone();
        locked.sheet_mut("Sheet1").unwrap().column_mut(3).encrypted = true;
        assert_eq!(locked.evaluate("Sheet1", r#"=GETPIVOTDATA("매출",압축!$A$1)"#).unwrap().display(), "#REF!");
        // the filter typed above the table counts at the next refresh, and formulas follow the source
        wb.set("필터", at("B1"), "(모두)").unwrap();
        wb.refresh_pivot("필터", 0).unwrap();
        wb.set("Sheet1", at("H1"), r#"=GETPIVOTDATA("매출",필터!$A$3)"#).unwrap();
        wb.recalc();
        assert_eq!((text_of(&wb, "필터").last().unwrap().clone(), wb.value_a1("Sheet1", "H1").display()), ("총합계|231|4|238|4|469|8".into(), "469".into()));
        wb.set("Sheet1", at("D2"), "101").unwrap();
        wb.recalc();
        assert_eq!(wb.value_a1("Sheet1", "H1").display(), "470");
        wb.set("필터", at("B1"), "포도").unwrap();
        assert!(wb.refresh_pivot("필터", 0).unwrap_err().contains("포도"));
        // moving the source moves every field
        wb.set("필터", at("B1"), "배").unwrap();
        wb.insert_cols("Sheet1", 1, 2).unwrap();
        wb.refresh_all_pivots();
        assert_eq!(text_of(&wb, "필터").last().unwrap(), "총합계|50|1|30|1|80|2");
        assert!(wb.delete_cols("Sheet1", 4, 1).is_err(), "a column field");
        // columns of the plain pivot are kept where older versions look
        let sh = wb.sheet("표").unwrap();
        assert_eq!(
            sh.extras.iter().filter(|(k, _)| k.starts_with("pivot")).map(|(k, v)| (k.as_str(), v == "[]")).collect::<Vec<_>>(),
            [("pivots", true), ("pivot_tables", false)]
        );
    }

    #[test]
    fn ways_of_summing_up() {
        let mut wb = sales();
        let ops = PivotOp::ALL.map(|o| (4, o));
        wb.create_pivot("P", pivot(&[0], &[], &ops, PivotMore::default())).unwrap();
        let shown = text_of(&wb, "P");
        let near: Vec<f64> = shown[3].split('|').skip(1).map(|x| x.parse().unwrap()).collect();
        // 3, 2, 4, 7 (서울)
        for (a, b) in near.iter().zip([16.0, 4.0, 4.0, 7.0, 2.0, 168.0, 4.0, 14f64.sqrt() / 3f64.sqrt(), 14f64.sqrt() / 2.0, 14.0 / 3.0, 3.5]) {
            assert!((a - b).abs() < 1e-9, "{near:?}");
        }
        assert!(shown[1].contains("#DIV/0!"), "one number has no sample deviation: {}", shown[1]);
        for o in PivotOp::ALL {
            assert_eq!((PivotOp::parse(o.label()), PivotOp::parse(o.excel_name())), (Some(o), Some(o)));
        }
    }

    #[test]
    fn macros_record_and_replay() {
        let mut wb = Workbook::new();
        let sh = wb.sheet_mut("Sheet1").unwrap();
        sh.put_value(at("A1"), "Total".into(), Value::text("Total"));
        sh.put_formula(at("B1"), "=SUM(B2:B3)");
        wb.record_macro("Sheet1", Area::new(at("A1"), at("B1")), "tot").unwrap();
        let edits = wb.macro_edits("Sheet1", "tot", at("D5")).unwrap();
        assert_eq!(edits, vec![(at("D5"), "Total".to_string()), (at("E5"), "=SUM(E6:E7)".to_string())]);
        assert_eq!(macros(wb.sheet("Sheet1").unwrap()).len(), 1);
        assert!(wb.macro_edits("Sheet1", "nope", at("A1")).is_err());
    }

    /// A sheet as a CSV file leaves it: titles in the names of the columns, records from row 1.
    fn csv_book(rows: &[&[&str]]) -> Workbook {
        let mut wb = Workbook::new();
        for (r, row) in rows.iter().enumerate() {
            for (c, t) in row.iter().enumerate().filter(|x| !x.1.is_empty()) {
                wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
            }
        }
        for (c, n) in ["지역", "매출"].iter().enumerate() {
            wb.sheet_mut("Sheet1").unwrap().column_mut(c as u32).name = n.to_string();
        }
        wb
    }

    fn over(area: &str, names_as_titles: bool, op: PivotOp) -> PivotTable {
        let (a, b) = area.split_once(':').unwrap();
        PivotTable {
            name: "P".into(),
            source_sheet: "Sheet1".into(),
            source: Area::new(at(a), at(b)),
            names_as_titles,
            output: Area::cell(at("A1")),
            group_col: 0,
            value_col: 1,
            op,
            caption: String::new(),
            more: PivotMore::default(),
        }
    }

    fn shown(wb: &Workbook) -> Vec<String> {
        let sh = wb.sheet("Pivot").unwrap();
        (0..sh.used_size().0).map(|r| format!("{}={}", sh.value(CellCoord::new(r, 0)).display(), sh.value(CellCoord::new(r, 1)).display())).collect()
    }

    #[test]
    fn titles_in_the_column_names_leave_the_first_row_a_record() {
        let mut wb = csv_book(&[&["부산", "5"], &["서울", "7"], &["서울", ""]]);
        wb.create_pivot("Pivot", over("A1:B3", true, PivotOp::Sum)).unwrap();
        assert_eq!(shown(&wb), ["행 레이블=합계: 매출", "부산=5", "서울=7", "총합계=12"]);

        // a row on top is a record too, and only the last record cannot go
        wb.insert_rows("Sheet1", 0, 1).unwrap();
        wb.set_a1("Sheet1", "A1", "대구").unwrap();
        wb.set_a1("Sheet1", "B1", "1").unwrap();
        wb.refresh_pivot("Pivot", 0).unwrap();
        assert_eq!(shown(&wb), ["행 레이블=합계: 매출", "대구=1", "부산=5", "서울=7", "총합계=13"]);
        wb.delete_rows("Sheet1", 0, 2).unwrap();
        wb.refresh_pivot("Pivot", 0).unwrap();
        assert_eq!(shown(&wb), ["행 레이블=합계: 매출", "서울=7", "총합계=7"]);
        assert!(wb.delete_rows("Sheet1", 0, 2).is_err());
        wb.delete_rows("Sheet1", 1, 1).unwrap();
        let p = &pivots(wb.sheet("Pivot").unwrap())[0];
        assert_eq!((p.names_as_titles, p.source), (true, Area::new(at("A1"), at("B1"))), "one record is enough");

        // the titles go into a row and back
        wb.insert_title_row("Sheet1").unwrap();
        let p = &pivots(wb.sheet("Pivot").unwrap())[0];
        assert_eq!((p.names_as_titles, p.source), (false, Area::new(at("A1"), at("B2"))));
        wb.delete_title_row("Sheet1").unwrap();
        let p = &pivots(wb.sheet("Pivot").unwrap())[0];
        assert_eq!((p.names_as_titles, p.source), (true, Area::new(at("A1"), at("B1"))));
    }

    #[test]
    fn a_title_row_keeps_a_record_below_it() {
        let mut wb = csv_book(&[&["지역", "매출"], &["서울", "3"], &["부산", "5"]]);
        wb.create_pivot("Pivot", over("A1:B3", false, PivotOp::Sum)).unwrap();
        assert!(wb.delete_rows("Sheet1", 0, 1).is_err(), "the titles");
        assert!(wb.delete_rows("Sheet1", 1, 2).is_err(), "every record");
        wb.delete_rows("Sheet1", 1, 1).unwrap();
        wb.refresh_pivot("Pivot", 0).unwrap();
        assert_eq!(shown(&wb), ["행 레이블=합계: 매출", "부산=5", "총합계=5"]);
    }

    #[test]
    fn what_older_versions_saved_over_column_names_is_marked() {
        use crate::present::AutoFilter;
        let old = |rows: &[&[&str]]| {
            let mut wb = csv_book(rows);
            wb.create_pivot("Pivot", over("A1:B3", false, PivotOp::Count)).unwrap();
            wb.sheet_mut("Sheet1").unwrap().look.filter = Some(AutoFilter { c1: 1, ..Default::default() });
            wb
        };
        let mut wb = old(&[&["부산", "5"], &["서울", "7"], &["서울", ""]]);
        assert_eq!(shown(&wb), ["행 레이블=개수: 5", "서울=1", "총합계=1"], "as 2.2 made it");
        assert_eq!(wb.adopt_column_titles(), ["P"]);
        assert!(wb.sheet("Sheet1").unwrap().look.filter.as_ref().unwrap().names_as_titles);
        assert_eq!(shown(&wb)[2], "총합계=1", "numbers change when the pivot is refreshed, not on opening");
        wb.refresh_pivot("Pivot", 0).unwrap();
        assert_eq!(shown(&wb), ["행 레이블=개수: 매출", "부산=1", "서울=1", "총합계=2"]);
        assert!(wb.adopt_column_titles().is_empty());

        // a title row stays one, whether it repeats the names or not
        for titles in [["지역", "매출"], ["Region", "Sales"]] {
            let mut wb = old(&[&titles, &["부산", "5"], &["서울", "7"]]);
            assert!(wb.adopt_column_titles().is_empty(), "{titles:?}");
            assert!(!wb.sheet("Sheet1").unwrap().look.filter.as_ref().unwrap().names_as_titles);
        }
    }
}
