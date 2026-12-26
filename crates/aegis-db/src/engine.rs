//! The query engine: sheets are loaded into an in-memory SQLite database whose row ids are the
//! sheet rows, so that the effect of an action query can be turned back into cell edits.
//!
//! The database never touches files: attaching, pragmas and schema changes are refused, and a
//! statement that runs too long is interrupted.

use crate::compat::{self, Translated};
use crate::schema::{DbSchema, TableDef};
use crate::secret::Secrets;
use aegis_core::value::{col_name, parse_input, CellCoord, Value};
use aegis_core::workbook::{Sheet, Workbook};
use aegis_core::{Decimal128, SecretResults, StrongType};
use rusqlite::functions::{Aggregate, Context, FunctionFlags, WindowAggregate};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::Connection;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

/// Cells one session may load, and rows a query may return.
const MAX_CELLS: u64 = 3_000_000;
const MAX_RESULT_CELLS: usize = 2_000_000;

const DECIMAL_TEXT: &str = "AEGIS_DECIMAL_TEXT";
/// Declared type of Yes/No columns, so that their values come back as TRUE and FALSE.
const YES_NO: &str = "BOOLEAN";
const DECIMAL_COLLATION: &str = "AEGIS_DECIMAL";
const TEXT_COLUMN: &str = "TEXT COLLATE AEGIS_TEXT";
const DECIMAL_TAG: &[u8] = b"\0AegisDecimal";

#[derive(Clone, Debug)]
pub struct EngineColumn {
    pub name: String,
    /// sheet column
    pub col: u32,
    pub ty: StrongType,
    pub encrypted: bool,
}

/// A sheet seen as a table.
#[derive(Clone, Debug)]
pub struct EngineTable {
    pub name: String,
    pub columns: Vec<EngineColumn>,
    /// first row holding a record (1 when row 0 is a header)
    pub first_row: u64,
    pub has_encrypted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

impl QueryResult {
    /// Header row followed by the records.
    pub fn to_table(&self) -> Vec<Vec<Value>> {
        let mut out = vec![self.columns.iter().map(|c| Value::text(c.clone())).collect::<Vec<_>>()];
        out.extend(self.rows.iter().cloned());
        out
    }
}

fn err(e: rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::AuthorizationForStatementDenied => {
            "this statement is not allowed (only queries and INSERT / UPDATE / DELETE on tables)".into()
        }
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::OperationInterrupted => "the query ran too long and was stopped".into(),
        rusqlite::Error::MultipleStatement => "give one SQL statement at a time".into(),
        other => format!("SQL error: {other}"),
    }
}

/// How a sheet's columns are named and where its records begin. Columns with results of formulas
/// that read encrypted columns (`secret`) count as encrypted.
pub fn table_layout(sheet: &Sheet, def: Option<&TableDef>, secret: &SecretResults) -> EngineTable {
    let (rows, used_cols) = sheet.used_size();
    let cols = used_cols.max(def.map_or(0, |d| d.columns.len() as u32)).min(1000);
    let header: Vec<Value> = (0..cols)
        .map(|c| CellCoord::new(0, c))
        .map(|at| if sheet.is_encrypted_cell(at) || secret.has(sheet, at) { Value::Empty } else { sheet.value(at) })
        .collect();
    let results = secret.columns(sheet);
    let schema_name = |c: u32| sheet.column(c).map(|s| s.name.clone()).filter(|n| !n.is_empty() && *n != col_name(c));
    let named = (0..cols).any(|c| schema_name(c).is_some());
    let text_header = rows > 0 && header.iter().all(|v| v.is_empty() || matches!(v, Value::Text(_))) && header.iter().any(|v| !v.is_empty());
    // with column names set, row 0 is a header only if it repeats them
    let first_row = if def.is_some() {
        1
    } else if named {
        u64::from(
            (0..cols).all(|c| header[c as usize].is_empty() || schema_name(c).is_some_and(|n| n.eq_ignore_ascii_case(&header[c as usize].display())))
                && text_header,
        )
    } else {
        u64::from(text_header)
    };
    let mut seen = HashSet::new();
    let columns = (0..cols)
        .map(|c| {
            let from_header = (first_row == 1).then(|| header[c as usize].display()).filter(|h| !h.is_empty());
            let mut name = if named { schema_name(c).or(from_header) } else { from_header }.unwrap_or_else(|| col_name(c));
            while !seen.insert(name.to_lowercase()) {
                name.push('_');
            }
            let declared = def.and_then(|d| d.columns.iter().find(|x| x.name.eq_ignore_ascii_case(&name))).map(|x| x.ty);
            let ty = declared.unwrap_or_else(|| sheet.column(c).map_or(StrongType::Any, |s| s.ty));
            EngineColumn { name, col: c, ty, encrypted: sheet.is_encrypted(c) || results.contains(&c) }
        })
        .collect::<Vec<_>>();
    let has_encrypted = columns.iter().any(|c| c.encrypted);
    EngineTable { name: sheet.name.clone(), columns, first_row, has_encrypted }
}

