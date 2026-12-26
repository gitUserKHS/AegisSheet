//! Excel's database functions (`DSUM` ...), byte-counting text functions for Korean text
//! (`LEFTB` ...), `NUMBERSTRING`, `CELL` and a few statistics.

use super::eval::{to_date, to_number, Evaluator, Rect, R};
use super::functions::{self, combinations, criterion_match};
use super::functions_more::{at, need, num, opt, scalar_fn, text};
use super::math as special;
use super::numfmt;
use super::parser::{parse_formula, Expr};
use super::rewrite;
use crate::present::{CellStyle, HAlign};
use crate::value::{col_name, parse_input, CellCoord, ErrorCode, Value};

/// Name, fewest and most arguments (parameter hints are in `signatures.rs`).
pub const SPECS: &[(&str, usize, usize)] = &[
    ("DAVERAGE", 3, 3),
    ("DCOUNT", 3, 3),
    ("DCOUNTA", 3, 3),
    ("DGET", 3, 3),
    ("DMAX", 3, 3),
    ("DMIN", 3, 3),
    ("DPRODUCT", 3, 3),
    ("DSTDEV", 3, 3),
    ("DSTDEVP", 3, 3),
    ("DSUM", 3, 3),
    ("DVAR", 3, 3),
    ("DVARP", 3, 3),
    ("ASC", 1, 1),
    ("DBCS", 1, 1),
    ("LEFTB", 1, 2),
    ("RIGHTB", 1, 2),
    ("MIDB", 3, 3),
    ("FINDB", 2, 3),
    ("SEARCHB", 2, 3),
    ("REPLACEB", 4, 4),
    ("NUMBERSTRING", 2, 2),
    ("DATESTRING", 1, 1),
    ("CELL", 1, 2),
    ("GETPIVOTDATA", 2, 254),
    ("ACOTH", 1, 1),
    ("BINOM.DIST.RANGE", 3, 4),
    ("PROB", 3, 4),
    ("ERF.PRECISE", 1, 1),
    ("ERFC.PRECISE", 1, 1),
    ("GAMMALN.PRECISE", 1, 1),
];

pub fn call(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    let &(_, min, max) = SPECS.iter().find(|s| s.0 == name)?;
    if a.len() < min || a.len() > max {
        return Some(Value::err(ErrorCode::Value));
    }
    let r = match name {
        "DAVERAGE" | "DCOUNT" | "DCOUNTA" | "DGET" | "DMAX" | "DMIN" | "DPRODUCT" | "DSTDEV" | "DSTDEVP" | "DSUM" | "DVAR" | "DVARP" => database(ev, name, a),
        "CELL" => cell(ev, a),
        "GETPIVOTDATA" => pivot_data(ev, a),
        "PROB" => prob(ev, a),
        // the last argument left empty is as if it were not there, a blank cell is 0
        "BINOM.DIST.RANGE" if matches!(a.get(3), Some(Expr::Missing)) => return call(ev, name, &a[..3]),
        _ => {
            return Some(ev.lift(a, &|v| match v.iter().find_map(Value::error) {
                Some(e) => Err(e),
                None => scalar(name, v),
            }))
        }
    };
    Some(r.unwrap_or_else(Value::Error))
}

/// Reads the source of the pivot table, so the answer is never older than the source.
fn pivot_data(ev: &mut Evaluator, a: &[Expr]) -> R {
    let table = ev.as_ref(&a[1]).ok_or(ErrorCode::Ref)??;
    let p = ev.host.pivot_table(&table.sheet, CellCoord::new(table.r0, table.c0)).ok_or(ErrorCode::Ref)?;
    if !a.len().is_multiple_of(2) {
        return Err(ErrorCode::Value);
    }
    let p = {
        let used = ev.host.used_rows(&p.source_sheet);
        p.within(used)
    };
    let s = p.source;
    ev.note_dynamic(&Rect { sheet: p.source_sheet.clone(), r0: s.r0, c0: s.c0, r1: s.r1, c1: s.c1 })?;
    let host = ev.host;
    let cell = |r: u64, c: u32| host.cell(&p.source_sheet, CellCoord::new(r, c));
    let title = |c: u32| if p.names_as_titles { host.column_title(&p.source_sheet, c) } else { cell(s.r0, c).display() };
    let asked: Vec<Expr> = a.iter().take(1).chain(&a[2..]).cloned().collect();
    Ok(ev.lift(&asked, &|v| {
        if let Some(e) = v.iter().find_map(Value::error) {
            return Err(e);
        }
        let items: Vec<(String, Value)> = v[1..].chunks(2).map(|x| (x[0].display(), x[1].clone())).collect();
        p.lookup(&title, &cell, &v[0].display(), &items)
    }))
}

