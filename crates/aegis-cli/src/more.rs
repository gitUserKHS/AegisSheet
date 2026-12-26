//! Versioning, query and analysis commands: `branch`, `draft`, `diff`, `merge`, `sql`, `tidy`, `pivot`, `brief`,
//! `xray` and `wasm`.

use crate::{load_any, render_grid, Fail, Opts};
use aegis_core::history::{diff_snapshots_3way, DiffEntry, MergeChoice};
use aegis_core::iterate::{Iteration, MAX_COUNT};
use aegis_core::pivot::PivotPlan;
use aegis_core::present::Area;
use aegis_core::profile::{bloat_summary, profile_sheet, ProfileOptions};
use aegis_core::sql;
use aegis_core::tidy::{self, TidyRecipe};
use aegis_core::wasm::WasmAbi;
use aegis_core::{CellCoord, Workbook};
use aegis_io::aegis;
use aegis_security::KeyStore;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

fn load_aegis(path: &str, ks: &mut KeyStore) -> Result<(Workbook, aegis::Version), String> {
    let (wb, rep) = aegis::load(Path::new(path), ks).map_err(|e| format!("Load failed ({path}): {e}"))?;
    Ok((wb, if rep.version == 2 { aegis::Version::V2 } else { aegis::Version::V3 }))
}

fn arg<'a>(o: &'a Opts, i: usize, what: &str) -> Result<&'a str, String> {
    o.positional.get(i).map(String::as_str).ok_or_else(|| format!("{} needs {what}", o.positional[0]))
}

/// Saves to `--output`, or back to the input when it is an .aegis file.
fn save_back(wb: &Workbook, ks: &KeyStore, input: &str, version: aegis::Version, o: &Opts) -> Result<String, String> {
    let target = match o.get("output") {
        Some(t) => t,
        None if input.to_ascii_lowercase().ends_with(".aegis") => input,
        None => return Err("--output is required (the input is not an .aegis file)".into()),
    };
    if target.to_ascii_lowercase().ends_with(".aegis") {
        aegis::save(wb, ks, Path::new(target), version)?;
    } else {
        crate::save_any(wb, ks, Path::new(target), o)?;
    }
    Ok(target.to_string())
}

pub fn branch(o: &Opts) -> Result<String, Fail> {
    let path = arg(o, 1, "a .aegis file")?;
    let sub = o.positional.get(2).map_or("list".to_string(), |s| s.to_ascii_lowercase());
    let mut ks = KeyStore::new();
    let (mut wb, version) = load_aegis(path, &mut ks)?;
    if sub == "list" {
        let active = wb.history.active_scenario().to_string();
        let mut out = format!("Active scenario branch: {active}\n");
        let list: Vec<_> = wb.history.scenarios().collect();
        if list.is_empty() {
            let _ = writeln!(out, "  * {active} (default)");
        }
        for b in list {
            let _ = write!(out, "{}{}", if b.name == active { "  * " } else { "    " }, b.name);
            if !b.parent.is_empty() {
                let _ = write!(out, " (from {})", b.parent);
            }
            if !b.description.is_empty() {
                let _ = write!(out, " - {}", b.description);
            }
            out.push('\n');
        }
        let drafts = pending_drafts(&wb);
        if !drafts.is_empty() {
            let _ = write!(out, "Drafts waiting for approval ({}):\n{}", drafts.len(), drafts.concat());
            let _ = writeln!(out, "  review them with: aegis draft {path} show|approve|reject <name>");
        }
        return Ok(out);
    }
    let name = arg(o, 3, "a branch name")?;
    if let ("checkout" | "delete", Some(b)) = (sub.as_str(), wb.history.staging(name)) {
        if wb.history.scenario(name).is_none() {
            let done = if b.merged { "an approved" } else { "a" };
            return Err(format!("'{name}' is {done} draft, not a scenario branch (use: aegis draft {path} show|approve|reject {name})").into());
        }
    }
    match sub.as_str() {
        "create" => wb.create_scenario(name, o.positional.get(4).map_or("", String::as_str)).map_err(|e| format!("Branch create failed: {e}"))?,
        "checkout" => wb.checkout_scenario(name).map_err(|e| format!("Branch checkout failed: {e}"))?,
        "delete" => wb.history.delete_scenario(name).map_err(|e| format!("Branch delete failed: {e}"))?,
        other => return Err(format!("Unknown branch subcommand: {other} (list, create, checkout, delete)").into()),
    }
    aegis::save(&wb, &ks, Path::new(path), version)?;
    Ok(format!("Updated scenario branches in {path} (active: {})\n", wb.history.active_scenario()))
}

