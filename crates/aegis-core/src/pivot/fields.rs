//! Pivot tables with several row, column, filter and value fields, laid out as Excel does, and
//! the lookup behind `GETPIVOTDATA`.

use super::{Group, PivotOp, PivotTable};
use crate::json::Json;
use crate::present::{Area, CellStyle};
use crate::value::{CellCoord, ErrorCode, Value};
use crate::workbook::Workbook;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

pub(super) const ROW_LABELS: &str = "행 레이블";
const COLUMN_LABELS: &str = "열 레이블";
pub(super) const GRAND_TOTAL: &str = "총합계";
pub(super) const BLANK: &str = "(비어 있음)";
const ALL: &str = "(모두)";

/// A value field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PivotValue {
    pub col: u32,
    pub op: PivotOp,
    pub caption: String,
}

/// The order of the labels of a field where it is not that of `label_order`.
#[derive(Clone, Debug, PartialEq)]
pub enum PivotOrder {
    Ascending,
    Descending,
    /// as written, and labels that came later behind them
    Listed(Vec<String>),
    /// by the total of a value (its number among the values), within each outer label
    Value {
        falling: bool,
        measure: usize,
    },
}

/// What a pivot table has besides one row field and one value: empty for the plain ones.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PivotMore {
    /// row fields inside `group_col`
    pub rows: Vec<u32>,
    pub cols: Vec<u32>,
    /// filters above the table: a field and the only label counted (`None`: all)
    pub pages: Vec<(u32, Option<String>)>,
    /// values after the first
    pub values: Vec<PivotValue>,
    /// labels left out
    pub hidden: Vec<(u32, String)>,
    pub orders: Vec<(u32, PivotOrder)>,
    /// every row field in its own column (else one column with indented labels)
    pub tabular: bool,
    pub no_subtotals: bool,
    /// without the last row
    pub no_total_row: bool,
    /// without the last columns
    pub no_total_col: bool,
}

impl PivotTable {
    /// One row field and one value, as every version knows them.
    pub fn is_plain(&self) -> bool {
        self.more == PivotMore::default() && (self.op as i64) <= PivotOp::Average as i64
    }

    pub fn row_fields(&self) -> Vec<u32> {
        std::iter::once(self.group_col).chain(self.more.rows.iter().copied()).collect()
    }

    pub fn measures(&self) -> Vec<PivotValue> {
        std::iter::once(PivotValue { col: self.value_col, op: self.op, caption: self.caption.clone() }).chain(self.more.values.iter().cloned()).collect()
    }

    /// Every column of the source the table needs.
    pub fn fields(&self) -> Vec<u32> {
        self.clone().fields_mut().into_iter().map(|c| *c).collect()
    }

    pub fn fields_mut(&mut self) -> Vec<&mut u32> {
        let m = &mut self.more;
        let mut out = vec![&mut self.group_col, &mut self.value_col];
        out.extend(m.rows.iter_mut().chain(m.cols.iter_mut()));
        out.extend(m.pages.iter_mut().map(|p| &mut p.0));
        out.extend(m.values.iter_mut().map(|v| &mut v.col));
        out.extend(m.hidden.iter_mut().map(|h| &mut h.0));
        out.extend(m.orders.iter_mut().map(|o| &mut o.0));
        out
    }

    pub fn order_of(&self, col: u32) -> Option<&PivotOrder> {
        self.more.orders.iter().find(|o| o.0 == col).map(|o| &o.1)
    }

    /// Compares two labels of a field by the order of the field.
    pub fn sorter(&self, col: u32) -> impl Fn(&Value, &Value) -> Ordering {
        let order = self.order_of(col);
        let falling = order == Some(&PivotOrder::Descending);
        let places: HashMap<String, usize> = match order {
            Some(PivotOrder::Listed(l)) => l.iter().enumerate().rev().map(|(i, t)| (t.to_lowercase(), i)).collect(),
            _ => HashMap::new(),
        };
        move |a, b| {
            let usual = label_order(a, b);
            if falling && !a.is_empty() && !b.is_empty() {
                return usual.reverse();
            }
            if places.is_empty() {
                return usual;
            }
            let place = |v: &Value| places.get(&label_text(v).to_lowercase()).copied().unwrap_or(usize::MAX);
            place(a).cmp(&place(b)).then(usual)
        }
    }

