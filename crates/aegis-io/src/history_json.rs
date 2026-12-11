//! The edit history, pending AI drafts and scenario branches of a `.aegis` file, in exactly the
//! JSON the C++ engine reads and writes (`commits`, `staging_branches`, `active_scenario_branch`,
//! `scenario_branches`).

use crate::json::Json;
use aegis_core::history::{ActorKind, CellChange, Commit, RawCellState, ScenarioBranch, ScenarioCell, ScenarioSheet, ScenarioSnapshot, StagingBranch};
use aegis_core::{CellCoord, ColumnSchema, EncryptedBlob, StrongType, Unit, Workbook};
use aegis_security::{from_hex, to_hex};

/// Highest row index a file may use (2^40 - 1, as the C++ engine)
const LAST_ROW: i64 = (1 << 40) - 1;

fn s(v: &str) -> Json {
    Json::Str(v.to_string())
}

fn st(j: &Json, k: &str) -> String {
    j.str_of(k).unwrap_or("").to_string()
}

fn flag(j: &Json, k: &str) -> bool {
    j.get(k).and_then(Json::as_bool).unwrap_or(false)
}

fn uint(j: &Json, k: &str) -> u64 {
    j.get(k).and_then(Json::as_i64).unwrap_or(0).max(0) as u64
}

// ---- commits ----------------------------------------------------------------------------------

pub fn commits_to_json(commits: &[Commit]) -> Json {
    Json::Arr(
        commits
            .iter()
            .map(|c| {
                let mut o = Json::obj();
                o.set("id", Json::Int(c.id as i64));
                o.set("hash", s(&c.hash));
                o.set("parent_id", Json::Int(c.parent_id as i64));
                o.set("branch", s(&c.branch));
                o.set("author", s(&c.author));
                o.set("actor_type", s(&c.actor_type));
                o.set("actor_kind", s(c.actor_kind.as_str()));
                o.set("actor_id", s(if c.actor_id.is_empty() { &c.author } else { &c.actor_id }));
                if !c.capability_token_id.is_empty() {
                    o.set("capability_token_id", s(&c.capability_token_id));
                }
                o.set("timestamp_utc", s(&c.timestamp_utc));
                if !c.rationale.is_empty() {
                    o.set("rationale", s(&c.rationale));
                }
                o.set("message", s(&c.message));
                o.set("timestamp_ms", Json::Int(c.timestamp_ms));
                let changes = c
                    .changes
                    .iter()
                    .map(|ch| {
                        let mut co = Json::Obj(vec![
                            ("sheet".into(), s(&ch.sheet)),
                            ("cell".into(), s(&ch.at.to_a1())),
                            ("be".into(), Json::Bool(ch.before.exists)),
                            ("bf".into(), Json::Bool(ch.before.is_formula)),
                            ("br".into(), s(&ch.before.raw_input)),
                            ("ae".into(), Json::Bool(ch.after.exists)),
                            ("af".into(), Json::Bool(ch.after.is_formula)),
                            ("ar".into(), s(&ch.after.raw_input)),
                        ]);
                        if ch.encrypted {
                            co.set("enc", Json::Bool(true));
                            if !ch.before_hash.is_empty() {
                                co.set("bhash", s(&ch.before_hash));
                            }
                            if !ch.after_hash.is_empty() {
                                co.set("ahash", s(&ch.after_hash));
                            }
                        }
                        co
                    })
                    .collect();
                o.set("changes", Json::Arr(changes));
                o
            })
            .collect(),
    )
}

pub fn commits_from_json(j: &Json) -> Vec<Commit> {
    j.as_arr()
        .unwrap_or(&[])
        .iter()
        .map(|c| {
            let author = st(c, "author");
            let actor_type = st(c, "actor_type");
            Commit {
                id: uint(c, "id"),
                hash: st(c, "hash"),
                parent_id: uint(c, "parent_id"),
                branch: st(c, "branch"),
                actor_kind: c.str_of("actor_kind").and_then(ActorKind::parse).unwrap_or_else(|| ActorKind::classify(&actor_type, &author)),
                actor_id: c.str_of("actor_id").map_or_else(|| author.clone(), str::to_string),
                author,
                actor_type,
                capability_token_id: st(c, "capability_token_id"),
                rationale: st(c, "rationale"),
                message: st(c, "message"),
                timestamp_ms: c.get("timestamp_ms").and_then(Json::as_i64).unwrap_or(0),
                timestamp_utc: st(c, "timestamp_utc"),
                changes: c
                    .get("changes")
                    .and_then(Json::as_arr)
                    .unwrap_or(&[])
                    .iter()
                    .map(|h| {
                        // only ciphertext digests are kept; a digest of plaintext is brute-forceable
                        let digest = |k: &str| h.str_of(k).filter(|v| v.starts_with("enc:")).unwrap_or("").to_string();
                        let state =
                            |e: &str, f: &str, r: &str| RawCellState { exists: flag(h, e), is_formula: flag(h, f), raw_input: st(h, r), ..Default::default() };
                        CellChange {
                            sheet: st(h, "sheet"),
                            at: h.str_of("cell").and_then(CellCoord::from_a1).unwrap_or_default(),
                            before: state("be", "bf", "br"),
                            after: state("ae", "af", "ar"),
                            encrypted: flag(h, "enc"),
                            before_hash: digest("bhash"),
                            after_hash: digest("ahash"),
                        }
                    })
                    .collect(),
            }
        })
        .collect()
}

