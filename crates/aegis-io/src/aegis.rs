//! The `.aegis` workbook file, compatible with C++ AegisSheet 1.x.
//!
//! - v2: one JSON text (`"format":"AegisSheet-v1","version":2`).
//! - v3 (default): a ZIP container with `mimetype`, `workbook.json`, one `sheets/<i>.json` per
//!   sheet holding its columns, and `history.json` holding the edit history.
//!
//! Cells are stored per column: `values` `[row, storage text, "text"|"error"?]`, `formulas`
//! `[row, "=..."]` and `encrypted_blobs` `[row, nonce, ciphertext, tag]` (hex). Everything this
//! engine does not model yet (styles, charts, pivots, history, VBA, scenario branches ...) is
//! kept as JSON and written back unchanged, so opening and saving a C++ file loses nothing.

use crate::json::Json;
use crate::{history_json, zip};
use aegis_core::value::{input_text, parse_typed};
use aegis_core::wasm::WasmAbi;
use aegis_core::{CellCoord, ColumnSchema, EncryptedBlob, StrongType, Value, Workbook, LOCKED_TEXT};
use aegis_security::guard::ZipLimits;
use aegis_security::keystore::{cell_aad, encrypt, KeyMetadata, MAX_KDF_ITERATIONS, MIN_KDF_ITERATIONS};
use aegis_security::{from_hex, to_hex, KeyStore};
use std::collections::BTreeMap;
use std::path::Path;

pub const FORMAT: &str = "AegisSheet-v1";
pub const V3_MIME: &str = "application/vnd.aegissheet+zip";
/// Largest single JSON text (one part of a v3 file, or a whole v2 file)
pub const MAX_PART_BYTES: u64 = 2 * 1024 * 1024 * 1024 - 1;
/// Largest total of a v3 file's unpacked parts
pub const MAX_UNPACKED: u64 = 16 * 1024 * 1024 * 1024;
/// Highest row index a file may use (2^40 - 1, as the C++ engine)
const LAST_ROW: i64 = (1 << 40) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Version {
    V2,
    #[default]
    V3,
}

#[derive(Debug, Default)]
pub struct LoadReport {
    pub version: i64,
    pub cells: u64,
    pub formulas: u64,
    /// formulas kept as written because this engine cannot parse them yet (shown as #NAME?)
    pub formulas_unparsed: Vec<String>,
    pub encrypted_cells: u64,
    pub warnings: Vec<String>,
}

fn s(v: &str) -> Json {
    Json::Str(v.to_string())
}

// ---- load ----------------------------------------------------------------------------------

/// Reads a v2 or v3 file. Key metadata goes into `ks` (keys stay locked).
pub fn load(path: &Path, ks: &mut KeyStore) -> Result<(Workbook, LoadReport), String> {
    let bytes = aegis_security::fs::read_limited(path, MAX_PART_BYTES.max(4 * 1024 * 1024 * 1024))?;
    load_bytes(&bytes, ks)
}

/// The v2 root object of a file (v3 parts merged back in).
pub fn root_json(bytes: &[u8]) -> Result<Json, String> {
    if !zip::looks_like_zip(bytes) {
        if bytes.len() as u64 > MAX_PART_BYTES {
            return Err("file too large".into());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| "the file is not UTF-8 JSON")?;
        return Json::parse(text.strip_prefix('\u{feff}').unwrap_or(text)).map_err(|e| format!("malformed .aegis JSON: {e}"));
    }
    let lim = ZipLimits { max_uncompressed_bytes: MAX_UNPACKED, max_compression_ratio: 2000.0, max_entries: 60_000 };
    let mut parts: BTreeMap<String, Vec<u8>> = zip::unpack(bytes, &lim)?.into_iter().map(|e| (e.name, e.data)).collect();
    if parts.get("mimetype").map(|m| m.as_slice()) != Some(V3_MIME.as_bytes()) {
        return Err("not an AegisSheet file (mimetype)".into());
    }
    let text = |parts: &mut BTreeMap<String, Vec<u8>>, name: &str| -> Result<Option<Json>, String> {
        let Some(b) = parts.remove(name) else { return Ok(None) };
        let t = String::from_utf8(b).map_err(|_| format!("{name} is not UTF-8"))?;
        Json::parse(&t).map(Some).map_err(|e| format!("malformed {name}: {e}"))
    };
    let mut root = text(&mut parts, "workbook.json")?.ok_or("workbook.json is missing")?;
    if let Some(Json::Arr(sheets)) = root_get_mut(&mut root, "sheets") {
        for sh in sheets.iter_mut() {
            let Some(part) = sh.remove("columns_part") else { continue };
            let name = part.as_str().ok_or("bad columns_part")?.to_string();
            let cols = text(&mut parts, &name)?.ok_or_else(|| format!("sheet part missing: {name}"))?;
            if cols.as_arr().is_none() {
                return Err(format!("malformed {name}"));
            }
            sh.set("columns", cols);
        }
    }
    if let Some(h) = text(&mut parts, "history.json")? {
        if h.as_arr().is_none() {
            return Err("malformed history.json".into());
        }
        root.set("commits", h);
    }
    Ok(root)
}

