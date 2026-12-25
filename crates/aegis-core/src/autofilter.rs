//! The AutoFilter of a sheet: which rows it covers, which it hides, and the conditions as Excel
//! writes them (`filterColumn`).

use crate::date::IsoDate;
use crate::formula::functions::{criterion_operand, Criterion};
use crate::formula::rewrite::{shift_line, shift_span, Axis, LAST_COL, LAST_ROW};
use crate::json::Json;
use crate::keep::{from_file_text, to_file_text, Node};
use crate::present::{Area, Look};
use crate::table::Table;
use crate::value::{CellCoord, Value};
use crate::workbook::Sheet;
use std::collections::{BTreeMap, BTreeSet};

/// The second condition of a column.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FilterClause {
    pub criterion: String,
    /// true: both clauses must match (AND); false: either (OR)
    pub and: bool,
}

/// Conditions kept as Excel wrote them, by column. The rows they hide are `Look::hidden_rows`.
pub type Held = BTreeMap<u32, Node>;

/// AutoFilter over columns c0..=c1 with titles in `header_row`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AutoFilter {
    pub header_row: u64,
    /// The titles are the names of the columns, so no row holds them and row 0 is a record like
    /// any other (`header_row` stays 0, which is all that older versions read)
    pub names_as_titles: bool,
    pub c0: u32,
    pub c1: u32,
    /// The last record; None: all rows below the titles (files of versions to 2.5.1)
    pub last_row: Option<u64>,
    /// Something that is no record, such as a total, stands right below `last_row`; without it the
    /// filter takes in the rows typed there
    pub closed: bool,
    /// column -> COUNTIF criterion
    pub criteria: BTreeMap<u32, String>,
    pub second: BTreeMap<u32, FilterClause>,
    /// column -> displayed values to keep
    pub values: BTreeMap<u32, BTreeSet<String>>,
    /// column with `values` -> years, months, days or shorter periods to keep, as a date begins:
    /// `2026`, `2026-03`. `values` has the dates that were in them, for versions to 2.5.2
    pub periods: BTreeMap<u32, BTreeSet<String>>,
    /// Conditions this app does not work out (colours, the top ten), and those of a filter whose
    /// hidden rows are not the ones its conditions hide now
    pub held: Held,
}

/// What a column is filtered by.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Condition {
    pub criterion: String,
    pub second: Option<FilterClause>,
    pub values: Option<BTreeSet<String>>,
    pub periods: BTreeSet<String>,
}

impl Condition {
    /// Whether the list of the condition, if it has one, shows a value displayed as `text`.
    pub fn lists(&self, text: &str) -> bool {
        self.values.as_ref().is_none_or(|v| v.contains(text)) || in_periods(&self.periods, text)
    }

    /// Takes over the periods of `old` that a new choice from the values `all` leaves whole.
    pub fn keep_periods(&mut self, old: &Condition, all: &[String]) {
        let Some(chosen) = &self.values else { return };
        let whole = |p: &String| {
            let one = BTreeSet::from([p.clone()]);
            let mut dates = all.iter().filter(|v| in_periods(&one, v)).peekable();
            dates.peek().is_some() && dates.all(|v| chosen.contains(v))
        };
        self.periods = old.periods.iter().filter(|p| whole(p)).cloned().collect();
    }
}

const OPERATORS: [(&str, &str); 6] =
    [("<=", "lessThanOrEqual"), (">=", "greaterThanOrEqual"), ("<>", "notEqual"), ("<", "lessThan"), (">", "greaterThan"), ("=", "equal")];
const DATE_PARTS: [&str; 6] = ["year", "month", "day", "hour", "minute", "second"];
const CONDITIONS: [&str; 6] = ["filters", "customFilters", "top10", "dynamicFilter", "colorFilter", "iconFilter"];

impl AutoFilter {
    /// The first row the filter can hide.
    pub fn first_row(&self) -> u64 {
        self.header_row + u64::from(!self.names_as_titles)
    }

    /// The last row the filter can hide, on a sheet used down to `used`.
    pub fn end(&self, used: u64, value: &dyn Fn(CellCoord) -> Value) -> u64 {
        let Some(mut last) = self.last_row else { return used };
        while !self.closed && last < used && (self.c0..=self.c1).any(|c| !value(CellCoord::new(last + 1, c)).is_empty()) {
            last += 1;
        }
        last
    }

    /// Some column has a condition.
    pub fn is_active(&self) -> bool {
        !(self.criteria.is_empty() && self.values.is_empty() && self.second.is_empty() && self.held.is_empty())
    }

    pub fn filters(&self, col: u32) -> bool {
        self.criteria.contains_key(&col) || self.values.contains_key(&col) || self.held.contains_key(&col)
    }

    /// Whether the conditions (without the held ones) hide a row of the filter.
    fn hides_row(&self, row: u64, value: &dyn Fn(CellCoord) -> Value) -> bool {
        self.criteria.keys().chain(self.values.keys()).any(|&c| !self.keeps(c, &value(CellCoord::new(row, c))))
    }

    fn keeps(&self, col: u32, v: &Value) -> bool {
        if let Some(set) = self.values.get(&col) {
            return set.contains(&v.display()) || self.in_period(col, v);
        }
        let Some(c) = self.criteria.get(&col) else { return true };
        let first = Criterion::new(&Value::text(c)).matches(v);
        match self.second.get(&col) {
            Some(s) => {
                let second = Criterion::new(&Value::text(&s.criterion)).matches(v);
                if s.and {
                    first && second
                } else {
                    first || second
                }
            }
            None => first,
        }
    }

    fn in_period(&self, col: u32, v: &Value) -> bool {
        matches!(v, Value::Date(_)) && self.periods.get(&col).is_some_and(|p| in_periods(p, &v.display()))
    }

    /// Takes the condition off a column.
    pub fn clear(&mut self, col: u32) {
        self.criteria.remove(&col);
        self.second.remove(&col);
        self.values.remove(&col);
        self.periods.remove(&col);
        self.held.remove(&col);
    }

