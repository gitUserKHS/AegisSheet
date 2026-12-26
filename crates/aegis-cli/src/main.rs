//! `aegis` command line: evaluate formulas, run workbook scripts and STEM templates, open and
//! convert .aegis / .xlsx / CSV / JSONL files, encrypt columns, scan for PII, export audit trails.
//!
//! ```text
//! aegis eval "=ODE.SOLVE(\"dx/dt = -k*x\", \"x=1\", 5, 0.5, \"RK4\", \"k=0.3\")"
//! aegis book model.txt [--csv DIR] [--rows N]
//! aegis template stem [--csv DIR] [--rows N]
//! aegis convert data.xlsx data.aegis
//! aegis encrypt data.aegis --sheet Sheet1 --col B --key hr
//! ```

use aegis_core::formula::{guide, registry};
use aegis_core::packages::PackageSet;
use aegis_core::{CellCoord, Value, Workbook};
use aegis_io::{aegis, audit, csv, jsonl, xlsx};
use aegis_security::{keystore, pii, KeyStore};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
AegisSheet 2 (Rust) — spreadsheet engine with a STEM toolkit

USAGE:
  aegis eval <formula> [--csv] [--rows N]   evaluate one formula (arrays print as a table)
  aegis book <script> [--csv DIR] [--rows N] run a workbook script and print every sheet
  aegis template [stem|db|bi] [--output F] [--csv DIR] [--rows N]
                                             build a STEM, DB or BI template workbook
  aegis functions [STEM|ECON|DB|BI|STATA|MATLAB|EXCEL]
                                             list the available functions (--packages/--profile filters)
  aegis function <NAME>                      signature, category and a worked example with its result

FILES (.aegis, .xlsx/.xlsm, .csv, .jsonl/.ndjson, .accdb/.mdb, .sqlite/.db, .txt script):
  aegis open <file> [--sheet S] [--rows N]   load a file and print its sheets
  aegis convert <in> <out> [--sheet S] [--v2] [--include-decrypted] [--fail-on-formula-loss]
                                             convert between formats (by extension); .aegis is
                                             written as v3 (ZIP) unless --v2; with
                                             --fail-on-formula-loss an .xlsx whose formulas this
                                             engine cannot run is not converted (exit 2)
  aegis import-jsonl <in.jsonl> [--sheet S] [--no-flatten] [--sql \"SELECT ...\"] [--sql-sheet S]
             [--output F]                    stream-import JSONL/NDJSON, optionally bind a SQL view
  aegis encrypt <file.aegis> --sheet S --col B --key ID [--header-row N | --no-header] [--output F]
                                             encrypt a column with AES-256-GCM (a new key ID is
                                             created from the passphrase); a first cell that is
                                             clearly the column's title stays readable
  aegis decrypt <file.aegis> --sheet S --col B [--output F]
                                             turn an encrypted column back into plaintext
  aegis pii <file> [--sheet S]               find columns holding personal data or secrets
  aegis audit <file.aegis> [--format json|csv] [--actor User|AI|System] [--output F]
                                             export the edit history (encrypted values redacted)

DATA QUALITY AND PERFORMANCE:
  aegis validate-schema <schema.json> <data> [--sheet S] [--output F] [--report F.json]
                                             check a column contract; rows that break it move to
                                             _Quarantine_<Sheet> (exit 0 valid, 2 violations, 1 error)
  aegis optimize <file> [--dry-run] [--output F]
                                             remove ghost styles and bloat, rewrite slow formulas;
                                             applied only when every value stays the same
  aegis bench [--size N]                     2,000,000-row benchmark and engine showcase

VERSIONS AND ANALYSIS:
  aegis branch <file.aegis> [list | create <name> [desc] | checkout <name> | delete <name>]
                                             scenario branches stored inside the workbook
  aegis draft <file.aegis> [list | show <name> | approve <name> [--reviewer N] | reject <name> [--reviewer N] [--reason T]]
                                             changes waiting for approval (db write, AI agents)
  aegis diff <left.aegis> <right.aegis>      cell-by-cell diff (values, formulas, styles)
  aegis merge <base.aegis> <ours.aegis> <theirs.aegis> [--output F] [--strategy ours|theirs]
                                             3-way merge (exit 2 on unresolved conflicts)
  aegis sql <file> \"SELECT ...\" [--csv] [--bind SHEET [--output F]]
                                             query sheets as tables; --bind writes the result to a
                                             sheet that refreshes on recalculation
  aegis tidy <file> --sheet S [--dry-run] [--recipe F.json] [--output F]
                                             turn a report (titles, merged headers, subtotals, wide
                                             months) into a tidy table and check the totals
  aegis pivot <file> --sheet S --by a,b [--across c] --values sum:x,average:y [--filter d=label]
             [--tabular] [--to SHEET] [--output F]
                                             pivot table on a new sheet (sum, count, average, max,
                                             min, product, countNums, stdDev, stdDevp, var, varp);
                                             it stays live and is kept in .aegis and .xlsx files
  aegis brief <file> [--sheet S]             data profile: types, missing values, quartiles,
                                             outliers, duplicates, correlations
  aegis xray <file> --sheet S --cell A1 [--depth N]
                                             formula lineage, cycles and an evaluation trace
  aegis iterate <file> [on|off] [--count N] [--delta X] [--output F]
                                             calculate circular references again and again until they
                                             settle (100 times, a change below 0.001), as Excel does
  aegis wasm <file.aegis> [list | add <name> <f.wasm> | udf <NAME> <module> <func> [--abi f64|decimal]
             | remove <name>]                sandboxed WebAssembly functions (=WASM.NAME(...))
  aegis pkg [list | install <bundle.zip> [--allow-untrusted] [--consent-all] | uninstall <id>
             | keygen | trust <publisher> <pubkey>]
                                             manage third-party WASM and process packages
  aegis db <sub> <file.aegis> ...            Access-style database (package db):
             check | tables                  integrity of keys and types; list tables and saved queries
             query <name-or-sql> [--param n=v]...
                                             select / crosstab (TRANSFORM...PIVOT) queries, Access syntax
             write \"<SQL>\" [--param n=v]...  INSERT / UPDATE / DELETE, checked and staged on a draft branch
             make-table \"SELECT .. INTO T ..\" a query result as a new sheet
             report --sheet S --group C --value C            pivot and chart
             group-report --source T --group col --total a,b records grouped with subtotals
             import <db.accdb|.mdb|.sqlite>  add the tables, keys, relations and queries of a database
                                             (password: AEGIS_DB_PASSWORD or --db-pass-env NAME)
             export <out.sqlite> [--force]   write the tables to SQLite
  aegis stata (<script.do> | --code \"...\") [--book F] [--sheet S] [--save | --output F]
                                             Stata-style statistics (package stata)
  aegis matlab (<script.m> | --code \"...\") [--book F] [--sheet S] [--save | --output F]
                                             MATLAB-style matrix language (package matlab); scripts
                                             may read and write files only in their own folder
  aegis bi refresh <file.aegis> [--sheet S] [--slicer ID --select a,b] [--output F]
                                             apply BI slicers and refresh KPI cards / charts / pivots

  Passphrases are read from the environment variable AEGIS_PASSPHRASE (or --pass-env NAME),
  never from the command line.

SCRIPT FORMAT (aegis book):
  [Sheet name]            start or select a sheet
  A1: 1.5                 set a cell (numbers, TRUE, 2026-01-31, text)
  B1: =A1*2               formulas start with '='
  Other!C3: 'text         a leading ' keeps text as text; Sheet! targets another sheet
  name rate: 0.05         define a workbook name
  # comment
";

mod more;
mod pkg_cmd;
mod script_cmd;
mod tools;

fn register_all_providers() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        aegis_stem_fns::register_default();
        aegis_econ::register_default();
        aegis_db::register_default();
        aegis_bi::register_default();
        aegis_stata::register_default();
        aegis_matlab::register_default();
        let _ = aegis_packages::PackageStore::default_store().register_installed_wasm_default(aegis_core::wasm::WasmPolicy::default());
    });
}