// ---- database functions --------------------------------------------------------------------------

/// What one cell of the criteria area asks of a record.
enum Test {
    /// the value of a field against an operand
    Field(usize, &'static str, Value),
    /// a field that starts with a text (which may have wildcards)
    Starts(usize, String),
    /// a formula written for the first record
    Formula(String, String),
    Never,
}

fn field_test(field: usize, v: &Value) -> Test {
    let Value::Text(s) = v else { return Test::Field(field, "=", v.clone()) };
    let op = ["<=", ">=", "<>", "<", ">", "="].into_iter().find(|o| s.starts_with(o));
    let rest = &s[op.map_or(0, str::len)..];
    match (op, parse_input(rest)) {
        (None, Value::Text(_) | Value::Empty) => Test::Starts(field, format!("{rest}*")),
        (op, Value::Text(_) | Value::Empty) => Test::Field(field, op.unwrap_or("="), Value::text(rest)),
        (op, operand) => Test::Field(field, op.unwrap_or("="), operand),
    }
}

fn database(ev: &mut Evaluator, name: &str, a: &[Expr]) -> R {
    let db = ev.table(&a[0])?;
    let crit = ev.table(&a[2])?;
    if db.rows < 1 || crit.rows < 2 {
        return Err(ErrorCode::Value);
    }
    let titles: Vec<String> = (0..db.cols).map(|c| db.at(0, c).text_value().trim().to_lowercase()).collect();
    let find = |t: &str| {
        let t = t.trim().to_lowercase();
        titles.iter().position(|x| *x == t && !t.is_empty())
    };
    let field = match &a[1] {
        Expr::Missing if name.starts_with("DCOUNT") => None,
        e => Some(match ev.scalar(e) {
            Value::Error(x) => return Err(x),
            Value::Empty if name.starts_with("DCOUNT") => usize::MAX,
            Value::Text(t) => find(&t).ok_or(ErrorCode::Value)?,
            v => match to_number(&v)?.trunc() {
                n if n >= 1.0 && n <= db.cols as f64 => n as usize - 1,
                _ => return Err(ErrorCode::Value),
            },
        }),
    }
    .filter(|f| *f != usize::MAX);
    // the criteria: any row whose cells all hold
    let area = ev.as_ref(&a[2]).and_then(Result::ok);
    let shown_titles = area.as_ref().map_or(0, |r| crit.rows as u64 - r.rows().min(crit.rows as u64));
    let mut rows: Vec<Vec<Test>> = Vec::new();
    for r in 1..crit.rows {
        let mut tests = Vec::new();
        for c in 0..crit.cols {
            let v = crit.at(r, c);
            let title = crit.at(0, c).text_value();
            let formula = area.as_ref().and_then(|x| {
                let at = CellCoord::new(x.r0 + r as u64 - shown_titles, x.c0 + c as u32);
                ev.host.formula_text(&x.sheet, at).map(|f| Test::Formula(x.sheet.clone(), f))
            });
            match (find(&title), formula) {
                (Some(f), _) if !v.is_empty() => tests.push(field_test(f, v)),
                (None, Some(f)) => tests.push(f),
                (None, None) if !v.is_empty() => tests.push(if matches!(v, Value::Bool(true)) { continue } else { Test::Never }),
                _ => {}
            }
        }
        rows.push(tests);
    }
    let mut found = Vec::new();
    for r in 1..db.rows {
        let mut any = false;
        for tests in &rows {
            let mut all = true;
            for t in tests {
                all = match t {
                    Test::Field(f, op, operand) => {
                        let v = db.at(r, *f);
                        match operand {
                            // `=` and `<>` alone ask for blank cells and for filled ones
                            Value::Text(s) if s.is_empty() && *op == "=" => v.is_empty(),
                            Value::Text(s) if s.is_empty() && *op == "<>" => !v.is_empty(),
                            _ => criterion_match(op, operand, v),
                        }
                    }
                    Test::Starts(f, s) => criterion_match("=", &Value::text(s.as_str()), db.at(r, *f)),
                    Test::Formula(sheet, f) => record_formula(ev, sheet, f, r as i64 - 1)?,
                    Test::Never => false,
                };
                if !all {
                    break;
                }
            }
            if all {
                any = true;
                break;
            }
        }
        if any {
            found.push(r);
        }
    }
    let Some(field) = field else { return Ok(Value::int(found.len() as i64)) };
    let values = found.iter().map(|r| db.at(*r, field).clone());
    match name {
        "DCOUNTA" => return Ok(Value::int(values.filter(|v| !v.is_empty()).count() as i64)),
        "DGET" => {
            return match found.len() {
                0 => Err(ErrorCode::Value),
                1 => Ok(db.at(found[0], field).clone()),
                _ => Err(ErrorCode::Num),
            }
        }
        _ => {}
    }
    let mut numbers = Vec::new();
    for v in values {
        match v {
            Value::Error(e) if name != "DCOUNT" => return Err(e),
            v if v.is_numeric() || matches!(v, Value::Date(_)) => numbers.push(vec![Expr::Lit(v)]),
            _ => {}
        }
    }
    if name == "DCOUNT" || (numbers.is_empty() && matches!(name, "DSUM" | "DMAX" | "DMIN" | "DPRODUCT")) {
        return Ok(Value::int(numbers.len() as i64));
    }
    if numbers.is_empty() {
        return Err(ErrorCode::DivZero);
    }
    Ok(functions::call(ev, &name[1..], &[Expr::Array(numbers)]).unwrap_or_else(|| Value::err(ErrorCode::Name)))
}

/// A criterion written as a formula about the first record, asked of the record `down` rows below.
fn record_formula(ev: &mut Evaluator, sheet: &str, formula: &str, down: i64) -> Result<bool, ErrorCode> {
    let moved = rewrite::translate(formula, down, 0);
    let e = parse_formula(moved.trim_start_matches('=')).map_err(|_| ErrorCode::Value)?;
    let home = std::mem::replace(&mut ev.sheet, sheet.to_string());
    let mut refs = Vec::new();
    rewrite::map_refs(&moved, &mut |r| {
        refs.push(r.clone());
        rewrite::Edit::Keep
    });
    let noted = refs.iter().try_for_each(|r| {
        let rect = ev.rect(r)?;
        ev.note_dynamic(&rect)
    });
    let v = noted.map(|()| ev.scalar(&e));
    ev.sheet = home;
    match v? {
        Value::Error(_) | Value::Text(_) | Value::Empty => Ok(false),
        v => v.truthy(),
    }
}

// ---- information ---------------------------------------------------------------------------------

fn cell(ev: &mut Evaluator, a: &[Expr]) -> R {
    let what = ev.text(&a[0])?.trim().to_lowercase();
    let (sheet, at) = match a.get(1) {
        Some(e) => {
            let r = ev.as_ref(e).ok_or(ErrorCode::Value)??;
            (r.sheet, CellCoord::new(r.r0, r.c0))
        }
        None => (ev.sheet.clone(), ev.cell.ok_or(ErrorCode::Value)?),
    };
    Ok(match what.as_str() {
        "row" => Value::int(at.row as i64 + 1),
        "col" => Value::int(i64::from(at.col) + 1),
        "address" => {
            let here = if sheet.eq_ignore_ascii_case(&ev.sheet) { String::new() } else { rewrite::sheet_prefix(&sheet) };
            Value::text(format!("{here}${}${}", col_name(at.col), at.row + 1))
        }
        "contents" => match ev.host.cell(&sheet, at).scalar() {
            Value::Empty => Value::int(0),
            v => v,
        },
        "type" => Value::text(match ev.host.cell(&sheet, at) {
            Value::Empty => "b",
            Value::Text(_) => "l",
            _ => "v",
        }),
        "color" | "format" | "parentheses" | "prefix" | "protect" | "width" => ev.host.cell_look(&sheet, at, &what).ok_or(ErrorCode::NA)?,
        // the name of the file is known to no formula here
        "filename" => return Err(ErrorCode::NA),
        _ => return Err(ErrorCode::Value),
    })
}

/// `CELL("format")` and its neighbours for a number format and an alignment.
pub fn look_info(what: &str, st: &CellStyle, width_px: u32, value: &Value) -> Option<Value> {
    let format = match value {
        // a date without a format of its own is shown as one
        Value::Date(_) if st.num_format.is_empty() => "yyyy-mm-dd",
        _ => st.num_format.as_str(),
    };
    Some(match what {
        "format" => Value::text(format_code(format)),
        // negative numbers in a colour, or in brackets
        "color" => Value::int(i64::from(format.split(';').nth(1).is_some_and(|s| s.trim_start().starts_with('[') && !s.trim_start().starts_with("[$")))),
        "parentheses" => Value::int(i64::from(format.split(';').next().is_some_and(|s| s.contains('(')))),
        "prefix" => Value::text(match st.align {
            _ if !value.is_text() => "",
            HAlign::Right => "\"",
            HAlign::Center => "^",
            _ => "'",
        }),
        "protect" => Value::int(i64::from(!st.unlocked)),
        "width" => Value::int((f64::from(width_px) - 5.0).max(0.0) as i64 / 7),
        _ => return None,
    })
}

/// `CELL("format")` codes of Excel for a number format.
fn format_code(pattern: &str) -> String {
    let first = pattern.split(';').next().unwrap_or("");
    let plain: String = first.chars().filter(|c| !matches!(c, '"' | '\\' | '_' | '*' | ' ')).collect();
    let low = plain.to_lowercase();
    if plain.is_empty() || low == "general" || plain == "G/표준" {
        return "G".into();
    }
    let has = |c: char| low.contains(c);
    if has('h') || (has('s') && has('m')) {
        return match (has('s'), has('/') && has('p')) {
            (true, true) => "D6",
            (false, true) => "D7",
            (true, false) => "D8",
            (false, false) => "D9",
        }
        .into();
    }
    if has('y') || has('d') {
        return match (has('y'), has('m'), has('d')) {
            (true, _, true) => "D1",
            (true, ..) => "D3",
            _ => "D2",
        }
        .into();
    }
    if !low.contains(['0', '#']) {
        return "G".into();
    }
    let places = plain.split_once('.').map_or(0, |(_, f)| f.chars().take_while(|c| matches!(c, '0' | '#')).count());
    let kind = if low.contains("e+") || low.contains("e-") {
        "S"
    } else if has('%') {
        "P"
    } else if plain.contains(['$', '₩', '¥', '€', '원']) {
        "C"
    } else if plain.contains(',') {
        ","
    } else {
        "F"
    };
    format!("{kind}{places}{}", if pattern.to_lowercase().contains("[red]") || pattern.contains("[빨강]") { "-" } else { "" })
}

// ---- text by bytes -------------------------------------------------------------------------------

/// A text as cells of one byte; the two halves of a wide character carry it and nothing.
fn bytes(s: &str) -> Vec<(char, u8)> {
    s.chars().flat_map(|c| if c.is_ascii() { vec![(c, 0)] } else { vec![(c, 1), (c, 2)] }).collect()
}

/// Half a character left at a cut becomes a space, as in Excel.
fn from_bytes(b: &[(char, u8)]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            (c, 0) => out.push(c),
            (c, 1) if b.get(i + 1).is_some_and(|n| n.1 == 2) => {
                out.push(c);
                i += 1;
            }
            _ => out.push(' '),
        }
        i += 1;
    }
    out
}

