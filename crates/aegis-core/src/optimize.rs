//! Sheet optimizer: finds bloat (styles outside the data, duplicate conditional formats, row
//! heights past the data, empty trailing columns) and formula bottlenecks (whole-column
//! references, runs of identical VLOOKUPs, volatile functions), and fixes them only when a
//! scratch copy proves that every formula keeps its value.

use crate::formula::parser::{parse_formula, Expr, RefExpr};
use crate::formula::rewrite::{map_refs, sheet_prefix, Edit};
use crate::value::{col_name, CellCoord, StrongType, Value};
use crate::workbook::Workbook;
use std::collections::{BTreeSet, HashSet};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottleneckKind {
    WholeColumnRef,
    RepeatedVlookup,
    VolatileChain,
}

impl BottleneckKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BottleneckKind::WholeColumnRef => "WholeColumnRef",
            BottleneckKind::RepeatedVlookup => "RepeatedVlookup",
            BottleneckKind::VolatileChain => "VolatileChain",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Bloat {
    pub sheet: String,
    /// styled cells outside the data rectangle
    pub ghost_style_cells: u64,
    /// explicit default styles
    pub default_style_cells: u64,
    pub actual_max_row: u64,
    pub trailing_empty_cols: u32,
    pub orphan_row_heights: u64,
    pub duplicate_cond_rules: u64,
    pub estimated_savings_bytes: usize,
}

#[derive(Clone, Debug)]
pub struct Bottleneck {
    pub kind: BottleneckKind,
    pub sheet: String,
    pub start: CellCoord,
    pub end: CellCoord,
    pub formula_count: u64,
    pub total_eval_us: f64,
    pub sample_formula: String,
    pub suggested_rewrite: String,
    pub sql_alternative: String,
}

#[derive(Clone, Debug)]
pub struct OptimizeOptions {
    pub dry_run: bool,
    pub min_vlookup_cluster: u64,
}