    pub fn clear_all(&mut self) {
        self.criteria.clear();
        self.second.clear();
        self.values.clear();
        self.periods.clear();
        self.held.clear();
    }

    /// Filters a column by `cond` in place of what it had.
    pub fn put(&mut self, col: u32, cond: Condition) {
        self.clear(col);
        self.criteria.insert(col, cond.criterion);
        self.second.extend(cond.second.map(|s| (col, s)));
        if cond.values.is_some() && !cond.periods.is_empty() {
            self.periods.insert(col, cond.periods);
        }
        self.values.extend(cond.values.map(|v| (col, v)));
    }

    /// Follows inserted or deleted rows or columns; false when the titles are gone.
    fn shift(&mut self, axis: Axis, at: u64, count: i64) -> bool {
        match axis {
            Axis::Rows => {
                if let Some(last) = self.last_row {
                    let n = count.unsigned_abs();
                    if count >= 0 {
                        // a row inserted above a total is one more record
                        if at <= last || (self.closed && at == last + 1) {
                            self.last_row = Some((last + n).min(LAST_ROW));
                        }
                    } else {
                        let gone = (at + n).min(last + 1).saturating_sub(at);
                        self.closed &= !(at <= last + 1 && at + n > last + 1);
                        self.last_row = last.checked_sub(gone);
                    }
                }
                // no row holds the titles: rows come and go below them
                if self.names_as_titles {
                    return true;
                }
                shift_line(self.header_row, at, count, LAST_ROW).map(|h| self.header_row = h).is_some()
            }
            Axis::Cols => {
                let Some((a, b)) = shift_span(u64::from(self.c0), u64::from(self.c1), at, count, u64::from(LAST_COL)) else { return false };
                shift_columns(&mut self.criteria, at, count);
                shift_columns(&mut self.second, at, count);
                shift_columns(&mut self.values, at, count);
                shift_columns(&mut self.periods, at, count);
                shift_columns(&mut self.held, at, count);
                (self.c0, self.c1) = (a as u32, b as u32);
                true
            }
        }
    }

    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        o.set("header_row", Json::Int(self.header_row as i64));
        if self.names_as_titles {
            o.set("names_as_titles", Json::Bool(true));
        }
        o.set("c0", Json::Int(i64::from(self.c0)));
        o.set("c1", Json::Int(i64::from(self.c1)));
        if let Some(r) = self.last_row {
            o.set("last_row", Json::Int(r as i64));
            if self.closed {
                o.set("closed", Json::Bool(true));
            }
        }
        let cols: BTreeSet<u32> = self.criteria.keys().chain(self.values.keys()).copied().collect();
        let crit = cols
            .iter()
            .map(|c| {
                let mut e = vec![Json::Int(i64::from(*c)), Json::str(self.criteria.get(c).cloned().unwrap_or_default())];
                if let Some(s) = self.second.get(c) {
                    e.push(Json::str(&s.criterion));
                    e.push(Json::Bool(s.and));
                }
                if let Some(vals) = self.values.get(c) {
                    e.push(Json::Arr(vals.iter().map(Json::str).collect()));
                }
                Json::Arr(e)
            })
            .collect();
        o.set("criteria", Json::Arr(crit));
        if !self.periods.is_empty() {
            let one = |(c, p): (&u32, &BTreeSet<String>)| Json::Arr(vec![Json::Int(i64::from(*c)), Json::Arr(p.iter().map(Json::str).collect())]);
            o.set("periods", Json::Arr(self.periods.iter().map(one).collect()));
        }
        if !self.held.is_empty() {
            o.set("held", held_json(&self.held));
        }
        o
    }

    pub fn from_json(v: &Json) -> AutoFilter {
        let num = |k: &str| v.get(k).and_then(Json::as_i64).unwrap_or(0).max(0);
        let on = |k: &str| v.get(k).and_then(Json::as_bool).unwrap_or(false);
        let mut f = AutoFilter {
            header_row: num("header_row") as u64,
            names_as_titles: on("names_as_titles"),
            c0: num("c0").min(i64::from(LAST_COL)) as u32,
            c1: num("c1").min(i64::from(LAST_COL)) as u32,
            last_row: v.get("last_row").and_then(Json::as_i64).map(|r| (r.max(0) as u64).min(LAST_ROW)),
            closed: on("closed"),
            held: held_from(v.get("held")),
            ..Default::default()
        };
        if f.c1 < f.c0 {
            std::mem::swap(&mut f.c0, &mut f.c1);
        }
        f.last_row = f.last_row.map(|r| r.max(f.header_row));
        for e in v.get("criteria").and_then(Json::as_arr).unwrap_or(&[]) {
            let a = e.as_arr().unwrap_or(&[]);
            let (Some(c), Some(t)) = (a.first().and_then(Json::as_i64), a.get(1).and_then(Json::as_str)) else { continue };
            let c = c.clamp(0, i64::from(LAST_COL)) as u32;
            if !t.is_empty() {
                f.criteria.insert(c, t.to_string());
            }
            if let (Some(s), Some(and)) = (a.get(2).and_then(Json::as_str), a.get(3).and_then(Json::as_bool)) {
                f.second.insert(c, FilterClause { criterion: s.to_string(), and });
            }
            if let Some(vals) = a.last().and_then(Json::as_arr).filter(|_| a.len() > 2) {
                f.values.insert(c, vals.iter().filter_map(Json::as_str).map(str::to_string).collect());
            }
        }
        for e in v.get("periods").and_then(Json::as_arr).unwrap_or(&[]) {
            let a = e.as_arr().unwrap_or(&[]);
            let (Some(c), Some(list)) = (a.first().and_then(Json::as_i64).and_then(|c| u32::try_from(c).ok()), a.get(1).and_then(Json::as_arr)) else {
                continue;
            };
            let list: BTreeSet<String> = list.iter().filter_map(Json::as_str).filter(|p| period_node(p).is_some()).map(str::to_string).collect();
            if f.values.contains_key(&c) && !list.is_empty() {
                f.periods.insert(c, list);
            }
        }
        f
    }
}