fn pending_drafts(wb: &Workbook) -> Vec<String> {
    wb.history.staging_branches(true).iter().map(|b| format!("    {} [{}] {} cell(s) - {}\n", b.name, b.author, b.overlay.len(), b.description)).collect()
}

/// `aegis draft <file.aegis> [list | show <name> | approve <name> [--reviewer N] | reject <name> [--reviewer N] [--reason T]]`
pub fn draft(o: &Opts) -> Result<String, Fail> {
    let path = arg(o, 1, "a .aegis file")?;
    let sub = o.positional.get(2).map_or("list".to_string(), |s| s.to_ascii_lowercase());
    let mut ks = KeyStore::new();
    let (mut wb, version) = load_aegis(path, &mut ks)?;
    if sub == "list" {
        let list = pending_drafts(&wb);
        return Ok(if list.is_empty() { "No drafts are waiting for approval\n".into() } else { format!("Drafts waiting for approval:\n{}", list.concat()) });
    }
    if !matches!(sub.as_str(), "show" | "approve" | "reject") {
        return Err(format!("Unknown draft subcommand: {sub} (list, show, approve, reject)").into());
    }
    let given = arg(o, 3, "the name of a draft")?;
    let name = if wb.history.staging(given).is_none() { format!("draft/{given}") } else { given.to_string() };
    let Some(b) = wb.history.staging(&name).cloned() else {
        return Err(format!("Draft not found: {given} (list them with: aegis draft {path})").into());
    };
    let state = if b.merged { "approved" } else { "rejected" };
    if (b.merged || b.rejected) && sub != "show" {
        return Err(format!("'{name}' was {state} before").into());
    }
    let who = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let reviewer = o.get("reviewer").map(str::to_string).or_else(|| who("USERNAME")).or_else(|| who("USER")).unwrap_or_else(|| "cli".into());
    match sub.as_str() {
        "show" => {
            let mut out = format!("{name} [{}] {}\n", b.author, b.description);
            if b.merged || b.rejected {
                let _ = writeln!(out, "  already {state}");
                return Ok(out);
            }
            let rep = wb.diff_branch(&name);
            if !rep.ok {
                return Err(rep.error.into());
            }
            let secret = wb.secret_results();
            let line = |e: &DiffEntry| {
                let hidden = wb.sheet(&e.sheet).is_some_and(|s| s.is_encrypted(e.at.col) || secret.has(s, e.at));
                let text = |st: &aegis_core::history::RawCellState| match st.exists {
                    false => "(empty)".to_string(),
                    true if hidden => "<REDACTED:ENCRYPTED>".to_string(),
                    true if st.is_formula => format!("{} [{}]", st.raw_input, st.value.display()),
                    true => st.value.display(),
                };
                format!("  {}!{}: {} -> {}\n", e.sheet, e.at.to_a1(), text(&e.before), text(&e.after))
            };
            let few = |out: &mut String, title: &str, list: &[DiffEntry]| {
                if !list.is_empty() {
                    let _ = writeln!(out, "{title}: {}", list.len());
                    list.iter().take(o.rows).for_each(|e| out.push_str(&line(e)));
                    if list.len() > o.rows {
                        let _ = writeln!(out, "  ... {} more (--rows N)", list.len() - o.rows);
                    }
                }
            };
            few(&mut out, "changed cells", &rep.direct);
            few(&mut out, "results that change with them", &rep.cascaded);
            Ok(out)
        }
        "approve" => {
            let broken = aegis_db::check_integrity(&wb, None).violations.len();
            let commit = wb.approve_branch(&name, &reviewer, false).map_err(|e| format!("Approve failed: {e}"))?;
            wb.recalc();
            let after = aegis_db::check_integrity(&wb, None).violations;
            let saved = save_back(&wb, &ks, path, version, o)?;
            let mut out = format!("approved '{name}': {} cell(s), commit {commit} by {reviewer}; saved {saved}\n", b.overlay.len());
            if after.len() > broken {
                let _ = writeln!(out, "note: the tables changed since the draft was made; {} integrity violation(s) now (aegis db check {saved})", after.len());
            }
            Ok(out)
        }
        _ => {
            wb.history.reject_branch(&name, &reviewer, o.get("reason").unwrap_or("rejected on the command line"))?;
            let saved = save_back(&wb, &ks, path, version, o)?;
            Ok(format!("rejected '{name}'; saved {saved}\n"))
        }
    }
}