fn root_get_mut<'a>(j: &'a mut Json, key: &str) -> Option<&'a mut Json> {
    match j {
        Json::Obj(m) => m.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn blob_from(nonce: &Json, ct: &Json, tag: &Json) -> Option<EncryptedBlob> {
    Some(EncryptedBlob { nonce: from_hex(nonce.as_str()?)?, ct: from_hex(ct.as_str()?)?, tag: from_hex(tag.as_str()?)? })
}

pub fn load_bytes(bytes: &[u8], ks: &mut KeyStore) -> Result<(Workbook, LoadReport), String> {
    let root = root_json(bytes)?;
    from_json(&root, ks)
}

/// Builds a workbook from the v2 root object.
pub fn from_json(root: &Json, ks: &mut KeyStore) -> Result<(Workbook, LoadReport), String> {
    if root.str_of("format") != Some(FORMAT) {
        return Err("unsupported .aegis format".into());
    }
    let mut rep = LoadReport { version: root.get("version").and_then(Json::as_i64).unwrap_or(1), ..Default::default() };
    let mut wb = Workbook::empty();

    for km in root.get("key_metadata").and_then(Json::as_arr).unwrap_or(&[]) {
        let (Some(id), Some(salt)) = (km.str_of("key_id"), km.str_of("salt").and_then(from_hex)) else { continue };
        let iterations = km.get("iterations").and_then(Json::as_i64).unwrap_or(50_000);
        if !(MIN_KDF_ITERATIONS as i64..=MAX_KDF_ITERATIONS as i64).contains(&iterations) {
            return Err(format!("key '{id}' has an invalid PBKDF2 iteration count ({iterations}; allowed 50,000 - 10,000,000)"));
        }
        let Some(ver) = km.get("verifier") else { continue };
        let (Some(n), Some(c), Some(t)) = (ver.get("nonce"), ver.get("ct"), ver.get("tag")) else { continue };
        if let Some(verifier) = blob_from(n, c, t) {
            ks.set_metadata(id, KeyMetadata { salt, iterations: iterations as u32, verifier });
        }
    }

    let sheets = root.get("sheets").and_then(Json::as_arr).filter(|a| !a.is_empty()).ok_or("no sheets found in .aegis file")?;
    for sh_v in sheets {
        let (Some(name), Some(cols)) = (sh_v.str_of("name"), sh_v.get("columns").and_then(Json::as_arr)) else { continue };
        let si = match wb.add_sheet(name) {
            Ok(i) => i,
            Err(e) => {
                rep.warnings.push(format!("sheet skipped: {e}"));
                continue;
            }
        };
        let sh = &mut wb.sheets_mut()[si];
        sh.frozen_rows = sh_v.get("frozen_rows").and_then(Json::as_i64).unwrap_or(0).clamp(0, 2_000_000) as u64;
        sh.frozen_cols = sh_v.get("frozen_cols").and_then(Json::as_i64).unwrap_or(0).clamp(0, 1024) as u32;
        for (k, v) in sh_v.as_obj().unwrap_or(&[]) {
            if !matches!(k.as_str(), "name" | "columns" | "frozen_rows" | "frozen_cols" | "max_row") {
                sh.extras.push((k.clone(), v.dump()));
            }
        }
        sh.look = aegis_core::present::Look::take_from(&mut sh.extras);
        for (ci, cv) in cols.iter().enumerate() {
            let ci = ci as u32;
            let cs = history_json::column_from_json(cv, ci);
            let (ty, unit) = (cs.ty, cs.unit.clone());
            *sh.column_mut(ci) = cs;
            let row_of = |e: &[Json]| e.first().and_then(Json::as_i64).filter(|r| (0..=LAST_ROW).contains(r)).map(|r| CellCoord::new(r as u64, ci));
            for e in cv.get("values").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some(e) = e.as_arr() else { continue };
                let (Some(at), Some(text)) = (row_of(e), e.get(1).and_then(Json::as_str)) else { continue };
                let flag = e.get(2).and_then(Json::as_str);
                let value = match flag {
                    Some("text") if matches!(ty, StrongType::Any | StrongType::String) => Value::text(text),
                    Some("error") if aegis_core::ErrorCode::parse(text).is_some() => Value::err(aegis_core::ErrorCode::parse(text).unwrap()),
                    _ => parse_typed(text, ty, unit.as_ref()).unwrap_or_else(|_| Value::text(text)),
                };
                let input = input_text(&value);
                sh.put_value(at, input, value);
                rep.cells += 1;
            }
            for e in cv.get("formulas").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some(e) = e.as_arr() else { continue };
                let (Some(at), Some(text)) = (row_of(e), e.get(1).and_then(Json::as_str)) else { continue };
                if !sh.put_formula(at, text) {
                    rep.formulas_unparsed.push(format!("{}!{}: {text}", sh.name, at.to_a1()));
                }
                rep.formulas += 1;
                rep.cells += 1;
            }
            for e in cv.get("encrypted_blobs").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some(e) = e.as_arr().filter(|e| e.len() >= 4) else { continue };
                let (Some(at), Some(blob)) = (row_of(e), blob_from(&e[1], &e[2], &e[3])) else { continue };
                sh.put_value(at, LOCKED_TEXT.to_string(), Value::text(LOCKED_TEXT));
                sh.set_blob(at, Some(blob));
                rep.encrypted_cells += 1;
                rep.cells += 1;
            }
        }
    }
    if wb.sheets().is_empty() {
        return Err("no readable sheets in .aegis file".into());
    }

    for n in root.get("names").and_then(Json::as_arr).unwrap_or(&[]) {
        let (Some(name), Some(f)) = (n.str_of("name"), n.str_of("formula")) else { continue };
        if f.len() > 64 * 1024 || wb.load_name(name, f, n.str_of("comment").unwrap_or("")).is_err() {
            rep.warnings.push(format!("defined name '{name}' skipped"));
        }
    }
    read_wasm(root, &mut wb)?;
    for (k, v) in root.as_obj().unwrap_or(&[]) {
        if !matches!(
            k.as_str(),
            "format"
                | "version"
                | "key_metadata"
                | "sheets"
                | "names"
                | "commits"
                | "staging_branches"
                | "active_scenario_branch"
                | "scenario_branches"
                | "wasm_modules"
                | "wasm_udfs"
        ) {
            if k == "fx" {
                wb.fx = aegis_core::fx::FxTable::from_json(v);
            } else {
                wb.extras.push((k.clone(), v.dump()));
            }
        }
    }
    wb.recalc();
    rep.warnings.extend(history_json::read_history(root, &mut wb));
    Ok((wb, rep))
}