fn main() -> ExitCode {
    register_all_providers();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Ok(out) => {
            say(&out);
            ExitCode::SUCCESS
        }
        Err(f) => {
            say(&f.out);
            let _ = writeln!(std::io::stderr(), "error: {}", f.msg);
            ExitCode::from(f.code)
        }
    }
}

/// Prints a command's output. A reader that stops early (`| head`) is no error.
fn say(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|_| out.flush());
}

/// The part of the usage text about one command.
fn usage_of(cmd: &str) -> Option<String> {
    let mut out = String::new();
    let mut on = false;
    for l in USAGE.lines() {
        match l.strip_prefix("  aegis ") {
            Some(rest) => on = rest.trim_start_matches('(').split([' ', '|', ')']).next() == Some(cmd),
            None => on &= l.starts_with("    "),
        }
        if on {
            out.push_str(l);
            out.push('\n');
        }
    }
    (!out.is_empty()).then(|| format!("USAGE:\n{out}"))
}

/// A failed command: the exit code, what it printed before failing and the error message.
#[derive(Debug)]
struct Fail {
    code: u8,
    out: String,
    msg: String,
}

impl From<String> for Fail {
    fn from(msg: String) -> Fail {
        Fail { code: 2, out: String::new(), msg }
    }
}

impl From<&str> for Fail {
    fn from(msg: &str) -> Fail {
        Fail::from(msg.to_string())
    }
}

fn dispatch(args: &[String]) -> Result<String, Fail> {
    if let [cmd, rest @ ..] = args {
        let asked = |a: Option<&String>| a.is_some_and(|a| a == "--help" || a == "-h");
        if asked(rest.first()) || asked(rest.last()) {
            return Ok(usage_of(&cmd.to_ascii_lowercase()).unwrap_or_else(|| USAGE.to_string()));
        }
    }
    let o = parse_opts(args)?;
    match o.positional.first().map(String::as_str) {
        Some("branch") => more::branch(&o),
        Some("draft") => more::draft(&o),
        Some("diff") => more::diff(&o),
        Some("merge") => more::merge(&o),
        Some("sql") => more::sql(&o),
        Some("tidy") => more::tidy(&o),
        Some("pivot") => more::pivot(&o),
        Some("brief") => more::brief(&o),
        Some("xray") => more::xray(&o),
        Some("iterate") => more::iterate(&o),
        Some("wasm") => more::wasm(&o),
        Some("validate-schema") => tools::validate_schema(&o),
        Some("optimize") => tools::optimize(&o),
        Some("import-jsonl") => tools::import_jsonl(&o),
        Some("bench") => tools::bench(&o),
        Some("pkg") => pkg_cmd::pkg(&o),
        Some("db") => pkg_cmd::db(&o),
        Some("bi") => pkg_cmd::bi(&o),
        Some("stata" | "matlab") => script_cmd::script(&o),
        _ => Ok(run(args)?),
    }
}

struct Opts {
    csv: Option<PathBuf>,
    csv_stdout: bool,
    rows: usize,
    positional: Vec<String>,
    /// `--name value` options and `--switch` flags (value "1")
    named: HashMap<String, String>,
    /// every `--param name=value`
    params: Vec<String>,
}

