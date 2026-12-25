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
use aegis_core::formula::registry::FunctionRegistry;
use aegis_core::packages::{extensions_from_json, extensions_to_json, PackageRequirement};
use aegis_core::value::{input_text, parse_typed, Array};
use aegis_core::wasm::WasmAbi;
use aegis_core::{CellCoord, ColumnSchema, EncryptedBlob, ErrorCode, StrongType, Value, Workbook};
use aegis_security::guard::ZipLimits;
use aegis_security::keystore::{cell_aad, encrypt, sealed_text, KeyMetadata, MAX_KDF_ITERATIONS, MIN_KDF_ITERATIONS};
use aegis_security::{from_hex, to_hex, KeyStore};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

pub const FORMAT: &str = "AegisSheet-v1";
pub const V3_MIME: &str = "application/vnd.aegissheet+zip";
/// Largest single JSON text (one part of a v3 file, or a whole v2 file)
pub const MAX_PART_BYTES: u64 = 2 * 1024 * 1024 * 1024 - 1;
/// Largest total of a v3 file's unpacked parts
pub const MAX_UNPACKED: u64 = 16 * 1024 * 1024 * 1024;
/// Highest row index a file may use, 16 times Excel's last row. Rows beyond it come from a
/// damaged file; taking them made every scan over the used rows endless.
const LAST_ROW: i64 = (1 << 24) - 1;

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
    /// formula cells displaying a preserved cached value because a required package is absent
    pub cached_formula_cells: u64,
    /// packages listed in `requires` that are not installed in this build
    pub missing_packages: Vec<PackageRequirement>,
    pub warnings: Vec<String>,
}

fn s(v: &str) -> Json {
    Json::Str(v.to_string())
}

// ---- load ----------------------------------------------------------------------------------

/// Reads a v2 or v3 file. Key metadata goes into `ks` (keys stay locked).
pub fn load(path: &Path, ks: &mut KeyStore) -> Result<(Workbook, LoadReport), String> {
    load_with_registry(path, ks, FunctionRegistry::default())
}

/// Reads a v2 or v3 file using an explicit [`FunctionRegistry`] (e.g. `core_only()` to simulate
/// a PC without optional packages installed).
pub fn load_with_registry(path: &Path, ks: &mut KeyStore, registry: FunctionRegistry) -> Result<(Workbook, LoadReport), String> {
    let bytes = aegis_security::fs::read_limited(path, MAX_PART_BYTES.max(4 * 1024 * 1024 * 1024))?;
    load_bytes_with_registry(&bytes, ks, registry)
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
    load_bytes_with_registry(bytes, ks, FunctionRegistry::default())
}

pub fn load_bytes_with_registry(bytes: &[u8], ks: &mut KeyStore, registry: FunctionRegistry) -> Result<(Workbook, LoadReport), String> {
    let root = root_json(bytes)?;
    from_json_with_registry(&root, ks, registry)
}

/// Builds a workbook from the v2 root object using the default registry.
pub fn from_json(root: &Json, ks: &mut KeyStore) -> Result<(Workbook, LoadReport), String> {
    from_json_with_registry(root, ks, FunctionRegistry::default())
}

fn decode_cached_cell(j: &Json, ty: StrongType, unit: Option<&aegis_core::Unit>) -> Value {
    if let Some(t) = j.as_str() {
        if t.is_empty() {
            return Value::Empty;
        }
        return parse_typed(t, ty, unit).unwrap_or_else(|_| Value::text(t));
    }
    if let Some(arr) = j.as_arr() {
        let Some(text) = arr.first().and_then(Json::as_str) else { return Value::Empty };
        let flag = arr.get(1).and_then(Json::as_str);
        return match flag {
            Some("text") => Value::text(text),
            Some("error") => ErrorCode::parse(text).map(Value::err).unwrap_or_else(|| Value::text(text)),
            Some("empty") => Value::Empty,
            _ => parse_typed(text, ty, unit).unwrap_or_else(|_| Value::text(text)),
        };
    }
    Value::Empty
}