    /// The table reading no further than the used rows of its sheet: a source of whole columns
    /// is as long as its records.
    pub fn within(mut self, used_rows: u64) -> PivotTable {
        self.source.r1 = self.source.r1.min(used_rows.saturating_sub(1)).max(self.first_row());
        self
    }

    /// Rows above the result that hold the filters (with the empty one below them).
    pub(super) fn page_rows(&self) -> u64 {
        match self.more.pages.len() as u64 {
            0 => 0,
            n => n + 1,
        }
    }
}

/// The further fields as saved beside those of a plain pivot table.
pub(super) fn to_json(m: &PivotMore, t: &mut Json) {
    let cols = |v: &[u32]| Json::Arr(v.iter().map(|c| Json::Int(*c as i64)).collect());
    t.set("rows", cols(&m.rows));
    t.set("cols", cols(&m.cols));
    let page = |(c, only): &(u32, Option<String>)| Json::Arr(vec![Json::Int(*c as i64), only.as_ref().map_or(Json::Null, Json::str)]);
    t.set("pages", Json::Arr(m.pages.iter().map(page).collect()));
    let value = |v: &PivotValue| Json::Arr(vec![Json::Int(v.col as i64), Json::Int(v.op as i64), Json::str(&v.caption)]);
    t.set("values", Json::Arr(m.values.iter().map(value).collect()));
    t.set("hidden", Json::Arr(m.hidden.iter().map(|(c, l)| Json::Arr(vec![Json::Int(*c as i64), Json::str(l)])).collect()));
    if !m.orders.is_empty() {
        let order = |(c, o): &(u32, PivotOrder)| {
            let how = match o {
                PivotOrder::Ascending => Json::str("ascending"),
                PivotOrder::Descending => Json::str("descending"),
                PivotOrder::Listed(l) => Json::Arr(l.iter().map(Json::str).collect()),
                PivotOrder::Value { falling, measure } => Json::Int(if *falling { -1 - *measure as i64 } else { *measure as i64 }),
            };
            Json::Arr(vec![Json::Int(*c as i64), how])
        };
        t.set("orders", Json::Arr(m.orders.iter().map(order).collect()));
    }
    for (k, on) in [("tabular", m.tabular), ("no_subtotals", m.no_subtotals), ("no_total_row", m.no_total_row), ("no_total_col", m.no_total_col)] {
        if on {
            t.set(k, Json::Bool(true));
        }
    }
}

pub(super) fn from_json(t: &Json) -> PivotMore {
    let list = |k: &str| t.get(k).and_then(Json::as_arr).unwrap_or(&[]).to_vec();
    let col = |v: &Json| v.as_i64().and_then(|c| u32::try_from(c).ok());
    let part = |v: &Json, i: usize| v.as_arr().and_then(|a| a.get(i)).cloned().unwrap_or(Json::Null);
    let flag = |k: &str| t.get(k).and_then(Json::as_bool).unwrap_or(false);
    PivotMore {
        rows: list("rows").iter().filter_map(col).collect(),
        cols: list("cols").iter().filter_map(col).collect(),
        pages: list("pages").iter().filter_map(|p| Some((col(&part(p, 0))?, part(p, 1).as_str().map(str::to_string)))).collect(),
        values: list("values")
            .iter()
            .filter_map(|v| {
                Some(PivotValue {
                    col: col(&part(v, 0))?,
                    op: PivotOp::from_i64(part(v, 1).as_i64()?)?,
                    caption: part(v, 2).as_str().unwrap_or_default().to_string(),
                })
            })
            .collect(),
        hidden: list("hidden").iter().filter_map(|h| Some((col(&part(h, 0))?, part(h, 1).as_str()?.to_string()))).collect(),
        orders: list("orders")
            .iter()
            .filter_map(|o| {
                let how = part(o, 1);
                let order = match how.as_str() {
                    Some("ascending") => PivotOrder::Ascending,
                    Some("descending") => PivotOrder::Descending,
                    _ if how.as_i64().is_some() => {
                        let n = how.as_i64()?;
                        PivotOrder::Value { falling: n < 0, measure: usize::try_from(if n < 0 { -1 - n } else { n }).ok()? }
                    }
                    _ => PivotOrder::Listed(how.as_arr()?.iter().filter_map(Json::as_str).map(str::to_string).collect()),
                };
                Some((col(&part(o, 0))?, order))
            })
            .collect(),
        tabular: flag("tabular"),
        no_subtotals: flag("no_subtotals"),
        no_total_row: flag("no_total_row"),
        no_total_col: flag("no_total_col"),
    }
}