impl Opts {
    fn get(&self, k: &str) -> Option<&str> {
        self.named.get(k).map(String::as_str)
    }

    fn need(&self, k: &str) -> Result<&str, String> {
        self.get(k).ok_or_else(|| format!("--{k} is required"))
    }
}

const SWITCHES: &[&str] =
    &["v2", "include-decrypted", "dry-run", "no-flatten", "fail-on-formula-loss", "allow-untrusted", "consent-all", "save", "force", "no-header", "tabular"];

/// Options followed by a value, apart from `--csv`, `--rows` and `--param`.
const VALUES: &[&str] = &[
    "abi",
    "across",
    "actor",
    "bind",
    "book",
    "by",
    "cell",
    "code",
    "col",
    "count",
    "db-pass-env",
    "delta",
    "depth",
    "description",
    "filter",
    "format",
    "group",
    "header-row",
    "key",
    "out-sheet",
    "output",
    "package-formulas",
    "packages",
    "pass-env",
    "profile",
    "reason",
    "recipe",
    "report",
    "reviewer",
    "select",
    "sheet",
    "size",
    "slicer",
    "source",
    "sql",
    "sql-sheet",
    "store",
    "strategy",
    "table",
    "to",
    "total",
    "value",
    "values",
];

/// The message for an option no command has: a mistyped `--shet` must not go unnoticed.
fn unknown_option(name: &str) -> String {
    let distance = |known: &str| {
        let (a, b): (Vec<char>, Vec<char>) = (name.chars().collect(), known.chars().collect());
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.iter().enumerate() {
            let mut corner = std::mem::replace(&mut row[0], i + 1);
            for (j, y) in b.iter().enumerate() {
                let above = row[j + 1];
                row[j + 1] = (corner + usize::from(x != y)).min(above + 1).min(row[j] + 1);
                corner = above;
            }
        }
        row[b.len()]
    };
    let known = SWITCHES.iter().chain(VALUES).chain(&["csv", "rows", "param"]);
    match known.map(|k| (distance(k), k)).min().filter(|(d, k)| *d <= 2 && *d < k.len()) {
        Some((_, k)) => format!("unknown option --{name} (did you mean --{k}?)"),
        None => format!("unknown option --{name} (`aegis help` lists the options)"),
    }
}

fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { csv: None, csv_stdout: false, rows: 40, positional: Vec::new(), named: HashMap::new(), params: Vec::new() };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" if i == 0 => o.positional.push("help".into()),
            "--version" if i == 0 => o.positional.push("version".into()),
            "--csv" => match args.get(i + 1).filter(|a| !a.starts_with("--")) {
                Some(dir) if o.positional.first().map(String::as_str) != Some("eval") => {
                    o.csv = Some(PathBuf::from(dir));
                    i += 1;
                }
                _ => o.csv_stdout = true,
            },
            "--rows" => {
                let n = args.get(i + 1).ok_or("--rows needs a number")?;
                o.rows = n.parse().map_err(|_| format!("--rows: '{n}' is not a number"))?;
                i += 1;
            }
            "--param" => {
                o.params.push(args.get(i + 1).ok_or("--param needs name=value")?.clone());
                i += 1;
            }
            a if a.starts_with("--") && a.len() > 2 => {
                let k = a[2..].to_string();
                if SWITCHES.contains(&k.as_str()) {
                    o.named.insert(k, "1".into());
                } else if !VALUES.contains(&k.as_str()) {
                    return Err(unknown_option(&k));
                } else {
                    let v = args.get(i + 1).ok_or_else(|| format!("{a} needs a value"))?;
                    o.named.insert(k, v.clone());
                    i += 1;
                }
            }
            a => o.positional.push(a.to_string()),
        }
        i += 1;
    }
    Ok(o)
}

fn run(args: &[String]) -> Result<String, String> {
    register_all_providers();
    let o = parse_opts(args)?;
    let prev_vis = if let Some(spec) = o.get("packages").or_else(|| o.get("profile")) {
        let pkgs = PackageSet::parse(spec);
        registry::set_default_visible_packages(Some(pkgs.to_visible_set(registry::default_third_party_package_ids())));
        true
    } else {
        false
    };
    let result = run_inner(&o);
    if prev_vis {
        registry::set_default_visible_packages(None);
    }
    result
}

