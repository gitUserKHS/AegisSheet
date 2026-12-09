//! Excel `.xlsx` (Office Open XML SpreadsheetML) import and export.
//!
//! - Import: values, shared and inline strings (rich text flattened), booleans, errors, dates
//!   (from number formats, 1900 and 1904 date systems), units carried in number formats
//!   (`General" kg"`), formulas including shared and array formulas, defined names, column
//!   widths and frozen panes. A formula this engine cannot parse keeps its text and shows
//!   Excel's cached value.
//! - Export: the same, with cached formula results, spilled arrays as array formulas, units as
//!   number formats. Locked encrypted cells are never written.
//!
//! - Formatting both ways: fonts, fills, borders, number formats, alignment, wrapping, merged
//!   cells, row heights, hidden rows and columns, hyperlinks and data validation. Notes are
//!   imported. Charts, pivots and conditional formats are not written to .xlsx yet.
//!
//! Zero-trust: ZIP bomb / zip-slip pre-check, bounded DEFLATE, DOCTYPE/ENTITY rejection.

use crate::xlsx_style::{self, StyleSheet};
use crate::xml::{attr, escape, ooxml_unescape, Event, Reader};
use crate::zip::{self, Entry};
use aegis_core::present::{link_allowed, AutoFilter, CellStyle};
use aegis_core::value::{col_name, format_roundtrip, input_text};
use aegis_core::{CellCoord, Decimal128, ErrorCode, IsoDate, Unit, Value, Workbook, LOCKED_TEXT};
use aegis_security::guard::{validate_xml, ZipLimits};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug)]
pub struct ImportOptions {
    pub max_cells: u64,
    pub max_uncompressed_bytes: u64,
    pub keep_formulas: bool,
}

impl Default for ImportOptions {
    fn default() -> Self {
        ImportOptions { max_cells: 20_000_000, max_uncompressed_bytes: 1 << 30, keep_formulas: true }
    }
}