pub fn sql_value(v: &Value) -> Sql {
    match v {
        Value::Empty | Value::Error(_) => Sql::Null,
        // Yes is -1, as in Access
        Value::Bool(b) => Sql::Integer(-i64::from(*b)),
        Value::Text(s) => Sql::Text(s.to_string()),
        Value::Date(d) => Sql::Text(d.to_string()),
        Value::Array(a) => a.data.first().map_or(Sql::Null, sql_value),
        Value::Decimal(d, _) => d.to_i64_exact().map_or_else(|| Sql::Real(d.to_string().parse().unwrap_or_else(|_| d.to_f64())), Sql::Integer),
        other => {
            let text = other.storage_string();
            match text.parse::<i64>() {
                Ok(i) => Sql::Integer(i),
                Err(_) => other.as_f64().map_or(Sql::Text(text), Sql::Real),
            }
        }
    }
}

pub fn cell_value(v: &Sql) -> Value {
    match v {
        Sql::Null => Value::Empty,
        Sql::Integer(i) => Value::int(*i),
        Sql::Real(x) if x.is_finite() => Value::num(*x),
        Sql::Real(_) => Value::Empty,
        Sql::Text(s) => {
            // ISO dates become dates again
            if s.len() >= 10 && s.as_bytes().get(4) == Some(&b'-') {
                if let Value::Date(d) = parse_input(s) {
                    return Value::Date(d);
                }
            }
            Value::text(s.clone())
        }
        Sql::Blob(b) => tagged_decimal(b).map_or_else(|| Value::text(format!("<{} bytes>", b.len())), Value::dec),
    }
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn affinity(ty: StrongType, values: &mut dyn Iterator<Item = Value>) -> &'static str {
    match ty {
        StrongType::Int64 => "INTEGER",
        StrongType::Bool => YES_NO,
        StrongType::Double | StrongType::Decimal128 => "NUMERIC",
        StrongType::String | StrongType::IsoDate => TEXT_COLUMN,
        _ => {
            let (mut text, mut number, mut yes_no) = (false, false, false);
            for v in values {
                match v {
                    Value::Empty | Value::Error(_) => {}
                    Value::Text(_) | Value::Date(_) => text = true,
                    Value::Bool(_) => yes_no = true,
                    _ => number = true,
                }
            }
            match (text, number || yes_no) {
                (true, false) => TEXT_COLUMN,
                (false, true) if !number => YES_NO,
                (false, true) => "NUMERIC",
                // mixed columns keep each value as it is
                _ => "COLLATE AEGIS_TEXT",
            }
        }
    }
}

fn decimal_round_trips(decimal: &Decimal128) -> bool {
    decimal.to_i64_exact().is_some() || decimal_as_real(decimal).is_some()
}

fn decimal_as_real(decimal: &Decimal128) -> Option<f64> {
    let text = decimal.to_string();
    let real = text.parse::<f64>().ok()?;
    (Decimal128::parse(&real.to_string()) == Some(*decimal)).then_some(real)
}

pub(crate) fn tagged_decimal(bytes: &[u8]) -> Option<Decimal128> {
    Decimal128::parse(std::str::from_utf8(bytes.strip_suffix(DECIMAL_TAG)?).ok()?)
}

fn decimal_blob(decimal: &Decimal128) -> Sql {
    // SQLite numeric casts still read the decimal prefix. The tag distinguishes these values
    // from user strings and survives subqueries where SQLite discards expression subtypes.
    let mut bytes = decimal.to_string().into_bytes();
    bytes.extend_from_slice(DECIMAL_TAG);
    Sql::Blob(bytes)
}

/// Keep normal SQLite affinity for ordinary columns. Use decimal text and numeric collation
/// for numeric columns that SQLite would round before an aggregate can see the original value.
fn query_affinity(ty: StrongType, mut values: impl Iterator<Item = Value> + Clone) -> &'static str {
    let ordinary = affinity(ty, &mut values.clone());
    if ordinary == "NUMERIC" && values.any(|v| matches!(v, Value::Decimal(d, _) if !decimal_round_trips(&d))) {
        DECIMAL_TEXT
    } else {
        ordinary
    }
}

fn declaration(affinity: &str) -> String {
    if affinity == DECIMAL_TEXT {
        format!("{DECIMAL_TEXT} COLLATE {DECIMAL_COLLATION}")
    } else {
        affinity.to_string()
    }
}

fn query_input(v: &Value, affinity: &str) -> Sql {
    if affinity == DECIMAL_TEXT && v.is_numeric() {
        return Sql::Text(v.clone().with_unit(None).storage_string());
    }
    if let Value::Decimal(d, _) = v {
        if !decimal_round_trips(d) {
            return decimal_blob(d);
        }
    }
    sql_value(v)
}