/// What a label is told apart by.
pub(super) fn label_key(v: &Value) -> String {
    if v.is_numeric() {
        format!("n{}", v.display())
    } else {
        format!("{}{}", v.type_name(), v.storage_string())
    }
}

/// How a label is written in the table.
pub fn label_text(v: &Value) -> String {
    if v.is_empty() {
        BLANK.to_string()
    } else {
        v.display()
    }
}

fn same_label(a: &str, b: &str) -> bool {
    a == b || a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

/// Numbers and dates before text before the rest; empty labels last.
pub fn label_order(a: &Value, b: &Value) -> Ordering {
    let rank = |v: &Value| match v {
        Value::Empty => 4,
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        Value::Error(_) => 3,
        _ => 0,
    };
    rank(a).cmp(&rank(b)).then_with(|| match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) if rank(a) == 0 => x.total_cmp(&y),
        _ => a.display().to_lowercase().cmp(&b.display().to_lowercase()),
    })
}

/// The labels of the fields along one side, and the combinations the records have.
#[derive(Default)]
pub struct Side {
    pub fields: Vec<u32>,
    pub labels: Vec<Vec<Value>>,
    /// in the order shown
    pub keys: Vec<Vec<usize>>,
}

/// A row or column of the result.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// numbers of its labels, outermost first
    pub key: Vec<usize>,
    pub kind: LineKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Leaf,
    /// an outer label, above what belongs to it
    Head,
    /// an outer label, below what belongs to it
    Subtotal,
    Grand,
}

impl Side {
    /// The lines in order. `above`: outer labels stand on a line of their own above the inner ones.
    fn lines(&self, above: bool, subtotals: bool, grand: bool) -> Vec<Line> {
        let depth = self.fields.len();
        let mut out = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        let close = |open: &[usize], keep: usize, out: &mut Vec<Line>| {
            if !above && subtotals {
                (keep + 1..depth).rev().filter(|n| *n <= open.len()).for_each(|n| out.push(Line { key: open[..n].to_vec(), kind: LineKind::Subtotal }));
            }
        };
        for key in &self.keys {
            let same = open.iter().zip(key).take_while(|(a, b)| a == b).count();
            close(&open, same, &mut out);
            if above {
                (same + 1..depth).for_each(|n| out.push(Line { key: key[..n].to_vec(), kind: LineKind::Head }));
            }
            out.push(Line { key: key.clone(), kind: LineKind::Leaf });
            open.clone_from(key);
        }
        close(&open, 0, &mut out);
        if grand {
            out.push(Line { key: Vec::new(), kind: LineKind::Grand });
        }
        out
    }
}

/// A pivot table worked out.
pub struct Cube {
    pub rows: Side,
    pub cols: Side,
    /// (row key, column key) or beginnings of them -> one group per value
    cells: HashMap<(Vec<usize>, Vec<usize>), Vec<Group>>,
    measures: Vec<PivotValue>,
}

