//! JSON Lines / NDJSON import, streamed line by line.
//!
//! Each line is one JSON object (one row). Nested objects are flattened to dotted column names
//! (`user.id`) up to a depth limit; arrays and deeper objects become JSON text. JSON strings stay
//! text (`"00123"` is never turned into a number), numbers stay exact where possible. Broken lines
//! are skipped with a warning and never change the sheet.

use crate::json::Json;
use aegis_core::value::{input_text, StrongType};
use aegis_core::{CellCoord, ColumnSchema, Decimal128, Value, Workbook};
use std::collections::HashMap;
use std::io::BufRead;

#[derive(Clone, Debug)]
pub struct ImportOptions {
    pub flatten_nested: bool,
    pub max_flatten_depth: usize,
    pub max_columns: usize,
    pub max_line_bytes: usize,
    pub max_rows: u64,
    pub skip_malformed_lines: bool,
}

impl Default for ImportOptions {
    fn default() -> Self {
        ImportOptions {
            flatten_nested: true,
            max_flatten_depth: 8,
            max_columns: 1024,
            max_line_bytes: 4 << 20,
            max_rows: 2_000_000,
            skip_malformed_lines: true,
        }
    }
}

#[derive(Debug, Default)]
pub struct ImportReport {
    pub lines: u64,
    pub rows: u64,
    pub skipped: u64,
    pub cols: u32,
    pub warnings: Vec<String>,
}

fn json_number(j: &Json) -> Value {
    match j {
        Json::Int(v) => Value::int(*v),
        Json::Num(v) => {
            // shortest text of the double; exact as Decimal128 when it has at most 9 decimals
            let text = format!("{v:?}");
            let short = !text.contains(['e', 'E']) && text.split_once('.').map_or(true, |(_, f)| f.len() <= 9);
            match Decimal128::parse(&text).filter(|_| short) {
                Some(d) => Value::dec(d),
                None => Value::num(*v),
            }
        }
        _ => Value::Empty,
    }
}

fn flatten(prefix: &str, j: &Json, depth: usize, opts: &ImportOptions, out: &mut Vec<(String, Value)>) {
    match j {
        Json::Obj(m) if opts.flatten_nested && depth < opts.max_flatten_depth => {
            for (k, v) in m {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten(&key, v, depth + 1, opts, out);
            }
        }
        Json::Null => {}
        Json::Bool(b) => out.push((prefix.to_string(), Value::Bool(*b))),
        Json::Int(_) | Json::Num(_) => out.push((prefix.to_string(), json_number(j))),
        Json::Str(s) => out.push((prefix.to_string(), Value::text(s.as_str()))),
        other => out.push((prefix.to_string(), Value::text(other.dump()))),
    }
}

