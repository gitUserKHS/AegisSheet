//! Package manager (`pkg`), relational database (`db`) and BI dashboard (`bi`) CLI commands.

use crate::{column_arg, load_any, render_grid, Fail, Opts};
use aegis_core::history::CLI_AUTHOR;
use aegis_core::present::ChartKind;
use aegis_core::value::{parse_input, Value};
use aegis_core::Workbook;
use aegis_io::aegis;
use aegis_packages::{signing, InstallPolicy, PackageStore};
use aegis_security::KeyStore;
use std::fmt::Write as _;
use std::path::Path;

fn arg<'a>(o: &'a Opts, i: usize, what: &str) -> Result<&'a str, String> {
    o.positional.get(i).map(String::as_str).ok_or_else(|| format!("{} needs {what}", o.positional[0]))
}

fn load_aegis(path: &str, ks: &mut KeyStore) -> Result<(Workbook, aegis::Version), String> {
    let (wb, rep) = aegis::load(Path::new(path), ks).map_err(|e| format!("Load failed ({path}): {e}"))?;
    Ok((wb, if rep.version == 2 { aegis::Version::V2 } else { aegis::Version::V3 }))
}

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

fn store_from(o: &Opts) -> PackageStore {
    match o.get("store") {
        Some(dir) => PackageStore::at(dir),
        None => PackageStore::default_store(),
    }
}

/// `aegis pkg [list | install <bundle.zip> | uninstall <id> | keygen | trust <publisher> <pubkey>]`
pub fn pkg(o: &Opts) -> Result<String, Fail> {
    let sub = o.positional.get(1).map_or("list".to_string(), |s| s.to_ascii_lowercase());
    let store = store_from(o);
    match sub.as_str() {
        "list" => {
            let pkgs = store.list_installed();
            let trust = store.load_trust_store();
            let mut out = format!("Package store: {}\n", store.root().display());
            if pkgs.is_empty() {
                out.push_str("  (no third-party packages installed)\n");
            } else {
                for p in pkgs {
                    let _ = writeln!(out, "  {} {} [{}] — {}", p.manifest.id, p.manifest.version, p.manifest.kind.as_str(), p.manifest.name);
                    let _ = writeln!(out, "    {}", p.security_notice_ko());
                    if !p.manifest.functions.is_empty() {
                        let names: Vec<&str> = p.manifest.functions.iter().map(|f| f.name.as_str()).collect();
                        let _ = writeln!(out, "    functions: {}", names.join(", "));
                    }
                    if !p.manifest.commands.is_empty() {
                        let names: Vec<&str> = p.manifest.commands.iter().map(|c| c.id.as_str()).collect();
                        let _ = writeln!(out, "    commands: {}", names.join(", "));
                    }
                }
            }
            if !trust.keys().is_empty() {
                let _ = writeln!(out, "\nTrusted publisher keys ({}):", trust.keys().len());
                for (k, publisher) in trust.keys() {
                    let _ = writeln!(out, "  {publisher}: {k}");
                }
            }
            Ok(out)
        }
        "install" => {
            let zip_path = arg(o, 2, "<bundle.zip>")?;
            let policy =
                InstallPolicy { allow_untrusted: o.get("allow-untrusted").is_some(), auto_consent: o.get("consent-all").is_some(), ..Default::default() };
            let zip_bytes = aegis_security::fs::read_limited(Path::new(zip_path), aegis_packages::store::MAX_PACKAGE_UNPACKED)?;
            let inst = store.install_zip(&zip_bytes, &policy)?;
            let mut out = format!("installed {} {} ({})\n", inst.manifest.id, inst.manifest.version, inst.manifest.kind.as_str());
            let _ = writeln!(out, "  {}", inst.security_notice_ko());
            let _ = writeln!(out, "  location: {}", inst.dir.display());
            Ok(out)
        }
        "uninstall" => {
            let id = arg(o, 2, "<package-id>")?;
            if store.uninstall(id)? {
                Ok(format!("uninstalled '{id}'\n"))
            } else {
                Err(Fail::from(format!("package '{id}' is not installed")))
            }
        }
        "keygen" => {
            let (sk, vk) = signing::generate_keypair()?;
            let pub_hex = signing::public_key_hex(&vk);
            let sec_hex = signing::secret_key_hex(&sk);
            let fp = signing::key_fingerprint(&vk);
            Ok(format!(
                "Ed25519 publisher keypair generated:\n  fingerprint: {fp}\n  public_key:  {pub_hex}\n  secret_key:  {sec_hex}\nKeep secret_key private; add public_key to trust stores via `aegis pkg trust <publisher> <public_key>`.\n"
            ))
        }
        "trust" => {
            let publisher = arg(o, 2, "<publisher>")?;
            let pubkey = arg(o, 3, "<public-key-hex>")?;
            let mut trust = store.load_trust_store();
            let canon = trust.trust(publisher, pubkey)?;
            store.save_trust_store(&trust)?;
            Ok(format!("trusted publisher '{publisher}' ({canon})\n"))
        }
        other => Err(Fail::from(format!("unknown pkg subcommand '{other}' (use list, install, uninstall, keygen, trust)"))),
    }
}

