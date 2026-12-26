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
//!   cells, row heights, hidden rows and columns, hyperlinks, data validation, conditional
//!   formats, notes, charts and live pivot tables.
//! - .xlsm: the VBA project and code names are kept as they are (never run).
//! - Sheets whose columns have names get them as row 1, marked by a hidden `_AegisSchemaHeader`
//!   name; importing such a file gives the names back to the schema and removes the row.
//!
//! Zero-trust: ZIP bomb / zip-slip pre-check, bounded DEFLATE, DOCTYPE/ENTITY rejection.

use crate::xlsx_extra::{self, PivotParts, SCHEMA_HEADER};
use crate::xlsx_filter;
use crate::xlsx_fx;
use crate::xlsx_style::{self, Defaults, StyleSheet};
use crate::xlsx_table::{range_names, read_node, read_table, rename_own, OwnNames, Tables};
use crate::xml::{attr, escape, escape_attr, escape_text, from_file_text, to_file_text, Event, Reader};
use crate::zip::{self, Entry};
use aegis_core::formula::legacy::with_at;
use aegis_core::formula::numfmt::is_date_format;
use aegis_core::formula::parser::StructRef;
use aegis_core::formula::rewrite::{has_relative, map_structs, sheet_prefix, struct_text, wrap_filled};
use aegis_core::iterate::Iteration;
use aegis_core::json::Json;
use aegis_core::keep::{Kept, KeptItem, KeptKind, Node, Run};
use aegis_core::page::{Page, SheetState, HEADER_TEXTS};
use aegis_core::pivot;
use aegis_core::present::{link_allowed, Area, CellStyle, Chart, CondRule};
use aegis_core::table::Table;
use aegis_core::value::{col_name, format_roundtrip, input_text, percent_value};
use aegis_core::{Array, CellCoord, Decimal128, ErrorCode, IsoDate, SecretResults, Sheet, Unit, Value, Workbook, LOCKED_TEXT};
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
    /// formulas with functions this program does not have: Excel's saved result stays
    pub formulas_not_calculated: u64,
    pub warnings: Vec<String>,
}

/// How cells whose formulas invoke non-core package functions (e.g. `ODE.SOLVE`, `ECON.ARIMA`)
/// are exported to Excel, which would otherwise show `#NAME?` on recalculation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PackageFormulaExport {
    /// Export formulas as-is alongside cached values (backward compatible).
    #[default]
    KeepFormula,
    /// Export package-function cells as static values and store the original formula in a cell note.
    ValuesWithNotes,
    /// Export package-function cells as static values and list all original formulas in a hidden `_AegisFormulas` sheet.
    ValuesWithHiddenSheet,
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    /// Write the plaintext of unlocked encrypted columns (otherwise they are left out)
    pub include_decrypted: bool,
    /// Write the names of named columns as row 1 (read back by `import`)
    pub header_row_for_named_columns: bool,
    /// .xlsm: macro-enabled workbook with its VBA project
    pub macro_enabled: bool,
    /// Strategy for formulas referencing non-core packages
    pub package_formulas: PackageFormulaExport,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            include_decrypted: false,
            header_row_for_named_columns: true,
            macro_enabled: false,
            package_formulas: PackageFormulaExport::KeepFormula,
        }
    }
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| s.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect()
}

fn extra_str(extras: &[(String, String)], key: &str) -> Option<String> {
    extras.iter().find(|(k, _)| k == key).and_then(|(_, v)| Json::parse(v).ok()).and_then(|j| j.as_str().map(str::to_string)).filter(|s| !s.is_empty())
}

fn set_extra_str(extras: &mut Vec<(String, String)>, key: &str, v: &str) {
    extras.retain(|(k, _)| k != key);
    extras.push((key.to_string(), Json::str(v).dump()));
}

#[derive(Debug, Default)]
pub struct ExportReport {
    /// formulas written with functions Excel does not have (their saved values are shown there)
    pub foreign_formulas: usize,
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

/// Where the brackets opened at `i` close (`판매[[#This Row],[단가]]`); `'` escapes a bracket.
fn bracket_end(b: &[u8], mut i: usize) -> usize {
    let mut depth = 0;
    while i < b.len() {
        match b[i] {
            b'\'' => i += 1,
            b'[' => depth += 1,
            b']' if depth == 1 => return i + 1,
            b']' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Excel file-format formula text -> engine text (drops `_xlfn.` / `_xlws.` / `_xlpm.` prefixes,
/// `ANCHORARRAY(A1)` -> `A1#`, `_xlfn.SINGLE(A1:A9)` -> `@A1:A9`).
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
        if c == b'[' {
            let e = bracket_end(b, i);
            out.push_str(f.get(i..e).unwrap_or(&f[i..]));
            i = if f.is_char_boundary(e) { e } else { b.len() };
            continue;
        }
        if b.get(i..i + 13).is_some_and(|p| p.eq_ignore_ascii_case(b"_xlfn.SINGLE(")) {
            let inner = f[i + 13..].find(')').map(|k| &f[i + 13..i + 13 + k]);
            if let Some(inner) = inner.filter(|t| !t.is_empty() && !t.contains(['(', ',', '+', '*', '/', '^', '&', '=', '<', '>', '"', '[', '{', ' '])) {
                out.push('@');
                out.push_str(inner);
                i += 13 + inner.len() + 1;
                continue;
            }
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
    "SINGLE",
    "ISFORMULA",
    "FORMULATEXT",
    "SHEET",
    "SHEETS",
    "MAP",
    "REDUCE",
    "SCAN",
    "BYROW",
    "BYCOL",
    "MAKEARRAY",
    "EXPAND",
    "MODE.MULT",
    "NUMBERVALUE",
    "COMBINA",
    "PERMUTATIONA",
    "BITAND",
    "BITOR",
    "BITXOR",
    "BITLSHIFT",
    "BITRSHIFT",
    "RANK.AVG",
    "RANK.EQ",
    "PERCENTRANK.INC",
    "PERCENTRANK.EXC",
    "T.DIST.RT",
    "T.DIST.2T",
    "CHISQ.DIST.RT",
    "CHISQ.INV",
    "CHISQ.INV.RT",
    "F.DIST",
    "F.DIST.RT",
    "F.INV",
    "F.INV.RT",
    "GAMMA.DIST",
    "GAMMA.INV",
    "BETA.DIST",
    "BETA.INV",
    "LOGNORM.DIST",
    "LOGNORM.INV",
    "WEIBULL.DIST",
    "HYPGEOM.DIST",
    "NEGBINOM.DIST",
    "BINOM.INV",
    "CONFIDENCE.NORM",
    "CONFIDENCE.T",
    "CHISQ.TEST",
    "F.TEST",
    "T.TEST",
    "Z.TEST",
    "RRI",
    "PDURATION",
    "UNICHAR",
    "UNICODE",
    "SKEW.P",
    "FORECAST.LINEAR",
    "CEILING.PRECISE",
    "FLOOR.PRECISE",
    "BINOM.DIST.RANGE",
    "ERF.PRECISE",
    "ERFC.PRECISE",
    "GAMMALN.PRECISE",
    "MUNIT",
    "IMCOSH",
    "IMCOT",
    "IMCSC",
    "IMCSCH",
    "IMSEC",
    "IMSECH",
    "IMSINH",
    "IMTAN",
    "ENCODEURL",
];

/// Functions of packages that Excel has as well.
const ALSO_IN_EXCEL: &[&str] = &["MDETERM", "MINVERSE", "MMULT", "MUNIT"];

/// Functions of the core engine that Excel does not have.
const NOT_IN_EXCEL: &[&str] = &["CONVERT_FX", "CONVERT_UNIT", "DATATABLE", "STRIP_UNIT", "UNIT"];

/// Functions Excel has and this program does not. Their formulas go back as they came.
const ONLY_IN_EXCEL: &[&str] = &[
    "CALL",
    "CUBEKPIMEMBER",
    "CUBEMEMBER",
    "CUBEMEMBERPROPERTY",
    "CUBERANKEDMEMBER",
    "CUBESET",
    "CUBESETCOUNT",
    "CUBEVALUE",
    "EUROCONVERT",
    "INFO",
    "JIS",
    "PHONETIC",
    "REGISTER.ID",
    "RTD",
    "SQL.REQUEST",
];

/// The same for functions written with `_xlfn.`.
const ONLY_IN_NEW_EXCEL: &[&str] = &[
    "ARRAYTOTEXT",
    "COPILOT",
    "DETECTLANGUAGE",
    "FIELDVALUE",
    "FILTERXML",
    "FORECAST.ETS",
    "FORECAST.ETS.CONFINT",
    "FORECAST.ETS.SEASONALITY",
    "FORECAST.ETS.STAT",
    "GROUPBY",
    "IMAGE",
    "ISOMITTED",
    "PERCENTOF",
    "PIVOTBY",
    "REGEXEXTRACT",
    "REGEXREPLACE",
    "REGEXTEST",
    "STOCKHISTORY",
    "TRANSLATE",
    "TRIMRANGE",
    "VALUETOTEXT",
    "WEBSERVICE",
];

/// The names `LET` and `LAMBDA` calls of a formula introduce, each with the span it is known in.
fn local_names(f: &str) -> Vec<(usize, usize, String)> {
    let b = f.as_bytes();
    let name_byte = |c: u8| c.is_ascii_alphanumeric() || c >= 0x80 || matches!(c, b'_' | b'.');
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if matches!(b[i], b'"' | b'\'') {
            i = quoted_end(b, i);
            continue;
        }
        if !name_byte(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && name_byte(b[i]) {
            i += 1;
        }
        let is_let = f[start..i].eq_ignore_ascii_case("LET");
        if b.get(i) != Some(&b'(') || !(is_let || f[start..i].eq_ignore_ascii_case("LAMBDA")) {
            continue;
        }
        // the arguments of the call
        let (open, mut depth, mut k, mut from) = (i, 0usize, i + 1, i + 1);
        let mut args: Vec<&str> = Vec::new();
        while k < b.len() {
            match b[k] {
                b'"' | b'\'' => {
                    k = quoted_end(b, k);
                    continue;
                }
                b'(' | b'[' | b'{' => depth += 1,
                b')' if depth == 0 => break,
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    args.push(&f[from..k]);
                    from = k + 1;
                }
                _ => {}
            }
            k += 1;
        }
        // the last argument, not in `args`, is what is calculated
        for name in args.iter().step_by(if is_let { 2 } else { 1 }).map(|a| a.trim()) {
            if !name.is_empty() && name.bytes().all(name_byte) && !name.as_bytes()[0].is_ascii_digit() {
                out.push((open, k, name.to_lowercase()));
            }
        }
        i = open + 1;
    }
    out
}

/// A formula as a string of the file. Excel does not open a file with a CR between the parts of a
/// formula; in a text or a title it stands for itself.
fn formula_text(f: &str) -> String {
    let b = f.as_bytes();
    let mut out = String::with_capacity(f.len());
    let (mut i, mut from) = (0, 0);
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => i = quoted_end(b, i),
            b'[' => i = bracket_end(b, i).max(i + 1),
            b'\r' => {
                out.push_str(&to_file_text(&f[from..i], false));
                if b.get(i + 1) != Some(&b'\n') {
                    out.push('\n');
                }
                i += 1;
                from = i;
            }
            _ => i += 1,
        }
    }
    out + &to_file_text(&f[from..], false)
}

/// Engine formula text -> Excel file-format text (`_xlfn.` for post-2007 functions, `_xlpm.` for
/// the names of `LET` and `LAMBDA`, `A1#` -> `_xlfn.ANCHORARRAY(A1)`).
pub fn formula_to_ooxml(f: &str) -> String {
    let f = &formula_text(f.strip_prefix('=').unwrap_or(f));
    let b = f.as_bytes();
    let locals = local_names(f);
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
        if c == b'[' {
            let e = bracket_end(b, i);
            out.push_str(f.get(i..e).unwrap_or(&f[i..]));
            i = if f.is_char_boundary(e) { e } else { b.len() };
            continue;
        }
        let word_start = c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c == b'\'' || c >= 0x80;
        if word_start && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.' || b[i - 1] == b'_' || b[i - 1] >= 0x80)) {
            let mut j = i;
            if c == b'\'' {
                j = quoted_end(b, i);
            }
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] >= 0x80 || matches!(b[j], b'_' | b'.' | b'$' | b'!' | b':')) {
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
                if up == "AVG" {
                    out.push_str("AVERAGE");
                    i = j;
                    continue;
                }
                if matches!(up.as_str(), "SORT" | "FILTER") {
                    out.push_str("_xlfn._xlws.");
                } else if FUTURE.contains(&up.as_str()) || ONLY_IN_NEW_EXCEL.contains(&up.as_str()) {
                    out.push_str("_xlfn.");
                }
            }
            if locals.is_empty() || word.contains(['!', '\'']) {
                out.push_str(word);
            } else {
                for (n, part) in word.split(':').enumerate() {
                    out.push_str(if n > 0 { ":" } else { "" });
                    let low = part.to_lowercase();
                    out.push_str(if locals.iter().any(|(a, z, name)| *a < i && i < *z && *name == low) { "_xlpm." } else { "" });
                    out.push_str(part);
                }
            }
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
        if c == b'[' {
            let e = bracket_end(b, i);
            out.push_str(f.get(i..e).unwrap_or(&f[i..]));
            i = if f.is_char_boundary(e) { e } else { b.len() };
            continue;
        }
        let boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] >= 0x80 || matches!(b[i - 1], b'_' | b'.' | b'$'));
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
            let ends = k >= b.len() || !(b[k].is_ascii_alphanumeric() || b[k] >= 0x80 || matches!(b[k], b'_' | b'(' | b'.' | b'!'));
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
            while e < b.len() && (b[e].is_ascii_alphanumeric() || b[e] >= 0x80 || matches!(b[e], b'_' | b'.')) {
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
    /// with the format it is written in
    Date(String),
    Unit(Unit),
}

