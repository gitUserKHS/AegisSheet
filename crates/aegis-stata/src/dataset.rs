//! The data in memory: variables of numbers (NaN is Stata's missing value) or strings, with
//! labels; conversion from and to sheet tables and `.dta` files.

use aegis_core::date::IsoDate;
use aegis_core::value::{parse_input, Value};
use std::collections::BTreeMap;

pub const MAX_OBS: usize = 1_000_000;
pub const MAX_VARS: usize = 1_000;
/// Days from 1960-01-01 (Stata's day zero) to 1970-01-01.
const STATA_EPOCH: i64 = 3653;

#[derive(Clone, Debug)]
pub enum Column {
    Num(Vec<f64>),
    Str(Vec<String>),
}

impl Column {
    pub fn len(&self) -> usize {
        match self {
            Column::Num(v) => v.len(),
            Column::Str(v) => v.len(),
        }
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Column::Str(_))
    }

    pub fn is_missing(&self, i: usize) -> bool {
        match self {
            Column::Num(v) => v[i].is_nan(),
            Column::Str(v) => v[i].is_empty(),
        }
    }

    pub fn take(&self, rows: &[usize]) -> Column {
        match self {
            Column::Num(v) => Column::Num(rows.iter().map(|&i| v[i]).collect()),
            Column::Str(v) => Column::Str(rows.iter().map(|&i| v[i].clone()).collect()),
        }
    }

    /// Missing values sort last for numbers and first for strings, as in Stata.
    pub fn compare(&self, i: usize, j: usize) -> std::cmp::Ordering {
        match self {
            Column::Num(v) => v[i].partial_cmp(&v[j]).unwrap_or_else(|| v[i].is_nan().cmp(&v[j].is_nan())),
            Column::Str(v) => v[i].cmp(&v[j]),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Variable {
    pub name: String,
    pub data: Column,
    pub label: String,
    pub value_label: String,
    pub format: String,
    /// sheet column the variable was read from, where `save, replace` writes it back
    pub column: Option<u32>,
}

impl Variable {
    pub fn new(name: &str, data: Column) -> Variable {
        Variable { name: name.to_string(), data, label: String::new(), value_label: String::new(), format: String::new(), column: None }
    }

    pub fn numbers(&self) -> Result<&[f64], String> {
        match &self.data {
            Column::Num(v) => Ok(v),
            Column::Str(_) => Err(format!("{} is a string variable where a number is needed", self.name)),
        }
    }

    pub fn is_date(&self) -> bool {
        self.format.starts_with("%td") || self.format == "%d"
    }
}

#[derive(Clone, Debug, Default)]
pub struct Dataset {
    pub vars: Vec<Variable>,
    pub n: usize,
    pub value_labels: BTreeMap<String, BTreeMap<i64, String>>,
    /// `e(sample)`: the observations the last estimation used (empty = none)
    pub sample: Vec<bool>,
}

impl Dataset {
    pub fn is_empty(&self) -> bool {
        self.vars.is_empty() && self.n == 0
    }

    /// A variable by name; a unique prefix is accepted, as in Stata.
    pub fn index_of(&self, name: &str) -> Result<usize, String> {
        if let Some(i) = self.vars.iter().position(|v| v.name == name) {
            return Ok(i);
        }
        let mut hits = self.vars.iter().enumerate().filter(|(_, v)| v.name.starts_with(name));
        match (hits.next(), hits.next()) {
            (Some((i, _)), None) if !name.is_empty() => Ok(i),
            (Some(_), Some(_)) => Err(format!("{name} is ambiguous: several variables start with it")),
            _ => Err(format!("variable {name} not found")),
        }
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.vars.iter().position(|v| v.name == name)
    }

    pub fn var(&self, name: &str) -> Result<&Variable, String> {
        Ok(&self.vars[self.index_of(name)?])
    }

    pub fn add(&mut self, v: Variable) -> Result<usize, String> {
        if self.find(&v.name).is_some() {
            return Err(format!("variable {} already defined", v.name));
        }
        if self.vars.len() >= MAX_VARS {
            return Err(format!("too many variables (limit {MAX_VARS})"));
        }
        if self.vars.is_empty() && self.n == 0 {
            self.n = v.data.len();
        }
        if v.data.len() != self.n {
            return Err("internal: variable length differs from the data".into());
        }
        self.vars.push(v);
        Ok(self.vars.len() - 1)
    }

    /// Keeps (or reorders to) the given observations.
    pub fn take_rows(&mut self, rows: &[usize]) {
        for v in &mut self.vars {
            v.data = v.data.take(rows);
        }
        if !self.sample.is_empty() {
            self.sample = rows.iter().map(|&i| self.sample.get(i).copied().unwrap_or(false)).collect();
        }
        self.n = rows.len();
    }

    pub fn label_of(&self, v: &Variable, x: f64) -> Option<&str> {
        if v.value_label.is_empty() || x.fract() != 0.0 {
            return None;
        }
        self.value_labels.get(&v.value_label)?.get(&(x as i64)).map(String::as_str)
    }

    /// The text shown for one observation of a variable (value labels and dates applied).
    pub fn display(&self, var: usize, row: usize) -> String {
        let v = &self.vars[var];
        match &v.data {
            Column::Str(s) => s[row].clone(),
            Column::Num(x) => {
                let x = x[row];
                if let Some(l) = self.label_of(v, x) {
                    l.to_string()
                } else if v.is_date() && x.is_finite() {
                    date_of(x).map_or_else(|| ".".into(), |d| d.to_string())
                } else {
                    crate::table::format_number(x, &v.format)
                }
            }
        }
    }

    /// The stored value as text, ignoring value labels (names built from values).
    pub fn display_raw(&self, var: usize, row: usize) -> String {
        match &self.vars[var].data {
            Column::Str(s) => s[row].clone(),
            Column::Num(x) => crate::table::general(x[row], 16),
        }
    }

    // ---- sheets ---------------------------------------------------------------------------------

    /// Builds a dataset from a row-major table whose first row holds the names. `skip` marks
    /// columns to leave out.
    pub fn from_table(rows: usize, cols: usize, values: &[Value], skip: &[bool]) -> Result<Dataset, String> {
        let n = rows.saturating_sub(1);
        if n > MAX_OBS || cols > MAX_VARS {
            return Err(format!("the data is too large (limit {MAX_OBS} observations, {MAX_VARS} variables)"));
        }
        let mut out = Dataset { n, ..Dataset::default() };
        for c in 0..cols {
            if skip.get(c).copied().unwrap_or(false) || rows == 0 {
                continue;
            }
            let header = values[c].display();
            let cells: Vec<&Value> = (1..rows).map(|r| &values[r * cols + c]).collect();
            if header.trim().is_empty() && cells.iter().all(|v| v.is_empty()) {
                continue;
            }
            let mut name = clean_name(&header, c);
            while out.find(&name).is_some() {
                name.push('_');
            }
            let numeric = cells.iter().all(|v| {
                matches!(v, Value::Empty | Value::Int(..) | Value::Double(..) | Value::Decimal(..) | Value::Bool(_) | Value::Date(_) | Value::Error(_))
            });
            let dates = numeric && cells.iter().any(|v| matches!(v, Value::Date(_))) && cells.iter().all(|v| matches!(v, Value::Date(_) | Value::Empty));
            let data = if numeric {
                Column::Num(
                    cells
                        .iter()
                        .map(|v| match v {
                            Value::Date(d) => (d.to_days() + STATA_EPOCH) as f64,
                            Value::Bool(b) => f64::from(u8::from(*b)),
                            Value::Empty | Value::Error(_) => f64::NAN,
                            other => other.as_f64().unwrap_or(f64::NAN),
                        })
                        .collect(),
                )
            } else {
                Column::Str(cells.iter().map(|v| if v.is_empty() { String::new() } else { v.display() }).collect())
            };
            let mut var = Variable::new(&name, data);
            var.column = Some(c as u32);
            if dates {
                var.format = "%td".into();
            }
            if header.trim() != name {
                var.label = header.trim().to_string();
            }
            out.vars.push(var);
        }
        Ok(out)
    }

    /// Header row plus one row per observation.
    pub fn to_table(&self, labels: bool) -> Vec<Vec<Value>> {
        let mut out = Vec::with_capacity(self.n + 1);
        out.push(self.vars.iter().map(|v| Value::text(v.name.clone())).collect());
        for r in 0..self.n {
            out.push(
                self.vars
                    .iter()
                    .map(|v| match &v.data {
                        Column::Str(s) => {
                            if s[r].is_empty() {
                                Value::Empty
                            } else {
                                Value::text(s[r].clone())
                            }
                        }
                        Column::Num(x) => {
                            let x = x[r];
                            if x.is_nan() {
                                Value::Empty
                            } else if let Some(l) = self.label_of(v, x).filter(|_| labels) {
                                Value::text(l)
                            } else if v.is_date() {
                                date_of(x).map_or(Value::Empty, Value::Date)
                            } else {
                                number_value(x)
                            }
                        }
                    })
                    .collect(),
            );
        }
        out
    }

    /// A CSV file: first line names, values typed like cells.
    pub fn from_records(records: &[Vec<String>]) -> Result<Dataset, String> {
        let rows = records.len();
        let cols = records.iter().map(Vec::len).max().unwrap_or(0);
        if rows.saturating_mul(cols) > 5_000_000 {
            return Err("the file is too large".into());
        }
        let mut values = Vec::with_capacity(rows * cols);
        for record in records {
            for c in 0..cols {
                values.push(record.get(c).map_or(Value::Empty, |f| parse_input(f)));
            }
        }
        Dataset::from_table(rows, cols, &values, &[])
    }
}

pub fn number_value(x: f64) -> Value {
    if !x.is_finite() {
        Value::Empty
    } else if x.fract() == 0.0 && x.abs() < 9e15 {
        Value::int(x as i64)
    } else {
        Value::num(x)
    }
}

pub fn date_of(stata_days: f64) -> Option<IsoDate> {
    if !stata_days.is_finite() || stata_days.abs() > 3_000_000.0 {
        return None;
    }
    Some(IsoDate::from_days(stata_days.floor() as i64 - STATA_EPOCH))
}

pub fn stata_days(d: IsoDate) -> f64 {
    (d.to_days() + STATA_EPOCH) as f64
}

/// A legal variable name made from a column header.
pub fn clean_name(header: &str, column: usize) -> String {
    let mut name: String = header.trim().chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
    while name.contains("__") {
        name = name.replace("__", "_");
    }
    let mut name: String = name.trim_end_matches('_').chars().take(32).collect();
    if name.is_empty() {
        name = format!("v{}", column + 1);
    }
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        name = format!("_{name}");
    }
    name
}

pub fn valid_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.chars().count() <= 32
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !matches!(name, "_n" | "_N" | "_all" | "if" | "in" | "using" | "_b" | "_se" | "_cons" | "_pi");
    if ok {
        Ok(())
    } else {
        Err(format!("{name} is not a valid name"))
    }
}
