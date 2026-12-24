//! Column data contracts and the quarantine of rows that break them.
//!
//! A contract column is a `ColumnSchema` whose type and unit, plus `not_null`, `unique`, `regex`
//! and `min`/`max` (kept in the schema's JSON fields, like the C++ app), describe a valid value.
//! Rows that break the contract are never coerced: they move to a `_Quarantine_<Sheet>` sheet
//! with their source row number and the reasons.

use crate::date::IsoDate;
use crate::json::Json;
use crate::regex::Regex;
use crate::unit::Unit;
use crate::value::{excess_fraction, input_text, parse_typed, CellCoord, StrongType, Value};
use crate::workbook::{ColumnSchema, Workbook};
use crate::Decimal128;
use std::collections::{BTreeMap, HashSet};

/// The contract fields of a column.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contract {
    pub not_null: bool,
    pub unique: bool,
    pub regex: String,
    pub min: String,
    pub max: String,
}

impl Contract {
    pub fn is_empty(&self) -> bool {
        *self == Contract::default()
    }
}

const KEYS: [&str; 5] = ["not_null", "unique", "regex", "min", "max"];

fn bound_text(v: &Json) -> String {
    match v {
        Json::Str(s) => s.trim().to_string(),
        Json::Int(i) => i.to_string(),
        other => other.as_f64().map(|d| d.to_string()).unwrap_or_default(),
    }
}

impl ColumnSchema {
    /// The column's data contract.
    pub fn contract(&self) -> Contract {
        let get = |k: &str| self.extra.iter().find(|(n, _)| n == k).and_then(|(_, v)| Json::parse(v).ok());
        Contract {
            not_null: get("not_null").and_then(|v| v.as_bool()).unwrap_or(false),
            unique: get("unique").and_then(|v| v.as_bool()).unwrap_or(false),
            regex: get("regex").or_else(|| get("regex_pattern")).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default(),
            min: get("min").or_else(|| get("min_val")).map(|v| bound_text(&v)).unwrap_or_default(),
            max: get("max").or_else(|| get("max_val")).map(|v| bound_text(&v)).unwrap_or_default(),
        }
    }

    pub fn set_contract(&mut self, c: &Contract) {
        self.extra.retain(|(k, _)| !KEYS.contains(&k.as_str()) && k != "regex_pattern" && k != "min_val" && k != "max_val");
        if c.not_null {
            self.extra.push(("not_null".into(), "true".into()));
        }
        if c.unique {
            self.extra.push(("unique".into(), "true".into()));
        }
        for (k, v) in [("regex", &c.regex), ("min", &c.min), ("max", &c.max)] {
            if !v.is_empty() {
                self.extra.push((k.into(), Json::str(v).dump()));
            }
        }
    }

    pub fn has_contract(&self) -> bool {
        !self.contract().is_empty()
    }
}

fn label(col: &ColumnSchema) -> String {
    if col.name.is_empty() {
        "(이름 없는 열)".into()
    } else {
        col.name.clone()
    }
}

fn clip(s: &str) -> String {
    if s.len() <= 40 {
        return s.to_string();
    }
    let mut cut = 40;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}...", &s[..cut])
}

/// Problems in a contract definition (bad regex, bounds that do not parse).
pub fn validate_definition(col: &ColumnSchema) -> Option<String> {
    let c = col.contract();
    if !c.regex.is_empty() {
        if let Err(e) = Regex::new(&c.regex) {
            return Some(format!("정규식 오류: {e}"));
        }
    }
    let dates = col.ty == StrongType::IsoDate;
    for b in [&c.min, &c.max] {
        if b.is_empty() {
            continue;
        }
        if matches!(col.ty, StrongType::String | StrongType::Bool) {
            return Some("텍스트/논리 형식 열에는 최소·최대값을 둘 수 없습니다".into());
        }
        if dates && IsoDate::parse(b).is_none() {
            return Some(format!("날짜 열의 최소·최대값은 YYYY-MM-DD 형식이어야 합니다: {b}"));
        }
        if !dates && Decimal128::parse(b.trim()).is_none() {
            return Some(format!("최소·최대값이 숫자가 아닙니다: {b}"));
        }
    }
    if !c.min.is_empty() && !c.max.is_empty() {
        let inverted = if dates { IsoDate::parse(&c.max) < IsoDate::parse(&c.min) } else { Decimal128::parse(c.max.trim()) < Decimal128::parse(c.min.trim()) };
        if inverted {
            return Some("최대값이 최소값보다 작습니다".into());
        }
    }
    None
}