fn compare_decimal_text(a: &str, b: &str) -> Ordering {
    let parse = |s: &str| Decimal128::parse(s).or_else(|| Decimal128::parse(&s.parse::<f64>().ok()?.to_string()));
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

// ---- exact sums ---------------------------------------------------------------------------------

/// SUM and AVG that add decimals exactly: 0.1 + 0.2 is 0.3.
#[derive(Clone, Copy)]
struct ExactSum {
    average: bool,
}

#[derive(Clone, Copy, Default)]
struct Total {
    exact: Option<Decimal128>,
    inexact: bool,
    approximate: f64,
    count: i64,
    reals: i64,
}

impl Total {
    fn add(&mut self, v: ValueRef<'_>, sign: i64) {
        let (decimal, x, real) = match v {
            ValueRef::Null => return,
            ValueRef::Integer(i) => (Some(Decimal128::from_i64(i)), i as f64, false),
            ValueRef::Real(x) => {
                // only when nine places hold all of it
                let text = format!("{x}");
                let fits = text.split_once('.').is_none_or(|(_, places)| places.len() <= 9);
                (Decimal128::parse(&text).filter(|_| fits), x, true)
            }
            ValueRef::Text(t) => {
                let t = std::str::from_utf8(t).unwrap_or("").trim();
                let x: f64 = t.parse().unwrap_or(0.0);
                (Decimal128::parse(t), x, true)
            }
            ValueRef::Blob(b) => {
                let decimal = tagged_decimal(b);
                (decimal, decimal.map_or(0.0, |d| d.to_f64()), true)
            }
        };
        self.count += sign;
        self.reals += sign * i64::from(real);
        self.approximate += sign as f64 * x;
        let current = self.exact.unwrap_or_else(|| Decimal128::from_i64(0));
        let next = decimal.and_then(|d| if sign > 0 { current.checked_add(&d) } else { current.checked_sub(&d) });
        match next {
            Some(n) if !self.inexact => self.exact = Some(n),
            _ => self.inexact = true,
        }
    }

    fn result(&self, average: bool) -> Sql {
        if self.count == 0 {
            return Sql::Null;
        }
        let mut exact = self.exact.filter(|_| !self.inexact);
        let mut approximate = self.approximate;
        if average {
            exact = exact.and_then(|d| d.checked_div(&Decimal128::from_i64(self.count)));
            approximate /= self.count as f64;
        }
        if let Some(d) = exact {
            if !average && self.reals == 0 {
                if let Some(i) = d.to_i64_exact() {
                    return Sql::Integer(i);
                }
            }
            return decimal_as_real(&d).map_or_else(|| decimal_blob(&d), Sql::Real);
        }
        Sql::Real(approximate)
    }
}

impl Aggregate<Total, Sql> for ExactSum {
    fn init(&self, _: &mut Context<'_>) -> rusqlite::Result<Total> {
        Ok(Total::default())
    }

    fn step(&self, ctx: &mut Context<'_>, total: &mut Total) -> rusqlite::Result<()> {
        total.add(ctx.get_raw(0), 1);
        Ok(())
    }

    fn finalize(&self, _: &mut Context<'_>, total: Option<Total>) -> rusqlite::Result<Sql> {
        Ok(total.map_or(Sql::Null, |t| t.result(self.average)))
    }
}

impl WindowAggregate<Total, Sql> for ExactSum {
    fn value(&self, total: Option<&mut Total>) -> rusqlite::Result<Sql> {
        Ok(total.map_or(Sql::Null, |t| t.result(self.average)))
    }

    fn inverse(&self, ctx: &mut Context<'_>, total: &mut Total) -> rusqlite::Result<()> {
        total.add(ctx.get_raw(0), -1);
        Ok(())
    }
}

/// `First`, `Last`, `StDev`, `Var` and their population forms.
#[derive(Clone, Copy)]
enum Collect {
    First,
    Last,
    Spread { population: bool, root: bool },
}

/// A value as SQLite holds it. A damaged file (or `CAST(x'ff' AS TEXT)`) can hold text that is not
/// UTF-8, on which rusqlite's own conversion panics.
pub(crate) fn stored(v: ValueRef<'_>) -> Sql {
    match v {
        ValueRef::Null => Sql::Null,
        ValueRef::Integer(i) => Sql::Integer(i),
        ValueRef::Real(x) => Sql::Real(x),
        ValueRef::Text(t) => Sql::Text(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Sql::Blob(b.to_vec()),
    }
}

impl Aggregate<Vec<Sql>, Sql> for Collect {
    fn init(&self, _: &mut Context<'_>) -> rusqlite::Result<Vec<Sql>> {
        Ok(Vec::new())
    }

    fn step(&self, ctx: &mut Context<'_>, seen: &mut Vec<Sql>) -> rusqlite::Result<()> {
        let v = stored(ctx.get_raw(0));
        match self {
            Collect::First if !seen.is_empty() => {}
            Collect::Last => {
                seen.clear();
                seen.push(v);
            }
            Collect::Spread { .. } if v == Sql::Null => {}
            _ => {
                if seen.len() >= MAX_CELLS as usize {
                    return Err(rusqlite::Error::UserFunctionError("too many rows".into()));
                }
                seen.push(v);
            }
        }
        Ok(())
    }

    fn finalize(&self, _: &mut Context<'_>, seen: Option<Vec<Sql>>) -> rusqlite::Result<Sql> {
        let seen = seen.unwrap_or_default();
        Ok(match self {
            Collect::First | Collect::Last => seen.into_iter().next().unwrap_or(Sql::Null),
            Collect::Spread { population, root } => {
                let x: Vec<f64> = seen.iter().filter_map(number_of).collect();
                let n = x.len();
                if n == 0 || (!population && n < 2) {
                    return Ok(Sql::Null);
                }
                let mean = x.iter().sum::<f64>() / n as f64;
                let variance = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / (n - usize::from(!population)) as f64;
                Sql::Real(if *root { variance.sqrt() } else { variance })
            }
        })
    }
}

/// The number a text holds: `12.5`, `1,234`, `₩5,000`, `(5)`.
pub(crate) fn text_number(text: &str) -> Option<f64> {
    let t = text.trim();
    let (t, minus) = t.strip_prefix('(').and_then(|t| t.strip_suffix(')')).map_or((t, 1.0), |t| (t.trim(), -1.0));
    let (t, minus) = t.strip_prefix('-').map_or((t.strip_prefix('+').unwrap_or(t), minus), |t| (t, -minus));
    let t = t.trim_start().trim_start_matches(['₩', '￦', '$']);
    if !t.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let whole = t.find(['.', 'e', 'E']).unwrap_or(t.len());
    if !t[..whole].contains(',') {
        return t.parse::<f64>().ok().filter(|x| x.is_finite()).map(|x| x * minus);
    }
    format!("{}{}", t[..whole].replace(',', ""), &t[whole..]).parse::<f64>().ok().filter(|x| x.is_finite()).map(|x| x * minus)
}

pub(crate) fn number_of(v: &Sql) -> Option<f64> {
    match v {
        Sql::Integer(i) => Some(*i as f64),
        Sql::Real(x) => Some(*x),
        Sql::Text(t) => text_number(t),
        Sql::Blob(b) => tagged_decimal(b).map(|d| d.to_f64()),
        _ => None,
    }
}

pub(crate) fn text_of(v: &Sql) -> String {
    match v {
        Sql::Null => String::new(),
        Sql::Integer(i) => i.to_string(),
        // 15 digits, as Access writes them
        Sql::Real(x) => format!("{x:.14e}").parse().unwrap_or(*x).to_string(),
        Sql::Text(s) => s.clone(),
        Sql::Blob(b) => tagged_decimal(b).map_or_else(String::new, |d| d.to_string()),
    }
}

fn register_functions(c: &Connection) -> rusqlite::Result<()> {
    crate::access_fn::register(c)?;
    c.create_collation(DECIMAL_COLLATION, compare_decimal_text)?;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    c.create_window_function("sum", 1, flags, ExactSum { average: false })?;
    c.create_window_function("avg", 1, flags, ExactSum { average: true })?;
    for (name, kind) in [
        ("first", Collect::First),
        ("last", Collect::Last),
        ("stdev", Collect::Spread { population: false, root: true }),
        ("stdevp", Collect::Spread { population: true, root: true }),
        ("var", Collect::Spread { population: false, root: false }),
        ("varp", Collect::Spread { population: true, root: false }),
    ] {
        c.create_aggregate_function(name, 1, flags, kind)?;
    }
    let scalar = |name: &str, args: i32, f: fn(&[Sql]) -> Sql| {
        c.create_scalar_function(name, args, flags, move |ctx| {
            let values = (0..ctx.len()).map(|i| stored(ctx.get_raw(i))).collect::<Vec<_>>();
            Ok(f(&values))
        })
    };
    scalar("access_ucase", 1, |a| if a[0] == Sql::Null { Sql::Null } else { Sql::Text(text_of(&a[0]).to_uppercase()) })?;
    scalar("access_lcase", 1, |a| if a[0] == Sql::Null { Sql::Null } else { Sql::Text(text_of(&a[0]).to_lowercase()) })?;
    scalar("access_concat", -1, |a| if a.iter().all(|v| *v == Sql::Null) { Sql::Null } else { Sql::Text(a.iter().map(text_of).collect()) })?;
    scalar("nz", 1, |a| if a[0] == Sql::Null { Sql::Text(String::new()) } else { a[0].clone() })?;
    scalar("nz", 2, |a| if a[0] == Sql::Null { a[1].clone() } else { a[0].clone() })?;
    scalar("is_null", 1, |a| Sql::Integer(-i64::from(a[0] == Sql::Null)))?;
    scalar("isnumeric", 1, |a| Sql::Integer(-i64::from(number_of(&a[0]).is_some())))?;
    scalar("to_number", 1, |a| match &a[0] {
        Sql::Integer(i) => Sql::Integer(*i),
        v => number_of(v).map_or(Sql::Null, Sql::Real),
    })?;
    scalar("access_left", 2, |a| {
        if a[0] == Sql::Null {
            return Sql::Null;
        }
        Sql::Text(text_of(&a[0]).chars().take(number_of(&a[1]).map_or(0, |n| n.max(0.0) as usize)).collect())
    })?;
    scalar("access_right", 2, |a| {
        if a[0] == Sql::Null {
            return Sql::Null;
        }
        let s: Vec<char> = text_of(&a[0]).chars().collect();
        let n = number_of(&a[1]).map_or(0, |n| n.max(0.0) as usize).min(s.len());
        Sql::Text(s[s.len() - n..].iter().collect())
    })?;
    scalar("space", 1, |a| Sql::Text(" ".repeat(number_of(&a[0]).map_or(0, |n| n.clamp(0.0, 10_000.0) as usize))))?;
    scalar("cstr", 1, |a| if a[0] == Sql::Null { Sql::Null } else { Sql::Text(text_of(&a[0])) })?;
    // Int of a date and time is the date
    scalar("access_int", 1, |a| match number_of(&a[0]) {
        Some(x) => Sql::Integer(x.floor() as i64),
        None => crate::access_fn::day_of(&a[0]).unwrap_or(Sql::Null),
    })?;
    scalar("sqr", 1, |a| number_of(&a[0]).filter(|x| *x >= 0.0).map_or(Sql::Null, |x| Sql::Real(x.sqrt())))?;
    for (name, part) in [("year", 0), ("month", 1), ("day", 2)] {
        c.create_scalar_function(name, 1, flags, move |ctx| Ok(crate::access_fn::year_month_day(&stored(ctx.get_raw(0)), part)))?;
    }
    Ok(())
}

// ---- the session --------------------------------------------------------------------------------

/// The function that stands for a parameter inside a saved query.
const PARAMETER: &str = "aegis_parameter";

/// Tables with fewer records are read through as fast as an index is made.
const INDEXED_ROWS: i64 = 500;

fn parameter(given: &[(String, Value)], name: &str, for_query: bool) -> Result<Sql, String> {
    let value = given.iter().find(|p| p.0.eq_ignore_ascii_case(name)).ok_or_else(|| format!("the query needs a value for the parameter '{name}'"))?;
    Ok(match &value.1 {
        Value::Decimal(d, _) if for_query && !decimal_round_trips(d) => Sql::Text(d.to_string()),
        v => sql_value(v),
    })
}

pub struct Engine {
    conn: Connection,
    pub tables: Vec<EngineTable>,
    names: compat::Names,
    /// common SQL over sheets instead of Access SQL
    common: bool,
    /// values for the parameters of the saved queries it reads
    given: std::sync::Arc<Vec<(String, Value)>>,
    /// what `DSum` and the like may not calculate with
    secrets: Secrets,
    cells: u64,
}

impl Engine {
    pub fn new() -> Result<Engine, String> {
        let conn = Connection::open_in_memory().map_err(err)?;
        for (limit, value) in [
            (Limit::SQLITE_LIMIT_LENGTH, 10_000_000),
            (Limit::SQLITE_LIMIT_SQL_LENGTH, 200_000),
            (Limit::SQLITE_LIMIT_EXPR_DEPTH, 200),
            (Limit::SQLITE_LIMIT_COMPOUND_SELECT, 100),
            (Limit::SQLITE_LIMIT_ATTACHED, 0),
            (Limit::SQLITE_LIMIT_COLUMN, 1500),
        ] {
            conn.set_limit(limit, value).map_err(err)?;
        }
        register_functions(&conn).map_err(err)?;
        Ok(Engine {
            conn,
            tables: Vec::new(),
            names: compat::Names::default(),
            common: false,
            given: Default::default(),
            secrets: Secrets::default(),
            cells: 0,
        })
    }

    /// For common SQL, as `aegis_core::sql` runs it over the sheets.
    pub fn common() -> Result<Engine, String> {
        Ok(Engine { common: true, ..Engine::new()? })
    }

    fn charge(&mut self, rows: u64, cols: usize) -> Result<(), String> {
        self.cells = self.cells.saturating_add(rows.saturating_mul(cols as u64));
        if self.cells > MAX_CELLS {
            return Err(format!("the tables are too large for a query (limit {MAX_CELLS} cells)"));
        }
        Ok(())
    }

    /// Loads one sheet. Encrypted cells are `****` for queries and absent for writes.
    pub fn load_sheet(&mut self, sheet: &Sheet, def: Option<&TableDef>, secret: &SecretResults, for_write: bool) -> Result<(), String> {
        self.load_table(sheet, table_layout(sheet, def, secret), def, for_write)
    }

    /// Loads a sheet whose columns and first record are known.
    pub fn load_table(&mut self, sheet: &Sheet, mut layout: EngineTable, def: Option<&TableDef>, for_write: bool) -> Result<(), String> {
        if for_write {
            // only the declared columns of a DB table can be written
            layout.columns.retain(|c| !c.encrypted && def.is_none_or(|d| d.columns.iter().any(|x| x.name.eq_ignore_ascii_case(&c.name))));
        }
        if layout.columns.is_empty() {
            return Ok(());
        }
        // the cells of a locked column are not among the used ones
        let rows = sheet.blobs().map(|(at, _)| at.row + 1).fold(sheet.used_size().0, u64::max);
        self.charge(rows, layout.columns.len())?;
        // a column holding only TRUE / FALSE stays boolean when written back
        for c in layout.columns.iter_mut().filter(|c| c.ty == StrongType::Any && !c.encrypted) {
            let mut values = (layout.first_row..rows).map(|r| sheet.value(CellCoord::new(r, c.col))).filter(|v| !v.is_empty()).peekable();
            if values.peek().is_some() && values.all(|v| matches!(v, Value::Bool(_))) {
                c.ty = StrongType::Bool;
            }
        }
        let mut declarations = Vec::new();
        let mut affinities = Vec::new();
        for c in &layout.columns {
            let mut values = (layout.first_row..rows).map(|r| sheet.value(CellCoord::new(r, c.col)));
            let ty = if c.encrypted {
                "TEXT"
            } else if for_write {
                affinity(c.ty, &mut values)
            } else {
                query_affinity(c.ty, values)
            };
            let ty = match ty {
                TEXT_COLUMN if self.common => "TEXT",
                "COLLATE AEGIS_TEXT" if self.common => "",
                ty => ty,
            };
            affinities.push(ty);
            self.names.columns.insert(c.name.to_lowercase());
            self.names.decimals |= ty == DECIMAL_TEXT;
            // defaults apply to inserts that leave the column out
            let default = def
                .and_then(|d| d.columns.iter().find(|x| x.name.eq_ignore_ascii_case(&c.name)))
                .filter(|x| !x.default_value.is_empty())
                .map_or(String::new(), |x| format!(" DEFAULT '{}'", x.default_value.replace('\'', "''")));
            declarations.push(format!("{} {}{default}", quote(&c.name), declaration(ty)));
        }
        self.conn.execute_batch(&format!("CREATE TABLE {} ({})", quote(&layout.name), declarations.join(", "))).map_err(err)?;
        let names: Vec<String> = layout.columns.iter().map(|c| quote(&c.name)).collect();
        let marks = vec!["?"; layout.columns.len() + 1].join(", ");
        let insert = format!("INSERT INTO {} (rowid, {}) VALUES ({marks})", quote(&layout.name), names.join(", "));
        {
            let mut statement = self.conn.prepare(&insert).map_err(err)?;
            for r in layout.first_row..rows {
                let values: Vec<Value> = layout
                    .columns
                    .iter()
                    .map(|c| {
                        let at = CellCoord::new(r, c.col);
                        let v = sheet.value(at);
                        if c.encrypted && (!v.is_empty() || sheet.blob(at).is_some()) {
                            Value::text(if self.common { aegis_core::sql::REDACTED } else { "****" })
                        } else {
                            match v {
                                Value::Bool(b) if self.common => Value::int(i64::from(b)),
                                v => v,
                            }
                        }
                    })
                    .collect();
                if values.iter().all(Value::is_empty) {
                    continue;
                }
                let data = values.iter().zip(&affinities).map(|(v, ty)| if for_write { sql_value(v) } else { query_input(v, ty) });
                let row = std::iter::once(Sql::Integer(r as i64)).chain(data);
                statement.execute(rusqlite::params_from_iter(row)).map_err(err)?;
            }
        }
        self.tables.push(layout);
        Ok(())
    }

    /// A table from a range whose first row holds the column names.
    pub fn load_values(&mut self, name: &str, rows: &[Vec<Value>]) -> Result<(), String> {
        let header = rows.first().ok_or("a table needs a header row")?;
        self.charge(rows.len() as u64, header.len())?;
        let mut seen = HashSet::new();
        let columns: Vec<String> = header
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let mut n = if v.is_empty() { col_name(i as u32) } else { v.display() };
                while !seen.insert(n.to_lowercase()) {
                    n.push('_');
                }
                n
            })
            .collect();
        let affinities: Vec<_> = (0..columns.len()).map(|i| query_affinity(StrongType::Any, rows[1..].iter().map(|r| r[i].clone()))).collect();
        self.names.columns.extend(columns.iter().map(|c| c.to_lowercase()));
        self.names.decimals |= affinities.contains(&DECIMAL_TEXT);
        let declarations: Vec<_> = columns.iter().zip(&affinities).map(|(n, ty)| format!("{} {}", quote(n), declaration(ty))).collect();
        self.conn.execute_batch(&format!("CREATE TABLE {} ({})", quote(name), declarations.join(", "))).map_err(err)?;
        let marks = vec!["?"; columns.len()].join(", ");
        let mut statement = self.conn.prepare(&format!("INSERT INTO {} VALUES ({marks})", quote(name))).map_err(err)?;
        for row in &rows[1..] {
            if row.iter().all(Value::is_empty) {
                continue;
            }
            statement.execute(rusqlite::params_from_iter(row.iter().zip(&affinities).map(|(v, ty)| query_input(v, ty)))).map_err(err)?;
        }
        Ok(())
    }

    /// Access SQL as SQLite SQL, with the knowledge of which names are columns.
    pub fn translate(&self, sql: &str) -> Result<Translated, String> {
        if self.common {
            return compat::translate_common(sql, &self.names);
        }
        compat::translate_with(sql, &self.names)
    }

    /// A saved query usable by name inside other queries.
    pub fn create_view(&mut self, name: &str, sql: &str) -> Result<(), String> {
        let translated = self.translate(sql)?;
        let body = compat::parameters_as_calls(translated.sql.trim().trim_end_matches(';'), PARAMETER)?;
        self.conn.execute_batch(&format!("CREATE VIEW {} AS {body}", quote(name))).map_err(err)
    }

    /// The values of the parameters that saved queries ask for. SQLite binds none inside a view.
    fn give(&mut self, parameters: &[(String, Value)]) -> Result<(), String> {
        self.given = std::sync::Arc::new(parameters.to_vec());
        let given = std::panic::AssertUnwindSafe(self.given.clone());
        let call = move |ctx: &Context<'_>| {
            let name = text_of(&stored(ctx.get_raw(0)));
            parameter(&given, &name, true).map_err(|e| rusqlite::Error::UserFunctionError(e.into()))
        };
        self.conn.create_scalar_function(PARAMETER, 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, call).map_err(err)
    }

    /// Indexes for a query that runs another one for each of its records, where SQLite makes none
    /// of its own: on the keys and the columns compared with `=`.
    fn index_keys(&mut self, schema: &DbSchema, statements: &[&str]) -> Result<(), String> {
        let mut selects = 0;
        let mut compared: HashSet<String> = HashSet::new();
        for sql in statements {
            selects += compat::compared_columns(sql, &mut compared)?;
        }
        if selects < 2 {
            return Ok(());
        }
        let mut made = Vec::new();
        for t in &self.tables {
            let count: i64 = self.conn.query_row(&format!("SELECT COUNT(*) FROM {}", quote(&t.name)), [], |r| r.get(0)).map_err(err)?;
            if count < INDEXED_ROWS {
                continue;
            }
            let def = schema.table(&t.name);
            let keys = def.into_iter().flat_map(|d| d.primary_key.iter().chain(d.foreign_keys.iter().flat_map(|k| &k.columns)));
            compared.extend(keys.map(|k| k.to_lowercase()));
            for c in t.columns.iter().filter(|c| !c.encrypted && compared.contains(&c.name.to_lowercase())) {
                made.push(format!("CREATE INDEX {} ON {} ({});", quote(&format!("aegis index {}", made.len())), quote(&t.name), quote(&c.name)));
            }
        }
        self.conn.execute_batch(&made.concat()).map_err(err)
    }

    /// Gives this engine `DLookup`, `DCount`, `DSum`... over the tables and queries of `source`.
    pub fn attach_domains(&mut self, source: Engine) -> Result<(), String> {
        source.lock(false);
        let source = std::sync::Arc::new(std::sync::Mutex::new((source, HashMap::<String, Sql>::new())));
        for &(name, aggregate) in compat::DOMAIN_FUNCTIONS {
            let source = std::panic::AssertUnwindSafe(source.clone());
            let call = move |ctx: &Context<'_>| {
                let source = &source;
                let fail = |e: String| rusqlite::Error::UserFunctionError(format!("{name}: {e}").into());
                if !(2..=3).contains(&ctx.len()) {
                    return Err(fail("needs an expression, a table and an optional condition".into()));
                }
                let texts = (0..ctx.len()).map(|i| text_of(&stored(ctx.get_raw(i)))).collect::<Vec<_>>();
                let mut source = source.lock().map_err(|_| fail("an earlier call failed".into()))?;
                let key = format!("{aggregate}\x1f{}", texts.join("\x1f"));
                if let Some(known) = source.1.get(&key) {
                    return Ok(known.clone());
                }
                let found = source.0.domain(aggregate, &texts).map_err(fail)?;
                if source.1.len() < 100_000 {
                    source.1.insert(key, found.clone());
                }
                Ok(found)
            };
            self.conn.create_scalar_function(name, -1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, call).map_err(err)?;
        }
        Ok(())
    }

    /// One value of a table or query: `texts` are an expression, the name and perhaps a condition.
    fn domain(&self, aggregate: &str, texts: &[String]) -> Result<Sql, String> {
        let name = texts[1].trim();
        let name = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name).replace('`', "``");
        let condition = texts.get(2).map(|c| c.trim()).filter(|c| !c.is_empty());
        let what = if aggregate.is_empty() { format!("TOP 1 {}", texts[0]) } else { format!("{aggregate}({})", texts[0]) };
        let filter = condition.map_or_else(String::new, |c| format!(" WHERE {c}"));
        let sql = format!("SELECT {what} FROM `{name}`{filter}");
        self.secrets.check(&sql)?;
        let found = self.query(&self.translate(&sql)?, &[])?;
        Ok(found.rows.first().and_then(|r| r.first()).map_or(Sql::Null, |v| query_input(v, "")))
    }

    /// From here on only queries (and, for `write`, row changes) are accepted.
    pub fn lock(&self, write: bool) {
        self.conn.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive | AuthAction::Transaction { .. } => Authorization::Allow,
            AuthAction::Function { function_name } if !function_name.eq_ignore_ascii_case("load_extension") => Authorization::Allow,
            AuthAction::Insert { table_name } | AuthAction::Delete { table_name } if write && !table_name.starts_with("sqlite_") => Authorization::Allow,
            AuthAction::Update { table_name, .. } if write && !table_name.starts_with("sqlite_") => Authorization::Allow,
            _ => Authorization::Deny,
        }));
        let started = Instant::now();
        self.conn.progress_handler(10_000, Some(move || started.elapsed() > Duration::from_secs(20)));
    }

    fn bind(statement: &mut rusqlite::Statement<'_>, parameters: &[(String, Value)], for_query: bool) -> Result<(), String> {
        for i in 1..=statement.parameter_count() {
            let name = statement.parameter_name(i).map(|n| n[1..].to_string()).unwrap_or_else(|| i.to_string());
            statement.raw_bind_parameter(i, parameter(parameters, &name, for_query)?).map_err(err)?;
        }
        Ok(())
    }

    /// Runs one translated statement that returns rows.
    pub fn query(&self, translated: &Translated, parameters: &[(String, Value)]) -> Result<QueryResult, String> {
        let sql = translated.sql.trim().trim_end_matches(';');
        let mut statement = self.conn.prepare(sql).map_err(err)?;
        if !statement.readonly() {
            return Err("this query changes data: run it as an action query".into());
        }
        let (mut columns, declared): (Vec<_>, Vec<_>) =
            statement.columns().iter().map(|c| (compat::heading(c.name()), (c.decl_type() == Some(DECIMAL_TEXT), c.decl_type() == Some(YES_NO)))).unzip();
        translated.name_columns(&mut columns);
        Engine::bind(&mut statement, parameters, true)?;
        let mut rows = Vec::new();
        let mut found = statement.raw_query();
        while let Some(row) = found.next().map_err(err)? {
            let values = declared
                .iter()
                .enumerate()
                .map(|(i, &(decimal, yes_no))| {
                    let v = stored(row.get_ref(i)?);
                    if let (true, Sql::Integer(n @ -1..=1)) = (yes_no, &v) {
                        return Ok(Value::Bool(*n != 0));
                    }
                    if let Sql::Text(text) = &v {
                        if let Some(d) = decimal.then(|| Decimal128::parse(text)).flatten() {
                            return Ok(Value::dec(d));
                        }
                    }
                    Ok(cell_value(&v))
                })
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(err)?;
            rows.push(values);
            if rows.len().saturating_mul(columns.len()) > MAX_RESULT_CELLS {
                return Err("the result is too large".into());
            }
        }
        Ok(QueryResult { columns, rows })
    }

    /// Runs an action query and returns the number of rows it changed.
    pub fn execute(&self, translated: &Translated, parameters: &[(String, Value)]) -> Result<usize, String> {
        let sql = translated.sql.trim().trim_end_matches(';');
        let mut statement = self.conn.prepare(sql).map_err(err)?;
        Engine::bind(&mut statement, parameters, false)?;
        statement.raw_execute().map_err(err)
    }

    /// Every record of a loaded table by row id, in the order of its columns.
    pub fn records(&self, table: &EngineTable) -> Result<BTreeMap<i64, Vec<Sql>>, String> {
        let names: Vec<String> = table.columns.iter().map(|c| quote(&c.name)).collect();
        let sql = format!("SELECT rowid, {} FROM {}", names.join(", "), quote(&table.name));
        let mut statement = self.conn.prepare(&sql).map_err(err)?;
        let mut rows = statement.query([]).map_err(err)?;
        let mut out = BTreeMap::new();
        while let Some(row) = rows.next().map_err(err)? {
            let id: i64 = row.get(0).map_err(err)?;
            let values = (1..=table.columns.len()).map(|i| row.get_ref(i).map(stored)).collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
            out.insert(id, values);
        }
        Ok(out)
    }
}

