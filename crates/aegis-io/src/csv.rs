//! Hardened CSV import and export (RFC 4180).
//!
//! Import: size, field and column limits; UTF-8 BOM removed; non-UTF-8 text (CP949 from a Korean
//! Excel) converted from the system code page; column types inferred without damaging codes such
//! as `00123`. Fields that look like formulas (`=cmd|...`, `@x`, `+82-...`) are stored as text and
//! never evaluated. Export neutralises such fields with a leading `'`.

use aegis_core::formula::functions::read_typed;
use aegis_core::present::CellStyle;
use aegis_core::value::{excess_fraction, parse_typed, plain_number, StrongType};
use aegis_core::{CellCoord, ColumnSchema, IsoDate, Value, Workbook, LOCKED_TEXT};
use aegis_security::guard::is_formula_injection;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct ImportOptions {
    pub max_file_bytes: usize,
    pub max_field_bytes: usize,
    pub max_columns: usize,
    pub has_header: bool,
    pub infer_types: bool,
    /// zero-based column -> type, checked before the sheet is replaced
    pub column_types: BTreeMap<u32, StrongType>,
    /// columns of a data contract: a column with the same title takes the type and unit from here
    /// instead of guessing them, and a field that does not fit stays text for the check to report
    pub contract: Vec<ColumnSchema>,
}

