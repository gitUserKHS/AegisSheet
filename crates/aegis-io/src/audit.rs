//! Audit trail export from a workbook's edit history (the `commits` written by C++ AegisSheet).
//!
//! The hash chain is verified exactly as the C++ engine computes it (SHA-256 over the commit
//! fields, first 16 hex digits; each commit names its parent). Changes in encrypted columns are
//! exported as `<ENCRYPTED>` with ciphertext digests only, and a commit message that could carry
//! a value (`A1 = ...`) is redacted for them.

use crate::json::Json;
use aegis_core::{CellCoord, Workbook};
use aegis_security::sha256::sha256_hex;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    pub sheet: String,
    pub cell: String,
    pub encrypted: bool,
    pub before_exists: bool,
    pub before: String,
    pub after_exists: bool,
    pub after: String,
    pub before_hash: String,
    pub after_hash: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    pub id: i64,
    pub hash: String,
    pub parent_id: i64,
    pub branch: String,
    pub author: String,
    pub actor_type: String,
    /// User / AI / System
    pub actor_kind: &'static str,
    pub actor_id: String,
    pub capability_token_id: String,
    pub rationale: String,
    pub message: String,
    pub timestamp_ms: i64,
    pub timestamp_utc: String,
    pub changes: Vec<Change>,
}

fn parse_kind(s: &str) -> Option<&'static str> {
    match s.trim().to_ascii_lowercase().as_str() {
        "user" | "human" => Some("User"),
        "ai" | "agent" | "mcp" => Some("AI"),
        "system" => Some("System"),
        _ => None,
    }
}

fn classify(actor_type: &str, author: &str) -> &'static str {
    let t = actor_type.trim().to_ascii_lowercase();
    if t == "system" || t == "init" {
        return "System";
    }
    if t == "ai" || t.contains("agent") || t.contains("mcp") {
        return "AI";
    }
    let a = author.trim().to_ascii_lowercase();
    if a.starts_with("agent:") || a.starts_with("ai:") {
        "AI"
    } else if a == "system" {
        "System"
    } else {
        "User"
    }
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

/// The commits stored in the workbook (empty when it has no history).
pub fn commits(wb: &Workbook) -> Vec<Commit> {
    let Some((_, raw)) = wb.extras.iter().find(|(k, _)| k == "commits") else { return Vec::new() };
    let Ok(Json::Arr(list)) = Json::parse(raw) else { return Vec::new() };
    let st = |j: &Json, k: &str| j.str_of(k).unwrap_or("").to_string();
    list.iter()
        .map(|c| {
            let author = st(c, "author");
            let actor_type = st(c, "actor_type");
            let ms = c.get("timestamp_ms").and_then(Json::as_i64).unwrap_or(0);
            Commit {
                id: c.get("id").and_then(Json::as_i64).unwrap_or(0),
                hash: st(c, "hash"),
                parent_id: c.get("parent_id").and_then(Json::as_i64).unwrap_or(0),
                branch: st(c, "branch"),
                actor_kind: c.str_of("actor_kind").and_then(parse_kind).unwrap_or_else(|| classify(&actor_type, &author)),
                actor_id: c.str_of("actor_id").map_or_else(|| author.clone(), str::to_string),
                author,
                actor_type,
                capability_token_id: st(c, "capability_token_id"),
                rationale: st(c, "rationale"),
                message: st(c, "message"),
                timestamp_ms: ms,
                timestamp_utc: c.str_of("timestamp_utc").map_or_else(|| format_utc(ms), str::to_string),
                changes: c
                    .get("changes")
                    .and_then(Json::as_arr)
                    .unwrap_or(&[])
                    .iter()
                    .map(|h| {
                        let b = |k: &str| h.get(k).and_then(Json::as_bool).unwrap_or(false);
                        // only ciphertext digests are trusted; anything else is dropped
                        let digest = |k: &str| h.str_of(k).filter(|v| v.starts_with("enc:")).unwrap_or("").to_string();
                        Change {
                            sheet: st(h, "sheet"),
                            cell: h.str_of("cell").and_then(CellCoord::from_a1).unwrap_or(CellCoord::new(0, 0)).to_a1(),
                            encrypted: b("enc"),
                            before_exists: b("be"),
                            before: st(h, "br"),
                            after_exists: b("ae"),
                            after: st(h, "ar"),
                            before_hash: digest("bhash"),
                            after_hash: digest("ahash"),
                        }
                    })
                    .collect(),
            }
        })
        .collect()
}

