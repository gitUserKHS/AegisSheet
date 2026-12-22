//! Scientific profiling of a sheet (ported from the C++ profiler): per-column type mix, missing
//! values, distinct counts, top values, numeric summary (quartiles, mean, standard deviation,
//! skewness, MAD, 16-bin histogram), IQR and modified-Z outliers, duplicate rows and Pearson
//! correlations. Encrypted columns are never read: they get a badge and zero statistics.

use crate::json::Json;
use crate::value::{CellCoord, StrongType, Value};
use crate::workbook::{Sheet, Workbook};
use std::collections::HashMap;
use std::time::Instant;

const MAX_OUTLIER_SAMPLES: usize = 200;
const ROW_CAP: u64 = 200_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TopValue {
    pub value: String,
    pub count: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ColumnProfile {
    pub col: u32,
    pub name: String,
    pub ty: StrongType,
    pub unit: String,
    pub encrypted: bool,
    /// `Encrypted (****)` for encrypted columns
    pub badge: String,
    pub total_rows: u64,
    pub non_empty: u64,
    pub nulls: u64,
    pub missing_pct: f64,
    pub distinct: u64,
    pub distinct_is_approx: bool,
    pub numeric: u64,
    pub strings: u64,
    pub dates: u64,
    pub bools: u64,
    pub errors: u64,
    pub has_numeric_stats: bool,
    pub min: f64,
    pub q1: f64,
    pub median: f64,
    pub q3: f64,
    pub max: f64,
    pub iqr: f64,
    pub mean: f64,
    pub stddev: f64,
    pub skewness: f64,
    /// median absolute deviation
    pub mad: f64,
    pub iqr_lower: f64,
    pub iqr_upper: f64,
    pub iqr_outliers: u64,
    pub mad_outliers: u64,
    /// up to 200 0-based rows
    pub outlier_rows: Vec<u64>,
    pub histogram: [u64; 16],
    pub top_values: Vec<TopValue>,
}

impl ColumnProfile {
    pub fn is_outlier(&self, v: f64) -> bool {
        if self.encrypted || !self.has_numeric_stats {
            return false;
        }
        (self.iqr > 0.0 && (v < self.iqr_lower || v > self.iqr_upper)) || (self.mad > 1e-12 && 0.67448975 * (v - self.median).abs() / self.mad > 3.5)
    }
}

#[derive(Clone, Debug, Default)]
pub struct DuplicateCluster {
    pub key_preview: String,
    pub first_row: u64,
    pub count: u64,
    pub sample_rows: Vec<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Correlation {
    pub col_a: u32,
    pub col_b: u32,
    pub name_a: String,
    pub name_b: String,
    pub r: f64,
    pub n: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SheetProfile {
    pub sheet: String,
    pub rows: u64,
    pub cols: u32,
    pub elapsed_ms: f64,
    pub columns: Vec<ColumnProfile>,
    pub duplicate_rows: u64,
    pub duplicate_clusters: Vec<DuplicateCluster>,
    pub correlations: Vec<Correlation>,
}

#[derive(Clone, Debug)]
pub struct ProfileOptions {
    pub duplicates: bool,
    pub correlations: bool,
    /// key columns for duplicate detection (empty = whole row)
    pub key_cols: Vec<u32>,
    pub max_duplicate_scan_rows: u64,
}

impl Default for ProfileOptions {
    fn default() -> Self {
        ProfileOptions { duplicates: true, correlations: true, key_cols: Vec::new(), max_duplicate_scan_rows: 200_000 }
    }
}

fn quantile(sorted: &[f64], p: f64) -> f64 {
    match sorted.len() {
        0 => 0.0,
        1 => sorted[0],
        n => {
            let idx = p * (n - 1) as f64;
            let lo = idx as usize;
            let hi = (lo + 1).min(n - 1);
            let frac = idx - lo as f64;
            sorted[lo] * (1.0 - frac) + sorted[hi] * frac
        }
    }
}

/// Rows and columns of a sheet as profiled (declared columns plus any used past them).
fn extent(sh: &Sheet) -> (u64, u32) {
    let (rows, cols) = sh.used_size();
    let br = sh.blobs.keys().map(|a| a.row + 1).max().unwrap_or(0);
    let bc = sh.blobs.keys().map(|a| a.col + 1).max().unwrap_or(0);
    (rows.max(br), cols.max(bc).max(sh.columns.len() as u32))
}

fn column_name(sh: &Sheet, c: u32) -> String {
    sh.column(c).map_or_else(|| crate::workbook::ColumnSchema::new(c).name, |s| s.name.clone())
}

/// Profiles one column.
pub fn profile_column(sh: &Sheet, col: u32) -> ColumnProfile {
    let (rows, _) = extent(sh);
    let schema = sh.column(col).cloned().unwrap_or_else(|| crate::workbook::ColumnSchema::new(col));
    let mut p = ColumnProfile {
        col,
        name: schema.name.clone(),
        ty: schema.ty,
        unit: schema.unit.as_ref().map(|u| u.to_string()).unwrap_or_default(),
        total_rows: rows,
        ..Default::default()
    };
    if schema.encrypted {
        p.encrypted = true;
        p.badge = "Encrypted (****)".into();
        return p;
    }
    let stride = if rows > ROW_CAP { rows / ROW_CAP } else { 1 };
    p.distinct_is_approx = stride > 1;
    let mut nums = Vec::new();
    let mut num_rows = Vec::new();
    let mut counts: HashMap<String, u64> = HashMap::new();
    let mut r = 0;
    while r < rows {
        let v = sh.value(CellCoord::new(r, col));
        match &v {
            Value::Empty => {}
            Value::Error(_) => p.errors += 1,
            v if v.is_numeric() => {
                p.numeric += 1;
                if let Some(d) = v.as_f64().filter(|d| d.is_finite()) {
                    nums.push(d);
                    num_rows.push(r);
                }
            }
            Value::Date(d) => {
                p.dates += 1;
                if counts.len() < 50_000 {
                    *counts.entry(d.to_string()).or_default() += 1;
                }
            }
            Value::Bool(b) => {
                p.bools += 1;
                *counts.entry(if *b { "TRUE" } else { "FALSE" }.into()).or_default() += 1;
            }
            Value::Text(t) => {
                p.strings += 1;
                if counts.len() < 50_000 {
                    *counts.entry(t.clone()).or_default() += 1;
                }
            }
            _ => {}
        }
        if !v.is_empty() {
            p.non_empty += 1;
        }
        r += stride;
    }
    let slots = if stride == 1 { rows } else { rows.div_ceil(stride) };
    p.nulls = slots.saturating_sub(p.non_empty);
    p.missing_pct = if slots > 0 { 100.0 * p.nulls as f64 / slots as f64 } else { 0.0 };

    if !nums.is_empty() {
        let n = nums.len() as f64;
        p.has_numeric_stats = true;
        p.min = nums.iter().copied().fold(f64::INFINITY, f64::min);
        p.max = nums.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        p.mean = nums.iter().sum::<f64>() / n;
        let (m2, m3) = nums.iter().fold((0.0, 0.0), |(a, b), v| {
            let d = v - p.mean;
            (a + d * d, b + d * d * d)
        });
        p.stddev = if nums.len() > 1 { (m2 / (n - 1.0)).max(0.0).sqrt() } else { 0.0 };
        let pop = (m2 / n).max(0.0).sqrt();
        p.skewness = if pop > 1e-15 { (m3 / n) / (pop * pop * pop) } else { 0.0 };
        let span = p.max - p.min;
        for v in &nums {
            let b = if span > 0.0 && span.is_finite() { (((v - p.min) * (16.0 / span)) as i64).clamp(0, 15) as usize } else { 0 };
            p.histogram[b] += 1;
        }
        let mut sorted = nums.clone();
        sorted.sort_by(f64::total_cmp);
        p.q1 = quantile(&sorted, 0.25);
        p.median = quantile(&sorted, 0.5);
        p.q3 = quantile(&sorted, 0.75);
        p.iqr = p.q3 - p.q1;
        p.iqr_lower = p.q1 - 1.5 * p.iqr;
        p.iqr_upper = p.q3 + 1.5 * p.iqr;
        // distinct values and the top five from the sorted run lengths
        let mut runs: Vec<(u64, f64)> = Vec::new();
        let mut i = 0;
        while i < sorted.len() {
            let mut j = i + 1;
            while j < sorted.len() && sorted[j] == sorted[i] {
                j += 1;
            }
            runs.push(((j - i) as u64, sorted[i]));
            i = j;
        }
        p.distinct = runs.len() as u64;
        runs.sort_by_key(|a| std::cmp::Reverse(a.0));
        p.top_values = runs.iter().take(5).map(|(c, v)| TopValue { value: crate::value::format_roundtrip(*v), count: *c }).collect();
        let mut dev: Vec<f64> = sorted.iter().map(|v| (v - p.median).abs()).collect();
        let mid = dev.len() / 2;
        dev.select_nth_unstable_by(mid, f64::total_cmp);
        p.mad = dev[mid];
        for (v, row) in nums.iter().zip(&num_rows) {
            let iqr_out = p.iqr > 0.0 && (*v < p.iqr_lower || *v > p.iqr_upper);
            let mad_out = p.mad > 1e-12 && 0.67448975 * (v - p.median).abs() / p.mad > 3.5;
            p.iqr_outliers += iqr_out as u64;
            p.mad_outliers += mad_out as u64;
            if (iqr_out || mad_out) && p.outlier_rows.len() < MAX_OUTLIER_SAMPLES {
                p.outlier_rows.push(*row);
            }
        }
    }
    if !counts.is_empty() {
        p.distinct += counts.len() as u64;
        let mut tv: Vec<TopValue> = counts.into_iter().map(|(value, count)| TopValue { value, count }).collect();
        tv.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
        tv.truncate(5);
        if p.top_values.is_empty() || p.strings >= p.numeric {
            p.top_values = tv;
        }
    }
    p
}

fn pearson(sh: &Sheet, a: u32, b: u32, rows: u64) -> (f64, u64) {
    let stride = if rows > 200_000 { rows / 100_000 } else { 1 };
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    let mut r = 0;
    while r < rows {
        let (va, vb) = (sh.value(CellCoord::new(r, a)), sh.value(CellCoord::new(r, b)));
        if let (Some(x), Some(y)) = (va.as_f64().filter(|_| va.is_numeric()), vb.as_f64().filter(|_| vb.is_numeric())) {
            if x.is_finite() && y.is_finite() {
                xs.push(x);
                ys.push(y);
            }
        }
        r += stride;
    }
    if xs.len() < 2 {
        return (0.0, 0);
    }
    let n = xs.len() as f64;
    let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (x, y) in xs.iter().zip(&ys) {
        let (dx, dy) = (x - mx, y - my);
        sxy += dx * dy;
        sxx += dx * dx;
        syy += dy * dy;
    }
    let den = (sxx * syy).sqrt();
    (if den > 1e-15 { (sxy / den).clamp(-1.0, 1.0) } else { 0.0 }, xs.len() as u64)
}

/// Profiles every column of a sheet, then duplicates and correlations.
pub fn profile_sheet(wb: &Workbook, sheet: &str, opts: &ProfileOptions) -> Result<SheetProfile, String> {
    let t0 = Instant::now();
    let sh = wb.sheet(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?;
    let (rows, cols) = extent(sh);
    let mut rep = SheetProfile { sheet: sh.name.clone(), rows, cols, ..Default::default() };
    let mut numeric_cols = Vec::new();
    for c in 0..cols {
        let cp = profile_column(sh, c);
        if !cp.encrypted && cp.has_numeric_stats && cp.non_empty >= 2 {
            numeric_cols.push(c);
        }
        rep.columns.push(cp);
    }

    if opts.duplicates && rows > 1 && rows <= opts.max_duplicate_scan_rows {
        let scan: Vec<u32> = if opts.key_cols.is_empty() { (0..cols).collect() } else { opts.key_cols.iter().copied().filter(|c| *c < cols).collect() };
        let scan: Vec<u32> = scan.into_iter().filter(|c| !sh.is_encrypted(*c)).collect();
        if !scan.is_empty() {
            let mut order: Vec<String> = Vec::new();
            let mut buckets: HashMap<String, DuplicateCluster> = HashMap::new();
            for r in 0..rows {
                let mut any = false;
                let mut sig = String::new();
                for &c in &scan {
                    let v = sh.value(CellCoord::new(r, c));
                    any |= !v.is_empty();
                    sig.push_str(&v.storage_string());
                    sig.push('\x1f');
                }
                if !any {
                    continue;
                }
                match buckets.get_mut(&sig) {
                    Some(b) => {
                        b.count += 1;
                        rep.duplicate_rows += 1;
                        if b.sample_rows.len() < 10 {
                            b.sample_rows.push(r);
                        }
                    }
                    None => {
                        let preview: String = sig.split('\x1f').next().unwrap_or("").chars().take(40).collect();
                        order.push(sig.clone());
                        buckets.insert(sig, DuplicateCluster { key_preview: preview, first_row: r, count: 1, sample_rows: vec![r] });
                    }
                }
            }
            rep.duplicate_clusters = order.iter().filter_map(|k| buckets.remove(k)).filter(|b| b.count > 1).collect();
            rep.duplicate_clusters.sort_by_key(|a| std::cmp::Reverse(a.count));
            rep.duplicate_clusters.truncate(50);
        }
    }

    if opts.correlations && numeric_cols.len() >= 2 {
        let m = numeric_cols.len().min(24);
        for i in 0..m {
            for j in i + 1..m {
                let (a, b) = (numeric_cols[i], numeric_cols[j]);
                let (r, n) = pearson(sh, a, b, rows);
                if n >= 2 {
                    rep.correlations.push(Correlation { col_a: a, col_b: b, name_a: column_name(sh, a), name_b: column_name(sh, b), r, n });
                }
            }
        }
        rep.correlations.sort_by(|x, y| y.r.abs().total_cmp(&x.r.abs()));
    }
    rep.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok(rep)
}

/// Spreadsheet bloat and slow-formula counts of one sheet (the part of the C++ optimizer report
/// a briefing shows).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BloatSummary {
    /// styled cells outside the used data rectangle, plus explicit default styles
    pub ghost_style_cells: u64,
    /// whole-column references, volatile functions and runs of >= 8 exact VLOOKUPs
    pub bottleneck_formulas: u64,
}

/// `A:A`, `$B:$D` (a column range without row numbers) outside string literals.
pub fn has_whole_column_ref(formula: &str) -> bool {
    let b = formula.as_bytes();
    let mut in_str = false;
    for i in 0..b.len() {
        if b[i] == b'"' {
            in_str = !in_str;
        }
        if in_str || b[i] != b':' {
            continue;
        }
        let mut l = i;
        while l > 0 && b[l - 1].is_ascii_alphabetic() {
            l -= 1;
        }
        let left_ok = l < i && (l == 0 || !(b[l - 1].is_ascii_alphanumeric() || b[l - 1] >= 0x80 || b[l - 1] == b'_' || b[l - 1] == b'.'))
            || (l > 0 && b[l - 1] == b'$' && l < i);
        let mut r = i + 1;
        if r < b.len() && b[r] == b'$' {
            r += 1;
        }
        let start = r;
        while r < b.len() && b[r].is_ascii_alphabetic() {
            r += 1;
        }
        let right_ok = r > start && r - start <= 3 && (r == b.len() || !(b[r].is_ascii_alphanumeric() || b[r] >= 0x80 || b[r] == b'_' || b[r] == b'('));
        if left_ok && right_ok && i - l <= 3 {
            return true;
        }
    }
    false
}

fn is_exact_vlookup(f: &str) -> bool {
    let up = f.to_ascii_uppercase().replace(' ', "");
    up.starts_with("=VLOOKUP(") && (up.ends_with(",FALSE)") || up.ends_with(",0)"))
}

pub fn bloat_summary(sh: &Sheet) -> BloatSummary {
    let mut out = BloatSummary::default();
    let (rows, cols) = sh.used_size();
    let merges: Vec<(CellCoord, CellCoord)> = sh
        .extras
        .iter()
        .find(|(k, _)| k == "merges")
        .and_then(|(_, v)| Json::parse(v).ok())
        .and_then(|j| {
            j.as_arr().map(|a| {
                a.iter()
                    .filter_map(|p| Some((CellCoord::from_a1(p.as_arr()?.first()?.as_str()?)?, CellCoord::from_a1(p.as_arr()?.get(1)?.as_str()?)?)))
                    .collect()
            })
        })
        .unwrap_or_default();
    let in_merge = |at: CellCoord| merges.iter().any(|(a, b)| a.row <= at.row && at.row <= b.row && a.col <= at.col && at.col <= b.col);
    let mut count_style = |at: CellCoord, style: &Json| {
        let empty_style = style.as_obj().is_some_and(|o| o.is_empty());
        if empty_style || (!(at.row < rows && at.col < cols) && sh.cell(at).is_none() && sh.blob(at).is_none() && !in_merge(at)) {
            out.ghost_style_cells += 1;
        }
    };
    let get = |k: &str| sh.extras.iter().find(|(n, _)| n == k).and_then(|(_, v)| Json::parse(v).ok());
    if let Some(Json::Arr(list)) = get("styles") {
        for e in &list {
            if let Some([r, c, st]) = e.as_arr().and_then(|a| <&[Json; 3]>::try_from(a).ok()) {
                if let (Some(r), Some(c)) = (r.as_i64(), c.as_i64()) {
                    count_style(CellCoord::new(r.max(0) as u64, c.clamp(0, 1023) as u32), st);
                }
            }
        }
    }
    if let (Some(Json::Arr(table)), Some(Json::Arr(runs))) = (get("style_table"), get("style_runs")) {
        let mut budget = 4_000_000u64;
        for e in &runs {
            let Some(a) = e.as_arr() else { continue };
            let n = |i: usize| a.get(i).and_then(Json::as_i64).filter(|v| *v >= 0).map(|v| v as u64);
            let (Some(c), Some(first), Some(last), Some(idx)) = (n(0), n(1), n(2), n(3)) else { continue };
            let Some(st) = table.get(idx as usize) else { continue };
            if c >= 1024 || last < first {
                continue;
            }
            for r in first..=last.min(first + budget) {
                count_style(CellCoord::new(r, c as u32), st);
            }
            budget = budget.saturating_sub(last - first + 1);
            if budget == 0 {
                break;
            }
        }
    }
    let mut vlookup_runs: HashMap<u32, (u64, u64)> = HashMap::new();
    for (at, cell) in sh.cells() {
        if !cell.input.starts_with('=') || sh.is_encrypted(at.col) {
            continue;
        }
        let up = cell.input.to_ascii_uppercase();
        if has_whole_column_ref(&cell.input) {
            out.bottleneck_formulas += 1;
        }
        if up.contains("NOW(") || up.contains("TODAY(") {
            out.bottleneck_formulas += 1;
        }
        // contiguous runs of exact VLOOKUPs in a column (cells iterate row by row)
        let e = vlookup_runs.entry(at.col).or_insert((u64::MAX, 0));
        if is_exact_vlookup(&cell.input) {
            if e.0 != u64::MAX && e.0 + e.1 == at.row {
                e.1 += 1;
            } else {
                if e.1 >= 8 {
                    out.bottleneck_formulas += e.1;
                }
                *e = (at.row, 1);
            }
        }
    }
    out.bottleneck_formulas += vlookup_runs.values().filter(|(_, n)| *n >= 8).map(|(_, n)| n).sum::<u64>();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_statistics() {
        let mut wb = Workbook::new();
        let vals = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "100", "", "x"];
        for (r, v) in vals.iter().enumerate() {
            if !v.is_empty() {
                wb.set("Sheet1", CellCoord::new(r as u64, 0), v).unwrap();
            }
            wb.set("Sheet1", CellCoord::new(r as u64, 1), &(r * 2).to_string()).unwrap();
            wb.set("Sheet1", CellCoord::new(r as u64, 2), "same").unwrap();
        }
        wb.sheet_mut("Sheet1").unwrap().column_mut(3).encrypted = true;
        wb.recalc();
        let p = profile_sheet(&wb, "Sheet1", &ProfileOptions::default()).unwrap();
        let a = &p.columns[0];
        assert_eq!((a.numeric, a.strings, a.nulls, a.distinct), (10, 1, 1, 11));
        assert_eq!((a.median, a.q1, a.q3), (5.5, 3.25, 7.75));
        assert_eq!((a.iqr_outliers, a.outlier_rows.clone()), (1, vec![9]));
        assert!((a.mean - 14.5).abs() < 1e-12 && a.skewness > 2.0);
        assert_eq!((a.histogram[0], a.histogram[1], a.histogram[15]), (7, 2, 1));
        assert_eq!(p.columns[3].badge, "Encrypted (****)");
        assert_eq!(p.columns[2].top_values, vec![TopValue { value: "same".into(), count: 12 }]);
        assert!(p.duplicate_clusters.is_empty());
        let c = &p.correlations[0];
        assert_eq!((c.name_a.as_str(), c.name_b.as_str(), c.n), ("A", "B", 10));
        assert!(c.r > 0.5);
    }

    #[test]
    fn bloat_counts() {
        assert!(has_whole_column_ref("=SUM(A:A)") && has_whole_column_ref("=VLOOKUP(x,$B:$D,2,FALSE)"));
        assert!(!has_whole_column_ref("=SUM(A1:A9)") && !has_whole_column_ref("=\"A:B\"") && !has_whole_column_ref("=Sheet2!A1"));
        let mut wb = Workbook::new();
        wb.set_a1("Sheet1", "A1", "1").unwrap();
        wb.set_a1("Sheet1", "B1", "=SUM(A:A)").unwrap();
        for r in 2..12 {
            wb.set_a1("Sheet1", &format!("C{r}"), "=VLOOKUP(A1,A1:B1,2,FALSE)").unwrap();
        }
        wb.sheet_mut("Sheet1").unwrap().extras.push(("styles".into(), "[[0,0,{\"bold\":true}],[500,0,{\"fill\":\"#FF0000\"}],[1,1,{}]]".into()));
        let b = bloat_summary(wb.sheet("Sheet1").unwrap());
        assert_eq!(b, BloatSummary { ghost_style_cells: 2, bottleneck_formulas: 11 });
    }
}