/// WASM modules (verified against their stored SHA-256: a tampered module refuses the whole
/// file, as in the C++ engine) and the UDFs bound to them.
fn read_wasm(root: &Json, wb: &mut Workbook) -> Result<(), String> {
    for mo in root.get("wasm_modules").and_then(Json::as_arr).unwrap_or(&[]) {
        let (Some(name), Some(sha), Some(hex)) = (mo.str_of("name"), mo.str_of("sha256"), mo.str_of("binary_hex")) else {
            return Err("Malformed WASM module entry in .aegis file".into());
        };
        let bytes = from_hex(hex).ok_or_else(|| format!("Corrupt WASM binary hex for module: {name}"))?;
        if !aegis_core::sha256::sha256_hex(&bytes).eq_ignore_ascii_case(sha) {
            return Err(format!("WASM SHA-256 integrity verification failed for module '{name}'"));
        }
        wb.wasm.register_module_verified(name, &bytes, sha).map_err(|e| format!("Failed to restore WASM module '{name}': {e}"))?;
    }
    for uo in root.get("wasm_udfs").and_then(Json::as_arr).unwrap_or(&[]) {
        let (Some(udf), Some(module), Some(func)) = (uo.str_of("udf_name"), uo.str_of("module"), uo.str_of("func")) else { continue };
        let abi = uo.str_of("abi").and_then(WasmAbi::parse).unwrap_or_default();
        wb.wasm.register_udf(udf, module, func, abi, uo.str_of("description").unwrap_or("")).ok();
    }
    Ok(())
}