pub fn diff(o: &Opts) -> Result<String, Fail> {
    let (lp, rp) = (arg(o, 1, "<left.aegis> <right.aegis>")?, arg(o, 2, "<left.aegis> <right.aegis>")?);
    let (l, _) = load_aegis(lp, &mut KeyStore::new())?;
    let (r, _) = load_aegis(rp, &mut KeyStore::new())?;
    let ls = l.capture_snapshot();
    let rep = diff_snapshots_3way(&ls, &ls, &r.capture_snapshot(), lp, lp, rp);
    let mut out = format!("Structural Diff: {lp} -> {rp}\n  changed cells: {}\n", rep.entries.len());
    for e in &rep.entries {
        let (content, style) = (!e.ours.content_equals(&e.theirs), !e.ours.style_equals(&e.theirs));
        let tag = match (content, style) {
            (true, true) => " [value+style]",
            (false, true) => " [style]",
            _ => "",
        };
        let _ = writeln!(out, "  {}!{}: {} -> {}{tag}", e.sheet, e.at.to_a1(), e.ours.summary(), e.theirs.summary());
    }
    Ok(out)
}

pub fn merge(o: &Opts) -> Result<String, Fail> {
    let need = "<base.aegis> <ours.aegis> <theirs.aegis> [--output F] [--strategy ours|theirs]";
    let (bp, op, tp) = (arg(o, 1, need)?, arg(o, 2, need)?, arg(o, 3, need)?);
    let strategy = match o.get("strategy").map(str::to_ascii_lowercase).as_deref() {
        None => None,
        Some("ours") => Some(MergeChoice::Ours),
        Some("theirs") => Some(MergeChoice::Theirs),
        Some(s) => return Err(format!("Unknown merge strategy (use ours or theirs): {s}").into()),
    };
    let (base, _) = load_aegis(bp, &mut KeyStore::new())?;
    let mut ks = KeyStore::new();
    let (mut ours, version) = load_aegis(op, &mut ks)?;
    let (theirs, _) = load_aegis(tp, &mut KeyStore::new())?;
    let res = ours.merge_workbooks(&base, &theirs, &BTreeMap::new(), "cli_merge", strategy);
    if !res.ok {
        let mut out = String::new();
        for c in &res.unresolved {
            let _ = writeln!(
                out,
                "  CONFLICT {}!{} | base={} | ours={} | theirs={}",
                c.sheet,
                c.at.to_a1(),
                c.base.summary(),
                c.ours.summary(),
                c.theirs.summary()
            );
        }
        let code = if res.unresolved.is_empty() { 1 } else { 2 };
        return Err(Fail { code, out, msg: format!("Merge failed: {}", res.error) });
    }
    let mut out = format!("3-Way Merge OK: auto-merged={}, resolved-conflicts={}\n", res.auto_merged, res.resolved_conflicts);
    if let Some(p) = o.get("output") {
        aegis::save(&ours, &ks, Path::new(p), version)?;
        let _ = writeln!(out, "Wrote merged workbook: {p}");
    }
    Ok(out)
}