pub(crate) fn shift_columns<T>(map: &mut BTreeMap<u32, T>, at: u64, count: i64) {
    let new = |c: u32| shift_line(u64::from(c), at, count, u64::from(LAST_COL)).map(|c| c as u32);
    *map = std::mem::take(map).into_iter().filter_map(|(c, v)| Some((new(c)?, v))).collect();
}

pub(crate) fn held_json(held: &Held) -> Json {
    Json::Arr(held.iter().map(|(c, n)| Json::Arr(vec![Json::Int(i64::from(*c)), n.to_json()])).collect())
}

pub(crate) fn held_from(v: Option<&Json>) -> Held {
    let one = |e: &Json| {
        let a = e.as_arr()?;
        let col = a.first()?.as_i64().filter(|c| (0..=i64::from(LAST_COL)).contains(c))? as u32;
        Some((col, Node::from_json(a.get(1)?)?)).filter(|(_, n)| has_condition(n))
    };
    v.and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(one).collect()
}

/// Whether a `filterColumn` filters (it can also just hide the button of its title).
pub fn has_condition(node: &Node) -> bool {
    node.name == "filterColumn" && node.items.iter().any(|n| CONDITIONS.contains(&n.name.as_str()))
}

impl Look {
    /// Rows the AutoFilter hides, given a value lookup for a sheet used down to `last_row`.
    /// The rows of held conditions are `hidden_rows`.
    pub fn filtered_rows(&self, last_row: u64, value: &dyn Fn(CellCoord) -> Value) -> BTreeSet<u64> {
        match &self.filter {
            Some(f) if !(f.criteria.is_empty() && f.values.is_empty()) => {
                (f.first_row()..=f.end(last_row, value).min(last_row)).filter(|r| f.hides_row(*r, value)).collect()
            }
            _ => BTreeSet::new(),
        }
    }

    /// The records of the filters with a held condition, whose hidden rows that condition hides.
    pub fn held_spans(&self) -> Vec<(u64, u64)> {
        let own = self.filter.iter().filter(|f| !f.held.is_empty()).map(|f| (f.first_row(), f.last_row.unwrap_or(LAST_ROW)));
        own.chain(self.tables.iter().filter(|t| !t.held.is_empty()).map(|t| (t.body_top(), t.body_end()))).collect()
    }

    pub fn is_filtered(&self) -> bool {
        self.filter.as_ref().is_some_and(AutoFilter::is_active) || self.tables.iter().any(|t| !t.held.is_empty())
    }

    pub fn has_condition(&self, col: u32) -> bool {
        self.filter.as_ref().is_some_and(|f| f.filters(col)) || self.tables.iter().any(|t| t.held.contains_key(&col))
    }

    /// Changes the filters; the rows of held conditions come back when no such condition is left.
    pub fn change_filters<T>(&mut self, change: impl FnOnce(&mut Option<AutoFilter>, &mut Vec<Table>) -> T) -> T {
        let own = self.filter.as_ref().filter(|f| !f.held.is_empty()).map(|f| f.first_row()..=f.last_row.unwrap_or(LAST_ROW));
        let held: Vec<_> = self.tables.iter().filter(|t| !t.held.is_empty()).map(|t| (t.name.clone(), t.body_top()..=t.body_end())).collect();
        let out = change(&mut self.filter, &mut self.tables);
        if let Some(rows) = own.filter(|_| self.filter.as_ref().is_none_or(|f| f.held.is_empty())) {
            self.hidden_rows.retain(|r| !rows.contains(r));
        }
        for (name, rows) in held {
            if self.tables.iter().all(|t| t.name != name || t.held.is_empty()) {
                self.hidden_rows.retain(|r| !rows.contains(r));
            }
        }
        out
    }

    /// Shows all records again; the buttons stay.
    pub fn clear_filters(&mut self) {
        self.change_filters(|f, tables| {
            f.iter_mut().for_each(AutoFilter::clear_all);
            tables.iter_mut().for_each(|t| t.held.clear());
        });
    }

    /// Takes off the conditions of the columns `of` names.
    pub fn drop_conditions(&mut self, of: &dyn Fn(u32) -> bool) {
        self.change_filters(|f, tables| {
            for f in f.iter_mut() {
                (f.c0..=f.c1).filter(|c| of(*c)).for_each(|c| f.clear(c));
            }
            tables.iter_mut().for_each(|t| t.held.retain(|c, _| !of(*c)));
        });
    }

    /// Follows inserted or deleted lines; the rows and tables have moved already.
    pub(crate) fn shift_filter(&mut self, axis: Axis, at: u64, count: i64) {
        let Some(mut f) = self.filter.take() else { return };
        let held = !f.held.is_empty();
        let stays = f.shift(axis, at, count);
        if held && (!stays || f.held.is_empty()) {
            let rows = f.first_row()..=f.last_row.unwrap_or(LAST_ROW);
            self.hidden_rows.retain(|r| !rows.contains(r));
        }
        self.filter = stays.then_some(f);
    }
}

/// Where a date written `2026-03-05 14:30:00` ends as a year, a month... a second.
const PERIOD_ENDS: [usize; 6] = [4, 7, 10, 13, 16, 19];

/// Whether a displayed date is in one of `periods`. A day without a time is its midnight.
fn in_periods(periods: &BTreeSet<String>, date: &str) -> bool {
    let midnight = "0000-00-00 00:00:00";
    let full = || date.bytes().chain(midnight.bytes().skip(date.len()));
    let is_date = || date.len() >= 10 && IsoDate::parse(date).is_some();
    !periods.is_empty() && is_date() && periods.iter().any(|p| full().take(p.len()).eq(p.bytes()))
}