/// Dates show as `yyyy-mm-dd [hh:mm[:ss]]` without a pattern; other date patterns are kept.
fn plain_date_format(code: &str) -> bool {
    let c = code.to_ascii_lowercase().replace([' ', '\\'], "");
    let c = c.strip_suffix(";@").unwrap_or(&c);
    matches!(c, "yyyy-mm-dd" | "yyyy-mm-ddhh:mm" | "yyyy-mm-ddh:mm" | "yyyy-mm-ddhh:mm:ss" | "yyyy-mm-ddh:mm:ss")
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
    // versions to 2.4 wrote 5% as the number 5 in this format; other programs mean a plain 5
    if inner == "%" && code != "General\" %\"" {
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

/// The cells a defined name stands for.
fn named_area(wb: &Workbook, name: &str) -> Option<(String, aegis_core::present::Area)> {
    let def = wb.names().find(|d| d.name.eq_ignore_ascii_case(name))?;
    let (sheet, cells) = def.formula.trim_start_matches('=').rsplit_once('!')?;
    let sheet = sheet.trim_matches('\'').replace("''", "'");
    Some((sheet, xlsx_style::area_ref(&cells.replace('$', ""))?))
}

pub(crate) struct Xlsx {
    parts: HashMap<String, Vec<u8>>,
}

impl Xlsx {
    pub(crate) fn bytes(&self, name: &str) -> Option<&[u8]> {
        self.parts.get(&name.to_ascii_lowercase()).map(Vec::as_slice)
    }

    pub(crate) fn text(&self, name: &str) -> Result<Option<String>, String> {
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

pub(crate) fn resolve(base_dir: &str, target: &str) -> String {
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
    let mut pages: Vec<Page> = Vec::new();
    let mut print_names: Vec<(usize, bool, String)> = Vec::new();
    let mut lock: Vec<(String, String)> = Vec::new();
    // (name, sheet it belongs to, formula, hidden)
    let mut names: Vec<(String, Option<usize>, String, bool)> = Vec::new();
    let mut date1904 = false;
    let mut iteration = Iteration::default();
    let mut code_name = String::new();
    let mut header_idx: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut r = Reader::new(&wb_xml);
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("workbookPr", a, _) => {
                date1904 = matches!(attr(&a, "date1904"), Some("1" | "true"));
                code_name = attr(&a, "codeName").unwrap_or("").to_string();
            }
            Event::Start("sheet", a, _) => {
                if let (Some(n), Some(id)) = (attr(&a, "name"), attr(&a, "id")) {
                    if let Some(t) = wb_rels.get(id) {
                        sheets.push((from_file_text(n), t.clone()));
                        pages.push(Page { state: SheetState::parse(attr(&a, "state").unwrap_or("")), ..Default::default() });
                    }
                }
            }
            Event::Start("calcPr", a, _) => {
                iteration.on = matches!(attr(&a, "iterate"), Some("1" | "true"));
                iteration.count = attr(&a, "iterateCount").and_then(|v| v.parse().ok()).unwrap_or(iteration.count);
                iteration.delta = attr(&a, "iterateDelta").and_then(|v| v.parse().ok()).unwrap_or(iteration.delta);
            }
            Event::Start("workbookProtection", a, _) => lock = a.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            Event::Start("definedName", a, false) => {
                let n = attr(&a, "name").unwrap_or("").to_string();
                let own = attr(&a, "localSheetId").and_then(|v| v.parse::<usize>().ok());
                let text = from_file_text(&r.text_until_end("definedName")?);
                if n == SCHEMA_HEADER {
                    if let Some(i) = attr(&a, "localSheetId").and_then(|v| v.parse().ok()) {
                        header_idx.insert(i);
                    }
                } else if n.starts_with("_Aegis") {
                    // markers written by C++ AegisSheet (e.g. the schema header row)
                } else if n == "_xlnm._FilterDatabase" {
                    // the AutoFilter's range, read from the sheet's autoFilter element
                } else if let ("_xlnm.Print_Area" | "_xlnm.Print_Titles", Some(i)) = (n.as_str(), own) {
                    print_names.push((i, n.ends_with("Area"), text));
                } else if n.starts_with("_xlnm.") {
                    rep.warnings.push(format!("defined name '{n}' (built-in) not imported"));
                } else {
                    names.push((n, own, text, matches!(attr(&a, "hidden"), Some("1" | "true"))));
                }
            }
            _ => {}
        }
    }
    if sheets.is_empty() {
        return Err("the workbook has no worksheets".into());
    }
    for (i, area, text) in print_names {
        let Some(p) = pages.get_mut(i) else { continue };
        if !(if area { p.read_print_area(&text) } else { p.read_print_titles(&text) }) {
            rep.warnings.push(format!("{}: the print {} are a formula and were not imported: {text}", sheets[i].0, if area { "areas" } else { "titles" }));
        }
    }

    let theme = wb_rels.values().find(|t| t.to_ascii_lowercase().contains("theme/theme")).map(|t| x.text(t)).transpose()?.flatten();
    xlsx_style::use_theme(theme.as_deref())?;

    // shared strings; those in several formats
    let mut sst: Vec<String> = Vec::new();
    let mut sst_runs: HashMap<usize, Vec<Run>> = HashMap::new();
    let sst_part =
        wb_rels.values().find(|t| t.to_ascii_lowercase().ends_with("sharedstrings.xml")).cloned().unwrap_or_else(|| format!("{wb_dir}/sharedStrings.xml"));
    if let Some(t) = x.text(&sst_part)? {
        let mut r = Reader::new(&t);
        let mut cur: Option<String> = None;
        let mut in_ph = 0;
        let mut runs: Vec<Run> = Vec::new();
        while let Some(ev) = r.next() {
            match ev? {
                Event::Start("si", _, empty) => {
                    if empty {
                        sst.push(String::new());
                    } else {
                        cur = Some(String::new());
                    }
                }
                Event::Start("r", _, false) if cur.is_some() => {
                    let (run, text) = xlsx_style::read_run(&mut r)?;
                    if let Some(c) = cur.as_mut() {
                        c.push_str(&text);
                    }
                    runs.push(run);
                }
                Event::Start("rPh", _, false) => in_ph += 1,
                Event::End("rPh") => in_ph -= 1,
                Event::Start("t", _, false) => {
                    let s = r.text_until_end("t")?;
                    if in_ph == 0 {
                        if let Some(c) = cur.as_mut() {
                            c.push_str(&from_file_text(&s));
                        }
                    }
                }
                Event::End("si") => {
                    if runs.iter().any(|r| r.style.is_some()) {
                        sst_runs.insert(sst.len(), std::mem::take(&mut runs));
                    }
                    runs.clear();
                    sst.push(cur.take().unwrap_or_default());
                }
                _ => {}
            }
        }
    }

    // number formats of cell styles
    let mut xf_styles: Vec<NumStyle> = Vec::new();
    let mut xf_looks: Vec<CellStyle> = Vec::new();
    let mut dxfs: Vec<CellStyle> = Vec::new();
    let mut colours: Vec<String> = Vec::new();
    let mut defaults = Defaults::default();
    let styles_part = wb_rels.values().find(|t| t.to_ascii_lowercase().ends_with("styles.xml")).cloned().unwrap_or_else(|| format!("{wb_dir}/styles.xml"));
    if let Some(t) = x.text(&styles_part)? {
        (xf_looks, defaults) = xlsx_style::parse_styles(&t, &|c| !plain_date_format(c) && unit_from_format(c).is_none())?;
        dxfs = xlsx_style::parse_dxfs(&t)?;
        colours = xlsx_filter::filter_colours(&t)?;
        let mut fmts: HashMap<u32, String> = HashMap::new();
        let mut r = Reader::new(&t);
        let mut in_xfs = false;
        while let Some(ev) = r.next() {
            match ev? {
                Event::Start("numFmt", a, _) => {
                    if let (Some(id), Some(code)) = (attr(&a, "numFmtId").and_then(|v| v.parse().ok()), attr(&a, "formatCode")) {
                        fmts.insert(id, from_file_text(code));
                    }
                }
                Event::Start("cellXfs", _, empty) => in_xfs = !empty,
                Event::End("cellXfs") => in_xfs = false,
                Event::Start("xf", a, _) if in_xfs => {
                    let id: u32 = attr(&a, "numFmtId").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let st = match fmts.get(&id) {
                        Some(code) if is_date_format(code) => NumStyle::Date(code.clone()),
                        Some(code) => unit_from_format(code).map_or(NumStyle::Plain, NumStyle::Unit),
                        None if builtin_date(id) => NumStyle::Date("yyyy-mm-dd".into()),
                        None => NumStyle::Plain,
                    };
                    xf_styles.push(st);
                }
                _ => {}
            }
        }
    }

    let mut wb = Workbook::empty();
    let mut header_sheets: Vec<String> = Vec::new();
    let mut name_map: HashMap<String, String> = HashMap::new();
    let mut pending_pivots: Vec<(String, xlsx_extra::RawPivot)> = Vec::new();
    // tables of the file (name, sheet, cells): pivot tables may read them by name
    let mut tables: Vec<(String, String, aegis_core::present::Area)> = Vec::new();
    let mut file_tables: Vec<(usize, Table)> = Vec::new();
    for (k, (_, part)) in sheets.iter().enumerate() {
        for rel in xlsx_extra::rels_of(&x, part)?.iter().filter(|r| !r.external && r.ty.ends_with("/table")) {
            file_tables.extend(x.text(&rel.target)?.map(|t| read_table(&t, &colours)).transpose()?.flatten().map(|t| (k, t)));
        }
    }
    // every name belongs to the workbook here: one of a sheet gets a name of its own when it is taken
    let sheet_names: Vec<String> = sheets.iter().map(|s| s.0.clone()).collect();
    let mut own_names = OwnNames::new();
    let mut taken: std::collections::HashSet<String> = names.iter().filter(|n| n.1.is_none()).map(|n| n.0.to_lowercase()).collect();
    taken.extend(file_tables.iter().map(|t| t.1.name.to_lowercase()));
    for (n, sheet, ..) in names.iter_mut() {
        let Some(k) = *sheet else { continue };
        let old = n.to_lowercase();
        if taken.contains(&old) {
            let plain: String = sheet_names.get(k).map_or("", String::as_str).chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
            *n = (1..)
                .map(|i| if i == 1 { format!("{n}_{plain}") } else { format!("{n}_{plain}_{i}") })
                .find(|c| !taken.contains(&c.to_lowercase()))
                .unwrap_or_default();
            rep.warnings.push(format!("the name '{old}' of sheet '{}' is called '{n}' here", sheet_names.get(k).map_or("", String::as_str)));
        }
        taken.insert(n.to_lowercase());
        own_names.insert((k, old), n.clone());
    }
    let ranges = range_names(names.iter().map(|n| (n.0.as_str(), n.2.as_str())), file_tables.iter().map(|t| t.1.name.as_str()));
    let is_range = |n: &str| ranges.contains(&n.to_uppercase());
    // array formulas entered over a block: (sheet, first cell, rows, columns)
    let mut blocks: Vec<(String, CellCoord, u64, u32)> = Vec::new();
    let mut converted: Vec<xlsx_fx::Saved> = Vec::new();
    let mut pending_charts: Vec<(String, xlsx_extra::RawChart)> = Vec::new();
    for (k, (name, part)) in sheets.iter().enumerate() {
        let Some(text) = x.text(part)? else {
            rep.warnings.push(format!("worksheet part {part} missing; sheet '{name}' skipped"));
            continue;
        };
        let sname = unique_name(&wb, name);
        let si = wb.add_sheet(&sname)?;
        rep.sheets.push(sname.clone());
        name_map.insert(name.clone(), sname.clone());
        if header_idx.contains(&k) {
            header_sheets.push(sname.clone());
        }
        let mut cf_ranges: Vec<aegis_core::present::Area> = Vec::new();
        let (mut cf_newer, mut newer_rules) = (false, Vec::new());
        let mut widths: Vec<(u32, u32, u32)> = Vec::new();
        let to_px = |w: f64| (w * 7.0 + 5.0).round().clamp(40.0, 1790.0) as u32;
        let mut default_px: Option<u32> = None;
        let mut shared: HashMap<String, (String, CellCoord)> = HashMap::new();
        let mut array_ranges: Vec<(CellCoord, CellCoord)> = Vec::new();
        let mut hyperlinks: Vec<(CellCoord, String)> = Vec::new();
        let mut kept = Kept::default();
        let mut rules: Vec<(i64, CondRule)> = Vec::new();
        let mut own_filter = None;
        // versions to 2.4 wrote formulas over ranges as ordinary ones
        let mut older_export = false;
        let own_tables: Vec<&Table> = file_tables.iter().filter(|t| t.0 == k).map(|t| &t.1).collect();
        let (part_dir, part_file) = part.rsplit_once('/').unwrap_or(("", part.as_str()));
        let sheet_rels = match x.text(&format!("{part_dir}/_rels/{part_file}.rels"))? {
            Some(t) => xlsx_style::sheet_rels(&t)?,
            None => HashMap::new(),
        };
        let sh = &mut wb.sheets_mut()[si];
        let mut page = std::mem::take(&mut pages[k]);
        let own = |a: &[(&str, String)]| a.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<Vec<_>>();
        let mut breaks = "";
        let mut r = Reader::new(&text);
        let mut row: u64 = 0;
        let mut next_col: u32 = 0;
        while let Some(ev) = r.next() {
            match ev? {
                Event::Start("pane", a, _) if attr(&a, "state").is_some_and(|s| s.starts_with("frozen")) => {
                    sh.frozen_cols = attr(&a, "xSplit").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0).clamp(0.0, 1024.0) as u32;
                    sh.frozen_rows = attr(&a, "ySplit").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0).clamp(0.0, 2e6) as u64;
                }
                Event::Start(
                    e @ ("sheetProtection" | "printOptions" | "pageMargins" | "pageSetup" | "tabColor" | "pageSetUpPr" | "outlinePr" | "sheetView"),
                    a,
                    _,
                ) => {
                    page.set_part(e, own(&a));
                }
                Event::Start("headerFooter", a, empty) => {
                    let mut list = own(&a);
                    loop {
                        if empty {
                            break;
                        }
                        match r.next().ok_or("unterminated <headerFooter>")?? {
                            Event::Start(t, _, false) if HEADER_TEXTS.contains(&t) => list.push((t.to_string(), r.text_until_end(t)?)),
                            Event::End("headerFooter") => break,
                            _ => {}
                        }
                    }
                    page.set_part("headerFooter", list);
                }
                Event::Start(e @ ("rowBreaks" | "colBreaks"), _, empty) => breaks = if empty { "" } else { e },
                Event::End("rowBreaks" | "colBreaks") => breaks = "",
                Event::Start("brk", a, _) if !breaks.is_empty() => {
                    if let Some(id) = attr(&a, "id").and_then(|v| v.parse::<u32>().ok()).filter(|v| *v > 0) {
                        if breaks == "rowBreaks" {
                            page.row_breaks.insert(u64::from(id));
                        } else {
                            page.col_breaks.insert(id);
                        }
                    }
                }
                Event::Start("sheetFormatPr", a, _) => {
                    let list = own(&a);
                    older_export = list.iter().map(|(k, v)| (k.as_str(), v.as_str())).eq([("defaultColWidth", "15"), ("defaultRowHeight", "15")]);
                    let width = attr(&a, "defaultColWidth").and_then(|v| v.parse::<f64>().ok()).filter(|w| *w > 0.0);
                    default_px = Some(to_px(width.unwrap_or(USUAL_WIDTH)));
                    if !older_export {
                        page.set_part("sheetFormatPr", list);
                    }
                }
                Event::Start("col", a, _) => {
                    let lo: u32 = attr(&a, "min").and_then(|v| v.parse().ok()).unwrap_or(1);
                    let hi: u32 = attr(&a, "max").and_then(|v| v.parse().ok()).unwrap_or(lo);
                    if let Some(w) = attr(&a, "width").and_then(|v| v.parse::<f64>().ok()) {
                        widths.push((lo.max(1) - 1, hi.clamp(lo, 16_384) - 1, to_px(w)));
                    }
                    if matches!(attr(&a, "hidden"), Some("1" | "true")) && hi - lo < 16_384 {
                        sh.look.hidden_cols.extend(lo.max(1) - 1..hi.clamp(lo, 16_384));
                    }
                    if let Some(level) = outline_level(&a).filter(|_| hi - lo < 16_384) {
                        (lo.max(1) - 1..hi.clamp(lo, 16_384)).for_each(|c| {
                            kept.col_levels.insert(c, level);
                        });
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
                    kept.row_levels.extend(outline_level(&a).map(|l| (row, l)));
                }
                Event::Start("mergeCell", a, _) => {
                    if let Some(m) = attr(&a, "ref").and_then(xlsx_style::area_ref) {
                        let _ = sh.look.merge(m);
                    }
                }
                Event::Start("hyperlink", a, _) => {
                    let target = attr(&a, "id").and_then(|id| sheet_rels.get(id)).filter(|t| t.1).map(|t| t.0.clone());
                    let Some(at) = attr(&a, "ref").and_then(xlsx_style::area_ref) else { continue };
                    let attrs: Vec<(String, String)> = own(&a).into_iter().filter(|(k, _)| matches!(k.as_str(), "location" | "tooltip" | "display")).collect();
                    let place = attr(&a, "location").is_some_and(|l| !l.is_empty());
                    if let Some(t) = &target {
                        hyperlinks.push((at.start(), t.clone()));
                    }
                    if place || (target.is_some() && attr(&a, "tooltip").is_some()) {
                        kept.items.push(KeptItem {
                            kind: KeptKind::Link,
                            areas: vec![at],
                            node: Node { name: "hyperlink".into(), attrs, ..Default::default() },
                        });
                    }
                }
                Event::Start("sheetPr", a, _) => {
                    if let Some(cn) = attr(&a, "codeName").filter(|v| !v.is_empty()) {
                        set_extra_str(&mut sh.extras, "code_name", cn);
                    }
                }
                Event::Start("conditionalFormatting", a, _) => {
                    cf_ranges = attr(&a, "sqref").unwrap_or("").split_whitespace().filter_map(xlsx_style::area_ref).collect();
                    cf_newer = attr(&a, "sqref").is_none();
                    newer_rules.clear();
                }
                Event::Start("cfRule", a, empty) => {
                    let c = xlsx_extra::read_cf_rule(&mut r, &a, empty)?;
                    if cf_newer {
                        newer_rules.push(c);
                        continue;
                    }
                    match xlsx_extra::cond_rules_from(&c, &cf_ranges, &dxfs) {
                        Ok(list) => rules.extend(list.into_iter().map(|l| (c.priority, l))),
                        Err(ty) => rep.warnings.push(format!("{sname}: conditional format rule '{ty}' is not supported and was skipped")),
                    }
                }
                // the rules Excel 2010 added name their cells after themselves
                Event::Start("sqref", _, false) if cf_newer => {
                    let text = r.text_until_end("sqref")?;
                    let ranges: Vec<_> = text.split_whitespace().filter_map(xlsx_style::area_ref).collect();
                    for c in newer_rules.drain(..).filter(|c| !c.repeats_older_rule()) {
                        match xlsx_extra::cond_rules_from(&c, &ranges, &dxfs) {
                            Ok(list) => rules.extend(list.into_iter().map(|l| (c.priority, l))),
                            Err(ty) => rep.warnings.push(format!("{sname}: conditional format rule '{ty}' is not supported and was skipped")),
                        }
                    }
                    cf_newer = false;
                }
                Event::Start("autoFilter", a, empty) => {
                    let node = read_node(&mut r, "autoFilter", &a, empty)?;
                    own_filter = node.attr("ref").and_then(xlsx_style::area_ref).map(|f| (f, xlsx_filter::conditions(&node, f.c0, &colours)));
                }
                Event::Start("dataValidation", a, empty) => {
                    let mut node = read_node(&mut r, "dataValidation", &a, empty)?;
                    let areas = xlsx_style::areas_of(node.attr("sqref").or(node.item("sqref").map(|n| n.text.as_str())).unwrap_or(""));
                    node.attrs.retain(|(k, _)| !matches!(k.as_str(), "sqref" | "uid"));
                    node.items.retain(|n| n.name != "sqref");
                    if let Some(list) = areas.iter().map(|a| xlsx_style::validation_from(&node, *a)).collect::<Option<Vec<_>>>() {
                        sh.look.validations.extend(list);
                    } else if !areas.is_empty() {
                        kept.items.push(KeptItem { kind: KeptKind::Validation, areas, node });
                    }
                }
                Event::Start("sparklineGroup", a, empty) => {
                    let mut node = read_node(&mut r, "sparklineGroup", &a, empty)?;
                    node.attrs.retain(|(k, _)| k != "uid");
                    let lines = node.item("sparklines").map_or(&[][..], |n| &n.items);
                    let areas: Vec<Area> = lines.iter().filter_map(|l| xlsx_style::area_ref(&l.item("sqref")?.text)).collect();
                    if !areas.is_empty() && areas.len() == lines.len() {
                        kept.items.push(KeptItem { kind: KeptKind::Sparklines, areas, node });
                    }
                }
                Event::End("row") => row += 1,
                Event::Start("c", a_, empty) => {
                    let a = &a_;
                    let at = attr(a, "r").and_then(CellCoord::from_a1).unwrap_or(CellCoord::new(row, next_col));
                    next_col = at.col + 1;
                    let ty = attr(a, "t").unwrap_or("n").to_string();
                    let s_idx = attr(a, "s").and_then(|v| v.parse::<usize>().ok());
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
                                    f_text = Some(if fe { String::new() } else { from_file_text(&r.text_until_end("f")?) });
                                }
                                Event::Start("is", _, false) => {
                                    let mut s = String::new();
                                    loop {
                                        match r.next().ok_or("unterminated <is>")?? {
                                            Event::Start("t", _, false) => s.push_str(&from_file_text(&r.text_until_end("t")?)),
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
                    // a date shows itself; an empty cell and a formula need the format to show one later
                    if let NumStyle::Date(code) = &style {
                        if (f_text.is_some() || v_text.is_none()) && sh.look.style(at).is_none_or(|s| s.num_format.is_empty()) {
                            let look = sh.look.style(at).cloned().unwrap_or_default();
                            sh.look.styles.set(at, CellStyle { num_format: code.clone(), ..look });
                        }
                    }
                    let fa = |k: &str| f_attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
                    if let ("s", Some(runs)) = (ty.as_str(), v_text.as_deref().and_then(|v| v.trim().parse().ok()).and_then(|i| sst_runs.get(&i))) {
                        kept.rich.insert(at, runs.clone());
                    }
                    // value
                    let value = match ty.as_str() {
                        "s" => v_text.as_deref().and_then(|v| v.trim().parse::<usize>().ok()).and_then(|i| sst.get(i)).map(|s| Value::text(s.clone())),
                        "str" => v_text.map(|s| Value::text(from_file_text(&s))),
                        "inlineStr" => is_text.map(Value::text),
                        "b" => v_text.map(|v| Value::Bool(v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"))),
                        "e" => v_text.map(|v| ErrorCode::parse(v.trim()).map_or_else(|| Value::text(v.trim()), Value::err)),
                        "d" => v_text.and_then(|v| IsoDate::parse(v.trim()).map(Value::Date)),
                        _ => v_text.as_deref().and_then(number_value).map(|v| match &style {
                            NumStyle::Date(_) => {
                                v.as_f64().and_then(|s| IsoDate::from_excel_serial(if date1904 { s + 1462.0 } else { s })).map_or(v, Value::Date)
                            }
                            NumStyle::Unit(u) if u.is_percent() => percent_value(&v.storage_string()).unwrap_or(v),
                            NumStyle::Unit(u) => v.with_unit(Some(std::sync::Arc::new(u.clone()))),
                            NumStyle::Plain => v,
                        }),
                    };
                    // formula
                    let mut formula: Option<String> = None;
                    let as_array = matches!(fa("t"), Some("array" | "dataTable"));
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
                        } else if kind == "dataTable" {
                            let area = fa("ref").and_then(xlsx_style::area_ref).filter(|a| a.start() == at);
                            match area.and_then(|a| Some((a, crate::xlsx_table::data_table_text(a, &f_attrs)?))) {
                                Some((a, text)) => {
                                    array_ranges.push((a.start(), a.end()));
                                    formula = Some(text);
                                }
                                None => {
                                    rep.formulas_as_values += 1;
                                    rep.warnings.push(format!("{sname}!{}: the data table has lost its input cells and was read as values", at.to_a1()));
                                }
                            }
                        } else if !ft.trim().is_empty() {
                            if kind == "array" {
                                let a = fa("ref").and_then(xlsx_style::area_ref).unwrap_or(Area::new(at, at));
                                if a.cell_count() > 1 {
                                    array_ranges.push((a.start(), a.end()));
                                }
                                // `cm`: a formula that spills, which finds its own size
                                if attr(&a_, "cm").is_none() {
                                    blocks.push((sname.clone(), at, a.r1 - a.r0 + 1, a.c1 - a.c0 + 1));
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
                            let mut text = format!("={}", formula_from_ooxml(&rename_own(f.trim(), Some(k), &sheet_names, &own_names)));
                            if let Some(t) = own_tables.iter().find(|t| t.area.contains(at) && text.contains(t.name.as_str())) {
                                text = map_structs(&text, &mut |s| {
                                    let own = s.at && s.table.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&t.name));
                                    own.then(|| struct_text(&StructRef { table: None, ..s.clone() }))
                                });
                            }
                            if !as_array && !older_export {
                                text = with_at(&text, &is_range).unwrap_or(text);
                            }
                            if let Some(result) = cached.as_ref().and_then(Value::as_f64).filter(|_| text.to_ascii_uppercase().contains("CONVERT_FX")) {
                                converted.push(xlsx_fx::Saved { sheet: sname.clone(), at, result });
                            }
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
        if page.protected() {
            rep.warnings.push(format!("{sname}: the sheet protection is kept for Excel; this app does not refuse changes to the sheet"));
        }
        rules.sort_by_key(|r| std::cmp::Reverse(r.0));
        sh.look.cond_rules.extend(rules.into_iter().map(|r| r.1));
        let unchecked = kept.of(KeptKind::Validation).count();
        if unchecked > 0 {
            rep.warnings.push(format!("{sname}: {unchecked} validation rule(s) are not checked here; they are kept for Excel"));
        }
        if kept.of(KeptKind::Sparklines).next().is_some() {
            rep.warnings.push(format!("{sname}: sparklines are not shown here; they are kept for Excel"));
        }
        let below = |sh: &Sheet, a: &Area| (a.c0..=a.c1).any(|c| sh.cell(CellCoord::new(a.r1 + 1, c)).is_some());
        // the sheet has one filter here: its own, or that of a table, best one with a condition
        let of_table = match own_filter {
            Some((area, columns)) => {
                let closed = below(sh, &area);
                sh.take_filter(area, closed, columns);
                None
            }
            None => {
                let with = |held: bool| own_tables.iter().position(move |t| t.header && t.filter && !(held && t.held.is_empty()));
                with(true).or_else(|| with(false))
            }
        };
        for (i, t) in own_tables.into_iter().enumerate() {
            let mut t = t.clone();
            t.closed = below(sh, &t.area);
            if of_table == Some(i) {
                let area = Area { r1: t.body_end(), ..t.area };
                sh.take_filter(area, t.totals || t.closed, std::mem::take(&mut t.held));
            }
            tables.push((t.name.clone(), sname.clone(), t.area));
            sh.look.tables.push(t);
        }
        sh.look.kept = kept;
        sh.look.page = page;
        for (at, url) in hyperlinks {
            if link_allowed(&url) {
                sh.look.links.insert(at, url);
            } else {
                rep.warnings.push(format!("{sname}!{}: the link to '{url}' was not imported (only web and mail addresses are)", at.to_a1()));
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
        for rel in xlsx_extra::rels_of(&x, part)?.iter().filter(|r| !r.external) {
            if rel.ty.ends_with("/drawing") {
                let (list, other, shapes) = xlsx_extra::read_charts(&x, &rel.target)?;
                if shapes > 0 {
                    rep.warnings.push(format!("{sname}: {shapes} picture(s) or shape(s) were not imported and are not in a file saved from here"));
                }
                pending_charts.extend(list.into_iter().map(|c| (sname.clone(), c)));
                if other > 0 {
                    rep.warnings.push(format!("{sname}: {other} chart(s) of a kind that is not supported were not imported"));
                }
            } else if rel.ty.ends_with("/pivotTable") {
                match xlsx_extra::read_pivot(&x, &rel.target)? {
                    Some(p) => pending_pivots.push((sname.clone(), p)),
                    None => rep.warnings.push(format!("{sname}: unsupported pivot layout; only the displayed cells were imported")),
                }
            }
        }
        let used = sh.used_size().1;
        if let Some(px) = default_px {
            (0..used).for_each(|c| sh.column_mut(c).width_px = px);
        }
        for (lo, hi, px) in widths {
            for c in lo..=hi.min(used.saturating_sub(1)) {
                sh.column_mut(c).width_px = px;
            }
        }
    }
    for (n, own, f, hidden) in names {
        let text = formula_from_ooxml(&rename_own(&f, own, &sheet_names, &own_names));
        if wb.load_name(&n, &text, "").is_err() {
            rep.warnings.push(format!("defined name '{n}' skipped"));
        }
        wb.set_name_kind(&n, has_relative(&text), hidden);
    }
    if defaults != Defaults::default() {
        wb.extras.push((DEFAULT_LOOK.into(), defaults.to_json().dump()));
    }
    if wb.sheets().is_empty() {
        return Err("no readable worksheets".into());
    }
    for (sheet, mut raw) in pending_pivots {
        let source = match &raw.source_name {
            Some(n) => tables.iter().find(|t| t.0.eq_ignore_ascii_case(n)).map(|t| (t.1.clone(), t.2)).or_else(|| named_area(&wb, n)),
            None => {
                let s = &raw.table.source_sheet;
                Some((name_map.get(s).cloned().unwrap_or_else(|| s.clone()), raw.table.source))
            }
        };
        let Some((from, area)) = source.filter(|s| wb.sheet(&s.0).is_some()) else {
            rep.warnings.push(format!("{sheet}: pivot '{}' reads a sheet that is not in the file; kept as values", raw.table.name));
            continue;
        };
        if !raw.place(from, area) {
            rep.warnings.push(format!("{sheet}: pivot '{}' does not fit its source; kept as values", raw.table.name));
            continue;
        }
        let p = raw.table;
        if let Some(sh) = wb.sheet_mut(&sheet) {
            let mut list = pivot::pivots(sh);
            list.push(p);
            pivot::set_pivots(sh, &list);
        }
    }
    // the VBA project of an .xlsm is kept (as hex, like the C++ app) and written back unchanged
    for rel in xlsx_extra::rels_of(&x, &wb_part)?.iter().filter(|r| r.ty.ends_with("/vbaProject") && !r.external) {
        if let Some(b) = x.bytes(&rel.target) {
            set_extra_str(&mut wb.extras, "vba_project", &to_hex(b));
            if x.parts.keys().any(|k| ["xl/vbaprojectsignature", "xl/activex/", "xl/ctrlprops/", "customui/"].iter().any(|p| k.starts_with(p))) {
                rep.warnings.push("VBA code is preserved. Signatures, controls and custom ribbons are not exported; save edits to a separate file.".into());
            }
        }
    }
    wb.set_iteration(iteration);
    if !code_name.is_empty() {
        set_extra_str(&mut wb.extras, "code_name", &code_name);
    }
    if !lock.is_empty() {
        let mut o = Json::obj();
        lock.iter().for_each(|(k, v)| o.set(k, Json::str(v)));
        wb.extras.retain(|(k, _)| k != WORKBOOK_LOCK);
        wb.extras.push((WORKBOOK_LOCK.into(), o.dump()));
    }
    let mut own_parts: Vec<&String> = x.parts.keys().filter(|k| k.starts_with("customxml/item") && !k.contains("props")).collect();
    own_parts.sort();
    for part in own_parts {
        if let Some(rates) = x.text(part).ok().flatten().and_then(|t| xlsx_fx::from_xml(&t)) {
            wb.fx = rates;
            break;
        }
    }
    wb.recalc();
    // an array formula fills the cells it was entered over, whatever the size of its result
    let mut changed = false;
    for (sheet, at, rows, cols) in blocks {
        let Some(sh) = wb.sheet_mut(&sheet) else { continue };
        let Some(c) = sh.cell(at).filter(|c| c.formula.is_some() && c.missing_functions.is_empty()) else { continue };
        let size = c.spill.as_ref().map_or((1, 1), |a| (a.rows as u64, a.cols as u32));
        if size == (rows, cols) && c.value.error() != Some(ErrorCode::Spill) || rows > 1_048_576 || cols > 16_384 {
            continue;
        }
        let text = if (rows, cols) == (1, 1) { format!("=INDEX({},1,1)", &c.input[1..]) } else { wrap_filled(&c.input, rows, cols) };
        let shown = c.value.clone();
        sh.put_formula_cached(at, &text, shown);
        changed = true;
    }
    if changed {
        wb.recalc();
    }
    if wb.fx.is_empty() && !converted.is_empty() {
        let (found, lost) = xlsx_fx::recover(&mut wb, &converted);
        if found > 0 {
            rep.warnings.push(format!("the file has no exchange rates: {found} were worked out from the saved results of CONVERT_FX"));
        }
        if lost > 0 {
            rep.warnings.push(format!("the file has no exchange rates: {lost} cell(s) with CONVERT_FX need them (Data > Exchange rates)"));
        }
    }
    note_uncalculated(&wb, &mut rep);
    let known = |s: &str| name_map.get(s).or_else(|| name_map.iter().find(|(k, _)| k.eq_ignore_ascii_case(s)).map(|(_, v)| v)).cloned();
    for (own, raw) in pending_charts {
        let (chart, notes) = raw.resolve(&wb, &own, &known);
        rep.warnings.extend(notes.into_iter().map(|n| format!("{own}: {n}")));
        if let (Some(ch), Some(sh)) = (chart, wb.sheet_mut(&own)) {
            sh.look.charts.push(ch);
        }
    }
    // Row 1 of a sheet written with named columns holds those names, not data: give them back to
    // the schema and remove the row (formulas, merges, rules and charts move up with it)
    for name in header_sheets {
        let Some(sh) = wb.sheet(&name) else { continue };
        let cols = sh.used_size().1.max(sh.columns.len() as u32);
        let headers: Vec<String> = (0..cols).map(|c| sh.value(CellCoord::new(0, c)).display().trim().to_string()).collect();
        if let Err(e) = wb.delete_title_row(&name) {
            rep.warnings.push(format!("Sheet '{name}': the header row was kept as data ({e})"));
            continue;
        }
        if let Some(sh) = wb.sheet_mut(&name) {
            for (c, h) in headers.iter().enumerate().filter(|(_, h)| !h.is_empty()) {
                sh.column_mut(c as u32).name = h.clone();
            }
        }
    }
    rep.warnings.splice(0..0, crate::adopt_column_titles(&mut wb));
    wb.recalc();
    Ok((wb, rep))
}

/// Width of a column in Excel, in characters, when nothing is said about it.
const USUAL_WIDTH: f64 = 8.43;

/// Where the font and the like of cells without a format are kept (`Defaults`).
const DEFAULT_LOOK: &str = "excel_defaults";

/// `outlineLevel` and `collapsed` of a row or column.
fn outline_level(a: &[(&str, String)]) -> Option<(u8, bool)> {
    let level = attr(a, "outlineLevel").and_then(|v| v.parse::<u8>().ok()).unwrap_or(0).min(7);
    let closed = matches!(attr(a, "collapsed"), Some("1" | "true"));
    (level > 0 || closed).then_some((level, closed))
}

fn outline_xml(level: Option<&(u8, bool)>) -> String {
    let Some((level, closed)) = level else { return String::new() };
    let level = if *level > 0 { format!(r#" outlineLevel="{level}""#) } else { String::new() };
    level + if *closed { r#" collapsed="1""# } else { "" }
}

/// A `sparklineGroup` with the prefixes a file needs; the cells come from `areas`.
fn sparklines_xml(item: &KeptItem) -> String {
    let mut x = format!("<x14:sparklineGroup{}>", attrs_xml(&item.node.attrs));
    for n in item.node.items.iter().filter(|n| n.name != "sparklines" && n.items.is_empty()) {
        // the dates of the axis are a formula, the rest are colours
        x.push_str(&match n.name.as_str() {
            "f" => format!("<xm:f>{}</xm:f>", escape(&n.text, false)),
            name => format!("<x14:{name}{}/>", attrs_xml(&n.attrs)),
        });
    }
    x.push_str("<x14:sparklines>");
    for (n, a) in item.node.item("sparklines").map_or(&[][..], |n| &n.items).iter().zip(&item.areas) {
        x.push_str(&format!("<x14:sparkline><xm:f>{}</xm:f><xm:sqref>{}</xm:sqref></x14:sparkline>", escape(n.text_of("f"), false), a.label()));
    }
    x + "</x14:sparklines></x14:sparklineGroup>"
}

// ---- export ------------------------------------------------------------------------------------

const EXCEL_ERRORS: &[ErrorCode] = &[ErrorCode::DivZero, ErrorCode::Value, ErrorCode::Ref, ErrorCode::Name, ErrorCode::Num, ErrorCode::NA, ErrorCode::Null];

/// A number for a file. Excel refuses a whole file with a number of more than 255 characters.
pub(crate) fn file_number(x: f64) -> String {
    if x != 0.0 && !(1e-9..1e21).contains(&x.abs()) {
        return format!("{x:E}");
    }
    format_roundtrip(x)
}

struct Sst {
    /// what is inside each `<si>`
    list: Vec<String>,
    index: HashMap<String, usize>,
    refs: usize,
}

impl Sst {
    fn id(&mut self, s: &str, runs: Option<&[Run]>) -> usize {
        let space = if s.starts_with([' ', '\t', '\n']) || s.ends_with([' ', '\t', '\n']) { r#" xml:space="preserve""# } else { "" };
        let xml = runs.map_or_else(|| format!("<t{space}>{}</t>", escape_text(s)), |runs| xlsx_style::runs_xml(runs, s));
        self.refs += 1;
        if let Some(&i) = self.index.get(&xml) {
            return i;
        }
        self.list.push(xml.clone());
        self.index.insert(xml, self.list.len() - 1);
        self.list.len() - 1
    }
}

/// `<c>` element for a value (formula text optional) in a cell style.
fn cell_xml(at: CellCoord, v: &Value, formula: Option<(&str, Option<String>)>, look: Option<&CellStyle>, styles: &mut StyleSheet, sst: &mut Sst) -> String {
    text_xml(at, v, formula, look, styles, sst, None)
}

/// The same for a text in several formats.
fn text_xml(
    at: CellCoord,
    v: &Value,
    formula: Option<(&str, Option<String>)>,
    look: Option<&CellStyle>,
    styles: &mut StyleSheet,
    sst: &mut Sst,
    runs: Option<&[Run]>,
) -> String {
    if let Value::Array(a) = v {
        return cell_xml(at, a.data.first().unwrap_or(&Value::Empty), formula, look, styles, sst);
    }
    let r = at.to_a1();
    // Excel 2019 and older refuse a whole file that holds the errors of dynamic arrays
    if matches!(v, Value::Error(ErrorCode::Spill | ErrorCode::Calc)) {
        return cell_xml(at, &Value::Error(ErrorCode::Value), formula, look, styles, sst);
    }
    let f = formula.map(|(text, array_ref)| match array_ref {
        // the whole element of a data table
        Some(xml) if xml.starts_with('<') => xml,
        Some(rf) => format!(r#"<f t="array" ref="{rf}">{}</f>"#, escape(&formula_to_ooxml(text), false)),
        None => format!("<f>{}</f>", escape(&formula_to_ooxml(text), false)),
    });
    let fx = f.as_deref().unwrap_or("");
    let style = |styles: &mut StyleSheet, v: &Value| -> String {
        let value_fmt = match v {
            Value::Date(d) => Some(if d.has_time() { "yyyy-mm-dd hh:mm:ss".to_string() } else { "yyyy-mm-dd".to_string() }),
            v if v.is_percent() => {
                let shown = v.display();
                let places = shown.trim_end_matches('%').split_once('.').map_or(0, |(_, f)| f.len().min(10));
                Some(if places == 0 { "0%".to_string() } else { format!("0.{}%", "0".repeat(places)) })
            }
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
                Value::Double(x, _) => file_number(*x),
                other => other.raw_string(),
            };
            format!(r#"<c r="{r}"{}>{fx}<v>{num}</v></c>"#, style(styles, v))
        }
        Value::Date(d) => format!(r#"<c r="{r}"{}>{fx}<v>{}</v></c>"#, style(styles, v), file_number(d.to_excel_serial())),
        Value::Bool(b) => format!(r#"<c r="{r}"{} t="b">{fx}<v>{}</v></c>"#, style(styles, v), *b as u8),
        Value::Error(e) if EXCEL_ERRORS.contains(e) => format!(r#"<c r="{r}"{} t="e">{fx}<v>{}</v></c>"#, style(styles, v), e.as_str()),
        Value::Error(e) => format!(r#"<c r="{r}"{} t="str">{fx}<v>{}</v></c>"#, style(styles, v), e.as_str()),
        Value::Text(s) if f.is_some() => format!(r#"<c r="{r}"{} t="str">{fx}<v>{}</v></c>"#, style(styles, v), escape_text(s)),
        Value::Text(s) => format!(r#"<c r="{r}"{} t="s"><v>{}</v></c>"#, style(styles, v), sst.id(s, runs)),
        // without a value Excel would calculate the cell when the file is opened
        Value::Empty if f.is_some() => format!(r#"<c r="{r}"{} t="str">{fx}<v></v></c>"#, style(styles, v)),
        Value::Empty => match style(styles, v) {
            s if s.is_empty() => String::new(),
            s => format!(r#"<c r="{r}"{s}/>"#),
        },
        Value::Array(_) => String::new(),
    }
}

/// Says which formulas show what Excel saved, and which go round in a circle.
fn note_uncalculated(wb: &Workbook, rep: &mut ImportReport) {
    let mut names: std::collections::BTreeSet<String> = Default::default();
    let mut circle: Option<String> = None;
    let mut circles = 0u64;
    for sh in wb.sheets() {
        for (at, c) in sh.cells().filter(|(_, c)| c.formula.is_some()) {
            if !c.missing_functions.is_empty() {
                rep.formulas_not_calculated += 1;
                names.extend(c.missing_functions.iter().map(|n| n.to_uppercase()));
            }
            if c.value.error() == Some(ErrorCode::Cycle) {
                circles += 1;
                circle.get_or_insert_with(|| format!("{}!{}", sh.name, at.to_a1()));
            }
        }
    }
    if !names.is_empty() {
        let list: Vec<&str> = names.iter().take(10).map(String::as_str).collect();
        let more = if names.len() > list.len() { " ..." } else { "" };
        rep.warnings.push(format!(
            "{} formula(s) use functions AegisSheet does not have ({}{more}): they keep the result Excel saved and do not follow changes",
            rep.formulas_not_calculated,
            list.join(", ")
        ));
    }
    if let Some(first) = circle {
        rep.warnings.push(format!("{circles} formula(s) depend on their own result (first: {first}) and iterative calculation is off: they show #CYCLE!"));
    }
}

/// Where the attributes of `workbookProtection` are kept.
const WORKBOOK_LOCK: &str = "workbook_protection";

fn attrs_xml<'a>(attrs: impl IntoIterator<Item = &'a (String, String)>) -> String {
    attrs.into_iter().map(|(k, v)| format!(r#" {k}="{}""#, escape(v, true))).collect()
}

/// An element of the page settings, or "" when the sheet has none.
fn part_xml(page: &Page, name: &str) -> String {
    page.parts.get(name).map_or(String::new(), |a| format!("<{name}{}/>", attrs_xml(a)))
}

/// Header and footer, whose texts are elements of their own.
fn header_footer_xml(page: &Page) -> String {
    let Some(list) = page.parts.get("headerFooter") else { return String::new() };
    let is_text = |k: &str| HEADER_TEXTS.contains(&k);
    let texts: String = HEADER_TEXTS.iter().filter_map(|t| page.attr("headerFooter", t).map(|v| format!("<{t}>{}</{t}>", escape(v, false)))).collect();
    format!("<headerFooter{}>{texts}</headerFooter>", attrs_xml(list.iter().filter(|(k, _)| !is_text(k))))
}

fn breaks_xml(page: &Page) -> String {
    let one = |name: &str, ids: Vec<u64>, max: u32| {
        if ids.is_empty() {
            return String::new();
        }
        let list: String = ids.iter().map(|i| format!(r#"<brk id="{i}" max="{max}" man="1"/>"#)).collect();
        format!(r#"<{name} count="{n}" manualBreakCount="{n}">{list}</{name}>"#, n = ids.len())
    };
    one("rowBreaks", page.row_breaks.iter().copied().collect(), 16_383) + &one("colBreaks", page.col_breaks.iter().map(|c| u64::from(*c)).collect(), 1_048_575)
}

/// Exports the workbook as an .xlsx archive.
pub fn export(wb: &Workbook, opts: &ExportOptions) -> Result<(Vec<u8>, ExportReport), String> {
    let mut rep = ExportReport::default();
    let vba = match extra_str(&wb.extras, "vba_project") {
        Some(h) => Some(from_hex(&h).ok_or("the workbook's VBA project is damaged")?),
        None => None,
    };
    if vba.is_some() && !opts.macro_enabled {
        return Err("Save as .xlsm or .aegis to preserve the workbook's VBA project".into());
    }
    // Sheets whose columns carry names get them as a header row; everything below moves down one
    // row on a copy, the way a row insertion moves formulas, merges, rules, charts and pivots.
    let named: Vec<String> = if opts.header_row_for_named_columns {
        wb.sheets().iter().filter(|sh| sh.columns.iter().enumerate().any(|(c, s)| s.name != col_name(c as u32))).map(|sh| sh.name.clone()).collect()
    } else {
        Vec::new()
    };
    let mut header_sheets: Vec<String> = Vec::new();
    let shifted;
    let wb: &Workbook = if named.is_empty() {
        wb
    } else {
        let mut w = wb.clone();
        for n in named {
            let frozen = w.sheet(&n).map_or(0, |s| s.frozen_rows);
            if let Err(e) = w.insert_title_row(&n) {
                rep.warnings.push(format!("{n}: column names not written as a header row ({e})"));
                continue;
            }
            let Some(sh) = w.sheet_mut(&n) else { continue };
            for c in 0..sh.columns.len() as u32 {
                let name = sh.columns[c as usize].name.clone();
                let at = CellCoord::new(0, c);
                sh.put_value(at, input_text(&Value::text(name.clone())), Value::text(name));
                sh.look.styles.set(at, CellStyle { bold: true, ..Default::default() });
            }
            sh.frozen_rows = frozen + 1;
            header_sheets.push(n);
        }
        w.recalc();
        shifted = w;
        &shifted
    };
    let usual = wb.extras.iter().find(|(k, _)| k == DEFAULT_LOOK).and_then(|(_, v)| Defaults::from_json(&Json::parse(v).ok()?));
    let mut styles = StyleSheet::new(usual.unwrap_or_default());
    let mut pivots = PivotParts::default();
    let mut extra_files: Vec<(String, String)> = Vec::new();
    let mut extra_types = String::new();
    let (mut drawings, mut charts, mut notes) = (0usize, 0usize, 0usize);
    let mut sheet_rels: Vec<Option<String>> = Vec::new();
    let mut sst = Sst { list: Vec::new(), index: HashMap::new(), refs: 0 };
    let mut sheet_xml: Vec<String> = Vec::new();
    let mut sheet_meta: Vec<(String, SheetState)> = Vec::new();
    // (sheet, a1, packages, formula) recorded when `ValuesWithHiddenSheet` is active
    let mut hidden_formulas: Vec<(String, String, String, String)> = Vec::new();
    // cells of encrypted columns that stay out of the file
    let withheld = |sh: &Sheet, at: CellCoord| {
        sh.is_encrypted_cell(at)
            && !(at.row == 0 && header_sheets.contains(&sh.name))
            && (!opts.include_decrypted
                || sh.cell(at).is_none_or(|c| c.input == LOCKED_TEXT)
                || !wb.is_key_unlocked(&sh.column(at.col).map(|c| c.key_id.clone()).unwrap_or_default()))
    };
    // formulas over those columns: Excel gets the formula, but not the result
    let secret = if opts.include_decrypted { SecretResults::default() } else { wb.secret_results() };
    let tables = Tables::new(wb, &withheld, &mut rep.warnings);
    // (sheet, cells of its filter)
    let mut filter_names: Vec<(String, String)> = Vec::new();
    for (si, sh) in wb.sheets().iter().enumerate() {
        let mut cells: BTreeMap<(u64, u32), String> = BTreeMap::new();
        let mut masked = 0u64;
        let mut extra_notes: BTreeMap<CellCoord, String> = sh.look.notes.clone();
        let mut skipped_enc = 0u64;
        for (at, cell) in sh.cells() {
            if withheld(sh, *at) {
                skipped_enc += 1;
                continue;
            }
            let is_formula = cell.input.starts_with('=') && cell.input.len() > 1;
            // packages of the functions Excel does not know; `core` = this app's own functions
            let mut pkg_ids = if is_formula { wb.packages_for_cell(&sh.name, *at) } else { Vec::new() };
            let mut own_table = None;
            if let (true, Some(expr)) = (is_formula, cell.formula.as_ref()) {
                let mut own = false;
                let also = |n: &str| ALSO_IN_EXCEL.iter().chain(ONLY_IN_EXCEL).chain(ONLY_IN_NEW_EXCEL).any(|x| n.eq_ignore_ascii_case(x));
                let mut lacks = cell.missing_functions.iter().any(|n| !also(n));
                expr.visit_calls(&mut |n| lacks |= !also(n) && wb.registry.package_of(n).is_some_and(|p| p != "core"));
                if !lacks {
                    pkg_ids.clear();
                }
                own_table = crate::xlsx_table::data_table_xml(sh, *at, expr);
                expr.visit_calls(&mut |n| own |= own_table.is_none() && NOT_IN_EXCEL.iter().any(|x| n.eq_ignore_ascii_case(x)) || wb.wasm.udf(n).is_some());
                if own && pkg_ids.is_empty() {
                    pkg_ids.push("core".into());
                }
            }
            let flatten_pkg = !pkg_ids.is_empty() && opts.package_formulas != PackageFormulaExport::KeepFormula;
            rep.foreign_formulas += usize::from(!pkg_ids.is_empty() && !flatten_pkg);
            if flatten_pkg {
                let pkg_list = pkg_ids.join(", ");
                match opts.package_formulas {
                    PackageFormulaExport::ValuesWithNotes => {
                        let note_line = format!("AegisSheet 수식 ({pkg_list}): {}", cell.input);
                        extra_notes
                            .entry(*at)
                            .and_modify(|existing| {
                                existing.push('\n');
                                existing.push_str(&note_line);
                            })
                            .or_insert(note_line);
                    }
                    PackageFormulaExport::ValuesWithHiddenSheet => {
                        hidden_formulas.push((sh.name.clone(), at.to_a1(), pkg_list, cell.input.clone()));
                    }
                    PackageFormulaExport::KeepFormula => {}
                }
            }
            let (mut value, mut spill) = (cell.value.clone(), cell.spill.clone());
            if secret.has(sh, *at) {
                masked += 1;
                value = Value::text(LOCKED_TEXT);
                spill = spill.map(|a| std::sync::Arc::new(Array::new(a.rows, a.cols, vec![value.clone(); a.rows * a.cols])));
            }
            let (text, block) = match is_formula && !flatten_pkg {
                true => tables.cell(wb, si, *at, &cell.input, spill.as_ref().map(|a| (a.rows, a.cols))),
                false => (String::new(), None),
            };
            // an array formula alone in its cell has no colon
            let block = own_table.or(block.map(|a| a.label()));
            let xml = match (&spill, is_formula && !flatten_pkg) {
                (Some(arr), true) => {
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
                    cell_xml(*at, arr.at(0, 0), Some((&text, block)), sh.look.style(*at), &mut styles, &mut sst)
                }
                (Some(arr), false) => {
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
                    cell_xml(*at, arr.at(0, 0), None, sh.look.style(*at), &mut styles, &mut sst)
                }
                (None, true) => cell_xml(*at, &value, Some((&text, block)), sh.look.style(*at), &mut styles, &mut sst),
                (None, false) => {
                    let runs = match &value {
                        Value::Text(s) => sh.look.kept.runs(*at, s),
                        _ => None,
                    };
                    text_xml(*at, &value, None, sh.look.style(*at), &mut styles, &mut sst, runs)
                }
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
        if masked > 0 {
            rep.warnings.push(format!("{}: the result of {masked} formula(s) that read encrypted columns was written as {LOCKED_TEXT}", sh.name));
        }
        let look = &sh.look;
        // the filter as the file has it: without what it says about encrypted columns
        let mut filter = look.filter.clone();
        for f in filter.iter_mut() {
            (f.c0..=f.c1)
                .filter(|c| sh.is_encrypted(*c) && withheld(sh, CellCoord::new(f.first_row(), *c)))
                .collect::<Vec<_>>()
                .into_iter()
                .for_each(|c| f.clear(c));
        }
        let of_table = filter.as_ref().is_some_and(|f| tables.on(si).any(|t| xlsx_filter::is_of(f, t)));
        // a table brings the buttons of its titles itself
        let of_sheet = !of_table && filter.as_ref().is_some_and(|f| !tables.on(si).any(|t| t.area.overlaps(&xlsx_filter::area_of(sh, f))));
        if filter.as_ref().is_some_and(|f| f.is_active()) && !of_table && !of_sheet {
            rep.warnings.push(format!("{}: the conditions of the filter were not written, it overlaps a table", sh.name));
        }
        let hidden = match &filter {
            Some(f) if of_table || of_sheet => &look.hidden_rows | &sh.rows_filtered_by(f),
            _ => look.hidden_rows.clone(),
        };
        let mut x = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
        );
        let page = &look.page;
        let about = part_xml(page, "tabColor") + &part_xml(page, "outlinePr") + &part_xml(page, "pageSetUpPr");
        let code = extra_str(&sh.extras, "code_name").map_or(String::new(), |cn| format!(r#" codeName="{}""#, escape(&cn, true)));
        let mode = if of_sheet && filter.as_ref().is_some_and(|f| f.is_active()) { r#" filterMode="1""# } else { "" };
        if !about.is_empty() || !code.is_empty() || !mode.is_empty() {
            x.push_str(&format!("<sheetPr{code}{mode}>{about}</sheetPr>"));
        }
        let view = page.parts.get("sheetView").map_or(String::new(), attrs_xml);
        if sh.frozen_rows > 0 || sh.frozen_cols > 0 {
            let tl = CellCoord::new(sh.frozen_rows, sh.frozen_cols).to_a1();
            let pane = match (sh.frozen_rows > 0, sh.frozen_cols > 0) {
                (true, true) => "bottomRight",
                (true, false) => "bottomLeft",
                _ => "topRight",
            };
            x.push_str(&format!(
                r#"<sheetViews><sheetView{view} workbookViewId="0"><pane{}{} topLeftCell="{tl}" activePane="{pane}" state="frozen"/></sheetView></sheetViews>"#,
                if sh.frozen_cols > 0 { format!(r#" xSplit="{}""#, sh.frozen_cols) } else { String::new() },
                if sh.frozen_rows > 0 { format!(r#" ySplit="{}""#, sh.frozen_rows) } else { String::new() },
            ));
        } else if !view.is_empty() {
            x.push_str(&format!(r#"<sheetViews><sheetView{view} workbookViewId="0"/></sheetViews>"#));
        }
        let kept = &look.kept;
        let levels = |name: &str, n: Option<u8>| n.filter(|n| *n > 0).map_or(String::new(), |n| format!(r#" outlineLevel{name}="{n}""#));
        let deep = levels("Row", kept.row_levels.values().map(|l| l.0).max()) + &levels("Col", kept.col_levels.values().map(|l| l.0).max());
        // without a format from Excel: the width of a new column here (its own is narrower)
        let format = page.parts.get("sheetFormatPr").map_or_else(|| r#" baseColWidth="10" defaultColWidth="15" defaultRowHeight="15""#.to_string(), attrs_xml);
        x.push_str(&format!("<sheetFormatPr{format}{deep}/>"));
        // columns this wide are as Excel makes them
        let unsaid = page.parts.contains_key("sheetFormatPr") && page.attr("sheetFormatPr", "defaultColWidth").is_none();
        let usual_px = unsaid.then_some((USUAL_WIDTH * 7.0 + 5.0).round() as u32);
        let col_set: std::collections::BTreeSet<u32> = (0..sh.used_size().1.max(sh.columns.len() as u32))
            .chain(look.hidden_cols.iter().copied())
            .chain(kept.col_levels.keys().copied())
            .filter(|c| *c < 16_384)
            .collect();
        // (first, last, width, hidden, outline) of columns that look the same
        let mut runs: Vec<(u32, u32, u32, bool, String)> = Vec::new();
        for i in col_set {
            let (px, hidden) = (sh.column(i).map_or(110, |c| c.width_px), look.hidden_cols.contains(&i));
            let outline = outline_xml(kept.col_levels.get(&i));
            if usual_px == Some(px) && !hidden && outline.is_empty() {
                continue;
            }
            match runs.last_mut() {
                Some(r) if r.1 + 1 == i && (r.2, r.3) == (px, hidden) && r.4 == outline => r.1 = i,
                _ => runs.push((i, i, px, hidden, outline)),
            }
        }
        if !runs.is_empty() {
            x.push_str("<cols>");
            for (a, z, px, hidden, outline) in runs {
                let hidden = if hidden { r#" hidden="1""# } else { "" };
                x.push_str(&format!(r#"<col min="{}" max="{}" width="{:.2}" customWidth="1"{hidden}{outline}/>"#, a + 1, z + 1, (px as f64 - 5.0) / 7.0));
            }
            x.push_str("</cols>");
        }
        x.push_str("<sheetData>");
        let row_attrs = |r: u64| -> String {
            let mut a = String::new();
            if let Some(h) = look.row_heights.get(&r) {
                a.push_str(&format!(r#" ht="{:.2}" customHeight="1""#, *h as f64 * 72.0 / 96.0));
            }
            if hidden.contains(&r) {
                a.push_str(r#" hidden="1""#);
            }
            a + &outline_xml(kept.row_levels.get(&r))
        };
        let mut rows: BTreeMap<u64, Vec<&String>> = BTreeMap::new();
        for ((r, _), c) in &cells {
            rows.entry(*r).or_default().push(c);
        }
        for r in look.row_heights.keys().chain(hidden.iter()).chain(kept.row_levels.keys()) {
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
        x.push_str(&part_xml(page, "sheetProtection"));
        if let Some(f) = filter.as_ref().filter(|_| of_sheet) {
            x.push_str(&xlsx_filter::sheet_filter(sh, f, &mut styles));
            let a = xlsx_filter::area_of(sh, f);
            filter_names.push((sh.name.clone(), xlsx_extra::sheet_ref(&sh.name, a.start(), a.end())));
        }
        if !look.merges.is_empty() {
            x.push_str(&format!(r#"<mergeCells count="{}">"#, look.merges.len()));
            for m in &look.merges {
                x.push_str(&format!(r#"<mergeCell ref="{}"/>"#, m.label()));
            }
            x.push_str("</mergeCells>");
        }
        x.push_str(&xlsx_extra::cond_xml(&look.cond_rules, &mut styles, &|f, at| tables.text(wb, si, Some(at), f)));
        let cells_of = |k: &KeptItem| k.areas.iter().map(|a| a.label()).collect::<Vec<_>>().join(" ");
        let unchecked: Vec<(String, &Node)> = kept.of(KeptKind::Validation).map(|k| (cells_of(k), &k.node)).collect();
        x.push_str(&xlsx_style::validations_xml(&look.validations, &unchecked));
        let mut rel = String::new();
        let mut links = String::new();
        for (i, (at, url)) in look.links.iter().enumerate() {
            let more = kept.of(KeptKind::Link).find(|k| k.areas.first().is_some_and(|a| a.start() == *at)).map_or(String::new(), |k| attrs_xml(&k.node.attrs));
            links.push_str(&format!(r#"<hyperlink ref="{}" r:id="rIdL{}"{more}/>"#, at.to_a1(), i + 1));
            rel.push_str(&format!(
                r#"<Relationship Id="rIdL{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="{}" TargetMode="External"/>"#,
                i + 1,
                escape(url, true)
            ));
        }
        for k in kept.of(KeptKind::Link).filter(|k| k.node.attr("location").is_some_and(|l| !l.is_empty())) {
            if let Some(a) = k.areas.first().filter(|a| !look.links.contains_key(&a.start())) {
                links.push_str(&format!(r#"<hyperlink ref="{}"{}/>"#, a.label(), attrs_xml(&k.node.attrs)));
            }
        }
        if !links.is_empty() {
            x.push_str(&format!("<hyperlinks>{links}</hyperlinks>"));
        }
        for name in ["printOptions", "pageMargins", "pageSetup"] {
            x.push_str(&part_xml(page, name));
        }
        x.push_str(&header_footer_xml(page));
        x.push_str(&breaks_xml(page));
        for p in pivot::pivots(sh) {
            match pivots.add(wb, &p, &secret) {
                Ok(r) => rel.push_str(&r),
                Err(e) => rep.warnings.push(format!("{}: {e}", sh.name)),
            }
        }
        let mut drawn: Vec<(&Chart, &Sheet)> = Vec::new();
        for ch in &look.charts {
            match if ch.sheet.is_empty() { Some(sh) } else { wb.sheet(&ch.sheet) } {
                Some(src) => drawn.push((ch, src)),
                None => rep.warnings.push(format!("{}: a chart over the missing sheet '{}' was not exported", sh.name, ch.sheet)),
            }
        }
        if !drawn.is_empty() {
            drawings += 1;
            x.push_str(r#"<drawing r:id="rIdD1"/>"#);
            rel.push_str(&xlsx_extra::rel("rIdD1", "drawing", &format!("../drawings/drawing{drawings}.xml")));
            let mut drels = String::new();
            for (k, (ch, src)) in drawn.iter().enumerate() {
                charts += 1;
                extra_files.push((format!("xl/charts/chart{charts}.xml"), xlsx_extra::chart_xml(ch, src, &|at| withheld(src, at) || secret.has(src, at))));
                extra_types.push_str(&format!(
                    r#"<Override PartName="/xl/charts/chart{charts}.xml" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+xml"/>"#
                ));
                drels.push_str(&xlsx_extra::rel(&format!("rId{}", k + 1), "chart", &format!("../charts/chart{charts}.xml")));
            }
            extra_files.push((format!("xl/drawings/drawing{drawings}.xml"), xlsx_extra::drawing_xml(&drawn.iter().map(|d| d.0).collect::<Vec<_>>())));
            extra_files.push((format!("xl/drawings/_rels/drawing{drawings}.xml.rels"), xlsx_extra::rels_doc(&drels)));
            extra_types.push_str(&format!(
                r#"<Override PartName="/xl/drawings/drawing{drawings}.xml" ContentType="application/vnd.openxmlformats-officedocument.drawing+xml"/>"#
            ));
        }
        if !extra_notes.is_empty() {
            notes += 1;
            x.push_str(r#"<legacyDrawing r:id="rIdV1"/>"#);
            rel.push_str(&xlsx_extra::rel("rIdC1", "comments", &format!("../comments{notes}.xml")));
            rel.push_str(&xlsx_extra::rel("rIdV1", "vmlDrawing", &format!("../drawings/vmlDrawing{notes}.vml")));
            extra_files.push((format!("xl/comments{notes}.xml"), xlsx_extra::comments_xml(&extra_notes)));
            extra_files.push((format!("xl/drawings/vmlDrawing{notes}.vml"), xlsx_extra::notes_vml(&extra_notes, notes)));
            extra_types.push_str(&format!(
                r#"<Override PartName="/xl/comments{notes}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.comments+xml"/>"#
            ));
        }
        let own: Vec<usize> = tables.list.iter().enumerate().filter(|(_, t)| t.0 == si).map(|(k, _)| k).collect();
        if !own.is_empty() {
            x.push_str(&format!(r#"<tableParts count="{}">"#, own.len()));
            for k in own {
                let n = k + 1;
                x.push_str(&format!(r#"<tablePart r:id="rIdT{n}"/>"#));
                rel.push_str(&xlsx_extra::rel(&format!("rIdT{n}"), "table", &format!("../tables/table{n}.xml")));
                extra_files.push((format!("xl/tables/table{n}.xml"), tables.part(wb, k, filter.as_ref(), &mut styles)));
                extra_types.push_str(&format!(
                    r#"<Override PartName="/xl/tables/table{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml"/>"#
                ));
            }
            x.push_str("</tableParts>");
        }
        sheet_rels.push(if rel.is_empty() { None } else { Some(xlsx_extra::rels_doc(&rel)) });
        let mut newer = xlsx_extra::cond_ext_xml(&look.cond_rules);
        let sparklines: String = kept.of(KeptKind::Sparklines).map(sparklines_xml).collect();
        if !sparklines.is_empty() {
            newer.push_str(&format!(
                concat!(
                    r#"<ext uri="{{05C60535-1F16-4fd2-B633-F4F36F0B64E0}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main">"#,
                    r#"<x14:sparklineGroups xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main">{}</x14:sparklineGroups></ext>"#
                ),
                sparklines
            ));
        }
        if !newer.is_empty() {
            x.push_str(&format!("<extLst>{newer}</extLst>"));
        }
        x.push_str("</worksheet>");
        sheet_xml.push(x);
        sheet_meta.push((sh.name.clone(), page.state));
    }

    if !hidden_formulas.is_empty() {
        // Replace any pre-existing `_AegisFormulas` sheet so round-trip exports never emit duplicate sheet names
        if let Some(pos) = sheet_meta.iter().position(|(name, _)| name.eq_ignore_ascii_case("_AegisFormulas")) {
            sheet_meta.remove(pos);
            sheet_xml.remove(pos);
            sheet_rels.remove(pos);
        }
        let mut hx = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
        );
        let mut write_row = |row_idx: u64, vals: [&str; 4]| {
            hx.push_str(&format!(r#"<row r="{}">"#, row_idx + 1));
            for (c, v) in vals.iter().enumerate() {
                hx.push_str(&cell_xml(CellCoord::new(row_idx, c as u32), &Value::text(*v), None, None, &mut styles, &mut sst));
            }
            hx.push_str("</row>");
        };
        write_row(0, ["Sheet", "Cell", "Package", "Formula"]);
        for (i, (s_name, a1, pkg, form)) in hidden_formulas.iter().enumerate() {
            write_row((i + 1) as u64, [s_name, a1, pkg, form]);
        }
        hx.push_str("</sheetData></worksheet>");
        sheet_xml.push(hx);
        sheet_rels.push(None);
        sheet_meta.push(("_AegisFormulas".to_string(), SheetState::Hidden));
    }
    // Excel does not open a workbook without a visible sheet
    if sheet_meta.iter().all(|m| m.1 != SheetState::Visible) {
        if let Some(m) = sheet_meta.first_mut() {
            m.1 = SheetState::Visible;
        }
    }
    let first_shown = sheet_meta.iter().position(|m| m.1 == SheetState::Visible).unwrap_or(0);

    let n = sheet_xml.len();
    let mut wbx = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
    );
    if rep.foreign_formulas > 0 {
        // a file that does not say which Excel wrote it is calculated as soon as it is opened
        wbx.push_str(r#"<fileVersion appName="xl" lastEdited="7" lowestEdited="7" rupBuild="26026"/>"#);
    }
    if let Some(cn) = extra_str(&wb.extras, "code_name") {
        wbx.push_str(&format!(r#"<workbookPr codeName="{}"/>"#, escape(&cn, true)));
    }
    if let Some(Json::Obj(list)) = wb.extras.iter().find(|(k, _)| k == WORKBOOK_LOCK).and_then(|(_, v)| Json::parse(v).ok()) {
        let plain = |k: &str| !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric());
        let list: Vec<(String, String)> = list.into_iter().filter(|(k, _)| plain(k)).filter_map(|(k, v)| Some((k, v.as_str()?.to_string()))).collect();
        wbx.push_str(&format!("<workbookProtection{}/>", attrs_xml(&list)));
    }
    let active = if first_shown > 0 { format!(r#" firstSheet="{first_shown}" activeTab="{first_shown}""#) } else { String::new() };
    wbx.push_str(&format!("<bookViews><workbookView{active}/></bookViews><sheets>"));
    for (i, (name, state)) in sheet_meta.iter().enumerate() {
        let state = if *state == SheetState::Visible { String::new() } else { format!(r#" state="{}""#, state.name()) };
        wbx.push_str(&format!(r#"<sheet name="{}" sheetId="{}"{} r:id="rId{}"/>"#, escape_attr(name), i + 1, state, i + 1));
    }
    wbx.push_str("</sheets>");
    let mut names: Vec<String> = wb
        .names()
        .map(|d| {
            let text = escape(&formula_to_ooxml(&tables.name(wb, &d.formula, d.relative)), false);
            format!(r#"<definedName name="{}"{}>{text}</definedName>"#, escape(&d.name, true), if d.hidden { r#" hidden="1""# } else { "" })
        })
        .collect();
    // position of a sheet in the file
    let place = |sh: &Sheet| sheet_meta.iter().position(|m| m.0 == sh.name);
    for (i, sh) in wb.sheets().iter().filter_map(|sh| Some((place(sh)?, sh))).filter(|(_, sh)| header_sheets.contains(&sh.name)) {
        let last = CellCoord::new(0, (sh.columns.len() as u32).max(1) - 1);
        names.push(format!(
            r#"<definedName name="{SCHEMA_HEADER}" localSheetId="{i}" hidden="1">{}</definedName>"#,
            escape_text(&xlsx_extra::sheet_ref(&sh.name, CellCoord::new(0, 0), last))
        ));
    }
    for (sheet, cells) in &filter_names {
        if let Some(i) = sheet_meta.iter().position(|m| m.0 == *sheet) {
            names.push(format!(r#"<definedName name="_xlnm._FilterDatabase" localSheetId="{i}" hidden="1">{}</definedName>"#, escape_text(cells)));
        }
    }
    for (i, sh) in wb.sheets().iter().filter_map(|sh| Some((place(sh)?, sh))) {
        let at = sheet_prefix(&sh.name);
        for (name, text) in [("Print_Area", sh.look.page.print_area_text(&at)), ("Print_Titles", sh.look.page.print_titles_text(&at))] {
            if let Some(text) = text {
                names.push(format!(r#"<definedName name="_xlnm.{name}" localSheetId="{i}">{}</definedName>"#, escape_text(&text)));
            }
        }
    }
    if !names.is_empty() {
        wbx.push_str(&format!("<definedNames>{}</definedNames>", names.concat()));
    }
    // Excel shows the saved value of a function it does not have until it calculates the cell, so a
    // file with such functions does not ask for that when it is opened (see `fileVersion` above)
    let it = wb.iteration();
    let mut calc = String::from(r#"<calcPr calcId="191029""#);
    if it.on {
        calc.push_str(r#" iterate="1""#);
    }
    if it.count != Iteration::default().count {
        calc.push_str(&format!(r#" iterateCount="{}""#, it.count));
    }
    if it.delta != Iteration::default().delta {
        calc.push_str(&format!(r#" iterateDelta="{:?}""#, it.delta));
    }
    calc.push_str(if rep.foreign_formulas > 0 { "/>" } else { r#" fullCalcOnLoad="1"/>"# });
    wbx.push_str(&calc);
    if !pivots.caches.is_empty() {
        wbx.push_str(&format!("<pivotCaches>{}</pivotCaches>", pivots.caches));
    }
    wbx.push_str("</workbook>");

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
    wb_rels.push_str(&pivots.workbook_rels);
    if vba.is_some() {
        wb_rels.push_str(r#"<Relationship Id="vbaProject" Type="http://schemas.microsoft.com/office/2006/relationships/vbaProject" Target="vbaProject.bin"/>"#);
    }
    let rates_xml = (!wb.fx.is_empty()).then(|| xlsx_fx::to_xml(&wb.fx));
    if rates_xml.is_some() {
        wb_rels.push_str(xlsx_fx::RELATIONSHIP);
    }
    wb_rels.push_str("</Relationships>");

    let mut sst_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{}" uniqueCount="{}">"#,
        sst.refs,
        sst.list.len()
    );
    for s in &sst.list {
        sst_xml.push_str(&format!("<si>{s}</si>"));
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
    if notes > 0 {
        ct.push_str(r#"<Default Extension="vml" ContentType="application/vnd.openxmlformats-officedocument.vmlDrawing"/>"#);
    }
    ct.push_str(&extra_types);
    ct.push_str(&pivots.types);
    if vba.is_some() {
        ct.push_str(r#"<Override PartName="/xl/vbaProject.bin" ContentType="application/vnd.ms-office.vbaProject"/>"#);
    }
    ct.push_str("</Types>");
    if opts.macro_enabled {
        ct = ct.replace("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", "application/vnd.ms-excel.sheet.macroEnabled.main+xml");
    }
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
    for (name, data) in extra_files.iter().chain(pivots.files.iter()) {
        entries.push((name, data.as_bytes()));
    }
    if let Some(v) = &vba {
        entries.push(("xl/vbaProject.bin", v));
    }
    if let Some(rates) = &rates_xml {
        entries.push((xlsx_fx::PART, rates.as_bytes()));
    }
    Ok((zip::pack(&entries, &[])?, rep))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::present::AutoFilter;

    #[test]
    fn formula_text_conversions() {
        assert_eq!(formula_from_ooxml("_xlfn.XLOOKUP(A1,B:B,C:C)+_xlfn.ANCHORARRAY(D1)"), "XLOOKUP(A1,B:B,C:C)+D1#");
        assert_eq!(formula_from_ooxml("\"_xlfn.keep\"&'_xlfn.sheet'!A1"), "\"_xlfn.keep\"&'_xlfn.sheet'!A1");
        assert_eq!(
            formula_to_ooxml("=XLOOKUP(A1,B:B,C:C)+SUM(D1#)+SORT(E1:E9)"),
            "_xlfn.XLOOKUP(A1,B:B,C:C)+SUM(_xlfn.ANCHORARRAY(D1))+_xlfn._xlws.SORT(E1:E9)"
        );
        assert_eq!(formula_to_ooxml("=\"XLOOKUP(\"&Sheet2!A1"), "\"XLOOKUP(\"&Sheet2!A1");
        assert_eq!(formula_to_ooxml("=AVG(A1:A3)+FORECAST.LINEAR(1,A1:A3,B1:B3)"), "AVERAGE(A1:A3)+_xlfn.FORECAST.LINEAR(1,A1:A3,B1:B3)");
        for (f, x) in [
            ("LET(세율,0.1,b,A1*(1-세율),b&\"b\")+b", "_xlfn.LET(_xlpm.세율,0.1,_xlpm.b,A1*(1-_xlpm.세율),_xlpm.b&\"b\")+b"),
            ("MAP(A1:A3,LAMBDA(v,IF(v>1,v,Sheet2!v1)))", "_xlfn.MAP(A1:A3,_xlfn.LAMBDA(_xlpm.v,IF(_xlpm.v>1,_xlpm.v,Sheet2!v1)))"),
            ("LET(f,LAMBDA(x,x+1),f(2))", "_xlfn.LET(_xlpm.f,_xlfn.LAMBDA(_xlpm.x,_xlpm.x+1),_xlpm.f(2))"),
        ] {
            assert_eq!(formula_to_ooxml(f), x);
            assert_eq!(formula_from_ooxml(x), f);
        }
        assert_eq!(shift_formula("A1*$B$2+B$3+$C4+SUM(A1:A3)+LOG10(A1)+\"A1\"", 2, 1), "B3*$B$2+C$3+$C6+SUM(B3:B5)+LOG10(B3)+\"A1\"");
        assert_eq!(shift_formula("Sheet2!A1+'My Sheet'!B2", 1, 0), "Sheet2!A2+'My Sheet'!B3");
        assert_eq!(shift_formula("A1", -1, 0), "#REF!");
        // Korean names that end like a cell address
        assert_eq!(shift_formula("매출A1+매출!A1+A1월", 1, 0), "매출A1+매출!A2+A1월");
        assert!(plain_date_format("yyyy\\-mm\\-dd;@") && !plain_date_format("m\"월\" d\"일\""));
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
    fn iterative_calculation_and_data_tables_round_trip() {
        let (mut wb, rep) = from_excel(&[
            (
                "xl/workbook.xml",
                r#"<workbook NS><sheets><sheet name="표" sheetId="1" r:id="rId1"/></sheets><calcPr calcId="162913" iterate="1" iterateCount="500" iterateDelta="1E-8"/></workbook>"#,
            ),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Type="x/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet NS><sheetData><row r="1"><c r="A1"><v>4</v></c><c r="B1"><f>(B1+A1/B1)/2</f><v>2</v></c><c r="C1"><v>3</v></c></row>
                <row r="2"><c r="A2"><f>A1*C1</f><v>12</v></c><c r="B2"><v>1</v></c><c r="C2"><v>2</v></c></row>
                <row r="3"><c r="A3"><v>10</v></c><c r="B3"><f t="dataTable" ref="B3:C4" dt2D="1" dtr="1" r1="A1" r2="C1"/><v>10</v></c><c r="C3"><v>20</v></c></row>
                <row r="4"><c r="A4"><v>20</v></c><c r="B4"><v>20</v></c><c r="C4"><v>40</v></c></row>
                <row r="6"><c r="F6"><f>A1+1</f><v>5</v></c></row>
                <row r="7"><c r="E7"><v>7</v></c><c r="F7"><f t="dataTable" ref="F7:F8" dt2D="0" dtr="0" r1="A1"/><v>8</v></c></row>
                <row r="8"><c r="E8"><v>8</v></c><c r="F8"><v>9</v></c></row>
                <row r="9"><c r="A9"><f>_xlfn.FORECAST.ETS(1,A1:A2,B1:B2)</f><v>77</v></c></row></sheetData></worksheet>"#,
            ),
        ]);
        assert_eq!((rep.formulas_as_values, rep.formulas_not_calculated), (0, 1), "{:?}", rep.warnings);
        assert!(rep.warnings.iter().any(|w| w.contains("FORECAST.ETS")));
        assert_eq!(wb.iteration(), Iteration { on: true, count: 500, delta: 1e-8 });
        assert_eq!(wb.input("표", CellCoord::from_a1("B3").unwrap()), Some("=DATATABLE(A2,B2:C2,A1,A3:A4,C1)"));
        wb.set_a1("표", "A1", "9").unwrap();
        wb.set_a1("표", "A4", "30").unwrap();
        wb.recalc();
        let at = |a: &str| wb.value_a1("표", a).as_f64().unwrap_or(f64::NAN);
        assert!((at("B1") - 3.0).abs() < 1e-6);
        assert_eq!((at("B3"), at("C4"), at("F7"), at("F8"), at("A9")), (10.0, 60.0, 8.0, 9.0, 77.0));
        let (bytes, rep) = export(&wb, &ExportOptions::default()).unwrap();
        assert_eq!(rep.foreign_formulas, 0);
        let sheet = part_of(&bytes, "xl/worksheets/sheet1.xml");
        for t in [
            r#"<f t="dataTable" ref="B3:C4" dt2D="1" dtr="1" r1="A1" r2="C1"/><v>10</v>"#,
            r#"<f t="dataTable" ref="F7:F8" dt2D="0" dtr="0" r1="A1"/><v>8</v>"#,
            "<f>_xlfn.FORECAST.ETS(1,A1:A2,B1:B2)</f><v>77</v>",
        ] {
            assert!(sheet.contains(t), "{sheet}");
        }
        assert!(part_of(&bytes, "xl/workbook.xml").contains(r#"iterate="1" iterateCount="500" iterateDelta="1e-8" fullCalcOnLoad="1"/>"#));
        let back = import(&bytes, &ImportOptions::default()).unwrap().0;
        assert_eq!((back.iteration(), back.value_a1("표", "C4")), (wb.iteration(), wb.value_a1("표", "C4")));
    }

    /// A workbook as Excel writes it, from the parts that matter.
    fn from_excel(parts: &[(&str, &str)]) -> (Workbook, ImportReport) {
        const NS: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:x14="x" xmlns:xm="m""#;
        let texts: Vec<String> = parts.iter().map(|(_, t)| t.replace(" NS", &format!(" {NS}"))).collect();
        let entries: Vec<(&str, &[u8])> = parts.iter().zip(&texts).map(|((n, _), t)| (*n, t.as_bytes())).collect();
        import(&crate::zip::pack(&entries, &[]).unwrap(), &ImportOptions::default()).unwrap()
    }

    #[test]
    fn tables_and_older_formulas_keep_their_meaning() {
        let rel = |id: &str, ty: &str, to: &str| {
            format!(r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{ty}" Target="{to}"/>"#)
        };
        let rels = |inner: String| format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{inner}</Relationships>"#);
        let (wb, rep) = from_excel(&[
            ("_rels/.rels", &rels(rel("rId1", "officeDocument", "xl/workbook.xml"))),
            (
                "xl/workbook.xml",
                r#"<workbook NS><sheets><sheet name="표" sheetId="1" r:id="rId1"/><sheet name="계산" sheetId="2" r:id="rId2"/></sheets><definedNames><definedName name="율">0.5</definedName><definedName name="율" localSheetId="1">2</definedName><definedName name="왼쪽" hidden="1">계산!XFD1</definedName></definedNames></workbook>"#,
            ),
            ("xl/_rels/workbook.xml.rels", &rels(rel("rId1", "worksheet", "worksheets/sheet1.xml") + &rel("rId2", "worksheet", "worksheets/sheet2.xml"))),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet NS><sheetFormatPr defaultRowHeight="16.5"/><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>품목</t></is></c><c r="B1" t="inlineStr"><is><t>금액</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>가</t></is></c><c r="B2"><v>10</v></c></row><row r="3"><c r="A3" t="inlineStr"><is><t>나</t></is></c><c r="B3"><f>판매[[#This Row],[품목]]&amp;1</f><v>0</v></c></row></sheetData><tableParts count="1"><tablePart r:id="rId1"/></tableParts></worksheet>"#,
            ),
            ("xl/worksheets/_rels/sheet1.xml.rels", &rels(rel("rId1", "table", "../tables/table1.xml"))),
            (
                "xl/tables/table1.xml",
                r#"<table NS id="1" name="판매" displayName="판매" ref="A1:B3"><autoFilter ref="A1:B3"/><tableColumns count="2"><tableColumn id="1" name="품목"/><tableColumn id="2" name="금액"/></tableColumns><tableStyleInfo name="TableStyleMedium2" showRowStripes="1"/></table>"#,
            ),
            (
                "xl/worksheets/sheet2.xml",
                r#"<worksheet NS><sheetFormatPr defaultRowHeight="16.5" outlineLevelRow="1"/><cols><col min="7" max="7" width="9" outlineLevel="1"/></cols><sheetData><row r="1"><c r="A1"><v>1</v></c><c r="B1"><f>SUM(판매[금액])</f><v>0</v></c><c r="C1"><f>율*2</f><v>0</v></c></row><row r="2" outlineLevel="1"><c r="A2"><v>2</v></c><c r="B2"><f>A1:A3*10</f><v>0</v></c><c r="C2"><f>왼쪽</f><v>0</v></c></row><row r="3"><c r="A3"><v>3</v></c><c r="B3"><f t="array" ref="B3">SUM(A1:A3*10)</f><v>0</v></c><c r="C3"><f t="array" ref="C3">A1:A3</f><v>0</v></c></row><row r="4"><c r="B4"><f t="array" ref="B4:B8">A1:A3</f><v>1</v></c></row></sheetData><dataValidations count="2"><dataValidation type="list" sqref="E1 E3:E4" allowBlank="1" showInputMessage="1" showErrorMessage="1"><formula1>"예,아니오"</formula1></dataValidation><dataValidation type="date" operator="greaterThan" errorStyle="warning" sqref="F1"><formula1>46023</formula1></dataValidation></dataValidations><hyperlinks><hyperlink ref="H1" location="표!A1" tooltip="처음"/></hyperlinks><extLst><ext uri="{05C60535-1F16-4fd2-B633-F4F36F0B64E0}"><x14:sparklineGroups><x14:sparklineGroup type="column"><x14:colorSeries rgb="FF376092"/><x14:sparklines><x14:sparkline><xm:f>계산!A1:A3</xm:f><xm:sqref>I1</xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup></x14:sparklineGroups></ext></extLst></worksheet>"#,
            ),
        ]);
        let shown = |wb: &Workbook, a: &str| wb.value_a1("계산", a).display();
        let check = |wb: &Workbook| {
            let got: Vec<String> = ["B1", "B2", "B3", "C1", "C2", "C3", "B6", "B7"].iter().map(|a| shown(wb, a)).collect();
            assert_eq!(got, ["10", "20", "60", "4", "20", "1", "3", "#N/A"]);
            assert_eq!(wb.value_a1("표", "B3").display(), "나1");
            assert_eq!(wb.input("표", CellCoord::from_a1("B3").unwrap()), Some("=[@품목]&1"));
            assert!(wb.names().any(|n| n.name == "왼쪽" && n.hidden && n.relative) && wb.names().any(|n| n.name == "율_계산"));
            let (t, look) = (&wb.sheet("표").unwrap().look, &wb.sheet("계산").unwrap().look);
            assert_eq!((t.tables[0].name.as_str(), t.tables[0].filter), ("판매", true));
            assert_eq!(look.validations.len(), 2);
            assert_eq!(look.kept.items.len(), 3, "{:?}", look.kept.items);
            assert_eq!((look.kept.row_levels.get(&1), look.kept.col_levels.get(&6)), (Some(&(1, false)), Some(&(1, false))));
        };
        check(&wb);
        assert!(rep.warnings.iter().any(|w| w.contains("율_계산")) && rep.warnings.iter().any(|w| w.contains("not checked here")), "{:?}", rep.warnings);
        let bytes = export(&wb, &ExportOptions::default()).unwrap().0;
        let parts = crate::zip::unpack(&bytes, &ZipLimits::default()).unwrap();
        let part = |n: &str| String::from_utf8(crate::zip::find(&parts, n).unwrap().data.clone()).unwrap();
        let (sheet1, sheet2) = (part("xl/worksheets/sheet1.xml"), part("xl/worksheets/sheet2.xml"));
        assert!(sheet1.contains("<f>판매[[#This Row],[품목]]&amp;1</f>") && !sheet1.contains("<autoFilter"), "{sheet1}");
        for piece in [
            "<f>A1:A3*10</f>",
            r#"<f t="array" ref="B3">SUM(A1:A3*10)</f>"#,
            r#"<f t="array" ref="B4:B8">A1:A3</f>"#,
            "<f>SUM(판매[금액])</f>",
            r#"type="date" operator="greaterThan" errorStyle="warning" sqref="F1""#,
            r#"location="표!A1" tooltip="처음""#,
            "<xm:f>계산!A1:A3</xm:f><xm:sqref>I1</xm:sqref>",
            r#"outlineLevelRow="1" outlineLevelCol="1""#,
        ] {
            assert!(sheet2.contains(piece), "{piece} in {sheet2}");
        }
        check(&import(&bytes, &ImportOptions::default()).unwrap().0);
    }

    #[test]
    fn huge_numbers_and_errors_of_arrays_do_not_spoil_a_file() {
        assert_eq!((file_number(1e300).as_str(), file_number(-2.5e-12).as_str(), file_number(0.0).as_str()), ("1E300", "-2.5E-12", "0"));
        let mut wb = Workbook::new();
        for (a, t) in [("A1", "=SEQUENCE(3)"), ("A2", "x"), ("B1", "=1E300*1"), ("C1", "=SUM(TRANSPOSE(A1:B2))")] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), "#SPILL!");
        let bytes = export(&wb, &ExportOptions::default()).unwrap().0;
        let parts = crate::zip::unpack(&bytes, &ZipLimits::default()).unwrap();
        let sheet = String::from_utf8(crate::zip::find(&parts, "xl/worksheets/sheet1.xml").unwrap().data.clone()).unwrap();
        assert!(!sheet.contains("#SPILL!") && sheet.contains("<v>1E300</v>") && sheet.contains(r#"<f t="array" ref="C1">SUM(TRANSPOSE("#), "{sheet}");
        let back = import(&bytes, &ImportOptions::default()).unwrap().0;
        assert_eq!(back.value_a1("Sheet1", "B1").as_f64(), Some(1e300));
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
    fn a_filter_over_named_columns_round_trips() {
        let mut wb = Workbook::new();
        crate::csv::import(&mut wb, "Sheet1", "지역,매출\n서울,3\n부산,5\n".as_bytes(), &Default::default()).unwrap();
        let name = wb.sheets()[0].name.clone();
        let filter = AutoFilter { names_as_titles: true, c1: 1, last_row: Some(1), ..Default::default() };
        wb.sheet_mut(&name).unwrap().look.filter = Some(filter.clone());
        let (bytes, _) = export(&wb, &ExportOptions::default()).unwrap();
        // Excel sees the names as a title row with the buttons on it
        let parts = crate::zip::unpack(&bytes, &Default::default()).unwrap();
        let xml = String::from_utf8(crate::zip::find(&parts, "xl/worksheets/sheet1.xml").unwrap().data.clone()).unwrap();
        assert!(xml.contains(r#"<autoFilter ref="A1:B3"/>"#), "{xml}");
        let (back, _) = import(&bytes, &ImportOptions::default()).unwrap();
        let sh = back.sheet(&name).unwrap();
        assert_eq!((sh.look.filter.as_ref(), sh.used_size().0), (Some(&filter), 2));
    }

    /// Four records and a total right below them; the file hides the rows `hidden` (counted from 1).
    fn filtered_file(filter: &str, hidden: &[u32]) -> Vec<u8> {
        let rels = |ty: &str, to: &str| {
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{ty}" Target="{to}"/></Relationships>"#
            )
        };
        let text = |a: &str, v: &str| format!(r#"<c r="{a}" t="inlineStr"><is><t>{v}</t></is></c>"#);
        let mut rows = format!(r#"<row r="1">{}{}<c r="D1"><f>SUBTOTAL(9,B2:B5)</f><v>0</v></c></row>"#, text("A1", "부서"), text("B1", "금액"));
        for (i, dept) in ["영업", "관리", "영업", "총무"].iter().enumerate() {
            let r = i as u32 + 2;
            let h = if hidden.contains(&r) { r#" hidden="1""# } else { "" };
            rows.push_str(&format!(r#"<row r="{r}"{h}>{}<c r="B{r}"><v>{}</v></c></row>"#, text(&format!("A{r}"), dept), (i + 1) * 100));
        }
        rows.push_str(&format!(r#"<row r="6">{}<c r="B6"><v>1000</v></c></row>"#, text("A6", "합계")));
        const NS: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
        let parts = [
            ("_rels/.rels", rels("officeDocument", "xl/workbook.xml")),
            ("xl/workbook.xml", format!(r#"<workbook {NS}><sheets><sheet name="표" sheetId="1" r:id="rId1"/></sheets></workbook>"#)),
            ("xl/_rels/workbook.xml.rels", rels("worksheet", "worksheets/sheet1.xml")),
            ("xl/worksheets/sheet1.xml", format!(r#"<worksheet {NS}><sheetData>{rows}</sheetData><autoFilter ref="A1:B5">{filter}</autoFilter></worksheet>"#)),
        ];
        let entries: Vec<(&str, &[u8])> = parts.iter().map(|(n, t)| (*n, t.as_bytes())).collect();
        crate::zip::pack(&entries, &[]).unwrap()
    }

    #[test]
    fn line_breaks_of_excel_are_line_feeds() {
        let sheet = "<worksheet NS><sheetData><row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>한빛\r\n상사</t></is></c><c r=\"B1\"><f>SUM(1,\r\n2)</f><v>3</v></c><c r=\"C1\"><f>LEN(\"가\r\n나\")</f><v>3</v></c><c r=\"D1\"><f>LEN(\"가_x000D_\r\n_x005F_x0041_\")</f><v>10</v></c></row></sheetData></worksheet>";
        let rel = |to: &str, ty: &str| {
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{ty}" Target="{to}"/></Relationships>"#
            )
        };
        let (mut wb, _) = from_excel(&[
            ("_rels/.rels", &rel("xl/workbook.xml", "officeDocument")),
            ("xl/workbook.xml", r#"<workbook NS><sheets><sheet name="s_x005f_x0041_" sheetId="1" r:id="rId1"/></sheets></workbook>"#),
            ("xl/_rels/workbook.xml.rels", &rel("worksheets/sheet1.xml", "worksheet")),
            ("xl/worksheets/sheet1.xml", sheet),
        ]);
        let name = "s_x0041_";
        for _ in 0..2 {
            wb.recalc();
            let got = ["A1", "B1", "C1", "D1"].map(|a| wb.value_a1(name, a).display());
            assert_eq!(got, ["한빛\n상사", "3", "3", "10"]);
            assert_eq!(wb.input(name, CellCoord::new(0, 1)), Some("=SUM(1,\n2)"));
            let bytes = export(&wb, &ExportOptions::default()).unwrap().0;
            let xml = part_of(&bytes, "xl/worksheets/sheet1.xml") + &part_of(&bytes, "xl/sharedStrings.xml");
            assert!(!xml.contains("&#13;") && !xml.contains('\r') && xml.contains("한빛\n상사"), "{xml}");
            assert!(xml.contains("가_x000D_\n_x005F_x0041_"), "{xml}");
            assert!(part_of(&bytes, "xl/workbook.xml").contains(r#"name="s_x005F_x0041_""#));
            wb = import(&bytes, &ImportOptions::default()).unwrap().0;
        }
        // formulas and texts that versions to 2.5.2 gave a CR
        assert_eq!(formula_to_ooxml("=SUM(B2,\r\nB3)&\"a\r\nb\"&'x\"y'!A1&\rT[가\r\n나]"), "SUM(B2,\nB3)&\"a_x000D_\nb\"&'x\"y'!A1&\nT[가_x000D_\n나]");
    }

    fn part_of(bytes: &[u8], name: &str) -> String {
        let parts = crate::zip::unpack(bytes, &Default::default()).unwrap();
        String::from_utf8(crate::zip::find(&parts, name).unwrap().data.clone()).unwrap()
    }

    #[test]
    fn conditions_of_a_filter_round_trip() {
        let list = r#"<filterColumn colId="0"><filters><filter val="영업"/></filters></filterColumn>"#;
        let top = r#"<filterColumn colId="1"><top10 val="2"/></filterColumn>"#;
        for (filter, hidden, total, held) in [(list, [3, 5], "400", false), (top, [2, 3], "700", true)] {
            let (mut wb, rep) = import(&filtered_file(filter, &hidden), &ImportOptions::default()).unwrap();
            assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
            for _ in 0..2 {
                wb.recalc();
                let sh = wb.sheet("표").unwrap();
                let f = sh.look.filter.as_ref().unwrap();
                assert_eq!((sh.filter_end(f), f.closed, !f.held.is_empty()), (4, true, held), "the total stays out");
                assert_eq!(wb.value_a1("표", "D1").display(), total);
                let (bytes, _) = export(&wb, &ExportOptions::default()).unwrap();
                let xml = part_of(&bytes, "xl/worksheets/sheet1.xml");
                assert!(xml.contains(&format!(r#"<autoFilter ref="A1:B5">{filter}</autoFilter>"#)) && xml.contains(r#"filterMode="1""#), "{xml}");
                let rows: Vec<bool> =
                    (1..=6).map(|r| xml.split(&format!(r#"<row r="{r}""#)).nth(1).unwrap().split('>').next().unwrap().contains(r#"hidden="1""#)).collect();
                assert_eq!(rows, (1..=6).map(|r| hidden.contains(&r)).collect::<Vec<_>>());
                assert!(part_of(&bytes, "xl/workbook.xml").contains(r#"name="_xlnm._FilterDatabase" localSheetId="0" hidden="1""#));
                wb = import(&bytes, &ImportOptions::default()).unwrap().0;
            }
            wb.sheet_mut("표").unwrap().look.clear_filters();
            wb.recalc();
            assert_eq!(wb.value_a1("표", "D1").display(), "1000", "every row is back");
        }
        // a filter without a condition keeps its rows and its range too
        let (wb, _) = import(&filtered_file("", &[3]), &ImportOptions::default()).unwrap();
        let sh = wb.sheet("표").unwrap();
        assert_eq!((sh.look.hidden_rows.len(), sh.look.is_filtered()), (1, false));
        let xml = part_of(&export(&wb, &ExportOptions::default()).unwrap().0, "xl/worksheets/sheet1.xml");
        assert!(xml.contains(r#"<autoFilter ref="A1:B5"/>"#) && !xml.contains("filterMode"), "{xml}");
    }

    #[test]
    fn colours_of_a_filter_round_trip() {
        let styles = r#"<styleSheet><dxfs count="3"><dxf><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/><bgColor rgb="FFFFFFFF"/></patternFill></fill></dxf><dxf><fill><patternFill patternType="none"><fgColor indexed="64"/><bgColor indexed="65"/></patternFill></fill></dxf><dxf><fill><patternFill><bgColor rgb="FFFF0000"/></patternFill></fill></dxf></dxfs></styleSheet>"#;
        let colours = xlsx_filter::filter_colours(styles).unwrap();
        assert_eq!(colours, ["FFFF00", "none", "FF0000"]);
        let mut sheet = StyleSheet::new(Defaults::default());
        let ids: Vec<usize> = [Some(0xFFFF00), None, Some(0xFFFF00)].into_iter().map(|c| sheet.filter_dxf(c)).collect();
        assert_eq!(ids, [0, 1, 0]);
        assert_eq!(xlsx_filter::filter_colours(&sheet.xml()).unwrap(), ["FFFF00", "none"]);
    }

    #[test]
    fn pivots_of_several_fields_round_trip() {
        use aegis_core::pivot::{pivots, PivotOrder, PivotPlan};
        use aegis_core::present::Area;
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        let mut wb = Workbook::new();
        wb.add_sheet("원본").unwrap();
        let data = "지역,제품,분기,날짜,매출,수량;서울,사과,1,2024-01-05,100.5,3;서울,배,1,2024-01-05,50,2;부산,사과,2,2024-02-01,70,;,배,2,2024-02-01,30,5";
        for (r, line) in data.split(';').enumerate() {
            for (c, v) in line.split(',').enumerate() {
                wb.set("원본", CellCoord::new(r as u64, c as u32), v).unwrap();
            }
        }
        let plan = |rows, cols, values, filters, tabular| PivotPlan { rows, cols, values, filters, tabular };
        let shapes = [
            ("하나", plan("지역,제품", "분기", "매출", "", false)),
            ("둘", plan("지역,제품", "", "합계:매출,평균:수량", "", false)),
            ("셋", plan("지역,날짜,제품", "분기", "count:매출,max:수량", "", true)),
            ("넷", plan("날짜", "지역", "stdDev:매출", "제품=배,분기", false)),
            ("역순", plan("지역,날짜", "제품", "매출", "", false)),
            ("직접", plan("지역", "", "매출", "", false)),
            ("금액순", plan("지역,제품", "분기", "매출,수량", "", false)),
        ];
        for (name, p) in shapes {
            let mut p = wb.plan_pivot("원본", Area::new(at("A1"), at("F5")), p).unwrap();
            if name == "셋" {
                p.more.no_subtotals = true;
                p.more.no_total_col = true;
                p.more.hidden = vec![(0, "부산".into())];
            }
            let listed = |l: &[&str]| PivotOrder::Listed(l.iter().map(|t| t.to_string()).collect());
            match name {
                "역순" => p.more.orders = vec![(0, PivotOrder::Descending), (3, PivotOrder::Ascending), (1, listed(&["사과", "배"]))],
                "직접" => p.more.orders = vec![(0, listed(&["서울", "(비어 있음)", "부산"]))],
                "금액순" => {
                    p.more.orders = vec![(0, PivotOrder::Value { falling: true, measure: 0 }), (1, PivotOrder::Value { falling: false, measure: 0 })];
                }
                _ => {}
            }
            wb.create_pivot(name, p).unwrap();
        }
        let first = |wb: &Workbook, sheet: &str| (3..=5).map(|r| wb.value_a1(sheet, &format!("A{r}")).display()).collect::<Vec<_>>();
        assert_eq!((first(&wb, "역순")[0].as_str(), wb.value_a1("역순", "B2").display().as_str()), ("서울", "사과"));
        let labels = |s: &str| wb.to_csv(s).lines().map(|l| l.split(',').next().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(labels("금액순")[3..], ["서울", "배", "사과", "부산", "사과", "(비어 있음)", "배", "총합계"]);
        assert_eq!(wb.to_csv("직접").lines().skip(1).map(|l| l.split(',').next().unwrap()).collect::<Vec<_>>(), ["서울", "(비어 있음)", "부산", "총합계"]);
        wb.set("하나", at("H1"), "=GETPIVOTDATA(\"매출\",$A$1,\"지역\",\"서울\",\"제품\",\"배\")").unwrap();
        wb.recalc();
        assert_eq!(wb.value_a1("하나", "H1").display(), "50");
        let (bytes, rep) = export(&wb, &ExportOptions::default()).unwrap();
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let (mut back, rep) = import(&bytes, &ImportOptions::default()).unwrap();
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        assert_eq!(back.value_a1("하나", "H1").display(), "50");
        back.set("원본", at("E3"), "51").unwrap();
        wb.set("원본", at("E3"), "51").unwrap();
        for (name, _) in shapes {
            let of = |wb: &Workbook| {
                let mut p = pivots(wb.sheet(name).unwrap()).remove(0);
                p.name.clear();
                p
            };
            assert_eq!(of(&back), of(&wb), "{name}");
            back.refresh_pivot(name, 0).unwrap();
            wb.refresh_pivot(name, 0).unwrap();
            assert_eq!(back.to_csv(name), wb.to_csv(name), "{name}");
        }
        assert_eq!(back.value_a1("하나", "H1").display(), "51");
    }

    #[test]
    fn a_pivot_and_a_chart_over_named_columns_round_trip() {
        use aegis_core::pivot::{pivots, PivotOp, PivotTable};
        use aegis_core::present::{Area, Chart, ChartKind};
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        let mut wb = Workbook::new();
        crate::csv::import(&mut wb, "Sheet1", "지역,매출\n부산,5\n서울,7\n".as_bytes(), &Default::default()).unwrap();
        let name = wb.sheets()[0].name.clone();
        let p = PivotTable {
            name: String::new(),
            source_sheet: name.clone(),
            source: Area::new(at("A1"), at("B2")),
            names_as_titles: true,
            output: Area::cell(at("A1")),
            group_col: 0,
            value_col: 1,
            op: PivotOp::Sum,
            caption: String::new(),
            more: Default::default(),
        };
        wb.create_pivot("Pivot", p.clone()).unwrap();
        wb.sheet_mut(&name).unwrap().look.charts.push(Chart::new(ChartKind::Column, Area::new(at("A1"), at("B2")), at("D1")));
        let plotted = |wb: &Workbook| {
            let sh = wb.sheet(&name).unwrap();
            let d = sh.chart_data(&sh.look.charts[0]);
            (d.categories.join(","), d.series)
        };
        let (bytes, rep) = export(&wb, &ExportOptions::default()).unwrap();
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        // Excel reads the titles from the row they were written to
        let parts = crate::zip::unpack(&bytes, &Default::default()).unwrap();
        let part = |n: &str| String::from_utf8(crate::zip::find(&parts, n).unwrap().data.clone()).unwrap();
        let cache = parts.iter().find(|e| e.name.contains("pivotCacheDefinition") && e.name.ends_with(".xml")).unwrap().name.clone();
        assert!(part(&cache).contains(r#"ref="A1:B3""#) && part(&cache).contains(r#"name="매출""#), "{}", part(&cache));
        let chart = part("xl/charts/chart1.xml");
        assert!(chart.contains("$B$1:$B$1</c:f>") || chart.contains("$B$1</c:f>"), "{chart}");
        assert!(chart.contains("$B$2:$B$3"), "{chart}");

        let (mut back, _) = import(&bytes, &ImportOptions::default()).unwrap();
        let q = pivots(back.sheet("Pivot").unwrap());
        assert_eq!((q[0].names_as_titles, q[0].source), (true, Area::new(at("A1"), at("B2"))));
        assert_eq!(plotted(&back), plotted(&wb));
        assert_eq!(plotted(&back).1[0], ("매출".to_string(), vec![Some(5.0), Some(7.0)]));
        back.refresh_pivot("Pivot", 0).unwrap();
        assert_eq!(back.value_a1("Pivot", "B4").display(), "12");

        // 2.2 wrote such a pivot with its first record as the titles
        let mut old = wb.clone();
        old.delete_sheet("Pivot").unwrap();
        old.create_pivot("Pivot", PivotTable { names_as_titles: false, ..p }).unwrap();
        assert_eq!(old.value_a1("Pivot", "B1").display(), "합계: 5");
        let (bytes, _) = export(&old, &ExportOptions::default()).unwrap();
        let (mut back, rep) = import(&bytes, &ImportOptions::default()).unwrap();
        assert!(rep.warnings.iter().any(|w| w.contains("첫 데이터 행")), "{:?}", rep.warnings);
        back.refresh_pivot("Pivot", 0).unwrap();
        assert_eq!((back.value_a1("Pivot", "B1").display(), back.value_a1("Pivot", "B4").display()), ("합계: 매출".into(), "12".into()));

        // without the names as a row Excel has no titles to read: only the results are written
        let (_, rep) = export(&wb, &ExportOptions { header_row_for_named_columns: false, ..Default::default() }).unwrap();
        assert!(rep.warnings.iter().any(|w| w.contains("written as values")), "{:?}", rep.warnings);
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

    #[test]
    fn hidden_sheets_protection_and_page_setup_round_trip() {
        use aegis_core::page::SheetState;
        use aegis_core::present::Area;
        let at = |s: &str| CellCoord::from_a1(s).unwrap();
        let attrs = |list: &[(&str, &str)]| list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        let mut wb = Workbook::new();
        for name in ["Rates", "Macro", "Report 1"] {
            wb.add_sheet(name).unwrap();
            wb.set_a1(name, "A1", "1").unwrap();
        }
        wb.sheet_mut("Rates").unwrap().look.page.state = SheetState::Hidden;
        wb.sheet_mut("Macro").unwrap().look.page.state = SheetState::VeryHidden;
        let look = &mut wb.sheet_mut("Report 1").unwrap().look;
        look.page.set_part("sheetProtection", attrs(&[("sheet", "1"), ("objects", "1"), ("password", "CC1A")]));
        look.page.set_part("pageSetup", attrs(&[("paperSize", "9"), ("orientation", "landscape"), ("fitToHeight", "0")]));
        look.page.set_part("headerFooter", attrs(&[("oddFooter", "&P / &N <원>")]));
        look.page.print_areas = vec![Area::new(at("A1"), at("F40")), Area::new(at("H1"), at("I9"))];
        look.page.title_rows = Some((0, 1));
        look.page.title_cols = Some((0, 0));
        look.page.row_breaks.insert(20);
        look.styles.set(at("B2"), CellStyle { unlocked: true, ..Default::default() });
        look.styles.set(at("B3"), CellStyle { hide_formula: true, ..Default::default() });
        wb.recalc();
        let before = wb.sheet("Report 1").unwrap().look.clone();
        assert!(before.page.protected() && before.page.landscape());

        let (bytes, _) = export(&wb, &ExportOptions::default()).unwrap();
        let (back, _) = import(&bytes, &ImportOptions::default()).unwrap();
        let state = |n: &str| back.sheet(n).unwrap().look.page.state;
        assert_eq!((state("Rates"), state("Macro"), state("Report 1")), (SheetState::Hidden, SheetState::VeryHidden, SheetState::Visible));
        let after = &back.sheet("Report 1").unwrap().look;
        assert_eq!(after.page.print_areas, before.page.print_areas);
        assert_eq!((after.page.title_rows, after.page.title_cols), (before.page.title_rows, before.page.title_cols));
        assert_eq!(after.page.row_breaks, before.page.row_breaks);
        for part in ["sheetProtection", "pageSetup", "headerFooter"] {
            let sorted = |p: &aegis_core::page::Page| {
                let mut v = p.parts[part].clone();
                v.sort();
                v
            };
            assert_eq!(sorted(&after.page), sorted(&before.page), "{part}");
        }
        assert!(after.styles.get(at("B2")).is_some_and(|s| s.unlocked) && after.styles.get(at("B3")).is_some_and(|s| s.hide_formula));

        // the workbook file keeps them as well, and a file always has one sheet to look at
        let mut keys = aegis_security::keystore::KeyStore::default();
        let bytes = crate::aegis::to_bytes(&back, &keys, crate::aegis::Version::V3).unwrap();
        let (again, _) = crate::aegis::load_bytes(&bytes, &mut keys).unwrap();
        assert_eq!(again.sheet("Report 1").unwrap().look.page, after.page);
        let mut all = back.clone();
        let names: Vec<String> = all.sheets().iter().map(|s| s.name.clone()).collect();
        names.iter().for_each(|n| all.sheet_mut(n).unwrap().look.page.state = SheetState::Hidden);
        let (back, _) = import(&export(&all, &ExportOptions::default()).unwrap().0, &ImportOptions::default()).unwrap();
        assert!(back.sheets().iter().any(|s| !s.look.page.hidden()));
    }

    #[test]
    fn charts_rules_notes_pivots_and_vba_round_trip() {
        use aegis_core::pivot::{PivotOp, PivotTable};
        use aegis_core::present::{Area, CondKind, CondRule};
        let at = |s: &str| CellCoord::from_a1(s).unwrap();
        let mut wb = aegis_core::samples::demo_workbook();
        wb.add_sheet("Data").unwrap();
        for (a, t) in [("A1", "Region"), ("B1", "Amount"), ("A2", "N"), ("B2", "10"), ("A3", "S"), ("B3", "5"), ("A4", "N"), ("B4", "7")] {
            wb.set_a1("Data", a, t).unwrap();
        }
        let p = PivotTable {
            name: String::new(),
            source_sheet: "Data".into(),
            source: Area::new(at("A1"), at("B4")),
            names_as_titles: false,
            output: Area::cell(at("A1")),
            group_col: 0,
            value_col: 1,
            op: PivotOp::Sum,
            caption: String::new(),
            more: Default::default(),
        };
        wb.create_pivot("Pivot", p).unwrap();
        let sales = wb.sheet_mut("Sales").unwrap();
        sales.look.notes.insert(at("B2"), "check <Busan> & co".into());
        sales.extras.push(("code_name".into(), "\"Sheet1\"".into()));
        let lg = wb.sheet_mut("Logistics").unwrap();
        let mut rule = CondRule::highlight(Area::new(at("D1"), at("D3")), "", CellStyle { italic: true, ..Default::default() });
        rule.kind = CondKind::Formula;
        rule.criterion = "=D1>C1".into();
        lg.look.cond_rules.push(rule);
        wb.extras.push(("vba_project".into(), "\"d0cf11e0\"".into()));
        wb.extras.push(("code_name".into(), "\"ThisWorkbook\"".into()));
        wb.recalc();

        assert!(export(&wb, &ExportOptions::default()).is_err(), "a VBA project needs .xlsm");
        let (bytes, rep) = export(&wb, &ExportOptions { macro_enabled: true, ..Default::default() }).unwrap();
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let (back, rep) = import(&bytes, &ImportOptions::default()).unwrap();
        assert!(rep.warnings.iter().all(|w| !w.contains("not supported")), "{:?}", rep.warnings);

        let s = back.sheet("Sales").unwrap();
        assert_eq!(s.column(0).unwrap().name, "OrderCode", "column names come back from the header row");
        assert_eq!(back.value_a1("Sales", "A1").display(), "00101");
        assert_eq!(back.input("Sales", at("E1")), Some("=C1*D1"));
        assert_eq!(s.look.notes.get(&at("B2")).map(String::as_str), Some("check <Busan> & co"));
        assert_eq!(extra_str(&s.extras, "code_name").as_deref(), Some("Sheet1"));

        let d = back.sheet("대시보드").unwrap();
        let (c0, c1) = (&wb.sheet("대시보드").unwrap().look.charts[0], &d.look.charts[0]);
        assert_eq!((c1.kind, &c1.title, c1.data, c1.anchor, c1.labels, c1.legend), (c0.kind, &c0.title, c0.data, c0.anchor, c0.labels, c0.legend));
        assert_eq!((c1.width, c1.height), (c0.width, c0.height));
        let crit: Vec<&str> = d.look.cond_rules.iter().map(|r| r.criterion.as_str()).collect();
        assert_eq!(crit, [">=2500000", "<200000"]);
        assert_eq!(d.look.cond_rules[0].style.fill_color, Some(0xDCFCE7));
        let lg = back.sheet("Logistics").unwrap();
        assert_eq!(lg.look.cond_rules.last().map(|r| (r.kind, r.criterion.trim_start_matches('='))), Some((CondKind::Formula, "D1>C1")));

        let piv = aegis_core::pivot::pivots(back.sheet("Pivot").unwrap());
        assert_eq!(piv.len(), 1);
        assert_eq!((piv[0].source_sheet.as_str(), piv[0].source, piv[0].group_col, piv[0].value_col), ("Data", Area::new(at("A1"), at("B4")), 0, 1));
        assert_eq!(back.value_a1("Pivot", "B2").display(), "17");
        assert_eq!(extra_str(&back.extras, "vba_project").as_deref(), Some("d0cf11e0"));
        assert_eq!(extra_str(&back.extras, "code_name").as_deref(), Some("ThisWorkbook"));
    }

    #[test]
    fn widths_picked_series_and_foreign_functions_are_exported() {
        use aegis_core::present::{Area, ChartKind};
        let at = |s: &str| CellCoord::from_a1(s).unwrap();
        let mut wb = Workbook::with_registry(aegis_stem_fns::registry_with_stem());
        for (a, t) in [
            ("A1", "월"),
            ("B1", "매출"),
            ("C1", "원가"),
            ("D1", "주민번호"),
            ("A2", "1월"),
            ("B2", "10"),
            ("C2", "4"),
            ("D2", "77"),
            ("A3", "2월"),
            ("B3", "20"),
            ("C3", "9"),
            ("D3", "88"),
        ] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.add_sheet("요약").unwrap();
        wb.set_a1("요약", "A1", "=SUM(Sheet1!B2:B3)").unwrap();
        wb.recalc();
        let sh = wb.sheet_mut("Sheet1").unwrap();
        sh.column_mut(1).width_px = 200;
        sh.column_mut(3).encrypted = true;
        let mut ch = Chart::new(ChartKind::Column, Area::new(at("A1"), at("D3")), at("C1"));
        ch.sheet = "Sheet1".into();
        ch.skip = vec![2];
        wb.sheet_mut("요약").unwrap().look.charts.push(ch.clone());
        let part = |bytes: &[u8], n: &str| {
            let parts = crate::zip::unpack(bytes, &Default::default()).unwrap();
            String::from_utf8(crate::zip::find(&parts, n).unwrap().data.clone()).unwrap()
        };
        let (bytes, rep) = export(&wb, &ExportOptions::default()).unwrap();
        assert_eq!(rep.foreign_formulas, 0);
        assert!(part(&bytes, "xl/workbook.xml").contains("fullCalcOnLoad"));
        let sheet = part(&bytes, "xl/worksheets/sheet1.xml");
        assert!(sheet.contains(r#"<sheetFormatPr baseColWidth="10" defaultColWidth="15" defaultRowHeight="15"/><cols><col min="1" max="1" width="15.00" customWidth="1"/><col min="2" max="2" width="27.86""#), "{sheet}");
        let chart = part(&bytes, "xl/charts/chart1.xml");
        assert!(chart.contains("<c:v>20</c:v>") && !chart.contains("88") && !chart.contains("$C$"), "{chart}");
        let (back, _) = import(&bytes, &ImportOptions::default()).unwrap();
        assert_eq!(back.sheet("Sheet1").unwrap().columns.iter().map(|c| c.width_px).take(3).collect::<Vec<_>>(), [110, 200, 110]);
        let c = &back.sheet("요약").unwrap().look.charts[0];
        assert_eq!((c.sheet.as_str(), c.data, &c.skip), ("Sheet1", ch.data, &ch.skip));

        // a function Excel does not have: its value is not thrown away when the file is opened
        wb.set_a1("요약", "A2", "=CONVERT_UNIT(1,\"km\",\"m\")").unwrap();
        wb.set_a1("요약", "A3", "=MDETERM({4,7;2,6})").unwrap();
        wb.recalc();
        let (bytes, rep) = export(&wb, &ExportOptions::default()).unwrap();
        assert_eq!(rep.foreign_formulas, 1);
        let book = part(&bytes, "xl/workbook.xml");
        assert!(!book.contains("fullCalcOnLoad") && book.contains("<fileVersion appName=\"xl\""), "{book}");
        let (bytes, rep) = export(&wb, &ExportOptions { package_formulas: PackageFormulaExport::ValuesWithNotes, ..Default::default() }).unwrap();
        assert_eq!(rep.foreign_formulas, 0);
        assert!(part(&bytes, "xl/workbook.xml").contains("fullCalcOnLoad"));
        assert!(!part(&bytes, "xl/worksheets/sheet2.xml").contains("CONVERT_UNIT"));
    }

    /// `excel_names.txt` holds the functions of Excel 2016 that this app has, as Excel writes them.
    #[test]
    fn function_names_are_written_as_excel_writes_them() {
        let names = include_str!("../tests/data/excel_names.txt").lines().filter(|l| !l.starts_with('#'));
        let mut n = 0;
        for name in names {
            let plain = name.trim_start_matches("_xlfn.");
            assert_eq!(formula_to_ooxml(&format!("={plain}(A1)")), format!("{name}(A1)"));
            assert_eq!(formula_from_ooxml(&format!("{name}(A1)")), format!("{plain}(A1)"));
            n += 1;
        }
        assert!(n > 390, "{n}");
    }

    #[test]
    fn package_formulas_export_as_values_with_notes_or_hidden_sheet() {
        let mut wb = Workbook::with_registry(aegis_stem_fns::registry_with_stem());
        // Excel has MDETERM as well, so this one stays a formula
        wb.set_a1("Sheet1", "C1", "=MDETERM({4,7;2,6})").unwrap();
        wb.set_a1("Sheet1", "A1", "=SUM(DESCRIBE({4;7;2;6}))*0+10").unwrap();
        wb.set_a1("Sheet1", "B1", "=A1*2").unwrap();
        wb.recalc();

        let (bytes_notes, _) = export(&wb, &ExportOptions { package_formulas: PackageFormulaExport::ValuesWithNotes, ..Default::default() }).unwrap();
        let (back_notes, _) = import(&bytes_notes, &ImportOptions::default()).unwrap();
        // A1 exported as static value 10 (no formula that Excel would fail with #NAME?), formula kept in note; B1 keeps Excel formula
        assert_eq!(back_notes.value_a1("Sheet1", "A1").display(), "10");
        assert_eq!(back_notes.input("Sheet1", CellCoord::from_a1("A1").unwrap()), Some("10"));
        assert!(back_notes.sheet("Sheet1").unwrap().look.notes.get(&CellCoord::from_a1("A1").unwrap()).is_some_and(|n| n.contains("=SUM(DESCRIBE(")));
        assert_eq!(back_notes.input("Sheet1", CellCoord::from_a1("C1").unwrap()), Some("=MDETERM({4,7;2,6})"));
        assert_eq!(back_notes.input("Sheet1", CellCoord::from_a1("B1").unwrap()), Some("=A1*2"));

        let (bytes_sheet, _) = export(&wb, &ExportOptions { package_formulas: PackageFormulaExport::ValuesWithHiddenSheet, ..Default::default() }).unwrap();
        let (back_sheet, _) = import(&bytes_sheet, &ImportOptions::default()).unwrap();
        assert_eq!(back_sheet.value_a1("Sheet1", "A1").display(), "10");
        assert_eq!(back_sheet.input("Sheet1", CellCoord::from_a1("A1").unwrap()), Some("10"));
        assert!(back_sheet.sheet("_AegisFormulas").is_some());
        assert_eq!(back_sheet.value_a1("_AegisFormulas", "D2").display(), "=SUM(DESCRIBE({4;7;2;6}))*0+10");

        // Re-exporting a workbook that already contains `_AegisFormulas` must not duplicate the sheet
        let mut wb_dup = wb.clone();
        wb_dup.add_sheet("_AegisFormulas").unwrap();
        let (bytes_dup, _) = export(&wb_dup, &ExportOptions { package_formulas: PackageFormulaExport::ValuesWithHiddenSheet, ..Default::default() }).unwrap();
        let (back_dup, _) = import(&bytes_dup, &ImportOptions::default()).unwrap();
        let count = back_dup.sheets().iter().filter(|s| s.name == "_AegisFormulas").count();
        assert_eq!(count, 1, "expected exactly 1 _AegisFormulas sheet");
    }
}
