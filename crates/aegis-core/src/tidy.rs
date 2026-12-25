//! Report-to-table normalization (ported from the C++ tidy engine, same heuristics and output).
//!
//! A human-formatted report (title banners, multi-row merged headers, wide month columns,
//! subtotal rows) is analysed and turned, without touching it, into three layers:
//! the raw sheet (marked read-only), `_Tidy_<Sheet>` (one record per row, or per row and period
//! when unpivoted, with `_src_row` provenance) and `_Digest_<Sheet>` (row counts and an exact
//! Decimal128 reconciliation of the data against the report's own subtotal rows).

use crate::json::Json;
use crate::value::{input_text, CellCoord, StrongType, Value};
use crate::workbook::{ColumnSchema, Sheet, Workbook};
use crate::{Decimal128, IsoDate, Unit};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// Serializable recipe: the same layout next month is normalized with one call.
#[derive(Clone, Debug, PartialEq)]
pub struct TidyRecipe {
    pub header_start_row: u64,
    pub header_row_count: u32,
    pub data_start_row: u64,
    pub unmerge_and_fill_down: bool,
    pub drop_subtotal_rows: bool,
    pub unpivot: bool,
    pub id_cols: Vec<u32>,
    pub value_cols: Vec<u32>,
    pub var_name: String,
    pub val_name: String,
    pub column_names: Vec<String>,
}

impl Default for TidyRecipe {
    fn default() -> Self {
        TidyRecipe {
            header_start_row: 0,
            header_row_count: 1,
            data_start_row: 1,
            unmerge_and_fill_down: true,
            drop_subtotal_rows: true,
            unpivot: false,
            id_cols: Vec::new(),
            value_cols: Vec::new(),
            var_name: "Period".into(),
            val_name: "Value".into(),
            column_names: Vec::new(),
        }
    }
}

fn jstr(s: &str) -> String {
    Json::str(s).dump()
}

impl TidyRecipe {
    /// The C++ layout, byte for byte.
    pub fn to_json(&self) -> String {
        let nums = |v: &[u32]| v.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
        format!(
            "{{\n  \"version\": 1,\n  \"header_start_row\": {},\n  \"header_row_count\": {},\n  \"data_start_row\": {},\n  \"unmerge_and_fill_down\": {},\n  \"drop_subtotal_rows\": {},\n  \"unpivot\": {},\n  \"var_name\": {},\n  \"val_name\": {},\n  \"id_cols\": [{}],\n  \"value_cols\": [{}],\n  \"column_names\": [{}]\n}}\n",
            self.header_start_row,
            self.header_row_count,
            self.data_start_row,
            self.unmerge_and_fill_down,
            self.drop_subtotal_rows,
            self.unpivot,
            jstr(&self.var_name),
            jstr(&self.val_name),
            nums(&self.id_cols),
            nums(&self.value_cols),
            self.column_names.iter().map(|n| jstr(n)).collect::<Vec<_>>().join(", ")
        )
    }

    pub fn from_json(text: &str) -> Result<TidyRecipe, String> {
        let j = Json::parse(text).map_err(|e| format!("Malformed TidyRecipe JSON: {e}"))?;
        let obj = j.as_obj().ok_or("TidyRecipe JSON must start with '{'")?;
        let mut r = TidyRecipe::default();
        for (k, v) in obj {
            let int = |name: &str| v.as_i64().filter(|x| *x >= 0).ok_or(format!("Invalid {name}"));
            let boolean = |name: &str| v.as_bool().ok_or(format!("Invalid {name}"));
            let string = |name: &str| v.as_str().map(str::to_string).ok_or(format!("Invalid {name}"));
            let cols = |name: &str| -> Result<Vec<u32>, String> {
                v.as_arr()
                    .ok_or(format!("Invalid {name}"))?
                    .iter()
                    .map(|x| x.as_i64().and_then(|n| u32::try_from(n).ok()).ok_or(format!("Invalid {name}")))
                    .collect()
            };
            match k.as_str() {
                "header_start_row" => r.header_start_row = int(k)? as u64,
                "header_row_count" => {
                    r.header_row_count = v.as_i64().filter(|x| (0..=10).contains(x)).ok_or("Invalid header_row_count")? as u32;
                }
                "data_start_row" => r.data_start_row = int(k)? as u64,
                "unmerge_and_fill_down" => r.unmerge_and_fill_down = boolean(k)?,
                "drop_subtotal_rows" => r.drop_subtotal_rows = boolean(k)?,
                "unpivot" => r.unpivot = boolean(k)?,
                "var_name" => r.var_name = string(k)?,
                "val_name" => r.val_name = string(k)?,
                "id_cols" => r.id_cols = cols(k)?,
                "value_cols" => r.value_cols = cols(k)?,
                "column_names" => {
                    r.column_names = v
                        .as_arr()
                        .ok_or("Invalid column_names")?
                        .iter()
                        .map(|x| x.as_str().map(str::to_string).ok_or("Invalid column_names"))
                        .collect::<Result<_, _>>()?;
                }
                _ => {}
            }
        }
        Ok(r)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SubtotalRow {
    /// 1-based row number in the report
    pub source_row: u64,
    pub label: String,
    pub is_grand_total: bool,
    pub col_totals: BTreeMap<u32, Decimal128>,
    pub row_sum: Decimal128,
}

#[derive(Clone, Debug, Default)]
pub struct TidyAnalysis {
    pub source_sheet: String,
    pub recipe: TidyRecipe,
    pub skipped_title_rows: Vec<u64>,
    pub subtotal_rows: Vec<SubtotalRow>,
    pub wide_periods: bool,
    pub period_cols: Vec<u32>,
    pub excluded_total_cols: Vec<u32>,
    pub estimated_tidy_rows: u64,
}

#[derive(Clone, Debug, Default)]
pub struct TidyResult {
    pub raw_sheet: String,
    pub tidy_sheet: String,
    pub digest_sheet: String,
    pub source_data_rows: u64,
    pub subtotal_rows_excluded: u64,
    pub tidy_rows_written: u64,
    pub tidy_grand_total: Decimal128,
    pub raw_subtotal_grand_total: Option<Decimal128>,
    /// every reconciled column equals its subtotal total
    pub totals_match_exact: bool,
    pub mismatched_columns: Vec<u32>,
    /// columns with numbers that are neither in the table nor totals across (their names)
    pub left_out_columns: Vec<String>,
    /// totals and averages across the periods, left out because every period would repeat them
    pub derived_columns: Vec<String>,
    pub recipe: TidyRecipe,
}

pub fn tidy_sheet_name(raw: &str) -> String {
    format!("_Tidy_{raw}")
}

pub fn digest_sheet_name(raw: &str) -> String {
    format!("_Digest_{raw}")
}

/// Sheet layers (stored as the C++ `layer_link`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetLayer {
    Standard = 0,
    RawSnapshot = 1,
    Tidy = 2,
    Digest = 3,
}

impl SheetLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            SheetLayer::Standard => "Standard",
            SheetLayer::RawSnapshot => "RawSnapshot",
            SheetLayer::Tidy => "Tidy",
            SheetLayer::Digest => "Digest",
        }
    }
}