/// The period of a `dateGroupItem`.
fn period(g: &Node) -> Option<String> {
    let depth = DATE_PARTS.iter().position(|p| g.attr("dateTimeGrouping") == Some(p))?;
    let mut out = String::new();
    for (i, name) in DATE_PARTS.iter().enumerate().take(depth + 1) {
        let n = g.attr(name)?.parse::<u16>().ok()?;
        out.push_str(&match i {
            0 => format!("{n:04}"),
            _ => format!("{}{n:02}", ["-", "-", " ", ":", ":"][i - 1]),
        });
    }
    (out.len() == PERIOD_ENDS[depth]).then_some(out)
}

/// The `dateGroupItem` of a period; None for a text that is none.
fn period_node(p: &str) -> Option<Node> {
    let depth = PERIOD_ENDS.iter().position(|e| *e == p.len())?;
    let parts: Vec<String> = p.split(['-', ' ', ':']).map(|n| n.parse::<u16>().map(|n| n.to_string())).collect::<Result<_, _>>().ok()?;
    let mut attrs: Vec<(&str, &str)> = DATE_PARTS.into_iter().zip(parts.iter().map(String::as_str)).collect();
    attrs.push(("dateTimeGrouping", DATE_PARTS[depth]));
    let node = leaf("dateGroupItem", &attrs);
    (period(&node).as_deref() == Some(p)).then_some(node)
}

fn day_node(d: IsoDate) -> Option<Node> {
    let day = Value::Date(d).display();
    period_node(&if day.len() == PERIOD_ENDS[4] { format!("{day}:00") } else { day })
}

fn leaf(name: &str, attrs: &[(&str, &str)]) -> Node {
    Node { name: name.into(), attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..Default::default() }
}

fn is_blank(v: &Value) -> bool {
    v.is_empty() || matches!(v, Value::Text(t) if t.is_empty())
}

impl Sheet {
    /// The last row the filter covers now.
    pub fn filter_end(&self, f: &AutoFilter) -> u64 {
        let used = if f.last_row.is_some() { LAST_ROW } else { self.used_size().0.max(1) - 1 };
        f.end(used, &|at| self.value(at)).max(f.header_row)
    }

    /// The records of the filter, without empty rows below everything on the sheet.
    fn records(&self, f: &AutoFilter) -> std::ops::RangeInclusive<u64> {
        f.first_row()..=self.filter_end(f).min(self.used_size().0.max(1) - 1)
    }

    /// The rows the conditions of `f` hide, without those of held ones.
    pub fn rows_filtered_by(&self, f: &AutoFilter) -> BTreeSet<u64> {
        let rows = self.records(f);
        self.filtered_between(f, *rows.start(), *rows.end())
    }

    fn filtered_between(&self, f: &AutoFilter, r0: u64, r1: u64) -> BTreeSet<u64> {
        if f.criteria.is_empty() && f.values.is_empty() {
            return BTreeSet::new();
        }
        // a formula per row may ask for its own row only: the size of the sheet is not looked up
        let value = |at: CellCoord| self.value(at);
        (r0.max(f.first_row())..=f.end(r1, &value).min(r1)).filter(|r| f.hides_row(*r, &value)).collect()
    }

    /// The results of formulas that make the AutoFilter hide their row. Totals over the shown rows
    /// are right once these are the same before and after a calculation.
    pub(crate) fn formulas_filtered(&self) -> Vec<CellCoord> {
        let Some(f) = self.look.filter.as_ref().filter(|f| !(f.criteria.is_empty() && f.values.is_empty())) else { return Vec::new() };
        let rows = self.records(f);
        let formulas = self.cells.iter().filter(|(_, c)| c.formula.is_some()).map(|(at, _)| at).chain(self.ghosts.keys());
        let mut out: Vec<CellCoord> = formulas.filter(|at| rows.contains(&at.row) && !f.keeps(at.col, &self.value(**at))).copied().collect();
        out.sort_unstable();
        out
    }

    /// Rows from `r0` to `r1` that a filter hides, or with `manual` also a person. While some filter
    /// of a sheet has a condition Excel counts all its hidden rows as filtered.
    pub fn rows_hidden(&self, r0: u64, r1: u64, manual: bool) -> BTreeSet<u64> {
        if r0 > r1 || !(manual || self.look.is_filtered()) {
            return BTreeSet::new();
        }
        let mut out: BTreeSet<u64> = self.look.hidden_rows.range(r0..=r1).copied().collect();
        if let Some(f) = &self.look.filter {
            out.extend(self.filtered_between(f, r0, r1));
        }
        out
    }

    /// The rows the filters hide on the screen; a row a person hid is not one of them.
    pub fn filtered_rows(&self) -> BTreeSet<u64> {
        let mut out = BTreeSet::new();
        if let Some(f) = self.look.filter.as_ref().filter(|f| f.is_active()) {
            out.extend(self.rows_filtered_by(f));
        }
        for (a, b) in self.look.held_spans().into_iter().filter(|(a, b)| a <= b) {
            out.extend(self.look.hidden_rows.range(a..=b));
        }
        out
    }

    /// The text Excel's list of a filter has for a cell.
    fn listed(&self, at: CellCoord, v: &Value) -> String {
        self.look.style(at).map_or_else(|| v.display(), |st| st.display(v))
    }

