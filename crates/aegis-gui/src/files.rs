//! Opening and saving workbooks by file extension, as the `aegis` command line does.

use aegis_core::{StrongType, Workbook};
use aegis_io::{aegis, csv, jsonl, xlsx};
use aegis_security::KeyStore;
use std::collections::BTreeMap;
use std::path::Path;

pub const MAX_FILE_BYTES: u64 = 4 << 30;

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn is_csv(path: &Path) -> bool {
    ext(path) == "csv"
}

/// Access and SQLite files: they are read into a new workbook and never written back.
pub fn is_database(path: &Path) -> bool {
    matches!(ext(path).as_str(), "accdb" | "mdb" | "sqlite" | "sqlite3" | "db")
}

#[cfg(windows)]
fn load_database(path: &Path) -> Result<(Workbook, Vec<String>), String> {
    let mut wb = Workbook::empty();
    let imported = aegis_db::import_database(&wb, path, None).map_err(|e| {
        if e.contains("password") {
            format!("{e}\n암호가 있는 파일은 '데이터 → 관계형 데이터베이스 → Access·SQLite 파일 가져오기'로 여세요")
        } else {
            e
        }
    })?;
    if imported.changes.new_sheets.is_empty() {
        return Err("the database has no tables".into());
    }
    imported.apply(&mut wb)?;
    let mut notes = vec![format!("가져왔습니다: {} (원본 파일은 바꾸지 않습니다)", imported.summary())];
    notes.extend(imported.notes);
    Ok((wb, notes))
}

/// The sheet name a file imports into (its name without the extension).
pub fn sheet_name_for(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Sheet1");
    let sheet: String = stem.chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect();
    if sheet.trim().is_empty() {
        "Sheet1".to_string()
    } else {
        sheet
    }
}

/// The first rows of a CSV file, for the import options.
pub fn csv_preview(path: &Path, rows: usize) -> Vec<Vec<String>> {
    use std::io::Read;
    const LIMIT: usize = 64 << 10;
    let Ok(file) = std::fs::File::open(path) else { return Vec::new() };
    let mut bytes = Vec::new();
    if file.take((LIMIT + 1) as u64).read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let truncated = bytes.len() > LIMIT;
    bytes.truncate(LIMIT);
    let head = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let text = match std::str::from_utf8(head) {
        Ok(t) => t.to_string(),
        Err(e) if truncated && e.error_len().is_none() => String::from_utf8_lossy(&head[..e.valid_up_to()]).into_owned(),
        Err(_) => {
            let mut decoded = aegis_security::fs::ansi_to_utf8(head);
            if decoded.is_none() && truncated {
                // A preview can end between the bytes of a CP949 character.
                decoded = aegis_security::fs::ansi_to_utf8(&head[..head.len() - 1]);
            }
            let Some(t) = decoded else { return Vec::new() };
            t
        }
    };
    csv::parse_prefix(&text, &csv::ImportOptions::default(), rows, truncated).unwrap_or_default()
}

/// `1=Text, 3=Decimal128` (1-based columns) -> zero-based column types.
pub fn parse_column_types(text: &str) -> Result<BTreeMap<u32, StrongType>, String> {
    let mut out = BTreeMap::new();
    for part in text.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let (col, ty) = part.split_once('=').ok_or_else(|| format!("'{part}': 열번호=형식 으로 쓰세요 (예: 1=Text)"))?;
        let col: u32 = col.trim().parse().ok().filter(|c| (1..=1024).contains(c)).ok_or_else(|| format!("'{part}': 열 번호는 1~1024입니다"))?;
        let ty = StrongType::parse(ty).ok_or_else(|| format!("'{part}': 형식은 Text, Int64, Double, Decimal128, ISO-Date, Bool 중 하나입니다"))?;
        if out.insert(col - 1, ty).is_some() {
            return Err(format!("{col}열이 두 번 나옵니다"));
        }
    }
    Ok(out)
}

/// Imports a CSV file into a new workbook with the given options.
pub fn load_csv(path: &Path, sheet: &str, opts: &csv::ImportOptions) -> Result<(Workbook, Vec<String>), String> {
    let bytes = aegis_security::fs::read_limited(path, MAX_FILE_BYTES.min(opts.max_file_bytes as u64))?;
    let mut wb = Workbook::empty();
    let rep = csv::import(&mut wb, sheet, &bytes, opts)?;
    let mut notes = rep.warnings;
    if rep.converted_from_ansi {
        notes.insert(0, "UTF-8이 아니어서 ANSI(CP949)로 읽었습니다".into());
    }
    wb.recalc();
    Ok((wb, notes))
}