/// One-line summary: "Decimal128, 필수, 고유, 0 ~ 100".
pub fn describe(col: &ColumnSchema) -> String {
    let c = col.contract();
    let mut out = col.ty.as_str().to_string();
    if let Some(u) = &col.unit {
        out.push_str(&format!(" [{u}]"));
    }
    if c.not_null {
        out.push_str(", 필수");
    }
    if c.unique {
        out.push_str(", 고유");
    }
    if !c.min.is_empty() || !c.max.is_empty() {
        let lo = if c.min.is_empty() { "-inf" } else { &c.min };
        let hi = if c.max.is_empty() { "+inf" } else { &c.max };
        out.push_str(&format!(", {lo} ~ {hi}"));
    }
    if !c.regex.is_empty() {
        out.push_str(&format!(", /{}/", c.regex));
    }
    out
}

/// What a cell says, and whether a leading `'` (as in a cell) marks it as text.
fn unquoted(raw: &str) -> (&str, bool) {
    match raw.strip_prefix('\'') {
        Some(rest) => (rest.trim(), true),
        None => (raw.trim(), false),
    }
}

struct Compiled {
    contract: Contract,
    re: Option<Regex>,
    dmin: Option<Decimal128>,
    dmax: Option<Decimal128>,
    tmin: Option<IsoDate>,
    tmax: Option<IsoDate>,
    seen: HashSet<String>,
}

/// Checks values and rows against a list of contract columns.
pub struct Validator {
    cols: Vec<ColumnSchema>,
    compiled: Vec<Compiled>,
}

impl Validator {
    pub fn new(cols: Vec<ColumnSchema>) -> Result<Validator, String> {
        let mut compiled = Vec::with_capacity(cols.len());
        for c in &cols {
            if let Some(why) = validate_definition(c) {
                return Err(format!("{}: {why}", label(c)));
            }
            let k = c.contract();
            let dates = c.ty == StrongType::IsoDate;
            compiled.push(Compiled {
                re: (!k.regex.is_empty()).then(|| Regex::new(&k.regex).ok()).flatten(),
                dmin: (!dates).then(|| Decimal128::parse(k.min.trim())).flatten(),
                dmax: (!dates).then(|| Decimal128::parse(k.max.trim())).flatten(),
                tmin: dates.then(|| IsoDate::parse(&k.min)).flatten(),
                tmax: dates.then(|| IsoDate::parse(&k.max)).flatten(),
                contract: k,
                seen: HashSet::new(),
            });
        }
        Ok(Validator { cols, compiled })
    }

    pub fn columns(&self) -> &[ColumnSchema] {
        &self.cols
    }

    pub fn unique_key(v: &Value) -> String {
        match v {
            Value::Text(s) => format!("s:{s}"),
            v if v.is_numeric() => match v.as_decimal() {
                Some(d) => format!("n:{d}|{}", v.unit().filter(|u| !u.is_percent()).map(|u| u.to_string()).unwrap_or_default()),
                None => format!("v:{}", v.storage_string()),
            },
            v => format!("v:{}", v.storage_string()),
        }
    }