/// A sheet's layer, the raw sheet it derives from and whether it is read-only (from its
/// `layer_link`; a sheet without one is a Standard sheet).
pub fn sheet_layer(sh: &Sheet) -> (SheetLayer, String, bool) {
    let Some(j) = sh.extras.iter().find(|(k, _)| k == "layer_link").and_then(|(_, v)| Json::parse(v).ok()) else {
        return (SheetLayer::Standard, String::new(), false);
    };
    let layer = match j.get("layer").and_then(Json::as_i64) {
        Some(1) => SheetLayer::RawSnapshot,
        Some(2) => SheetLayer::Tidy,
        Some(3) => SheetLayer::Digest,
        _ => SheetLayer::Standard,
    };
    (layer, j.str_of("source").unwrap_or("").to_string(), j.get("read_only").and_then(Json::as_bool).unwrap_or(false))
}

const MONTHS: [&str; 23] = [
    "JAN",
    "FEB",
    "MAR",
    "APR",
    "MAY",
    "JUN",
    "JUL",
    "AUG",
    "SEP",
    "OCT",
    "NOV",
    "DEC",
    "JANUARY",
    "FEBRUARY",
    "MARCH",
    "APRIL",
    "JUNE",
    "JULY",
    "AUGUST",
    "SEPTEMBER",
    "OCTOBER",
    "NOVEMBER",
    "DECEMBER",
];

/// The year a header names: `2026`, `2026년`, `매출_2026`.
fn year_of_header(header: &str) -> Option<i32> {
    let last = header.rsplit('_').next()?.trim();
    let digits = last.strip_suffix("년도").or_else(|| last.strip_suffix('년')).unwrap_or(last).trim_end();
    let year: i32 = digits.parse().ok().filter(|_| digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()))?;
    (1900..=2100).contains(&year).then_some(year)
}

/// Column headers naming a period: `2026`, `2026년`, `2026-01`, `2026-01-31`, `Q1`, `2026-Q1`, `2026Q1`, `M1`,
/// `Jan`, `1월`, `2026년 1월`, `1분기`, and flattened `상위_하위` headers ending in one.
pub fn is_period_header(header: &str) -> bool {
    let sv = header.trim();
    if sv.is_empty() {
        return false;
    }
    if let Some(us) = sv.rfind('_') {
        if us + 1 < sv.len() && is_period_header(&sv[us + 1..]) {
            return true;
        }
    }
    if year_of_header(sv).is_some() {
        return true;
    }
    let b = sv.as_bytes();
    let d = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    if b.len() == 7 && d(0) && d(1) && d(2) && d(3) && matches!(b[4], b'-' | b'/' | b'.') && d(5) && d(6) {
        let mm = (b[5] - b'0') * 10 + (b[6] - b'0');
        return (1..=12).contains(&mm);
    }
    if IsoDate::parse(sv).is_some() {
        return true;
    }
    let up = sv.to_ascii_uppercase();
    let u = up.as_bytes();
    let q = |i: usize| u.get(i).is_some_and(|c| (b'1'..=b'4').contains(c));
    if (u.len() == 2 && u[0] == b'Q' && q(1))
        || (u.len() == 7 && d(0) && d(1) && d(2) && d(3) && matches!(u[4], b'-' | b' ') && u[5] == b'Q' && q(6))
        || (u.len() == 6 && d(0) && d(1) && d(2) && d(3) && u[4] == b'Q' && q(5))
    {
        return true;
    }
    if (u.len() == 2 || u.len() == 3) && u[0] == b'M' && d(1) && (u.len() == 2 || d(2)) {
        let m = if u.len() == 2 { u[1] - b'0' } else { (u[1] - b'0') * 10 + (u[2] - b'0') };
        if (1..=12).contains(&m) {
            return true;
        }
    }
    if MONTHS.contains(&up.as_str()) {
        return true;
    }
    if let Some(pre) = sv.strip_suffix('월').filter(|_| sv.len() >= 4) {
        let mut pre = pre.trim();
        if let Some(sp) = pre.rfind(' ') {
            pre = pre[sp + 1..].trim();
        }
        let p = pre.as_bytes();
        if p.len() == 1 && (b'1'..=b'9').contains(&p[0]) {
            return true;
        }
        if p.len() == 2 && p[0].is_ascii_digit() && p[1].is_ascii_digit() && (1..=12).contains(&((p[0] - b'0') * 10 + (p[1] - b'0'))) {
            return true;
        }
    }
    b.len() == 7 && (b'1'..=b'4').contains(&b[0]) && &sv[1..] == "분기"
}

/// What the title of a column beside the periods says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Derived {
    /// `합계`, `Total`, `매출_합계`: a total of the row. Kept, it would be repeated for every period.
    Total,
    /// `누계`, `평균`, `증감`: worked out from the periods, or a figure of its own such as
    /// `감가상각누계` and `전년평균`. The numbers tell (`Report::worked_out`).
    Perhaps,
    No,
}

fn derived_header(name: &str) -> Derived {
    let parts = [name, name.rsplit('_').next().unwrap_or(name)].map(|p| p.trim().to_ascii_lowercase());
    if parts.iter().any(|p| contains_subtotal_keyword(p) || p == "계") {
        return Derived::Total;
    }
    let endings = ["누계", "누적", "평균", "증감", "증감액", "증감률", "증감율", "증가율", "성장률", "차이", "대비"];
    let words =
        ["average", "avg", "avg.", "mean", "ytd", "cumulative", "change", "% change", "difference", "diff", "diff.", "variance", "growth", "yoy", "mom", "qoq"];
    let perhaps = |p: &String| endings.iter().any(|k| p.ends_with(k)) || words.contains(&p.as_str());
    if parts.iter().any(perhaps) {
        Derived::Perhaps
    } else {
        Derived::No
    }
}

fn contains_subtotal_keyword(text: &str) -> bool {
    let low = text.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    for kw in ["total", "subtotal", "sub-total", "grand total", "sum"] {
        if low == kw
            || low.starts_with(&format!("{kw} "))
            || low.starts_with(&format!("{kw}:"))
            || (low.len() > kw.len() + 1 && low.ends_with(&format!(" {kw}")))
        {
            return true;
        }
    }
    ["합계", "소계", "총계", "총합"].iter().any(|k| text.contains(k))
}

fn is_grand_total_keyword(text: &str) -> bool {
    let low = text.trim().to_ascii_lowercase();
    low == "total" || low == "grand total" || text.contains("총계") || text.contains("총합") || (text.contains("합계") && !text.contains("소계"))
}

fn to_dec(v: &Value) -> Decimal128 {
    v.as_decimal().unwrap_or_default()
}