#[derive(Debug, Default)]
pub struct ImportReport {
    pub sheets: Vec<String>,
    pub cells: u64,
    pub formulas: u64,
    /// formulas this engine cannot parse: their text is kept and Excel's cached value shown
    pub formulas_as_values: u64,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ExportOptions {
    /// Write the plaintext of unlocked encrypted columns (otherwise they are left out)
    pub include_decrypted: bool,
}

#[derive(Debug, Default)]
pub struct ExportReport {
    pub cells: u64,
    pub warnings: Vec<String>,
}

// ---- formula text --------------------------------------------------------------------------

fn quoted_end(b: &[u8], mut i: usize) -> usize {
    let q = b[i];
    i += 1;
    while i < b.len() {
        if b[i] == q {
            if i + 1 < b.len() && b[i + 1] == q {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    i
}

/// Excel file-format formula text -> engine text (drops `_xlfn.` / `_xlws.` / `_xlpm.` prefixes,
/// `ANCHORARRAY(A1)` -> `A1#`).
pub fn formula_from_ooxml(f: &str) -> String {
    let b = f.as_bytes();
    let mut out = String::with_capacity(f.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            let e = quoted_end(b, i);
            out.push_str(&f[i..e]);
            i = e;
            continue;
        }
        if c == b'_' && i + 6 <= b.len() {
            let pre = &b[i..i + 6];
            if [&b"_xlfn."[..], b"_xlws.", b"_xlpm."].iter().any(|p| pre.eq_ignore_ascii_case(p)) {
                i += 6;
                continue;
            }
            if b.get(i..i + 7).is_some_and(|p| p.eq_ignore_ascii_case(b"_xludf.")) {
                i += 7;
                continue;
            }
        }
        if (c == b'A' || c == b'a') && b.get(i..i + 12).is_some_and(|p| p.eq_ignore_ascii_case(b"ANCHORARRAY(")) {
            if let Some(close) = f[i + 12..].find(')') {
                let inner = f[i + 12..i + 12 + close].trim();
                if !inner.is_empty() && !inner.contains(['(', ',']) {
                    out.push_str(inner);
                    out.push('#');
                    i += 12 + close + 1;
                    continue;
                }
            }
        }
        let ch = f[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

const FUTURE: &[&str] = &[
    "XLOOKUP",
    "XMATCH",
    "IFS",
    "SWITCH",
    "CONCAT",
    "TEXTJOIN",
    "MAXIFS",
    "MINIFS",
    "IFNA",
    "XOR",
    "DAYS",
    "STDEV.S",
    "STDEV.P",
    "VAR.S",
    "VAR.P",
    "CEILING.MATH",
    "FLOOR.MATH",
    "SORTBY",
    "UNIQUE",
    "SEQUENCE",
    "LET",
    "LAMBDA",
    "AGGREGATE",
    "MODE.SNGL",
    "PERCENTILE.INC",
    "PERCENTILE.EXC",
    "QUARTILE.INC",
    "QUARTILE.EXC",
    "NORM.DIST",
    "NORM.INV",
    "NORM.S.DIST",
    "NORM.S.INV",
    "T.DIST",
    "T.INV",
    "T.INV.2T",
    "CHISQ.DIST",
    "BINOM.DIST",
    "POISSON.DIST",
    "EXPON.DIST",
    "TEXTBEFORE",
    "TEXTAFTER",
    "TEXTSPLIT",
    "VSTACK",
    "HSTACK",
    "TAKE",
    "DROP",
    "CHOOSECOLS",
    "CHOOSEROWS",
    "TOCOL",
    "TOROW",
    "WRAPROWS",
    "WRAPCOLS",
    "RANDARRAY",
    "COVARIANCE.S",
    "COVARIANCE.P",
    "GAMMA",
    "GAUSS",
    "PHI",
    "ISOWEEKNUM",
    "ARABIC",
    "BASE",
    "DECIMAL",
    "COT",
    "SEC",
    "CSC",
    "ACOT",
    "COTH",
    "SECH",
    "CSCH",
    "ACOTH",
];

/// Engine formula text -> Excel file-format text (`_xlfn.` for post-2007 functions,
/// `A1#` -> `_xlfn.ANCHORARRAY(A1)`).
pub fn formula_to_ooxml(f: &str) -> String {
    let f = f.strip_prefix('=').unwrap_or(f);
    let b = f.as_bytes();
    let mut out = String::with_capacity(f.len() + 16);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            let e = quoted_end(b, i);
            out.push_str(&f[i..e]);
            i = e;
            continue;
        }
        let word_start = c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c == b'\'';
        if word_start && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.' || b[i - 1] == b'_')) {
            let mut j = i;
            if c == b'\'' {
                j = quoted_end(b, i);
            }
            while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'_' | b'.' | b'$' | b'!' | b':')) {
                if b[j] == b'\'' {
                    j = quoted_end(b, j);
                    continue;
                }
                j += 1;
            }
            let word = &f[i..j];
            if j < b.len() && b[j] == b'#' {
                out.push_str("_xlfn.ANCHORARRAY(");
                out.push_str(word);
                out.push(')');
                i = j + 1;
                continue;
            }
            if j < b.len() && b[j] == b'(' {
                let up = word.to_ascii_uppercase();
                if matches!(up.as_str(), "SORT" | "FILTER") {
                    out.push_str("_xlfn._xlws.");
                } else if FUTURE.contains(&up.as_str()) {
                    out.push_str("_xlfn.");
                }
            }
            out.push_str(word);
            i = j;
            continue;
        }
        let ch = f[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Shifts the relative parts of cell references by (dr, dc), as Excel's shared formulas need.
pub fn shift_formula(f: &str, dr: i64, dc: i64) -> String {
    if dr == 0 && dc == 0 {
        return f.to_string();
    }
    let b = f.as_bytes();
    let mut out = String::with_capacity(f.len() + 8);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            let e = quoted_end(b, i);
            out.push_str(&f[i..e]);
            i = e;
            continue;
        }
        let boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'_' | b'.' | b'$'));
        if boundary && (c == b'$' || c.is_ascii_alphabetic()) {
            // [$]letters[$]digits not followed by a name character or '('
            let mut j = i;
            let col_abs = b[j] == b'$';
            if col_abs {
                j += 1;
            }
            let ls = j;
            while j < b.len() && b[j].is_ascii_alphabetic() && j - ls < 4 {
                j += 1;
            }
            let letters = &f[ls..j];
            let row_abs = j < b.len() && b[j] == b'$';
            let mut k = if row_abs { j + 1 } else { j };
            let ds = k;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            let digits = &f[ds..k];
            let ends = k >= b.len() || !(b[k].is_ascii_alphanumeric() || matches!(b[k], b'_' | b'(' | b'.'));
            if (1..=3).contains(&letters.len()) && !digits.is_empty() && ends {
                if let (Some(col), Ok(row)) = (aegis_core::value::col_index(&letters.to_ascii_uppercase()), digits.parse::<i64>()) {
                    let nc = if col_abs { col as i64 } else { col as i64 + dc };
                    let nr = if row_abs { row } else { row + dr };
                    if (0..16_384).contains(&nc) && nr >= 1 {
                        out.push_str(if col_abs { "$" } else { "" });
                        out.push_str(&col_name(nc as u32));
                        out.push_str(if row_abs { "$" } else { "" });
                        out.push_str(&nr.to_string());
                    } else {
                        out.push_str("#REF!");
                    }
                    i = k;
                    continue;
                }
            }
            // not a reference: copy the whole word
            let mut e = i + 1;
            while e < b.len() && (b[e].is_ascii_alphanumeric() || matches!(b[e], b'_' | b'.')) {
                e += 1;
            }
            out.push_str(&f[i..e]);
            i = e;
            continue;
        }
        let ch = f[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ---- import ------------------------------------------------------------------------------------

#[derive(Clone)]
enum NumStyle {
    Plain,
    Date,
    Unit(Unit),
}

fn is_date_format(code: &str) -> bool {
    let b = code.as_bytes();
    let (mut q, mut br) = (false, false);
    let mut i = 0;
    while i < b.len() {
        let c = b[i].to_ascii_lowercase();
        if q {
            q = c != b'"';
        } else if br {
            br = c != b']';
        } else if c == b'"' {
            q = true;
        } else if c == b'[' {
            br = true;
        } else if matches!(c, b'\\' | b'_' | b'*') {
            i += 1;
        } else if c == b'y' || c == b'd' {
            return true;
        }
        i += 1;
    }
    false
}

fn unit_from_format(code: &str) -> Option<Unit> {
    let q1 = code.find('"')?;
    let q2 = q1 + 1 + code[q1 + 1..].find('"')?;
    let inner = code[q1 + 1..q2].trim();
    let before = code[..q1].trim();
    if inner.is_empty() || before.is_empty() {
        return None;
    }
    if !(before.eq_ignore_ascii_case("General") || before.chars().all(|c| "0#,.".contains(c))) {
        return None;
    }
    Unit::parse(inner).filter(|u| !u.is_empty())
}

fn builtin_date(id: u32) -> bool {
    (14..=17).contains(&id) || id == 22 || (27..=31).contains(&id) || (34..=36).contains(&id) || (50..=58).contains(&id)
}

fn number_value(text: &str) -> Option<Value> {
    let t = text.trim();
    if let Ok(v) = t.parse::<i64>() {
        return Some(Value::int(v));
    }
    if !t.contains(['e', 'E']) {
        let frac = t.split('.').nth(1).map_or(0, |f| f.trim_end_matches('0').len());
        if frac <= 9 {
            if let Some(d) = Decimal128::parse(t) {
                return Some(Value::dec(d));
            }
        }
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite()).map(Value::num)
}

struct Xlsx {
    parts: HashMap<String, Vec<u8>>,
}

impl Xlsx {
    fn text(&self, name: &str) -> Result<Option<String>, String> {
        let Some(b) = self.parts.get(&name.to_ascii_lowercase()) else { return Ok(None) };
        validate_xml(b).map_err(|e| format!("{name}: {e}"))?;
        String::from_utf8(b.clone()).map(Some).map_err(|_| format!("{name} is not UTF-8"))
    }
}

fn rels(text: &str, base_dir: &str) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    let mut r = Reader::new(text);
    while let Some(ev) = r.next() {
        if let Event::Start("Relationship", a, _) = ev? {
            if let (Some(id), Some(t)) = (attr(&a, "Id"), attr(&a, "Target")) {
                if attr(&a, "TargetMode") == Some("External") {
                    continue;
                }
                out.insert(id.to_string(), resolve(base_dir, t));
            }
        }
    }
    Ok(out)
}

fn resolve(base_dir: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if let Some(abs) = target.strip_prefix('/') {
        return abs.to_string();
    } else {
        base_dir.split('/').filter(|p| !p.is_empty()).collect()
    };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn unique_name(wb: &Workbook, name: &str) -> String {
    let base: String = name.trim().chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect();
    let base = if base.is_empty() { "Sheet".to_string() } else { base };
    if wb.sheet_index(&base).is_none() {
        return base;
    }
    (2..1000).map(|k| format!("{} ({k})", base.chars().take(25).collect::<String>())).find(|c| wb.sheet_index(c).is_none()).unwrap_or(base)
}

/// Imports every worksheet of an .xlsx archive into a new workbook.
pub fn import(bytes: &[u8], opts: &ImportOptions) -> Result<(Workbook, ImportReport), String> {
    let lim = ZipLimits { max_uncompressed_bytes: opts.max_uncompressed_bytes, max_compression_ratio: 200.0, max_entries: 10_000 };
    let entries: Vec<Entry> = zip::unpack(bytes, &lim)?;
    let x = Xlsx { parts: entries.into_iter().map(|e| (e.name.to_ascii_lowercase(), e.data)).collect() };
    let mut rep = ImportReport::default();

    // workbook part from the package relationships
    let root_rels = x.text("_rels/.rels")?.map(|t| rels(&t, "")).transpose()?.unwrap_or_default();
    let wb_part = root_rels.values().find(|t| t.to_ascii_lowercase().ends_with("workbook.xml")).cloned().unwrap_or_else(|| "xl/workbook.xml".into());
    let wb_dir = wb_part.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let wb_xml = x.text(&wb_part)?.ok_or("not an Excel workbook (xl/workbook.xml missing)")?;
    let wb_rels = x
        .text(&format!("{wb_dir}/_rels/{}.rels", wb_part.rsplit('/').next().unwrap_or("workbook.xml")))?
        .map(|t| rels(&t, &wb_dir))
        .transpose()?
        .unwrap_or_default();

    let mut sheets: Vec<(String, String)> = Vec::new();
    let mut names: Vec<(String, String)> = Vec::new();
    let mut date1904 = false;
    let mut r = Reader::new(&wb_xml);
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("workbookPr", a, _) => date1904 = matches!(attr(&a, "date1904"), Some("1" | "true")),
            Event::Start("sheet", a, _) => {
                if let (Some(n), Some(id)) = (attr(&a, "name"), attr(&a, "id")) {
                    if let Some(t) = wb_rels.get(id) {
                        sheets.push((n.to_string(), t.clone()));
                    }
                }
            }
            Event::Start("definedName", a, false) => {
                let n = attr(&a, "name").unwrap_or("").to_string();
                let local = attr(&a, "localSheetId").is_some();
                let text = r.text_until_end("definedName")?;
                if n.starts_with("_Aegis") {
                    // markers written by C++ AegisSheet (e.g. the schema header row)
                } else if n.starts_with("_xlnm.") || local {
                    rep.warnings.push(format!("defined name '{n}' (sheet-level or built-in) not imported"));
                } else {
                    names.push((n, text));
                }
            }
            _ => {}
        }
    }
    if sheets.is_empty() {
        return Err("the workbook has no worksheets".into());
    }

    // shared strings
    let mut sst: Vec<String> = Vec::new();
    let sst_part =
        wb_rels.values().find(|t| t.to_ascii_lowercase().ends_with("sharedstrings.xml")).cloned().unwrap_or_else(|| format!("{wb_dir}/sharedStrings.xml"));
    if let Some(t) = x.text(&sst_part)? {
        let mut r = Reader::new(&t);
        let mut cur: Option<String> = None;
        let mut in_ph = 0;
        while let Some(ev) = r.next() {
            match ev? {
                Event::Start("si", _, empty) => {
                    if empty {
                        sst.push(String::new());
                    } else {
                        cur = Some(String::new());
                    }
                }
                Event::Start("rPh", _, false) => in_ph += 1,
                Event::End("rPh") => in_ph -= 1,
                Event::Start("t", _, false) => {
                    let s = r.text_until_end("t")?;
                    if in_ph == 0 {
                        if let Some(c) = cur.as_mut() {
                            c.push_str(&ooxml_unescape(&s));
                        }
                    }
                }
                Event::End("si") => sst.push(cur.take().unwrap_or_default()),
                _ => {}
            }
        }
    }

    // number formats of cell styles
    let mut xf_styles: Vec<NumStyle> = Vec::new();
    let mut xf_looks: Vec<CellStyle> = Vec::new();
    let styles_part = wb_rels.values().find(|t| t.to_ascii_lowercase().ends_with("styles.xml")).cloned().unwrap_or_else(|| format!("{wb_dir}/styles.xml"));
    if let Some(t) = x.text(&styles_part)? {
        xf_looks = xlsx_style::parse_styles(&t, &|c| !is_date_format(c) && unit_from_format(c).is_none())?;
        let mut fmts: HashMap<u32, String> = HashMap::new();
        let mut r = Reader::new(&t);
        let mut in_xfs = false;
        while let Some(ev) = r.next() {
            match ev? {
                Event::Start("numFmt", a, _) => {
                    if let (Some(id), Some(code)) = (attr(&a, "numFmtId").and_then(|v| v.parse().ok()), attr(&a, "formatCode")) {
                        fmts.insert(id, code.to_string());
                    }
                }
                Event::Start("cellXfs", _, empty) => in_xfs = !empty,
                Event::End("cellXfs") => in_xfs = false,
                Event::Start("xf", a, _) if in_xfs => {
                    let id: u32 = attr(&a, "numFmtId").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let st = match fmts.get(&id) {
                        Some(code) if is_date_format(code) => NumStyle::Date,
                        Some(code) => unit_from_format(code).map_or(NumStyle::Plain, NumStyle::Unit),
                        None if builtin_date(id) => NumStyle::Date,
                        None => NumStyle::Plain,
                    };
                    xf_styles.push(st);
                }
                _ => {}
            }
        }
    }

    let mut wb = Workbook::empty();
    for (name, part) in &sheets {
        let Some(text) = x.text(part)? else {
            rep.warnings.push(format!("worksheet part {part} missing; sheet '{name}' skipped"));
            continue;
        };
        let sname = unique_name(&wb, name);
        let si = wb.add_sheet(&sname)?;
        rep.sheets.push(sname.clone());
        let mut widths: Vec<(u32, u32, u32)> = Vec::new();
        let mut shared: HashMap<String, (String, CellCoord)> = HashMap::new();
        let mut array_ranges: Vec<(CellCoord, CellCoord)> = Vec::new();
        let mut hyperlinks: Vec<(CellCoord, String)> = Vec::new();
        let (part_dir, part_file) = part.rsplit_once('/').unwrap_or(("", part.as_str()));
        let sheet_rels = match x.text(&format!("{part_dir}/_rels/{part_file}.rels"))? {
            Some(t) => xlsx_style::sheet_rels(&t)?,
            None => HashMap::new(),
        };
        let sh = &mut wb.sheets_mut()[si];
        let mut r = Reader::new(&text);
        let mut row: u64 = 0;
        let mut next_col: u32 = 0;
        while let Some(ev) = r.next() {
            match ev? {
                Event::Start("pane", a, _) if attr(&a, "state").is_some_and(|s| s.starts_with("frozen")) => {
                    sh.frozen_cols = attr(&a, "xSplit").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0).clamp(0.0, 1024.0) as u32;
                    sh.frozen_rows = attr(&a, "ySplit").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0).clamp(0.0, 2e6) as u64;
                }
                Event::Start("col", a, _) => {
                    let lo: u32 = attr(&a, "min").and_then(|v| v.parse().ok()).unwrap_or(1);
                    let hi: u32 = attr(&a, "max").and_then(|v| v.parse().ok()).unwrap_or(lo);
                    if let Some(w) = attr(&a, "width").and_then(|v| v.parse::<f64>().ok()) {
                        widths.push((lo.max(1) - 1, hi.clamp(lo, 16_384) - 1, (w * 7.0 + 5.0).round().clamp(40.0, 1790.0) as u32));
                    }
                    if matches!(attr(&a, "hidden"), Some("1" | "true")) && hi - lo < 16_384 {
                        sh.look.hidden_cols.extend(lo.max(1) - 1..hi.clamp(lo, 16_384));
                    }
                }
                Event::Start("row", a, _) => {
                    if let Some(rv) = attr(&a, "r").and_then(|v| v.parse::<u64>().ok()) {
                        row = rv.saturating_sub(1);
                    }
                    next_col = 0;
                    if matches!(attr(&a, "customHeight"), Some("1" | "true")) {
                        if let Some(ht) = attr(&a, "ht").and_then(|v| v.parse::<f64>().ok()).filter(|h| h.is_finite()) {
                            sh.look.row_heights.insert(row, (ht * 96.0 / 72.0).round().clamp(2.0, 2000.0) as u32);
                        }
                    }
                    if matches!(attr(&a, "hidden"), Some("1" | "true")) {
                        sh.look.hidden_rows.insert(row);
                    }
                }
                Event::Start("mergeCell", a, _) => {
                    if let Some(m) = attr(&a, "ref").and_then(xlsx_style::area_ref) {
                        let _ = sh.look.merge(m);
                    }
                }
                Event::Start("hyperlink", a, _) => {
                    let target = attr(&a, "id").and_then(|id| sheet_rels.get(id)).filter(|t| t.1).map(|t| t.0.clone());
                    if let (Some(at), Some(t)) = (attr(&a, "ref").and_then(xlsx_style::area_ref), target) {
                        hyperlinks.push((at.start(), t));
                    }
                }
                Event::Start("autoFilter", a, _) => {
                    if let Some(f) = attr(&a, "ref").and_then(xlsx_style::area_ref) {
                        sh.look.filter = Some(AutoFilter { header_row: f.r0, c0: f.c0, c1: f.c1, ..Default::default() });
                    }
                }
                Event::Start("dataValidation", a, empty) => {
                    let kind = attr(&a, "type").unwrap_or("").to_string();
                    let op = attr(&a, "operator").map(str::to_string);
                    let sqref = attr(&a, "sqref").unwrap_or("").to_string();
                    let (mut f1, mut f2) = (String::new(), String::new());
                    if !empty {
                        while let Some(ev) = r.next() {
                            match ev? {
                                Event::Start("formula1", _, false) => f1 = r.text_until_end("formula1")?,
                                Event::Start("formula2", _, false) => f2 = r.text_until_end("formula2")?,
                                Event::End("dataValidation") => break,
                                _ => {}
                            }
                        }
                    }
                    if let Some(v) = xlsx_style::validation_from(&kind, op.as_deref(), &sqref, &f1, &f2) {
                        sh.look.validations.push(v);
                    }
                }
                Event::End("row") => row += 1,
                Event::Start("c", a, empty) => {
                    let at = attr(&a, "r").and_then(CellCoord::from_a1).unwrap_or(CellCoord::new(row, next_col));
                    next_col = at.col + 1;
                    let ty = attr(&a, "t").unwrap_or("n").to_string();
                    let s_idx = attr(&a, "s").and_then(|v| v.parse::<usize>().ok());
                    let style = s_idx.and_then(|i| xf_styles.get(i)).cloned().unwrap_or(NumStyle::Plain);
                    if let Some(look) = s_idx.and_then(|i| xf_looks.get(i)).filter(|l| !l.is_default()) {
                        sh.look.styles.set(at, look.clone());
                    }
                    let (mut v_text, mut f_text, mut is_text): (Option<String>, Option<String>, Option<String>) = (None, None, None);
                    let mut f_attrs: Vec<(String, String)> = Vec::new();
                    if !empty {
                        while let Some(ev) = r.next() {
                            match ev? {
                                Event::Start("v", _, false) => v_text = Some(r.text_until_end("v")?),
                                Event::Start("f", fa, fe) => {
                                    f_attrs = fa.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
                                    f_text = Some(if fe { String::new() } else { r.text_until_end("f")? });
                                }
                                Event::Start("is", _, false) => {
                                    let mut s = String::new();
                                    loop {
                                        match r.next().ok_or("unterminated <is>")?? {
                                            Event::Start("t", _, false) => s.push_str(&ooxml_unescape(&r.text_until_end("t")?)),
                                            Event::Start("rPh", _, false) => {
                                                r.text_until_end("rPh")?;
                                            }
                                            Event::End("is") => break,
                                            _ => {}
                                        }
                                    }
                                    is_text = Some(s);
                                }
                                Event::End("c") => break,
                                _ => {}
                            }
                        }
                    }
                    let fa = |k: &str| f_attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
                    // value
                    let value = match ty.as_str() {
                        "s" => v_text.as_deref().and_then(|v| v.trim().parse::<usize>().ok()).and_then(|i| sst.get(i)).map(|s| Value::text(s.clone())),
                        "str" => v_text.map(|s| Value::text(ooxml_unescape(&s))),
                        "inlineStr" => is_text.map(Value::text),
                        "b" => v_text.map(|v| Value::Bool(v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))),
                        "e" => v_text.map(|v| ErrorCode::parse(v.trim()).map_or_else(|| Value::text(v.trim()), Value::err)),
                        "d" => v_text.and_then(|v| IsoDate::parse(v.trim()).map(Value::Date)),
                        _ => v_text.as_deref().and_then(number_value).map(|v| match &style {
                            NumStyle::Date => v.as_f64().and_then(|s| IsoDate::from_excel_serial(if date1904 { s + 1462.0 } else { s })).map_or(v, Value::Date),
                            NumStyle::Unit(u) => v.with_unit(Some(std::sync::Arc::new(u.clone()))),
                            NumStyle::Plain => v,
                        }),
                    };
                    // formula
                    let mut formula: Option<String> = None;
                    if let Some(ft) = f_text {
                        let kind = fa("t").unwrap_or("normal");
                        if kind == "shared" {
                            if let Some(si) = fa("si") {
                                if !ft.trim().is_empty() {
                                    shared.insert(si.to_string(), (ft.clone(), at));
                                    formula = Some(ft);
                                } else if let Some((master, m_at)) = shared.get(si) {
                                    formula = Some(shift_formula(master, at.row as i64 - m_at.row as i64, at.col as i64 - m_at.col as i64));
                                }
                            }
                        } else if !ft.trim().is_empty() {
                            if kind == "array" {
                                if let Some((a0, a1)) =
                                    fa("ref").and_then(|rf| rf.split_once(':')).and_then(|(x, y)| Some((CellCoord::from_a1(x)?, CellCoord::from_a1(y)?)))
                                {
                                    array_ranges.push((a0, a1));
                                }
                            }
                            formula = Some(ft);
                        }
                    }
                    if formula.is_none()
                        && array_ranges.iter().any(|(a0, a1)| at != *a0 && at.row >= a0.row && at.row <= a1.row && at.col >= a0.col && at.col <= a1.col)
                    {
                        continue; // a cell of a spilled array: the anchor recreates it
                    }
                    match (formula.filter(|_| opts.keep_formulas), value) {
                        (Some(f), cached) => {
                            let text = format!("={}", formula_from_ooxml(f.trim()));
                            if !sh.put_formula_cached(at, &text, cached.unwrap_or(Value::Empty)) {
                                rep.formulas_as_values += 1;
                                if rep.formulas_as_values <= 20 {
                                    rep.warnings.push(format!("{sname}!{}: formula kept as written, Excel's value shown: {text}", at.to_a1()));
                                }
                            }
                            rep.formulas += 1;
                        }
                        (None, Some(v)) if !v.is_empty() => sh.put_value(at, input_text(&v), v),
                        _ => continue,
                    }
                    rep.cells += 1;
                    if rep.cells > opts.max_cells {
                        return Err(format!("the workbook has more than {} cells", opts.max_cells));
                    }
                }
                _ => {}
            }
        }
        for (at, url) in hyperlinks {
            if link_allowed(&url) {
                sh.look.links.insert(at, url);
            }
        }
        for (_, (target, external)) in sheet_rels.iter().filter(|(_, t)| !t.1 && t.0.to_ascii_lowercase().contains("comments")) {
            let _ = external;
            if let Some(t) = x.text(&resolve(part_dir, target))? {
                for (at, note) in xlsx_style::parse_comments(&t)? {
                    sh.look.notes.insert(at, note);
                }
            }
        }
        let used = sh.used_size().1;
        for (lo, hi, px) in widths {
            for c in lo..=hi.min(used.saturating_sub(1)) {
                sh.column_mut(c).width_px = px;
            }
        }
    }
    for (n, f) in names {
        let text = formula_from_ooxml(&f);
        if wb.load_name(&n, &text, "").is_err() {
            rep.warnings.push(format!("defined name '{n}' skipped"));
        }
    }
    if wb.sheets().is_empty() {
        return Err("no readable worksheets".into());
    }
    wb.recalc();
    Ok((wb, rep))
}