/// An engine holding every sheet and saved query the SQL mentions.
pub fn load_for(wb: &Workbook, schema: &DbSchema, sql: &str, for_write: bool, parameters: &[(String, Value)]) -> Result<Engine, String> {
    load_nested(wb, schema, sql, for_write, parameters, 0)
}

fn load_nested(wb: &Workbook, schema: &DbSchema, sql: &str, for_write: bool, parameters: &[(String, Value)], depth: usize) -> Result<Engine, String> {
    let mut engine = Engine::new()?;
    engine.give(parameters)?;
    let mut pending = compat::mentioned_names(sql)?;
    let mut seen = HashSet::new();
    let mut views = Vec::new();
    let secret = wb.secret_results();
    while let Some(name) = pending.pop() {
        if !seen.insert(name.to_lowercase()) {
            continue;
        }
        if let Some(sheet) = wb.sheets().iter().find(|s| s.name.eq_ignore_ascii_case(&name)) {
            if !engine.tables.iter().any(|t| t.name == sheet.name) {
                engine.load_sheet(sheet, schema.table(&sheet.name), &secret, for_write)?;
            }
        } else if let Some(query) = schema.query(&name) {
            pending.extend(compat::mentioned_names(&query.sql)?);
            views.push(query.clone());
            if views.len() > 50 {
                return Err("the saved queries are nested too deeply".into());
            }
        }
    }
    // DLookup and the like read the same tables through an engine of their own
    let mut domains = depth == 0 && compat::uses_domains(sql)?;
    for query in &views {
        domains |= compat::uses_domains(&query.sql)?;
    }
    if domains {
        if depth == 3 {
            return Err("DLookup and the other D functions are nested too deeply".into());
        }
        let mut source = load_nested(wb, schema, sql, for_write, parameters, depth + 1)?;
        source.secrets = Secrets::collect(wb, schema, sql)?.0;
        engine.attach_domains(source)?;
    }
    let statements: Vec<&str> = std::iter::once(sql).chain(views.iter().map(|q| q.sql.as_str())).collect();
    engine.index_keys(schema, &statements)?;
    // inner queries first
    for query in views.iter().rev() {
        let added = if compat::statement_kind(&query.sql)? == "TRANSFORM" {
            // a view cannot hold a crosstab: its result becomes a table
            crate::query::run_on(&engine, &query.sql, parameters).and_then(|r| engine.load_values(&query.name, &r.to_table()))
        } else {
            engine.create_view(&query.name, &query.sql)
        };
        added.map_err(|e| format!("saved query '{}': {e}", query.name))?;
    }
    Ok(engine)
}
