//! Audit trail export from a workbook's edit history (`Workbook::history`).
//!
//! The hash chain is verified exactly as the C++ engine computes it (SHA-256 over the commit
//! fields, first 16 hex digits; each commit names its parent). Changes in encrypted columns are
//! exported as `<ENCRYPTED>` with ciphertext digests only, and a commit message that could carry
//! a value (`A1 = ...`) is redacted for them.

use crate::json::Json;
pub use aegis_core::history::format_utc;
use aegis_core::history::{ActorKind, CellChange, Commit};
use aegis_core::Workbook;

fn encrypted_now(wb: &Workbook, ch: &CellChange) -> bool {
    ch.encrypted || wb.sheet(&ch.sheet).is_some_and(|s| s.is_encrypted(ch.at.col))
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
    let list = wb.history.commits();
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
                    ("cell".into(), Json::str(ch.at.to_a1())),
                    ("encrypted".into(), Json::Bool(enc)),
                    ("before".into(), Json::str(shown(ch.before.exists, &ch.before.raw_input, enc))),
                    ("after".into(), Json::str(shown(ch.after.exists, &ch.after.raw_input, enc))),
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
            ("commit_id".into(), Json::Int(c.id as i64)),
            ("commit_hash".into(), Json::str(&c.hash)),
            ("parent_id".into(), Json::Int(c.parent_id as i64)),
            ("branch".into(), Json::str(&c.branch)),
            ("actor_type".into(), Json::str(c.actor_kind.as_str())),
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
        ("chain_verified".into(), Json::Bool(wb.history.verify_chain())),
        ("head_commit_id".into(), Json::Int(wb.history.head_commit_id() as i64)),
        ("count".into(), Json::Int(records.len() as i64)),
        ("records".into(), Json::Arr(records)),
    ]);
    root.dump_pretty(2)
}

trait ActorFilter {
    fn is_none_or_kind(&self, kind: ActorKind) -> bool;
}
impl ActorFilter for Option<&str> {
    fn is_none_or_kind(&self, kind: ActorKind) -> bool {
        self.map_or(true, |a| ActorKind::parse(a) == Some(kind))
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
    for c in wb.history.commits().iter().filter(|c| actor.is_none_or_kind(c.actor_kind)) {
        let aid = if c.actor_id.is_empty() { c.author.as_str() } else { c.actor_id.as_str() };
        let head = [c.hash.as_str(), &c.timestamp_utc, &c.branch, c.actor_kind.as_str(), aid, &c.author, &c.capability_token_id, &c.rationale]
            .map(csv_field)
            .join(",");
        if c.changes.is_empty() {
            out.push_str(&format!("{},{head},{},,,false,,,,\n", c.id, csv_field(&c.message)));
            continue;
        }
        for ch in &c.changes {
            let enc = encrypted_now(wb, ch);
            let (bh, ah) = if enc { (ch.before_hash.as_str(), ch.after_hash.as_str()) } else { ("", "") };
            let tail = [message(c, enc), ch.sheet.clone(), ch.at.to_a1()].map(|s| csv_field(&s)).join(",");
            let vals = [shown(ch.before.exists, &ch.before.raw_input, enc), shown(ch.after.exists, &ch.after.raw_input, enc), bh.to_string(), ah.to_string()]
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
        use crate::history_json::commits_from_json;
        use aegis_core::history::RawCellState;
        // the root commit of a workbook written by C++ AegisSheet 1.3.4
        let cpp = r#"[{"actor_id":"system","actor_kind":"System","actor_type":"system","author":"system","branch":"main","changes":[],"hash":"a00ee0607d1857a6","id":0,"message":"Initial workbook root","parent_id":0,"timestamp_ms":1796818109774,"timestamp_utc":"2026-12-09T12:08:29.774Z"}]"#;
        let mut list = commits_from_json(&Json::parse(cpp).unwrap());
        assert_eq!(list[0].compute_hash(), "a00ee0607d1857a6");
        assert_eq!(format_utc(1796818109774), "2026-12-09T12:08:29.774Z");

        let mut second = list[0].clone();
        second.id = 1;
        second.parent_id = 0;
        second.actor_type = "mcp".into();
        second.actor_kind = ActorKind::AI;
        second.author = "agent:x".into();
        second.actor_id = "agent:x".into();
        second.message = "Sheet1!A1 = 900101-1234567".into();
        second.changes = vec![CellChange {
            sheet: "Sheet1".into(),
            at: aegis_core::CellCoord::new(0, 0),
            encrypted: true,
            after: RawCellState { exists: true, raw_input: "secret".into(), ..Default::default() },
            ..Default::default()
        }];
        second.hash = second.compute_hash();
        list.push(second);
        let mut wb = Workbook::new();
        wb.history.restore_commits(list);
        assert!(wb.history.verify_chain());
        let j = export_json(&wb, None);
        assert!(j.contains("\"chain_verified\": true"), "{j}");
        assert!(!j.contains("secret") && !j.contains("900101"), "{j}");
        assert!(j.contains("<ENCRYPTED>") && j.contains("[redacted: encrypted column]"));
        let ai = export_csv(&wb, Some("AI"));
        assert_eq!(ai.lines().count(), 2, "{ai}");
        assert!(ai.contains(",true,,<ENCRYPTED>,,"), "{ai}");
    }
}