pub fn sql(o: &Opts) -> Result<String, Fail> {
    let path = arg(o, 1, "<file> \"SELECT ...\"")?;
    let query = arg(o, 2, "<file> \"SELECT ...\"")?;
    let mut ks = KeyStore::new();
    let (mut wb, _) = load_any(Path::new(path), &mut ks)?;
    let opts = aegis_db::sql_options();
    let res = match o.get("bind") {
        Some(sheet) => wb.bind_query(sheet, query, &opts, "cli")?,
        None => sql::execute(&wb, query, &opts)?,
    };
    let mut grid = vec![res.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>()];
    grid.extend(res.rows.iter().map(|r| r.iter().map(|v| v.display()).collect()));
    let mut out = if o.csv_stdout {
        grid.iter().map(|r| r.iter().map(|c| aegis_io::csv::escape_field(c, true)).collect::<Vec<_>>().join(",") + "\n").collect()
    } else {
        render_grid(&grid, o.rows, false)
    };
    if !o.csv_stdout {
        let _ = writeln!(out, "({} row(s), {} scanned, {:.1} ms)", res.rows.len(), res.rows_scanned, res.elapsed_ms);
    }
    if let Some(sheet) = o.get("bind") {
        let version = if path.to_ascii_lowercase().ends_with(".aegis") { load_version(path) } else { aegis::Version::V3 };
        let target = save_back(&wb, &ks, path, version, o)?;
        let _ = writeln!(out, "bound the query to sheet '{sheet}' (it refreshes when the workbook recalculates); saved {target}");
    }
    Ok(out)
}

fn load_version(path: &str) -> aegis::Version {
    match std::fs::read(path) {
        Ok(b) if b.first() == Some(&b'{') => aegis::Version::V2,
        _ => aegis::Version::V3,
    }
}

pub fn pivot(o: &Opts) -> Result<String, Fail> {
    let path = Path::new(arg(o, 1, "a file")?);
    let mut ks = KeyStore::new();
    let (mut wb, _) = load_any(path, &mut ks)?;
    let sheet = o.need("sheet")?;
    let sh = wb.sheet(sheet).ok_or_else(|| format!("no sheet named '{sheet}'"))?;
    let (rows, cols) = sh.used_size();
    if rows == 0 || cols == 0 {
        return Err(format!("sheet '{sheet}' is empty").into());
    }
    let source = Area::new(CellCoord::new(0, 0), CellCoord::new(rows - 1, cols - 1));
    let field = |k: &str| o.get(k).unwrap_or("");
    let plan =
        PivotPlan { rows: o.need("by")?, cols: field("across"), values: o.need("values")?, filters: field("filter"), tabular: o.get("tabular").is_some() };
    let p = wb.plan_pivot(sheet, source, plan)?;
    let to = match o.get("to") {
        Some(t) => t.to_string(),
        None => (1..).map(|i| if i == 1 { "Pivot".to_string() } else { format!("Pivot{i}") }).find(|n| wb.sheet(n).is_none()).unwrap_or_default(),
    };
    wb.create_pivot(&to, p)?;
    match o.get("output") {
        Some(f) => {
            crate::save_any(&wb, &ks, Path::new(f), o)?;
            Ok(format!("wrote {f} with the pivot table on '{to}'\n"))
        }
        None => Ok(format!("{}(shown only, nothing was saved; --output F writes a workbook with the pivot table)\n", render_grid(&wb.grid(&to), o.rows, true))),
    }
}