fn run_inner(o: &Opts) -> Result<String, String> {
    let cmd = o.positional.first().map(String::as_str).unwrap_or("help");
    match cmd {
        "eval" => {
            let formula = o.positional.get(1).ok_or("eval needs a formula")?;
            let wb = Workbook::new();
            registry::clear_message();
            let v = wb.evaluate("Sheet1", formula)?;
            let mut out = if o.csv_stdout { csv_of(&v) } else { render_value(&v, o.rows) };
            if v.is_error() {
                if let Some(m) = registry::last_message() {
                    let _ = writeln!(out, "  reason: {m}");
                }
            }
            Ok(out)
        }
        "book" => {
            let path = o.positional.get(1).ok_or("book needs a script file")?;
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let mut wb = load_script(&text)?;
            wb.recalc();
            report(&wb, o)
        }
        "template" => {
            let wb = match o.positional.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("stem") | None => aegis_stem_fns::stem_template(),
                Some("db") => aegis_db::db_template(),
                Some("bi") => aegis_bi::bi_template(),
                Some(t) => return Err(format!("unknown template '{t}' (available: stem, db, bi)")),
            };
            if let Some(out_path) = o.get("output") {
                let ks = KeyStore::new();
                save_any(&wb, &ks, Path::new(out_path), o)
            } else {
                report(&wb, o)
            }
        }
        "functions" => {
            let which = o.positional.get(1).map(|s| s.to_ascii_uppercase());
            let reg = registry::default_registry();
            let mut out = String::new();
            let visible = reg.visible_functions();
            let pkg_pkgs: Vec<&str> = reg.packages().into_iter().filter(|p| *p != "core" && reg.is_package_visible(p)).collect();
            for pkg in pkg_pkgs {
                if let Some(w) = &which {
                    if w == "EXCEL" || w == "CORE" || (w != "ALL" && !pkg.eq_ignore_ascii_case(w)) {
                        continue;
                    }
                }
                let fns: Vec<_> = visible.iter().filter(|f| f.package == pkg).collect();
                if fns.is_empty() {
                    continue;
                }
                let _ = writeln!(out, "{} functions ({}):", pkg.to_uppercase(), fns.len());
                for f in fns {
                    let _ = writeln!(out, "  {}", f.catalog_line());
                }
            }
            let show_core = matches!(which.as_deref(), None | Some("EXCEL" | "CORE" | "ALL"));
            if !show_core && out.is_empty() {
                let packages: Vec<&str> = reg.packages().into_iter().filter(|p| *p != "core" && reg.is_package_visible(p)).collect();
                return Err(format!("no package '{}': use excel, all or {}", o.positional[1], packages.join(", ")));
            }
            if show_core {
                let core_names: Vec<&str> = visible.iter().filter(|f| f.package == "core").map(|f| f.name.as_ref()).collect();
                let _ = writeln!(out, "\nSpreadsheet functions ({}):", core_names.len());
                for chunk in core_names.chunks(8) {
                    let _ = writeln!(out, "  {}", chunk.join(", "));
                }
            }
            Ok(out)
        }
        "function" => {
            let name = o.positional.get(1).ok_or("function needs a name, e.g. aegis function ODE.SOLVE")?;
            let d = guide::describe(name).ok_or_else(|| format!("unknown function '{name}' (see aegis functions)"))?;
            let mut out = format!("{}\n  {} function (package: {}), {}\n", d.signature, d.kind, d.package, d.category);
            if !d.summary.is_empty() {
                let _ = writeln!(out, "  {}", d.summary);
            }
            if let Some(r) = &d.returns {
                let _ = writeln!(out, "  returns: {r}");
            }
            if let Some(ex) = &d.example {
                let _ = writeln!(out, "\nexample:\n  {ex}\n");
                let v = Workbook::new().evaluate("Sheet1", ex)?;
                out.push_str(&render_value(&v, o.rows.min(12)));
            }
            Ok(out)
        }
        "open" => {
            let path = o.positional.get(1).ok_or("open needs a file")?;
            let mut ks = KeyStore::new();
            let (wb, notes) = load_any(Path::new(path), &mut ks)?;
            let mut out = notes.iter().map(|n| format!("note: {n}\n")).collect::<String>();
            match o.get("sheet") {
                Some(s) => {
                    let sh = wb.sheet(s).ok_or_else(|| format!("no sheet '{s}'"))?;
                    let _ = writeln!(out, "== {} ==", sh.name);
                    out.push_str(&render_sheet(&wb, sh, o.rows));
                }
                None => out.push_str(&report(&wb, o)?),
            }
            Ok(out)
        }
        "convert" => {
            let (src, dst) = (o.positional.get(1).ok_or("convert needs <in> <out>")?, o.positional.get(2).ok_or("convert needs <in> <out>")?);
            let mut ks = KeyStore::new();
            if o.get("fail-on-formula-loss").is_some() && matches!(ext(Path::new(src)).as_str(), "xlsx" | "xlsm") {
                let bytes = aegis_security::fs::read_limited(Path::new(src), 1 << 30)?;
                let (_, rep) = xlsx::import(&bytes, &xlsx::ImportOptions::default())?;
                if rep.formulas_not_calculated > 0 {
                    let which = rep.warnings.iter().find(|w| w.contains("does not have")).cloned().unwrap_or_default();
                    return Err(format!("conversion stopped: {which}; the output was not written"));
                }
                if rep.formulas_as_values > 0 {
                    return Err(format!(
                        "conversion stopped: {} formula(s) would be replaced by cached values; the output was not written",
                        rep.formulas_as_values
                    ));
                }
            }
            let (mut wb, mut notes) = load_any(Path::new(src), &mut ks)?;
            if o.get("include-decrypted").is_some() {
                unlock_all(&mut ks, &mut wb, o)?;
                notes.retain(|n| !n.ends_with("stay locked (****)"));
            }
            let mut out = notes.iter().map(|n| format!("note: {n}\n")).collect::<String>();
            out.push_str(&save_any(&wb, &ks, Path::new(dst), o)?);
            Ok(out)
        }
        "encrypt" | "decrypt" => {
            let path = o.positional.get(1).ok_or_else(|| format!("{cmd} needs a .aegis file"))?;
            let sheet = o.need("sheet")?;
            let col = column_arg(o.need("col")?)?;
            let mut ks = KeyStore::new();
            let (mut wb, _) = aegis::load(Path::new(path), &mut ks)?;
            let pass = passphrase(o)?;
            let msg = if cmd == "encrypt" {
                let key = o.need("key")?;
                if ks.metadata().contains_key(key) {
                    ks.unlock(key, &pass)?;
                } else {
                    ks.create_key(key, &pass, keystore::DEFAULT_KDF_ITERATIONS)?;
                }
                ks.reveal(&mut wb)?;
                let title = match (o.get("no-header").is_some(), o.get("header-row")) {
                    (true, Some(_)) => return Err("use --header-row or --no-header, not both".into()),
                    (true, None) => keystore::TitleRow::None,
                    (false, None) => keystore::TitleRow::Auto,
                    (false, Some(n)) => {
                        let row =
                            n.parse::<u64>().ok().filter(|n| (1..=1_048_576).contains(n)).ok_or_else(|| format!("--header-row: '{n}' is not a row number"))?;
                        keystore::TitleRow::At(row - 1)
                    }
                };
                let done = ks.encrypt_column_titled(&mut wb, sheet, col, key, title)?;
                let letter = aegis_core::value::col_name(col);
                let mut msg = format!("encrypted {} cell(s) of {sheet}!{letter} with key '{key}'", done.cells);
                match &done.title {
                    Some((row, text)) => msg.push_str(&format!("; the title in {letter}{} ('{text}') stays readable (--no-header encrypts it too)", row + 1)),
                    None if title == keystore::TitleRow::Auto => {
                        msg.push_str("; the first cell was encrypted too, because it is not clearly a title (--header-row N keeps one readable)")
                    }
                    None => {}
                }
                msg
            } else {
                let key =
                    wb.sheet(sheet).and_then(|s| s.column(col)).filter(|c| c.encrypted).map(|c| c.key_id.clone()).ok_or("that column is not encrypted")?;
                ks.unlock(&key, &pass)?;
                ks.reveal(&mut wb)?;
                ks.decrypt_column(&mut wb, sheet, col)?;
                format!("decrypted {sheet}!{}", aegis_core::value::col_name(col))
            };
            let target = o.get("output").unwrap_or(path);
            aegis::save(&wb, &ks, Path::new(target), aegis::Version::V3)?;
            Ok(format!("{msg}; saved {target}\n"))
        }
        "pii" => {
            let path = o.positional.get(1).ok_or("pii needs a file")?;
            let mut ks = KeyStore::new();
            let (wb, _) = load_any(Path::new(path), &mut ks)?;
            let mut out = String::new();
            let sheets: Vec<String> = match o.get("sheet") {
                Some(s) => vec![s.to_string()],
                None => wb.sheets().iter().map(|s| s.name.clone()).collect(),
            };
            for s in sheets {
                for f in pii::scan_sheet(&wb, &s, &pii::ScanOptions::default()) {
                    let kinds: Vec<String> = f.counts.iter().map(|(k, n)| format!("{} {n}", k.name_ko())).collect();
                    let _ = writeln!(
                        out,
                        "{}!{} ({}): {} - {}/{} cells ({:.0}%) [{}]",
                        f.sheet,
                        aegis_core::value::col_name(f.col),
                        f.col_name,
                        f.dominant.name_ko(),
                        f.matched,
                        f.scanned,
                        f.ratio * 100.0,
                        kinds.join(", ")
                    );
                }
            }
            if out.is_empty() {
                out.push_str("no personal data found\n");
            } else {
                out.push_str("encrypt these columns with: aegis encrypt <file.aegis> --sheet S --col X --key ID\n");
            }
            Ok(out)
        }
        "audit" => {
            let path = o.positional.get(1).ok_or("audit needs a .aegis file")?;
            let mut ks = KeyStore::new();
            let (wb, _) = aegis::load(Path::new(path), &mut ks)?;
            let actor = o.get("actor");
            if let Some(a) = actor {
                if !["user", "ai", "system", "human", "agent", "mcp"].contains(&a.to_ascii_lowercase().as_str()) {
                    return Err(format!("--actor must be User, AI or System (got '{a}')"));
                }
            }
            let text = match o.get("format").unwrap_or("json") {
                "json" => audit::export_json(&wb, actor),
                "csv" => audit::export_csv(&wb, actor),
                f => return Err(format!("--format must be json or csv (got '{f}')")),
            };
            match o.get("output") {
                Some(p) => {
                    aegis_security::fs::atomic_write(Path::new(p), text.as_bytes(), None)?;
                    Ok(format!("wrote {p}\n"))
                }
                None => Ok(text + "\n"),
            }
        }
        "help" | "--help" | "-h" => Ok(USAGE.to_string()),
        "--version" | "-V" | "version" => Ok(format!("aegis {}\n", env!("CARGO_PKG_VERSION"))),
        other => Err(format!("unknown command '{other}'\n\n{USAGE}")),
    }
}

