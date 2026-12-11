//! `aegis-mcp`: the AegisSheet MCP server binary (same options as the C++ `aegis_mcp_server`).

use aegis_core::wasm::samples;
use aegis_core::Workbook;
use aegis_io::{aegis, csv, xlsx};
use aegis_mcp::{transport, CapabilityToken, Gatekeeper, McpServer};
use aegis_security::KeyStore;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

const HELP: &str = "\
aegis-mcp [--stdio | --pipe <name>] [--file <path.aegis|path.xlsx|path.xlsm> | --demo | --empty | --csv <sheet>:<path>]
          [--auto-approve] [--read-only] [--max-cells N] [--allow-wasm]
          [--session <id>] [--sheets A,B]
aegis-mcp --connect-live [gui-pid]   relay stdio to a running AegisSheet window

  --stdio          JSON-RPC over stdin/stdout, one message per line or Content-Length framed (default)
  --pipe <name>    serve a local pipe (Windows \\\\.\\pipe\\<name>, current user only) or a Unix
                   socket aegis_<name>.sock in a private directory (mode 0600, peer uid checked)
  --file <path>    open a workbook; applied changes and staged drafts are saved back to it
  --demo           the STEM template workbook (default)
  --empty          one empty sheet
  --csv S:path     import a CSV file as sheet S
  --auto-approve   apply agent proposals at once instead of staging them for review
  --read-only      the agent may read and simulate, never change
  --max-cells N    largest proposal accepted (default 100)
  --allow-wasm     the agent may run WASM UDFs and write formulas that call them
  --session <id>   agent session id recorded in the audit log (default mcp-agent-1)
  --sheets A,B     sheets the agent may see (default all)
  --packages SPEC  visible package profile or list (basic, research, office, all, or core,stem)
";

enum Source {
    Demo,
    Empty,
    File(PathBuf),
}

fn main() {
    std::process::exit(match run() {
        Ok(()) => 0,
        Err((code, msg)) => {
            if !msg.is_empty() {
                eprintln!("{msg}");
            }
            code
        }
    })
}