/// `aegis iterate <file> [on|off] [--count N] [--delta X] [--output F]`
pub fn iterate(o: &Opts) -> Result<String, Fail> {
    let path = arg(o, 1, "a file")?;
    let mut ks = KeyStore::new();
    let (mut wb, _) = load_any(Path::new(path), &mut ks)?;
    let shown = |it: Iteration| {
        format!("iterative calculation: {} (at most {} times, until a change below {})\n", if it.on { "on" } else { "off" }, it.count, it.delta)
    };
    let mut it = wb.iteration();
    let word = o.positional.get(2).map(|w| w.to_ascii_lowercase());
    it.on = match word.as_deref() {
        Some("on") => true,
        Some("off") => false,
        Some(w) => return Err(format!("'{w}': write on or off").into()),
        None if o.get("count").is_none() && o.get("delta").is_none() => return Ok(shown(it)),
        None => true,
    };
    if let Some(n) = o.get("count") {
        it.count =
            n.parse().ok().filter(|n| (1..=MAX_COUNT).contains(n)).ok_or_else(|| format!("--count: '{n}' is not a whole number from 1 to {MAX_COUNT}"))?;
    }
    if let Some(d) = o.get("delta") {
        it.delta = d.parse().ok().filter(|d: &f64| *d >= 0.0 && d.is_finite()).ok_or_else(|| format!("--delta: '{d}' is not a number of 0 or more"))?;
    }
    wb.set_iteration(it);
    wb.restart_iterations();
    wb.recalc();
    let target = save_back(&wb, &ks, path, load_version(path), o)?;
    Ok(format!("{}saved {target}\n", shown(it)))
}

pub fn tidy(o: &Opts) -> Result<String, Fail> {
    let path = arg(o, 1, "a file")?;
    let sheet = o.need("sheet")?;
    let mut ks = KeyStore::new();
    let (mut wb, _) = load_any(Path::new(path), &mut ks)?;
    let ana = tidy::analyze(&wb, sheet)?;
    let mut out = format!(
        "Tidy analysis of '{}': {} title row(s) skipped, {} subtotal row(s), wide periods: {}, about {} tidy rows\n",
        ana.source_sheet,
        ana.skipped_title_rows.len(),
        ana.subtotal_rows.len(),
        if ana.wide_periods { "yes" } else { "no" },
        ana.estimated_tidy_rows
    );
    for s in &ana.subtotal_rows {
        let _ = writeln!(out, "  subtotal row {}: {}{}", s.source_row, s.label, if s.is_grand_total { " (grand total)" } else { "" });
    }
    if o.get("dry-run").is_some() {
        out.push_str("recipe:\n");
        out.push_str(&ana.recipe.to_json());
        return Ok(out);
    }
    let recipe = match o.get("recipe") {
        Some(f) => TidyRecipe::from_json(&std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?)?,
        None => ana.recipe.clone(),
    };
    let res = wb.tidy_apply(sheet, &recipe)?;
    let _ = writeln!(
        out,
        "wrote {} ({} rows) and {}; {} subtotal row(s) left out; grand total {}{}",
        res.tidy_sheet,
        res.tidy_rows_written,
        res.digest_sheet,
        res.subtotal_rows_excluded,
        res.tidy_grand_total,
        match res.raw_subtotal_grand_total {
            Some(t) if res.totals_match_exact => format!(" = report total {t} (exact)"),
            _ if !res.left_out_columns.is_empty() => format!(" (WITHOUT these columns: {})", res.left_out_columns.join(", ")),
            Some(t) => format!(" != report total {t} (columns {:?} differ)", res.mismatched_columns),
            None => String::new(),
        }
    );
    if !res.derived_columns.is_empty() {
        let _ = writeln!(out, "columns worked out from the periods, not repeated in the table: {}", res.derived_columns.join(", "));
    }
    let version = load_version(path);
    let target = save_back(&wb, &ks, path, version, o)?;
    let _ = writeln!(out, "saved {target}");
    Ok(out)
}