    /// Checks an already parsed value (type, not_null, regex, bounds).
    pub fn check_parsed(&self, col: usize, raw: &str, v: &Value) -> Option<String> {
        let (c, k) = (self.cols.get(col)?, &self.compiled[col]);
        let name = label(c);
        let text = raw.trim();
        if v.is_empty() && text.is_empty() {
            return k.contract.not_null.then(|| format!("{name}: 빈 값은 허용되지 않습니다"));
        }
        if let Some(re) = &k.re {
            if !re.full_match(text) {
                return Some(format!("{name}: 형식 규칙(/{}/)에 맞지 않습니다 ('{}')", k.contract.regex, clip(text)));
            }
        }
        if k.tmin.is_some() || k.tmax.is_some() {
            let Value::Date(d) = v else { return Some(format!("{name}: 날짜가 아닙니다 ('{}')", clip(text))) };
            if k.tmin.is_some_and(|m| *d < m) {
                return Some(format!("{name}: {} 이전 날짜입니다 ({d})", k.contract.min));
            }
            if k.tmax.is_some_and(|m| *d > m) {
                return Some(format!("{name}: {} 이후 날짜입니다 ({d})", k.contract.max));
            }
        }
        if k.dmin.is_some() || k.dmax.is_some() {
            let Some(d) = v.is_numeric().then(|| v.as_decimal()).flatten() else { return Some(format!("{name}: 숫자가 아닙니다 ('{}')", clip(text))) };
            if k.dmin.as_ref().is_some_and(|m| d < *m) {
                return Some(format!("{name}: 최소값 {}보다 작습니다 ({d})", k.contract.min));
            }
            if k.dmax.as_ref().is_some_and(|m| d > *m) {
                return Some(format!("{name}: 최대값 {}보다 큽니다 ({d})", k.contract.max));
            }
        }
        None
    }

    /// Parses raw text (as typed into a cell: a leading `'` makes the rest text) strictly for
    /// column `col` and checks it; a formula is not judged here.
    pub fn check_value(&self, col: usize, raw: &str) -> Result<Value, String> {
        let Some(c) = self.cols.get(col) else { return Ok(Value::Empty) };
        let (text, is_text) = unquoted(raw);
        if text.is_empty() {
            return self.check_parsed(col, text, &Value::Empty).map_or(Ok(Value::Empty), Err);
        }
        if text.starts_with('=') && !is_text {
            return Ok(Value::Empty);
        }
        let any = matches!(c.ty, StrongType::Any | StrongType::String);
        let v = parse_typed(if any { raw } else { text }, c.ty, c.unit.as_ref()).map_err(|e| format!("{}: 형식 오류 - {e}", label(c)))?;
        if is_text && !any {
            // calculations skip a number or a date that is stored as text
            let why = if c.ty == StrongType::Decimal128 && excess_fraction(text) {
                "소수점 아래 9자리를 넘는 값입니다"
            } else {
                "텍스트로 저장된 값입니다"
            };
            return Err(format!("{}: 형식 오류 - {why} ('{}', 필요한 형식 {})", label(c), clip(text), c.ty.as_str()));
        }
        match self.check_parsed(col, text, &v) {
            Some(why) => Err(why),
            None => Ok(v),
        }
    }

    /// Registers an existing value so later repeats violate `unique`.
    pub fn seed_unique(&mut self, col: usize, v: &Value) {
        if let Some(k) = self.compiled.get_mut(col).filter(|k| k.contract.unique && !v.is_empty()) {
            k.seen.insert(Self::unique_key(v));
        }
    }

    pub fn is_duplicate(&self, col: usize, v: &Value) -> bool {
        self.compiled.get(col).is_some_and(|k| k.contract.unique && !v.is_empty() && k.seen.contains(&Self::unique_key(v)))
    }

    /// Checks one row (`fields[i]` = raw text of contract column i). Unique keys are recorded
    /// only when the row passes, so a rejected row never makes a later one look duplicated.
    pub fn check_row(&mut self, fields: &[&str]) -> Vec<String> {
        let mut reasons = Vec::new();
        let mut keys: Vec<(usize, String)> = Vec::new();
        for i in 0..self.cols.len() {
            let raw = fields.get(i).copied().unwrap_or("");
            let v = match self.check_value(i, raw) {
                Ok(v) => v,
                Err(why) => {
                    reasons.push(why);
                    continue;
                }
            };
            if self.compiled[i].contract.unique && !v.is_empty() {
                let key = Self::unique_key(&v);
                if self.compiled[i].seen.contains(&key) || keys.iter().any(|(j, k)| *j == i && *k == key) {
                    reasons.push(format!("{}: 중복 값입니다 ('{}')", label(&self.cols[i]), clip(unquoted(raw).0)));
                    continue;
                }
                keys.push((i, key));
            }
        }
        if reasons.is_empty() {
            for (i, k) in keys {
                self.compiled[i].seen.insert(k);
            }
        }
        reasons
    }
}