/// Whether a text is the same text once a file is read, without being marked as one.
fn reads_back(t: &str, ty: StrongType, unit: Option<&aegis_core::Unit>) -> bool {
    matches!(parse_typed(t, ty, unit), Ok(Value::Text(u)) if *u == *t)
}

fn encode_cached_cell(v: &Value, ty: StrongType, unit: Option<&aegis_core::Unit>) -> Json {
    match v {
        Value::Empty => Json::Arr(vec![s(""), s("empty")]),
        Value::Text(t) if !reads_back(t, ty, unit) || t.is_empty() => Json::Arr(vec![s(t), s("text")]),
        Value::Error(_) => Json::Arr(vec![s(&v.storage_string()), s("error")]),
        _ => s(&v.storage_string()),
    }
}

/// Builds a workbook from the v2 root object using an explicit [`FunctionRegistry`].
pub fn from_json_with_registry(root: &Json, ks: &mut KeyStore, registry: FunctionRegistry) -> Result<(Workbook, LoadReport), String> {
    // cells in rows no sheet has
    let misplaced = std::cell::Cell::new(0u64);
    if root.str_of("format") != Some(FORMAT) {
        return Err("unsupported .aegis format".into());
    }
    let mut rep = LoadReport { version: root.get("version").and_then(Json::as_i64).unwrap_or(1), ..Default::default() };
    let mut wb = Workbook::empty_with_registry(registry);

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
        if let Some(ext) = sh_v.get("extensions") {
            sh.extensions = extensions_from_json(ext);
        }
        for (k, v) in sh_v.as_obj().unwrap_or(&[]) {
            if !matches!(k.as_str(), "name" | "columns" | "frozen_rows" | "frozen_cols" | "max_row" | "extensions") {
                sh.extras.push((k.clone(), v.dump()));
            }
        }
        sh.look = aegis_core::present::Look::take_from(&mut sh.extras);
        for (ci, cv) in cols.iter().enumerate() {
            let ci = ci as u32;
            let cs = history_json::column_from_json(cv, ci);
            let (ty, unit) = (cs.ty, cs.unit.clone());
            *sh.column_mut(ci) = cs;
            let row_of = |e: &[Json]| {
                let row = e.first().and_then(Json::as_i64)?;
                if !(0..=LAST_ROW).contains(&row) {
                    misplaced.set(misplaced.get() + 1);
                    return None;
                }
                Some(CellCoord::new(row as u64, ci))
            };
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
            let mut fcache: HashMap<u64, (Value, Option<Arc<Array>>)> = HashMap::new();
            for e in cv.get("formula_cache").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some(e) = e.as_arr() else { continue };
                let Some(at) = row_of(e) else { continue };
                if e.len() >= 5 && e.get(1).and_then(Json::as_str) == Some("array") {
                    let (Some(rows), Some(cols), Some(items)) = (
                        e.get(2).and_then(Json::as_i64).filter(|&n| n > 0 && n <= 1_000_000),
                        e.get(3).and_then(Json::as_i64).filter(|&n| n > 0 && n <= 16_384),
                        e.get(4).and_then(Json::as_arr),
                    ) else {
                        continue;
                    };
                    let (rows, cols) = (rows as usize, cols as usize);
                    if items.len() == rows.saturating_mul(cols) {
                        let data: Vec<Value> = items.iter().map(|it| decode_cached_cell(it, StrongType::Any, None)).collect();
                        let top = data.first().cloned().unwrap_or(Value::Empty);
                        fcache.insert(at.row, (top, Some(Arc::new(Array::new(rows, cols, data)))));
                    }
                    continue;
                }
                let Some(text) = e.get(1).and_then(Json::as_str) else { continue };
                let flag = e.get(2).and_then(Json::as_str);
                let val = match flag {
                    Some("text") => Value::text(text),
                    Some("error") => ErrorCode::parse(text).map(Value::err).unwrap_or_else(|| Value::text(text)),
                    Some("empty") => Value::Empty,
                    _ => parse_typed(text, ty, unit.as_ref()).unwrap_or_else(|_| Value::text(text)),
                };
                fcache.insert(at.row, (val, None));
            }
            for e in cv.get("formulas").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some(e) = e.as_arr() else { continue };
                let (Some(at), Some(text)) = (row_of(e), e.get(1).and_then(Json::as_str)) else { continue };
                let ok = match fcache.remove(&at.row) {
                    Some((cached, spill)) => sh.put_formula_with_cache(at, text, cached, spill),
                    None => sh.put_formula(at, text),
                };
                if !ok {
                    rep.formulas_unparsed.push(format!("{}!{}: {text}", sh.name, at.to_a1()));
                }
                rep.formulas += 1;
                rep.cells += 1;
            }
            for e in cv.get("encrypted_blobs").and_then(Json::as_arr).unwrap_or(&[]) {
                let Some(e) = e.as_arr().filter(|e| e.len() >= 4) else { continue };
                let (Some(at), Some(blob)) = (row_of(e), blob_from(&e[1], &e[2], &e[3])) else { continue };
                sh.put_locked(at);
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
        let on = |k: &str| n.get(k).and_then(Json::as_bool).unwrap_or(false);
        wb.set_name_kind(name, on("relative"), on("hidden"));
    }
    if let Some(reqs) = root.get("requires").and_then(Json::as_arr) {
        for r in reqs {
            if let Some(req) = PackageRequirement::from_json(r) {
                wb.requires.push(req);
            }
        }
    }
    if let Some(ext) = root.get("extensions") {
        wb.extensions = extensions_from_json(ext);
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
                | "requires"
                | "extensions"
        ) {
            if k == "fx" {
                wb.fx = aegis_core::fx::FxTable::from_json(v);
            } else {
                wb.extras.push((k.clone(), v.dump()));
            }
        }
    }
    wb.recalc();
    wb.drop_saved_secrets();
    for sh in wb.sheets() {
        for (_, c) in sh.cells() {
            if c.cached_preserved && !c.missing_functions.is_empty() {
                rep.cached_formula_cells += 1;
            }
        }
    }
    if misplaced.get() > 0 {
        rep.warnings.push(format!("the file is damaged: {} entries stood in rows that do not exist and were left out", misplaced.get()));
    }
    rep.missing_packages = wb.missing_packages();
    for req in &rep.missing_packages {
        rep.warnings.push(format!("missing package '{}' (>= {}): cached formula values and extension data are preserved", req.id, req.min));
    }
    rep.warnings.extend(history_json::read_history(root, &mut wb));
    // first: the desktop shows one note, and this one is about numbers on the sheet
    rep.warnings.splice(0..0, crate::adopt_column_titles(&mut wb));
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

    // a formula over an encrypted column is saved without its result, which is calculated again
    let secret = wb.secret_results();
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
        #[derive(Default)]
        struct ColBuckets {
            values: Vec<Json>,
            formulas: Vec<Json>,
            formula_cache: Vec<Json>,
            blobs: Vec<Json>,
        }
        let mut per: Vec<ColBuckets> = (0..ncols).map(|_| ColBuckets::default()).collect();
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
                        ks.with_key(&cs.key_id, |k| encrypt(k, sealed_text(&cell.value, cs.ty).as_bytes(), aad.as_bytes()))??
                    }
                };
                slot.blobs.push(Json::Arr(vec![row, s(&to_hex(&blob.nonce)), s(&to_hex(&blob.ct)), s(&to_hex(&blob.tag))]));
            } else if cell.input.starts_with('=') && cell.input.len() > 1 {
                slot.formulas.push(Json::Arr(vec![row.clone(), s(&cell.input)]));
                if secret.has(sh, *at) {
                    continue;
                }
                if let Some(arr) = &cell.spill {
                    if arr.rows * arr.cols > 1 {
                        let items: Vec<Json> = arr.data.iter().map(|v| encode_cached_cell(v, StrongType::Any, None)).collect();
                        slot.formula_cache.push(Json::Arr(vec![row, s("array"), Json::Int(arr.rows as i64), Json::Int(arr.cols as i64), Json::Arr(items)]));
                    } else if !cell.value.is_empty() {
                        let mut e = vec![row, s(&cell.value.storage_string())];
                        match &cell.value {
                            Value::Text(t) if !reads_back(t, cs.ty, cs.unit.as_ref()) => e.push(s("text")),
                            Value::Error(_) => e.push(s("error")),
                            _ => {}
                        }
                        slot.formula_cache.push(Json::Arr(e));
                    }
                } else if cell.formula.is_some() && !cell.value.is_empty() {
                    let mut e = vec![row, s(&cell.value.storage_string())];
                    match &cell.value {
                        Value::Text(t) if !reads_back(t, cs.ty, cs.unit.as_ref()) => e.push(s("text")),
                        Value::Error(_) => e.push(s("error")),
                        _ => {}
                    }
                    slot.formula_cache.push(Json::Arr(e));
                }
            } else if !cell.value.is_empty() {
                let mut e = vec![row, s(&cell.value.storage_string())];
                match &cell.value {
                    Value::Text(t) if !reads_back(t, cs.ty, cs.unit.as_ref()) => e.push(s("text")),
                    Value::Error(_) => e.push(s("error")),
                    _ => {}
                }
                slot.values.push(Json::Arr(e));
            }
        }
        let mut cols = Vec::with_capacity(ncols as usize);
        for (ci, b) in per.into_iter().enumerate() {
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
            // a title that was typed over is a value like the others and no longer readable
            let readable = sh.readable_title(ci as u32);
            let mut cs = cs;
            if cs.title_cell().is_some() && readable.is_none() {
                cs.set_title_cell(None);
            }
            for (k, v) in &cs.extra {
                c.set(k, Json::Raw(v.clone()));
            }
            c.set("values", Json::Arr(b.values));
            c.set("formulas", Json::Arr(b.formulas));
            if !b.formula_cache.is_empty() {
                c.set("formula_cache", Json::Arr(b.formula_cache));
            }
            c.set("encrypted_blobs", Json::Arr(b.blobs));
            cols.push(c);
        }
        o.set("columns", Json::Arr(cols));
        if !sh.extensions.is_empty() {
            o.set("extensions", extensions_to_json(&sh.extensions));
        }
        // a condition of an encrypted column says what is in it
        let told = |c: u32| sh.is_encrypted(c) && sh.look.has_condition(c);
        let look = if (0..sh.columns.len() as u32).any(told) {
            let mut look = sh.look.clone();
            look.drop_conditions(&told);
            std::borrow::Cow::Owned(look)
        } else {
            std::borrow::Cow::Borrowed(&sh.look)
        };
        for (k, v) in look.to_json_keys() {
            o.set(k, v);
        }
        let secret = |sheet: &str, c: u32| wb.sheet(sheet).is_some_and(|s| s.is_encrypted(c));
        let bare = aegis_core::pivot::extras_without_labels(sh, &secret);
        for (k, v) in bare.as_ref().unwrap_or(&sh.extras) {
            o.set(k, Json::Raw(v.clone()));
        }
        sheets.push(o);
    }
    root.set("sheets", Json::Arr(sheets));
    let reqs = wb.effective_requires();
    if !reqs.is_empty() {
        root.set("requires", Json::Arr(reqs.iter().map(|r| r.to_json()).collect()));
    }
    if !wb.extensions.is_empty() {
        root.set("extensions", extensions_to_json(&wb.extensions));
    }
    let names: Vec<Json> = wb
        .names()
        .map(|d| {
            let mut o = Json::Obj(vec![("name".into(), s(&d.name)), ("formula".into(), s(&format!("={}", d.formula)))]);
            if !d.comment.is_empty() {
                o.set("comment", s(&d.comment));
            }
            for (k, _) in [("relative", d.relative), ("hidden", d.hidden)].iter().filter(|p| p.1) {
                o.set(k, Json::Bool(true));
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
    use aegis_core::LOCKED_TEXT;

    #[test]
    fn rows_no_sheet_has_are_left_out_with_a_warning() {
        let mut wb = Workbook::new();
        wb.set_a1("Sheet1", "A1", "kept").unwrap();
        wb.set_a1("Sheet1", "A3", "lost").unwrap();
        wb.set_a1("Sheet1", "B1", "=COUNTA(A:A)").unwrap();
        let text = to_json(&wb, &KeyStore::new()).unwrap().dump();
        assert!(text.contains("[2,\"lost\"]"), "{text}");
        let damaged = text.replace("[2,\"lost\"]", "[1099511627775,\"lost\"]");
        let (back, rep) = load_bytes(damaged.as_bytes(), &mut KeyStore::new()).unwrap();
        assert_eq!(back.value_a1("Sheet1", "B1").display(), "1");
        assert_eq!(back.sheets()[0].used_size().0, 1);
        assert!(rep.warnings.iter().any(|w| w.contains("damaged")), "{:?}", rep.warnings);
    }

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
    fn the_title_of_an_encrypted_column_is_saved_readable() {
        if !aegis_security::sys::available() {
            return;
        }
        let mut wb = Workbook::new();
        for (a, t) in
            [("A1", "이름"), ("B1", "전화"), ("A2", "김"), ("B2", "010-1234-5678"), ("A3", "이"), ("B3", "'01055556666"), ("C1", "나이"), ("C2", "30")]
        {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        let mut ks = KeyStore::new();
        ks.create_key("pii", "passphrase!", MIN_KDF_ITERATIONS).unwrap();
        ks.encrypt_column(&mut wb, "Sheet1", 1, "pii").unwrap();
        let bytes = to_bytes(&wb, &ks, Version::V2).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("전화") && !text.contains("010-1234") && !text.contains("5555"), "{text}");
        let mut locked = KeyStore::new();
        let (back, _) = load_bytes(&bytes, &mut locked).unwrap();
        assert_eq!(back.value_a1("Sheet1", "B1").display(), "전화");
        assert_eq!(back.value_a1("Sheet1", "B2").display(), LOCKED_TEXT);
        // saved again without the key: the same file
        assert_eq!(to_bytes(&back, &locked, Version::V2).unwrap(), bytes);
        let o = aegis_core::sql::SqlOptions::default();
        let r = aegis_core::sql::execute(&back, "SELECT 이름, 전화 FROM Sheet1", &o).unwrap();
        assert_eq!(r.rows.len(), 2);
        // an old file, whose title is hidden, still answers for the other columns
        wb.sheet_mut("Sheet1").unwrap().column_mut(1).set_title_cell(None);
        let (old, _) = load_bytes(&to_bytes(&wb, &ks, Version::V3).unwrap(), &mut KeyStore::new()).unwrap();
        assert_eq!(old.value_a1("Sheet1", "B1").display(), LOCKED_TEXT);
        let r = aegis_core::sql::execute(&old, "SELECT 이름, B FROM Sheet1", &o).unwrap();
        assert_eq!((r.rows.len(), r.rows[0][0].display()), (2, "김".to_string()));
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
    fn filters_do_not_tell_what_is_in_encrypted_columns() {
        if !aegis_security::sys::available() {
            return;
        }
        use aegis_core::autofilter::Condition;
        let mut wb = Workbook::new();
        for (a, v) in [("A1", "주민번호"), ("B1", "부서"), ("A2", "비밀값"), ("B2", "공개값"), ("A3", "x"), ("B3", "y")] {
            wb.set_a1("Sheet1", a, v).unwrap();
        }
        let mut f = aegis_core::present::AutoFilter { c1: 1, last_row: Some(2), ..Default::default() };
        f.put(0, Condition { values: Some(["비밀값".to_string()].into()), ..Default::default() });
        f.put(1, Condition { values: Some(["공개값".to_string()].into()), ..Default::default() });
        wb.sheet_mut("Sheet1").unwrap().look.filter = Some(f);
        let mut ks = KeyStore::new();
        ks.create_key("pii", "long passphrase", MIN_KDF_ITERATIONS).unwrap();
        ks.encrypt_column(&mut wb, "Sheet1", 0, "pii").unwrap();
        let bytes = to_bytes(&wb, &ks, Version::V2).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("비밀값") && text.contains("공개값"));
        assert!(wb.sheet("Sheet1").unwrap().look.has_condition(0), "the open workbook keeps it");
        let (back, _) = load_bytes(&bytes, &mut KeyStore::new()).unwrap();
        let look = &back.sheet("Sheet1").unwrap().look;
        assert!(!look.has_condition(0) && look.has_condition(1));
        // nor in a file for Excel
        let (x, _) = crate::xlsx::export(&wb, &Default::default()).unwrap();
        for part in crate::zip::unpack(&x, &Default::default()).unwrap() {
            assert!(!String::from_utf8_lossy(&part.data).contains("비밀값"), "{}", part.name);
        }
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

    #[test]
    fn missing_package_preserves_cached_values_spills_extensions_and_requires() {
        use aegis_core::packages::ExtensionSlot;
        let reg_stem = aegis_stem_fns::registry_with_stem();
        let mut wb = Workbook::with_registry(reg_stem.clone());
        wb.set_a1("Sheet1", "A1", "=MDETERM({4,7;2,6})").unwrap();
        wb.set_a1("Sheet1", "B1", "=MMULT({1,2;3,4},{5;6})").unwrap();
        wb.set_a1("Sheet1", "D1", "=SUM(B1:B2)").unwrap();
        wb.extensions.insert("db".into(), ExtensionSlot::new("1.0", Json::Obj(vec![("tables".into(), Json::Arr(vec![s("Orders")]))])));
        wb.sheet_mut("Sheet1").unwrap().extensions.insert("bi".into(), ExtensionSlot::new("1.0", Json::Obj(vec![("dashboard".into(), Json::Bool(true))])));
        wb.recalc();
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), "10");
        assert_eq!(wb.value_a1("Sheet1", "B1").display(), "17");
        assert_eq!(wb.value_a1("Sheet1", "B2").display(), "39");
        assert_eq!(wb.value_a1("Sheet1", "D1").display(), "56");

        let ks = KeyStore::new();
        for ver in [Version::V2, Version::V3] {
            let saved = to_bytes(&wb, &ks, ver).unwrap();
            // Simulate a PC WITHOUT STEM installed (core_only registry!)
            let (pc_without_stem, rep) = load_bytes_with_registry(&saved, &mut KeyStore::new(), FunctionRegistry::core_only()).unwrap();
            assert_eq!(rep.cached_formula_cells, 2);
            assert!(rep.missing_packages.iter().any(|r| r.id == "stem"));
            assert!(rep.warnings.iter().any(|w| w.contains("stem")));
            // Last cached scalar AND spilled array values are visible instead of #NAME?, and downstream SUM still works!
            assert_eq!(pc_without_stem.value_a1("Sheet1", "A1").display(), "10");
            assert_eq!(pc_without_stem.value_a1("Sheet1", "B1").display(), "17");
            assert_eq!(pc_without_stem.value_a1("Sheet1", "B2").display(), "39");
            assert_eq!(pc_without_stem.value_a1("Sheet1", "D1").display(), "56");
            assert!(pc_without_stem.missing_package_notice_for_cell("Sheet1", CellCoord::from_a1("A1").unwrap()).unwrap().contains("stem"));
            // Re-save on the PC without STEM
            let resaved = to_bytes(&pc_without_stem, &ks, ver).unwrap();
            // Re-open on a PC WITH STEM: everything recalculates identically and extensions/requires survived!
            let (pc_with_stem, rep2) = load_bytes_with_registry(&resaved, &mut KeyStore::new(), reg_stem.clone()).unwrap();
            assert_eq!(rep2.cached_formula_cells, 0);
            assert_eq!(pc_with_stem.value_a1("Sheet1", "A1").display(), "10");
            assert_eq!(pc_with_stem.value_a1("Sheet1", "B1").display(), "17");
            assert_eq!(pc_with_stem.value_a1("Sheet1", "B2").display(), "39");
            assert_eq!(pc_with_stem.value_a1("Sheet1", "D1").display(), "56");
            assert_eq!(pc_with_stem.extensions, wb.extensions);
            assert_eq!(pc_with_stem.sheet("Sheet1").unwrap().extensions, wb.sheet("Sheet1").unwrap().extensions);
            assert!(pc_with_stem.effective_requires().iter().any(|r| r.id == "stem"));
        }
    }

    #[test]
    fn a_text_with_a_quote_in_front_keeps_it() {
        let mut wb = Workbook::new();
        for (a, t) in [("A1", "''25년"), ("A2", "'=1+1"), ("A3", "'007"), ("A4", "=A1&\"\""), ("A5", "'")] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        for v in [Version::V2, Version::V3] {
            let bytes = to_bytes(&wb, &KeyStore::new(), v).unwrap();
            let (back, _) = load_bytes(&bytes, &mut KeyStore::new()).unwrap();
            let got = ["A1", "A2", "A3", "A4"].map(|a| back.value_a1("Sheet1", a).display());
            assert_eq!(got, ["'25년", "=1+1", "007", "'25년"]);
        }
    }

    #[test]
    fn older_filters_and_pivots_over_column_names_are_marked_on_opening() {
        use aegis_core::pivot::{pivots, PivotOp, PivotTable};
        use aegis_core::present::{Area, AutoFilter};
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        let mut wb = Workbook::new();
        crate::csv::import(&mut wb, "Sheet1", "지역,매출\n부산,5\n서울,7\n".as_bytes(), &Default::default()).unwrap();
        let name = wb.sheets()[0].name.clone();
        let p = PivotTable {
            name: "피벗".into(),
            source_sheet: name.clone(),
            source: Area::new(at("A1"), at("B2")),
            names_as_titles: false,
            output: Area::cell(at("A1")),
            group_col: 0,
            value_col: 1,
            op: PivotOp::Sum,
            caption: String::new(),
            more: Default::default(),
        };
        wb.create_pivot("Pivot", p).unwrap();
        wb.sheet_mut(&name).unwrap().look.filter = Some(AutoFilter { c1: 1, ..Default::default() });
        // 2.2 writes neither mark
        let text = to_json(&wb, &KeyStore::new()).unwrap().dump();
        assert!(!text.contains("names_as_titles"));
        let open = |text: &str| from_json(&Json::parse(text).unwrap(), &mut KeyStore::new()).unwrap();
        let (mut back, rep) = open(&text);
        assert!(rep.warnings.iter().any(|w| w.contains("'피벗'") && w.contains("새로 고침")), "{:?}", rep.warnings);
        assert!(back.sheet(&name).unwrap().look.filter.as_ref().unwrap().names_as_titles);
        assert_eq!(back.value_a1("Pivot", "B3").display(), "7", "opening a file changes no numbers");
        back.refresh_pivot("Pivot", 0).unwrap();
        assert_eq!((back.value_a1("Pivot", "B1").display(), back.value_a1("Pivot", "B4").display()), ("합계: 매출".into(), "12".into()));
        // saved with the marks, nothing is left to say
        let (again, rep) = open(&to_json(&back, &KeyStore::new()).unwrap().dump());
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        assert!(pivots(again.sheet("Pivot").unwrap())[0].names_as_titles);
    }
}