pub fn brief(o: &Opts) -> Result<String, Fail> {
    let path = arg(o, 1, "a file")?;
    let mut ks = KeyStore::new();
    let (wb, _) = load_any(Path::new(path), &mut ks)?;
    let sheet = match o.get("sheet") {
        Some(s) => s.to_string(),
        None => wb.sheets().first().map(|s| s.name.clone()).ok_or("the workbook has no sheets")?,
    };
    let p = profile_sheet(&wb, &sheet, &ProfileOptions::default())?;
    let sh = wb.sheet(&sheet).ok_or("no such sheet")?;
    let (layer, source, read_only) = tidy::sheet_layer(sh);
    let mut out = format!("{}: {} rows x {} columns ({:.1} ms), layer {}", p.sheet, p.rows, p.cols, p.elapsed_ms, layer.as_str());
    if !source.is_empty() {
        let _ = write!(out, " of '{source}'");
    }
    out.push_str(if read_only { ", read-only\n" } else { "\n" });
    for c in &p.columns {
        let unit = if c.unit.is_empty() { String::new() } else { format!(" [{}]", c.unit) };
        if c.encrypted {
            let _ = writeln!(out, "  {}{unit}: {}", c.name, c.badge);
            continue;
        }
        let _ = write!(out, "  {}{unit} ({}): {} values, {:.1}% missing, {} distinct", c.name, c.ty.as_str(), c.non_empty, c.missing_pct, c.distinct);
        if c.has_numeric_stats {
            let g = |v: f64| format!("{:.4}", v).trim_end_matches('0').trim_end_matches('.').to_string();
            let _ = write!(
                out,
                "; min {} q1 {} median {} q3 {} max {}; mean {} sd {}; outliers IQR {} MAD {}",
                g(c.min),
                g(c.q1),
                g(c.median),
                g(c.q3),
                g(c.max),
                g(c.mean),
                g(c.stddev),
                c.iqr_outliers,
                c.mad_outliers
            );
        } else if !c.top_values.is_empty() {
            let top: Vec<String> = c.top_values.iter().take(3).map(|t| format!("{} x{}", t.value, t.count)).collect();
            let _ = write!(out, "; top {}", top.join(", "));
        }
        out.push('\n');
    }
    let _ = writeln!(out, "duplicates: {} row(s) in {} cluster(s)", p.duplicate_rows, p.duplicate_clusters.len());
    for c in p.correlations.iter().take(5) {
        let _ = writeln!(out, "correlation {} ~ {}: r = {:.4} (n = {})", c.name_a, c.name_b, c.r, c.n);
    }
    let b = bloat_summary(sh);
    let _ = writeln!(out, "bloat: {} styled cells outside the data, {} slow formula(s)", b.ghost_style_cells, b.bottleneck_formulas);
    Ok(out)
}