fn write_wasm(root: &mut Json, wb: &Workbook) {
    let mods: Vec<Json> = wb
        .wasm
        .modules()
        .map(|m| Json::Obj(vec![("name".into(), s(&m.name)), ("sha256".into(), s(&m.sha256)), ("binary_hex".into(), s(&to_hex(&m.binary)))]))
        .collect();
    if !mods.is_empty() {
        root.set("wasm_modules", Json::Arr(mods));
    }
    let udfs: Vec<Json> = wb
        .wasm
        .udfs()
        .map(|u| {
            let mut o = Json::Obj(vec![
                ("udf_name".into(), s(&u.name)),
                ("module".into(), s(&u.module)),
                ("func".into(), s(&u.func)),
                ("abi".into(), s(u.abi.as_str())),
            ]);
            if !u.description.is_empty() {
                o.set("description", s(&u.description));
            }
            o
        })
        .collect();
    if !udfs.is_empty() {
        root.set("wasm_udfs", Json::Arr(udfs));
    }
}

// ---- save ----------------------------------------------------------------------------------

/// The v2 root object of a workbook. Cells of encrypted columns are written as ciphertext only:
/// cells without ciphertext yet are encrypted here (their key must be unlocked).
pub fn to_json(wb: &Workbook, ks: &KeyStore) -> Result<Json, String> {
    let mut root = Json::obj();
    root.set("format", s(FORMAT));
    root.set("version", Json::Int(2));
    let km: Vec<Json> = ks
        .metadata()
        .iter()
        .map(|(id, m)| {
            let mut ver = Json::obj();
            ver.set("nonce", s(&to_hex(&m.verifier.nonce)));
            ver.set("ct", s(&to_hex(&m.verifier.ct)));
            ver.set("tag", s(&to_hex(&m.verifier.tag)));
            Json::Obj(vec![
                ("key_id".into(), s(id)),
                ("salt".into(), s(&to_hex(&m.salt))),
                ("iterations".into(), Json::Int(m.iterations as i64)),
                ("verifier".into(), ver),
            ])
        })
        .collect();
    root.set("key_metadata", Json::Arr(km));

    let mut sheets = Vec::new();
    for sh in wb.sheets() {
        let mut o = Json::obj();
        o.set("name", s(&sh.name));
        o.set("frozen_rows", Json::Int(sh.frozen_rows as i64));
        o.set("frozen_cols", Json::Int(sh.frozen_cols as i64));
        let (rows, used_cols) = sh.used_size();
        let blob_rows = sh.blobs().map(|(a, _)| a.row + 1).max().unwrap_or(0);
        o.set("max_row", Json::Int(rows.max(blob_rows) as i64));
        let ncols = (sh.columns.len() as u32).max(used_cols).max(sh.blobs().map(|(a, _)| a.col + 1).max().unwrap_or(0));
        // per column: (values, formulas, blobs)
        let mut per: Vec<(Vec<Json>, Vec<Json>, Vec<Json>)> = (0..ncols).map(|_| Default::default()).collect();
        for (at, cell) in sh.cells() {
            let cs = sh.column(at.col).cloned().unwrap_or_else(|| ColumnSchema::new(at.col));
            let slot = &mut per[at.col as usize];
            let row = Json::Int(at.row as i64);
            if cs.encrypted {
                let blob = match sh.blob(*at) {
                    Some(b) => b.clone(),
                    None => {
                        if !ks.is_unlocked(&cs.key_id) {
                            return Err(format!(
                                "{}!{}: the key '{}' of this encrypted column is locked; unlock it before saving new values",
                                sh.name,
                                at.to_a1(),
                                cs.key_id
                            ));
                        }
                        let aad = cell_aad(&cs.enc_uid, &cs.key_id, &sh.name, &cs.name, at.row);
                        ks.with_key(&cs.key_id, |k| encrypt(k, cell.value.storage_string().as_bytes(), aad.as_bytes()))??
                    }
                };
                slot.2.push(Json::Arr(vec![row, s(&to_hex(&blob.nonce)), s(&to_hex(&blob.ct)), s(&to_hex(&blob.tag))]));
            } else if cell.input.starts_with('=') && cell.input.len() > 1 {
                slot.1.push(Json::Arr(vec![row, s(&cell.input)]));
            } else if !cell.value.is_empty() {
                let mut e = vec![row, s(&cell.value.storage_string())];
                match &cell.value {
                    Value::Text(t) if !matches!(parse_typed(t, cs.ty, cs.unit.as_ref()), Ok(Value::Text(_))) => e.push(s("text")),
                    Value::Error(_) => e.push(s("error")),
                    _ => {}
                }
                slot.0.push(Json::Arr(e));
            }
        }
        let mut cols = Vec::with_capacity(ncols as usize);
        for (ci, (vals, forms, blobs)) in per.into_iter().enumerate() {
            let cs = sh.column(ci as u32).cloned().unwrap_or_else(|| ColumnSchema::new(ci as u32));
            let mut c = Json::obj();
            c.set("name", s(&cs.name));
            c.set("type", s(cs.ty.as_str()));
            c.set("unit", s(&cs.unit.as_ref().map(|u| u.to_string()).unwrap_or_default()));
            c.set("encrypted", Json::Bool(cs.encrypted));
            c.set("key_id", s(&cs.key_id));
            if !cs.enc_uid.is_empty() {
                c.set("enc_uid", s(&cs.enc_uid));
            }
            c.set("width_px", Json::Int(cs.width_px as i64));
            for (k, v) in &cs.extra {
                c.set(k, Json::Raw(v.clone()));
            }
            c.set("values", Json::Arr(vals));
            c.set("formulas", Json::Arr(forms));
            c.set("encrypted_blobs", Json::Arr(blobs));
            cols.push(c);
        }
        o.set("columns", Json::Arr(cols));
        for (k, v) in sh.look.to_json_keys() {
            o.set(k, v);
        }
        for (k, v) in &sh.extras {
            o.set(k, Json::Raw(v.clone()));
        }
        sheets.push(o);
    }
    root.set("sheets", Json::Arr(sheets));
    let names: Vec<Json> = wb
        .names()
        .map(|d| {
            let mut o = Json::Obj(vec![("name".into(), s(&d.name)), ("formula".into(), s(&format!("={}", d.formula)))]);
            if !d.comment.is_empty() {
                o.set("comment", s(&d.comment));
            }
            o
        })
        .collect();
    if !names.is_empty() {
        root.set("names", Json::Arr(names));
    }
    history_json::write_history(&mut root, wb);
    write_wasm(&mut root, wb);
    if !wb.fx.is_empty() {
        root.set("fx", wb.fx.to_json());
    }
    for (k, v) in &wb.extras {
        root.set(k, Json::Raw(v.clone()));
    }
    Ok(root)
}