impl Default for OptimizeOptions {
    fn default() -> Self {
        OptimizeOptions { dry_run: true, min_vlookup_cluster: 8 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct OptimizeReport {
    pub ok: bool,
    pub error: String,
    pub dry_run: bool,
    pub memory_before_bytes: usize,
    pub memory_after_bytes: usize,
    pub recalc_before_ms: f64,
    pub recalc_after_ms: f64,
    pub ghost_styles_removed: u64,
    pub duplicate_rules_removed: u64,
    pub trailing_cols_trimmed: u64,
    pub orphan_heights_removed: u64,
    pub whole_col_formulas_tightened: u64,
    pub vlookup_formulas_collapsed: u64,
    pub vlookup_array_anchors_created: u64,
    /// the lookups stayed as they were, because one array formula took longer
    pub slower_collapses_skipped: bool,
    pub verified_cells: u64,
    pub mismatched_cells: u64,
    pub volatile_cells_skipped: u64,
    pub all_values_match: bool,
    /// first cells whose value would change ("Sheet!A1")
    pub mismatch_samples: Vec<String>,
    pub bloat: Vec<Bloat>,
    pub bottlenecks: Vec<Bottleneck>,
}

const VOLATILE: [&str; 7] = ["NOW", "TODAY", "RAND", "RANDBETWEEN", "RANDARRAY", "OFFSET", "INDIRECT"];

fn is_volatile(e: &Expr) -> bool {
    let mut v = false;
    e.visit_calls(&mut |n| v |= VOLATILE.contains(&n));
    v
}

/// Rows used by values (1 + the last row holding a cell).
fn actual_rows(wb: &Workbook, si: usize) -> u64 {
    wb.sheets()[si].used_size().0
}

/// A run of `=VLOOKUP(key, table, n, FALSE)` formulas down one column whose keys move with the row.
struct Cluster {
    sheet: usize,
    col: u32,
    r0: u64,
    r1: u64,
    key_sheet: Option<String>,
    key_col: u32,
    key_row0: u64,
    table: RefExpr,
    col_index: u32,
    sample: String,
    eval_us: f64,
}

/// (key, table, col_index) of an exact-match VLOOKUP formula.
fn exact_vlookup(e: &Expr) -> Option<(RefExpr, RefExpr, u32)> {
    let Expr::Call(n, a) = e else { return None };
    if n != "VLOOKUP" || a.len() != 4 {
        return None;
    }
    let (Expr::Ref(key), Expr::Ref(table)) = (&a[0], &a[1]) else { return None };
    if key.is_range() || !table.is_range() {
        return None;
    }
    let idx = match &a[2] {
        Expr::Lit(Value::Int(i, None)) if *i >= 1 => *i as u32,
        _ => return None,
    };
    let exact = matches!(&a[3], Expr::Lit(Value::Bool(false)) | Expr::Lit(Value::Int(0, None)));
    let width = table.end.map_or(1, |e| e.col.abs_diff(table.start.col) + 1);
    (exact && idx <= width).then(|| (key.clone(), table.clone(), idx))
}

fn same_sheet(a: &Option<String>, b: &Option<String>) -> bool {
    a.as_deref().unwrap_or("").eq_ignore_ascii_case(b.as_deref().unwrap_or(""))
}

fn table_key(t: &RefExpr) -> (u64, u32, u64, u32, bool) {
    let e = t.end.unwrap_or(t.start);
    (t.start.row, t.start.col, e.row, e.col, t.whole_col)
}

fn clusters(wb: &Workbook, min: u64) -> Vec<Cluster> {
    let mut out = Vec::new();
    for (si, sh) in wb.sheets().iter().enumerate() {
        let mut by_col: std::collections::BTreeMap<u32, Vec<(u64, RefExpr, RefExpr, u32, String)>> = Default::default();
        for (at, cell) in &sh.cells {
            if sh.is_encrypted(at.col) {
                continue;
            }
            if let Some((k, t, i)) = cell.formula.as_deref().and_then(exact_vlookup) {
                by_col.entry(at.col).or_default().push((at.row, k, t, i, cell.input.clone()));
            }
        }
        for (col, items) in by_col {
            let mut i = 0;
            while i < items.len() {
                let base = &items[i];
                let mut j = i + 1;
                while j < items.len() {
                    let cur = &items[j];
                    let ok = cur.0 == items[j - 1].0 + 1
                        && cur.1.start.col == base.1.start.col
                        && cur.1.start.row == base.1.start.row + (cur.0 - base.0)
                        && same_sheet(&cur.1.sheet, &base.1.sheet)
                        && same_sheet(&cur.2.sheet, &base.2.sheet)
                        && table_key(&cur.2) == table_key(&base.2)
                        && cur.3 == base.3;
                    if !ok {
                        break;
                    }
                    j += 1;
                }
                if (j - i) as u64 >= min {
                    out.push(Cluster {
                        sheet: si,
                        col,
                        r0: base.0,
                        r1: items[j - 1].0,
                        key_sheet: base.1.sheet.clone(),
                        key_col: base.1.start.col,
                        key_row0: base.1.start.row,
                        table: base.2.clone(),
                        col_index: base.3,
                        sample: base.4.clone(),
                        eval_us: (i..j).map(|k| wb.eval_us.get(&(si, CellCoord::new(items[k].0, col))).copied().unwrap_or(0.0)).sum(),
                    });
                }
                i = j;
            }
        }
    }
    out
}

fn prefix(wb: &Workbook, c: &Cluster, s: &Option<String>) -> String {
    match s {
        Some(n) if !n.eq_ignore_ascii_case(&wb.sheets()[c.sheet].name) => sheet_prefix(n),
        _ => String::new(),
    }
}

fn xlookup_rewrite(wb: &Workbook, c: &Cluster) -> String {
    let tsheet = c.table.sheet.clone().unwrap_or_else(|| wb.sheets()[c.sheet].name.clone());
    let e = c.table.end.unwrap_or(c.table.start);
    let r0 = if c.table.whole_col { 0 } else { c.table.start.row.min(e.row) };
    let mut r1 = if c.table.whole_col { u64::MAX } else { c.table.start.row.max(e.row) };
    if c.table.whole_col {
        r1 = wb.sheet_index(&tsheet).map_or(1, |ti| actual_rows(wb, ti)).saturating_sub(1).max(r0);
    }
    let kc = c.table.start.col.min(e.col);
    let vc = kc + c.col_index - 1;
    let kp = prefix(wb, c, &c.key_sheet);
    let tp = prefix(wb, c, &c.table.sheet);
    let key_end = c.key_row0 + (c.r1 - c.r0);
    let col_range = |col: u32| format!("{tp}${l}${a}:${l}${b}", l = col_name(col), a = r0 + 1, b = r1 + 1);
    format!(
        "=XLOOKUP({kp}{}:{}, {}, {})",
        CellCoord::new(c.key_row0, c.key_col).to_a1(),
        CellCoord::new(key_end, c.key_col).to_a1(),
        col_range(kc),
        col_range(vc)
    )
}

fn sql_join(wb: &Workbook, c: &Cluster) -> String {
    let host = &wb.sheets()[c.sheet];
    let tsheet = c.table.sheet.clone().unwrap_or_else(|| host.name.clone());
    let name_of = |sheet: &str, col: u32| wb.sheet(sheet).and_then(|s| s.columns.get(col as usize)).map_or_else(|| col_name(col), |cs| cs.name.clone());
    let kc = c.table.start.col.min(c.table.end.map_or(c.table.start.col, |e| e.col));
    let key = name_of(&host.name, c.key_col);
    format!("SELECT a.{key}, b.{} FROM {} a JOIN {tsheet} b ON a.{key} = b.{}", name_of(&tsheet, kc + c.col_index - 1), host.name, name_of(&tsheet, kc))
}

/// `A:A` → `$A$1:$A$<last used row>` in a formula.
fn tighten(wb: &Workbook, host: &str, text: &str) -> String {
    map_refs(text, &mut |r| {
        if !r.whole_col || r.sheet_span().is_some() {
            return Edit::Keep;
        }
        let sheet = r.sheet.clone().unwrap_or_else(|| host.to_string());
        let used = wb.sheet_index(&sheet).map_or(1, |si| actual_rows(wb, si)).max(1);
        let mut b = r.clone();
        b.whole_col = false;
        b.start.row = 0;
        b.start.row_abs = true;
        if let Some(e) = &mut b.end {
            e.row = used - 1;
            e.row_abs = true;
        }
        Edit::Replace(b)
    })
}

fn has_whole_col(e: &Expr) -> bool {
    let mut w = false;
    e.visit_refs(&mut |r, _| w |= r.whole_col);
    w
}

/// Rough live size of a workbook in bytes.
pub fn estimate_memory(wb: &Workbook) -> usize {
    let mut total = 0;
    for sh in wb.sheets() {
        for c in sh.cells.values() {
            total += 96 + c.input.len() + if c.formula.is_some() { 192 } else { 0 };
        }
        total += sh.look.styles.len() * 72 + sh.look.cond_rules.len() * 160 + sh.look.row_heights.len() * 48 + sh.columns.len() * 128;
    }
    total
}

fn trailing_empty(wb: &Workbook, si: usize) -> u32 {
    let sh = &wb.sheets()[si];
    let mut n = 0;
    for i in (1..sh.columns.len()).rev() {
        let cs = &sh.columns[i];
        let idx = i as u32;
        let used = sh.cells.keys().any(|k| k.col == idx) || sh.look.merges.iter().any(|m| m.c1 >= idx);
        let plain = !cs.encrypted && !cs.has_contract() && cs.ty == StrongType::Any && cs.unit.is_none() && cs.name == col_name(idx);
        if used || !plain {
            break;
        }
        n += 1;
    }
    n
}

fn is_ghost(wb: &Workbook, si: usize, at: CellCoord, rows: u64, cols: u32) -> bool {
    let sh = &wb.sheets()[si];
    !(at.row < rows && at.col < cols) && sh.cell(at).is_none() && !sh.ghosts.contains_key(&at) && !sh.look.merges.iter().any(|m| m.contains(at))
}

/// Scans without changing anything.
pub fn analyze(wb: &Workbook, min_vlookup_cluster: u64) -> OptimizeReport {
    let mut rep = OptimizeReport { ok: true, dry_run: true, memory_before_bytes: estimate_memory(wb), ..Default::default() };
    let mut savings = 0usize;
    for (si, sh) in wb.sheets().iter().enumerate() {
        let (rows, cols) = sh.used_size();
        let mut b = Bloat { sheet: sh.name.clone(), actual_max_row: rows, ..Default::default() };
        for (at, st) in sh.look.styles.iter() {
            if st.is_default() {
                b.default_style_cells += 1;
            } else if is_ghost(wb, si, *at, rows, cols) {
                b.ghost_style_cells += 1;
            }
        }
        b.orphan_row_heights = sh.look.row_heights.keys().filter(|r| rows > 0 && **r >= rows).count() as u64;
        b.trailing_empty_cols = trailing_empty(wb, si);
        for (i, r) in sh.look.cond_rules.iter().enumerate() {
            if sh.look.cond_rules[..i].contains(r) {
                b.duplicate_cond_rules += 1;
            }
        }
        b.estimated_savings_bytes = ((b.ghost_style_cells + b.default_style_cells) * 72 + b.duplicate_cond_rules * 160 + b.orphan_row_heights * 48) as usize;
        savings += b.estimated_savings_bytes;
        rep.bloat.push(b);
        for (at, cell) in &sh.cells {
            let Some(f) = &cell.formula else { continue };
            if sh.is_encrypted(at.col) {
                continue;
            }
            let us = wb.eval_us.get(&(si, *at)).copied().unwrap_or(0.0);
            let mk = |kind, rewrite: String| Bottleneck {
                kind,
                sheet: sh.name.clone(),
                start: *at,
                end: *at,
                formula_count: 1,
                total_eval_us: us,
                sample_formula: cell.input.clone(),
                suggested_rewrite: rewrite,
                sql_alternative: String::new(),
            };
            if has_whole_col(f) {
                rep.bottlenecks.push(mk(BottleneckKind::WholeColumnRef, tighten(wb, &sh.name, &cell.input)));
            }
            if is_volatile(f) {
                rep.bottlenecks.push(mk(BottleneckKind::VolatileChain, "Replace volatile function with a fixed parameter cell or SQL snapshot".into()));
            }
        }
    }
    for c in clusters(wb, min_vlookup_cluster) {
        let n = c.r1 - c.r0 + 1;
        savings += (n.saturating_sub(1) * (256 + 192 + 80)) as usize;
        rep.bottlenecks.push(Bottleneck {
            kind: BottleneckKind::RepeatedVlookup,
            sheet: wb.sheets()[c.sheet].name.clone(),
            start: CellCoord::new(c.r0, c.col),
            end: CellCoord::new(c.r1, c.col),
            formula_count: n,
            total_eval_us: c.eval_us,
            sample_formula: c.sample.clone(),
            suggested_rewrite: xlookup_rewrite(wb, &c),
            sql_alternative: sql_join(wb, &c),
        });
    }
    rep.memory_after_bytes = rep.memory_before_bytes.saturating_sub(savings);
    rep
}

fn apply(wb: &mut Workbook, opts: &OptimizeOptions, rep: &mut OptimizeReport) {
    for si in 0..wb.sheets().len() {
        let (rows, cols) = wb.sheets()[si].used_size();
        let ghosts: Vec<CellCoord> =
            wb.sheets()[si].look.styles.iter().filter(|(at, st)| st.is_default() || is_ghost(wb, si, **at, rows, cols)).map(|(at, _)| *at).collect();
        let trailing = trailing_empty(wb, si);
        let sh = &mut wb.sheets[si];
        for at in ghosts {
            sh.look.styles.remove(at);
            rep.ghost_styles_removed += 1;
        }
        let mut kept = Vec::new();
        for r in std::mem::take(&mut sh.look.cond_rules) {
            if kept.contains(&r) {
                rep.duplicate_rules_removed += 1;
            } else {
                kept.push(r);
            }
        }
        sh.look.cond_rules = kept;
        if rows > 0 {
            let before = sh.look.row_heights.len();
            sh.look.row_heights.retain(|r, _| *r < rows);
            rep.orphan_heights_removed += (before - sh.look.row_heights.len()) as u64;
        }
        let keep = sh.columns.len() - trailing as usize;
        sh.columns.truncate(keep);
        rep.trailing_cols_trimmed += trailing as u64;
    }
    for c in clusters(wb, opts.min_vlookup_cluster) {
        let area = crate::present::Area::new(CellCoord::new(c.r0, c.col), CellCoord::new(c.r1, c.col));
        if wb.sheets()[c.sheet].look.merges.iter().any(|m| m.overlaps(&area)) {
            continue;
        }
        let f = xlookup_rewrite(wb, &c);
        if parse_formula(&f).is_err() {
            continue;
        }
        let sh = &mut wb.sheets[c.sheet];
        for r in c.r0..=c.r1 {
            sh.remove(CellCoord::new(r, c.col));
        }
        sh.put_formula(CellCoord::new(c.r0, c.col), &f);
        rep.vlookup_formulas_collapsed += c.r1 - c.r0 + 1;
        rep.vlookup_array_anchors_created += 1;
    }
    for si in 0..wb.sheets().len() {
        let host = wb.sheets()[si].name.clone();
        let updates: Vec<(CellCoord, String)> = wb.sheets()[si]
            .cells
            .iter()
            .filter(|(at, c)| !wb.sheets()[si].is_encrypted(at.col) && c.formula.as_deref().is_some_and(has_whole_col))
            .map(|(at, c)| (*at, tighten(wb, &host, &c.input)))
            .filter(|(at, t)| wb.sheets()[si].cells.get(at).is_some_and(|c| c.input != *t))
            .collect();
        for (at, t) in updates {
            if wb.sheets[si].put_formula(at, &t) {
                rep.whole_col_formulas_tightened += 1;
            }
        }
    }
    wb.dirty = true;
}

/// Volatile formula cells and every formula that reads one (directly or through others).
fn volatile_cells(wb: &Workbook) -> HashSet<(usize, CellCoord)> {
    let mut set: HashSet<(usize, CellCoord)> = HashSet::new();
    let formulas: Vec<(usize, CellCoord)> =
        wb.sheets().iter().enumerate().flat_map(|(si, s)| s.cells.iter().filter(|(_, c)| c.formula.is_some()).map(move |(at, _)| (si, *at))).collect();
    for &(si, at) in &formulas {
        if wb.sheets()[si].cells.get(&at).and_then(|c| c.formula.as_deref()).is_some_and(is_volatile) {
            set.insert((si, at));
        }
    }
    if set.is_empty() {
        return set;
    }
    let inputs: Vec<_> = formulas.iter().map(|&(si, at)| ((si, at), wb.formula_inputs(si, at))).collect();
    loop {
        let mut grew = false;
        for (node, rects) in &inputs {
            if set.contains(node) {
                continue;
            }
            let hit = rects.iter().any(|&(rs, r0, c0, r1, c1)| set.iter().any(|&(s, p)| s == rs && (r0..=r1).contains(&p.row) && (c0..=c1).contains(&p.col)));
            if hit {
                set.insert(*node);
                grew = true;
            }
        }
        if !grew {
            return set;
        }
    }
}

/// Optimizes a scratch copy, checks every formula value, and (unless `dry_run`) applies the
/// changes to `wb` only when nothing would change.
pub fn run(wb: &mut Workbook, opts: &OptimizeOptions) -> OptimizeReport {
    let mut rep = analyze(wb, opts.min_vlookup_cluster);
    rep.dry_run = opts.dry_run;
    let t0 = Instant::now();
    wb.recalc();
    rep.recalc_before_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let vol = volatile_cells(wb);
    let mut expected: Vec<((usize, CellCoord), Value)> = Vec::new();
    for (si, sh) in wb.sheets().iter().enumerate() {
        for (at, c) in sh.cells.iter().filter(|(at, c)| c.formula.is_some() && !sh.is_encrypted(at.col)) {
            if vol.contains(&(si, *at)) {
                rep.volatile_cells_skipped += 1;
            } else {
                expected.push(((si, *at), c.value.clone()));
            }
        }
    }
    let names: Vec<String> = wb.sheets().iter().map(|s| s.name.clone()).collect();
    let verify = |target: &Workbook, out: &mut OptimizeReport| {
        out.verified_cells = expected.len() as u64;
        out.mismatched_cells = 0;
        out.mismatch_samples.clear();
        for ((si, at), v) in &expected {
            let got = target.sheets().get(*si).map(|s| s.value(*at)).unwrap_or_default();
            if got != *v && !(got.is_numeric() && v.is_numeric() && got.as_f64() == v.as_f64()) {
                out.mismatched_cells += 1;
                if out.mismatch_samples.len() < 20 {
                    out.mismatch_samples.push(format!("{}!{}", names[*si], at.to_a1()));
                }
            }
        }
        out.all_values_match = out.mismatched_cells == 0;
    };
    let blank = rep.clone();
    let attempt = |opts: &OptimizeOptions| {
        let mut rep = blank.clone();
        let mut candidate = wb.clone();
        apply(&mut candidate, opts, &mut rep);
        let t1 = Instant::now();
        candidate.recalc();
        rep.recalc_after_ms = t1.elapsed().as_secs_f64() * 1000.0;
        (candidate, rep)
    };
    let (mut candidate, done) = attempt(opts);
    rep = done;
    // an array formula that takes longer than the lookups it replaces is no improvement
    if rep.vlookup_formulas_collapsed > 0 && rep.recalc_after_ms > rep.recalc_before_ms * 1.2 + 5.0 {
        let (other, done) = attempt(&OptimizeOptions { min_vlookup_cluster: u64::MAX, ..opts.clone() });
        if done.recalc_after_ms < rep.recalc_after_ms {
            (candidate, rep) = (other, done);
            rep.slower_collapses_skipped = true;
        }
    }
    rep.memory_after_bytes = estimate_memory(&candidate);
    verify(&candidate, &mut rep);
    if opts.dry_run {
        return rep;
    }
    if !rep.all_values_match {
        rep.ok = false;
        rep.error = format!("Optimization not applied: {} formula value(s) would change", rep.mismatched_cells);
        return rep;
    }
    *wb = candidate;
    rep
}

/// Sheets holding the optimizer's changes, for an undo snapshot.
pub fn touched_sheets(rep: &OptimizeReport) -> BTreeSet<String> {
    rep.bloat.iter().map(|b| b.sheet.clone()).chain(rep.bottlenecks.iter().map(|b| b.sheet.clone())).collect()
}

/// Human-readable lines of a report (shared by the CLI and the app).
pub fn report_lines(rep: &OptimizeReport) -> Vec<String> {
    let kb = |b: usize| b as f64 / 1024.0;
    let mut out = vec![
        format!("memory before          : {:.2} KB", kb(rep.memory_before_bytes)),
        format!("memory after           : {:.2} KB", kb(rep.memory_after_bytes)),
        format!("memory saved           : {:.2} KB", kb(rep.memory_before_bytes.saturating_sub(rep.memory_after_bytes))),
        format!("recalc time            : {:.2} ms -> {:.2} ms", rep.recalc_before_ms, rep.recalc_after_ms),
        format!("ghost styles removed   : {}", rep.ghost_styles_removed),
        format!("duplicate rules removed: {}", rep.duplicate_rules_removed),
        format!("trailing cols trimmed  : {}", rep.trailing_cols_trimmed),
        format!("whole-col refs shrunk  : {}", rep.whole_col_formulas_tightened),
        format!("VLOOKUPs collapsed     : {} (into {} dynamic array anchor(s))", rep.vlookup_formulas_collapsed, rep.vlookup_array_anchors_created),
        format!(
            "value verification     : {} ({} verified, {} mismatched, {} volatile skipped)",
            if rep.all_values_match { "100% MATCH" } else { "MISMATCH" },
            rep.verified_cells,
            rep.mismatched_cells,
            rep.volatile_cells_skipped
        ),
    ];
    if rep.slower_collapses_skipped {
        out.push("VLOOKUPs kept          : one array formula took longer to calculate than they do".into());
    }
    out.extend(rep.mismatch_samples.iter().map(|k| format!("would change: {k}")));
    for b in &rep.bottlenecks {
        let span = if b.start == b.end { String::new() } else { format!(":{}", b.end.to_a1()) };
        out.push(format!("[{}] {}!{}{span} ({} formula(s)) -> {}", b.kind.as_str(), b.sheet, b.start.to_a1(), b.formula_count, b.suggested_rewrite));
        if !b.sql_alternative.is_empty() {
            out.push(format!("    SQL alternative: {}", b.sql_alternative));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optimizes_and_keeps_values() {
        let mut wb = Workbook::new();
        for r in 1..=10 {
            wb.set_a1("Sheet1", &format!("A{r}"), &format!("k{r}")).unwrap();
            wb.set_a1("Sheet1", &format!("B{r}"), &(r * 10).to_string()).unwrap();
            wb.set_a1("Sheet1", &format!("D{r}"), &format!("k{}", 11 - r)).unwrap();
            wb.set_a1("Sheet1", &format!("E{r}"), &format!("=VLOOKUP(D{r},$A$1:$B$10,2,FALSE)")).unwrap();
        }
        wb.set_a1("Sheet1", "F1", "=SUM(B:B)").unwrap();
        wb.set_a1("Sheet1", "G1", "=NOW()").unwrap();
        let sh = wb.sheet_mut("Sheet1").unwrap();
        sh.look.styles.set(CellCoord::new(500, 0), crate::present::CellStyle { bold: true, ..Default::default() });
        sh.look.row_heights.insert(900, 40);
        wb.recalc();
        let rep = analyze(&wb, 8);
        assert!(rep.bottlenecks.iter().any(|b| b.kind == BottleneckKind::RepeatedVlookup && b.formula_count == 10));
        assert!(rep.bottlenecks.iter().any(|b| b.kind == BottleneckKind::WholeColumnRef && b.suggested_rewrite == "=SUM(B$1:B$10)"));
        assert!(rep.bottlenecks.iter().any(|b| b.kind == BottleneckKind::VolatileChain));
        let before = wb.value("Sheet1", CellCoord::new(3, 4)).display();
        let rep = run(&mut wb, &OptimizeOptions { dry_run: false, min_vlookup_cluster: 8 });
        assert!(rep.ok && rep.all_values_match, "{:?}", rep.mismatch_samples);
        assert_eq!((rep.vlookup_formulas_collapsed, rep.vlookup_array_anchors_created), (10, 1));
        assert_eq!((rep.ghost_styles_removed, rep.orphan_heights_removed, rep.whole_col_formulas_tightened), (1, 1, 1));
        assert_eq!(rep.volatile_cells_skipped, 1);
        assert_eq!(wb.value("Sheet1", CellCoord::new(3, 4)).display(), before);
        assert!(wb.sheet("Sheet1").unwrap().cell(CellCoord::new(0, 4)).unwrap().input.starts_with("=XLOOKUP("));
    }
}
