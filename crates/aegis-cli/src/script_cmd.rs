//! `aegis stata` and `aegis matlab`: run a script, alone or against a workbook.

use crate::{load_any, save_any, Fail, Opts};
use aegis_core::changes::{ChangeSet, FileAccess, ScriptOutcome};
use aegis_core::Workbook;
use aegis_security::KeyStore;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const MAX_SCRIPT_BYTES: u64 = 4 << 20;

/// One line saying what a script wants to change.
pub fn describe(changes: &ChangeSet) -> String {
    let mut parts = Vec::new();
    if !changes.new_sheets.is_empty() {
        parts.push(format!("new sheet(s) {}", changes.new_sheets.join(", ")));
    }
    if !changes.replaced_sheets.is_empty() {
        parts.push(format!("rewritten sheet(s) {}", changes.replaced_sheets.join(", ")));
    }
    if !changes.cells.is_empty() {
        parts.push(format!("{} cell(s)", changes.cells.len()));
    }
    if !changes.charts.is_empty() {
        parts.push(format!("{} chart(s)", changes.charts.len()));
    }
    if !changes.column_names.is_empty() {
        parts.push(format!("{} column name(s)", changes.column_names.len()));
    }
    parts.join(", ")
}

/// `aegis stata|matlab (<script> | --code "...") [--book F] [--sheet S] [--save | --output F]`
pub fn script(o: &Opts) -> Result<String, Fail> {
    let language = o.positional[0].clone();
    let (code, folder) = match (o.positional.get(1), o.get("code")) {
        (Some(path), None) => {
            let bytes = aegis_security::fs::read_limited(Path::new(path), MAX_SCRIPT_BYTES)?;
            let text = String::from_utf8(bytes).map_err(|_| format!("{path} is not UTF-8 text"))?;
            let folder = Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf);
            (text.trim_start_matches('\u{feff}').to_string(), folder)
        }
        (None, Some(code)) => (code.to_string(), None),
        _ => return Err(Fail::from(format!("{language} needs a script file or --code \"...\""))),
    };
    // files named in the script are looked up next to it, and nowhere outside that folder
    let folder = match folder {
        Some(f) => f,
        None => PathBuf::from("."),
    };

    let mut ks = KeyStore::new();
    let book = o.get("book");
    let mut wb = match book {
        Some(path) => load_any(Path::new(path), &mut ks)?.0,
        None => Workbook::empty(),
    };
    let sheet = o.get("sheet").map(str::to_string).or_else(|| wb.sheets().first().map(|s| s.name.clone())).unwrap_or_default();
    let target = book.map(|_| &wb);
    let files = FileAccess::Within(folder);
    let outcome: ScriptOutcome = match language.as_str() {
        "stata" => aegis_stata::run(&code, target, &sheet, files),
        _ => aegis_matlab::run(&code, target, &sheet, files),
    };

    let mut out = outcome.output;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if let Some(error) = outcome.error {
        return Err(Fail { code: 2, out, msg: error });
    }
    if outcome.changes.is_empty() {
        if let (Some(_), Some(path)) = (book, o.get("output")) {
            let saved = save_any(&wb, &ks, Path::new(path), o)?;
            let _ = writeln!(out, "{saved}");
        }
        return Ok(out);
    }
    let destination = o.get("output").or_else(|| if o.get("save").is_some() { book } else { None });
    match destination {
        Some(path) => {
            let before = wb.clone();
            outcome.changes.apply(&mut wb)?;
            let label = if language == "stata" { "Stata script" } else { "MATLAB script" };
            let source = o.positional.get(1).map_or("--code", String::as_str);
            wb.record_since(&before, aegis_core::history::CLI_AUTHOR, &format!("{label}: {}", describe(&outcome.changes)), source);
            let saved = save_any(&wb, &ks, Path::new(path), o)?;
            let _ = write!(out, "applied {}; {saved}", describe(&outcome.changes));
        }
        None => {
            let _ = writeln!(out, "not saved: {} (use --save to update the book, or --output F)", describe(&outcome.changes));
        }
    }
    Ok(out)
}