impl Cube {
    pub fn new(p: &PivotTable, cell: &dyn Fn(u64, u32) -> Value) -> Cube {
        let range = p.first_row()..=p.source.r1;
        let records: Vec<u64> = range.filter(|r| p.counts(*r, cell)).collect();
        let mut lookup: HashMap<u32, HashMap<String, usize>> = HashMap::new();
        let mut side = |fields: Vec<u32>| {
            let labels = fields
                .iter()
                .map(|&c| {
                    let mut seen: HashMap<String, Value> = HashMap::new();
                    for r in &records {
                        let v = cell(*r, c);
                        seen.entry(label_key(&v)).or_insert(v);
                    }
                    let mut list: Vec<(String, Value)> = seen.into_iter().collect();
                    let by = p.sorter(c);
                    list.sort_by(|a, b| by(&a.1, &b.1).then_with(|| a.0.cmp(&b.0)));
                    lookup.insert(c, list.iter().enumerate().map(|(i, (k, _))| (k.clone(), i)).collect());
                    list.into_iter().map(|x| x.1).collect()
                })
                .collect();
            Side { fields, labels, keys: Vec::new() }
        };
        let (mut rows, mut cols) = (side(p.row_fields()), side(p.more.cols.clone()));
        let measures = p.measures();
        let mut cells: HashMap<(Vec<usize>, Vec<usize>), Vec<Group>> = HashMap::new();
        let (mut row_keys, mut col_keys) = (BTreeSet::new(), BTreeSet::new());
        let key = |fields: &[u32], r: u64| fields.iter().map(|c| lookup[c].get(&label_key(&cell(r, *c))).copied().unwrap_or(0)).collect::<Vec<_>>();
        for r in records {
            let (a, b) = (key(&rows.fields, r), key(&cols.fields, r));
            let values: Vec<Value> = measures.iter().map(|m| cell(r, m.col)).collect();
            for i in 0..=a.len() {
                for j in 0..=b.len() {
                    let groups = cells.entry((a[..i].to_vec(), b[..j].to_vec())).or_insert_with(|| measures.iter().map(|_| Group::new(Value::Empty)).collect());
                    groups.iter_mut().zip(&values).for_each(|(g, v)| g.add(v));
                }
            }
            row_keys.insert(a);
            col_keys.insert(b);
        }
        rows.keys = row_keys.into_iter().collect();
        cols.keys = col_keys.into_iter().collect();
        let mut cube = Cube { rows, cols, cells, measures };
        for down in [true, false] {
            let side = if down { &cube.rows } else { &cube.cols };
            let by: Vec<Option<(bool, usize)>> = side
                .fields
                .iter()
                .map(|c| match p.order_of(*c) {
                    Some(PivotOrder::Value { falling, measure }) if *measure < cube.measures.len() => Some((*falling, *measure)),
                    _ => None,
                })
                .collect();
            if by.iter().all(Option::is_none) {
                continue;
            }
            let mut totals: HashMap<&[usize], Option<f64>> = HashMap::new();
            for key in &side.keys {
                for (i, (_, m)) in by.iter().enumerate().filter_map(|(i, b)| Some((i, (*b)?))) {
                    let part = &key[..=i];
                    totals.entry(part).or_insert_with(|| if down { cube.at(part, &[], m) } else { cube.at(&[], part, m) }.as_f64());
                }
            }
            let mut order: Vec<usize> = (0..side.keys.len()).collect();
            order.sort_by(|x, y| {
                let (a, b) = (&side.keys[*x], &side.keys[*y]);
                let Some(i) = a.iter().zip(b).position(|(m, n)| m != n) else { return Ordering::Equal };
                let usual = a[i].cmp(&b[i]);
                let Some((falling, _)) = by[i] else { return usual };
                match (totals[&a[..=i]], totals[&b[..=i]]) {
                    (Some(m), Some(n)) if falling => n.total_cmp(&m).then(usual),
                    (Some(m), Some(n)) => m.total_cmp(&n).then(usual),
                    // nothing to go by
                    (m, n) => n.is_some().cmp(&m.is_some()).then(usual),
                }
            });
            let keys = order.into_iter().map(|i| side.keys[i].clone()).collect();
            if down {
                cube.rows.keys = keys;
            } else {
                cube.cols.keys = keys;
            }
        }
        cube
    }

    /// The value at a crossing; empty where no record belongs.
    fn at(&self, row: &[usize], col: &[usize], measure: usize) -> Value {
        match self.cells.get(&(row.to_vec(), col.to_vec())) {
            Some(g) => g[measure].result(self.measures[measure].op),
            None => Value::Empty,
        }
    }