/// The C++ commit hash: SHA-256 of the commit fields, first 16 hex digits.
pub fn commit_hash(c: &Commit) -> String {
    let mut s = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        c.id,
        c.parent_id,
        c.branch,
        c.author,
        c.actor_type,
        c.actor_kind,
        c.actor_id,
        c.capability_token_id,
        c.timestamp_utc,
        c.rationale,
        c.message,
        c.timestamp_ms
    );
    for ch in &c.changes {
        s.push_str(&format!(";{}!{}:{}:{}->{}", ch.sheet, ch.cell, if ch.encrypted { "E" } else { "P" }, ch.before, ch.after));
        if ch.encrypted {
            s.push_str(&format!("[{}|{}]", ch.before_hash, ch.after_hash));
        }
    }
    sha256_hex(s.as_bytes())[..16].to_string()
}

/// True when every commit names its predecessor and carries its own hash.
pub fn verify_chain(list: &[Commit]) -> bool {
    list.iter().enumerate().all(|(i, c)| (if i == 0 { c.parent_id == 0 } else { c.parent_id == list[i - 1].id }) && commit_hash(c) == c.hash)
}

fn encrypted_now(wb: &Workbook, ch: &Change) -> bool {
    ch.encrypted || wb.sheet(&ch.sheet).zip(CellCoord::from_a1(&ch.cell)).is_some_and(|(s, at)| s.is_encrypted(at.col))
}

fn shown(exists: bool, raw: &str, enc: bool) -> String {
    match (exists, enc) {
        (false, _) => String::new(),
        (true, true) => "<ENCRYPTED>".into(),
        (true, false) => raw.to_string(),
    }
}

fn message(c: &Commit, enc: bool) -> String {
    if enc && c.message.contains(" = ") {
        "[redacted: encrypted column]".into()
    } else {
        c.message.clone()
    }
}

/// `AegisSheet-AuditTrail-v1` JSON (pretty printed). `actor`: only User, AI or System commits.
pub fn export_json(wb: &Workbook, actor: Option<&str>) -> String {
    let list = commits(wb);
    let mut records = Vec::new();
    for c in list.iter().filter(|c| actor.is_none_or_kind(c.actor_kind)) {
        let mut any_enc = false;
        let changes: Vec<Json> = c
            .changes
            .iter()
            .map(|ch| {
                let enc = encrypted_now(wb, ch);
                any_enc |= enc;
                let mut o = Json::Obj(vec![
                    ("sheet".into(), Json::str(&ch.sheet)),
                    ("cell".into(), Json::str(&ch.cell)),
                    ("encrypted".into(), Json::Bool(enc)),
                    ("before".into(), Json::str(shown(ch.before_exists, &ch.before, enc))),
                    ("after".into(), Json::str(shown(ch.after_exists, &ch.after, enc))),
                ]);
                if enc && !ch.before_hash.is_empty() {
                    o.set("before_hash", Json::str(&ch.before_hash));
                }
                if enc && !ch.after_hash.is_empty() {
                    o.set("after_hash", Json::str(&ch.after_hash));
                }
                o
            })
            .collect();
        records.push(Json::Obj(vec![
            ("commit_id".into(), Json::Int(c.id)),
            ("commit_hash".into(), Json::str(&c.hash)),
            ("parent_id".into(), Json::Int(c.parent_id)),
            ("branch".into(), Json::str(&c.branch)),
            ("actor_type".into(), Json::str(c.actor_kind)),
            ("actor_detail".into(), Json::str(&c.actor_type)),
            ("actor_id".into(), Json::str(if c.actor_id.is_empty() { &c.author } else { &c.actor_id })),
            ("author".into(), Json::str(&c.author)),
            ("capability_token_id".into(), Json::str(&c.capability_token_id)),
            ("timestamp_ms".into(), Json::Int(c.timestamp_ms)),
            ("timestamp_utc".into(), Json::str(&c.timestamp_utc)),
            ("message".into(), Json::str(message(c, any_enc))),
            ("rationale".into(), Json::str(&c.rationale)),
            ("changes".into(), Json::Arr(changes)),
        ]));
    }
    let root = Json::Obj(vec![
        ("format".into(), Json::str("AegisSheet-AuditTrail-v1")),
        ("chain_verified".into(), Json::Bool(verify_chain(&list))),
        ("head_commit_id".into(), Json::Int(list.last().map_or(0, |c| c.id))),
        ("count".into(), Json::Int(records.len() as i64)),
        ("records".into(), Json::Arr(records)),
    ]);
    root.dump_pretty(2)
}

trait ActorFilter {
    fn is_none_or_kind(&self, kind: &str) -> bool;
}
impl ActorFilter for Option<&str> {
    fn is_none_or_kind(&self, kind: &str) -> bool {
        self.map_or(true, |a| parse_kind(a) == Some(kind))
    }
}