/// Builds a workbook from the script format described in `USAGE`.
fn load_script(text: &str) -> Result<Workbook, String> {
    let mut wb = Workbook::empty();
    let mut current: Option<String> = None;
    for (no, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        let t = line.trim();
        let at = |m: String| format!("line {}: {m}", no + 1);
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            let name = t[1..t.len() - 1].trim().to_string();
            if wb.sheet(&name).is_none() {
                wb.add_sheet(&name).map_err(at)?;
            }
            current = Some(name);
            continue;
        }
        let (target, value) = t.split_once(':').ok_or_else(|| at("expected 'A1: value' or '[Sheet]'".into()))?;
        let value = value.strip_prefix(' ').unwrap_or(value);
        let target = target.trim();
        if let Some(name) = target.strip_prefix("name ") {
            wb.define_name(name.trim(), value).map_err(at)?;
            continue;
        }
        let (sheet, addr) = match target.rsplit_once('!') {
            Some((s, a)) => (s.trim().trim_matches('\'').to_string(), a.trim()),
            None => {
                if current.is_none() {
                    wb.add_sheet("Sheet1").map_err(at)?;
                    current = Some("Sheet1".into());
                }
                (current.clone().unwrap_or_default(), target)
            }
        };
        if wb.sheet(&sheet).is_none() {
            wb.add_sheet(&sheet).map_err(at)?;
        }
        let coord = CellCoord::from_a1(addr).ok_or_else(|| at(format!("bad cell address '{addr}'")))?;
        wb.set(&sheet, coord, value).map_err(at)?;
    }
    if wb.sheets().is_empty() {
        wb.add_sheet("Sheet1")?;
    }
    Ok(wb)
}