    pub fn row_lines(&self, p: &PivotTable) -> Vec<Line> {
        self.rows.lines(!p.more.tabular, !p.more.no_subtotals, !p.more.no_total_row)
    }

    pub fn col_lines(&self, p: &PivotTable) -> Vec<Line> {
        if self.cols.fields.is_empty() {
            return vec![Line { key: Vec::new(), kind: LineKind::Leaf }];
        }
        self.cols.lines(false, !p.more.no_subtotals, !p.more.no_total_col)
    }
}

/// The cells of a result, with the look of its label column.
pub(super) struct Grid {
    pub cells: Vec<Vec<Value>>,
    /// rows of titles
    pub titles: usize,
    /// for each row: how far its label stands in, and whether it is a total
    pub rows: Vec<(u8, bool)>,
}

pub(super) fn grid(p: &PivotTable, cube: &Cube, title: &dyn Fn(u32) -> String) -> Grid {
    let (n_rows, n_cols, n_values) = (cube.rows.fields.len(), cube.cols.fields.len(), cube.measures.len());
    let tabular = p.more.tabular;
    let beside = if tabular { n_rows } else { 1 };
    let cols = cube.col_lines(p);
    let width = beside + cols.len() * n_values;
    let text = |s: String| Value::text(s);
    let label = |side: &Side, level: usize, i: usize| side.labels[level][i].clone();
    let shown = |v: Value| if v.is_empty() { Value::text(BLANK) } else { v };
    let mut cells: Vec<Vec<Value>> = Vec::new();
    let mut line = vec![Value::Empty; width];
    let names: Vec<Value> = if tabular { cube.rows.fields.iter().map(|c| text(title(*c))).collect() } else { vec![text(ROW_LABELS.into())] };
    if n_cols > 0 {
        if n_values == 1 {
            line[0] = text(cube.measures[0].caption.clone());
        }
        line[beside.min(width - 1)] = text(if tabular { title(cube.cols.fields[0]) } else { COLUMN_LABELS.into() });
        cells.push(std::mem::replace(&mut line, vec![Value::Empty; width]));
        for level in 0..n_cols {
            for (i, c) in cols.iter().enumerate() {
                let x = beside + i * n_values;
                let before = i.checked_sub(1).map(|k| &cols[k]).filter(|b| b.kind == LineKind::Leaf);
                match c.kind {
                    LineKind::Grand if level == 0 => {
                        for (k, m) in cube.measures.iter().enumerate() {
                            line[x + k] = text(if n_values == 1 { GRAND_TOTAL.into() } else { format!("전체 {}", m.caption) });
                        }
                    }
                    LineKind::Subtotal if level + 1 == c.key.len() => {
                        let of = label_text(&label(&cube.cols, level, c.key[level]));
                        for (k, m) in cube.measures.iter().enumerate() {
                            line[x + k] = text(format!("{of} {}", if n_values == 1 { "요약" } else { &m.caption }));
                        }
                    }
                    LineKind::Leaf if before.is_none_or(|b| b.key[..=level] != c.key[..=level]) => line[x] = shown(label(&cube.cols, level, c.key[level])),
                    _ => {}
                }
            }
            if level + 1 == n_cols && n_values == 1 {
                line[..beside].clone_from_slice(&names);
            }
            cells.push(std::mem::replace(&mut line, vec![Value::Empty; width]));
        }
    }
    if n_cols == 0 || n_values > 1 {
        line[..beside].clone_from_slice(&names);
        for (i, _) in cols.iter().enumerate().filter(|(_, c)| n_cols == 0 || c.kind == LineKind::Leaf) {
            for (k, m) in cube.measures.iter().enumerate() {
                line[beside + i * n_values + k] = text(m.caption.clone());
            }
        }
        cells.push(std::mem::replace(&mut line, vec![Value::Empty; width]));
    }
    let titles = cells.len();
    let mut rows = vec![(0, true); titles];
    let mut before: Vec<usize> = Vec::new();
    for l in cube.row_lines(p) {
        let level = l.key.len().saturating_sub(1);
        match l.kind {
            LineKind::Grand => line[0] = text(GRAND_TOTAL.into()),
            LineKind::Subtotal => line[level] = text(format!("{} 요약", label_text(&label(&cube.rows, level, l.key[level])))),
            _ if !tabular => line[0] = shown(label(&cube.rows, level, l.key[level])),
            // an outer label stands beside the first of its inner ones
            _ => {
                for (k, i) in l.key.iter().enumerate() {
                    if before.get(..=k) != Some(&l.key[..=k]) {
                        line[k] = shown(label(&cube.rows, k, *i));
                    }
                }
            }
        }
        before.clone_from(&l.key);
        if l.kind != LineKind::Head || !p.more.no_subtotals {
            for (i, c) in cols.iter().enumerate() {
                for k in 0..n_values {
                    line[beside + i * n_values + k] = cube.at(&l.key, &c.key, k);
                }
            }
        }
        rows.push((if tabular { 0 } else { level.min(15) as u8 }, matches!(l.kind, LineKind::Grand | LineKind::Subtotal)));
        cells.push(std::mem::replace(&mut line, vec![Value::Empty; width]));
    }
    Grid { cells, titles, rows }
}