pub fn xray(o: &Opts) -> Result<String, Fail> {
    let path = arg(o, 1, "a file")?;
    let sheet = o.need("sheet")?;
    let cell = o.need("cell")?;
    let at = CellCoord::from_a1(cell).ok_or_else(|| format!("bad cell address '{cell}'"))?;
    let depth = o.get("depth").map_or(Ok(6), |d| d.parse::<usize>().map_err(|_| format!("--depth: '{d}' is not a number")))?;
    let mut ks = KeyStore::new();
    let (wb, _) = load_any(Path::new(path), &mut ks)?;
    let l = wb.formula_lineage(sheet, at, depth, 2000).ok_or_else(|| format!("no sheet '{sheet}'"))?;
    let label = |k: &(String, CellCoord)| format!("{}!{}", k.0, k.1.to_a1());
    let input = wb.input(sheet, at).unwrap_or("");
    let mut out = format!("{} = {}  ({})\n", label(&l.center), wb.value(sheet, at).display(), if input.is_empty() { "empty" } else { input });
    if let Some(us) = l.center_eval_us {
        let _ = writeln!(out, "  last recalculation: {us:.1} us");
    }
    for (title, list) in [("precedents", &l.precedents), ("dependents", &l.dependents)] {
        let _ = writeln!(out, "{title} ({}):", list.len());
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
            let _ = writeln!(out, "  {}{}  {shown}", "  ".repeat(n.depth - 1), n.label);
        }
    }
    if !l.cycle_path.is_empty() {
        let path: Vec<String> = l.cycle_path.iter().map(label).collect();
        let _ = writeln!(out, "{}: {}", if l.in_cycle { "cycle through this cell" } else { "cycle downstream" }, path.join(" -> "));
    }
    if l.truncated {
        out.push_str("(lists cut at 2000 cells)\n");
    }
    if let Some(d) = wb.debug_formula(sheet, at).filter(|d| !d.trace.is_empty()) {
        out.push_str("evaluation trace:\n");
        for s in &d.trace {
            let _ = writeln!(out, "  {:>3} {:<11} {:<24} -> {}", s.pc, s.opcode, s.detail, s.stack_top);
        }
    }
    Ok(out)
}

pub fn wasm(o: &Opts) -> Result<String, Fail> {
    let path = arg(o, 1, "a .aegis file")?;
    let sub = o.positional.get(2).map_or("list".to_string(), |s| s.to_ascii_lowercase());
    let mut ks = KeyStore::new();
    let (mut wb, version) = load_aegis(path, &mut ks)?;
    let msg = match sub.as_str() {
        "list" => {
            let mut out = String::new();
            for m in wb.wasm.modules() {
                let funcs: Vec<&str> = m.exports.keys().map(String::as_str).collect();
                let _ = writeln!(out, "module {} ({} bytes, sha256 {}): {}", m.name, m.binary.len(), &m.sha256[..16], funcs.join(", "));
            }
            for u in wb.wasm.udfs() {
                let _ = writeln!(
                    out,
                    "=WASM.{}(...) -> {}::{} [{}]{}",
                    u.name,
                    u.module,
                    u.func,
                    u.abi.as_str(),
                    if u.description.is_empty() { String::new() } else { format!(" {}", u.description) }
                );
            }
            if out.is_empty() {
                out.push_str("no WASM modules\n");
            }
            return Ok(out);
        }
        "add" => {
            let name = arg(o, 3, "a module name and a .wasm file")?;
            let file = arg(o, 4, "a module name and a .wasm file")?;
            let bytes = aegis_security::fs::read_limited(Path::new(file), 16 << 20)?;
            wb.wasm.register_module(name, &bytes)?;
            format!("added module '{name}' ({} bytes)", bytes.len())
        }
        "udf" => {
            let need = "<NAME> <module> <func> [--abi f64|decimal]";
            let (name, module, func) = (arg(o, 3, need)?, arg(o, 4, need)?, arg(o, 5, need)?);
            let abi = match o.get("abi") {
                Some(a) => WasmAbi::parse(a).ok_or_else(|| format!("--abi must be f64 or decimal (got '{a}')"))?,
                None => WasmAbi::Float64,
            };
            wb.wasm.register_udf(name, module, func, abi, o.get("description").unwrap_or(""))?;
            format!("=WASM.{}(...) now calls {module}::{func}", name.to_ascii_uppercase())
        }
        "remove" => {
            let name = arg(o, 3, "a module or UDF name")?;
            if !wb.wasm.unregister_module(name) && !wb.wasm.unregister_udf(name) {
                return Err(format!("no WASM module or UDF named '{name}'").into());
            }
            format!("removed '{name}'")
        }
        other => return Err(format!("Unknown wasm subcommand: {other} (list, add, udf, remove)").into()),
    };
    wb.recalc();
    aegis::save(&wb, &ks, Path::new(path), version)?;
    Ok(format!("{msg}; saved {path}\n"))
}