/// Read-only view of a report sheet with merged ranges virtually unmerged.
struct Report<'a> {
    sh: &'a Sheet,
    merges: Vec<(CellCoord, CellCoord)>,
    ncols: u32,
    nrows: u64,
}

impl<'a> Report<'a> {
    fn new(sh: &'a Sheet) -> Report<'a> {
        let merges = sh.look.merges.iter().map(|m| (m.start(), m.end())).collect();
        let (rows, cols) = sh.used_size();
        let blob_rows = sh.blobs.keys().map(|a| a.row + 1).max().unwrap_or(0);
        let blob_cols = sh.blobs.keys().map(|a| a.col + 1).max().unwrap_or(0);
        let ncols = cols.max(blob_cols).max(sh.columns.len() as u32 * u32::from(rows > 0));
        Report { sh, merges, ncols, nrows: rows.max(blob_rows) }
    }

    fn merge_at(&self, at: CellCoord) -> Option<&(CellCoord, CellCoord)> {
        self.merges.iter().find(|(a, b)| a.row <= at.row && at.row <= b.row && a.col <= at.col && at.col <= b.col)
    }

    /// (value, encrypted)
    fn cell(&self, r: u64, c: u32) -> (Value, bool) {
        let at = self.merge_at(CellCoord::new(r, c)).map_or(CellCoord::new(r, c), |m| m.0);
        if self.sh.is_encrypted_cell(at) {
            return (Value::text("****"), true);
        }
        (self.sh.value(at), false)
    }

    fn text(&self, r: u64, c: u32) -> String {
        let (v, enc) = self.cell(r, c);
        if enc {
            "****".into()
        } else {
            v.raw_string()
        }
    }

    fn blank(&self, r: u64) -> bool {
        (0..self.ncols).all(|c| {
            let at = CellCoord::new(r, c);
            self.sh.blob(at).is_none() && self.sh.cell(at).is_none_or(|cell| cell.formula.is_none() && cell.value.is_empty() && !cell.input.starts_with('='))
        })
    }

    fn distinct(&self, r: u64) -> usize {
        (0..self.ncols).map(|c| self.text(r, c).trim().to_string()).filter(|t| !t.is_empty()).collect::<BTreeSet<_>>().len()
    }

    /// Years under a first column without a title of its own: the lower row of a two-row header.
    fn names_years(&self, r: u64) -> bool {
        let years: Vec<Option<i32>> =
            (0..self.ncols).filter(|&c| self.sh.value(CellCoord::new(r, c)).is_numeric()).map(|c| year_of_header(&self.text(r, c))).collect();
        self.sh.value(CellCoord::new(r, 0)).is_empty()
            && years.iter().all(Option::is_some)
            && years.windows(2).any(|w| matches!(w, [Some(a), Some(b)] if (a - b).abs() == 1))
            && r + 1 < self.nrows
            && !self.sh.value(CellCoord::new(r + 1, 0)).is_empty()
    }

    fn looks_like_data(&self, r: u64) -> bool {
        if r > 0 && self.names_years(r) {
            return false;
        }
        let (mut num, mut non_empty, mut periods) = (0, 0, 0);
        for c in 0..self.ncols {
            let (v, _) = self.cell(r, c);
            match &v {
                Value::Empty => continue,
                v if v.is_numeric() => num += 1,
                Value::Text(t) if is_period_header(t) => periods += 1,
                _ => {}
            }
            non_empty += 1;
        }
        non_empty > 0 && periods < 3 && num > 0 && num as f64 / non_empty as f64 >= 0.30
    }

    fn horizontal_merge(&self, r: u64) -> bool {
        self.merges.iter().any(|(a, b)| a.row <= r && r <= b.row && b.col > a.col)
    }

    /// Row `upper` names groups of the columns that row `lower` names, without merged cells:
    /// `부서 | 매출 |  | 비용 | ` over ` | 국내 | 수출 | 국내 | 수출`.
    fn groups_over(&self, upper: u64, lower: u64) -> bool {
        let (mut open, mut single, mut group) = (0, 0, false);
        for c in 0..self.ncols {
            let (up, low) = (self.text(upper, c), self.text(lower, c));
            match (up.trim().is_empty(), low.trim().is_empty()) {
                (true, true) => return false,
                (false, true) => (single, group) = (single + 1, false),
                (false, false) => group = true,
                (true, false) if !group => return false,
                (true, false) => open += 1,
            }
        }
        open > 0 && single > 0 && lower + 1 < self.nrows && self.looks_like_data(lower + 1)
    }

    /// True when the numbers of column `c` are the sum, the average or the change of the periods in
    /// `cols`, as rounded in the report, in at least four rows of five.
    fn worked_out(&self, c: u32, cols: &[u32], rows: std::ops::Range<u64>) -> bool {
        const WAYS: usize = 8;
        let (mut found, mut seen) = ([0u32; WAYS], 0u32);
        for r in rows {
            let (v, _) = self.cell(r, c);
            let periods: Vec<f64> = cols.iter().filter_map(|&p| self.cell(r, p).0.as_f64()).collect();
            let (Some(x), [first, .., last]) = (v.as_f64().filter(|_| v.is_numeric()), &periods[..]) else { continue };
            let before = periods[periods.len() - 2];
            let sum: f64 = periods.iter().sum();
            let ways: [f64; WAYS] = [
                sum,
                sum / periods.len() as f64,
                last - before,
                last - first,
                last / before - 1.0,
                (last / before - 1.0) * 100.0,
                last / first - 1.0,
                (last / first - 1.0) * 100.0,
            ];
            let places = v.raw_string().split_once('.').map_or(0, |(_, f)| f.len().min(15)) as i32;
            seen += 1;
            for (n, w) in found.iter_mut().zip(ways) {
                *n += u32::from((x - w).abs() <= 0.5 * 10f64.powi(-places) + 1e-9 * w.abs());
            }
        }
        seen > 0 && found.iter().any(|n| n * 5 >= seen * 4)
    }

    fn sum_formula(&self, r: u64, cols: &[u32]) -> bool {
        cols.iter().any(|&c| {
            self.sh.cell(CellCoord::new(r, c)).is_some_and(|cell| {
                let up = cell.input.to_ascii_uppercase();
                up.starts_with('=') && (up.contains("SUM(") || up.contains("SUBTOTAL("))
            })
        })
    }
}

/// Finds the table inside a report and proposes a recipe.
pub fn analyze(wb: &Workbook, sheet: &str) -> Result<TidyAnalysis, String> {
    let sh = wb.sheet(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?;
    let rep = Report::new(sh);
    let (ncols, nrows) = (rep.ncols, rep.nrows);
    if ncols == 0 || nrows == 0 {
        return Err("Sheet is empty".into());
    }
    let mut out = TidyAnalysis { source_sheet: sh.name.clone(), ..Default::default() };

    // a CSV file leaves its titles in the names of the columns: then every row is data (one with a
    // banner on top does not name all of them)
    let named = sh.titled_by_names(0, 0, ncols - 1) && !sh.looks_like_titles(0, 0, ncols - 1) && (0..ncols).all(|c| sh.has_title(c));

    // 1. skip blank, banner and key-value metadata rows above the table
    let max_scan = if named { 0 } else { nrows.min(20) };
    let max_distinct = (0..max_scan).map(|r| rep.distinct(r)).max().unwrap_or(0);
    let mut hdr_start = 0;
    for r in 0..max_scan {
        if rep.blank(r) {
            out.skipped_title_rows.push(r);
            hdr_start = r + 1;
            continue;
        }
        let distinct = rep.distinct(r);
        if distinct <= 1 && max_distinct >= 3 {
            out.skipped_title_rows.push(r);
            hdr_start = r + 1;
            continue;
        }
        if distinct == 2 && max_distinct >= 4 && !rep.horizontal_merge(r) {
            let first = rep.text(r, 0);
            if first.contains(':') || first.contains("작성") || first.contains("단위") || first.to_ascii_lowercase().contains("report") {
                out.skipped_title_rows.push(r);
                hdr_start = r + 1;
                continue;
            }
        }
        break;
    }
    if hdr_start >= nrows {
        hdr_start = 0;
    }

    // 2. header depth (1..3 rows)
    let mut hdr_count = u32::from(!named);
    while !named && hdr_count < 3 && hdr_start + (hdr_count as u64) < nrows {
        let next = hdr_start + hdr_count as u64;
        if rep.blank(next) || rep.looks_like_data(next) {
            break;
        }
        let periods = (0..ncols).filter(|&c| is_period_header(&rep.text(next, c))).count();
        if rep.horizontal_merge(next - 1) || periods >= 3 || rep.horizontal_merge(next) || rep.groups_over(next - 1, next) {
            hdr_count += 1;
        } else {
            break;
        }
    }

    // 3. flatten multi-row headers into upper_lower names
    let mut recipe =
        TidyRecipe { header_start_row: hdr_start, header_row_count: hdr_count, data_start_row: hdr_start + hdr_count as u64, ..Default::default() };
    let mut freq: HashMap<String, u32> = HashMap::new();
    let mut is_period = Vec::with_capacity(ncols as usize);
    // the group each header row is in: a group's name stands over its first column only when the
    // cells are not merged
    let mut groups: Vec<String> = vec![String::new(); hdr_count as usize];
    for c in 0..ncols {
        let mut parts: Vec<String> = Vec::new();
        for h in 0..hdr_count as u64 {
            let mut t = rep.text(hdr_start + h, c).trim().to_string();
            let named_below = (h + 1..hdr_count as u64).any(|k| !rep.text(hdr_start + k, c).trim().is_empty());
            let group = &mut groups[h as usize];
            if !t.is_empty() {
                *group = if named_below { t.clone() } else { String::new() };
            } else if named_below {
                t = group.clone();
            } else {
                group.clear();
            }
            if !t.is_empty() && parts.last() != Some(&t) {
                parts.push(t);
            }
        }
        let mut name = parts.join("_");
        if name.is_empty() {
            name = sh.column(c).map(|s| s.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Col{}", c + 1));
        }
        is_period.push(is_period_header(&name));
        let cnt = freq.entry(name.clone()).or_insert(0);
        if *cnt > 0 {
            name = format!("{name}_{}", *cnt + 1);
        }
        *cnt += 1;
        recipe.column_names.push(name);
    }

    // 4. three or more period columns side by side, or two following years -> unpivot every period
    // column (each group of a two-row header has its own run of them)
    let runs = is_period.split(|p| !p).map(<[bool]>::len).max().unwrap_or(0);
    let years: Vec<Option<i32>> = recipe.column_names.iter().map(|n| year_of_header(n)).collect();
    let two_years = years.windows(2).any(|w| matches!(w, [Some(a), Some(b)] if (a - b).abs() == 1));
    let first_period = is_period.iter().position(|p| *p).unwrap_or(0) as u32;
    if runs >= 3 || two_years {
        out.wide_periods = true;
        recipe.unpivot = true;
        let group = |c: usize| recipe.column_names[c].rsplit_once('_').map(|(g, _)| g);
        let periods: Vec<u32> = (0..ncols).filter(|&c| is_period[c as usize]).collect();
        let is_derived = |c: u32| match derived_header(&recipe.column_names[c as usize]) {
            Derived::Total => true,
            Derived::No => false,
            Derived::Perhaps => {
                // `매출_평균` is about the periods of `매출`
                let own: Vec<u32> = periods.iter().copied().filter(|&p| group(c as usize).is_some() && group(p as usize) == group(c as usize)).collect();
                rep.worked_out(c, if own.is_empty() { &periods } else { &own }, recipe.data_start_row..nrows)
            }
        };
        let derived: Vec<bool> = (0..ncols).map(|c| c > first_period && !is_period[c as usize] && is_derived(c)).collect();
        for c in 0..ncols {
            if is_period[c as usize] {
                out.period_cols.push(c);
                recipe.value_cols.push(c);
            } else if derived[c as usize] {
                out.excluded_total_cols.push(c);
            } else {
                recipe.id_cols.push(c);
            }
        }
    } else {
        recipe.id_cols = (0..ncols).collect();
    }

    // 5. subtotal / total rows with exact totals for reconciliation
    let sum_cols = if recipe.unpivot { recipe.value_cols.clone() } else { recipe.id_cols.clone() };
    let labels = if recipe.unpivot { first_period } else { ncols };
    let label_limit = ncols.min(labels.max(2));
    let mut clean = 0u64;
    for r in recipe.data_start_row..nrows {
        if rep.blank(r) {
            continue;
        }
        let mut is_sub = rep.sum_formula(r, &sum_cols);
        let mut label = String::new();
        for c in 0..label_limit {
            let t = rep.text(r, c);
            if contains_subtotal_keyword(&t) {
                is_sub = true;
                label = t;
                break;
            }
        }
        if !is_sub {
            clean += 1;
            continue;
        }
        let label = if label.is_empty() { "Subtotal/SUM row".to_string() } else { label };
        let mut sr = SubtotalRow { source_row: r + 1, is_grand_total: is_grand_total_keyword(&label), label, ..Default::default() };
        for &c in &sum_cols {
            let (v, enc) = rep.cell(r, c);
            if !enc && v.is_numeric() {
                let d = to_dec(&v);
                sr.col_totals.insert(c, d);
                if let Some(s) = sr.row_sum.checked_add(&d) {
                    sr.row_sum = s;
                }
            }
        }
        out.subtotal_rows.push(sr);
    }
    out.estimated_tidy_rows = if recipe.unpivot { clean * recipe.value_cols.len() as u64 } else { clean };
    out.recipe = recipe;
    Ok(out)
}

fn layer_json(layer: SheetLayer, source: &str, read_only: bool) -> String {
    Json::Obj(vec![("layer".into(), Json::Int(layer as i64)), ("source".into(), Json::str(source)), ("read_only".into(), Json::Bool(read_only))]).dump()
}

fn set_extra(sh: &mut Sheet, key: &str, raw: String) {
    match sh.extras.iter_mut().find(|(k, _)| k == key) {
        Some(e) => e.1 = raw,
        None => sh.extras.push((key.into(), raw)),
    }
}

fn col(name: &str, ty: StrongType, unit: Option<Unit>, width: u32, idx: u32) -> ColumnSchema {
    ColumnSchema { name: name.into(), ty, unit, width_px: width, ..ColumnSchema::new(idx) }
}

impl Workbook {
    /// Clears a sheet's cells and sets its columns (formatting stays), creating it if needed.
    fn reset_sheet(&mut self, name: &str, cols: Vec<ColumnSchema>) -> Result<usize, String> {
        let si = match self.sheet_index(name) {
            Some(i) => i,
            None => self.add_sheet(name)?,
        };
        let sh = &mut self.sheets[si];
        sh.cells.clear();
        sh.ghosts.clear();
        sh.blobs.clear();
        sh.columns = cols;
        self.dirty = true;
        Ok(si)
    }

    /// Applies a recipe: `_Tidy_<Sheet>` and `_Digest_<Sheet>` are (re)built; the report itself
    /// is only marked as a read-only raw snapshot.
    pub fn tidy_apply(&mut self, sheet: &str, recipe: &TidyRecipe) -> Result<TidyResult, String> {
        let ana = analyze(self, sheet)?;
        let sh = self.sheet(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?;
        let rep = Report::new(sh);
        let (ncols, nrows) = (rep.ncols, rep.nrows);
        let raw_name = sh.name.clone();
        let (tname, dname) = (tidy_sheet_name(&raw_name), digest_sheet_name(&raw_name));
        let subtotal: BTreeSet<u64> = ana.subtotal_rows.iter().map(|s| s.source_row - 1).collect();
        let mut res =
            TidyResult { raw_sheet: raw_name.clone(), tidy_sheet: tname.clone(), digest_sheet: dname.clone(), recipe: recipe.clone(), ..Default::default() };
        let title = |c: u32| {
            recipe
                .column_names
                .get(c as usize)
                .filter(|n| !n.is_empty())
                .cloned()
                .or_else(|| sh.column(c).map(|s| s.name.clone()).filter(|n| !n.is_empty()))
                .unwrap_or_else(|| format!("Col{}", c + 1))
        };

        // a unit shared by every value column
        let mut common: Option<Option<Unit>> = None;
        for &c in recipe.value_cols.iter().filter(|&&c| c < ncols) {
            let u = sh.column(c).and_then(|s| s.unit.clone());
            common = Some(match common {
                None => u,
                Some(prev) if prev == u => prev,
                Some(_) => None,
            });
        }
        let common = common.flatten();
        let unit_ref = common.clone().map(Arc::new);

        let mut tidy_cols = vec![col("_src_row", StrongType::Int64, None, 88, 0)];
        for &c in recipe.id_cols.iter().filter(|&&c| c < ncols) {
            let enc = sh.is_encrypted(c);
            let unit = if enc { None } else { sh.column(c).and_then(|s| s.unit.clone()) };
            tidy_cols.push(col(&title(c), if enc { StrongType::String } else { StrongType::Any }, unit, 110, tidy_cols.len() as u32));
        }
        if recipe.unpivot {
            let var = if recipe.var_name.is_empty() { "Period" } else { recipe.var_name.as_str() };
            let val = if recipe.val_name.is_empty() { "Value" } else { recipe.val_name.as_str() };
            tidy_cols.push(col(var, StrongType::String, None, 120, tidy_cols.len() as u32));
            tidy_cols.push(col(val, StrongType::Decimal128, common.clone(), 132, tidy_cols.len() as u32));
        }

        // fill-down restores hierarchical labels only: leading id columns up to the first mostly
        // numeric one (an empty amount must never be invented)
        let mut fill_ok = vec![false; recipe.id_cols.len()];
        {
            let (mut numeric, mut non_empty) = (vec![0u64; recipe.id_cols.len()], vec![0u64; recipe.id_cols.len()]);
            for r in recipe.data_start_row..nrows {
                if subtotal.contains(&r) || rep.blank(r) {
                    continue;
                }
                for (i, &c) in recipe.id_cols.iter().enumerate().filter(|(_, &c)| c < ncols) {
                    let (v, enc) = rep.cell(r, c);
                    if enc || v.is_empty() {
                        continue;
                    }
                    non_empty[i] += 1;
                    if v.is_numeric() {
                        numeric[i] += 1;
                    }
                }
            }
            for i in 0..recipe.id_cols.len() {
                if non_empty[i] > 0 && numeric[i] * 2 >= non_empty[i] {
                    break;
                }
                fill_ok[i] = true;
            }
        }

        let mut data_sums: BTreeMap<u32, Decimal128> = BTreeMap::new();
        let mut overflow = false;
        let mut add_measure = |r: u64, c: u32, v: &Value, overflow: &mut bool| {
            if !v.is_numeric() || rep.merge_at(CellCoord::new(r, c)).is_some_and(|m| m.0 != CellCoord::new(r, c)) {
                return;
            }
            let e = data_sums.entry(c).or_default();
            match e.checked_add(&to_dec(v)) {
                Some(s) => *e = s,
                None => *overflow = true,
            }
        };
        struct Extracted {
            src_row: u64,
            ids: Vec<Value>,
            periods: Vec<(String, Value)>,
        }
        // the number of a merged block is written once: an amount must not count twice
        let anchor = |r: u64, c: u32| rep.merge_at(CellCoord::new(r, c)).is_none_or(|m| m.0 == CellCoord::new(r, c));
        let totalled: BTreeSet<u32> = ana.subtotal_rows.iter().flat_map(|s| s.col_totals.keys().copied()).collect();
        let mut extracted = Vec::new();
        let mut last = vec![Value::Empty; recipe.id_cols.len()];
        for r in recipe.data_start_row..nrows {
            if rep.blank(r) {
                continue;
            }
            if recipe.drop_subtotal_rows && subtotal.contains(&r) {
                res.subtotal_rows_excluded += 1;
                continue;
            }
            res.source_data_rows += 1;
            let mut er = Extracted { src_row: r + 1, ids: Vec::new(), periods: Vec::new() };
            for (i, &c) in recipe.id_cols.iter().enumerate() {
                if c >= ncols {
                    er.ids.push(Value::Empty);
                    continue;
                }
                let (mut v, enc) = rep.cell(r, c);
                if !enc && !recipe.unpivot {
                    add_measure(r, c, &v, &mut overflow);
                }
                let amount = !recipe.unpivot && if totalled.is_empty() { i > 0 } else { totalled.contains(&c) };
                if enc {
                    v = Value::text("****");
                } else if amount && v.is_numeric() && !anchor(r, c) {
                    v = Value::Empty;
                } else if v.is_empty() && recipe.unmerge_and_fill_down && fill_ok[i] && !last[i].is_empty() {
                    v = last[i].clone();
                } else if !v.is_empty() {
                    last[i] = v.clone();
                }
                er.ids.push(v);
            }
            if recipe.unpivot {
                for &vc in recipe.value_cols.iter().filter(|&&c| c < ncols) {
                    let (mut v, enc) = rep.cell(r, vc);
                    if v.is_empty() || (v.is_numeric() && !anchor(r, vc)) {
                        continue;
                    }
                    if !enc {
                        add_measure(r, vc, &v, &mut overflow);
                    }
                    if v.is_numeric() && !enc {
                        v = Value::Decimal(to_dec(&v), None).with_unit(unit_ref.clone());
                    }
                    er.periods.push((title(vc), v));
                }
            }
            extracted.push(er);
        }

        // reconcile column by column: the grand-total row when there is one, else the subtotals
        let mut reference: BTreeMap<u32, Decimal128> = BTreeMap::new();
        if let Some(g) = ana.subtotal_rows.iter().rev().find(|s| s.is_grand_total) {
            reference = g.col_totals.clone();
        } else {
            for sr in &ana.subtotal_rows {
                for (c, d) in &sr.col_totals {
                    let e = reference.entry(*c).or_default();
                    match e.checked_add(d) {
                        Some(s) => *e = s,
                        None => overflow = true,
                    }
                }
            }
        }
        let mut total = Decimal128::default();
        if reference.is_empty() {
            for d in data_sums.values() {
                match total.checked_add(d) {
                    Some(s) => total = s,
                    None => overflow = true,
                }
            }
            res.totals_match_exact = true;
        } else {
            let mut ref_total = Decimal128::default();
            let mut all = true;
            for (c, d) in &reference {
                let got = data_sums.get(c).copied().unwrap_or_default();
                match (total.checked_add(&got), ref_total.checked_add(d)) {
                    (Some(a), Some(b)) => {
                        total = a;
                        ref_total = b;
                    }
                    _ => overflow = true,
                }
                if got != *d {
                    all = false;
                    res.mismatched_columns.push(*c);
                }
            }
            res.raw_subtotal_grand_total = Some(ref_total);
            res.totals_match_exact = all;
        }
        res.tidy_grand_total = total;
        // nothing may go missing unsaid: columns with numbers that the table does not have
        for c in
            (0..ncols).filter(|c| !recipe.id_cols.contains(c) && !(recipe.unpivot && recipe.value_cols.contains(c)) && !ana.excluded_total_cols.contains(c))
        {
            let numbers = (recipe.data_start_row..nrows).any(|r| {
                let (v, enc) = rep.cell(r, c);
                enc || v.is_numeric()
            });
            if numbers {
                res.left_out_columns.push(title(c));
            }
        }
        let kept = |c: &u32| recipe.id_cols.contains(c) || (recipe.unpivot && recipe.value_cols.contains(c));
        res.derived_columns = ana.excluded_total_cols.iter().filter(|c| !kept(c)).map(|&c| title(c)).collect();
        if overflow || !res.left_out_columns.is_empty() {
            res.totals_match_exact = false;
        }
        let mismatch_note = res.mismatched_columns.iter().map(|&c| title(c)).chain(res.left_out_columns.iter().cloned()).collect::<Vec<_>>().join(", ");

        // _Tidy_: row 0 repeats the header names, then one record per row (or row x period)
        let ti = self.reset_sheet(&tname, tidy_cols)?;
        let tsh = &mut self.sheets[ti];
        let width = tsh.columns.len();
        let names: Vec<String> = tsh.columns.iter().map(|c| c.name.clone()).collect();
        let put = |sh: &mut Sheet, r: u64, c: usize, v: Value| {
            if !v.is_empty() {
                sh.put_value(CellCoord::new(r, c as u32), input_text(&v), v);
            }
        };
        for (c, n) in names.iter().enumerate() {
            put(tsh, 0, c, Value::text(n.as_str()));
        }
        let mut out_row = 1u64;
        for er in &extracted {
            let lines: Vec<Option<&(String, Value)>> = if recipe.unpivot { er.periods.iter().map(Some).collect() } else { vec![None] };
            for line in lines {
                put(tsh, out_row, 0, Value::int(er.src_row as i64));
                for (i, v) in er.ids.iter().enumerate().take(width.saturating_sub(1)) {
                    put(tsh, out_row, i + 1, v.clone());
                }
                if let Some((label, v)) = line {
                    let var_col = er.ids.len() + 1;
                    if var_col + 1 < width {
                        put(tsh, out_row, var_col, Value::text(label.as_str()));
                        put(tsh, out_row, var_col + 1, v.clone());
                    }
                }
                out_row += 1;
            }
        }
        tsh.frozen_rows = 1;
        set_extra(tsh, "layer_link", layer_json(SheetLayer::Tidy, &raw_name, false));
        res.tidy_rows_written = out_row - 1;

        // _Digest_: provenance and the exact reconciliation
        let di = self.reset_sheet(
            &dname,
            vec![col("Metric", StrongType::String, None, 220, 0), col("Value", StrongType::Any, None, 320, 1), col("Notes", StrongType::String, None, 280, 2)],
        )?;
        let dsh = &mut self.sheets[di];
        let dec = |d: Decimal128| Value::Decimal(d, None).with_unit(unit_ref.clone());
        let mut lines: Vec<(&str, Value, String)> = vec![
            ("Metric", Value::text("Value"), "Notes".into()),
            ("Layer Architecture", Value::text("3-Layer Non-Destructive"), format!("{raw_name} -> {tname} -> {dname}")),
            ("Raw Sheet (Read-Only)", Value::text(raw_name.as_str()), "Original layout preserved intact".into()),
            ("Tidy Sheet", Value::text(tname.as_str()), "Includes _src_row provenance".into()),
            ("Source Data Rows", Value::int(res.source_data_rows as i64), "Excluding title/header/subtotal rows".into()),
            ("Subtotal Rows Separated", Value::int(res.subtotal_rows_excluded as i64), "Kept for reconciliation".into()),
            ("Tidy Rows Generated", Value::int(res.tidy_rows_written as i64), if recipe.unpivot { "Unpivoted (Wide -> Long)" } else { "Normalized" }.into()),
            ("Tidy Grand Total (Decimal128)", dec(res.tidy_grand_total), "Exact fixed-scale sum".into()),
        ];
        if let Some(raw_total) = res.raw_subtotal_grand_total {
            let ok = res.totals_match_exact;
            lines.push(("Original Subtotal Total", dec(raw_total), if ok { "EXACT MATCH (error = 0)" } else { "DIFF DETECTED" }.into()));
            let delta = res.tidy_grand_total.checked_sub(&raw_total).unwrap_or_default();
            lines.push(("Reconciliation Error", dec(delta), if ok { "PASS".into() } else { format!("CHECK: {mismatch_note}") }));
        }
        if !res.left_out_columns.is_empty() {
            lines.push(("Columns Left Out", Value::text(res.left_out_columns.join(", ")), "Not in the tidy table: check the recipe".into()));
        }
        if !res.derived_columns.is_empty() {
            lines.push(("Derived Columns Skipped", Value::text(res.derived_columns.join(", ")), "Totals/averages across the periods".into()));
        }
        lines.push(("Tidy Recipe JSON", Value::text(recipe.to_json()), "Reusable for next month's report".into()));
        for (r, (k, v, note)) in lines.into_iter().enumerate() {
            put(dsh, r as u64, 0, Value::text(k));
            put(dsh, r as u64, 1, v);
            if !note.is_empty() {
                put(dsh, r as u64, 2, Value::text(note));
            }
        }
        dsh.frozen_rows = 1;
        set_extra(dsh, "layer_link", layer_json(SheetLayer::Digest, &raw_name, false));
        if let Some(raw) = self.sheet_mut(&raw_name) {
            set_extra(raw, "layer_link", layer_json(SheetLayer::RawSnapshot, &raw_name, true));
        }
        self.recalc();
        Ok(res)
    }

    /// Analyze and apply the suggested recipe.
    pub fn tidy_auto(&mut self, sheet: &str) -> Result<TidyResult, String> {
        let recipe = analyze(self, sheet)?.recipe;
        self.tidy_apply(sheet, &recipe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_headers() {
        for h in [
            "2026-01",
            "2026/12",
            "2026-01-31",
            "Q3",
            "2026-Q1",
            "2026Q4",
            "M1",
            "m12",
            "Jan",
            "september",
            "1월",
            "12월",
            "2026년 3월",
            "2분기",
            "매출_2026-01",
            "2024",
            "2024년",
            "매출_2025년도",
        ] {
            assert!(is_period_header(h), "{h}");
        }
        for h in ["2026-13", "Q5", "M13", "13월", "5분기", "Region", "Total", "", "1234", "2024명", "02024", "20245"] {
            assert!(!is_period_header(h), "{h}");
        }
    }

    #[test]
    fn report_is_unpivoted_and_reconciled() {
        let mut wb = Workbook::new();
        let rows: [&[&str]; 7] = [
            &["2026 Sales Report"],
            &[],
            &["Region", "Store", "Jan", "Feb", "Mar", "Total"],
            &["East", "A", "10.5", "20", "30", "=SUM(C4:E4)"],
            &["", "B", "1", "2", "3", "=SUM(C5:E5)"],
            &["West", "C", "5", "5", "5", "=SUM(C6:E6)"],
            &["Total", "", "=SUM(C4:C6)", "=SUM(D4:D6)", "=SUM(E4:E6)", "=SUM(F4:F6)"],
        ];
        for (r, row) in rows.iter().enumerate() {
            for (c, t) in row.iter().enumerate() {
                if !t.is_empty() {
                    wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
                }
            }
        }
        wb.recalc();
        let ana = analyze(&wb, "Sheet1").unwrap();
        assert_eq!(ana.skipped_title_rows, vec![0, 1]);
        assert_eq!((ana.recipe.header_start_row, ana.recipe.data_start_row), (2, 3));
        assert_eq!((ana.recipe.id_cols.clone(), ana.recipe.value_cols.clone(), ana.excluded_total_cols.clone()), (vec![0, 1], vec![2, 3, 4], vec![5]));
        assert_eq!(ana.subtotal_rows.len(), 1);
        assert_eq!(ana.estimated_tidy_rows, 9);
        let back = TidyRecipe::from_json(&ana.recipe.to_json()).unwrap();
        assert_eq!(back, ana.recipe);

        let res = wb.tidy_auto("Sheet1").unwrap();
        assert_eq!((res.source_data_rows, res.subtotal_rows_excluded, res.tidy_rows_written), (3, 1, 9));
        assert!(res.totals_match_exact, "{:?}", res.mismatched_columns);
        assert_eq!(res.tidy_grand_total.to_string(), "81.5");
        assert_eq!(wb.value_a1("_Tidy_Sheet1", "B5").display(), "East", "fill-down of the region label");
        assert_eq!(wb.value_a1("_Tidy_Sheet1", "D2").display(), "Jan");
        assert_eq!(wb.value_a1("_Tidy_Sheet1", "E2").display(), "10.5");
        assert_eq!(wb.value_a1("_Digest_Sheet1", "C9").display(), "EXACT MATCH (error = 0)");
        assert!(wb.sheet("Sheet1").unwrap().extras.iter().any(|(k, v)| k == "layer_link" && v.contains("\"read_only\":true")));
    }

    /// `부서 | 매출 1~3월 | 비용 1~3월` with a total row; the groups' cells merged or not.
    fn grouped(merged: bool) -> Workbook {
        let mut wb = Workbook::new();
        let rows: [&[&str]; 7] = [
            &["보고서"],
            &[],
            &["부서", "매출", "", "", "", "비용", "", "", "비고"],
            &["", "1월", "2월", "3월", "합계", "1월", "2월", "3월", ""],
            &["1팀", "10", "20", "30", "60", "1", "2", "3", "신규"],
            &["2팀", "40", "50", "60", "150", "4", "5", "6", ""],
            &["합계", "50", "70", "90", "210", "5", "7", "9", ""],
        ];
        for (r, row) in rows.iter().enumerate() {
            for (c, t) in row.iter().enumerate().filter(|(_, t)| !t.is_empty()) {
                wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
            }
        }
        if merged {
            let look = &mut wb.sheet_mut("Sheet1").unwrap().look;
            for (a, b) in [("A3", "A4"), ("B3", "E3"), ("F3", "H3"), ("A1", "I1")] {
                look.merge(crate::present::Area::new(CellCoord::from_a1(a).unwrap(), CellCoord::from_a1(b).unwrap())).unwrap();
            }
        }
        wb.recalc();
        wb
    }

    #[test]
    fn every_group_of_a_two_row_header_is_kept() {
        for merged in [true, false] {
            let mut wb = grouped(merged);
            let ana = analyze(&wb, "Sheet1").unwrap();
            assert_eq!((ana.recipe.header_start_row, ana.recipe.header_row_count), (2, 2));
            assert_eq!(
                (ana.recipe.value_cols.clone(), ana.recipe.id_cols.clone(), ana.excluded_total_cols.clone()),
                (vec![1, 2, 3, 5, 6, 7], vec![0, 8], vec![4])
            );
            let res = wb.tidy_auto("Sheet1").unwrap();
            assert_eq!((res.tidy_rows_written, res.tidy_grand_total.to_string(), res.totals_match_exact), (12, "231".into(), true));
            let labels: Vec<String> = (2..=7).map(|r| wb.value_a1("_Tidy_Sheet1", &format!("D{r}")).display()).collect();
            assert_eq!(labels, ["매출_1월", "매출_2월", "매출_3월", "비용_1월", "비용_2월", "비용_3월"]);
            assert_eq!(wb.value_a1("_Tidy_Sheet1", "C2").display(), "신규", "a column after the periods stays");

            // a recipe that misses columns never passes as complete
            let short = TidyRecipe { value_cols: vec![1, 2, 3], ..ana.recipe.clone() };
            let res = wb.tidy_apply("Sheet1", &short).unwrap();
            assert!(!res.totals_match_exact);
            assert_eq!(res.left_out_columns, ["비용_1월", "비용_2월", "비용_3월"]);
        }
    }

    #[test]
    fn years_are_periods_and_averages_are_left_out() {
        let sheet = |rows: &[&str]| {
            let mut wb = Workbook::new();
            for (r, row) in rows.iter().enumerate() {
                for (c, t) in row.split('|').enumerate().filter(|(_, t)| !t.is_empty()) {
                    wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
                }
            }
            wb.recalc();
            let ana = analyze(&wb, "Sheet1").unwrap();
            let res = wb.tidy_auto("Sheet1").unwrap();
            assert!(res.totals_match_exact, "{rows:?}");
            assert_eq!(res.derived_columns.len(), ana.excluded_total_cols.len());
            (ana.recipe.value_cols.clone(), ana.excluded_total_cols.clone(), res.tidy_rows_written, res.tidy_grand_total.to_string())
        };
        assert_eq!(sheet(&["구분|2024|2025", "매출|100|120", "원가|70|90"]), (vec![1, 2], vec![], 4, "380".into()));
        assert_eq!(sheet(&["구분|2024년|2025년|누계|평균", "매출|100|120|220|110", "원가|70|90|160|80"]), (vec![1, 2], vec![3, 4], 4, "380".into()));
        let two = sheet(&["구분|매출|||비용||", "|2023|2024|2025|2023|2024|2025", "1팀|1|2|3|4|5|6", "2팀|1|1|1|1|1|1"]);
        assert_eq!(two, (vec![1, 2, 3, 4, 5, 6], vec![], 12, "27".into()));
        // a column after the periods that is not worked out from them stays, and so does one before
        assert_eq!(sheet(&["팀|평균|1월|2월|3월|평균단가", "가|9|1|2|3|7", "나|9|1|2|3|7"]), (vec![2, 3, 4], vec![], 6, "12".into()));
        // figures of their own under such a name stay; changes from year to year go
        let kept = sheet(&["자산|2024|2025|감가상각누계|전년평균|증감|증감률", "건물|100|120|900|77|20|20.0", "차량|70|90|310|81|20|28.6"]);
        assert_eq!(kept, (vec![1, 2], vec![5, 6], 4, "380".into()));
        let growth = sheet(&["팀|2024|2025|성장률|증감", "가|100|120|0.2|7", "나|50|40|-0.2|9"]);
        assert_eq!(growth, (vec![1, 2], vec![3], 4, "310".into()));
        // figures that happen to be years are data
        let (cols, _, rows, _) = sheet(&["팀|입사|퇴사", "가|2019|2020", "나|2021|2022"]);
        assert_eq!((cols, rows), (vec![], 2));
    }

    #[test]
    fn groups_without_periods_get_their_names_too() {
        let mut wb = Workbook::new();
        let rows: [&[&str]; 4] =
            [&["부서", "국내", "", "수출", ""], &["", "예산", "실적", "예산", "실적"], &["1팀", "1", "2", "3", "4"], &["2팀", "5", "6", "7", "8"]];
        for (r, row) in rows.iter().enumerate() {
            for (c, t) in row.iter().enumerate().filter(|(_, t)| !t.is_empty()) {
                wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
            }
        }
        let recipe = analyze(&wb, "Sheet1").unwrap().recipe;
        assert_eq!(recipe.column_names, ["부서", "국내_예산", "국내_실적", "수출_예산", "수출_실적"]);
        assert_eq!((recipe.data_start_row, recipe.unpivot), (2, false));
    }

    #[test]
    fn a_merged_amount_is_written_once() {
        let mut wb = Workbook::new();
        let rows: [&[&str]; 4] = [&["부서", "이름", "금액"], &["영업", "가", "100"], &["", "나", ""], &["합계", "", "100"]];
        for (r, row) in rows.iter().enumerate() {
            for (c, t) in row.iter().enumerate().filter(|(_, t)| !t.is_empty()) {
                wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
            }
        }
        for a in ["A2", "C2"] {
            let at = CellCoord::from_a1(a).unwrap();
            wb.sheet_mut("Sheet1").unwrap().look.merge(crate::present::Area::new(at, CellCoord::new(2, at.col))).unwrap();
        }
        let res = wb.tidy_auto("Sheet1").unwrap();
        assert!(res.totals_match_exact);
        assert_eq!((wb.value_a1("_Tidy_Sheet1", "B3").display(), wb.value_a1("_Tidy_Sheet1", "D3").display()), ("영업".into(), String::new()));
    }

    #[test]
    fn titles_in_the_column_names_leave_every_row_data() {
        let mut wb = Workbook::new();
        for (r, row) in [["서울", "1", "2", "3"], ["부산", "4", "5", "6"]].iter().enumerate() {
            for (c, t) in row.iter().enumerate() {
                wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
            }
        }
        for (c, n) in ["지역", "1월", "2월", "3월"].iter().enumerate() {
            wb.sheet_mut("Sheet1").unwrap().column_mut(c as u32).name = n.to_string();
        }
        let recipe = analyze(&wb, "Sheet1").unwrap().recipe;
        assert_eq!((recipe.header_row_count, recipe.data_start_row, recipe.unpivot), (0, 0, true));
        assert_eq!(TidyRecipe::from_json(&recipe.to_json()).unwrap(), recipe, "the recipe can be kept for next month");
        let res = wb.tidy_auto("Sheet1").unwrap();
        assert_eq!((res.source_data_rows, res.tidy_rows_written, res.tidy_grand_total.to_string()), (2, 6, "21".into()));
        assert_eq!(wb.value_a1("_Tidy_Sheet1", "B2").display(), "서울");
        // a banner above the titles leaves columns without names: that is still looked for
        let sh = wb.sheet_mut("Sheet1").unwrap();
        for c in 1..4 {
            sh.column_mut(c).name = format!("Col{}", c + 1);
        }
        for (c, n) in ["지역", "1월", "2월", "3월"].iter().enumerate() {
            sh.put_value(CellCoord::new(0, c as u32), n.to_string(), Value::text(*n));
        }
        assert_eq!(analyze(&wb, "Sheet1").unwrap().recipe.header_row_count, 1);
    }
}