// ---- staging branches -------------------------------------------------------------------------

pub fn staging_to_json(branches: &[&StagingBranch]) -> Json {
    Json::Arr(
        branches
            .iter()
            .map(|b| {
                let mut o = Json::obj();
                o.set("name", s(&b.name));
                o.set("base_commit_id", Json::Int(b.base_commit_id as i64));
                o.set("author", s(&b.author));
                o.set("description", s(&b.description));
                if !b.capability_token_id.is_empty() {
                    o.set("capability_token_id", s(&b.capability_token_id));
                }
                if !b.rationale.is_empty() {
                    o.set("rationale", s(&b.rationale));
                }
                o.set("created_ms", Json::Int(b.created_ms));
                let cells = b
                    .overlay
                    .iter()
                    .map(|((sheet, at), st)| {
                        Json::Obj(vec![
                            ("sheet".into(), s(sheet)),
                            ("cell".into(), s(&at.to_a1())),
                            ("raw".into(), s(if st.exists { &st.raw_input } else { "" })),
                        ])
                    })
                    .collect();
                o.set("cells", Json::Arr(cells));
                o
            })
            .collect(),
    )
}

/// Pending drafts; every cell is validated again against the loaded workbook, and a draft that no
/// longer fits (its column became encrypted, a sheet is gone ...) is dropped rather than trusted.
pub fn staging_from_json(j: &Json, wb: &Workbook) -> (Vec<StagingBranch>, Vec<String>) {
    let mut out = Vec::new();
    let mut dropped = Vec::new();
    for bo in j.as_arr().unwrap_or(&[]) {
        let (Some(name), Some(cells)) = (bo.str_of("name").filter(|n| !n.is_empty()), bo.get("cells").and_then(Json::as_arr)) else { continue };
        let mut b = StagingBranch {
            name: name.to_string(),
            base_commit_id: uint(bo, "base_commit_id"),
            author: st(bo, "author"),
            description: st(bo, "description"),
            capability_token_id: st(bo, "capability_token_id"),
            rationale: st(bo, "rationale"),
            created_ms: bo.get("created_ms").and_then(Json::as_i64).unwrap_or(0),
            ..Default::default()
        };
        let mut ok = true;
        for ce in cells {
            let (Some(sheet), Some(at), Some(raw)) = (ce.str_of("sheet"), ce.str_of("cell").and_then(CellCoord::from_a1), ce.str_of("raw")) else {
                ok = false;
                break;
            };
            match wb.validate_patch(sheet, at, raw) {
                Ok(state) => {
                    let sheet = wb.sheet(sheet).map_or(sheet.to_string(), |s| s.name.clone());
                    b.overlay.insert((sheet, at), state);
                }
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && !b.overlay.is_empty() {
            out.push(b);
        } else {
            dropped.push(name.to_string());
        }
    }
    (out, dropped)
}

// ---- scenario snapshots -----------------------------------------------------------------------

fn column_to_json(cs: &ColumnSchema) -> Json {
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
    c
}

/// A column schema as written in a sheet or a snapshot (`values`/`formulas`/`encrypted_blobs` are
/// the caller's business and never kept as extra fields).
pub fn column_from_json(cv: &Json, idx: u32) -> ColumnSchema {
    let mut cs = ColumnSchema::new(idx);
    if let Some(n) = cv.str_of("name") {
        cs.name = n.to_string();
    }
    cs.ty = cv.str_of("type").and_then(StrongType::parse).unwrap_or_default();
    cs.unit = cv.str_of("unit").filter(|u| !u.is_empty()).and_then(Unit::parse).filter(|u| !u.is_empty());
    cs.encrypted = flag(cv, "encrypted");
    cs.key_id = st(cv, "key_id");
    cs.enc_uid = st(cv, "enc_uid");
    cs.width_px = cv.get("width_px").and_then(Json::as_i64).unwrap_or(110).clamp(40, 1790) as u32;
    for (k, v) in cv.as_obj().unwrap_or(&[]) {
        if !matches!(
            k.as_str(),
            "name" | "type" | "unit" | "encrypted" | "key_id" | "enc_uid" | "width_px" | "values" | "formulas" | "formula_cache" | "encrypted_blobs"
        ) {
            cs.extra.push((k.clone(), v.dump()));
        }
    }
    cs
}

pub fn snapshot_to_json(snap: &ScenarioSnapshot) -> Json {
    Json::Arr(
        snap.sheets
            .iter()
            .map(|ss| {
                let cells = ss
                    .cells
                    .iter()
                    .map(|(at, cd)| {
                        let mut ce = Json::Obj(vec![("r".into(), Json::Int(at.row as i64)), ("c".into(), Json::Int(at.col as i64))]);
                        if cd.exists {
                            ce.set("e", Json::Bool(true));
                        }
                        if cd.is_formula {
                            ce.set("f", Json::Bool(true));
                        }
                        if !cd.encrypted && !cd.raw_input.is_empty() {
                            ce.set("v", s(&cd.raw_input));
                        }
                        if cd.force_text {
                            ce.set("t", Json::Bool(true));
                        }
                        if cd.is_error {
                            ce.set("err", Json::Bool(true));
                        }
                        if let Some(style) = &cd.style {
                            ce.set("st", Json::Raw(style.clone()));
                        }
                        if cd.encrypted {
                            ce.set("enc", Json::Bool(true));
                            if let Some(b) = &cd.blob {
                                ce.set(
                                    "blob",
                                    Json::Obj(vec![("n".into(), s(&to_hex(&b.nonce))), ("c".into(), s(&to_hex(&b.ct))), ("t".into(), s(&to_hex(&b.tag)))]),
                                );
                            }
                        }
                        ce
                    })
                    .collect();
                let mut so = Json::Obj(vec![
                    ("name".into(), s(&ss.name)),
                    ("columns".into(), Json::Arr(ss.columns.iter().map(column_to_json).collect())),
                    ("cells".into(), Json::Arr(cells)),
                ]);
                if let Some(m) = &ss.merges {
                    so.set("merges", Json::Raw(m.clone()));
                }
                so
            })
            .collect(),
    )
}

pub fn snapshot_from_json(j: Option<&Json>) -> ScenarioSnapshot {
    let mut snap = ScenarioSnapshot::default();
    for so in j.and_then(Json::as_arr).unwrap_or(&[]) {
        let (Some(name), Some(cols)) = (so.str_of("name"), so.get("columns").and_then(Json::as_arr)) else { continue };
        let mut ss = ScenarioSheet { name: name.to_string(), ..Default::default() };
        ss.columns = cols.iter().enumerate().map(|(i, cv)| column_from_json(cv, i as u32)).collect();
        for ce in so.get("cells").and_then(Json::as_arr).unwrap_or(&[]) {
            let (Some(r), Some(c)) = (ce.get("r").and_then(Json::as_i64), ce.get("c").and_then(Json::as_i64)) else { continue };
            if !(0..=LAST_ROW).contains(&r) || !(0..1024).contains(&c) {
                continue;
            }
            let mut cd = ScenarioCell {
                exists: flag(ce, "e"),
                is_formula: flag(ce, "f"),
                raw_input: st(ce, "v"),
                force_text: flag(ce, "t"),
                is_error: flag(ce, "err"),
                style: ce.get("st").filter(|v| v.as_obj().is_some_and(|o| !o.is_empty())).map(Json::dump),
                ..Default::default()
            };
            if flag(ce, "enc") {
                cd.encrypted = true;
                // fail closed: an encrypted entry never brings plaintext back
                cd.raw_input.clear();
                cd.exists = false;
                if let Some(b) = ce.get("blob") {
                    let hex = |k: &str| b.str_of(k).and_then(from_hex);
                    if let (Some(nonce), Some(ct), Some(tag)) = (hex("n"), hex("c"), hex("t")) {
                        cd.blob = Some(EncryptedBlob { nonce, ct, tag });
                        cd.exists = true;
                    }
                }
            }
            if !cd.is_empty_all() {
                ss.cells.insert(CellCoord::new(r as u64, c as u32), cd);
            }
        }
        ss.merges = so.get("merges").filter(|m| m.as_arr().is_some()).map(Json::dump);
        snap.sheets.push(ss);
    }
    snap
}

pub fn scenarios_to_json(wb: &Workbook) -> Option<(String, Json)> {
    let h = &wb.history;
    let list: Vec<&ScenarioBranch> = h.scenarios().collect();
    if list.is_empty() && h.active_scenario() == "main" {
        return None;
    }
    let arr = list
        .iter()
        .map(|b| {
            let mut o = Json::obj();
            o.set("name", s(&b.name));
            o.set("parent", s(&b.parent));
            o.set("base_commit_id", Json::Int(b.base_commit_id as i64));
            if !b.description.is_empty() {
                o.set("description", s(&b.description));
            }
            o.set("created_ms", Json::Int(b.created_ms));
            o.set("base_snapshot", snapshot_to_json(&b.base));
            // the active branch's head is the live workbook
            let head = if b.name == h.active_scenario() { snapshot_to_json(&wb.capture_snapshot()) } else { snapshot_to_json(&b.head) };
            o.set("head_snapshot", head);
            o
        })
        .collect();
    Some((h.active_scenario().to_string(), Json::Arr(arr)))
}

pub fn scenarios_from_json(j: &Json) -> Vec<ScenarioBranch> {
    j.as_arr()
        .unwrap_or(&[])
        .iter()
        .filter_map(|bo| {
            let name = bo.str_of("name").filter(|n| !n.is_empty())?;
            Some(ScenarioBranch {
                name: name.to_string(),
                parent: st(bo, "parent"),
                base_commit_id: uint(bo, "base_commit_id"),
                description: st(bo, "description"),
                created_ms: bo.get("created_ms").and_then(Json::as_i64).unwrap_or(0),
                base: snapshot_from_json(bo.get("base_snapshot")),
                head: snapshot_from_json(bo.get("head_snapshot")),
            })
        })
        .collect()
}

/// Writes the history keys into a `.aegis` root object.
pub fn write_history(root: &mut Json, wb: &Workbook) {
    root.set("commits", commits_to_json(wb.history.commits()));
    let drafts = wb.history.staging_branches(true);
    if !drafts.is_empty() {
        root.set("staging_branches", staging_to_json(&drafts));
    }
    if let Some((active, arr)) = scenarios_to_json(wb) {
        root.set("active_scenario_branch", s(&active));
        root.set("scenario_branches", arr);
    }
}

/// Restores the history keys of a `.aegis` root object (after the sheets and names are loaded).
/// Returns warnings (drafts that no longer fit).
pub fn read_history(root: &Json, wb: &mut Workbook) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(c) = root.get("commits") {
        wb.history.restore_commits(commits_from_json(c));
    }
    if let Some(d) = root.get("staging_branches") {
        let (ok, dropped) = staging_from_json(d, wb);
        for b in ok {
            wb.history.restore_staging(b);
        }
        warnings.extend(dropped.into_iter().map(|n| format!("AI draft '{n}' dropped: it no longer fits the workbook")));
    }
    let active = root.str_of("active_scenario_branch").filter(|a| !a.is_empty()).unwrap_or("main");
    let branches = root.get("scenario_branches").map(scenarios_from_json).unwrap_or_default();
    if !branches.is_empty() || active != "main" {
        wb.history.restore_scenarios(active, branches);
    }
    // files written by older versions could hold plaintext of later-encrypted columns
    let enc: Vec<(String, u32)> =
        wb.sheets().iter().flat_map(|s| s.columns.iter().enumerate().filter(|(_, c)| c.encrypted).map(move |(i, _)| (s.name.clone(), i as u32))).collect();
    for (sheet, col) in enc {
        wb.history.redact_column(&sheet, col);
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::history::AuditMeta;

    #[test]
    fn history_round_trips() {
        let mut wb = Workbook::new();
        wb.set_a1("Sheet1", "A1", "1").unwrap();
        wb.edit("Sheet1", CellCoord::new(0, 1), "=A1*2", "alice", "human", "", AuditMeta::default()).unwrap();
        let at = CellCoord::new(1, 0);
        let mut b = StagingBranch { name: "draft/a".into(), author: "agent:x".into(), description: "d".into(), ..Default::default() };
        b.overlay.insert(("Sheet1".into(), at), wb.validate_patch("Sheet1", at, "5").unwrap());
        wb.history.create_staging(b).unwrap();
        wb.create_scenario("alt", "").unwrap();
        wb.sheet_mut("Sheet1").unwrap().extras.push(("styles".into(), "[[0,0,{\"bold\":true}]]".into()));

        let mut root = Json::obj();
        write_history(&mut root, &wb);
        let text = root.dump();
        let mut back = Workbook::new();
        back.set_a1("Sheet1", "A1", "1").unwrap();
        let warn = read_history(&Json::parse(&text).unwrap(), &mut back);
        assert!(warn.is_empty());
        assert_eq!(back.history.commits(), wb.history.commits());
        assert!(back.history.verify_chain());
        assert_eq!(back.history.staging("draft/a").unwrap().overlay.len(), 1);
        assert_eq!(back.history.scenario("alt").unwrap().base.cell("Sheet1", CellCoord::new(0, 1)).raw_input, "=A1*2");
        let mut again = Json::obj();
        write_history(&mut again, &back);
        // the active branch head is captured live, so compare everything else
        assert_eq!(again.get("commits").unwrap().dump(), root.get("commits").unwrap().dump());
        assert_eq!(again.get("staging_branches").unwrap().dump(), root.get("staging_branches").unwrap().dump());
    }
}