/// Streams JSON Lines into `sheet` (created, or replaced when it exists).
pub fn import(wb: &mut Workbook, sheet: &str, input: impl BufRead, opts: &ImportOptions) -> Result<ImportReport, String> {
    let mut rep = ImportReport::default();
    let mut cols: HashMap<String, u32> = HashMap::new();
    let mut names: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<(u32, Value)>> = Vec::new();
    let mut reader = input;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = std::io::Read::take(&mut reader, opts.max_line_bytes as u64 + 1).read_until(b'\n', &mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        rep.lines += 1;
        let too_long = buf.len() > opts.max_line_bytes && !buf.ends_with(b"\n");
        if too_long {
            // drain the rest of the oversized line
            let mut sink = Vec::new();
            reader.read_until(b'\n', &mut sink).map_err(|e| e.to_string())?;
        }
        let line = std::str::from_utf8(&buf).map(|s| s.trim()).unwrap_or("\u{0}");
        if line.is_empty() {
            continue;
        }
        let parsed = if too_long {
            Err(format!("longer than {} bytes", opts.max_line_bytes))
        } else {
            Json::parse(line.strip_prefix('\u{feff}').unwrap_or(line))
                .and_then(|j| if matches!(j, Json::Obj(_)) { Ok(j) } else { Err("not a JSON object".into()) })
        };
        let obj = match parsed {
            Ok(j) => j,
            Err(e) if opts.skip_malformed_lines => {
                rep.skipped += 1;
                if rep.warnings.len() < 100 {
                    rep.warnings.push(format!("line {} skipped: {e}", rep.lines));
                }
                continue;
            }
            Err(e) => return Err(format!("line {}: {e}", rep.lines)),
        };
        let mut fields = Vec::new();
        flatten("", &obj, 0, opts, &mut fields);
        let mut row = Vec::with_capacity(fields.len());
        let mut new_cols = Vec::new();
        for (k, v) in fields {
            let c = match cols.get(&k) {
                Some(c) => *c,
                None => {
                    if names.len() + new_cols.len() >= opts.max_columns {
                        return Err(format!("more than {} columns", opts.max_columns));
                    }
                    let c = (names.len() + new_cols.len()) as u32;
                    new_cols.push(k.clone());
                    cols.insert(k, c);
                    c
                }
            };
            row.push((c, v));
        }
        names.extend(new_cols);
        rows.push(row);
        if rows.len() as u64 >= opts.max_rows {
            rep.warnings.push(format!("stopped at the row limit ({})", opts.max_rows));
            break;
        }
    }
    let si = wb.replace_sheet(sheet)?;
    let sh = &mut wb.sheets_mut()[si];
    for (i, n) in names.iter().enumerate() {
        let mut cs = ColumnSchema::new(i as u32);
        cs.name = n.clone();
        sh.columns.push(cs);
    }
    // a column of only integers / booleans gets that type; text is never coerced
    let mut kinds: Vec<Option<StrongType>> = vec![None; names.len()];
    let mut mixed = vec![false; names.len()];
    for row in &rows {
        for (c, v) in row {
            let k = match v {
                Value::Int(..) => StrongType::Int64,
                Value::Bool(_) => StrongType::Bool,
                Value::Decimal(..) | Value::Double(..) => StrongType::Decimal128,
                _ => StrongType::String,
            };
            let slot = &mut kinds[*c as usize];
            if slot.is_some_and(|s| s != k) {
                mixed[*c as usize] = true;
            }
            *slot = Some(k);
        }
    }
    for (c, k) in kinds.iter().enumerate() {
        if !mixed[c] && matches!(k, Some(StrongType::Int64 | StrongType::Bool)) {
            sh.columns[c].ty = k.unwrap();
        }
    }
    for (r, row) in rows.into_iter().enumerate() {
        for (c, v) in row {
            let input = input_text(&v);
            sh.put_value(CellCoord::new(r as u64, c), input, v);
        }
    }
    rep.rows = sh.used_size().0;
    rep.cols = names.len() as u32;
    wb.recalc();
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_and_flattens() {
        let data = "{\"id\":1,\"code\":\"00123\",\"user\":{\"name\":\"김\",\"geo\":{\"lat\":37.5}},\"tags\":[1,2]}\n\nnot json\n{\"id\":2,\"price\":0.1,\"ok\":true}\n[1]\n";
        let mut wb = Workbook::new();
        let rep = import(&mut wb, "J", data.as_bytes(), &ImportOptions::default()).unwrap();
        assert_eq!((rep.rows, rep.skipped), (2, 2));
        let sh = wb.sheet("J").unwrap();
        let names: Vec<&str> = sh.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["id", "code", "user.name", "user.geo.lat", "tags", "price", "ok"]);
        assert_eq!(sh.columns[0].ty, StrongType::Int64);
        assert_eq!(wb.value_a1("J", "B1"), Value::text("00123"));
        assert_eq!(wb.value_a1("J", "D1").display(), "37.5");
        assert_eq!(wb.value_a1("J", "E1").display(), "[1,2]");
        assert_eq!(wb.value_a1("J", "F2").display(), "0.1");
        let long = ImportOptions { max_line_bytes: 10, ..Default::default() };
        let rep = import(&mut wb, "J", "{\"a\":\"very long value\"}\n{\"b\":1}\n".as_bytes(), &long).unwrap();
        assert_eq!((rep.rows, rep.skipped), (1, 1));
    }
}
