//! Plain-text reports the desktop app shows in its report window: the data profile (Brief), the
//! formula X-Ray of a cell, defined names, scenario branches, AI drafts waiting for review, and
//! SQL results. No Win32 here, so the tests run on every OS.

use aegis_core::profile::{bloat_summary, profile_sheet, ProfileOptions};
use aegis_core::sql::SqlResult;
use aegis_core::tidy;
use aegis_core::{CellCoord, Workbook};
use std::fmt::Write as _;

fn num(v: f64) -> String {
    format!("{v:.4}").trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Column types, missing values, distributions, outliers, duplicates and correlations of a sheet.
pub fn brief(wb: &Workbook, sheet: &str) -> Result<String, String> {
    let p = profile_sheet(wb, sheet, &ProfileOptions::default())?;
    let sh = wb.sheet(sheet).ok_or("no such sheet")?;
    let (layer, source, read_only) = tidy::sheet_layer(sh);
    let mut out = format!("{}: {} rows x {} columns ({:.1} ms), layer {}", p.sheet, p.rows, p.cols, p.elapsed_ms, layer.as_str());
    if !source.is_empty() {
        let _ = write!(out, " of '{source}'");
    }
    out.push_str(if read_only { ", read-only\r\n\r\n" } else { "\r\n\r\n" });
    for c in &p.columns {
        let unit = if c.unit.is_empty() { String::new() } else { format!(" [{}]", c.unit) };
        if c.encrypted {
            let _ = write!(out, "{}{unit}: {}\r\n", c.name, c.badge);
            continue;
        }
        let _ = write!(out, "{}{unit} ({}): {} values, {:.1}% missing, {} distinct\r\n", c.name, c.ty.as_str(), c.non_empty, c.missing_pct, c.distinct);
        if c.has_numeric_stats {
            let _ = write!(
                out,
                "    min {}  q1 {}  median {}  q3 {}  max {}\r\n    mean {}  sd {}  outliers: IQR {}, MAD {}\r\n",
                num(c.min),
                num(c.q1),
                num(c.median),
                num(c.q3),
                num(c.max),
                num(c.mean),
                num(c.stddev),
                c.iqr_outliers,
                c.mad_outliers
            );
        } else if !c.top_values.is_empty() {
            let top: Vec<String> = c.top_values.iter().take(5).map(|t| format!("{} x{}", t.value, t.count)).collect();
            let _ = write!(out, "    most common: {}\r\n", top.join(", "));
        }
    }
    let _ = write!(out, "\r\nDuplicates: {} row(s) in {} cluster(s)\r\n", p.duplicate_rows, p.duplicate_clusters.len());
    for c in p.correlations.iter().take(8) {
        let _ = write!(out, "Correlation {} ~ {}: r = {:.4} (n = {})\r\n", c.name_a, c.name_b, c.r, c.n);
    }
    let b = bloat_summary(sh);
    let _ = write!(out, "Bloat: {} styled cells outside the data, {} slow formula(s)\r\n", b.ghost_style_cells, b.bottleneck_formulas);
    Ok(out)
}

/// What a cell's formula reads, what reads it, cycles and the evaluation trace.
pub fn xray(wb: &Workbook, sheet: &str, at: CellCoord) -> Result<String, String> {
    let l = wb.formula_lineage(sheet, at, 6, 2000).ok_or_else(|| format!("no sheet '{sheet}'"))?;
    let label = |k: &(String, CellCoord)| format!("{}!{}", k.0, k.1.to_a1());
    let input = wb.input(sheet, at).unwrap_or("");
    let mut out = format!("{} = {}  ({})\r\n", label(&l.center), wb.value(sheet, at).display(), if input.is_empty() { "empty" } else { input });
    if let Some(us) = l.center_eval_us {
        let _ = write!(out, "last recalculation: {us:.1} us\r\n");
    }
    for (title, list) in [("Precedents (what it reads)", &l.precedents), ("Dependents (what reads it)", &l.dependents)] {
        let _ = write!(out, "\r\n{title}: {}\r\n", list.len());
        for n in list {
            let shown = if n.range_end.is_some() {
                "range".to_string()
            } else {
                let v = wb.value(&n.key.0, n.key.1).display();
                match wb.input(&n.key.0, n.key.1).filter(|t| t.starts_with('=')) {
                    Some(f) => format!("{f} = {v}"),
                    None => v,
                }
            };
            let _ = write!(out, "  {}{}  {shown}\r\n", "  ".repeat(n.depth.saturating_sub(1)), n.label);
        }
    }
    if !l.cycle_path.is_empty() {
        let path: Vec<String> = l.cycle_path.iter().map(label).collect();
        let _ = write!(out, "\r\n{}: {}\r\n", if l.in_cycle { "Cycle through this cell" } else { "Cycle downstream" }, path.join(" -> "));
    }
    if l.truncated {
        out.push_str("(lists cut at 2000 cells)\r\n");
    }
    if let Some(d) = wb.debug_formula(sheet, at).filter(|d| !d.trace.is_empty()) {
        out.push_str("\r\nEvaluation trace:\r\n");
        for s in &d.trace {
            let _ = write!(out, "  {:>3} {:<11} {:<24} -> {}\r\n", s.pc, s.opcode, s.detail, s.stack_top);
        }
    }
    Ok(out)
}

/// Defined names with their formulas and current values.
pub fn names(wb: &Workbook) -> String {
    let mut out = String::new();
    let host = wb.sheets().first().map_or("", |s| s.name.as_str());
    for n in wb.names() {
        let v = wb.evaluate(host, &format!("={}", n.formula)).map_or_else(|e| e.to_string(), |v| v.display());
        let _ = write!(out, "{} = {}    -> {v}", n.name, n.formula);
        if !n.comment.is_empty() {
            let _ = write!(out, "    ({})", n.comment);
        }
        out.push_str("\r\n");
    }
    if out.is_empty() {
        out.push_str("No defined names.\r\n");
    }
    out.push_str("\r\nFormulas > Define Name adds or changes one (name=formula); an empty formula removes it.\r\n");
    out
}

/// Scenario branches, the active one marked.
pub fn scenarios(wb: &Workbook) -> String {
    let active = wb.history.active_scenario().to_string();
    let mut out = format!("Active scenario: {active}\r\n\r\n");
    let list: Vec<_> = wb.history.scenarios().collect();
    if list.is_empty() {
        let _ = write!(out, "  * {active} (default)\r\n");
    }
    for b in list {
        let _ = write!(out, "{}{}", if b.name == active { "  * " } else { "    " }, b.name);
        if !b.parent.is_empty() {
            let _ = write!(out, " (from {})", b.parent);
        }
        if !b.description.is_empty() {
            let _ = write!(out, " - {}", b.description);
        }
        out.push_str("\r\n");
    }
    out
}

/// Names of the drafts (staging branches) that wait for review.
pub fn pending_reviews(wb: &Workbook) -> Vec<String> {
    wb.history.staging_branches(true).into_iter().map(|b| b.name.clone()).collect()
}

/// A draft's author, reason and the cells it changes (directly and through formulas).
pub fn review(wb: &Workbook, name: &str) -> Result<String, String> {
    let b = wb.history.staging(name).ok_or_else(|| format!("No draft named '{name}'"))?;
    let mut out = format!("Draft '{}' by {}\r\n", b.name, b.author);
    if !b.description.is_empty() {
        let _ = write!(out, "{}\r\n", b.description);
    }
    if !b.rationale.is_empty() {
        let _ = write!(out, "Reason: {}\r\n", b.rationale);
    }
    let d = wb.diff_branch(name);
    if !d.ok {
        let _ = write!(out, "\r\nCannot simulate: {}\r\n", d.error);
        return Ok(out);
    }
    for (title, list) in [("Direct changes", &d.direct), ("Recalculated as a result", &d.cascaded)] {
        let _ = write!(out, "\r\n{title}: {}\r\n", list.len());
        for e in list.iter().take(500) {
            let before = if e.before.exists { e.before.value.display() } else { "(empty)".into() };
            let after = if e.after.exists { e.after.value.display() } else { "(empty)".into() };
            let delta = e.delta_display.as_deref().map(|d| format!("  ({d})")).unwrap_or_default();
            let input = if e.after.is_formula && !e.cascaded { format!("  [{}]", e.after.raw_input) } else { String::new() };
            let _ = write!(out, "  {}!{}: {before} -> {after}{delta}{input}\r\n", e.sheet, e.at.to_a1());
        }
    }
    if d.has_cycle {
        out.push_str("\r\nWarning: the draft creates a circular reference.\r\n");
    }
    Ok(out)
}

/// A query result as aligned text (at most `max_rows` rows).
pub fn sql_table(res: &SqlResult, max_rows: usize) -> String {
    let mut grid = vec![res.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>()];
    grid.extend(res.rows.iter().take(max_rows).map(|r| r.iter().map(|v| v.display()).collect()));
    let cols = grid.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..cols).map(|c| grid.iter().filter_map(|r| r.get(c)).map(|s| s.chars().count().min(40)).max().unwrap_or(0)).collect();
    let mut out = String::new();
    for (i, row) in grid.iter().enumerate() {
        let cells: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(c, s)| {
                let s: String = s.chars().take(40).collect();
                format!("{s:<w$}", w = widths[c])
            })
            .collect();
        out.push_str(cells.join(" | ").trim_end());
        out.push_str("\r\n");
        if i == 0 {
            out.push_str(&widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join("-+-"));
            out.push_str("\r\n");
        }
    }
    let _ = write!(out, "\r\n{} row(s), {} scanned, {:.1} ms", res.rows.len(), res.rows_scanned, res.elapsed_ms);
    if res.rows.len() > max_rows {
        let _ = write!(out, " (first {max_rows} shown)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::sql::{execute, SqlOptions};

    fn wb() -> Workbook {
        let mut wb = Workbook::new();
        wb.add_sheet("Data").unwrap();
        for (r, (a, b)) in [("Region", "Sales"), ("North", "10"), ("South", "5"), ("North", "7")].iter().enumerate() {
            wb.set("Data", CellCoord::new(r as u64, 0), a).unwrap();
            wb.set("Data", CellCoord::new(r as u64, 1), b).unwrap();
        }
        wb.set("Data", CellCoord::new(5, 1), "=SUM(B2:B4)").unwrap();
        wb.define_name("rate", "0.05").unwrap();
        wb.recalc();
        wb
    }

    #[test]
    fn reports_read_the_workbook() {
        let wb = wb();
        let b = brief(&wb, "Data").unwrap();
        assert!(b.starts_with("Data: 5 rows x 2 columns") && b.contains("Region (Any): 3 values"), "{b}");
        let x = xray(&wb, "Data", CellCoord::new(5, 1)).unwrap();
        assert!(x.contains("Data!B6 = 22") && x.contains("Precedents"), "{x}");
        assert!(names(&wb).contains("rate = 0.05    -> 0.05"));
        assert!(scenarios(&wb).contains("Active scenario"));
        assert!(pending_reviews(&wb).is_empty());
        let res = execute(&wb, "SELECT A, SUM(B) AS total FROM Data WHERE A <> 'Region' GROUP BY A ORDER BY A", &SqlOptions::default()).unwrap();
        let t = sql_table(&res, 100);
        assert!(t.starts_with("A     | total"), "{t}");
        assert!(t.contains("North | 17"), "{t}");
    }
}