fn ext(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

fn run() -> Result<(), (i32, String)> {
    aegis_mcp::help::ensure_builtin_providers();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut token = CapabilityToken { session_id: "mcp-agent-1".into(), ..Default::default() };
    let mut pipe: Option<String> = None;
    let mut source = Source::Demo;
    let mut csv_arg: Option<String> = None;
    let mut auto_apply = false;
    let usage = |m: String| (2, format!("{m} (see --help)"));
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let mut value = || {
            i += 1;
            args.get(i).cloned().ok_or_else(|| usage(format!("Unknown or incomplete option: {a}")))
        };
        match a {
            "--help" | "-h" => {
                print!("{HELP}");
                return Ok(());
            }
            "--connect-live" => {
                let pid = match args.get(i + 1) {
                    Some(p) => p.parse::<u32>().ok().filter(|p| *p != 0).ok_or((2, String::new()))?,
                    None => 0,
                };
                let stdin = std::io::stdin();
                return transport::run_live_stdio(stdin.lock(), std::io::stdout().lock(), pid).map_err(|e| (1, e.to_string()));
            }
            "--stdio" => pipe = None,
            "--pipe" => pipe = Some(value()?),
            "--file" => source = Source::File(PathBuf::from(value()?)),
            "--demo" => source = Source::Demo,
            "--empty" => source = Source::Empty,
            "--csv" => {
                csv_arg = Some(value()?);
                if matches!(source, Source::Demo) {
                    source = Source::Empty;
                }
            }
            "--auto-approve" => auto_apply = true,
            "--read-only" => token.read_only = true,
            "--allow-wasm" => token.allow_wasm = true,
            "--max-cells" => {
                let v = value()?;
                token.max_cells_per_tx =
                    v.parse().ok().filter(|n| *n > 0).ok_or_else(|| (2, format!("--max-cells needs a positive whole number, got '{v}'")))?;
            }
            "--session" => token.session_id = value()?,
            "--sheets" => token.allowed_sheets = value()?.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect(),
            "--packages" | "--profile" => {
                let pkgs = aegis_core::packages::PackageSet::parse(&value()?);
                let extra = aegis_core::formula::registry::default_third_party_package_ids();
                aegis_core::formula::registry::set_default_visible_packages(Some(pkgs.to_visible_set(extra)));
            }
            other => return Err(usage(format!("Unknown or incomplete option: {other}"))),
        }
        i += 1;
    }

    let mut ks = KeyStore::new();
    let mut aegis_version = aegis::Version::V3;
    let file = match &source {
        Source::File(p) => Some(p.clone()),
        _ => None,
    };
    let mut wb = match &source {
        Source::Demo => aegis_stem_fns::stem_template(),
        Source::Empty => Workbook::new(),
        Source::File(p) if matches!(ext(p).as_str(), "xlsx" | "xlsm") => {
            let bytes = aegis_security::fs::read_limited(p, 1 << 30).map_err(|e| (1, format!("[AegisMCP] Failed to load Excel file: {e}")))?;
            xlsx::import(&bytes, &xlsx::ImportOptions::default()).map_err(|e| (1, format!("[AegisMCP] Failed to load Excel file: {e}")))?.0
        }
        Source::File(p) => {
            // the workbook's own WASM modules come back SHA-256 verified; keys stay locked
            let (wb, rep) = aegis::load(p, &mut ks).map_err(|e| (1, format!("[AegisMCP] Failed to load .aegis file: {e}")))?;
            if rep.version == 2 {
                aegis_version = aegis::Version::V2;
            }
            wb
        }
    };
    // built-in sandboxed finance module: =WASM("finance","calc_tax",amount,rate)
    if wb.wasm.module("finance").is_none() {
        let _ = wb.wasm.register_module("finance", &samples::tax_calculator());
    }
    if let Some(spec) = &csv_arg {
        let (sheet, path) = match spec.find(':') {
            Some(c) if c > 1 => (&spec[..c], &spec[c + 1..]),
            _ => ("Imported", spec.as_str()),
        };
        let bytes = aegis_security::fs::read_limited(Path::new(path), 1 << 30).map_err(|e| (1, format!("[AegisMCP] CSV load error: {e}")))?;
        csv::import(&mut wb, sheet, &bytes, &csv::ImportOptions::default()).map_err(|e| (1, format!("[AegisMCP] CSV load error: {e}")))?;
    }
    wb.recalc();

    let mut gk = Gatekeeper::new(wb, ks);
    gk.auto_apply = auto_apply;
    let mut server = McpServer::new(gk, token);
    if let Some(path) = file {
        let stamp = Mutex::new(std::fs::metadata(&path).and_then(|m| m.modified()).ok());
        let is_xlsx = matches!(ext(&path).as_str(), "xlsx" | "xlsm");
        server.set_persist(move |gk| {
            let bytes = if is_xlsx { xlsx::export(&gk.wb, &xlsx::ExportOptions::default())?.0 } else { aegis::to_bytes(&gk.wb, &gk.ks, aegis_version)? };
            let mut stamp = stamp.lock().unwrap_or_else(|e| e.into_inner());
            aegis_security::fs::atomic_write(&path, &bytes, *stamp)?;
            *stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok().or(Some(SystemTime::now()));
            Ok(())
        });
    }

    match pipe {
        None => {
            let stdin = std::io::stdin();
            server.run_stdio(stdin.lock(), std::io::stdout().lock()).map_err(|e| (1, e.to_string()))
        }
        Some(name) => {
            let server = Arc::new(server);
            let local = transport::start(&name, server).map_err(|e| (1, format!("[AegisMCP] Failed to start the local server: {e}")))?;
            eprintln!("[AegisMCP] Listening on {} ({})", local.path, local.access);
            eprintln!("[AegisMCP] Press Ctrl+C to stop.");
            loop {
                std::thread::park();
            }
        }
    }
}
