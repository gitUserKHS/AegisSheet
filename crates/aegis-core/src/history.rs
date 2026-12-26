//! Edit history (hash-chained commits), AI drafts awaiting human review (staging branches) and
//! Git-style scenario branches with a structural 3-way merge. Ported from the C++ engine and
//! file-compatible with it: commit hashes are computed from exactly the same text.
//!
//! - Every edit made through [`Workbook::edit`] becomes a commit: who (user / AI / system), the
//!   capability token, the rationale and the before/after input of each cell. Plaintext of
//!   encrypted columns never enters the history (`<ENCRYPTED>` plus a ciphertext digest).
//! - An AI proposal is a staging branch: an overlay of cell inputs that is simulated (direct
//!   edits, cascaded formula results and deltas) and only reaches the sheets when a person
//!   approves it, completely or cell by cell.
//! - Scenario branches hold whole-workbook snapshots; switching branches swaps the content and a
//!   merge combines two branches cell by cell (content and style separately), refusing to move
//!   ciphertext into a differently encrypted column.

use crate::formula::parser::parse_formula;
use crate::present::Look;
use crate::sha256::sha256_hex;
use crate::value::{input_text, parse_typed, CellCoord, ErrorCode, StrongType, Value};
use crate::workbook::{ColumnSchema, EncryptedBlob, Sheet, Workbook, LOCKED_TEXT};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Placeholder stored in history instead of an encrypted column's plaintext.
pub const ENCRYPTED_TEXT: &str = "<ENCRYPTED>";

// ---- actors and time ------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ActorKind {
    #[default]
    User,
    AI,
    System,
}