/// Serialises a workbook as a v2 JSON text or a v3 ZIP container.
pub fn to_bytes(wb: &Workbook, ks: &KeyStore, version: Version) -> Result<Vec<u8>, String> {
    let mut root = to_json(wb, ks)?;
    if version == Version::V2 {
        let text = root.dump();
        if text.len() as u64 > MAX_PART_BYTES {
            return Err(format!("workbook too large for one v2 file ({} MiB); save as v3", text.len() >> 20));
        }
        return Ok(text.into_bytes());
    }
    root.set("version", Json::Int(3));
    let mut parts: Vec<(String, String)> = Vec::new();
    if let Some(Json::Arr(sheets)) = root_get_mut(&mut root, "sheets") {
        for (i, sh) in sheets.iter_mut().enumerate() {
            let Some(cols) = sh.remove("columns") else { continue };
            let name = format!("sheets/{i}.json");
            let body = cols.dump();
            if body.len() as u64 > MAX_PART_BYTES {
                return Err(format!("sheet {} is too large for one part ({} MiB)", i + 1, body.len() >> 20));
            }
            sh.set("columns_part", s(&name));
            parts.push((name, body));
        }
    }
    if let Some(h) = root.remove("commits") {
        parts.push(("history.json".into(), h.dump()));
    }
    let head = root.dump();
    if head.len() as u64 > MAX_PART_BYTES {
        return Err("workbook metadata too large for one part".into());
    }
    let mut entries: Vec<(&str, &[u8])> = vec![("mimetype", V3_MIME.as_bytes()), ("workbook.json", head.as_bytes())];
    entries.extend(parts.iter().map(|(n, b)| (n.as_str(), b.as_bytes())));
    zip::pack(&entries, &["mimetype"])
}