/// Loads a file; returns the workbook and notes worth showing (warnings, locked cells ...).
pub fn load(path: &Path, ks: &mut KeyStore) -> Result<(Workbook, Vec<String>), String> {
    let sheet = sheet_name_for(path);
    let (mut wb, notes) = match ext(path).as_str() {
        "aegis" => {
            let (wb, rep) = aegis::load(path, ks)?;
            let mut notes = rep.warnings;
            if rep.encrypted_cells > 0 {
                notes.push(format!("{} encrypted cell(s) stay locked (****): Data > Unlock encrypted columns", rep.encrypted_cells));
            }
            if !rep.missing_packages.is_empty() {
                let list: Vec<String> =
                    rep.missing_packages.iter().map(|r| if r.min.is_empty() { r.id.clone() } else { format!("{} >= {}", r.id, r.min) }).collect();
                notes.push(format!("필요 패키지 미설치: {} ({}개 수식 셀은 마지막 계산 값을 유지합니다)", list.join(", "), rep.cached_formula_cells));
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
        #[cfg(windows)]
        "accdb" | "mdb" | "sqlite" | "sqlite3" | "db" => load_database(path)?,
        e => return Err(format!("AegisSheet cannot open '.{e}' files (use .aegis, .xlsx, .xlsm, .csv, .jsonl or .ndjson)")),
    };
    wb.recalc();
    Ok((wb, notes))
}

/// Whether saving to this file keeps everything (only .aegis does).
pub fn is_native(path: &Path) -> bool {
    ext(path) == "aegis"
}

/// Imported JSON lines have no writer. A multi-sheet book must not
/// overwrite its original CSV with whichever sheet happens to be active.
///
/// `encrypted`: a file that cannot hold encrypted columns would lose their values.
pub fn can_save_in_place(path: &Path, multiple: bool, encrypted: bool) -> bool {
    is_native(path) || (!encrypted && (matches!(ext(path).as_str(), "xlsx" | "xlsm") || (is_csv(path) && !multiple)))
}

pub fn has_encrypted(wb: &Workbook) -> bool {
    wb.sheets().iter().any(|s| s.columns.iter().any(|c| c.encrypted))
}

/// Saves by extension; `sheet` is the sheet a CSV gets. Returns a short note.
pub fn save(wb: &Workbook, ks: &KeyStore, path: &Path, sheet: &str) -> Result<String, String> {
    save_with_options(wb, ks, path, sheet, xlsx::PackageFormulaExport::KeepFormula)
}

/// Saves by extension with explicit Excel package-formula export policy.
pub fn save_with_options(wb: &Workbook, ks: &KeyStore, path: &Path, sheet: &str, package_formulas: xlsx::PackageFormulaExport) -> Result<String, String> {
    match ext(path).as_str() {
        "aegis" => {
            aegis::save(wb, ks, path, aegis::Version::V3)?;
            Ok("저장했습니다".into())
        }
        e @ ("xlsx" | "xlsm") => {
            let (bytes, rep) = xlsx::export(wb, &xlsx::ExportOptions { macro_enabled: e == "xlsm", package_formulas, ..Default::default() })?;
            aegis_security::fs::atomic_write(path, &bytes, None)?;
            Ok(rep.warnings.first().cloned().unwrap_or_else(|| "Excel 파일로 저장했습니다".into()))
        }
        "csv" => {
            let text = csv::export(wb, sheet, true, true)?;
            aegis_security::fs::atomic_write(path, text.as_bytes(), None)?;
            Ok(if wb.sheets().len() > 1 {
                format!("‘{sheet}’ 시트만 내보냈습니다. 전체 문서는 따로 저장해 주세요.")
            } else {
                "CSV로 저장했습니다".into()
            })
        }
        e => Err(format!("AegisSheet cannot write '.{e}' files (use .aegis, .xlsx, .xlsm or .csv)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_target_preserves_other_sheets() {
        assert!(can_save_in_place(Path::new("one.CSV"), false, false));
        assert!(!can_save_in_place(Path::new("two.csv"), true, false));
        assert!(!can_save_in_place(Path::new("data.jsonl"), false, false));
        assert!(can_save_in_place(Path::new("two.aegis"), true, false));
        assert!(can_save_in_place(Path::new("two.xlsx"), true, false));
        // the values of an encrypted column are kept by .aegis only
        assert!(can_save_in_place(Path::new("two.aegis"), true, true));
        assert!(!can_save_in_place(Path::new("two.xlsx"), true, true) && !can_save_in_place(Path::new("one.csv"), false, true));
    }

    #[test]
    fn csv_options_helpers() {
        let t = parse_column_types("1=Text, 3 = decimal128").unwrap();
        assert_eq!(t.get(&0), Some(&StrongType::String));
        assert_eq!(t.get(&2), Some(&StrongType::Decimal128));
        assert!(parse_column_types("0=Text").is_err());
        assert!(parse_column_types("1=Text,1=Bool").is_err());
        assert!(parse_column_types("x").is_err());
        assert!(parse_column_types("").unwrap().is_empty());
        assert_eq!(sheet_name_for(Path::new("C:/d/a[1].csv")), "a1");
        let dir = std::env::temp_dir().join(format!("aegis-gui-csv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("p.csv");
        std::fs::write(&f, "\u{feff}id,qty\n007,3\n008,4\n").unwrap();
        assert_eq!(csv_preview(&f, 2), vec![vec!["id".to_string(), "qty".into()], vec!["007".into(), "3".into()]]);
        let opts = csv::ImportOptions { column_types: parse_column_types("1=Text").unwrap(), ..Default::default() };
        let (wb, _) = load_csv(&f, "P", &opts).unwrap();
        assert_eq!(wb.sheet("P").unwrap().value(aegis_core::CellCoord::new(0, 0)).display(), "007");
        std::fs::write(&f, format!("도시,수량\n서울,2\n\"{}", "가".repeat(24000))).unwrap();
        assert_eq!(csv_preview(&f, 4), [["도시", "수량"], ["서울", "2"]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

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