const DB_USAGE: &str = "check|tables|query|write|make-table|report|group-report|import|export";

/// `--param name=value` pairs, typed like cell input.
fn parameters(o: &Opts) -> Result<Vec<(String, Value)>, String> {
    o.params
        .iter()
        .map(|p| {
            let (name, value) = p.split_once('=').ok_or_else(|| format!("--param needs name=value (got '{p}')"))?;
            Ok((name.trim().to_string(), parse_input(value)))
        })
        .collect()
}

fn notes(out: &mut String, list: &[String]) {
    for n in list {
        let _ = writeln!(out, "note: {n}");
    }
}

/// `aegis db <subcommand> <file.aegis> ...`
pub fn db(o: &Opts) -> Result<String, Fail> {
    let sub = arg(o, 1, DB_USAGE)?.to_ascii_lowercase();
    let path = arg(o, 2, "<file.aegis>")?;
    match sub.as_str() {
        "tables" => {
            let mut ks = KeyStore::new();
            let (wb, _) = load_any(Path::new(path), &mut ks)?;
            let schema = aegis_db::load_schema(&wb);
            let mut out = String::new();
            for t in &schema.tables {
                let columns: Vec<String> = t.columns.iter().map(|c| format!("{} {}", c.name, c.ty.as_str())).collect();
                let _ = writeln!(out, "table {} ({})", t.sheet, columns.join(", "));
                if !t.primary_key.is_empty() {
                    let _ = writeln!(out, "  primary key ({})", t.primary_key.join(", "));
                }
                for fk in &t.foreign_keys {
                    let _ = writeln!(
                        out,
                        "  ({}) -> {} ({}) on delete {} on update {}",
                        fk.columns.join(", "),
                        fk.ref_sheet,
                        fk.ref_columns.join(", "),
                        fk.on_delete.as_str(),
                        fk.on_update.as_str()
                    );
                }
            }
            for q in &schema.queries {
                let _ = writeln!(out, "query {}: {}", q.name, q.sql.split_whitespace().collect::<Vec<_>>().join(" "));
            }
            if out.is_empty() {
                out.push_str("(no DB tables or saved queries)\n");
            }
            Ok(out)
        }
        "import" => {
            let source = arg(o, 3, "<database.accdb|.mdb|.sqlite>")?;
            let target = o.get("output").unwrap_or(path);
            if !target.to_ascii_lowercase().ends_with(".aegis") {
                return Err(Fail::from("the table definitions can only be kept in an .aegis file"));
            }
            let mut ks = KeyStore::new();
            let (mut wb, version) = if Path::new(path).exists() { load_aegis(path, &mut ks)? } else { (Workbook::empty(), aegis::Version::V3) };
            // the password of an encrypted Access file comes from the environment, never the command line
            let password = std::env::var(o.get("db-pass-env").unwrap_or("AEGIS_DB_PASSWORD")).ok();
            let imported = aegis_db::import_database(&wb, Path::new(source), password.as_deref())?;
            if imported.changes.new_sheets.is_empty() {
                return Err(Fail::from("the database holds no tables"));
            }
            let before = wb.clone();
            imported.apply(&mut wb)?;
            let file = Path::new(source).file_name().map_or(source.into(), |n| n.to_string_lossy());
            wb.record_since(&before, CLI_AUTHOR, &format!("Import {file}: {}", imported.summary()), "aegis db import");
            aegis::save(&wb, &ks, Path::new(target), version)?;
            let mut out = format!("imported {}; saved {target}\n", imported.summary());
            notes(&mut out, &imported.notes);
            Ok(out)
        }
        "export" => {
            let target = arg(o, 3, "<out.sqlite>")?;
            if Path::new(target).exists() && o.get("force").is_none() {
                return Err(Fail::from(format!("{target} already exists (use --force to replace it)")));
            }
            let mut ks = KeyStore::new();
            let (wb, _) = load_any(Path::new(path), &mut ks)?;
            let list = aegis_db::export_sqlite(&wb, Path::new(target))?;
            let mut out = format!("wrote {target}\n");
            notes(&mut out, &list);
            Ok(out)
        }
        "make-table" => {
            let sql = arg(o, 3, "\"SELECT ... INTO NewTable FROM ...\"")?;
            let mut ks = KeyStore::new();
            let (mut wb, ver) = load_aegis(path, &mut ks)?;
            let changes = aegis_db::make_table(&wb, sql, &parameters(o)?)?;
            let before = wb.clone();
            changes.apply(&mut wb)?;
            wb.record_since(&before, CLI_AUTHOR, &format!("Make table: {}", crate::script_cmd::describe(&changes)), sql.trim());
            let saved = save_back(&wb, &ks, path, ver, o)?;
            Ok(format!("made {}; saved {saved}\n", crate::script_cmd::describe(&changes)))
        }
        "group-report" => {
            let source = o.need("source")?;
            let group = o.need("group")?;
            let totals: Vec<String> = o.get("total").map_or_else(Vec::new, |t| t.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect());
            let mut ks = KeyStore::new();
            let (mut wb, ver) = load_aegis(path, &mut ks)?;
            let changes = aegis_db::grouped_report(&wb, source, group, &totals, o.get("out-sheet").unwrap_or("Report"))?;
            let before = wb.clone();
            changes.apply(&mut wb)?;
            let how = format!("records of {source} grouped by {group}");
            wb.record_since(&before, CLI_AUTHOR, &format!("Group report: {}", crate::script_cmd::describe(&changes)), &how);
            let saved = save_back(&wb, &ks, path, ver, o)?;
            Ok(format!("report: {}; saved {saved}\n", crate::script_cmd::describe(&changes)))
        }
        "check" => {
            let mut ks = KeyStore::new();
            let (wb, _) = load_any(Path::new(path), &mut ks)?;
            let rep = aegis_db::check_integrity(&wb, o.get("table"));
            let mut out = format!("DB integrity: {} table(s), {} row(s) checked\n", rep.tables_checked, rep.rows_checked);
            if rep.ok {
                out.push_str("  OK (0 violations)\n");
                Ok(out)
            } else {
                for v in &rep.violations {
                    let _ = writeln!(out, "  [{}] {} row {}: {}", v.constraint, v.table, v.row, v.message);
                }
                Err(Fail { code: 2, out, msg: format!("{} integrity violation(s)", rep.violations.len()) })
            }
        }
        "query" => {
            let sql_or_name = arg(o, 3, "<saved-query-or-sql>")?;
            let mut ks = KeyStore::new();
            let (wb, _) = load_any(Path::new(path), &mut ks)?;
            let res = aegis_db::run_query(&wb, sql_or_name, &parameters(o)?)?;
            let mut grid: Vec<Vec<String>> = vec![res.columns.clone()];
            for row in &res.rows {
                grid.push(row.iter().map(|v| v.display()).collect());
            }
            if o.csv_stdout {
                let mut out = String::new();
                for r in &grid {
                    let cells: Vec<String> =
                        r.iter().map(|c| if c.contains([',', '"', '\n', '\r']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c.clone() }).collect();
                    let _ = writeln!(out, "{}", cells.join(","));
                }
                Ok(out)
            } else {
                Ok(render_grid(&grid, o.rows, true))
            }
        }
        "write" => {
            let sql = arg(o, 3, "\"INSERT|UPDATE|DELETE ...\"")?;
            let mut ks = KeyStore::new();
            let (mut wb, ver) = load_aegis(path, &mut ks)?;
            let outcome = aegis_db::stage_sql_write_with(&mut wb, sql, &parameters(o)?, CLI_AUTHOR)?;
            let saved = save_back(&wb, &ks, path, ver, o)?;
            let name = &outcome.branch_name;
            Ok(format!(
                "staged DB write onto draft branch '{name}' ({} row(s), {} cell(s)); saved {saved}\n  {}\n  \
                 aegis draft {saved} show {name}\n  aegis draft {saved} approve {name}\n",
                outcome.affected_rows, outcome.staged_cells, outcome.summary
            ))
        }
        "report" => {
            let sheet = o.need("sheet")?;
            let group_col = column_arg(o.need("group")?)?;
            let value_col = column_arg(o.need("value")?)?;
            let out_sheet = o.get("out-sheet").unwrap_or("DBReport");
            let mut ks = KeyStore::new();
            let (mut wb, ver) = load_aegis(path, &mut ks)?;
            let before = wb.clone();
            let msg = aegis_db::create_report(&mut wb, sheet, group_col, value_col, out_sheet, ChartKind::Column)?;
            wb.record_since(&before, CLI_AUTHOR, &format!("Report: {msg}"), &format!("aegis db report over {sheet}"));
            let saved = save_back(&wb, &ks, path, ver, o)?;
            Ok(format!("{msg}; saved {saved}\n"))
        }
        other => Err(Fail::from(format!("unknown db subcommand '{other}' (use {DB_USAGE})"))),
    }
}

