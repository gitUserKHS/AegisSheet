//! Opening and saving workbooks by file extension, as the `aegis` command line does.

use aegis_core::Workbook;
use aegis_io::{aegis, csv, jsonl, xlsx};
use aegis_security::KeyStore;
use std::path::Path;

pub const MAX_FILE_BYTES: u64 = 4 << 30;

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Loads a file; returns the workbook and notes worth showing (warnings, locked cells ...).
pub fn load(path: &Path, ks: &mut KeyStore) -> Result<(Workbook, Vec<String>), String> {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Sheet1");
    let sheet: String = stem.chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect();
    let sheet = if sheet.trim().is_empty() { "Sheet1".to_string() } else { sheet };
    let (mut wb, notes) = match ext(path).as_str() {
        "aegis" => {
            let (wb, rep) = aegis::load(path, ks)?;
            let mut notes = rep.warnings;
            if rep.encrypted_cells > 0 {
                notes.push(format!("{} encrypted cell(s) stay locked (****): Data > Unlock encrypted columns", rep.encrypted_cells));
            }
            if !rep.formulas_unparsed.is_empty() {
                notes.push(format!("{} formula(s) this engine cannot run yet are kept as written (#NAME?)", rep.formulas_unparsed.len()));
            }
            (wb, notes)
        }
        "xlsx" | "xlsm" => {
            let bytes = aegis_security::fs::read_limited(path, MAX_FILE_BYTES)?;
            let (wb, rep) = xlsx::import(&bytes, &xlsx::ImportOptions::default())?;
            (wb, rep.warnings)
        }
        "csv" => {
            let bytes = aegis_security::fs::read_limited(path, MAX_FILE_BYTES)?;
            let mut wb = Workbook::empty();
            let rep = csv::import(&mut wb, &sheet, &bytes, &csv::ImportOptions::default())?;
            (wb, rep.warnings)
        }
        "jsonl" | "ndjson" => {
            let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut wb = Workbook::empty();
            let rep = jsonl::import(&mut wb, &sheet, std::io::BufReader::new(f), &jsonl::ImportOptions::default())?;
            let mut notes = rep.warnings;
            if rep.skipped > 0 {
                notes.push(format!("{} malformed line(s) skipped", rep.skipped));
            }
            (wb, notes)
        }
        e => return Err(format!("AegisSheet cannot open '.{e}' files (use .aegis, .xlsx, .xlsm, .csv, .jsonl or .ndjson)")),
    };
    wb.recalc();
    Ok((wb, notes))
}

/// Whether saving to this file keeps everything (only .aegis does).
pub fn is_native(path: &Path) -> bool {
    ext(path) == "aegis"
}

/// Saves by extension; `sheet` is the sheet a CSV gets. Returns a short note.
pub fn save(wb: &Workbook, ks: &KeyStore, path: &Path, sheet: &str) -> Result<String, String> {
    match ext(path).as_str() {
        "aegis" => {
            aegis::save(wb, ks, path, aegis::Version::V3)?;
            Ok("saved".into())
        }
        "xlsx" => {
            let (bytes, rep) = xlsx::export(wb, &xlsx::ExportOptions { include_decrypted: false })?;
            aegis_security::fs::atomic_write(path, &bytes, None)?;
            Ok(rep.warnings.first().cloned().unwrap_or_else(|| "exported to Excel".into()))
        }
        "csv" => {
            let text = csv::export(wb, sheet, true, true)?;
            aegis_security::fs::atomic_write(path, text.as_bytes(), None)?;
            Ok(if wb.sheets().len() > 1 { format!("saved sheet '{sheet}' only (CSV holds one sheet)") } else { "saved".into() })
        }
        e => Err(format!("AegisSheet cannot write '.{e}' files (use .aegis, .xlsx or .csv)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_by_extension() {
        let dir = std::env::temp_dir().join(format!("aegis_gui_files_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut wb = Workbook::new();
        wb.set_a1("Sheet1", "A1", "2").unwrap();
        wb.set_a1("Sheet1", "A2", "=A1*21").unwrap();
        wb.recalc();
        let ks = KeyStore::new();
        for name in ["t.aegis", "t.xlsx", "t.csv"] {
            let p = dir.join(name);
            save(&wb, &ks, &p, "Sheet1").unwrap();
            let (back, _) = load(&p, &mut KeyStore::new()).unwrap();
            let s = &back.sheets()[0].name;
            assert_eq!(back.value_a1(s, "A2").display(), "42", "{name}");
        }
        assert!(load(&dir.join("x.doc"), &mut KeyStore::new()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