impl PivotTable {
    /// `GETPIVOTDATA`: the value of `field` (a source title or the name of a value) where the
    /// given fields have the given labels. What the table does not show is `#REF!`.
    pub fn lookup(&self, title: &dyn Fn(u32) -> String, cell: &dyn Fn(u64, u32) -> Value, field: &str, items: &[(String, Value)]) -> Result<Value, ErrorCode> {
        let gone = ErrorCode::Ref;
        let same = |a: &str, b: &str| same_label(a.trim(), b.trim());
        let measures = self.measures();
        let named = measures.iter().position(|m| same(&m.caption, field));
        let measure = named.or_else(|| measures.iter().position(|m| same(&title(m.col), field))).ok_or(gone)?;
        let is = |label: &Value, wanted: &Value| match wanted {
            Value::Text(t) => same_label(&label_text(label), t) || (label.is_empty() && matches!(t.as_str(), "(비어 있음)" | "(blank)")),
            _ => label_key(label) == label_key(wanted) || (label.as_f64().is_some() && label.as_f64() == wanted.as_f64()),
        };
        let (rows, cols) = (self.row_fields(), &self.more.cols);
        let mut wanted: HashMap<u32, &Value> = HashMap::new();
        for (name, item) in items {
            if let Some((_, only)) = self.more.pages.iter().find(|(c, _)| same(&title(*c), name)) {
                if !only.as_ref().is_some_and(|only| same_label(only, &item.display())) {
                    return Err(gone);
                }
                continue;
            }
            let c = rows.iter().chain(cols).find(|c| same(&title(**c), name)).ok_or(gone)?;
            if wanted.insert(*c, item).is_some_and(|old| old != item) {
                return Err(gone);
            }
        }
        // the labels of a side must lead from its outermost field to a line that is shown
        let shown = |fields: &[u32], total: bool| {
            let led = fields.iter().take_while(|c| wanted.contains_key(c)).count();
            let given = fields.iter().filter(|c| wanted.contains_key(c)).count();
            let on = match led {
                n if n == fields.len() => true,
                0 => total,
                _ => !self.more.no_subtotals,
            };
            on && given == led
        };
        if !shown(&rows, !self.more.no_total_row) || !shown(cols, !self.more.no_total_col) {
            return Err(gone);
        }
        let mut found = Group::new(Value::Empty);
        let (mut on_row, mut on_col) = (false, false);
        for r in self.first_row()..=self.source.r1 {
            if !self.counts(r, cell) {
                continue;
            }
            let fits = |fields: &[u32]| fields.iter().all(|c| wanted.get(c).is_none_or(|w| is(&cell(r, *c), w)));
            let (a, b) = (fits(&rows), fits(cols));
            on_row |= a;
            on_col |= b;
            if a && b {
                found.add(&cell(r, measures[measure].col));
            }
        }
        if !on_row || !on_col {
            return Err(gone);
        }
        // an empty crossing of a row and a column of the table
        Ok(if found.present == 0 { Value::int(0) } else { found.result(measures[measure].op) })
    }