/// `aegis bi refresh <file.aegis> [--sheet Dashboard] [--slicer ID --select a,b] [--output F]`
pub fn bi(o: &Opts) -> Result<String, Fail> {
    let sub = arg(o, 1, "refresh")?.to_ascii_lowercase();
    let path = arg(o, 2, "<file.aegis>")?;
    if sub != "refresh" {
        return Err(Fail::from(format!("unknown bi subcommand '{sub}' (use refresh)")));
    }
    let mut ks = KeyStore::new();
    let (mut wb, ver) = load_aegis(path, &mut ks)?;
    let target_sheet = o.get("sheet").map(str::to_string).or_else(|| aegis_bi::dashboard_sheets(&wb).into_iter().next());
    let rep = if let Some(slicer_id) = o.get("slicer") {
        let dash = target_sheet.as_deref().ok_or("no BI dashboard sheet found")?;
        let selected: Vec<String> = match o.get("select") {
            Some("*") | Some("") | None => Vec::new(),
            Some(list) => list.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
        };
        aegis_bi::apply_slicer(&mut wb, dash, slicer_id, selected)?
    } else if let Some(ref dash) = target_sheet {
        aegis_bi::refresh_dashboard(&mut wb, dash)?
    } else {
        aegis_bi::refresh_all_dashboards(&mut wb)
    };

    let mut out = format!("BI refreshed: {} dashboard(s), {} slicer(s), {} KPI card(s)\n", rep.dashboards_refreshed, rep.slicers_applied, rep.kpis_updated);
    for sh in aegis_bi::dashboard_sheets(&wb) {
        if let Some(spec) = aegis_bi::load_dashboard(&wb, &sh) {
            let _ = writeln!(out, "== {} ({}) ==", sh, spec.title);
            for c in &spec.kpi_cards {
                match &c.cached_delta {
                    Some(d) => {
                        let _ = writeln!(out, "  KPI [{}]: {}  ({})", c.title, c.cached_value, d);
                    }
                    None => {
                        let _ = writeln!(out, "  KPI [{}]: {}", c.title, c.cached_value);
                    }
                }
            }
            for sl in &spec.slicers {
                let sel = if sl.selected.is_empty() { "전체".to_string() } else { sl.selected.join(", ") };
                let _ = writeln!(out, "  Slicer [{} / {}]: {}", sl.id, sl.title, sel);
            }
        }
    }
    if o.get("output").is_some() || o.get("slicer").is_some() {
        let saved = save_back(&wb, &ks, path, ver, o)?;
        let _ = writeln!(out, "saved {saved}");
    }
    Ok(out)
}