// ---- export ------------------------------------------------------------------------------------

const EXCEL_ERRORS: &[ErrorCode] =
    &[ErrorCode::DivZero, ErrorCode::Value, ErrorCode::Ref, ErrorCode::Name, ErrorCode::Num, ErrorCode::NA, ErrorCode::Spill, ErrorCode::Calc];

struct Sst {
    list: Vec<String>,
    index: HashMap<String, usize>,
    refs: usize,
}

impl Sst {
    fn id(&mut self, s: &str) -> usize {
        self.refs += 1;
        if let Some(&i) = self.index.get(s) {
            return i;
        }
        self.list.push(s.to_string());
        self.index.insert(s.to_string(), self.list.len() - 1);
        self.list.len() - 1
    }
}

/// `<c>` element for a value (formula text optional) in a cell style.
fn cell_xml(at: CellCoord, v: &Value, formula: Option<(&str, Option<String>)>, look: Option<&CellStyle>, styles: &mut StyleSheet, sst: &mut Sst) -> String {
    if let Value::Array(a) = v {
        return cell_xml(at, a.data.first().unwrap_or(&Value::Empty), formula, look, styles, sst);
    }
    let r = at.to_a1();
    let f = formula.map(|(text, array_ref)| match array_ref {
        Some(rf) => format!(r#"<f t="array" ref="{rf}">{}</f>"#, escape(&formula_to_ooxml(text), false)),
        None => format!("<f>{}</f>", escape(&formula_to_ooxml(text), false)),
    });
    let fx = f.as_deref().unwrap_or("");
    let style = |styles: &mut StyleSheet, v: &Value| -> String {
        let value_fmt = match v {
            Value::Date(d) => Some(if d.has_time() { "yyyy-mm-dd hh:mm:ss".to_string() } else { "yyyy-mm-dd".to_string() }),
            _ => v.unit().map(|u| u.to_string()).filter(|u| !u.is_empty()).map(|u| format!("General\"{}\"", format!(" {u}").replace('"', ""))),
        };
        match styles.xf(look, value_fmt.as_deref()) {
            0 => String::new(),
            i => format!(r#" s="{i}""#),
        }
    };
    match v {
        Value::Int(..) | Value::Double(..) | Value::Decimal(..) => {
            let num = match v {
                Value::Double(x, _) if !x.is_finite() => return format!(r#"<c r="{r}" t="e">{fx}<v>#NUM!</v></c>"#),
                Value::Double(x, _) => format_roundtrip(*x),
                other => other.raw_string(),
            };
            format!(r#"<c r="{r}"{}>{fx}<v>{num}</v></c>"#, style(styles, v))
        }
        Value::Date(d) => format!(r#"<c r="{r}"{}>{fx}<v>{}</v></c>"#, style(styles, v), format_roundtrip(d.to_excel_serial())),
        Value::Bool(b) => format!(r#"<c r="{r}"{} t="b">{fx}<v>{}</v></c>"#, style(styles, v), *b as u8),
        Value::Error(e) if EXCEL_ERRORS.contains(e) => format!(r#"<c r="{r}"{} t="e">{fx}<v>{}</v></c>"#, style(styles, v), e.as_str()),
        Value::Error(e) => format!(r#"<c r="{r}"{} t="str">{fx}<v>{}</v></c>"#, style(styles, v), e.as_str()),
        Value::Text(s) if f.is_some() => format!(r#"<c r="{r}"{} t="str">{fx}<v>{}</v></c>"#, style(styles, v), escape(s, false)),
        Value::Text(s) => format!(r#"<c r="{r}"{} t="s"><v>{}</v></c>"#, style(styles, v), sst.id(s)),
        Value::Empty if f.is_some() => format!(r#"<c r="{r}"{}>{fx}</c>"#, style(styles, v)),
        Value::Empty => match style(styles, v) {
            s if s.is_empty() => String::new(),
            s => format!(r#"<c r="{r}"{s}/>"#),
        },
        Value::Array(_) => String::new(),
    }
}

/// Exports the workbook as an .xlsx archive.
pub fn export(wb: &Workbook, opts: &ExportOptions) -> Result<(Vec<u8>, ExportReport), String> {
    let mut rep = ExportReport::default();
    let mut styles = StyleSheet::new();
    let mut sheet_rels: Vec<Option<String>> = Vec::new();
    let mut sst = Sst { list: Vec::new(), index: HashMap::new(), refs: 0 };
    let mut sheet_xml: Vec<String> = Vec::new();
    for sh in wb.sheets() {
        let mut cells: BTreeMap<(u64, u32), String> = BTreeMap::new();
        let mut skipped_enc = 0u64;
        for (at, cell) in sh.cells() {
            if sh.is_encrypted(at.col)
                && (!opts.include_decrypted
                    || cell.input == LOCKED_TEXT
                    || !wb.is_key_unlocked(&sh.column(at.col).map(|c| c.key_id.clone()).unwrap_or_default()))
            {
                skipped_enc += 1;
                continue;
            }
            let is_formula = cell.input.starts_with('=') && cell.input.len() > 1;
            let xml = match (&cell.spill, is_formula) {
                (Some(arr), true) => {
                    let end = CellCoord::new(at.row + arr.rows as u64 - 1, at.col + arr.cols as u32 - 1);
                    for r in 0..arr.rows {
                        for c in 0..arr.cols {
                            if r + c == 0 {
                                continue;
                            }
                            let p = CellCoord::new(at.row + r as u64, at.col + c as u32);
                            let x = cell_xml(p, arr.at(r, c), None, sh.look.style(p), &mut styles, &mut sst);
                            if !x.is_empty() {
                                cells.insert((p.row, p.col), x);
                            }
                        }
                    }
                    cell_xml(*at, arr.at(0, 0), Some((&cell.input, Some(format!("{}:{}", at.to_a1(), end.to_a1())))), sh.look.style(*at), &mut styles, &mut sst)
                }
                (_, true) => cell_xml(*at, &cell.value, Some((&cell.input, None)), sh.look.style(*at), &mut styles, &mut sst),
                _ => cell_xml(*at, &cell.value, None, sh.look.style(*at), &mut styles, &mut sst),
            };
            if !xml.is_empty() {
                cells.insert((at.row, at.col), xml);
                rep.cells += 1;
            }
        }
        // formatted cells without a value
        for (at, st) in sh.look.styles.iter() {
            if let std::collections::btree_map::Entry::Vacant(e) = cells.entry((at.row, at.col)) {
                if sh.cell(*at).is_some() {
                    continue;
                }
                let x = cell_xml(*at, &Value::Empty, None, Some(st), &mut styles, &mut sst);
                if !x.is_empty() {
                    e.insert(x);
                }
            }
        }
        if skipped_enc > 0 {
            rep.warnings.push(format!("{}: {skipped_enc} encrypted cell(s) not exported", sh.name));
        }
        let look = &sh.look;
        for (what, n) in [("chart(s)", look.charts.len()), ("conditional format(s)", look.cond_rules.len()), ("note(s)", look.notes.len())] {
            if n > 0 {
                rep.warnings.push(format!("{}: {n} {what} not written to .xlsx (kept in .aegis files)", sh.name));
            }
        }
        let mut x = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
        );
        if sh.frozen_rows > 0 || sh.frozen_cols > 0 {
            let tl = CellCoord::new(sh.frozen_rows, sh.frozen_cols).to_a1();
            let pane = match (sh.frozen_rows > 0, sh.frozen_cols > 0) {
                (true, true) => "bottomRight",
                (true, false) => "bottomLeft",
                _ => "topRight",
            };
            x.push_str(&format!(
                r#"<sheetViews><sheetView workbookViewId="0"><pane{}{} topLeftCell="{tl}" activePane="{pane}" state="frozen"/></sheetView></sheetViews>"#,
                if sh.frozen_cols > 0 { format!(r#" xSplit="{}""#, sh.frozen_cols) } else { String::new() },
                if sh.frozen_rows > 0 { format!(r#" ySplit="{}""#, sh.frozen_rows) } else { String::new() },
            ));
        }
        let col_set: std::collections::BTreeSet<u32> =
            sh.columns.iter().enumerate().filter(|(_, c)| c.width_px != 110).map(|(i, _)| i as u32).chain(look.hidden_cols.iter().copied()).collect();
        let widths: Vec<String> = col_set
            .iter()
            .map(|&i| {
                let px = sh.column(i).map_or(110, |c| c.width_px);
                let hidden = if look.hidden_cols.contains(&i) { r#" hidden="1""# } else { "" };
                format!(r#"<col min="{0}" max="{0}" width="{1:.2}" customWidth="1"{hidden}/>"#, i + 1, (px as f64 - 5.0) / 7.0)
            })
            .collect();
        if !widths.is_empty() {
            x.push_str(&format!("<cols>{}</cols>", widths.concat()));
        }
        x.push_str("<sheetData>");
        let row_attrs = |r: u64| -> String {
            let mut a = String::new();
            if let Some(h) = look.row_heights.get(&r) {
                a.push_str(&format!(r#" ht="{:.2}" customHeight="1""#, *h as f64 * 72.0 / 96.0));
            }
            if look.hidden_rows.contains(&r) {
                a.push_str(r#" hidden="1""#);
            }
            a
        };
        let mut rows: BTreeMap<u64, Vec<&String>> = BTreeMap::new();
        for ((r, _), c) in &cells {
            rows.entry(*r).or_default().push(c);
        }
        for r in look.row_heights.keys().chain(look.hidden_rows.iter()) {
            rows.entry(*r).or_default();
        }
        for (r, list) in &rows {
            if list.is_empty() {
                x.push_str(&format!(r#"<row r="{}"{}/>"#, r + 1, row_attrs(*r)));
            } else {
                x.push_str(&format!(r#"<row r="{}"{}>"#, r + 1, row_attrs(*r)));
                for c in list {
                    x.push_str(c);
                }
                x.push_str("</row>");
            }
        }
        x.push_str("</sheetData>");
        if let Some(f) = &look.filter {
            x.push_str(&xlsx_style::filter_xml(f, sh.used_size().0.saturating_sub(1)));
        }
        if !look.merges.is_empty() {
            x.push_str(&format!(r#"<mergeCells count="{}">"#, look.merges.len()));
            for m in &look.merges {
                x.push_str(&format!(r#"<mergeCell ref="{}"/>"#, m.label()));
            }
            x.push_str("</mergeCells>");
        }
        x.push_str(&xlsx_style::validations_xml(&look.validations));
        if look.links.is_empty() {
            sheet_rels.push(None);
        } else {
            let mut rel = String::from(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            );
            x.push_str("<hyperlinks>");
            for (i, (at, url)) in look.links.iter().enumerate() {
                x.push_str(&format!(r#"<hyperlink ref="{}" r:id="rIdL{}"/>"#, at.to_a1(), i + 1));
                rel.push_str(&format!(
                    r#"<Relationship Id="rIdL{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="{}" TargetMode="External"/>"#,
                    i + 1,
                    escape(url, true)
                ));
            }
            x.push_str("</hyperlinks>");
            rel.push_str("</Relationships>");
            sheet_rels.push(Some(rel));
        }
        x.push_str("</worksheet>");
        sheet_xml.push(x);
    }

    let n = sheet_xml.len();
    let mut wbx = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><bookViews><workbookView/></bookViews><sheets>"#,
    );
    for (i, sh) in wb.sheets().iter().enumerate() {
        wbx.push_str(&format!(r#"<sheet name="{}" sheetId="{}" r:id="rId{}"/>"#, escape(&sh.name, true), i + 1, i + 1));
    }
    wbx.push_str("</sheets>");
    let names: Vec<String> = wb
        .names()
        .map(|d| format!(r#"<definedName name="{}">{}</definedName>"#, escape(&d.name, true), escape(&formula_to_ooxml(&d.formula), false)))
        .collect();
    if !names.is_empty() {
        wbx.push_str(&format!("<definedNames>{}</definedNames>", names.concat()));
    }
    wbx.push_str(r#"<calcPr calcId="191029" fullCalcOnLoad="1"/></workbook>"#);

    let mut wb_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for i in 1..=n {
        wb_rels.push_str(&format!(r#"<Relationship Id="rId{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{i}.xml"/>"#));
    }
    wb_rels.push_str(&format!(
        r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
        n + 1
    ));
    wb_rels.push_str(&format!(
        r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>"#,
        n + 2
    ));
    wb_rels.push_str("</Relationships>");

    let mut sst_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{}" uniqueCount="{}">"#,
        sst.refs,
        sst.list.len()
    );
    for s in &sst.list {
        let space = if s.starts_with([' ', '\t', '\n']) || s.ends_with([' ', '\t', '\n']) { r#" xml:space="preserve""# } else { "" };
        sst_xml.push_str(&format!("<si><t{space}>{}</t></si>", escape(s, false)));
    }
    sst_xml.push_str("</sst>");

    let mut ct = String::from(concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
        r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#,
        r#"<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>"#,
        r#"<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
        r#"<Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>"#
    ));
    for i in 1..=n {
        ct.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
    }
    ct.push_str("</Types>");
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;

    let styles_xml = styles.xml();
    let names_owned: Vec<String> = (1..=n).map(|i| format!("xl/worksheets/sheet{i}.xml")).collect();
    let rel_names: Vec<String> = (1..=n).map(|i| format!("xl/worksheets/_rels/sheet{i}.xml.rels")).collect();
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", ct.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("xl/workbook.xml", wbx.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/sharedStrings.xml", sst_xml.as_bytes()),
    ];
    for (i, x) in sheet_xml.iter().enumerate() {
        entries.push((&names_owned[i], x.as_bytes()));
        if let Some(rel) = &sheet_rels[i] {
            entries.push((&rel_names[i], rel.as_bytes()));
        }
    }
    Ok((zip::pack(&entries, &[])?, rep))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formula_text_conversions() {
        assert_eq!(formula_from_ooxml("_xlfn.XLOOKUP(A1,B:B,C:C)+_xlfn.ANCHORARRAY(D1)"), "XLOOKUP(A1,B:B,C:C)+D1#");
        assert_eq!(formula_from_ooxml("\"_xlfn.keep\"&'_xlfn.sheet'!A1"), "\"_xlfn.keep\"&'_xlfn.sheet'!A1");
        assert_eq!(
            formula_to_ooxml("=XLOOKUP(A1,B:B,C:C)+SUM(D1#)+SORT(E1:E9)"),
            "_xlfn.XLOOKUP(A1,B:B,C:C)+SUM(_xlfn.ANCHORARRAY(D1))+_xlfn._xlws.SORT(E1:E9)"
        );
        assert_eq!(formula_to_ooxml("=\"XLOOKUP(\"&Sheet2!A1"), "\"XLOOKUP(\"&Sheet2!A1");
        assert_eq!(shift_formula("A1*$B$2+B$3+$C4+SUM(A1:A3)+LOG10(A1)+\"A1\"", 2, 1), "B3*$B$2+C$3+$C6+SUM(B3:B5)+LOG10(B3)+\"A1\"");
        assert_eq!(shift_formula("Sheet2!A1+'My Sheet'!B2", 1, 0), "Sheet2!A2+'My Sheet'!B3");
        assert_eq!(shift_formula("A1", -1, 0), "#REF!");
        // non-ASCII text right before a prefix check must not split a character
        for f in ["\"없음\"&A1", "대시보드!A1+_xlfn.SUM(1)", "\"값없\"&ANCHORARRAY(A1)", "IF(A1=\"없\",1,2)"] {
            let _ = formula_from_ooxml(f);
            let _ = formula_to_ooxml(f);
            let _ = shift_formula(f, 1, 1);
        }
        assert_eq!(formula_from_ooxml("대시보드!A1+_xlfn.XLOOKUP(1,A:A,B:B)"), "대시보드!A1+XLOOKUP(1,A:A,B:B)");
        assert_eq!(formula_from_ooxml("가_xlfn.ANCHORARRAY(A1)"), "가A1#");
    }

    #[test]
    fn export_import_round_trip() {
        let mut wb = Workbook::new();
        for (a, t) in [
            ("A1", "Item"),
            ("A2", "00101"),
            ("A3", "  padded <&> "),
            ("B1", "120 kg"),
            ("B2", "0.5 kg"),
            ("B3", "=SUM(B1:B2)"),
            ("C1", "2026-11-01"),
            ("C2", "TRUE"),
            ("C3", "#N/A"),
            ("D1", "=SEQUENCE(3)"),
            ("E1", "=SUM(D1#)"),
            ("F1", "0.1"),
            ("F2", "=F1*3"),
            ("G1", "=XLOOKUP(2,D1:D3,D1:D3)"),
        ] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.add_sheet("데이터").unwrap();
        wb.set_a1("데이터", "A1", "=Sheet1!B3*2").unwrap();
        wb.define_name("rate", "0.05").unwrap();
        wb.sheet_mut("Sheet1").unwrap().column_mut(0).width_px = 200;
        wb.sheet_mut("Sheet1").unwrap().frozen_rows = 1;
        wb.recalc();
        let (bytes, rep) = export(&wb, &ExportOptions::default()).unwrap();
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let (back, irep) = import(&bytes, &ImportOptions::default()).unwrap();
        assert_eq!(irep.formulas_as_values, 0, "{:?}", irep.warnings);
        assert_eq!(irep.sheets, vec!["Sheet1".to_string(), "데이터".to_string()]);
        for a in ["A1", "A2", "A3", "B1", "B3", "C1", "C2", "C3", "D1", "D3", "E1", "F2", "G1"] {
            assert_eq!(back.value_a1("Sheet1", a), wb.value_a1("Sheet1", a), "{a}");
        }
        assert_eq!(back.value_a1("Sheet1", "B3").display(), "120.5 kg");
        assert_eq!(back.value_a1("데이터", "A1").display(), "241 kg");
        assert_eq!(back.input("Sheet1", CellCoord::from_a1("D1").unwrap()), Some("=SEQUENCE(3)"));
        assert_eq!(back.names().next().unwrap().formula, "0.05");
        let s1 = back.sheet("Sheet1").unwrap();
        assert_eq!(s1.column(0).unwrap().width_px, 200);
        assert_eq!(s1.frozen_rows, 1);
    }

    #[test]
    fn formatting_round_trip() {
        use aegis_core::present::{Area, HAlign, Validation};
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        let mut wb = Workbook::new();
        for (a, t) in [("A1", "Region"), ("B1", "Sales"), ("A2", "North"), ("B2", "1234.5"), ("C2", "2026-03-01")] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        let money = CellStyle { num_format: "#,##0.00".into(), bold: true, fill_color: Some(0xDDEBF7), align: HAlign::Right, ..Default::default() };
        let look = &mut wb.sheet_mut("Sheet1").unwrap().look;
        look.styles.set(at("B2"), money.clone());
        look.styles.set(at("D5"), CellStyle { fill_color: Some(0xFF0000), ..Default::default() });
        look.merge(Area::new(at("E1"), at("F1"))).unwrap();
        look.row_heights.insert(1, 40);
        look.hidden_cols.insert(6);
        look.hidden_rows.insert(9);
        look.links.insert(at("A2"), "https://example.com/north".into());
        look.validations.push(Validation::parse("North,South", Area::new(at("A2"), at("A9"))).unwrap());
        let (bytes, rep) = export(&wb, &ExportOptions::default()).unwrap();
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let (back, _) = import(&bytes, &ImportOptions::default()).unwrap();
        let s1 = back.sheet("Sheet1").unwrap();
        assert_eq!(s1.look.style(at("B2")), Some(&money));
        assert_eq!(s1.look.style(at("D5")).and_then(|s| s.fill_color), Some(0xFF0000));
        assert!(s1.look.style(at("C2")).is_none(), "date format is carried by the value");
        assert_eq!(back.value_a1("Sheet1", "C2"), wb.value_a1("Sheet1", "C2"));
        assert_eq!(s1.look.merges, vec![Area::new(at("E1"), at("F1"))]);
        assert_eq!(s1.look.row_height(1), 40);
        assert!(s1.look.hidden_cols.contains(&6) && s1.look.hidden_rows.contains(&9));
        assert_eq!(s1.look.links.get(&at("A2")).map(String::as_str), Some("https://example.com/north"));
        assert_eq!(s1.look.validations.len(), 1);
    }
}