fn report(wb: &Workbook, o: &Opts) -> Result<String, String> {
    let mut out = String::new();
    if let Some(dir) = &o.csv {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for s in wb.sheets() {
            let file = dir.join(format!("{}.csv", safe_file_name(&s.name)));
            std::fs::write(&file, wb.to_csv(&s.name)).map_err(|e| format!("{}: {e}", file.display()))?;
            let _ = writeln!(out, "wrote {}", file.display());
        }
        return Ok(out);
    }
    for s in wb.sheets() {
        let _ = writeln!(out, "== {} ==", s.name);
        out.push_str(&render_sheet(wb, s, o.rows));
        out.push('\n');
    }
    // explain failing STEM formulas
    let mut notes = String::new();
    for s in wb.sheets() {
        for (at, c) in s.cells() {
            if c.formula.is_some() && c.value.is_error() {
                registry::clear_message();
                let _ = wb.evaluate(&s.name, &c.input);
                if let Some(m) = registry::last_message() {
                    let _ = writeln!(notes, "  {}!{} {}: {m}", s.name, at.to_a1(), c.value.display());
                }
            }
        }
    }
    if !notes.is_empty() {
        out.push_str("notes:\n");
        out.push_str(&notes);
    }
    Ok(out)
}

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// The environment variable holding the password of an encrypted Access file.
fn aegis_db_password_var() -> &'static str {
    "AEGIS_DB_PASSWORD"
}

/// Loads any supported file; the notes list conversion warnings.
fn load_any(path: &Path, ks: &mut KeyStore) -> Result<(Workbook, Vec<String>), String> {
    let limit = 4u64 << 30;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Sheet1");
    let sheet: String = stem.chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect();
    let sheet = if sheet.trim().is_empty() { "Sheet1".to_string() } else { sheet };
    match ext(path).as_str() {
        "aegis" => {
            let (wb, rep) = aegis::load(path, ks)?;
            let mut notes = rep.warnings;
            if rep.encrypted_cells > 0 {
                notes.push(format!("{} encrypted cell(s) stay locked (****)", rep.encrypted_cells));
            }
            if !rep.formulas_unparsed.is_empty() {
                notes.push(format!("{} formula(s) this engine cannot run yet are kept as written (#NAME?)", rep.formulas_unparsed.len()));
            }
            Ok((wb, notes))
        }
        "xlsx" | "xlsm" => {
            let bytes = aegis_security::fs::read_limited(path, limit)?;
            let (wb, rep) = xlsx::import(&bytes, &xlsx::ImportOptions::default())?;
            let mut notes = rep.warnings;
            notes.insert(0, format!("{} cells, {} formulas from {} sheet(s)", rep.cells, rep.formulas, rep.sheets.len()));
            Ok((wb, notes))
        }
        "csv" => {
            let bytes = aegis_security::fs::read_limited(path, limit)?;
            let mut wb = Workbook::empty();
            let rep = csv::import(&mut wb, &sheet, &bytes, &csv::ImportOptions::default())?;
            let mut notes = rep.warnings;
            notes.insert(0, format!("{} rows x {} columns", rep.rows, rep.cols));
            Ok((wb, notes))
        }
        "jsonl" | "ndjson" => {
            let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut wb = Workbook::empty();
            let rep = jsonl::import(&mut wb, &sheet, std::io::BufReader::new(f), &jsonl::ImportOptions::default())?;
            let mut notes = rep.warnings;
            notes.insert(0, format!("{} rows x {} columns ({} line(s) skipped)", rep.rows, rep.cols, rep.skipped));
            Ok((wb, notes))
        }
        "txt" => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut wb = load_script(&text)?;
            wb.recalc();
            Ok((wb, Vec::new()))
        }
        "accdb" | "mdb" | "sqlite" | "sqlite3" | "db" => {
            let mut wb = Workbook::empty();
            let password = std::env::var(aegis_db_password_var()).ok();
            let imported = aegis_db::import_database(&wb, path, password.as_deref())?;
            imported.apply(&mut wb)?;
            let mut notes = imported.notes.clone();
            notes.insert(0, imported.summary());
            Ok((wb, notes))
        }
        e => Err(format!("unsupported file type '.{e}' (use .aegis, .xlsx, .xlsm, .csv, .jsonl, .ndjson, .accdb, .mdb, .sqlite or a .txt script)")),
    }
}