    /// The condition of a `filterColumn` for the rows `rows`; None when this app does not have it.
    fn read_condition(&self, col: u32, rows: std::ops::RangeInclusive<u64>, node: &Node) -> Option<Condition> {
        let mut parts = node.items.iter().filter(|n| CONDITIONS.contains(&n.name.as_str()));
        let (Some(part), None) = (parts.next(), parts.next()) else { return None };
        let on = |n: &Node, k: &str| matches!(n.attr(k), Some("1" | "true"));
        match part.name.as_str() {
            "filters" => {
                let texts = part.items.iter().filter(|n| n.name == "filter").map(|n| from_file_text(n.attr("val").unwrap_or("")));
                let mut unseen: BTreeMap<String, String> = texts.map(|t| (t.to_lowercase(), t)).collect();
                let wanted: BTreeSet<String> = unseen.keys().cloned().collect();
                let periods = part.items.iter().filter(|n| n.name == "dateGroupItem").map(period).collect::<Option<BTreeSet<String>>>()?;
                let mut values = BTreeSet::new();
                if on(part, "blank") {
                    values.insert(String::new());
                }
                for r in rows {
                    let at = CellCoord::new(r, col);
                    let v = self.value(at);
                    if is_blank(&v) {
                        continue;
                    }
                    let text = self.listed(at, &v).to_lowercase();
                    let listed = wanted.contains(&text);
                    unseen.remove(&text);
                    let shown = v.display();
                    if listed || (matches!(v, Value::Date(_)) && in_periods(&periods, &shown)) {
                        values.insert(shown);
                    }
                }
                values.extend(unseen.into_values());
                Some(Condition { values: Some(values), periods, ..Default::default() })
            }
            "customFilters" => {
                let clause = |n: &Node| {
                    let name = n.attr("operator").unwrap_or("equal");
                    let op = OPERATORS.iter().find(|o| o.1 == name)?.0;
                    let val = from_file_text(n.attr("val").unwrap_or(""));
                    let val = if val == " " { "" } else { &val };
                    // `|` separates alternatives in a criterion
                    if val.contains('|') {
                        return None;
                    }
                    let plain = op == "=" && !val.is_empty() && !OPERATORS.iter().any(|o| val.starts_with(o.0));
                    Some(if plain { val.to_string() } else { format!("{op}{val}") })
                };
                let list = part.items.iter().map(clause).collect::<Option<Vec<_>>>()?;
                match &list[..] {
                    [one] => Some(Condition { criterion: one.clone(), ..Default::default() }),
                    [one, two] => {
                        let second = FilterClause { criterion: two.clone(), and: on(part, "and") };
                        Some(Condition { criterion: one.clone(), second: Some(second), ..Default::default() })
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The conditions of held columns that this app has a form for, except that of `but`.
    pub fn held_conditions(&self, but: u32) -> Vec<(u32, Condition)> {
        let Some(f) = &self.look.filter else { return Vec::new() };
        let rows = self.records(f);
        f.held.iter().filter(|(c, _)| **c != but).filter_map(|(c, n)| Some((*c, self.read_condition(*c, rows.clone(), n)?))).collect()
    }

    /// What the AutoFilter has for a column, also when it is held.
    pub fn condition(&self, col: u32) -> Option<Condition> {
        let f = self.look.filter.as_ref()?;
        if let Some(n) = f.held.get(&col) {
            return self.read_condition(col, self.records(f), n);
        }
        f.filters(col).then(|| Condition {
            criterion: f.criteria.get(&col).cloned().unwrap_or_default(),
            second: f.second.get(&col).cloned(),
            values: f.values.get(&col).cloned(),
            periods: f.periods.get(&col).cloned().unwrap_or_default(),
        })
    }

    /// Takes over the filter of a file: its range, the conditions of its columns, and
    /// `hidden_rows`, the rows the file hides. When the conditions hide just those rows they are
    /// worked out from here on; otherwise the file's rows stay hidden, so that totals over the
    /// shown rows do not change.
    pub fn take_filter(&mut self, area: Area, closed: bool, columns: Held) {
        let mut f = AutoFilter { header_row: area.r0, c0: area.c0, c1: area.c1, last_row: Some(area.r1), closed, ..Default::default() };
        let rows = area.r0 + 1..=area.r1.min(self.used_size().0.max(1) - 1);
        let all = columns.clone();
        for (c, node) in columns {
            match self.read_condition(c, rows.clone(), &node) {
                Some(cond) => f.put(c, cond),
                None => {
                    f.held.insert(c, node);
                }
            }
        }
        if !all.is_empty() {
            let hidden: BTreeSet<u64> = self.look.hidden_rows.iter().filter(|r| (area.r0 + 1..=area.r1).contains(r)).copied().collect();
            let mine: BTreeSet<u64> = rows.filter(|r| f.hides_row(*r, &|at| self.value(at))).collect();
            if mine == hidden || (!f.held.is_empty() && mine.is_subset(&hidden)) {
                self.look.hidden_rows.retain(|r| !mine.contains(r));
            } else {
                f.clear_all();
                f.held = all;
            }
        }
        self.look.filter = Some(f);
    }

    /// The conditions of `f` as `filterColumn` elements, with `colId` counted from column `base`.
    pub fn filter_nodes(&self, f: &AutoFilter, base: u32) -> Vec<Node> {
        let cols: BTreeSet<u32> = f.criteria.keys().chain(f.values.keys()).chain(f.held.keys()).copied().filter(|c| *c >= base).collect();
        cols.into_iter()
            .map(|c| {
                let id = (c - base).to_string();
                match f.held.get(&c) {
                    Some(n) => held_node(n, c, base),
                    None => Node { items: vec![self.condition_node(f, c)], ..leaf("filterColumn", &[("colId", &id)]) },
                }
            })
            .collect()
    }

    fn condition_node(&self, f: &AutoFilter, col: u32) -> Node {
        let first = f.criteria.get(&col).map_or("", String::as_str);
        let second = f.second.get(&col);
        if !f.values.contains_key(&col) {
            let alternatives: Vec<&str> = first.split('|').collect();
            // Excel has empty cells in lists only
            let empty = |c: &str| c == "=";
            let clauses = match (&alternatives[..], second) {
                (list, None) if list.len() <= 2 => list.iter().map(|c| self.custom(c)).collect(),
                ([one], Some(s)) if !empty(one) && !empty(&s.criterion) => Some(vec![self.custom_always(one), self.custom_always(&s.criterion)]),
                _ => None,
            };
            if let Some(items) = clauses {
                let and = items.len() == 2 && second.is_some_and(|s| s.and);
                return Node { items, ..leaf("customFilters", if and { &[("and", "1")] } else { &[] }) };
            }
        }
        // a list of what is shown
        let mut texts: BTreeSet<String> = BTreeSet::new();
        let mut days: BTreeSet<IsoDate> = BTreeSet::new();
        let mut blank = false;
        let mut left = f.values.get(&col).cloned().unwrap_or_default();
        for r in self.records(f) {
            let at = CellCoord::new(r, col);
            let v = self.value(at);
            if !f.keeps(col, &v) {
                continue;
            }
            left.remove(&v.display());
            match v {
                _ if is_blank(&v) => blank = true,
                _ if f.in_period(col, &v) => {}
                Value::Date(d) => {
                    days.insert(d);
                }
                _ => {
                    texts.insert(self.listed(at, &v));
                }
            }
        }
        blank |= left.remove("");
        let periods = f.periods.get(&col).cloned().unwrap_or_default();
        // dates the periods had when they were read
        left.retain(|t| !in_periods(&periods, t));
        texts.extend(left);
        if texts.is_empty() && days.is_empty() && periods.is_empty() && !blank {
            texts.insert(first.trim_start_matches('=').to_string());
        }
        let mut items: Vec<Node> = texts.iter().map(|t| leaf("filter", &[("val", &to_file_text(t, true))])).collect();
        items.extend(periods.iter().filter_map(|p| period_node(p)));
        items.extend(days.into_iter().filter_map(day_node));
        Node { items, ..leaf("filters", if blank { &[("blank", "1")] } else { &[] }) }
    }

    /// A criterion as a `customFilter`; None when Excel has a list of values for it.
    fn custom(&self, criterion: &str) -> Option<Node> {
        let op = OPERATORS.iter().find(|o| criterion.starts_with(o.0));
        let rest = op.map_or(criterion, |o| &criterion[o.0.len()..]);
        let equal = op.is_none_or(|o| o.0 == "=");
        (!equal || rest.contains(['*', '?'])).then(|| self.custom_always(criterion))
    }

    fn custom_always(&self, criterion: &str) -> Node {
        let op = OPERATORS.iter().find(|o| criterion.starts_with(o.0));
        let rest = op.map_or(criterion, |o| &criterion[o.0.len()..]);
        let sized = op.is_some_and(|o| !matches!(o.0, "=" | "<>"));
        let val = match if sized { criterion_operand(rest) } else { crate::value::parse_input(rest) } {
            v @ (Value::Int(..) | Value::Double(..) | Value::Decimal(..) | Value::Date(_)) => {
                v.as_f64().map_or(rest.to_string(), crate::value::format_roundtrip)
            }
            _ if rest.is_empty() => " ".to_string(),
            _ => rest.to_string(),
        };
        let val = to_file_text(&val, true);
        match op.filter(|o| o.0 != "=") {
            Some(o) => leaf("customFilter", &[("operator", o.1), ("val", &val)]),
            None => leaf("customFilter", &[("val", &val)]),
        }
    }
}

/// A held `filterColumn` of column `col`, with `colId` counted from column `base`.
pub fn held_node(node: &Node, col: u32, base: u32) -> Node {
    let mut n = node.clone();
    n.attrs.retain(|(k, _)| k != "colId");
    n.attrs.insert(0, ("colId".into(), (col - base).to_string()));
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbook::Workbook;

    fn at(a: &str) -> CellCoord {
        CellCoord::from_a1(a).unwrap()
    }

    fn column(id: &str, inside: Node) -> Node {
        Node { items: vec![inside], ..leaf("filterColumn", &[("colId", id)]) }
    }

    fn listed(values: &[&str]) -> Node {
        Node { items: values.iter().map(|v| leaf("filter", &[("val", v)])).collect(), ..leaf("filters", &[]) }
    }

    /// Titles, five records, an empty row and a total.
    fn ledger() -> Workbook {
        let mut wb = Workbook::new();
        let mut put = |a: &str, v: &str| wb.set("Sheet1", at(a), v).unwrap();
        for (a, v) in [("A1", "부서"), ("B1", "금액"), ("A8", "합계"), ("B8", "=SUM(B2:B6)"), ("D1", "=SUBTOTAL(9,B2:B6)")] {
            put(a, v);
        }
        for (i, (dept, day)) in
            [("관리", "2026-01-05"), ("영업", "2026-03-10"), ("관리", "2026-03-15"), ("영업", "2026-04-01"), ("총무", "")].iter().enumerate()
        {
            put(&format!("A{}", i + 2), dept);
            put(&format!("B{}", i + 2), &((i + 1) * 100).to_string());
            put(&format!("C{}", i + 2), day);
        }
        wb
    }

    fn take(wb: &mut Workbook, hidden: &[u64], columns: Vec<(u32, Node)>) {
        let sh = wb.sheet_mut("Sheet1").unwrap();
        sh.look.hidden_rows = hidden.iter().copied().collect();
        sh.take_filter(Area::new(at("A1"), at("C6")), false, columns.into_iter().collect());
        wb.recalc();
    }

    fn shown_total(wb: &Workbook) -> String {
        wb.sheet("Sheet1").unwrap().value(at("D1")).display()
    }

    #[test]
    fn conditions_of_a_file_are_worked_out() {
        let mut wb = ledger();
        take(&mut wb, &[1, 3, 5], vec![(0, column("0", listed(&["영업"])))]);
        let sh = wb.sheet("Sheet1").unwrap();
        assert!(sh.look.hidden_rows.is_empty() && sh.look.filter.as_ref().unwrap().held.is_empty());
        assert_eq!(sh.filtered_rows(), [1, 3, 5].into(), "the total is not a record");
        assert_eq!(shown_total(&wb), "600");
        let march = Node { items: vec![leaf("dateGroupItem", &[("year", "2026"), ("month", "3"), ("dateTimeGrouping", "month")])], ..leaf("filters", &[]) };
        take(&mut wb, &[1, 4, 5], vec![(2, column("2", march.clone()))]);
        assert_eq!(wb.sheet("Sheet1").unwrap().condition(2).unwrap().values, Some(["2026-03-10".to_string(), "2026-03-15".to_string()].into()));
        let f = wb.sheet("Sheet1").unwrap().look.filter.clone().unwrap();
        let saved = AutoFilter::from_json(&f.to_json());
        assert_eq!((saved.values, saved.periods), (f.values.clone(), f.periods.clone()));
        assert_eq!(wb.sheet("Sheet1").unwrap().filter_nodes(&f, 0), vec![column("2", march)], "the month, not its days");
        // a record that comes into the month later, one that leaves it
        wb.set("Sheet1", at("C2"), "2026-03-02").unwrap();
        wb.set("Sheet1", at("C3"), "2026-05-10").unwrap();
        wb.recalc();
        assert_eq!(wb.sheet("Sheet1").unwrap().filtered_rows(), [2, 4, 5].into());
        assert_eq!(wb.sheet("Sheet1").unwrap().filter_nodes(&f, 0).len(), 1);
        let over = Node { items: vec![leaf("customFilter", &[("operator", "greaterThan"), ("val", "300")])], ..leaf("customFilters", &[]) };
        take(&mut wb, &[1, 2, 3], vec![(1, column("1", over.clone()))]);
        let sh = wb.sheet("Sheet1").unwrap();
        assert_eq!(sh.condition(1).unwrap().criterion, ">300");
        assert_eq!(sh.filter_nodes(sh.look.filter.as_ref().unwrap(), 0), vec![column("1", over)]);
    }

    #[test]
    fn periods_of_every_length() {
        let has = |p: &str, d: &str| in_periods(&[p.to_string()].into(), d);
        assert!(has("2026", "2026-12-31 23:59") && !has("2026", "2027-01-01") && has("2026-03", "2026-03-31"));
        assert!(has("2026-03-05", "2026-03-05 14:30") && !has("2026-03-05", "2026-03-06"));
        assert!(has("2026-03-05 14", "2026-03-05 14:30") && has("2026-03-05 00", "2026-03-05") && !has("2026-03-05 01", "2026-03-05"));
        assert!(has("2026-03-05 14:30", "2026-03-05 14:30:59") && has("2026-03-05 14:30:00", "2026-03-05 14:30"));
        assert!(!has("2026", "2026") && !has("2026", "2026년") && !has("2026", "2026000000"));
        for p in ["2026", "2026-03", "2026-03-05", "2026-03-05 14", "2026-03-05 14:30", "2026-03-05 14:30:07"] {
            assert_eq!(period_node(p).and_then(|n| period(&n)).as_deref(), Some(p));
        }
        for p in ["", "26", "2026-3-", "2026/03", "abcd", "+026", "2026-03-5 "] {
            assert!(period_node(p).is_none(), "{p}");
        }
    }

    #[test]
    fn a_number_may_be_written_with_commas() {
        let keeps = |c: &str, v: Value| {
            let mut f = AutoFilter::default();
            f.criteria.insert(0, c.into());
            f.keeps(0, &v)
        };
        let (n, t) = (Value::int(1500), Value::text("1,500"));
        assert!(keeps("1,500", n.clone()) && keeps("=1,500", n.clone()) && keeps("1,500", t.clone()) && keeps("₩1,500", n.clone()));
        assert!(!keeps("1,500", Value::int(1501)) && !keeps("<>1,500", n.clone()) && keeps("<>1,500", Value::int(1)) && keeps("<>1,500", t));
        // as Excel: what is stored as text is no number that could be "not 1500"
        assert!(keeps("1500", Value::text("1500")) && keeps("<>1500", Value::text("1500")) && !keeps("<>15%", Value::num(0.15)));
        let day = crate::value::parse_input("2026-01-02");
        assert!(keeps("2026/1/2", day.clone()) && !keeps("<>2026/1/2", day) && keeps("2026/1/2", Value::text("2026/1/2")));
        assert!(["1-2", "00123", "TRUE", "12:00"].into_iter().all(|t| keeps(t, Value::text(t)) && keeps(&format!("<>{t}"), Value::text(t))));
        assert!(keeps("TRUE", Value::Bool(true)) && !keeps("<>TRUE", Value::Bool(true)) && !keeps("<>가-1", Value::text("가-1")));
        assert!(!keeps("1,50", n) && keeps("1/1", Value::text("1/1")) && keeps("00123", Value::text("00123")));
    }

    #[test]
    fn a_new_choice_keeps_whole_periods() {
        let old = Condition { values: Some(BTreeSet::new()), periods: ["2026-03".to_string(), "2026-04".to_string()].into(), ..Default::default() };
        let all = ["2026-03-01", "2026-03-02", "2026-04-01", "2026-04-02"].map(String::from);
        let mut new = Condition { values: Some(all[..3].iter().cloned().collect()), ..Default::default() };
        new.keep_periods(&old, &all);
        assert_eq!(new.periods, ["2026-03".to_string()].into());
        assert!(new.lists("2026-03-20") && new.lists("2026-04-01") && !new.lists("2026-04-02"));
    }

    #[test]
    fn texts_with_line_breaks_are_listed() {
        let mut wb = ledger();
        wb.set("Sheet1", at("A3"), "영업\n1팀").unwrap();
        wb.set("Sheet1", at("A4"), "t_x0041_").unwrap();
        let list = column("0", listed(&["t_x005f_x0041_", "영업_x000a_1팀"]));
        take(&mut wb, &[1, 4, 5], vec![(0, list)]);
        let sh = wb.sheet("Sheet1").unwrap();
        let f = sh.look.filter.as_ref().unwrap();
        assert_eq!((f.held.len(), sh.filtered_rows()), (0, [1, 4, 5].into()));
        assert_eq!(sh.filter_nodes(f, 0), vec![column("0", listed(&["t_x005F_x0041_", "영업_x000a_1팀"]))]);
    }

    #[test]
    fn rows_of_other_conditions_stay_hidden() {
        let mut wb = ledger();
        let top = column("1", leaf("top10", &[("val", "2")]));
        take(&mut wb, &[1, 2, 3], vec![(1, top.clone())]);
        assert_eq!(shown_total(&wb), "900");
        let sh = wb.sheet_mut("Sheet1").unwrap();
        assert_eq!(sh.filter_nodes(sh.look.filter.as_ref().unwrap(), 0), vec![top]);
        assert!(sh.condition(1).is_none());
        let kept = AutoFilter::from_json(&sh.look.filter.as_ref().unwrap().to_json());
        assert_eq!(Some(&kept), sh.look.filter.as_ref());
        // rows and columns that come and go
        wb.insert_rows("Sheet1", 1, 1).unwrap();
        assert_eq!(wb.sheet("Sheet1").unwrap().filtered_rows(), [2, 3, 4].into());
        wb.delete_cols("Sheet1", 1, 1).unwrap();
        let sh = wb.sheet("Sheet1").unwrap();
        assert!(sh.look.hidden_rows.is_empty() && !sh.look.is_filtered(), "nothing hides them any more");

        // the file hides other rows than its condition would now: a total must not change
        let mut wb = ledger();
        take(&mut wb, &[1], vec![(0, column("0", listed(&["영업"])))]);
        assert_eq!(shown_total(&wb), "1400");
        let look = &mut wb.sheet_mut("Sheet1").unwrap().look;
        look.clear_filters();
        assert!(look.hidden_rows.is_empty() && look.filter.is_some());
    }

    #[test]
    fn a_row_hidden_by_hand_counts_as_filtered_while_there_is_a_condition() {
        let mut wb = ledger();
        let look = &mut wb.sheet_mut("Sheet1").unwrap().look;
        look.hidden_rows.insert(2);
        wb.recalc();
        assert_eq!(shown_total(&wb), "1500");
        let mut f = AutoFilter { c1: 2, last_row: Some(5), ..Default::default() };
        f.put(1, Condition { criterion: ">=200".into(), ..Default::default() });
        wb.sheet_mut("Sheet1").unwrap().look.filter = Some(f);
        wb.recalc();
        assert_eq!(shown_total(&wb), "1200");
    }

    #[test]
    fn totals_follow_a_filter_over_formulas() {
        let mut wb = ledger();
        for r in 2..=6 {
            wb.set("Sheet1", at(&format!("C{r}")), &format!("=B{r}*2")).unwrap();
        }
        let mut f = AutoFilter { c1: 2, last_row: Some(5), ..Default::default() };
        f.put(2, Condition { criterion: ">=600".into(), ..Default::default() });
        wb.sheet_mut("Sheet1").unwrap().look.filter = Some(f);
        wb.recalc();
        assert_eq!(shown_total(&wb), "1200");
        wb.set("Sheet1", at("B2"), "1000").unwrap();
        wb.recalc();
        assert_eq!(shown_total(&wb), "2200", "D1 comes before the formulas the filter reads");
        // the filtered column may count shown rows itself
        wb.set("Sheet1", at("C2"), "=SUBTOTAL(103,B2)*600").unwrap();
        wb.recalc();
        assert_eq!(wb.value("Sheet1", at("C6")).display(), "1000");
        assert_eq!(wb.sheet("Sheet1").unwrap().rows_hidden(2, 2, false), [2].into());
    }

    #[test]
    fn the_last_record_follows_the_sheet() {
        let mut wb = ledger();
        take(&mut wb, &[], Vec::new());
        let end = |wb: &Workbook| {
            let sh = wb.sheet("Sheet1").unwrap();
            sh.filter_end(sh.look.filter.as_ref().unwrap())
        };
        assert_eq!(end(&wb), 5);
        wb.set("Sheet1", at("A7"), "총무").unwrap();
        assert_eq!(end(&wb), 7, "a record typed below joins, and with it what it touches");
        wb.set("Sheet1", at("A7"), "").unwrap();
        let closed = |wb: &mut Workbook| {
            let sh = wb.sheet_mut("Sheet1").unwrap();
            sh.take_filter(Area::new(at("A1"), at("C6")), true, Held::new());
        };
        closed(&mut wb);
        wb.insert_rows("Sheet1", 6, 1).unwrap();
        assert_eq!(end(&wb), 6, "a row inserted above the total");
        wb.delete_rows("Sheet1", 2, 3).unwrap();
        assert_eq!(end(&wb), 3);
        wb.delete_rows("Sheet1", 1, 3).unwrap();
        assert_eq!(end(&wb), 0);
        let old = AutoFilter::from_json(&Json::parse(r#"{"header_row":0,"c0":0,"c1":1,"criteria":[[0,"영업"]]}"#).unwrap());
        assert_eq!(old.last_row, None);
        assert_eq!(ledger().sheet("Sheet1").unwrap().filter_end(&old), 7, "as versions to 2.5.1 read it");
    }

    #[test]
    fn criteria_become_what_excel_writes() {
        let wb = ledger();
        let sh = wb.sheet("Sheet1").unwrap();
        let node = |col: u32, cond: Condition| {
            let mut f = AutoFilter { c1: 2, last_row: Some(5), ..Default::default() };
            f.put(col, cond);
            sh.filter_nodes(&f, 0).remove(0).items.remove(0)
        };
        let one = |c: &str| Condition { criterion: c.into(), ..Default::default() };
        assert_eq!(node(0, one("영업|총무")), listed(&["영업", "총무"]));
        assert_eq!(node(0, one("없음")), listed(&["없음"]));
        let starts = Node { items: vec![leaf("customFilter", &[("val", "영*")])], ..leaf("customFilters", &[]) };
        assert_eq!(node(0, one("영*")), starts);
        let from = Node { items: vec![leaf("customFilter", &[("operator", "greaterThanOrEqual"), ("val", "46082")])], ..leaf("customFilters", &[]) };
        assert_eq!(node(2, one(">=2026-3-1")), from);
        let or_empty = Condition { criterion: "2026-01-05".into(), second: Some(FilterClause { criterion: "=".into(), and: false }), ..Default::default() };
        let list = node(2, or_empty);
        assert_eq!((list.name.as_str(), list.attr("blank"), list.items.len()), ("filters", Some("1"), 1));
    }
}