/// CSV field guard of the C++ audit export (`-` followed only by digits and dots is a number).
fn csv_field(raw: &str) -> String {
    let b = raw.as_bytes();
    let guard = match b.first() {
        Some(b'=' | b'+' | b'@' | b'\t' | b'\r') => true,
        Some(b'-') => b.len() > 1 && b[1..].iter().any(|c| !(c.is_ascii_digit() || *c == b'.')),
        _ => false,
    };
    let s = if guard { format!("'{raw}") } else { raw.to_string() };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// One CSV row per change (one per commit without changes).
pub fn export_csv(wb: &Workbook, actor: Option<&str>) -> String {
    let mut out = String::from("commit_id,commit_hash,timestamp_utc,branch,actor_type,actor_id,author,capability_token_id,rationale,message,sheet,cell,encrypted,before,after,before_hash,after_hash\n");
    for c in commits(wb).iter().filter(|c| actor.is_none_or_kind(c.actor_kind)) {
        let aid = if c.actor_id.is_empty() { c.author.as_str() } else { c.actor_id.as_str() };
        let head = [c.hash.as_str(), &c.timestamp_utc, &c.branch, c.actor_kind, aid, &c.author, &c.capability_token_id, &c.rationale].map(csv_field).join(",");
        if c.changes.is_empty() {
            out.push_str(&format!("{},{head},{},,,false,,,,\n", c.id, csv_field(&c.message)));
            continue;
        }
        for ch in &c.changes {
            let enc = encrypted_now(wb, ch);
            let (bh, ah) = if enc { (ch.before_hash.as_str(), ch.after_hash.as_str()) } else { ("", "") };
            let tail = [message(c, enc), ch.sheet.clone(), ch.cell.clone()].map(|s| csv_field(&s)).join(",");
            let vals = [shown(ch.before_exists, &ch.before, enc), shown(ch.after_exists, &ch.after, enc), bh.to_string(), ah.to_string()]
                .map(|s| csv_field(&s))
                .join(",");
            out.push_str(&format!("{},{head},{tail},{},{vals}\n", c.id, enc));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_cpp_hash_and_redacts() {
        // the root commit of a workbook written by C++ AegisSheet 1.3.4
        let cpp = r#"[{"actor_id":"system","actor_kind":"System","actor_type":"system","author":"system","branch":"main","changes":[],"hash":"a00ee0607d1857a6","id":0,"message":"Initial workbook root","parent_id":0,"timestamp_ms":1796818109774,"timestamp_utc":"2026-12-09T12:08:29.774Z"}]"#;
        let mut wb = Workbook::new();
        wb.extras.push(("commits".into(), cpp.into()));
        let list = commits(&wb);
        assert_eq!(commit_hash(&list[0]), "a00ee0607d1857a6");
        assert!(verify_chain(&list));
        assert_eq!(format_utc(1796818109774), "2026-12-09T12:08:29.774Z");

        let mut second = list[0].clone();
        second.id = 1;
        second.parent_id = 0;
        second.actor_type = "mcp".into();
        second.actor_kind = "AI";
        second.author = "agent:x".into();
        second.actor_id = "agent:x".into();
        second.message = "Sheet1!A1 = 900101-1234567".into();
        second.changes =
            vec![Change { sheet: "Sheet1".into(), cell: "A1".into(), encrypted: true, after_exists: true, after: "secret".into(), ..Default::default() }];
        second.hash = commit_hash(&second);
        let text = format!(
            "[{},{}]",
            cpp.trim_matches(['[', ']']),
            r#"{"id":1,"parent_id":0,"branch":"main","author":"agent:x","actor_type":"mcp","actor_kind":"AI","actor_id":"agent:x","message":"Sheet1!A1 = 900101-1234567","timestamp_ms":1796818109774,"timestamp_utc":"2026-12-09T12:08:29.774Z","changes":[{"sheet":"Sheet1","cell":"A1","enc":true,"ae":true,"ar":"secret"}],"hash":"HASH"}"#.replace("HASH", &second.hash)
        );
        wb.extras[0].1 = text;
        let j = export_json(&wb, None);
        assert!(j.contains("\"chain_verified\": true"), "{j}");
        assert!(!j.contains("secret") && !j.contains("900101"), "{j}");
        assert!(j.contains("<ENCRYPTED>") && j.contains("[redacted: encrypted column]"));
        let ai = export_csv(&wb, Some("AI"));
        assert_eq!(ai.lines().count(), 2, "{ai}");
        assert!(ai.contains(",true,,<ENCRYPTED>,,"), "{ai}");
    }
}