fn save_any(wb: &Workbook, ks: &KeyStore, path: &Path, o: &Opts) -> Result<String, String> {
    match ext(path).as_str() {
        "aegis" => {
            let v = if o.get("v2").is_some() { aegis::Version::V2 } else { aegis::Version::V3 };
            aegis::save(wb, ks, path, v)?;
            Ok(format!("wrote {} ({})\n", path.display(), if v == aegis::Version::V2 { "v2" } else { "v3" }))
        }
        e @ ("xlsx" | "xlsm") => {
            let package_formulas = match o.get("package-formulas").unwrap_or("keep").to_ascii_lowercase().as_str() {
                "notes" | "values-notes" => xlsx::PackageFormulaExport::ValuesWithNotes,
                "sheet" | "values-sheet" | "hidden-sheet" => xlsx::PackageFormulaExport::ValuesWithHiddenSheet,
                "keep" => xlsx::PackageFormulaExport::KeepFormula,
                other => return Err(format!("--package-formulas must be keep, notes or sheet (got '{other}')")),
            };
            let opts = xlsx::ExportOptions {
                include_decrypted: o.get("include-decrypted").is_some(),
                macro_enabled: e == "xlsm",
                package_formulas,
                ..Default::default()
            };
            let (bytes, rep) = xlsx::export(wb, &opts)?;
            aegis_security::fs::atomic_write(path, &bytes, None)?;
            let mut out = rep.warnings.iter().map(|w| format!("note: {w}\n")).collect::<String>();
            if rep.foreign_formulas > 0 {
                let _ = writeln!(
                    out,
                    "note: {} formula(s) use functions Excel does not have; Excel shows the saved values, but #NAME? once it recalculates them \
                     (--package-formulas notes or sheet writes values instead)",
                    rep.foreign_formulas
                );
            }
            let _ = writeln!(out, "wrote {} ({} cells)", path.display(), rep.cells);
            Ok(out)
        }
        "csv" => {
            let sheet = o.get("sheet").map(str::to_string).or_else(|| wb.sheets().first().map(|s| s.name.clone())).ok_or("the workbook has no sheets")?;
            let decrypted = o.get("include-decrypted").is_some();
            let text = csv::export_with(wb, &sheet, true, true, decrypted)?;
            aegis_security::fs::atomic_write(path, text.as_bytes(), None)?;
            let hides = !decrypted && wb.sheet(&sheet).is_some_and(|s| s.columns.iter().any(|c| c.encrypted) || !wb.secret_results().columns(s).is_empty());
            let note = if hides { "note: encrypted columns and the results of formulas that read them were written as ****\n" } else { "" };
            Ok(format!("{note}wrote {} (sheet {sheet})\n", path.display()))
        }
        e => Err(format!("cannot write '.{e}' files (use .aegis, .xlsx, .xlsm or .csv)")),
    }
}

fn passphrase(o: &Opts) -> Result<String, String> {
    let var = o.get("pass-env").unwrap_or("AEGIS_PASSPHRASE");
    std::env::var(var).map_err(|_| format!("set the passphrase in the environment variable {var}"))
}

fn unlock_all(ks: &mut KeyStore, wb: &mut Workbook, o: &Opts) -> Result<(), String> {
    let ids: Vec<String> = ks.metadata().keys().cloned().collect();
    if ids.is_empty() {
        return Ok(());
    }
    let pass = passphrase(o)?;
    for id in ids {
        ks.unlock(&id, &pass).map_err(|e| format!("key '{id}': {e}"))?;
    }
    ks.reveal(wb)?;
    wb.recalc();
    Ok(())
}

/// Column letter (`B`) or 1-based number (`2`) -> zero-based index.
fn column_arg(s: &str) -> Result<u32, String> {
    match s.parse::<u32>() {
        Ok(n) if n >= 1 => Ok(n - 1),
        _ => aegis_core::value::col_index(&s.to_ascii_uppercase()).ok_or_else(|| format!("bad column '{s}' (use a letter like B or a number)")),
    }
}