    /// Whether the filters let a record into the table.
    fn counts(&self, row: u64, cell: &dyn Fn(u64, u32) -> Value) -> bool {
        let label = |c: u32| label_text(&cell(row, c));
        self.more.pages.iter().all(|(c, only)| only.as_ref().is_none_or(|o| same_label(&label(*c), o)))
            && self.more.hidden.iter().all(|(c, l)| !same_label(&label(*c), l))
    }
}

/// The fields of a new pivot table as a person writes them: titles or column letters, separated
/// by commas. A value may say how it is summed up (`평균: 매출`), a filter what is counted
/// (`제품=사과`).
#[derive(Clone, Copy, Debug, Default)]
pub struct PivotPlan<'a> {
    pub rows: &'a str,
    pub cols: &'a str,
    pub values: &'a str,
    pub filters: &'a str,
    pub tabular: bool,
}

impl Workbook {
    /// The pivot table a plan asks for, over `source` of `sheet` (titles in its first row, or in
    /// the names of the columns).
    pub fn plan_pivot(&self, sheet: &str, source: Area, plan: PivotPlan) -> Result<PivotTable, String> {
        let sh = self.sheet(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?;
        let names_as_titles = sh.titled_by_names(source.r0, source.c0, source.c1);
        let mut p = PivotTable {
            name: String::new(),
            source_sheet: sh.name.clone(),
            source,
            names_as_titles,
            output: Area::cell(CellCoord::new(0, 0)),
            group_col: 0,
            value_col: 0,
            op: PivotOp::Sum,
            caption: String::new(),
            more: PivotMore { tabular: plan.tabular, ..Default::default() },
        };
        let titles: Vec<String> = (source.c0..=source.c1).map(|c| self.pivot_title(&p, c)).collect();
        let column = |name: &str| -> Result<u32, String> {
            let name = name.trim();
            let named = titles.iter().position(|t| same_label(t.trim(), name)).map(|i| source.c0 + i as u32);
            let lettered = || CellCoord::from_a1(&format!("{name}1")).map(|c| c.col).filter(|c| (source.c0..=source.c1).contains(c));
            named.or_else(lettered).ok_or_else(|| format!("'{name}' is not a column of the table ({})", titles.join(", ")))
        };
        let parts = |s: &str| s.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect::<Vec<_>>();
        let columns = |s: &str| parts(s).iter().map(|n| column(n)).collect::<Result<Vec<u32>, String>>();
        let rows = columns(plan.rows)?;
        p.group_col = *rows.first().ok_or("Name at least one row field")?;
        p.more.rows = rows[1..].to_vec();
        p.more.cols = columns(plan.cols)?;
        let mut values = Vec::new();
        for v in parts(plan.values) {
            let split = v.split_once(':').and_then(|(a, b)| match (PivotOp::parse(a), PivotOp::parse(b)) {
                (Some(op), _) => Some((op, b.to_string())),
                (_, Some(op)) => Some((op, a.to_string())),
                _ => None,
            });
            let (op, col) = match split {
                Some((op, name)) => (op, column(&name)?),
                None => {
                    let col = column(&v)?;
                    let numbers = (p.first_row()..=source.r1.min(p.first_row() + 1000)).any(|r| sh.value(CellCoord::new(r, col)).is_numeric());
                    (if numbers { PivotOp::Sum } else { PivotOp::Count }, col)
                }
            };
            values.push(PivotValue { col, op, caption: String::new() });
        }
        let first = values.first().ok_or("Name at least one value field")?;
        (p.value_col, p.op) = (first.col, first.op);
        p.more.values = values[1..].to_vec();
        for f in parts(plan.filters) {
            let (name, only) = f.split_once('=').map_or((f.as_str(), None), |(a, b)| (a, Some(b.trim().to_string())));
            p.more.pages.push((column(name)?, only.filter(|o| !o.is_empty() && o != ALL)));
        }
        if p.more.rows.is_empty() {
            p.more.tabular = false;
        }
        self.check_pivot(&p)?;
        Ok(p)
    }

    /// Title of a source column as the pivot table names it.
    pub fn pivot_title(&self, p: &PivotTable, col: u32) -> String {
        match self.sheet(&p.source_sheet) {
            Some(s) if p.names_as_titles => s.column_title(col),
            Some(s) => s.value(CellCoord::new(p.source.r0, col)).display(),
            None => String::new(),
        }
    }

    /// Works out a pivot table from its source.
    pub fn pivot_cube(&self, p: &PivotTable) -> Result<Cube, String> {
        self.check_pivot(p)?;
        let src = self.sheet(&p.source_sheet).ok_or("pivot source sheet is missing")?;
        let p = &p.clone().within(src.used_size().0);
        for (c, only) in &p.more.pages {
            let Some(only) = only else { continue };
            if !(p.first_row()..=p.source.r1).any(|r| same_label(&label_text(&src.value(CellCoord::new(r, *c))), only)) {
                return Err(format!("Pivot filter '{}' has no '{only}'", self.pivot_title(p, *c)));
            }
        }
        Ok(Cube::new(p, &|r, c| src.value(CellCoord::new(r, c))))
    }

    /// Reads the filters a person typed above the table.
    pub(super) fn read_pages(&self, sheet: &str, p: &mut PivotTable) {
        let n = p.more.pages.len() as u64;
        let Some(first) = p.output.r0.checked_sub(n + 1).filter(|_| n > 0) else { return };
        for i in 0..n as usize {
            let at = |c: u32| self.value(sheet, CellCoord::new(first + i as u64, p.output.c0 + c));
            if at(0).display() != self.pivot_title(p, p.more.pages[i].0) {
                continue;
            }
            let v = at(1);
            let all = v.is_empty() || [ALL, "(All)"].contains(&v.display().as_str());
            p.more.pages[i].1 = (!all).then(|| v.display());
        }
    }

    /// Writes the filters above a new table.
    pub(super) fn write_pages(&mut self, sheet: &str, p: &PivotTable) {
        let cells: Vec<(String, String)> =
            p.more.pages.iter().map(|(c, only)| (self.pivot_title(p, *c), only.clone().unwrap_or_else(|| ALL.to_string()))).collect();
        let Some(sh) = self.sheet_mut(sheet) else { return };
        for (r, (a, b)) in cells.into_iter().enumerate() {
            for (c, t) in [a, b].into_iter().enumerate() {
                sh.put_value(CellCoord::new(r as u64, p.output.c0 + c as u32), t.clone(), Value::text(t));
            }
        }
    }

    /// Bold titles and totals, indented labels; the numbers keep the format of their column.
    pub(super) fn dress_pivot(&mut self, sheet: &str, old: &Area, next: &Area, titles: usize, rows: &[(u8, bool)], tabular: bool) {
        let Some(sh) = self.sheet_mut(sheet) else { return };
        let format = |c: u32| {
            let styled = sh.look.styles.in_area(Area::new(CellCoord::new(old.r0, c), CellCoord::new(old.r1, c)));
            styled.map(|(_, s)| &s.num_format).find(|f| !f.is_empty()).cloned().unwrap_or_default()
        };
        let mut formats: Vec<String> = (next.c0..=next.c1).map(format).collect();
        if let Some(any) = formats.iter().skip(1).find(|f| !f.is_empty()).cloned() {
            formats.iter_mut().skip(1).filter(|f| f.is_empty()).for_each(|f| f.clone_from(&any));
        }
        for r in old.r0..=old.r1 {
            for c in old.c0..=old.c1 {
                sh.look.styles.remove(CellCoord::new(r, c));
            }
        }
        for (i, (indent, total)) in rows.iter().enumerate() {
            for c in next.c0..=next.c1 {
                let first = c == next.c0;
                let st = CellStyle {
                    bold: *total,
                    fill_color: (i < titles).then_some(0xE2EFDA),
                    indent: if first && !tabular { *indent } else { 0 },
                    align: if first && *indent > 0 { crate::present::HAlign::Left } else { crate::present::HAlign::General },
                    num_format: if i < titles { String::new() } else { formats[(c - next.c0) as usize].clone() },
                    ..Default::default()
                };
                sh.look.styles.set(CellCoord::new(next.r0 + i as u64, c), st);
            }
        }
    }
}