/// Saves atomically (see `aegis_security::fs::atomic_write`).
pub fn save(wb: &Workbook, ks: &KeyStore, path: &Path, version: Version) -> Result<(), String> {
    let bytes = to_bytes(wb, ks, version)?;
    aegis_security::fs::atomic_write(path, &bytes, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Workbook {
        let mut wb = Workbook::new();
        for (a, t) in [
            ("A1", "00101"),
            ("A2", "1-2"),
            ("B1", "120 kg"),
            ("B2", "0.5 kg"),
            ("C1", "=B1*2"),
            ("C2", "=SUM(B1:B2)"),
            ("D1", "'42"),
            ("D2", "2026-11-01"),
            ("E1", "#N/A"),
            ("E2", "TRUE"),
        ] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.define_name_with_comment("rate", "=0.05", "tax").unwrap();
        wb.sheet_mut("Sheet1").unwrap().extras.push(("cell_macros".into(), "[]".into()));
        let look = &mut wb.sheet_mut("Sheet1").unwrap().look;
        look.styles.set(CellCoord::new(0, 0), aegis_core::present::CellStyle { bold: true, num_format: "0.0".into(), ..Default::default() });
        look.notes.insert(CellCoord::new(1, 1), "note".into());
        wb.extras.push(("vba_project".into(), "\"00ff\"".into()));
        wb.fx = aegis_core::fx::FxTable::parse_text("2026-01-31 USD KRW 1350.25").unwrap();
        wb.edit("Sheet1", CellCoord::new(5, 5), "7", "alice", "human", "", aegis_core::history::AuditMeta::default()).unwrap();
        wb.recalc();
        wb
    }

    #[test]
    fn v2_and_v3_round_trip() {
        let wb = sample();
        let ks = KeyStore::new();
        for ver in [Version::V2, Version::V3] {
            let bytes = to_bytes(&wb, &ks, ver).unwrap();
            let mut ks2 = KeyStore::new();
            let (back, rep) = load_bytes(&bytes, &mut ks2).unwrap();
            assert!(rep.formulas_unparsed.is_empty());
            for a in ["A1", "A2", "B1", "C1", "C2", "D1", "D2", "E1", "E2"] {
                assert_eq!(back.value_a1("Sheet1", a), wb.value_a1("Sheet1", a), "{a} {ver:?}");
                assert_eq!(back.input("Sheet1", CellCoord::from_a1(a).unwrap()), wb.input("Sheet1", CellCoord::from_a1(a).unwrap()), "{a} input");
            }
            assert_eq!(back.value_a1("Sheet1", "C2").display(), "120.5 kg");
            assert_eq!(back.names().next().unwrap().comment, "tax");
            assert_eq!(back.sheet("Sheet1").unwrap().extras, wb.sheet("Sheet1").unwrap().extras);
            assert!(back.sheet("Sheet1").unwrap().look.style(CellCoord::new(0, 0)).is_some_and(|st| st.bold && st.num_format == "0.0"));
            assert_eq!(back.sheet("Sheet1").unwrap().look.notes.len(), 1);
            assert_eq!(back.extras, wb.extras);
            assert_eq!(back.fx, wb.fx);
            assert_eq!(back.history.commits(), wb.history.commits());
            // saving again gives the same bytes
            assert_eq!(to_bytes(&back, &ks2, ver).unwrap(), bytes);
        }
    }

    #[test]
    fn encrypted_columns_survive_locked() {
        if !aegis_security::sys::available() {
            return;
        }
        let mut wb = sample();
        let mut ks = KeyStore::new();
        ks.create_key("pii", "long passphrase", MIN_KDF_ITERATIONS).unwrap();
        ks.encrypt_column(&mut wb, "Sheet1", 0, "pii").unwrap();
        let bytes = to_bytes(&wb, &ks, Version::V3).unwrap();
        assert!(!bytes.windows(5).any(|w| w == b"00101"), "no plaintext in the file");
        // opened without the passphrase: locked cells, ciphertext saved back unchanged
        let mut locked = KeyStore::new();
        let (wb2, rep) = load_bytes(&bytes, &mut locked).unwrap();
        assert_eq!(rep.encrypted_cells, 2);
        assert_eq!(wb2.value_a1("Sheet1", "A1").display(), LOCKED_TEXT);
        let again = to_bytes(&wb2, &locked, Version::V3).unwrap();
        let mut open = KeyStore::new();
        let (mut wb3, _) = load_bytes(&again, &mut open).unwrap();
        open.unlock("pii", "long passphrase").unwrap();
        assert_eq!(open.reveal(&mut wb3).unwrap(), 2);
        wb3.recalc();
        assert_eq!(wb3.value_a1("Sheet1", "A1").display(), "00101");
    }

    #[test]
    fn wasm_modules_round_trip_and_verify() {
        use aegis_core::wasm::samples;
        let mut wb = Workbook::new();
        wb.wasm.register_module("tax", &samples::tax_calculator()).unwrap();
        wb.wasm.register_udf("TAX", "tax", "calc_tax", WasmAbi::Float64, "sales tax").unwrap();
        wb.set_a1("Sheet1", "A1", "=WASM.TAX(200,0.1)").unwrap();
        wb.recalc();
        let ks = KeyStore::new();
        let bytes = to_bytes(&wb, &ks, Version::V2).unwrap();
        let (back, _) = load_bytes(&bytes, &mut KeyStore::new()).unwrap();
        assert_eq!(back.value_a1("Sheet1", "A1").display(), "20");
        assert_eq!(back.wasm.udf("tax").unwrap().description, "sales tax");
        assert!(back.extras.is_empty());
        assert_eq!(to_bytes(&back, &ks, Version::V2).unwrap(), bytes);
        // one flipped byte in the module (the f64.mul opcode a2 -> a0) refuses the file
        let text = String::from_utf8(bytes).unwrap().replacen("2001a20b", "2001a00b", 1);
        assert!(load_bytes(text.as_bytes(), &mut KeyStore::new()).unwrap_err().contains("integrity"));
    }

    #[test]
    fn hostile_files() {
        let mut ks = KeyStore::new();
        assert!(load_bytes(b"{\"format\":\"Other\"}", &mut ks).is_err());
        assert!(load_bytes(b"{\"format\":\"AegisSheet-v1\",\"sheets\":[]}", &mut ks).is_err());
        let bad_kdf = br#"{"format":"AegisSheet-v1","key_metadata":[{"key_id":"k","salt":"00","iterations":-1,"verifier":{"nonce":"00","ct":"00","tag":"00"}}],"sheets":[{"name":"S","columns":[]}]}"#;
        assert!(load_bytes(bad_kdf, &mut ks).unwrap_err().contains("iteration"));
        // an unknown formula is kept as written
        let f = br#"{"format":"AegisSheet-v1","version":2,"sheets":[{"name":"S","columns":[{"name":"A","formulas":[[0,"=1+*2"]],"values":[[1,"5"]]}]}]}"#;
        let (wb, rep) = load_bytes(f, &mut ks).unwrap();
        assert_eq!(rep.formulas_unparsed.len(), 1);
        assert_eq!(wb.input("S", CellCoord::new(0, 0)), Some("=1+*2"));
        let back = String::from_utf8(to_bytes(&wb, &ks, Version::V2).unwrap()).unwrap();
        assert!(back.contains("\"formulas\":[[0,\"=1+*2\"]]"));
    }
}