fn safe_file_name(s: &str) -> String {
    s.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

fn as_grid(v: &Value) -> Vec<Vec<String>> {
    match v {
        Value::Array(a) => (0..a.rows).map(|r| a.row(r).iter().map(Value::display).collect()).collect(),
        v => vec![vec![v.display()]],
    }
}

fn render_value(v: &Value, max_rows: usize) -> String {
    match v {
        Value::Array(_) => render_grid(&as_grid(v), max_rows, false),
        v => format!("{}\n", v.display()),
    }
}

fn csv_of(v: &Value) -> String {
    let mut out = String::new();
    for row in as_grid(v) {
        let cells: Vec<String> = row.iter().map(|c| if c.contains([',', '"', '\n']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c.clone() }).collect();
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    out
}

/// Fixed-width table; long tables show the first and last rows.
/// A sheet as text, with the names of its columns above the first row when they are its titles.
fn render_sheet(wb: &Workbook, sheet: &aegis_core::Sheet, max_rows: usize) -> String {
    let grid = wb.grid(&sheet.name);
    if !sheet.names_are_titles() {
        return render_grid(&grid, max_rows, true);
    }
    let cols = grid.first().map_or(sheet.columns.len(), Vec::len) as u32;
    let titles: Vec<String> = (0..cols).map(|c| if sheet.has_title(c) { sheet.column_title(c) } else { String::new() }).collect();
    render_titled(&grid, max_rows, true, &titles)
}

fn render_grid(grid: &[Vec<String>], max_rows: usize, headers: bool) -> String {
    render_titled(grid, max_rows, headers, &[])
}

/// `titles` stand between the letters of the columns and row 1.
fn render_titled(grid: &[Vec<String>], max_rows: usize, headers: bool, titles: &[String]) -> String {
    if grid.is_empty() {
        return "(empty)\n".to_string();
    }
    let cols = grid.iter().map(Vec::len).max().unwrap_or(0);
    let shown: Vec<(usize, &Vec<String>)> = if grid.len() > max_rows.max(4) {
        let head = max_rows.max(4) - 2;
        grid.iter().enumerate().take(head).chain(grid.iter().enumerate().skip(grid.len() - 2)).collect()
    } else {
        grid.iter().enumerate().collect()
    };
    let width = |s: &str| s.chars().map(|c| if is_wide(c) { 2 } else { 1 }).sum::<usize>();
    let label_w = if headers { (grid.len()).to_string().len() } else { 0 };
    let mut w = vec![1usize; cols];
    for (_, row) in &shown {
        for (c, cell) in row.iter().enumerate() {
            w[c] = w[c].max(width(cell).min(40));
        }
    }
    for (c, title) in titles.iter().enumerate().take(cols) {
        w[c] = w[c].max(width(title).min(40));
    }
    let short = |s: &str| if width(s) > 40 { s.chars().take(37).collect::<String>() + "..." } else { s.to_string() };
    let mut out = String::new();
    if headers {
        let _ = write!(out, "{:label_w$} ", "");
        for (c, wc) in w.iter().enumerate() {
            let name = aegis_core::value::col_name(c as u32);
            let _ = write!(out, " {name:<wc$}");
        }
        out.push('\n');
    }
    if !titles.is_empty() {
        let mut line = " ".repeat(label_w + 1);
        for (wc, title) in w.iter().zip(titles) {
            let title = short(title);
            let _ = write!(line, " {title}{}", " ".repeat(wc.saturating_sub(width(&title))));
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    let mut last = None;
    for (r, row) in shown {
        if let Some(prev) = last {
            if r != prev + 1 {
                let _ = writeln!(out, "  ... {} more rows ...", r - prev - 1);
            }
        }
        last = Some(r);
        if headers {
            let _ = write!(out, "{:>label_w$} ", r + 1);
        }
        for (c, wc) in w.iter().enumerate() {
            let cell = row.get(c).map(String::as_str).unwrap_or("");
            let cell = short(cell);
            let pad = wc.saturating_sub(width(&cell));
            let numeric = cell.parse::<f64>().is_ok();
            if numeric {
                let _ = write!(out, " {}{cell}", " ".repeat(pad));
            } else {
                let _ = write!(out, " {cell}{}", " ".repeat(pad));
            }
        }
        let trimmed = out.trim_end_matches(' ').len();
        out.truncate(trimmed);
        out.push('\n');
    }
    out
}

fn is_wide(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_loads_and_recalcs() {
        let mut wb = load_script("[Data]\nA1: 2\nA2: =A1^10\nname k: 3\nB1: =k*A1\nOther!A1: =Data!A2+1\n").unwrap();
        wb.recalc();
        assert_eq!(wb.value_a1("Data", "A2").display(), "1024");
        assert_eq!(wb.value_a1("Data", "B1").display(), "6");
        assert_eq!(wb.value_a1("Other", "A1").display(), "1025");
    }

    #[test]
    fn convert_round_trips_through_files() {
        let dir = std::env::temp_dir().join(format!("aegis-cli-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
        std::fs::write(p("m.txt"), "A1: 120 kg\nA2: 0.5 kg\nA3: =SUM(A1:A2)\nB1: kim@example.com\nB2: lee@example.com\n").unwrap();
        for out in ["m.aegis", "m.xlsx", "m.csv"] {
            run(&["convert".into(), p("m.txt"), p(out)]).unwrap();
        }
        let shown = run(&["open".into(), p("m.xlsx")]).unwrap();
        assert!(shown.contains("120.5 kg"), "{shown}");
        let shown = run(&["open".into(), p("m.aegis"), "--sheet".into(), "Sheet1".into()]).unwrap();
        assert!(shown.contains("120.5 kg"), "{shown}");
        let found = run(&["pii".into(), p("m.csv")]).unwrap();
        assert!(found.contains("이메일"), "{found}");
        assert_eq!(column_arg("B").unwrap(), 1);
        assert_eq!(column_arg("3").unwrap(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn eval_command_prints_tables_and_reasons() {
        let out = run(&["eval".into(), "=MINVERSE({2,0;0,4})".into()]).unwrap();
        assert!(out.contains("0.5") && out.contains("0.25"), "{out}");
        let out = run(&["eval".into(), "=LINSOLVE({1,2;2,4},{1;2})".into()]).unwrap();
        assert!(out.contains("#NUM!") && out.contains("reason"), "{out}");
    }

    /// The titles of a CSV file are the names of its columns, not a row of the sheet.
    #[test]
    fn open_shows_the_titles_of_a_csv_file() {
        let path = std::env::temp_dir().join(format!("aegis-cli-titles-{}.csv", std::process::id()));
        std::fs::write(&path, "품목,수량\n연필,3\n지우개,12\n").unwrap();
        let shown = run(&["open".into(), path.to_string_lossy().into_owned()]).unwrap();
        std::fs::remove_file(&path).unwrap();
        let lines: Vec<&str> = shown.lines().skip_while(|l| !l.contains(" A ")).collect();
        assert!(lines[1].contains("품목") && lines[1].contains("수량") && !lines[1].starts_with('1'), "{shown}");
        assert!(lines[2].starts_with("1 ") && lines[2].contains("연필"), "{shown}");
    }

    #[test]
    fn mistyped_options_are_refused() {
        let opts = |a: &[&str]| parse_opts(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).map(|_| ());
        assert_eq!(opts(&["pii", "a.aegis", "--shet", "S"]).unwrap_err(), "unknown option --shet (did you mean --sheet?)");
        assert!(opts(&["pii", "a.aegis", "--dryrun"]).unwrap_err().contains("--dry-run"));
        assert!(opts(&["open", "a.xlsx", "--nonsense", "1"]).unwrap_err().contains("aegis help"));
        // every option the help names is one
        for word in USAGE.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).filter(|w| w.len() > 2 && w.starts_with("--")) {
            assert_eq!(opts(&["x", word, "1"]), Ok(()), "{word}");
        }
    }

    #[test]
    fn functions_says_which_packages_there_are() {
        let list = |name: &str| run(&["functions".into(), name.into()]);
        assert!(list("없음").unwrap_err().contains("stem"));
        assert!(list("econ").unwrap().contains("ECON functions") && list("excel").unwrap().contains("XLOOKUP"));
    }
}