/// Maps data columns to contract columns by trimmed, case-insensitive header name; also returns
/// the contract columns no header matched.
pub fn bind_columns(contract: &[ColumnSchema], headers: &[String]) -> (Vec<Option<usize>>, Vec<String>) {
    let mut map = vec![None; headers.len()];
    let mut missing = Vec::new();
    for (ci, c) in contract.iter().enumerate() {
        let want = c.name.trim().to_lowercase();
        match (0..headers.len()).find(|&h| map[h].is_none() && headers[h].trim().to_lowercase() == want) {
            Some(h) => map[h] = Some(ci),
            None => missing.push(c.name.clone()),
        }
    }
    (map, missing)
}

pub fn quarantine_sheet_name(sheet: &str) -> String {
    format!("_Quarantine_{sheet}")
}

/// A rejected row on its way to the quarantine sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct QuarantineRow {
    /// 1-based row number in the source
    pub source_row: u64,
    /// "; "-joined violations
    pub reason: String,
    /// the cells as they were (the text of a text cell, a formula as written), one per source column
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ContractReport {
    pub checked: u64,
    pub passed: u64,
    pub quarantined: u64,
    pub rows: Vec<QuarantineRow>,
    pub column_counts: BTreeMap<String, u64>,
    pub warnings: Vec<String>,
    pub quarantine_sheet: String,
}

/// A schema contract file: `{"sheet": ..., "header_rows": 1, "columns": [{"name", "type",
/// "unit", "not_null", "unique", "regex", "min", "max"}]}`.
#[derive(Clone, Debug, Default)]
pub struct SchemaFile {
    pub sheet: String,
    pub header_rows: u64,
    pub columns: Vec<ColumnSchema>,
}

pub fn parse_schema(text: &str) -> Result<SchemaFile, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let root = Json::parse(text).map_err(|e| format!("Malformed schema JSON: {e}"))?;
    let mut f = SchemaFile {
        sheet: root.str_of("sheet").unwrap_or_default().to_string(),
        header_rows: root.get("header_rows").and_then(Json::as_i64).unwrap_or(1).clamp(0, 100) as u64,
        columns: Vec::new(),
    };
    let cols = root.get("columns").and_then(Json::as_arr).filter(|a| !a.is_empty()).ok_or("Schema needs a non-empty \"columns\" array")?;
    for (i, cv) in cols.iter().enumerate() {
        let name = cv.str_of("name").map(str::trim).filter(|n| !n.is_empty()).ok_or("Every schema column needs a \"name\"")?;
        let mut cs = ColumnSchema::new(i as u32);
        cs.name = name.to_string();
        let mut unit_type = false;
        if let Some(t) = cv.str_of("type") {
            let up = t.trim().to_ascii_uppercase();
            if up == "UNIT" || up == "CURRENCY" {
                cs.ty = StrongType::Decimal128;
                unit_type = true;
            } else {
                cs.ty = StrongType::parse(t).ok_or_else(|| format!("{name}: unknown type '{t}' (Text, Decimal128, Int64, Double, Date, Bool, Unit, Any)"))?;
            }
        }
        match cv.str_of("unit").map(str::trim).filter(|u| !u.is_empty()) {
            Some(u) => cs.unit = Some(Unit::parse(u).ok_or_else(|| format!("{name}: unknown unit '{u}'"))?),
            None if unit_type => return Err(format!("{name}: type Unit needs a \"unit\" (e.g. \"USD\", \"kg\")")),
            None => {}
        }
        let k = Contract {
            not_null: cv.get("not_null").and_then(Json::as_bool).unwrap_or(false),
            unique: cv.get("unique").and_then(Json::as_bool).unwrap_or(false),
            regex: cv.str_of("regex").or_else(|| cv.str_of("regex_pattern")).unwrap_or_default().to_string(),
            min: cv.get("min").or_else(|| cv.get("min_val")).map(bound_text).unwrap_or_default(),
            max: cv.get("max").or_else(|| cv.get("max_val")).map(bound_text).unwrap_or_default(),
        };
        cs.set_contract(&k);
        if let Some(why) = validate_definition(&cs) {
            return Err(format!("{name}: {why}"));
        }
        f.columns.push(cs);
    }
    Ok(f)
}