fn count_arg(v: &[Value], i: usize, default: f64, least: f64) -> Result<usize, ErrorCode> {
    let n = opt(v, i, default)?.floor();
    if n < least || n > 2_147_483_647.0 {
        return Err(ErrorCode::Value);
    }
    Ok(n.min(1e9) as usize)
}

/// The two widths of a character: `ASC` makes Latin letters, digits and marks narrow, `DBCS` wide.
fn wide(c: char) -> char {
    match c {
        ' ' => '\u{3000}',
        '!'..='~' => char::from_u32(c as u32 + 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

fn narrow(c: char) -> char {
    match c {
        '\u{3000}' => ' ',
        '！'..='～' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

fn scalar(name: &str, v: &[Value]) -> R {
    Ok(match name {
        "ASC" => Value::text(text(&v[0])?.chars().map(narrow).collect::<String>()),
        "DBCS" => Value::text(text(&v[0])?.chars().map(wide).collect::<String>()),
        "LEFTB" | "RIGHTB" => {
            let b = bytes(&text(&v[0])?);
            let n = count_arg(v, 1, 1.0, 0.0)?.min(b.len());
            Value::text(from_bytes(if name == "LEFTB" { &b[..n] } else { &b[b.len() - n..] }))
        }
        "MIDB" => {
            let b = bytes(&text(&v[0])?);
            let from = (count_arg(v, 1, 0.0, 1.0)? - 1).min(b.len());
            let to = (from + count_arg(v, 2, 0.0, 0.0)?).min(b.len());
            Value::text(from_bytes(&b[from..to]))
        }
        "REPLACEB" => {
            let b = bytes(&text(&v[0])?);
            let from = (count_arg(v, 1, 0.0, 1.0)? - 1).min(b.len());
            let to = (from + count_arg(v, 2, 0.0, 0.0)?).min(b.len());
            Value::text(format!("{}{}{}", from_bytes(&b[..from]), text(&v[3])?, from_bytes(&b[to..])))
        }
        "FINDB" | "SEARCHB" => {
            let hay = text(&v[1])?;
            let start = count_arg(v, 2, 1.0, 1.0)?;
            let b = bytes(&hay);
            if start > b.len() + 1 {
                return Err(ErrorCode::Value);
            }
            // the character the byte belongs to
            let skip = b[..start - 1].iter().filter(|x| x.1 != 1).count();
            let found = functions::find_text(&[v[0].clone(), v[1].clone(), Value::int(skip as i64 + 1)], name == "SEARCHB")?;
            let n = to_number(&found)? as usize;
            Value::int(hay.chars().take(n - 1).map(|c| if c.is_ascii() { 1 } else { 2 }).sum::<i64>() + 1)
        }
        "NUMBERSTRING" => {
            let kind = at(v, 1)?.trunc();
            need((1.0..=3.0).contains(&kind) && at(v, 0)? >= 0.0)?;
            Value::text(numfmt::number_words(&v[0], at(v, 0)?, kind as u8))
        }
        "DATESTRING" => {
            let d = match &v[0] {
                Value::Date(d) => Value::Date(*d),
                x => Value::Date(to_date(x).map_err(|_| ErrorCode::Value)?),
            };
            Value::text(numfmt::format_pattern(&d, "yy\"년\"mm\"월\"dd\"일\""))
        }
        "ACOTH" => {
            let x = at(v, 0)?;
            need(x.abs() > 1.0)?;
            return num(0.5 * ((x + 1.0) / (x - 1.0)).ln());
        }
        "BINOM.DIST.RANGE" => {
            let (n, p, from) = (at(v, 0)?.floor(), at(v, 1)?, at(v, 2)?.floor());
            let to = if v.len() > 3 { at(v, 3)?.trunc() } else { from };
            need((0.0..=1e6).contains(&n) && (0.0..=1.0).contains(&p) && from >= 0.0 && from <= to && to <= n)?;
            let term = |k: f64| {
                if p == 0.0 || p == 1.0 {
                    return f64::from(k == n * p);
                }
                if n < 1000.0 {
                    return combinations(n, k) * p.powf(k) * (1.0 - p).powf(n - k);
                }
                (special::ln_gamma(n + 1.0) - special::ln_gamma(k + 1.0) - special::ln_gamma(n - k + 1.0) + k * p.ln() + (n - k) * (1.0 - p).ln()).exp()
            };
            return num((from as u64..=to as u64).map(|k| term(k as f64)).sum());
        }
        // ERF.PRECISE, ERFC.PRECISE, GAMMALN.PRECISE
        _ => return num(scalar_fn(name.trim_end_matches(".PRECISE")).ok_or(ErrorCode::Name)?(v)?),
    })
}

/// Probability that a value of `x` lies between two limits.
fn prob(ev: &mut Evaluator, a: &[Expr]) -> R {
    let (x, p) = (ev.array(&a[0])?, ev.array(&a[1])?);
    let lower = ev.number(&a[2])?;
    let upper = ev.number_or(a, 3, lower)?;
    if x.data.len() != p.data.len() {
        return Err(ErrorCode::NA);
    }
    let (mut total, mut sum) = (0.0, 0.0);
    for (x, p) in x.data.iter().zip(&p.data) {
        if !x.is_numeric() || !p.is_numeric() {
            continue;
        }
        let (x, p) = (to_number(x)?, to_number(p)?);
        need(p > 0.0 && p <= 1.0)?;
        total += p;
        if x >= lower && x <= upper {
            sum += p;
        }
    }
    need((total - 1.0).abs() < 1e-7)?;
    num(sum)
}