impl ActorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ActorKind::User => "User",
            ActorKind::AI => "AI",
            ActorKind::System => "System",
        }
    }

    pub fn parse(s: &str) -> Option<ActorKind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "user" | "human" => Some(ActorKind::User),
            "ai" | "agent" | "mcp" => Some(ActorKind::AI),
            "system" | "init" => Some(ActorKind::System),
            _ => None,
        }
    }

    /// The C++ rule: an actor type naming the system / an agent decides, then the author prefix.
    pub fn classify(actor_type: &str, author: &str) -> ActorKind {
        let t = actor_type.trim().to_ascii_lowercase();
        if t == "system" || t == "init" {
            return ActorKind::System;
        }
        if t == "ai" || t.contains("agent") || t.contains("mcp") {
            return ActorKind::AI;
        }
        let a = author.trim().to_ascii_lowercase();
        if a.starts_with("agent:") || a.starts_with("ai:") {
            ActorKind::AI
        } else if a == "system" {
            ActorKind::System
        } else {
            ActorKind::User
        }
    }
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// `2026-12-09T12:08:29.774Z`
pub fn format_utc(ms: i64) -> String {
    let ms = ms.max(0);
    let (secs, milli) = (ms / 1000, ms % 1000);
    let (days, rem) = (secs / 86400, secs % 86400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{milli:03}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Audit fields of an edit made for someone else (an AI proposal approved by a reviewer).
#[derive(Clone, Debug, Default)]
pub struct AuditMeta {
    pub actor_kind: Option<ActorKind>,
    pub actor_id: String,
    pub capability_token_id: String,
    pub rationale: String,
}

// ---- commits ----------------------------------------------------------------------------------

/// A cell as typed: its input text and current value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawCellState {
    pub exists: bool,
    pub is_formula: bool,
    pub raw_input: String,
    pub value: Value,
}

impl RawCellState {
    fn redact(&mut self) {
        if self.exists {
            self.raw_input = ENCRYPTED_TEXT.into();
            self.value = Value::text(ENCRYPTED_TEXT);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellChange {
    pub sheet: String,
    pub at: CellCoord,
    pub before: RawCellState,
    pub after: RawCellState,
    pub encrypted: bool,
    /// `enc:` digests of the ciphertext (encrypted columns only)
    pub before_hash: String,
    pub after_hash: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    pub id: u64,
    pub hash: String,
    pub parent_id: u64,
    pub branch: String,
    pub author: String,
    pub actor_type: String,
    pub actor_kind: ActorKind,
    pub actor_id: String,
    pub capability_token_id: String,
    pub timestamp_utc: String,
    pub rationale: String,
    pub message: String,
    pub timestamp_ms: i64,
    pub changes: Vec<CellChange>,
}

impl Commit {
    /// SHA-256 of the commit fields, first 16 hex digits (the C++ text, byte for byte).
    pub fn compute_hash(&self) -> String {
        let mut s = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.id,
            self.parent_id,
            self.branch,
            self.author,
            self.actor_type,
            self.actor_kind.as_str(),
            self.actor_id,
            self.capability_token_id,
            self.timestamp_utc,
            self.rationale,
            self.message,
            self.timestamp_ms
        );
        for ch in &self.changes {
            s.push_str(&format!(";{}!{}:{}:{}->{}", ch.sheet, ch.at.to_a1(), if ch.encrypted { "E" } else { "P" }, ch.before.raw_input, ch.after.raw_input));
            if ch.encrypted {
                s.push_str(&format!("[{}|{}]", ch.before_hash, ch.after_hash));
            }
        }
        sha256_hex(s.as_bytes())[..16].to_string()
    }
}

/// `enc:` + 32 hex digits of SHA-256 over the ciphertext (never over plaintext).
pub fn blob_digest(blob: Option<&EncryptedBlob>) -> String {
    let Some(b) = blob else { return String::new() };
    let mut raw = b"encblob:".to_vec();
    raw.extend_from_slice(&b.nonce);
    raw.extend_from_slice(&b.ct);
    raw.extend_from_slice(&b.tag);
    format!("enc:{}", &sha256_hex(&raw)[..32])
}

// ---- staging branches (AI drafts) -------------------------------------------------------------

/// (sheet, cell)
pub type CellKey = (String, CellCoord);

pub fn key_label(k: &CellKey) -> String {
    format!("{}!{}", k.0, k.1.to_a1())
}

#[derive(Clone, Debug, Default)]
pub struct StagingBranch {
    pub name: String,
    pub base_commit_id: u64,
    pub author: String,
    pub description: String,
    pub capability_token_id: String,
    pub rationale: String,
    pub created_ms: i64,
    pub merged: bool,
    pub rejected: bool,
    pub overlay: BTreeMap<CellKey, RawCellState>,
}

#[derive(Clone, Debug, Default)]
pub struct DiffEntry {
    pub sheet: String,
    pub at: CellCoord,
    pub before: RawCellState,
    pub after: RawCellState,
    pub cascaded: bool,
    pub delta_display: Option<String>,
    pub delta_numeric: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct DiffReport {
    pub ok: bool,
    pub has_cycle: bool,
    pub error: String,
    pub base_ref: String,
    pub target_ref: String,
    pub direct: Vec<DiffEntry>,
    pub cascaded: Vec<DiffEntry>,
}

impl Default for DiffReport {
    fn default() -> Self {
        DiffReport {
            ok: true,
            has_cycle: false,
            error: String::new(),
            base_ref: String::new(),
            target_ref: String::new(),
            direct: Vec::new(),
            cascaded: Vec::new(),
        }
    }
}

impl DiffReport {
    fn failed(base_ref: String, target_ref: &str, error: String) -> DiffReport {
        DiffReport { ok: false, error, base_ref, target_ref: target_ref.to_string(), ..Default::default() }
    }
}

fn exact_decimal(v: &Value) -> Option<crate::Decimal128> {
    match v {
        Value::Empty => Some(crate::Decimal128::from_i64(0)),
        Value::Int(..) | Value::Decimal(..) => v.as_decimal(),
        _ => None,
    }
}

/// Before -> after delta of numeric cells with the same unit (exact for decimals).
fn fill_delta(e: &mut DiffEntry) {
    let (b, a) = (&e.before.value, &e.after.value);
    let plain_num = |v: &Value| matches!(v, Value::Int(..) | Value::Double(..) | Value::Decimal(..));
    let blocked = |v: &Value| matches!(v, Value::Error(_) | Value::Text(_) | Value::Bool(_) | Value::Date(_) | Value::Array(_));
    if blocked(b) || blocked(a) {
        return;
    }
    let (bn, an) = (plain_num(b), plain_num(a));
    if !bn && !an {
        return;
    }
    let unit_of = |v: &Value| v.unit().filter(|u| !u.is_dimensionless()).cloned();
    let unit = if bn && an {
        let (bu, au) = (unit_of(b), unit_of(a));
        if (bu.is_some() || au.is_some()) && bu != au {
            return;
        }
        au
    } else if an {
        unit_of(a)
    } else {
        unit_of(b)
    };
    let suffix = unit.map_or(String::new(), |u| format!(" {u}"));
    if let (Some(bd), Some(ad)) = (exact_decimal(b), exact_decimal(a)) {
        if let Some(d) = ad.checked_sub(&bd) {
            e.delta_numeric = Some(d.to_f64());
            let s = d.to_string();
            let s = if !d.is_zero() && !d.is_negative() { format!("+{s}") } else { s };
            e.delta_display = Some(s + &suffix);
            return;
        }
    }
    let bv = if bn { b.as_f64().unwrap_or(0.0) } else { 0.0 };
    let av = if an { a.as_f64().unwrap_or(0.0) } else { 0.0 };
    let mut dv = av - bv;
    if !dv.is_finite() {
        return;
    }
    if dv.abs() < 1e-12 {
        dv = 0.0;
    }
    e.delta_numeric = Some(dv);
    let s = crate::value::format_roundtrip(dv);
    e.delta_display = Some(if dv > 0.0 { format!("+{s}") } else { s } + &suffix);
}

// ---- scenario branches ------------------------------------------------------------------------

/// One cell of a scenario snapshot: lossless input text (never plaintext of an encrypted column)
/// and its style as compact JSON.
#[derive(Clone, Debug, Default)]
pub struct ScenarioCell {
    pub exists: bool,
    pub is_formula: bool,
    pub raw_input: String,
    /// keeps text such as `00123` or `1-2` as text
    pub force_text: bool,
    pub is_error: bool,
    pub style: Option<String>,
    pub encrypted: bool,
    pub blob: Option<EncryptedBlob>,
}

impl ScenarioCell {
    pub fn content_equals(&self, o: &ScenarioCell) -> bool {
        if self.encrypted || o.encrypted {
            return self.encrypted == o.encrypted && self.blob == o.blob;
        }
        self.exists == o.exists
            && self.is_formula == o.is_formula
            && self.raw_input == o.raw_input
            && self.force_text == o.force_text
            && self.is_error == o.is_error
    }

    pub fn style_equals(&self, o: &ScenarioCell) -> bool {
        self.style == o.style
    }

    pub fn is_empty_all(&self) -> bool {
        !self.exists && !self.encrypted && self.style.is_none()
    }

    pub fn summary(&self) -> String {
        if self.encrypted {
            "**** (encrypted)".into()
        } else if !self.exists {
            if self.style.is_some() {
                "(empty, styled)".into()
            } else {
                "(empty)".into()
            }
        } else {
            self.raw_input.clone()
        }
    }
}

impl PartialEq for ScenarioCell {
    fn eq(&self, o: &ScenarioCell) -> bool {
        self.content_equals(o) && self.style_equals(o)
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScenarioSheet {
    pub name: String,
    pub columns: Vec<ColumnSchema>,
    pub cells: BTreeMap<CellCoord, ScenarioCell>,
    /// merged ranges as raw JSON, from C++ files only: branches made here share the sheet's
    /// formatting (None and `[]`, which 2.0 to 2.4 always wrote, leave the merges alone)
    pub merges: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ScenarioSnapshot {
    pub sheets: Vec<ScenarioSheet>,
}

impl ScenarioSnapshot {
    pub fn find_sheet(&self, name: &str) -> Option<&ScenarioSheet> {
        self.sheets.iter().find(|s| s.name.eq_ignore_ascii_case(name))
    }

    fn find_sheet_mut(&mut self, name: &str) -> Option<&mut ScenarioSheet> {
        self.sheets.iter_mut().find(|s| s.name.eq_ignore_ascii_case(name))
    }

    pub fn cell(&self, sheet: &str, at: CellCoord) -> ScenarioCell {
        self.find_sheet(sheet).and_then(|s| s.cells.get(&at)).cloned().unwrap_or_default()
    }

    fn column(&self, sheet: &str, col: u32) -> Option<&ColumnSchema> {
        self.find_sheet(sheet).and_then(|s| s.columns.get(col as usize))
    }

    fn set_cell(&mut self, hint: &ScenarioSnapshot, sheet: &str, at: CellCoord, cd: &ScenarioCell) {
        if self.find_sheet(sheet).is_none() {
            let src = hint.find_sheet(sheet);
            self.sheets.push(ScenarioSheet {
                name: src.map_or(sheet.to_string(), |s| s.name.clone()),
                columns: src.map(|s| s.columns.clone()).unwrap_or_default(),
                ..Default::default()
            });
        }
        let src_cols = hint.find_sheet(sheet).map(|s| s.columns.clone()).unwrap_or_default();
        let ds = self.find_sheet_mut(sheet).expect("sheet was just added");
        while ds.columns.len() <= at.col as usize {
            let ci = ds.columns.len();
            ds.columns.push(src_cols.get(ci).cloned().unwrap_or_else(|| {
                let mut cs = ColumnSchema::new(ci as u32);
                cs.name = format!("Col{}", ci + 1);
                cs
            }));
        }
        if cd.is_empty_all() {
            ds.cells.remove(&at);
        } else {
            ds.cells.insert(at, cd.clone());
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScenarioBranch {
    pub name: String,
    pub parent: String,
    pub base_commit_id: u64,
    pub description: String,
    pub created_ms: i64,
    /// common ancestor captured when the branch was forked
    pub base: ScenarioSnapshot,
    /// latest saved state of the branch
    pub head: ScenarioSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ThreeWayKind {
    #[default]
    OnlyOurs,
    OnlyTheirs,
    /// both sides made the same change
    Convergent,
    /// one side changed the content, the other only the style
    AutoCombined,
    Conflict,
}

impl ThreeWayKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ThreeWayKind::OnlyOurs => "OnlyOurs",
            ThreeWayKind::OnlyTheirs => "OnlyTheirs",
            ThreeWayKind::Convergent => "Convergent",
            ThreeWayKind::AutoCombined => "AutoCombined",
            ThreeWayKind::Conflict => "Conflict",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ThreeWayEntry {
    pub sheet: String,
    pub at: CellCoord,
    pub kind: ThreeWayKind,
    pub base: ScenarioCell,
    pub ours: ScenarioCell,
    pub theirs: ScenarioCell,
    pub content_conflict: bool,
    pub style_conflict: bool,
    pub encrypted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ThreeWayReport {
    pub ok: bool,
    pub error: String,
    pub base_ref: String,
    pub ours_ref: String,
    pub theirs_ref: String,
    pub entries: Vec<ThreeWayEntry>,
    pub conflicts: Vec<ThreeWayEntry>,
    pub only_ours: usize,
    pub only_theirs: usize,
    pub convergent: usize,
    pub auto_combined: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeChoice {
    Ours,
    Theirs,
    Manual,
}

#[derive(Clone, Debug)]
pub struct MergeResolution {
    pub choice: MergeChoice,
    /// for Manual: new input ("" clears the cell)
    pub manual_input: Option<String>,
    /// for Manual: style JSON ("{}" = default style)
    pub manual_style: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct MergeResult {
    pub ok: bool,
    pub error: String,
    pub commit_id: u64,
    pub auto_merged: usize,
    pub resolved_conflicts: usize,
    pub unresolved: Vec<ThreeWayEntry>,
}

/// Author of drafts and commits made with the command-line tool.
pub const CLI_AUTHOR: &str = "cli";

fn valid_branch_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 64 && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.'))
}

// ---- the history ------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct History {
    commits: Vec<Commit>,
    staging: BTreeMap<String, StagingBranch>,
    active_scenario: String,
    scenarios: BTreeMap<String, ScenarioBranch>,
}

impl Default for History {
    /// A history holding the root commit, as every new C++ workbook does.
    fn default() -> Self {
        let mut h = History::bare();
        let ms = now_ms();
        let mut root = Commit {
            branch: "main".into(),
            author: "system".into(),
            actor_type: "system".into(),
            actor_kind: ActorKind::System,
            actor_id: "system".into(),
            message: "Initial workbook root".into(),
            timestamp_ms: ms,
            timestamp_utc: format_utc(ms),
            ..Default::default()
        };
        root.hash = root.compute_hash();
        h.commits.push(root);
        h
    }
}

impl History {
    /// No commits at all (scratch copies used for simulations).
    pub fn bare() -> History {
        History { commits: Vec::new(), staging: BTreeMap::new(), active_scenario: "main".into(), scenarios: BTreeMap::new() }
    }

    pub fn commits(&self) -> &[Commit] {
        &self.commits
    }

    pub fn head_commit_id(&self) -> u64 {
        self.commits.last().map_or(0, |c| c.id)
    }

    /// Appends a commit; returns its id.
    pub fn record_commit(&mut self, branch: &str, author: &str, actor_type: &str, message: String, mut changes: Vec<CellChange>, meta: AuditMeta) -> u64 {
        // a commit stores inputs only (values are recalculated, as in the file)
        for ch in &mut changes {
            ch.before.value = Value::Empty;
            ch.after.value = Value::Empty;
        }
        let ms = now_ms();
        let mut c = Commit {
            id: self.commits.last().map_or(1, |c| c.id + 1),
            parent_id: self.head_commit_id(),
            branch: branch.to_string(),
            author: author.to_string(),
            actor_type: actor_type.to_string(),
            actor_kind: meta.actor_kind.unwrap_or_else(|| ActorKind::classify(actor_type, author)),
            actor_id: if meta.actor_id.is_empty() { author.to_string() } else { meta.actor_id },
            capability_token_id: meta.capability_token_id,
            rationale: meta.rationale,
            message,
            timestamp_ms: ms,
            timestamp_utc: format_utc(ms),
            changes,
            ..Default::default()
        };
        c.hash = c.compute_hash();
        self.commits.push(c);
        self.head_commit_id()
    }

    /// Replaces the commits with those read from a file (an empty list keeps the root commit).
    pub fn restore_commits(&mut self, mut commits: Vec<Commit>) {
        if commits.is_empty() {
            return;
        }
        for c in &mut commits {
            if c.actor_id.is_empty() {
                c.actor_id = c.author.clone();
            }
            if c.timestamp_utc.is_empty() {
                c.timestamp_utc = format_utc(c.timestamp_ms);
            }
        }
        self.commits = commits;
    }

    /// Each commit names its predecessor and carries its own hash.
    pub fn verify_chain(&self) -> bool {
        self.commits
            .iter()
            .enumerate()
            .all(|(i, c)| (if i == 0 { c.parent_id == 0 } else { c.parent_id == self.commits[i - 1].id }) && c.compute_hash() == c.hash)
    }

    /// Commits that touched a cell.
    pub fn cell_history(&self, sheet: &str, at: CellCoord) -> Vec<&Commit> {
        self.commits.iter().filter(|c| c.changes.iter().any(|ch| ch.sheet == sheet && ch.at == at)).collect()
    }

    /// The cell as it was right after `commit_id`.
    pub fn cell_state_at(&self, sheet: &str, at: CellCoord, commit_id: u64) -> Option<RawCellState> {
        if commit_id as usize >= self.commits.len() {
            return None;
        }
        let mut st = RawCellState::default();
        for c in &self.commits[..=commit_id as usize] {
            for ch in c.changes.iter().filter(|ch| ch.sheet == sheet && ch.at == at) {
                st = ch.after.clone();
            }
        }
        Some(st)
    }

    /// Cells whose state differs between two commits.
    pub fn diff_commits(&self, from: u64, to: u64) -> DiffReport {
        let mut rep = DiffReport { base_ref: format!("commit@{from}"), target_ref: format!("commit@{to}"), ..Default::default() };
        if from as usize >= self.commits.len() || to as usize >= self.commits.len() {
            rep.ok = false;
            rep.error = "Commit ID out of range".into();
            return rep;
        }
        let state = |upto: u64| {
            let mut m: BTreeMap<CellKey, RawCellState> = BTreeMap::new();
            for c in &self.commits[..=upto as usize] {
                for ch in &c.changes {
                    m.insert((ch.sheet.clone(), ch.at), ch.after.clone());
                }
            }
            m
        };
        let (a, b) = (state(from), state(to));
        let keys: BTreeSet<&CellKey> = a.keys().chain(b.keys()).collect();
        for k in keys {
            let (x, y) = (a.get(k).cloned().unwrap_or_default(), b.get(k).cloned().unwrap_or_default());
            if x != y {
                rep.direct.push(DiffEntry { sheet: k.0.clone(), at: k.1, before: x, after: y, ..Default::default() });
            }
        }
        rep
    }

    /// Scrubs plaintext of a column that has just been encrypted from commits, drafts and
    /// scenario snapshots. Old plaintext entries keep no digest at all (a hash of a salary or an
    /// RRN is easy to brute-force); messages that quoted the plaintext are replaced. Returns the
    /// old values it removed, for the caller to look for in what is not history.
    pub fn redact_column(&mut self, sheet: &str, col: u32) -> Vec<String> {
        let mut removed = Vec::new();
        let scrub = |st: &mut RawCellState, leaked: &mut Vec<String>| {
            if !st.exists {
                return;
            }
            if !st.raw_input.is_empty() && st.raw_input != ENCRYPTED_TEXT {
                leaked.push(st.raw_input.clone());
            }
            st.redact();
        };
        for c in &mut self.commits {
            let mut leaked = Vec::new();
            let mut touched = false;
            for ch in c.changes.iter_mut().filter(|ch| ch.at.col == col && ch.sheet.eq_ignore_ascii_case(sheet)) {
                touched = true;
                ch.encrypted = true;
                for h in [&mut ch.before_hash, &mut ch.after_hash] {
                    if !h.is_empty() && !h.starts_with("enc:") {
                        h.clear();
                    }
                }
                scrub(&mut ch.before, &mut leaked);
                scrub(&mut ch.after, &mut leaked);
            }
            if !touched {
                continue;
            }
            for p in leaked.iter().filter(|p| !p.is_empty()) {
                if c.message.contains(p.as_str()) {
                    c.message = "[redacted: column encrypted after this edit]".into();
                }
                if c.rationale.contains(p.as_str()) {
                    c.rationale = "[redacted: column encrypted after this edit]".into();
                }
            }
            c.hash = c.compute_hash();
            removed.append(&mut leaked);
        }
        for b in self.staging.values_mut() {
            let mut leaked = Vec::new();
            for (k, st) in b.overlay.iter_mut() {
                if k.1.col == col && k.0.eq_ignore_ascii_case(sheet) {
                    scrub(st, &mut leaked);
                }
            }
            for p in leaked.iter().filter(|p| !p.is_empty()) {
                if b.description.contains(p.as_str()) {
                    b.description = "[redacted: column encrypted]".into();
                }
                if b.rationale.contains(p.as_str()) {
                    b.rationale = "[redacted: column encrypted]".into();
                }
            }
            removed.append(&mut leaked);
        }
        for sb in self.scenarios.values_mut() {
            for snap in [&mut sb.base, &mut sb.head] {
                for ss in snap.sheets.iter_mut().filter(|s| s.name.eq_ignore_ascii_case(sheet)) {
                    if let Some(cs) = ss.columns.get_mut(col as usize) {
                        cs.encrypted = true;
                    }
                    for (at, cd) in ss.cells.iter_mut() {
                        if at.col == col {
                            cd.raw_input.clear();
                            cd.is_formula = false;
                            cd.force_text = false;
                            cd.is_error = false;
                            cd.encrypted = true;
                        }
                    }
                }
            }
        }
        removed
    }

    /// Encrypts the same column in every stored scenario snapshot (called when a live column is
    /// encrypted). Values `encrypt` cannot handle, and formulas, are dropped, never kept as plaintext.
    pub fn encrypt_scenario_column(&mut self, sheet: &str, col: u32, schema: &ColumnSchema, encrypt: &mut dyn FnMut(u64, &str) -> Option<EncryptedBlob>) {
        for sb in self.scenarios.values_mut() {
            for snap in [&mut sb.base, &mut sb.head] {
                for ss in snap.sheets.iter_mut().filter(|s| s.name.eq_ignore_ascii_case(sheet)) {
                    let Some(cs) = ss.columns.get_mut(col as usize) else { continue };
                    if cs.encrypted {
                        continue;
                    }
                    cs.encrypted = true;
                    cs.key_id = schema.key_id.clone();
                    cs.enc_uid = schema.enc_uid.clone();
                    let title = schema
                        .title_cell()
                        .filter(|(row, text)| ss.cells.get(&CellCoord::new(*row, col)).is_some_and(|cd| cd.exists && !cd.is_formula && cd.raw_input == *text));
                    cs.set_title_cell(title.as_ref().map(|(row, text)| (*row, text.as_str())));
                    ss.cells.retain(|at, cd| {
                        if at.col != col {
                            return true;
                        }
                        let blob = if cd.exists && !cd.is_formula && !cd.raw_input.is_empty() {
                            // a number or a date that is text says so, as it does in a cell
                            let quoted = cd.force_text && matches!(cs.ty, StrongType::Any | StrongType::String);
                            if quoted {
                                encrypt(at.row, &format!("'{}", cd.raw_input))
                            } else {
                                encrypt(at.row, &cd.raw_input)
                            }
                        } else {
                            None
                        };
                        cd.raw_input.clear();
                        cd.is_formula = false;
                        cd.force_text = false;
                        cd.is_error = false;
                        cd.encrypted = true;
                        cd.exists = blob.is_some();
                        cd.blob = blob;
                        cd.exists || cd.style.is_some()
                    });
                }
            }
        }
    }

    /// Decrypts stored snapshots of a column with the same key identity (called when a live
    /// column is decrypted). A snapshot with ciphertext `decrypt` cannot open stays encrypted.
    pub fn decrypt_scenario_column(&mut self, sheet: &str, col: u32, schema: &ColumnSchema, decrypt: &mut dyn FnMut(u64, &EncryptedBlob) -> Option<String>) {
        for sb in self.scenarios.values_mut() {
            for snap in [&mut sb.base, &mut sb.head] {
                for ss in snap.sheets.iter_mut().filter(|s| s.name.eq_ignore_ascii_case(sheet)) {
                    let Some(cs) = ss.columns.get(col as usize) else { continue };
                    if !cs.encrypted || cs.key_id != schema.key_id || cs.enc_uid != schema.enc_uid {
                        continue;
                    }
                    let mut plain = BTreeMap::new();
                    let mut all_ok = true;
                    for (at, cd) in ss.cells.iter().filter(|(at, _)| at.col == col) {
                        if let Some(b) = &cd.blob {
                            match decrypt(at.row, b) {
                                Some(t) => {
                                    plain.insert(*at, t);
                                }
                                None => {
                                    all_ok = false;
                                    break;
                                }
                            }
                        }
                    }
                    if !all_ok {
                        continue;
                    }
                    let cs = &mut ss.columns[col as usize];
                    cs.encrypted = false;
                    cs.key_id.clear();
                    cs.enc_uid.clear();
                    cs.set_title_cell(None);
                    let any = matches!(cs.ty, StrongType::Any | StrongType::String);
                    for (at, cd) in ss.cells.iter_mut().filter(|(at, _)| at.col == col) {
                        cd.encrypted = false;
                        cd.blob = None;
                        cd.exists = plain.contains_key(at);
                        cd.raw_input = plain.remove(at).unwrap_or_default();
                        if let Some(rest) = cd.raw_input.strip_prefix('\'').filter(|_| any).map(str::to_string) {
                            cd.raw_input = rest;
                            cd.force_text = true;
                        }
                    }
                }
            }
        }
    }

    /// Keeps history and snapshots pointing at a renamed sheet.
    pub fn rename_sheet_refs(&mut self, old: &str, new: &str) {
        for c in &mut self.commits {
            let mut touched = false;
            for ch in c.changes.iter_mut().filter(|ch| ch.sheet.eq_ignore_ascii_case(old)) {
                ch.sheet = new.to_string();
                touched = true;
            }
            if touched {
                c.hash = c.compute_hash();
            }
        }
        for sb in self.scenarios.values_mut() {
            for snap in [&mut sb.base, &mut sb.head] {
                for ss in snap.sheets.iter_mut().filter(|s| s.name.eq_ignore_ascii_case(old)) {
                    ss.name = new.to_string();
                }
            }
        }
    }

    // ---- staging branches ----

    pub fn create_staging(&mut self, mut b: StagingBranch) -> Result<(), String> {
        if b.name.is_empty() {
            return Err("Branch name cannot be empty".into());
        }
        if self.staging.contains_key(&b.name) {
            return Err(format!("Staging branch already exists: {}", b.name));
        }
        b.base_commit_id = self.head_commit_id();
        b.created_ms = now_ms();
        self.staging.insert(b.name.clone(), b);
        Ok(())
    }

    /// Restores a pending draft read from a file (replacing one of the same name).
    pub fn restore_staging(&mut self, b: StagingBranch) {
        if !b.name.is_empty() {
            self.staging.insert(b.name.clone(), b);
        }
    }

    pub fn staging(&self, name: &str) -> Option<&StagingBranch> {
        self.staging.get(name)
    }

    pub fn staging_branches(&self, pending_only: bool) -> Vec<&StagingBranch> {
        self.staging.values().filter(|b| !pending_only || !(b.merged || b.rejected)).collect()
    }

    /// Closes a draft without applying it. The refusal and its reason become a commit without changes.
    pub fn reject_branch(&mut self, name: &str, reviewer: &str, reason: &str) -> Result<(), String> {
        let b = self.staging.get_mut(name).ok_or_else(|| format!("Branch not found: {name}"))?;
        if b.merged {
            return Err("Cannot reject already merged branch".into());
        }
        if b.rejected {
            return Err("Branch was rejected before".into());
        }
        b.rejected = true;
        if !reason.is_empty() {
            b.description.push_str(&format!(" [Rejected: {reason}]"));
        }
        let cells = b.overlay.len();
        self.record_refusal(name, reviewer, cells, reason);
        Ok(())
    }

    /// The description of a draft may quote what it writes, so only its name is repeated here.
    fn record_refusal(&mut self, name: &str, reviewer: &str, cells: usize, reason: &str) {
        let message = format!("Rejected '{name}' ({cells} cell(s)){}{reason}", if reason.is_empty() { "" } else { ": " });
        let meta = AuditMeta { rationale: reason.to_string(), ..AuditMeta::default() };
        self.record_commit("main", reviewer, "human_rejected", message, Vec::new(), meta);
    }

    pub fn reject_partial(&mut self, name: &str, keys: &[CellKey], reviewer: &str, reason: &str) -> Result<usize, String> {
        let b = self.staging.get_mut(name).ok_or_else(|| format!("Branch not found: {name}"))?;
        if b.merged || b.rejected {
            return Err("Branch is already closed".into());
        }
        if keys.is_empty() {
            return Err("No cells specified to reject".into());
        }
        let removed = keys.iter().filter(|k| b.overlay.remove(*k).is_some()).count();
        if removed == 0 {
            return Err("None of the specified cells exist in branch".into());
        }
        if b.overlay.is_empty() {
            b.rejected = true;
        }
        if !reason.is_empty() {
            b.description.push_str(&format!(" [Rejected {removed} cell(s): {reason}]"));
        }
        self.record_refusal(name, reviewer, removed, reason);
        Ok(removed)
    }

    /// Structural edits invalidate the coordinates of pending drafts on that sheet.
    pub fn reject_pending_touching_sheet(&mut self, sheet: &str, reason: &str) -> usize {
        let up = sheet.to_uppercase();
        let mut n = 0;
        for b in self.staging.values_mut().filter(|b| !(b.merged || b.rejected)) {
            let touches = b.overlay.iter().any(|(k, st)| k.0.eq_ignore_ascii_case(sheet) || (st.is_formula && st.raw_input.to_uppercase().contains(&up)));
            if touches {
                b.rejected = true;
                b.description.push_str(&format!(" [Auto-rejected: {reason}]"));
                n += 1;
            }
        }
        n
    }

    // ---- scenario branches ----

    pub fn active_scenario(&self) -> &str {
        &self.active_scenario
    }

    pub fn scenarios(&self) -> impl Iterator<Item = &ScenarioBranch> {
        self.scenarios.values()
    }

    pub fn scenario(&self, name: &str) -> Option<&ScenarioBranch> {
        self.scenarios.get(name)
    }

    pub fn restore_scenarios(&mut self, active: &str, branches: Vec<ScenarioBranch>) {
        self.active_scenario = if active.is_empty() { "main".into() } else { active.to_string() };
        self.scenarios = branches.into_iter().filter(|b| !b.name.is_empty()).map(|b| (b.name.clone(), b)).collect();
    }

    pub fn delete_scenario(&mut self, name: &str) -> Result<(), String> {
        if name == "main" {
            return Err("Cannot delete the default 'main' branch".into());
        }
        if name == self.active_scenario {
            return Err(format!("Cannot delete the currently active branch '{name}'; switch branches first"));
        }
        self.scenarios.remove(name).map(|_| ()).ok_or_else(|| format!("Scenario branch not found: {name}"))
    }

    /// Makes sure the active branch exists and holds `cur` as its head.
    fn sync_active(&mut self, cur: &ScenarioSnapshot) {
        let head = self.head_commit_id();
        let active = self.active_scenario.clone();
        let b = self.scenarios.entry(active.clone()).or_default();
        if b.name.is_empty() {
            b.name = active;
            b.base_commit_id = head;
            b.created_ms = now_ms();
            b.base = cur.clone();
        }
        b.head = cur.clone();
    }
}

/// 3-way structural diff of snapshots (cells compared by content and style separately).
pub fn diff_snapshots_3way(
    base: &ScenarioSnapshot,
    ours: &ScenarioSnapshot,
    theirs: &ScenarioSnapshot,
    base_ref: &str,
    ours_ref: &str,
    theirs_ref: &str,
) -> ThreeWayReport {
    let mut rep = ThreeWayReport { ok: true, base_ref: base_ref.into(), ours_ref: ours_ref.into(), theirs_ref: theirs_ref.into(), ..Default::default() };
    let mut order: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for snap in [base, ours, theirs] {
        for s in &snap.sheets {
            if seen.insert(s.name.to_uppercase()) {
                order.push(s.name.clone());
            }
        }
    }
    for name in order {
        let mut coords = BTreeSet::new();
        for snap in [base, ours, theirs] {
            if let Some(s) = snap.find_sheet(&name) {
                coords.extend(s.cells.keys().copied());
            }
        }
        for at in coords {
            let (b, o, t) = (base.cell(&name, at), ours.cell(&name, at), theirs.cell(&name, at));
            let (oc, tc) = (o != b, t != b);
            if !oc && !tc {
                continue;
            }
            let mut e = ThreeWayEntry {
                sheet: name.clone(),
                at,
                encrypted: b.encrypted || o.encrypted || t.encrypted,
                base: b,
                ours: o,
                theirs: t,
                ..Default::default()
            };
            if oc && !tc {
                e.kind = ThreeWayKind::OnlyOurs;
                rep.only_ours += 1;
            } else if !oc && tc {
                e.kind = ThreeWayKind::OnlyTheirs;
                rep.only_theirs += 1;
            } else if e.ours == e.theirs {
                e.kind = ThreeWayKind::Convergent;
                rep.convergent += 1;
            } else {
                let (o_content, t_content) = (!e.ours.content_equals(&e.base), !e.theirs.content_equals(&e.base));
                let (o_style, t_style) = (!e.ours.style_equals(&e.base), !e.theirs.style_equals(&e.base));
                let cc = o_content && t_content && !e.ours.content_equals(&e.theirs);
                let sc = o_style && t_style && !e.ours.style_equals(&e.theirs);
                if !cc && !sc {
                    e.kind = ThreeWayKind::AutoCombined;
                    rep.auto_combined += 1;
                } else {
                    e.kind = ThreeWayKind::Conflict;
                    e.content_conflict = cc;
                    e.style_conflict = sc;
                    rep.conflicts.push(e.clone());
                }
            }
            rep.entries.push(e);
        }
    }
    rep
}

/// Content may move into `dst` only when the column has the same encryption identity on both
/// sides (ciphertext opens only in the column it was written for).
fn encryption_compatible(dst: &ScenarioSnapshot, src: &ScenarioSnapshot, sheet: &str, col: u32) -> bool {
    match (dst.column(sheet, col), src.column(sheet, col)) {
        (Some(d), Some(s)) => d.encrypted == s.encrypted && (!d.encrypted || (d.key_id == s.key_id && d.enc_uid == s.enc_uid)),
        _ => true,
    }
}

fn raw_state(cd: &ScenarioCell) -> RawCellState {
    RawCellState {
        exists: cd.exists,
        is_formula: cd.is_formula,
        raw_input: if cd.encrypted { ENCRYPTED_TEXT.into() } else { cd.raw_input.clone() },
        value: Value::Empty,
    }
}

// ---- workbook integration -----------------------------------------------------------------------

impl Workbook {
    /// The cell as typed. Encrypted cells show their plaintext only while the key is unlocked.
    pub fn capture_raw_state(&self, sheet: &str, at: CellCoord) -> RawCellState {
        let mut st = RawCellState::default();
        let Some(s) = self.sheet(sheet) else { return st };
        let cell = s.cell(at);
        if let Some(cs) = s.column(at.col).filter(|c| c.encrypted) {
            if cell.is_none() && s.blob(at).is_none() {
                return st;
            }
            st.exists = true;
            match cell.filter(|c| self.is_key_unlocked(&cs.key_id) && c.input != LOCKED_TEXT) {
                Some(c) => {
                    st.raw_input = c.input.clone();
                    st.value = c.value.clone();
                }
                None => {
                    st.raw_input = LOCKED_TEXT.into();
                    st.value = Value::text(LOCKED_TEXT);
                }
            }
            return st;
        }
        match cell {
            Some(c) if c.input.starts_with('=') => {
                st.exists = true;
                st.is_formula = true;
                st.raw_input = c.input.clone();
                st.value = s.value(at);
            }
            Some(c) if !c.value.is_empty() => {
                st.exists = true;
                st.raw_input = input_text(&c.value);
                st.value = c.value.clone();
            }
            _ => st.value = s.value(at),
        }
        st
    }

    /// Sets a cell, recalculates and records a commit. Edits of an encrypted column are recorded
    /// as `<ENCRYPTED>` with ciphertext digests, and a message quoting the value is replaced.
    pub fn edit(&mut self, sheet: &str, at: CellCoord, text: &str, author: &str, actor_type: &str, message: &str, mut meta: AuditMeta) -> Result<u64, String> {
        let name = self.sheet(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?.name.clone();
        let before = self.capture_raw_state(&name, at);
        let enc = self.sheet(&name).is_some_and(|s| s.is_encrypted(at.col));
        let before_hash = if enc { blob_digest(self.sheet(&name).and_then(|s| s.blob(at))) } else { String::new() };
        let trimmed = text.trim();
        self.set(&name, at, if trimmed.starts_with('=') { trimmed } else { text })?;
        self.recalc();
        let after = self.capture_raw_state(&name, at);
        let mut ch = CellChange { sheet: name.clone(), at, before, after, ..Default::default() };
        let mut msg = message.to_string();
        if enc {
            ch.before.redact();
            ch.after.redact();
            ch.encrypted = true;
            ch.before_hash = before_hash;
            // the new ciphertext is written when the workbook is sealed; until then no digest
            ch.after_hash = blob_digest(self.sheet(&name).and_then(|s| s.blob(at)));
            if msg.is_empty() || (!trimmed.is_empty() && msg.contains(trimmed)) {
                msg = format!("Set encrypted {name}!{}", at.to_a1());
            }
            if !trimmed.is_empty() && meta.rationale.contains(trimmed) {
                meta.rationale = "[redacted: encrypted column]".into();
            }
        } else if msg.is_empty() {
            msg = format!("Set {name}!{} = {text}", at.to_a1());
        }
        Ok(self.history.record_commit("main", author, actor_type, msg, vec![ch], meta))
    }

    /// Checks an AI patch without applying it and returns the cell it would become.
    pub fn validate_patch(&self, sheet: &str, at: CellCoord, text: &str) -> Result<RawCellState, String> {
        let s = self.sheet(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?;
        if at.col >= 1024 {
            return Err(format!("Column out of bounds for schema of '{}'", s.name));
        }
        if let Some(cs) = s.column(at.col).filter(|c| c.encrypted) {
            return Err(format!("Security policy forbids AI patch to encrypted column '{}'", cs.name));
        }
        let t = text.trim();
        if t.is_empty() {
            return Ok(RawCellState::default());
        }
        if t.starts_with('=') {
            parse_formula(t).map_err(|e| format!("Formula compile error: {e}"))?;
            let value = self.evaluate(&s.name, t).unwrap_or(Value::err(ErrorCode::Value));
            return Ok(RawCellState { exists: true, is_formula: true, raw_input: t.to_string(), value });
        }
        let (ty, unit) = s.column(at.col).map_or((StrongType::Any, None), |c| (c.ty, c.unit.as_ref()));
        let text = &*s.as_typed(at, text).0;
        let value = match parse_typed(text, ty, unit) {
            Ok(v) => v,
            Err(e) if ty != StrongType::Any => return Err(e),
            Err(_) => Value::text(text),
        };
        Ok(RawCellState { exists: true, is_formula: false, raw_input: text.to_string(), value })
    }

    /// A copy of the sheets and names without history (for simulations).
    pub(crate) fn scratch_copy(&self) -> Workbook {
        Workbook {
            sheets: self.sheets.clone(),
            names: self.names.clone(),
            unlocked: self.unlocked.clone(),
            history: History::bare(),
            wasm: self.wasm.clone(),
            fx: self.fx.clone(),
            registry: self.registry.clone(),
            // the setting of iterative calculation, and what it has done
            extras: self.extras.clone(),
            settled: self.settled.clone(),
            dynamic_refs: self.dynamic_refs.clone(),
            ..Default::default()
        }
    }

    /// Formula cells (sheet index, cell) that depend on any of `roots`, directly or not, in this
    /// workbook's current state. Spill areas of affected formulas count as affected.
    pub fn dependents_closure(&self, roots: &[CellKey]) -> BTreeSet<(usize, CellCoord)> {
        let mut affected: Vec<(usize, u64, u32, u64, u32)> = Vec::new();
        for (sheet, at) in roots {
            if let Some(si) = self.sheet_index(sheet) {
                affected.push((si, at.row, at.col, at.row, at.col));
            }
        }
        let formulas: Vec<(usize, CellCoord)> =
            self.sheets.iter().enumerate().flat_map(|(si, s)| s.cells.iter().filter(|(_, c)| c.formula.is_some()).map(move |(at, _)| (si, *at))).collect();
        let inputs: Vec<Vec<(usize, u64, u32, u64, u32)>> = formulas.iter().map(|(si, at)| self.formula_inputs(*si, *at)).collect();
        let mut out = BTreeSet::new();
        loop {
            let mut grew = false;
            for (i, node) in formulas.iter().enumerate() {
                if out.contains(node) {
                    continue;
                }
                let hit = inputs[i]
                    .iter()
                    .any(|&(rs, r0, c0, r1, c1)| affected.iter().any(|&(s, a0, b0, a1, b1)| s == rs && a0 <= r1 && a1 >= r0 && b0 <= c1 && b1 >= c0));
                if hit {
                    out.insert(*node);
                    let (h, w) = self.sheets[node.0].cells.get(&node.1).and_then(|c| c.spill.as_ref()).map_or((1, 1), |a| (a.rows as u64, a.cols as u32));
                    affected.push((node.0, node.1.row, node.1.col, node.1.row + h - 1, node.1.col + w - 1));
                    grew = true;
                }
            }
            if !grew {
                return out;
            }
        }
    }

    /// Dry run: applies an overlay of inputs to a copy, recalculates and lists the direct edits
    /// and the formula results that change downstream (with deltas).
    pub fn simulate_overlay(&self, overlay: &BTreeMap<CellKey, RawCellState>, label: &str) -> DiffReport {
        let mut rep = DiffReport { base_ref: format!("main@{}", self.history.head_commit_id()), target_ref: label.to_string(), ..Default::default() };
        let mut scratch = self.scratch_copy();
        for ((sheet, at), st) in overlay {
            let _ = scratch.set(sheet, *at, if st.exists { &st.raw_input } else { "" });
        }
        scratch.recalc();
        let roots: Vec<CellKey> = overlay.keys().cloned().collect();
        let mut downstream = scratch.dependents_closure(&roots);
        downstream.extend(self.dependents_closure(&roots));
        for (key, st) in overlay {
            let before = self.capture_raw_state(&key.0, key.1);
            let mut after = st.clone();
            after.value = scratch.value(&key.0, key.1);
            if after.value.error() == Some(ErrorCode::Cycle) {
                rep.has_cycle = true;
            }
            if before != after {
                let mut e = DiffEntry { sheet: key.0.clone(), at: key.1, before, after, ..Default::default() };
                fill_delta(&mut e);
                rep.direct.push(e);
            }
        }
        let mut seen = BTreeSet::new();
        for (si, at) in downstream {
            let name = self.sheets[si].name.clone();
            // the formula cell and the cells its result spills over (before or after)
            let span = |wb: &Workbook| {
                wb.sheets.get(si).and_then(|s| s.cells.get(&at)).and_then(|c| c.spill.as_ref()).map_or((1, 1), |a| (a.rows as u64, a.cols as u32))
            };
            let ((h1, w1), (h2, w2)) = (span(self), span(&scratch));
            for r in at.row..at.row + h1.max(h2) {
                for c in at.col..at.col + w1.max(w2) {
                    let p = CellCoord::new(r, c);
                    if overlay.contains_key(&(name.clone(), p)) || !seen.insert((si, p)) {
                        continue;
                    }
                    let new_val = scratch.value(&name, p);
                    if new_val.error() == Some(ErrorCode::Cycle) {
                        rep.has_cycle = true;
                    }
                    let before = self.capture_raw_state(&name, p);
                    if before.value != new_val {
                        let mut after = before.clone();
                        after.value = new_val;
                        let mut e = DiffEntry { sheet: name.clone(), at: p, before, after, cascaded: true, ..Default::default() };
                        fill_delta(&mut e);
                        rep.cascaded.push(e);
                    }
                }
            }
        }
        rep
    }

    /// Diff between the sheets and a staging branch.
    pub fn diff_branch(&self, name: &str) -> DiffReport {
        match self.history.staging(name) {
            Some(b) => self.simulate_overlay(&b.overlay.clone(), name),
            None => DiffReport::failed(format!("main@{}", self.history.head_commit_id()), name, format!("Staging branch not found: {name}")),
        }
    }

    /// Writes cells without commits, all or nothing; returns the changes.
    fn apply_cells(&mut self, cells: &BTreeMap<CellKey, RawCellState>) -> Result<Vec<CellChange>, String> {
        let mut done: Vec<CellChange> = Vec::new();
        for ((sheet, at), st) in cells {
            let before = self.capture_raw_state(sheet, *at);
            let name = self.sheet(sheet).map_or(sheet.clone(), |s| s.name.clone());
            if let Err(e) = self.set(&name, *at, if st.exists { &st.raw_input } else { "" }) {
                for ch in done.iter().rev() {
                    let _ = self.set(&ch.sheet, ch.at, if ch.before.exists { &ch.before.raw_input } else { "" });
                }
                self.recalc();
                return Err(format!("{}: {e}", key_label(&(name, *at))));
            }
            done.push(CellChange { sheet: name, at: *at, before, ..Default::default() });
        }
        self.recalc();
        for ch in &mut done {
            ch.after = self.capture_raw_state(&ch.sheet, ch.at);
        }
        Ok(done)
    }

    /// Commits every cell that differs from `before`, a copy of the workbook made before a change
    /// that touched whole sheets. Returns the number of cells; encrypted ones are named, not shown.
    pub fn record_since(&mut self, before: &Workbook, author: &str, message: &str, rationale: &str) -> usize {
        let mut changes = Vec::new();
        for sh in self.sheets() {
            let old = before.sheet(&sh.name);
            let mut cells: BTreeSet<CellCoord> = sh.cells().map(|(at, _)| *at).chain(sh.blobs().map(|(at, _)| *at)).collect();
            if let Some(o) = old {
                cells.extend(o.cells().map(|(at, _)| *at).chain(o.blobs().map(|(at, _)| *at)));
            }
            for at in cells {
                let (a, b) = (old.and_then(|o| o.cell(at)), sh.cell(at));
                let same_blob = old.and_then(|o| o.blob(at)) == sh.blob(at);
                if same_blob && a.map(|c| c.input.as_str()) == b.map(|c| c.input.as_str()) {
                    continue;
                }
                let mut ch = CellChange {
                    sheet: sh.name.clone(),
                    at,
                    before: before.capture_raw_state(&sh.name, at),
                    after: self.capture_raw_state(&sh.name, at),
                    ..Default::default()
                };
                if sh.is_encrypted(at.col) || old.is_some_and(|o| o.is_encrypted(at.col)) {
                    ch.encrypted = true;
                    for st in [&mut ch.before, &mut ch.after].into_iter().filter(|st| st.exists) {
                        st.raw_input = ENCRYPTED_TEXT.into();
                        st.value = Value::text(ENCRYPTED_TEXT);
                    }
                }
                changes.push(ch);
            }
        }
        let n = changes.len();
        let meta = AuditMeta { actor_id: author.to_string(), rationale: rationale.to_string(), ..Default::default() };
        self.history.record_commit("main", author, "User", format!("{message} ({n} cells)"), changes, meta);
        n
    }

    fn open_branch(&self, name: &str) -> Result<StagingBranch, String> {
        let b = self.history.staging(name).ok_or_else(|| format!("Branch not found: {name}"))?;
        if b.merged {
            return Err(format!("Branch already merged: {name}"));
        }
        if b.rejected {
            return Err(format!("Branch was rejected: {name}"));
        }
        Ok(b.clone())
    }

    /// Merges a staging branch into the sheets as one AI commit approved by `reviewer`.
    pub fn approve_branch(&mut self, name: &str, reviewer: &str, automatic: bool) -> Result<u64, String> {
        let b = self.open_branch(name)?;
        for (k, st) in &b.overlay {
            self.validate_patch(&k.0, k.1, &st.raw_input).map_err(|e| format!("{}: {e}", key_label(k)))?;
        }
        let changes = self.apply_cells(&b.overlay).map_err(|e| format!("Merge failed on {e}"))?;
        if let Some(sb) = self.history.staging.get_mut(name) {
            sb.merged = true;
        }
        let meta = AuditMeta {
            // a person's own change made on the command line waits as a draft too
            actor_kind: Some(if b.author == CLI_AUTHOR { ActorKind::User } else { ActorKind::AI }),
            actor_id: if b.author.is_empty() { reviewer.to_string() } else { b.author.clone() },
            capability_token_id: b.capability_token_id.clone(),
            rationale: if b.rationale.is_empty() { b.description.clone() } else { b.rationale.clone() },
        };
        let kind = if automatic { "agent_auto_applied" } else { "human_approved_agent" };
        Ok(self.history.record_commit("main", reviewer, kind, format!("Approved & merged '{name}': {}", b.description), changes, meta))
    }

    /// Merges only the selected cells of a staging branch; the rest is rejected or stays pending.
    pub fn approve_partial(&mut self, name: &str, keys: &[CellKey], reviewer: &str, reject_remaining: bool) -> Result<u64, String> {
        let b = self.open_branch(name)?;
        if keys.is_empty() {
            return Err("No cells selected for partial approval".into());
        }
        let mut subset = BTreeMap::new();
        for k in keys {
            let st = b.overlay.get(k).ok_or_else(|| format!("Selected cell not present in staging branch: {}", key_label(k)))?;
            subset.insert(k.clone(), st.clone());
        }
        for (k, st) in &subset {
            self.validate_patch(&k.0, k.1, &st.raw_input).map_err(|e| format!("{}: {e}", key_label(k)))?;
        }
        if self.simulate_overlay(&subset, &format!("{name}#partial")).has_cycle {
            return Err("Selected subset introduces a circular dependency".into());
        }
        let changes = self.apply_cells(&subset).map_err(|e| format!("Partial merge failed on {e}"))?;
        let (approved, total) = (subset.len(), b.overlay.len());
        let remaining = total - approved;
        let sb = self.history.staging.get_mut(name).expect("branch checked above");
        for k in subset.keys() {
            sb.overlay.remove(k);
        }
        if reject_remaining || sb.overlay.is_empty() {
            sb.merged = true;
            if remaining > 0 {
                sb.description.push_str(&format!(" [Partial: {approved} approved, {remaining} rejected]"));
                sb.overlay.clear();
            }
        } else {
            sb.description.push_str(&format!(" [Partial: {approved} approved, {remaining} pending]"));
        }
        let meta = AuditMeta {
            // a person's own change made on the command line waits as a draft too
            actor_kind: Some(if b.author == CLI_AUTHOR { ActorKind::User } else { ActorKind::AI }),
            actor_id: if b.author.is_empty() { reviewer.to_string() } else { b.author.clone() },
            capability_token_id: b.capability_token_id.clone(),
            rationale: if b.rationale.is_empty() { sb.description.clone() } else { b.rationale.clone() },
        };
        Ok(self.history.record_commit(
            "main",
            reviewer,
            "human_partial_approved_agent",
            format!(
                "Partially approved & merged '{name}' ({approved}/{total} cells){}",
                if reject_remaining && remaining > 0 { ", the rest rejected" } else { "" }
            ),
            changes,
            meta,
        ))
    }

    /// Restores a cell to its state after an earlier commit (as a new commit).
    pub fn rollback_cell(&mut self, sheet: &str, at: CellCoord, commit_id: u64, author: &str) -> Result<u64, String> {
        let st = self.history.cell_state_at(sheet, at, commit_id).ok_or("Invalid target commit id")?;
        if st.exists && st.raw_input == ENCRYPTED_TEXT {
            return Err("History of encrypted cells is redacted; it cannot be rolled back".into());
        }
        let msg = format!("Time-travel rollback {sheet}!{} to commit #{commit_id}", at.to_a1());
        self.edit(sheet, at, if st.exists { &st.raw_input } else { "" }, author, "human_rollback", &msg, AuditMeta::default())
    }

    // ---- scenario snapshots ----

    /// The whole workbook's content as a scenario snapshot (ciphertext only for encrypted columns).
    pub fn capture_snapshot(&self) -> ScenarioSnapshot {
        let mut snap = ScenarioSnapshot::default();
        for s in &self.sheets {
            let mut ss = ScenarioSheet { name: s.name.clone(), columns: s.columns.clone(), ..Default::default() };
            let used = s.cells.keys().map(|a| a.col + 1).chain(s.blobs.keys().map(|a| a.col + 1)).max().unwrap_or(0);
            while (ss.columns.len() as u32) < used {
                let i = ss.columns.len() as u32;
                ss.columns.push(ColumnSchema::new(i));
            }
            let coords: BTreeSet<CellCoord> = s.cells.keys().chain(s.blobs.keys()).copied().collect();
            for at in coords {
                let mut cd = ScenarioCell::default();
                let cs = &ss.columns[at.col as usize];
                if cs.encrypted {
                    cd.encrypted = true;
                    if let Some(b) = s.blob(at) {
                        cd.exists = true;
                        cd.blob = Some(b.clone());
                    }
                } else if let Some(c) = s.cell(at) {
                    if c.input.starts_with('=') {
                        cd.exists = true;
                        cd.is_formula = true;
                        cd.raw_input = c.input.clone();
                    } else if !c.value.is_empty() {
                        cd.exists = true;
                        cd.raw_input = c.value.storage_string();
                        match &c.value {
                            Value::Text(t) => cd.force_text = !matches!(parse_typed(t, cs.ty, cs.unit.as_ref()), Ok(Value::Text(_))),
                            Value::Error(_) => cd.is_error = true,
                            _ => {}
                        }
                    }
                }
                if !cd.is_empty_all() {
                    ss.cells.insert(at, cd);
                }
            }
            for (at, style) in sheet_styles(s) {
                if (at.col as usize) < 1024 {
                    ss.cells.entry(at).or_default().style = Some(style);
                }
            }
            snap.sheets.push(ss);
        }
        snap
    }

    /// Replaces the workbook's content with a snapshot (sheets missing from it are removed).
    pub fn apply_snapshot(&mut self, snap: &ScenarioSnapshot) -> Result<(), String> {
        if snap.sheets.is_empty() {
            return Err("Scenario snapshot has no sheets".into());
        }
        let keep: HashSet<String> = snap.sheets.iter().map(|s| s.name.to_uppercase()).collect();
        for ss in &snap.sheets {
            let si = match self.sheet_index(&ss.name) {
                Some(i) => i,
                None => self.add_sheet(&ss.name)?,
            };
            let sh = &mut self.sheets[si];
            sh.cells.clear();
            sh.ghosts.clear();
            sh.blobs.clear();
            sh.columns = ss.columns.clone();
            // formatting belongs to `look`: left in `extras` it would replace the real one on saving
            let mut keys: Vec<(String, String)> = Vec::new();
            let styles: Vec<String> = ss.cells.iter().filter_map(|(at, cd)| cd.style.as_ref().map(|st| format!("[{},{},{st}]", at.row, at.col))).collect();
            if !styles.is_empty() {
                keys.push(("styles".into(), format!("[{}]", styles.join(","))));
            }
            keys.extend(ss.merges.as_ref().map(|m| ("merges".to_string(), m.clone())));
            let from_file = Look::take_from(&mut keys);
            if !from_file.styles.is_empty() {
                sh.look.styles = from_file.styles;
            }
            if !from_file.merges.is_empty() {
                sh.look.merges = from_file.merges;
            }
            for (at, cd) in &ss.cells {
                let Some(cs) = sh.columns.get(at.col as usize).cloned() else { continue };
                if cs.encrypted || cd.encrypted {
                    // an encrypted column only ever receives ciphertext, never plaintext
                    if cs.encrypted && cd.encrypted {
                        if let Some(b) = &cd.blob {
                            sh.blobs.insert(*at, b.clone());
                            sh.put_locked(*at);
                        }
                    }
                    continue;
                }
                if !cd.exists {
                    continue;
                }
                if cd.is_formula {
                    sh.put_formula(*at, &cd.raw_input);
                } else if cd.force_text && matches!(cs.ty, StrongType::Any | StrongType::String) {
                    sh.put_value(*at, input_text(&Value::text(cd.raw_input.as_str())), Value::text(cd.raw_input.as_str()));
                } else if cd.is_error {
                    let v = ErrorCode::parse(&cd.raw_input).map_or(Value::text(cd.raw_input.as_str()), Value::err);
                    sh.put_value(*at, cd.raw_input.clone(), v);
                } else {
                    let v = parse_typed(&cd.raw_input, cs.ty, cs.unit.as_ref()).unwrap_or_else(|_| Value::text(cd.raw_input.as_str()));
                    sh.put_value(*at, input_text(&v), v);
                }
            }
        }
        self.sheets.retain(|s| keep.contains(&s.name.to_uppercase()));
        self.recalc();
        Ok(())
    }

    /// Forks a scenario branch from the current state.
    pub fn create_scenario(&mut self, name: &str, description: &str) -> Result<(), String> {
        if !valid_branch_name(name) {
            return Err("Invalid scenario branch name (use 1-64 chars: letters, digits, '_', '-', '/', '.')".into());
        }
        if self.history.scenarios.contains_key(name) {
            return Err(format!("Scenario branch already exists: {name}"));
        }
        let cur = self.capture_snapshot();
        self.history.sync_active(&cur);
        let b = ScenarioBranch {
            name: name.into(),
            parent: self.history.active_scenario.clone(),
            base_commit_id: self.history.head_commit_id(),
            description: description.into(),
            created_ms: now_ms(),
            base: cur.clone(),
            head: cur,
        };
        self.history.scenarios.insert(name.into(), b);
        Ok(())
    }

    /// Saves the live state into the active branch and switches to another one.
    pub fn checkout_scenario(&mut self, name: &str) -> Result<(), String> {
        // the branch a workbook starts on is stored once another one is made
        if name == self.history.active_scenario {
            return Ok(());
        }
        let target = self.history.scenarios.get(name).ok_or_else(|| format!("Scenario branch not found: {name}"))?.head.clone();
        let cur = self.capture_snapshot();
        self.history.sync_active(&cur);
        self.apply_snapshot(&target)?;
        self.history.active_scenario = name.into();
        Ok(())
    }

    /// 3-way diff of two scenario branches (the active one is read live).
    pub fn diff_scenarios(&self, ours: &str, theirs: &str) -> ThreeWayReport {
        let h = &self.history;
        let (ob, tb) = (h.scenarios.get(ours), h.scenarios.get(theirs));
        for (b, n) in [(ob, ours), (tb, theirs)] {
            if b.is_none() && n != h.active_scenario {
                return ThreeWayReport { ok: false, error: format!("Scenario branch not found: {n}"), ..Default::default() };
            }
        }
        let live =
            |n: &str, b: Option<&ScenarioBranch>| if n == h.active_scenario { self.capture_snapshot() } else { b.map(|b| b.head.clone()).unwrap_or_default() };
        let (os, ts) = (live(ours, ob), live(theirs, tb));
        let base = match (ob, tb) {
            (_, Some(t)) if t.parent == ours => Some(&t.base),
            (Some(o), _) if o.parent == theirs => Some(&o.base),
            (Some(o), Some(t)) => Some(if o.base_commit_id <= t.base_commit_id { &o.base } else { &t.base }),
            (None, Some(t)) => Some(&t.base),
            (Some(o), None) => Some(&o.base),
            (None, None) => None,
        };
        match base {
            Some(b) => diff_snapshots_3way(b, &os, &ts, "base", ours, theirs),
            None => diff_snapshots_3way(&os, &os, &ts, ours, ours, theirs),
        }
    }

    /// Merges a scenario branch into the active one.
    pub fn merge_scenario(
        &mut self,
        source: &str,
        resolutions: &BTreeMap<CellKey, MergeResolution>,
        author: &str,
        default_choice: Option<MergeChoice>,
    ) -> MergeResult {
        if source == self.history.active_scenario {
            return MergeResult { error: format!("Cannot merge active branch '{source}' into itself"), ..Default::default() };
        }
        let Some(theirs) = self.history.scenarios.get(source).cloned() else {
            return MergeResult { error: format!("Source scenario branch not found: {source}"), ..Default::default() };
        };
        let ours = self.capture_snapshot();
        self.history.sync_active(&ours);
        let active_name = self.history.active_scenario.clone();
        let active = self.history.scenarios[&active_name].clone();
        let base = if theirs.parent == active_name {
            &theirs.base
        } else if active.parent == source || active.base_commit_id <= theirs.base_commit_id {
            &active.base
        } else {
            &theirs.base
        };
        let (res, merged) = self.three_way_merge(base, &ours, &theirs.head, ("base", &active_name, source), resolutions, author, &active_name, default_choice);
        if res.ok {
            let head = self.history.head_commit_id();
            if let Some(b) = self.history.scenarios.get_mut(&active_name) {
                b.head = merged;
            }
            if let Some(b) = self.history.scenarios.get_mut(source) {
                b.base = b.head.clone();
                b.base_commit_id = head;
            }
        }
        res
    }

    /// Merges `theirs` into this workbook against the common ancestor `base` (three .aegis files).
    pub fn merge_workbooks(
        &mut self,
        base: &Workbook,
        theirs: &Workbook,
        resolutions: &BTreeMap<CellKey, MergeResolution>,
        author: &str,
        default_choice: Option<MergeChoice>,
    ) -> MergeResult {
        let branch = self.history.active_scenario.clone();
        let ours = self.capture_snapshot();
        self.three_way_merge(
            &base.capture_snapshot(),
            &ours,
            &theirs.capture_snapshot(),
            ("base", "ours", "theirs"),
            resolutions,
            author,
            &branch,
            default_choice,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    fn three_way_merge(
        &mut self,
        base: &ScenarioSnapshot,
        ours: &ScenarioSnapshot,
        theirs: &ScenarioSnapshot,
        refs: (&str, &str, &str),
        resolutions: &BTreeMap<CellKey, MergeResolution>,
        author: &str,
        commit_branch: &str,
        default_choice: Option<MergeChoice>,
    ) -> (MergeResult, ScenarioSnapshot) {
        let mut res = MergeResult::default();
        let diff = diff_snapshots_3way(base, ours, theirs, refs.0, refs.1, refs.2);
        let mut merged = ours.clone();
        let mut changes = Vec::new();
        let guard = |merged: &ScenarioSnapshot, e: &ThreeWayEntry, res: &mut MergeResult| -> bool {
            if encryption_compatible(merged, theirs, &e.sheet, e.at.col) {
                return true;
            }
            res.error = format!(
                "Cannot merge {}!{}: the column is encrypted differently on the two sides (ciphertext opens only in the column it was written for, and an encrypted column never takes plaintext)",
                e.sheet,
                e.at.to_a1()
            );
            false
        };
        let change = |e: &ThreeWayEntry, after: &ScenarioCell, enc: bool| CellChange {
            sheet: e.sheet.clone(),
            at: e.at,
            before: raw_state(&e.ours),
            after: raw_state(after),
            encrypted: enc,
            ..Default::default()
        };
        for e in &diff.entries {
            match e.kind {
                ThreeWayKind::OnlyOurs | ThreeWayKind::Convergent => continue,
                ThreeWayKind::OnlyTheirs => {
                    if !e.theirs.content_equals(&e.ours) && !guard(&merged, e, &mut res) {
                        return (res, merged);
                    }
                    merged.set_cell(theirs, &e.sheet, e.at, &e.theirs);
                    res.auto_merged += 1;
                    changes.push(change(e, &e.theirs, e.encrypted));
                    continue;
                }
                ThreeWayKind::AutoCombined => {
                    let mut combined = e.ours.clone();
                    if e.ours.content_equals(&e.base) && !e.theirs.content_equals(&e.base) {
                        if !guard(&merged, e, &mut res) {
                            return (res, merged);
                        }
                        let style = combined.style.take();
                        combined = e.theirs.clone();
                        combined.style = style;
                    } else {
                        combined.style = e.theirs.style.clone();
                    }
                    merged.set_cell(theirs, &e.sheet, e.at, &combined);
                    res.auto_merged += 1;
                    changes.push(change(e, &combined, e.encrypted));
                    continue;
                }
                ThreeWayKind::Conflict => {}
            }
            let key = (e.sheet.clone(), e.at);
            let mr = resolutions.get(&key).cloned().or_else(|| default_choice.map(|choice| MergeResolution { choice, manual_input: None, manual_style: None }));
            let Some(mr) = mr else {
                res.unresolved.push(e.clone());
                continue;
            };
            match mr.choice {
                MergeChoice::Ours => res.resolved_conflicts += 1,
                MergeChoice::Theirs => {
                    if !e.theirs.content_equals(&e.ours) && !guard(&merged, e, &mut res) {
                        return (res, merged);
                    }
                    merged.set_cell(theirs, &e.sheet, e.at, &e.theirs);
                    res.resolved_conflicts += 1;
                    changes.push(change(e, &e.theirs, e.encrypted));
                }
                MergeChoice::Manual => {
                    let col = merged.column(&e.sheet, e.at.col).cloned();
                    if e.encrypted || (col.as_ref().is_some_and(|c| c.encrypted) && mr.manual_input.is_some()) {
                        res.error = format!("Security policy forbids plaintext manual merge resolution on encrypted cell {}!{}", e.sheet, e.at.to_a1());
                        return (res, merged);
                    }
                    let mut cd = e.ours.clone();
                    if let Some(inp) = &mr.manual_input {
                        cd.force_text = false;
                        cd.is_error = false;
                        if inp.is_empty() {
                            cd.exists = false;
                            cd.is_formula = false;
                            cd.raw_input.clear();
                        } else if inp.starts_with('=') {
                            if let Err(err) = parse_formula(inp) {
                                res.error = format!("Invalid manual merge formula at {}!{}: {err}", e.sheet, e.at.to_a1());
                                return (res, merged);
                            }
                            cd.exists = true;
                            cd.is_formula = true;
                            cd.raw_input = inp.clone();
                        } else {
                            let (ty, unit) = col.as_ref().map_or((StrongType::Any, None), |c| (c.ty, c.unit.clone()));
                            let v = match parse_typed(inp, ty, unit.as_ref()) {
                                Ok(v) => v,
                                Err(err) if ty != StrongType::Any => {
                                    res.error = format!("Manual merge value rejected at {}!{}: {err}", e.sheet, e.at.to_a1());
                                    return (res, merged);
                                }
                                Err(_) => Value::text(inp.as_str()),
                            };
                            cd.exists = !v.is_empty();
                            cd.is_formula = false;
                            cd.raw_input = v.storage_string();
                            cd.force_text = matches!(&v, Value::Text(t) if !matches!(parse_typed(t, ty, unit.as_ref()), Ok(Value::Text(_))));
                            cd.is_error = v.is_error();
                        }
                    }
                    if let Some(st) = &mr.manual_style {
                        cd.style = if st.trim() == "{}" { None } else { Some(st.clone()) };
                    }
                    merged.set_cell(theirs, &e.sheet, e.at, &cd);
                    res.resolved_conflicts += 1;
                    changes.push(change(e, &cd, false));
                }
            }
        }
        if !res.unresolved.is_empty() {
            res.error = format!("{} merge conflict(s) require resolution (Ours / Theirs / Manual)", res.unresolved.len());
            return (res, merged);
        }
        if let Err(e) = self.apply_snapshot(&merged) {
            res.error = e;
            return (res, merged);
        }
        let msg = format!("3-way merge '{}' into '{}' ({} auto-merged, {} conflict(s) resolved)", refs.2, refs.1, res.auto_merged, res.resolved_conflicts);
        res.commit_id = self.history.record_commit(commit_branch, author, "merge", msg, changes, AuditMeta::default());
        res.ok = true;
        (res, merged)
    }
}

/// Per-cell styles of a sheet (compact JSON) from the C++ `styles` list or `style_table`/`style_runs`.
fn sheet_styles(s: &Sheet) -> Vec<(CellCoord, String)> {
    use crate::json::Json;
    let get = |k: &str| s.extras.iter().find(|(n, _)| n == k).and_then(|(_, v)| Json::parse(v).ok());
    let u = |j: &Json| j.as_i64().and_then(|v| u64::try_from(v).ok());
    let mut out = Vec::new();
    let keep = |st: &Json| -> Option<String> {
        let t = st.dump();
        (t != "{}").then_some(t)
    };
    if let Some(Json::Arr(list)) = get("styles") {
        for e in list {
            if let Json::Arr(a) = e {
                if let (Some(r), Some(c), Some(st)) = (a.first().and_then(u), a.get(1).and_then(u), a.get(2)) {
                    if let Some(t) = keep(st) {
                        out.push((CellCoord::new(r, c as u32), t));
                    }
                }
            }
        }
    }
    if let (Some(Json::Arr(table)), Some(Json::Arr(runs))) = (get("style_table"), get("style_runs")) {
        let mut total = 0u64;
        for e in runs {
            let Json::Arr(a) = e else { continue };
            let n = |i: usize| a.get(i).and_then(u);
            let (Some(c), Some(first), Some(last), Some(idx)) = (n(0), n(1), n(2), n(3)) else { continue };
            let Some(t) = table.get(idx as usize).and_then(keep) else { continue };
            if c >= 1024 || last < first || last >= 1_048_576 {
                continue;
            }
            total += last - first + 1;
            if total > 4_000_000 {
                break;
            }
            for r in first..=last {
                out.push((CellCoord::new(r, c as u32), t.clone()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wb() -> Workbook {
        let mut wb = Workbook::new();
        for (a, t) in [("A1", "100"), ("A2", "250"), ("B1", "=A1*2"), ("B2", "=SUM(A1:A2)"), ("C1", "=B2+1")] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        wb
    }

    #[test]
    fn whole_sheet_changes_are_recorded() {
        let before = wb();
        let mut after = before.clone();
        after.set_a1("Sheet1", "A1", "999").unwrap();
        after.add_sheet("새 표").unwrap();
        after.set_a1("새 표", "A1", "주민번호").unwrap();
        after.recalc();
        assert_eq!(after.record_since(&before, CLI_AUTHOR, "Import", "hanbit.accdb"), 2);
        let last = after.history.commits().last().unwrap();
        assert!(last.message.contains("Import (2 cells)") && last.author == CLI_AUTHOR, "{last:?}");
        let mut same = after.clone();
        assert_eq!(same.record_since(&after, CLI_AUTHOR, "Nothing", ""), 0);
    }

    #[test]
    fn branch_names_may_be_korean() {
        let mut wb = wb();
        wb.create_scenario("결산 검토".replace(' ', "-").as_str(), "").unwrap();
        assert!(wb.create_scenario("a b", "").is_err() && wb.create_scenario(&"가".repeat(65), "").is_err());
        wb.checkout_scenario("main").unwrap();
        wb.checkout_scenario("결산-검토").unwrap();
        wb.checkout_scenario("결산-검토").unwrap();
    }

    #[test]
    fn edits_are_hash_chained() {
        let mut wb = wb();
        let id = wb.edit("Sheet1", CellCoord::new(0, 0), "150", "alice", "human", "", AuditMeta::default()).unwrap();
        assert_eq!(id, 1);
        let c = &wb.history.commits()[1];
        assert_eq!(
            (c.message.as_str(), c.actor_kind, c.changes[0].before.raw_input.as_str(), c.changes[0].after.raw_input.as_str()),
            ("Set Sheet1!A1 = 150", ActorKind::User, "100", "150")
        );
        assert!(wb.history.verify_chain());
        assert_eq!(wb.value_a1("Sheet1", "C1").display(), "401");
        wb.rollback_cell("Sheet1", CellCoord::new(0, 0), 0, "alice").unwrap();
        assert_eq!(wb.value_a1("Sheet1", "A1"), Value::Empty);
        let mut forged = wb.history.clone();
        forged.commits[1].message = "tampered".into();
        assert!(!forged.verify_chain());
    }

    #[test]
    fn drafts_simulate_and_merge() {
        let mut wb = wb();
        let mut overlay = BTreeMap::new();
        for (a, t) in [("A1", "110"), ("D1", "note")] {
            let at = CellCoord::from_a1(a).unwrap();
            overlay.insert(("Sheet1".to_string(), at), wb.validate_patch("Sheet1", at, t).unwrap());
        }
        let rep = wb.simulate_overlay(&overlay, "draft/x");
        assert_eq!(rep.direct.len(), 2);
        let cascaded: Vec<(String, Option<String>)> = rep.cascaded.iter().map(|e| (e.at.to_a1(), e.delta_display.clone())).collect();
        assert_eq!(cascaded, vec![("B1".into(), Some("+20".into())), ("C1".into(), Some("+10".into())), ("B2".into(), Some("+10".into()))]);
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), "100", "dry run must not change the sheet");
        wb.history
            .create_staging(StagingBranch { name: "draft/x".into(), author: "agent:bot".into(), description: "raise".into(), overlay, ..Default::default() })
            .unwrap();
        let id = wb.approve_partial("draft/x", &[("Sheet1".into(), CellCoord::new(0, 0))], "boss", false).unwrap();
        assert_eq!(wb.value_a1("Sheet1", "C1").display(), "361");
        let c = &wb.history.commits()[id as usize];
        assert_eq!((c.actor_kind, c.author.as_str(), c.actor_id.as_str()), (ActorKind::AI, "boss", "agent:bot"));
        assert_eq!(wb.history.staging("draft/x").unwrap().overlay.len(), 1);
        wb.approve_branch("draft/x", "boss", false).unwrap();
        assert_eq!(wb.value_a1("Sheet1", "D1").display(), "note");
        assert!(wb.approve_branch("draft/x", "boss", false).is_err());
        // a refusal and its reason stay in the history, without what the draft would have written
        let overlay = BTreeMap::from([(("Sheet1".to_string(), CellCoord::new(0, 0)), wb.validate_patch("Sheet1", CellCoord::new(0, 0), "9").unwrap())]);
        wb.history.create_staging(StagingBranch { name: "draft/y".into(), description: "A1 = 9".into(), overlay, ..Default::default() }).unwrap();
        wb.history.reject_branch("draft/y", "boss", "금액 확인 필요").unwrap();
        assert!(wb.history.reject_branch("draft/y", "boss", "again").is_err());
        let last = wb.history.commits().last().unwrap();
        assert_eq!((last.message.as_str(), last.author.as_str(), last.actor_kind), ("Rejected 'draft/y' (1 cell(s)): 금액 확인 필요", "boss", ActorKind::User));
        assert!(last.changes.is_empty() && wb.history.verify_chain());
        // a cycle is reported, not applied
        let mut cyc = BTreeMap::new();
        cyc.insert(("Sheet1".to_string(), CellCoord::new(0, 0)), wb.validate_patch("Sheet1", CellCoord::new(0, 0), "=C1").unwrap());
        assert!(wb.simulate_overlay(&cyc, "c").has_cycle);
    }

    #[test]
    fn switching_scenarios_keeps_the_formatting() {
        let mut wb = Workbook::new();
        wb.set_a1("Sheet1", "A1", "1").unwrap();
        let block = crate::present::Area::new(CellCoord::new(0, 0), CellCoord::new(0, 2));
        wb.sheet_mut("Sheet1").unwrap().look.merge(block).unwrap();
        wb.create_scenario("alt", "").unwrap();
        // what 2.0 to 2.4 wrote into every snapshot
        wb.history.scenarios.get_mut("alt").unwrap().head.sheets[0].merges = Some("[]".into());
        wb.checkout_scenario("alt").unwrap();
        wb.checkout_scenario("main").unwrap();
        let sh = wb.sheet("Sheet1").unwrap();
        assert_eq!(sh.look.merges, vec![block]);
        assert!(sh.extras.is_empty(), "a key of the look in extras would replace it on saving: {:?}", sh.extras);
    }

    #[test]
    fn scenarios_branch_and_merge() {
        let mut wb = wb();
        wb.create_scenario("optimistic", "growth").unwrap();
        wb.checkout_scenario("optimistic").unwrap();
        wb.edit("Sheet1", CellCoord::new(0, 0), "500", "alice", "human", "", AuditMeta::default()).unwrap();
        wb.checkout_scenario("main").unwrap();
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), "100");
        wb.edit("Sheet1", CellCoord::new(1, 0), "300", "bob", "human", "", AuditMeta::default()).unwrap();
        let d = wb.diff_scenarios("main", "optimistic");
        assert_eq!((d.only_ours, d.only_theirs, d.conflicts.len()), (1, 1, 0));
        let r = wb.merge_scenario("optimistic", &BTreeMap::new(), "carol", None);
        assert!(r.ok, "{}", r.error);
        assert_eq!(
            (wb.value_a1("Sheet1", "A1").display(), wb.value_a1("Sheet1", "A2").display(), wb.value_a1("Sheet1", "B2").display()),
            ("500".into(), "300".into(), "800".into())
        );
        // conflicting edits need a resolution
        wb.checkout_scenario("optimistic").unwrap();
        wb.edit("Sheet1", CellCoord::new(1, 0), "1", "a", "human", "", AuditMeta::default()).unwrap();
        wb.checkout_scenario("main").unwrap();
        wb.edit("Sheet1", CellCoord::new(1, 0), "2", "b", "human", "", AuditMeta::default()).unwrap();
        let r = wb.merge_scenario("optimistic", &BTreeMap::new(), "carol", None);
        assert_eq!((r.ok, r.unresolved.len()), (false, 1));
        let r = wb.merge_scenario("optimistic", &BTreeMap::new(), "carol", Some(MergeChoice::Theirs));
        assert!(r.ok);
        assert_eq!(wb.value_a1("Sheet1", "A2").display(), "1");
        assert!(wb.delete_scenario_ok("main").is_err());
    }

    impl Workbook {
        fn delete_scenario_ok(&mut self, n: &str) -> Result<(), String> {
            self.history.delete_scenario(n)
        }
    }

    #[test]
    fn redaction_scrubs_plaintext() {
        let mut wb = wb();
        wb.edit("Sheet1", CellCoord::new(0, 3), "987654321", "alice", "human", "Set Salary = 987654321", AuditMeta::default()).unwrap();
        wb.history.redact_column("Sheet1", 3);
        let c = wb.history.commits().last().unwrap();
        assert_eq!(
            (c.message.as_str(), c.changes[0].after.raw_input.as_str(), c.changes[0].encrypted),
            ("[redacted: column encrypted after this edit]", ENCRYPTED_TEXT, true)
        );
        assert!(wb.history.verify_chain());
        assert_eq!(format_utc(1796818109774), "2026-12-09T12:08:29.774Z");
    }
}