impl Workbook {
    /// Appends (or with `replace` rewrites) the quarantine sheet of `sheet`.
    pub fn write_quarantine(&mut self, sheet: &str, headers: &[String], rows: &[QuarantineRow], replace: bool) -> Result<(), String> {
        let qname = quarantine_sheet_name(sheet);
        if replace && self.sheet(&qname).is_some() {
            self.delete_sheet(&qname)?;
        }
        if rows.is_empty() {
            return Ok(());
        }
        if self.sheet(&qname).is_none() {
            self.add_sheet(&qname)?;
        }
        let q = self.sheet_mut(&qname).ok_or("Cannot create the quarantine sheet")?;
        let names: Vec<String> = ["_src_row".to_string(), "_reason".to_string()].into_iter().chain(headers.iter().cloned()).collect();
        for (i, n) in names.iter().enumerate() {
            let c = q.column_mut(i as u32);
            if c.name == crate::value::col_name(i as u32) {
                c.name = n.clone();
                c.ty = if i == 0 { StrongType::Int64 } else { StrongType::String };
            }
        }
        for (r, row) in (q.used_size().0..).zip(rows.iter()) {
            q.put_value(CellCoord::new(r, 0), row.source_row.to_string(), Value::int(row.source_row as i64));
            q.put_value(CellCoord::new(r, 1), row.reason.clone(), Value::text(row.reason.clone()));
            for (c, f) in row.fields.iter().enumerate().filter(|(_, f)| !f.is_empty()) {
                let v = Value::text(f.clone());
                q.put_value(CellCoord::new(r, c as u32 + 2), input_text(&v), v);
            }
        }
        q.frozen_rows = 0;
        Ok(())
    }