impl Default for ImportOptions {
    fn default() -> Self {
        ImportOptions {
            max_file_bytes: 512 << 20,
            max_field_bytes: 65536,
            max_columns: 1024,
            has_header: true,
            infer_types: true,
            column_types: BTreeMap::new(),
            contract: Vec::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct ImportReport {
    pub rows: u64,
    pub cols: u32,
    /// formula-like fields kept as text
    pub formula_like_fields: u64,
    pub converted_from_ansi: bool,
    pub warnings: Vec<String>,
}

/// Splits CSV text into records.
pub fn parse_records(text: &str, opts: &ImportOptions) -> Result<Vec<Vec<String>>, String> {
    parse_prefix(text, opts, usize::MAX, false)
}

/// Reads up to `limit` complete records from a preview. If the buffer
/// ends mid-record, keep the preceding rows without accepting a partial row.
pub fn parse_prefix(text: &str, opts: &ImportOptions, limit: usize, truncated: bool) -> Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    if limit == 0 {
        return Ok(rows);
    }
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        started |= !matches!(c, '\r' | '\n');
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' if field.is_empty() => quoted = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                    if row.len() >= opts.max_columns {
                        return Err(format!("more than {} columns", opts.max_columns));
                    }
                }
                '\r' | '\n' => {
                    if c == '\r' && chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    if started {
                        if row.len() > opts.max_columns {
                            return Err(format!("more than {} columns", opts.max_columns));
                        }
                        rows.push(std::mem::take(&mut row));
                        if rows.len() == limit {
                            return Ok(rows);
                        }
                        started = false;
                    }
                    row.clear();
                }
                c => field.push(c),
            }
        }
        if field.len() > opts.max_field_bytes {
            return Err(format!("a field is larger than {} bytes (possible DoS)", opts.max_field_bytes));
        }
    }
    if truncated {
        return Ok(rows);
    }
    if quoted {
        return Err("malformed CSV: unterminated quoted field".into());
    }
    if started {
        if row.len() >= opts.max_columns {
            return Err(format!("more than {} columns", opts.max_columns));
        }
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

/// Typed parse of one field: Any keeps exact decimals and falls back to text.
fn field_value(raw: &str, ty: StrongType, schema: &ColumnSchema) -> Value {
    if ty == StrongType::Decimal128 && excess_fraction(raw) {
        return Value::text(raw);
    }
    parse_typed(raw, ty, schema.unit.as_ref()).unwrap_or_else(|_| Value::text(raw))
}

/// Digits that carry the value of a number: 0.00120 has 3.
fn significant_digits(v: &str) -> usize {
    let mantissa = v.split(['e', 'E']).next().unwrap_or(v);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_start_matches('0');
    if mantissa.contains('.') {
        digits.trim_end_matches('0').len()
    } else {
        digits.len()
    }
}

fn infer(rows: &[Vec<String>], c: usize) -> StrongType {
    let (mut any, mut int, mut dec, mut date, mut code, mut unit) = (false, true, true, true, false, false);
    // numbers with more digits than Decimal128 keeps, or with an exponent
    let (mut double, mut scientific, mut plain) = (true, false, false);
    for r in rows {
        let Some(v) = r.get(c).map(|v| v.trim()).filter(|v| !v.is_empty()) else { continue };
        any = true;
        let b = v.as_bytes();
        if b.len() >= 2 && b[0] == b'0' && b[1].is_ascii_digit() {
            code = true;
        }
        if IsoDate::parse(v).is_none() {
            date = false;
        }
        if parse_typed(v, StrongType::Int64, None).is_err() {
            int = false;
        }
        match parse_typed(v, StrongType::Decimal128, None) {
            Ok(d) if !excess_fraction(v) => unit |= d.unit().is_some_and(|u| !u.is_empty()),
            _ => dec = false,
        }
        if plain_number(v).is_none() || significant_digits(v) > 17 {
            double = false;
        } else if let Some((mantissa, exponent)) = v.split_once(['e', 'E']) {
            // 5E3 alone may be a code, 7.2e-05 is not
            scientific |= mantissa.contains('.') || exponent.starts_with(['+', '-']);
            plain = true;
        }
    }
    match () {
        _ if !any => StrongType::Any,
        _ if code => StrongType::String,
        _ if unit => StrongType::Any,
        _ if date => StrongType::IsoDate,
        _ if int => StrongType::Int64,
        _ if dec => StrongType::Decimal128,
        _ if double && (scientific || !plain) => StrongType::Double,
        _ => StrongType::String,
    }
}

/// A column of amounts as people write them (`"1,000"`, `₩2,500`, `(300)`) or of dates such as
/// `2026/1/5`: its type, and the input and number format of every field. `None` when a single field
/// is anything else.
#[allow(clippy::type_complexity)]
fn written(rows: &[Vec<String>], c: usize) -> Option<(StrongType, Vec<Option<(String, String)>>)> {
    let (mut amounts, mut dates, mut plain) = (false, false, false);
    let mut fields = Vec::with_capacity(rows.len());
    for r in rows {
        let Some(v) = r.get(c).map(|v| v.trim()).filter(|v| !v.is_empty()) else {
            fields.push(None);
            continue;
        };
        let (input, format) = match read_typed(v) {
            Some(f) => f,
            None if IsoDate::parse(v).is_some() => (v.to_string(), String::new()),
            // a plain number between them; 007 and 010-12 are codes
            None if plain_number(v).is_some() && !v.contains(['e', 'E']) => (v.trim_start_matches('+').to_string(), String::new()),
            None => return None,
        };
        if IsoDate::parse(&input).is_some() {
            dates = true;
        } else if format.contains("#,##0") || v.starts_with('(') {
            amounts = true;
        } else if !format.is_empty() {
            return None;
        } else {
            plain = true;
        }
        fields.push(Some((input, format)));
    }
    match (amounts, dates) {
        (true, false) => Some((StrongType::Any, fields)),
        // the text of a date is all a date column needs
        (false, true) if !plain => Some((StrongType::IsoDate, fields.into_iter().map(|f| f.map(|(input, _)| (input, String::new()))).collect())),
        _ => None,
    }
}

/// Imports CSV bytes into `sheet` (created, or replaced when it exists).
pub fn import(wb: &mut Workbook, sheet: &str, bytes: &[u8], opts: &ImportOptions) -> Result<ImportReport, String> {
    let mut rep = ImportReport::default();
    if bytes.len() > opts.max_file_bytes {
        return Err(format!("the CSV is larger than {} MiB", opts.max_file_bytes >> 20));
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let text = match std::str::from_utf8(bytes) {
        Ok(t) => t.to_string(),
        Err(_) => {
            let t = aegis_security::fs::ansi_to_utf8(bytes).ok_or("the CSV is neither UTF-8 nor text in the system code page")?;
            rep.converted_from_ansi = true;
            rep.warnings.push("converted from the system code page (e.g. CP949) to UTF-8".into());
            t
        }
    };
    let rows = parse_records(&text, opts)?;
    let ncols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if opts.column_types.keys().next_back().is_some_and(|c| *c as usize >= ncols) {
        return Err("a column type was given for a column outside the CSV".into());
    }
    let (header, data): (Option<&Vec<String>>, &[Vec<String>]) =
        if opts.has_header && !rows.is_empty() { (Some(&rows[0]), &rows[1..]) } else { (None, &rows[..]) };
    let mut schemas = Vec::with_capacity(ncols);
    // columns read the way typed text is, with the input and number format of every field
    let mut read: BTreeMap<usize, Vec<Option<(String, String)>>> = BTreeMap::new();
    for c in 0..ncols {
        let mut cs = ColumnSchema::new(c as u32);
        cs.name = header.and_then(|h| h.get(c)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Col{}", c + 1));
        let agreed = opts.contract.iter().find(|k| k.ty != StrongType::Any && k.name.trim().to_lowercase() == cs.name.trim().to_lowercase());
        cs.ty = match opts.column_types.get(&(c as u32)) {
            Some(t) => {
                if let Some((i, _)) = data.iter().enumerate().find(|(_, r)| r.get(c).is_some_and(|v| !v.is_empty() && parse_typed(v, *t, None).is_err())) {
                    return Err(format!("record {} column '{}' does not fit {}", i + 1 + header.is_some() as usize, cs.name, t.as_str()));
                }
                *t
            }
            None if agreed.is_some() => {
                cs.unit = agreed.and_then(|k| k.unit.clone());
                agreed.map_or(StrongType::Any, |k| k.ty)
            }
            None if opts.infer_types => match infer(data, c) {
                StrongType::String => {
                    let (ty, formats) = written(data, c).unwrap_or((StrongType::String, Vec::new()));
                    if ty != StrongType::String {
                        let what = if ty == StrongType::IsoDate { "dates" } else { "numbers with separators or currency signs" };
                        rep.warnings.push(format!("column '{}': {what} read as values", cs.name));
                        read.insert(c, formats);
                    }
                    ty
                }
                ty => ty,
            },
            None => StrongType::Any,
        };
        schemas.push(cs);
    }
    let fields = data.iter().flat_map(|r| r.iter().enumerate());
    rep.formula_like_fields = fields.filter(|(c, f)| is_formula_injection(f) && !read.contains_key(c)).count() as u64;
    if rep.formula_like_fields > 0 {
        rep.warnings.push(format!("{} formula-like field(s) kept as plain text (never evaluated)", rep.formula_like_fields));
    }
    let si = wb.replace_sheet(sheet)?;
    let sh = &mut wb.sheets_mut()[si];
    sh.columns = schemas;
    for (r, row) in data.iter().enumerate() {
        for (c, raw) in row.iter().enumerate() {
            if raw.is_empty() {
                continue;
            }
            if let Some((input, format)) = read.get(&c).and_then(|f| f[r].clone()) {
                let at = CellCoord::new(r as u64, c as u32);
                sh.put_value(at, input.clone(), aegis_core::value::parse_input(&input));
                if !format.is_empty() {
                    sh.look.styles.set(at, CellStyle { num_format: format, ..Default::default() });
                }
                continue;
            }
            let cs = &sh.columns[c];
            let v = if is_formula_injection(raw) { Value::text(raw.as_str()) } else { field_value(raw, cs.ty, cs) };
            let input = aegis_core::value::input_text(&v);
            sh.put_value(CellCoord::new(r as u64, c as u32), input, v);
        }
    }
    rep.rows = data.len() as u64;
    rep.cols = ncols as u32;
    wb.recalc();
    Ok(rep)
}

/// Quotes a CSV field when needed; `guard` prefixes formula-like fields with `'`.
pub fn escape_field(s: &str, guard: bool) -> String {
    // a lone dash, as reports write for nothing, starts no formula
    let s = if guard && is_formula_injection(s) && !s.chars().all(|c| matches!(c, '-' | '+' | ' ')) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// CSV of a sheet: a header row of column names, then lossless values (exact doubles, units).
/// Encrypted columns and the results of formulas that read them are `****`, unlocked or not.
pub fn export(wb: &Workbook, sheet: &str, header: bool, guard: bool) -> Result<String, String> {
    export_with(wb, sheet, header, guard, false)
}

/// `export`, with the values of unlocked encrypted columns in plain text when `include_decrypted`.
pub fn export_with(wb: &Workbook, sheet: &str, header: bool, guard: bool, include_decrypted: bool) -> Result<String, String> {
    let sh = wb.sheet(sheet).ok_or_else(|| format!("no sheet '{sheet}'"))?;
    let (rows, used_cols) = sh.used_size();
    let cols = used_cols.max(sh.columns.len() as u32);
    let mut out = String::new();
    if header {
        let names: Vec<String> =
            (0..cols).map(|c| escape_field(&sh.column(c).map_or_else(|| aegis_core::value::col_name(c), |s| s.name.clone()), guard)).collect();
        out.push_str(&names.join(","));
        out.push('\n');
    }
    let secret = wb.secret_results();
    let field = |at: CellCoord| {
        let v = sh.value(at);
        if !include_decrypted && !v.is_empty() && (sh.is_encrypted_cell(at) || secret.has(sh, at)) {
            LOCKED_TEXT.to_string()
        } else {
            escape_field(&v.storage_string(), guard)
        }
    };
    for r in 0..rows {
        let line: Vec<String> = (0..cols).map(|c| field(CellCoord::new(r, c))).collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_types_and_guards() {
        let csv = "\u{feff}code,qty,price,when,note\n00123,5,1.25,2026-01-02,\"hello, \"\"world\"\"\"\n00456,7,2.5,2026-02-03,=cmd|' /C calc'!A0\r\n";
        let mut wb = Workbook::new();
        let rep = import(&mut wb, "Data", csv.as_bytes(), &ImportOptions::default()).unwrap();
        assert_eq!((rep.rows, rep.cols, rep.formula_like_fields), (2, 5, 1));
        let sh = wb.sheet("Data").unwrap();
        let types: Vec<StrongType> = sh.columns.iter().map(|c| c.ty).collect();
        assert_eq!(types, vec![StrongType::String, StrongType::Int64, StrongType::Decimal128, StrongType::IsoDate, StrongType::String]);
        assert_eq!(wb.value_a1("Data", "A1").display(), "00123");
        assert_eq!(wb.value_a1("Data", "E1").display(), "hello, \"world\"");
        assert_eq!(wb.value_a1("Data", "E2"), Value::text("=cmd|' /C calc'!A0"));
        let out = export(&wb, "Data", true, true).unwrap();
        assert!(out.starts_with("code,qty,price,when,note\n00123,5,1.25,2026-01-02,"));
        assert!(out.contains("'=cmd|"), "{out}");
    }

    #[test]
    fn amounts_and_dates_as_people_write_them() {
        let csv = "입금,금액,거래일,시각,번호,혼합\n\"1,000\",₩2,2026/1/5,9:30,010-12,\"1,000\"\n\"(2,500)\",\"-₩1,500.50\",2026-01-06,10:00,007,미정\n300,,2026/01/07,,1-5,\n";
        let mut wb = Workbook::new();
        let rep = import(&mut wb, "Data", csv.as_bytes(), &ImportOptions::default()).unwrap();
        assert_eq!((rep.warnings.len(), rep.formula_like_fields), (3, 0), "{:?}", rep.warnings);
        let v = |a: &str| wb.value_a1("Data", a);
        assert_eq!((v("A1"), v("A2"), v("A3")), (Value::int(1000), Value::int(-2500), Value::int(300)));
        assert_eq!((v("B1").as_f64(), v("B2").as_f64(), v("B3")), (Some(2.0), Some(-1500.5), Value::Empty));
        assert_eq!((v("C1").display(), v("C2").display()), ("2026-01-05".into(), "2026-01-06".into()));
        assert!(matches!(v("C1"), Value::Date(_)));
        assert_eq!((v("D1"), v("E1"), v("E3"), v("F1")), (Value::text("9:30"), Value::text("010-12"), Value::text("1-5"), Value::text("1,000")));
        let shown = |r, c| wb.sheet("Data").unwrap().look.style(CellCoord::new(r, c)).map(|s| s.num_format.clone()).unwrap_or_default();
        assert_eq!((shown(0, 0), shown(1, 1), shown(2, 0)), ("#,##0".into(), "₩#,##0.00".into(), String::new()));
    }

    #[test]
    fn long_fractions_and_exponents_are_numbers() {
        let csv = "ratio,small,mixed,code,id,note\n0.1234567890123,-7.2e-05,1e-05,12E3,1234567890.12345678901,1.5e-3\n0.5,0.25,100,5E4,1.5,x\n";
        let mut wb = Workbook::new();
        import(&mut wb, "Data", csv.as_bytes(), &ImportOptions::default()).unwrap();
        let types: Vec<StrongType> = wb.sheet("Data").unwrap().columns.iter().map(|c| c.ty).collect();
        use StrongType::{Double, String};
        assert_eq!(types, vec![Double, Double, Double, String, String, String]);
        assert_eq!(wb.value_a1("Data", "A1").as_f64(), Some(0.1234567890123));
        assert_eq!(wb.value_a1("Data", "B1").as_f64(), Some(-7.2e-5));
        assert_eq!(wb.value_a1("Data", "E1").display(), "1234567890.12345678901");
        // and back out without losing a digit
        let mut again = Workbook::new();
        import(&mut again, "Data", export(&wb, "Data", true, true).unwrap().as_bytes(), &ImportOptions::default()).unwrap();
        assert_eq!(again.value_a1("Data", "A1"), wb.value_a1("Data", "A1"));
        assert_eq!(again.value_a1("Data", "B1").as_f64(), Some(-7.2e-5));
    }

    #[test]
    fn preview_keeps_complete_records_and_checks_the_last_field() {
        let opts = ImportOptions { max_columns: 2, ..Default::default() };
        let data = "지역,수량\r\n\"서울\n본사\",3\n\"부산";
        assert_eq!(parse_prefix(data, &opts, 4, true).unwrap(), [["지역", "수량"], ["서울\n본사", "3"]]);
        assert!(parse_records(data, &opts).is_err());
        assert!(parse_records("1,2,3", &opts).is_err());
        assert!(parse_records("1,2,\n", &opts).is_err());
        assert_eq!(parse_records("a\n\"\"\n\n\"\"", &opts).unwrap(), [["a"], [""], [""]]);
    }

    #[test]
    fn limits_and_errors() {
        let mut wb = Workbook::new();
        assert!(import(&mut wb, "S", b"\"open", &ImportOptions::default()).is_err());
        let wide = ImportOptions { max_columns: 3, ..Default::default() };
        assert!(import(&mut wb, "S", b"a,b,c,d,e\n", &wide).is_err());
        let typed = ImportOptions { column_types: [(0, StrongType::Int64)].into(), ..Default::default() };
        assert!(import(&mut wb, "S", b"n\n1\nx\n", &typed).unwrap_err().contains("record 3"));
    }
}