    /// Checks every row of `sheet` below `header_rows` (every row when the titles are the names of
    /// its columns) against `contract` (or the sheet's own
    /// column contracts); with `move_violations` the bad rows move to the quarantine sheet.
    pub fn enforce_contract(
        &mut self,
        sheet: &str,
        header_rows: u64,
        move_violations: bool,
        contract: Option<&[ColumnSchema]>,
    ) -> Result<ContractReport, String> {
        let mut out = ContractReport::default();
        let sh = self.sheet(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?;
        let target = sh.name.clone();
        let (nrows, ucols) = sh.used_size();
        let ncols = ucols.max(sh.columns.len() as u32);
        let col_name = |c: u32| sh.columns.get(c as usize).map(|s| s.name.clone()).unwrap_or_else(|| crate::value::col_name(c));
        let mut header_rows = if header_rows == 1 && sh.names_are_titles() { 0 } else { header_rows };
        let mut headers: Vec<String> = (0..ncols)
            .map(|c| {
                let h = if header_rows > 0 { sh.value(CellCoord::new(0, c)).display() } else { String::new() };
                if h.trim().is_empty() {
                    col_name(c)
                } else {
                    h
                }
            })
            .collect();
        let mut rules: Vec<ColumnSchema> = Vec::new();
        let mut map: Vec<Option<usize>> = vec![None; ncols as usize];
        if let Some(contract) = contract {
            rules = contract.to_vec();
            let (m, mut missing) = bind_columns(&rules, &headers);
            map = m;
            if header_rows > 0 && !missing.is_empty() {
                let names: Vec<String> = (0..ncols).map(col_name).collect();
                let (by_name, missing_by_name) = bind_columns(&rules, &names);
                if missing_by_name.len() < missing.len() {
                    map = by_name;
                    missing = missing_by_name;
                    headers = names;
                    header_rows = 0;
                    out.warnings.push("머리글 행 대신 열 이름으로 계약 열을 맞췄습니다".into());
                }
            }
            for m in &missing {
                if rules.iter().any(|r| r.name == *m && r.contract().not_null) {
                    return Err(format!("필수(not_null) 계약 열이 데이터에 없습니다: {m}"));
                }
                out.warnings.push(format!("데이터에 없는 계약 열: {m}"));
            }
        } else {
            for c in 0..ncols {
                let Some(cs) = sh.columns.get(c as usize).filter(|s| s.has_contract()) else { continue };
                let mut rule = cs.clone();
                rule.encrypted = false;
                map[c as usize] = Some(rules.len());
                rules.push(rule);
            }
        }
        for c in 0..ncols {
            if map[c as usize].is_some() && sh.is_encrypted(c) {
                out.warnings.push(format!("암호화된 열은 계약 검사에서 제외됩니다: {}", col_name(c)));
                map[c as usize] = None;
            }
        }
        let mut v = Validator::new(rules.clone())?;
        let mut bad = Vec::new();
        for r in header_rows..nrows {
            let mut raw = vec![String::new(); ncols as usize];
            let mut checked = vec![String::new(); ncols as usize];
            let mut any = false;
            for c in 0..ncols {
                let at = CellCoord::new(r, c);
                let Some(cell) = sh.cell(at) else { continue };
                any = true;
                let formula = cell.formula.is_some();
                (raw[c as usize], checked[c as usize]) = match &cell.value {
                    _ if sh.is_encrypted(c) => ("****".into(), String::new()),
                    Value::Text(t) if !formula => (t.to_string(), input_text(&cell.value)),
                    v => (cell.input.clone(), if formula { input_text(v) } else { cell.input.clone() }),
                };
            }
            if !any {
                continue;
            }
            out.checked += 1;
            let mut fields = vec![""; rules.len()];
            for c in 0..ncols as usize {
                if let Some(i) = map[c] {
                    fields[i] = &checked[c];
                }
            }
            let reasons = v.check_row(&fields);
            if reasons.is_empty() {
                out.passed += 1;
                continue;
            }
            for why in &reasons {
                let col = why.split(':').next().unwrap_or_default().to_string();
                *out.column_counts.entry(col).or_default() += 1;
            }
            out.rows.push(QuarantineRow { source_row: r + 1, reason: reasons.join("; "), fields: raw });
            bad.push(r);
        }
        out.quarantined = out.rows.len() as u64;
        if !move_violations || bad.is_empty() {
            return Ok(out);
        }
        // delete from the bottom, one contiguous run at a time
        let mut i = bad.len();
        while i > 0 {
            let end = bad[i - 1];
            let mut start = end;
            i -= 1;
            while i > 0 && bad[i - 1] + 1 == start {
                start -= 1;
                i -= 1;
            }
            self.delete_rows(&target, start, end - start + 1)?;
        }
        self.write_quarantine(&target, &headers, &out.rows, false)?;
        out.quarantine_sheet = quarantine_sheet_name(&target);
        self.recalc();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_check_and_quarantine() {
        let schema = parse_schema(
            r#"{"header_rows":1,"columns":[
                {"name":"id","type":"Int64","not_null":true,"unique":true},
                {"name":"code","type":"Text","regex":"[A-Z]{2}-\\d{3}"},
                {"name":"score","type":"Decimal128","min":0,"max":"100"}]}"#,
        )
        .unwrap();
        assert_eq!(describe(&schema.columns[2]), "Decimal128, 0 ~ 100");
        let mut wb = Workbook::new();
        let rows =
            [["id", "code", "score"], ["1", "AB-123", "50"], ["2", "ab-1", "50"], ["1", "CD-456", "10"], ["", "EF-789", "101"], ["3", "GH-000", "=40+2"]];
        for (r, row) in rows.iter().enumerate() {
            for (c, t) in row.iter().enumerate() {
                if !t.is_empty() {
                    wb.set_a1("Sheet1", &format!("{}{}", (b'A' + c as u8) as char, r + 1), t).unwrap();
                }
            }
        }
        wb.recalc();
        let rep = wb.enforce_contract("Sheet1", 1, true, Some(&schema.columns)).unwrap();
        assert_eq!((rep.checked, rep.passed, rep.quarantined), (5, 2, 3));
        assert!(rep.rows[0].reason.contains("code: 형식 규칙"), "{}", rep.rows[0].reason);
        assert!(rep.rows[1].reason.contains("중복"));
        assert!(rep.rows[2].reason.contains("빈 값") && rep.rows[2].reason.contains("최대값"));
        assert_eq!(rep.column_counts.get("id"), Some(&2));
        let q = wb.sheet("_Quarantine_Sheet1").unwrap();
        assert_eq!(q.columns[1].name, "_reason");
        assert_eq!(q.value(CellCoord::new(0, 0)).display(), "3");
        assert_eq!(wb.sheet("Sheet1").unwrap().used_size().0, 3);
        assert!(parse_schema(r#"{"columns":[{"name":"a","type":"Text","min":"1"}]}"#).is_err());
        let mut cs = ColumnSchema::new(0);
        cs.set_contract(&Contract { unique: true, regex: "x+".into(), ..Default::default() });
        assert_eq!(cs.contract(), Contract { unique: true, regex: "x+".into(), ..Default::default() });
    }

    #[test]
    fn numbers_stored_as_text_are_checked_as_what_they_say() {
        let schema = parse_schema(
            r#"{"columns":[{"name":"code","type":"Text","not_null":true,"unique":true,"regex":"^\\d{4}$"},
                {"name":"day","type":"Date"},{"name":"amount","type":"Decimal128","min":0}]}"#,
        )
        .unwrap();
        let mut wb = Workbook::new();
        let rows = [
            ["code", "day", "amount"],
            ["'1120", "2026-01-05", "10"],
            ["1130", "2026-01-06", "=5*2"],
            ["'1120", "2026-01-07", "10"],
            ["'112", "'2026-01-08", "'500"],
            ["'=1+1", "", "'0.12345678901"],
        ];
        for (r, row) in rows.iter().enumerate() {
            for (c, t) in row.iter().enumerate().filter(|(_, t)| !t.is_empty()) {
                wb.set_a1("Sheet1", &format!("{}{}", (b'A' + c as u8) as char, r + 1), t).unwrap();
            }
        }
        wb.recalc();
        let rep = wb.enforce_contract("Sheet1", 1, true, Some(&schema.columns)).unwrap();
        let why: Vec<&str> = rep.rows.iter().map(|r| r.reason.as_str()).collect();
        assert_eq!((rep.passed, rep.quarantined), (2, 3), "{why:?}");
        assert!(why[0].contains("중복 값입니다 ('1120')"), "{why:?}");
        assert!(why[1].contains("('112')") && why[1].contains("텍스트로 저장된 값입니다 ('2026-01-08'") && why[1].contains("('500'"), "{why:?}");
        assert!(why[2].contains("('=1+1')") && why[2].contains("9자리를 넘는"), "{why:?}");
        // the quarantine sheet shows the text itself, and typing it again gives the same cell
        let q = wb.sheet("_Quarantine_Sheet1").unwrap();
        assert_eq!(q.value(CellCoord::new(0, 2)), Value::text("1120"));
        assert_eq!(q.cell(CellCoord::new(2, 2)).unwrap().input, "'=1+1");
    }

    #[test]
    fn titles_in_the_column_names_leave_the_first_row_to_check() {
        let mut wb = Workbook::new();
        for (a, t) in [("A1", "김"), ("B1", "없음"), ("A2", "이"), ("B2", "5")] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        let sh = wb.sheet_mut("Sheet1").unwrap();
        sh.column_mut(0).name = "이름".into();
        sh.column_mut(1).name = "점수".into();
        sh.column_mut(1).set_contract(&Contract { regex: "[0-9]+".into(), ..Default::default() });
        // the desktop asks for one title row
        let rep = wb.enforce_contract("Sheet1", 1, true, None).unwrap();
        assert_eq!((rep.checked, rep.quarantined, rep.rows[0].source_row), (2, 1, 1));
        assert!(rep.rows[0].reason.starts_with("점수"), "{}", rep.rows[0].reason);
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), "이");
    }
}
