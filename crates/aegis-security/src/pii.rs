//! Linear-time PII detector (Korean resident registration numbers, payment cards, e-mail
//! addresses, phone numbers, bank accounts, API keys) for import and bulk-paste protection. A port of the C++
//! scanner with the same rules and checksums.
//!
//! Fail-closed: encrypted columns are never decrypted or scanned; formula columns are skipped.

use aegis_core::{Value, Workbook};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PiiKind {
    KoreanRrn,
    CreditCard,
    Email,
    PhoneNumber,
    ApiKey,
    BankAccount,
}

impl PiiKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PiiKind::KoreanRrn => "KoreanRrn",
            PiiKind::CreditCard => "CreditCard",
            PiiKind::Email => "Email",
            PiiKind::PhoneNumber => "PhoneNumber",
            PiiKind::ApiKey => "ApiKey",
            PiiKind::BankAccount => "BankAccount",
        }
    }

    pub fn name_ko(self) -> &'static str {
        match self {
            PiiKind::KoreanRrn => "주민등록번호",
            PiiKind::CreditCard => "신용카드 번호",
            PiiKind::Email => "이메일",
            PiiKind::PhoneNumber => "전화번호",
            PiiKind::ApiKey => "API 키",
            PiiKind::BankAccount => "계좌번호",
        }
    }

    fn high_risk(self) -> bool {
        matches!(self, PiiKind::KoreanRrn | PiiKind::CreditCard | PiiKind::ApiKey)
    }
}

#[derive(Clone, Debug)]
pub struct ScanOptions {
    /// A column is flagged when matched / non-empty >= threshold
    pub match_threshold: f64,
    pub min_matches: u64,
    pub max_rows_to_scan: u64,
    /// Leave a non-PII text header in row 1 out of the ratio
    pub skip_header_row: bool,
    /// RRNs, card numbers and API keys flag a column at the first hit, whatever the ratio
    pub always_flag_high_risk: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions { match_threshold: 0.30, min_matches: 1, max_rows_to_scan: 50_000, skip_header_row: true, always_flag_high_risk: true }
    }
}

#[derive(Clone, Debug)]
pub struct ColumnFinding {
    pub sheet: String,
    pub col: u32,
    pub col_name: String,
    pub dominant: PiiKind,
    pub counts: BTreeMap<PiiKind, u64>,
    pub scanned: u64,
    pub matched: u64,
    pub ratio: f64,
}

fn digit(c: u8) -> bool {
    c.is_ascii_digit()
}
fn alpha(c: u8) -> bool {
    c.is_ascii_alphabetic()
}
fn alnum(c: u8) -> bool {
    c.is_ascii_alphanumeric()
}
fn token_char(c: u8) -> bool {
    alnum(c) || c == b'_' || c == b'-' || c == b'.'
}
fn left_boundary(s: &[u8], i: usize) -> bool {
    i == 0 || !alnum(s[i - 1])
}
fn right_boundary(s: &[u8], i: usize) -> bool {
    i >= s.len() || !alnum(s[i])
}
fn dval(c: u8) -> u32 {
    (c - b'0') as u32
}

fn valid_mmdd(mm: u32, dd: u32) -> bool {
    const DAYS: [u32; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    (1..=12).contains(&mm) && dd >= 1 && dd <= DAYS[(mm - 1) as usize]
}

fn card_iin_and_length(d: &[u8]) -> bool {
    let n = d.len();
    if !(13..=19).contains(&n) {
        return false;
    }
    let p2 = dval(d[0]) * 10 + dval(d[1]);
    let p3 = p2 * 10 + dval(d[2]);
    let p4 = p3 * 10 + dval(d[3]);
    if d[0] == b'4' {
        return n == 13 || n == 16 || n == 19;
    }
    if (51..=55).contains(&p2) || (2221..=2720).contains(&p4) {
        return n == 16;
    }
    if p2 == 34 || p2 == 37 {
        return n == 15;
    }
    if p4 == 6011 || p2 == 65 || (644..=649).contains(&p3) {
        return n == 16 || n == 19;
    }
    if (3528..=3589).contains(&p4) {
        return (16..=19).contains(&n);
    }
    if (300..=305).contains(&p3) || p2 == 36 || p2 == 38 {
        return n == 14;
    }
    if p2 == 62 {
        return (16..=19).contains(&n);
    }
    false
}

/// Luhn checksum of 13..19 digits (all-same-digit numbers are rejected).
pub fn luhn_valid(d: &[u8]) -> bool {
    if !(13..=19).contains(&d.len()) || !d.iter().all(|c| digit(*c)) || d.iter().all(|c| *c == d[0]) {
        return false;
    }
    let mut sum = 0;
    for (i, c) in d.iter().rev().enumerate() {
        let mut v = dval(*c);
        if i % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum % 10 == 0
}

pub fn rrn_checksum_valid(d: &[u8]) -> bool {
    const W: [u32; 12] = [2, 3, 4, 5, 6, 7, 8, 9, 2, 3, 4, 5];
    if d.len() != 13 || !d.iter().all(|c| digit(*c)) {
        return false;
    }
    let sum: u32 = (0..12).map(|i| dval(d[i]) * W[i]).sum();
    (11 - sum % 11) % 10 == dval(d[12])
}

/// 법인등록번호 check digit (weights 1,2,1,2,...).
pub fn corporate_checksum_valid(d: &[u8]) -> bool {
    if d.len() != 13 || !d.iter().all(|c| digit(*c)) {
        return false;
    }
    let sum: u32 = (0..12).map(|i| dval(d[i]) * if i % 2 == 0 { 1 } else { 2 }).sum();
    (10 - sum % 10) % 10 == dval(d[12])
}

pub fn ean13_valid(d: &[u8]) -> bool {
    if d.len() != 13 || !d.iter().all(|c| digit(*c)) {
        return false;
    }
    let sum: u32 = (0..12).map(|i| dval(d[i]) * if i % 2 == 0 { 1 } else { 3 }).sum();
    (10 - sum % 10) % 10 == dval(d[12])
}

pub fn has_korean_rrn(text: &str) -> bool {
    let t = text.as_bytes();
    let n = t.len();
    if n < 13 {
        return false;
    }
    for i in 0..=n - 13 {
        if !digit(t[i]) || !left_boundary(t, i) || !t[i..i + 6].iter().all(|c| digit(*c)) {
            continue;
        }
        if !valid_mmdd(dval(t[i + 2]) * 10 + dval(t[i + 3]), dval(t[i + 4]) * 10 + dval(t[i + 5])) {
            continue;
        }
        // YYMMDD-GXXXXXX
        if i + 14 <= n && t[i + 6] == b'-' && (b'1'..=b'8').contains(&t[i + 7]) && t[i + 8..i + 14].iter().all(|c| digit(*c)) && right_boundary(t, i + 14) {
            let mut d = [0u8; 13];
            d[..6].copy_from_slice(&t[i..i + 6]);
            d[6..].copy_from_slice(&t[i + 7..i + 14]);
            // a corporate number has its own check digit and fails the RRN one
            if rrn_checksum_valid(&d) || !corporate_checksum_valid(&d) {
                return true;
            }
        }
        // YYMMDDGXXXXXX
        if (b'1'..=b'8').contains(&t[i + 6]) && t[i + 7..i + 13].iter().all(|c| digit(*c)) && right_boundary(t, i + 13) {
            let d = &t[i..i + 13];
            if rrn_checksum_valid(d) {
                return true;
            }
            // since October 2020 the last digits are random: a valid date is enough unless the
            // number is a product barcode or a corporate number
            if !ean13_valid(d) && !corporate_checksum_valid(d) {
                return true;
            }
        }
    }
    false
}

pub fn has_credit_card(text: &str) -> bool {
    let t = text.as_bytes();
    let n = t.len();
    if n < 13 {
        return false;
    }
    let mut i = 0;
    while i < n {
        if !digit(t[i]) || !left_boundary(t, i) || (i >= 2 && t[i - 1] == b'-' && alpha(t[i - 2])) {
            i += 1;
            continue;
        }
        let mut buf = Vec::with_capacity(20);
        let mut j = i;
        let mut prev_sep = false;
        while j < n && buf.len() < 20 {
            let c = t[j];
            if digit(c) {
                buf.push(c);
                prev_sep = false;
                j += 1;
            } else if (c == b'-' || c == b' ') && !prev_sep && j + 1 < n && digit(t[j + 1]) {
                prev_sep = true;
                j += 1;
            } else {
                break;
            }
        }
        if (13..=19).contains(&buf.len()) && right_boundary(t, j) && card_iin_and_length(&buf) && luhn_valid(&buf) {
            return true;
        }
        i = if j > i { j } else { i + 1 };
    }
    false
}

pub fn has_email(text: &str) -> bool {
    let t = text.as_bytes();
    let n = t.len();
    if n < 6 {
        return false;
    }
    let local = |c: u8| alnum(c) || matches!(c, b'.' | b'_' | b'%' | b'+' | b'-');
    let dom = |c: u8| alnum(c) || c == b'-' || c == b'.';
    for at in 1..n.saturating_sub(4) {
        if t[at] != b'@' {
            continue;
        }
        let mut l = at;
        while l > 0 && local(t[l - 1]) {
            l -= 1;
        }
        let ll = at - l;
        if ll == 0 || ll > 64 || t[l] == b'.' || t[at - 1] == b'.' || t[l..at].windows(2).any(|w| w == b"..") {
            continue;
        }
        let mut r = at + 1;
        while r < n && dom(t[r]) {
            r += 1;
        }
        let d = &t[at + 1..r];
        if d.len() < 4 || d.len() > 253 || matches!(d[0], b'.' | b'-') || matches!(d[d.len() - 1], b'.' | b'-') {
            continue;
        }
        let labels: Vec<&[u8]> = d.split(|c| *c == b'.').collect();
        if labels.len() < 2 || labels.iter().any(|l| l.is_empty() || l.len() > 63 || l[0] == b'-' || l[l.len() - 1] == b'-') {
            continue;
        }
        let tld = labels[labels.len() - 1];
        if (2..=24).contains(&tld.len()) && tld.iter().all(|c| alpha(*c)) {
            return true;
        }
    }
    false
}

fn is_iso_date(s: &[u8]) -> bool {
    s.len() == 10 && s.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { digit(*c) })
}

fn mobile_prefix(c: u8) -> bool {
    matches!(c, b'0' | b'1' | b'6' | b'7' | b'8' | b'9')
}

pub fn has_phone_number(text: &str) -> bool {
    let t = text.trim().as_bytes();
    let n = t.len();
    if n < 9 || is_iso_date(t) {
        return false;
    }
    let all_digits = t.iter().all(|c| digit(*c));
    if all_digits && t[0] == b'0' {
        // standalone landline / internet / safe numbers
        if t[1] == b'2' && (n == 9 || n == 10) {
            return true;
        }
        if (10..=11).contains(&n) && (b'3'..=b'6').contains(&t[1]) && (b'1'..=b'5').contains(&t[2]) {
            return true;
        }
        if n == 11 && t.starts_with(b"070") {
            return true;
        }
        if n == 12 && t.starts_with(b"050") && (b'2'..=b'8').contains(&t[3]) {
            return true;
        }
        // standalone mobile 01X + 7..8 digits
        if (n == 10 || n == 11) && t[1] == b'1' && mobile_prefix(t[2]) {
            return true;
        }
    }
    let read_digits = |pos: &mut usize, min: usize, max: usize| -> usize {
        let start = *pos;
        while *pos < n && digit(t[*pos]) {
            *pos += 1;
        }
        let c = *pos - start;
        if c >= min && c <= max {
            c
        } else {
            0
        }
    };
    for i in 0..n {
        // +CC-XX-XXXX-XXXX
        if t[i] == b'+' && (i == 0 || !alnum(t[i - 1])) {
            let mut p = i + 1;
            let cc = read_digits(&mut p, 1, 3);
            if cc == 0 || p >= n || (t[p] != b'-' && t[p] != b' ') {
                continue;
            }
            let mut total = cc;
            let mut groups = 0;
            while p < n && (t[p] == b'-' || t[p] == b' ') {
                p += 1;
                let g = read_digits(&mut p, 2, 4);
                if g == 0 {
                    groups = 0;
                    break;
                }
                total += g;
                groups += 1;
            }
            if groups >= 2 && (9..=15).contains(&total) && right_boundary(t, p) {
                return true;
            }
            continue;
        }
        // (02) 1234-5678
        if t[i] == b'(' && (i == 0 || !alnum(t[i - 1])) {
            let mut p = i + 1;
            if read_digits(&mut p, 2, 4) == 0 || p >= n || t[p] != b')' {
                continue;
            }
            p += 1;
            if p < n && (t[p] == b' ' || t[p] == b'-') {
                p += 1;
            }
            if read_digits(&mut p, 3, 4) == 0 || p >= n || (t[p] != b'-' && t[p] != b' ') {
                continue;
            }
            p += 1;
            if read_digits(&mut p, 4, 4) == 4 && right_boundary(t, p) {
                return true;
            }
            continue;
        }
        if digit(t[i]) && left_boundary(t, i) {
            // 050X-XXXX-XXXX and an unhyphenated mobile inside a sentence
            let mut p = i;
            let run = read_digits(&mut p, 1, 64);
            if run == 4 && t[i..].starts_with(b"050") && (b'2'..=b'8').contains(&t[i + 3]) && p < n && (t[p] == b'-' || t[p] == b' ') {
                let sep = t[p];
                let mut q = p + 1;
                if read_digits(&mut q, 4, 4) == 4 && q < n && t[q] == sep {
                    q += 1;
                    if read_digits(&mut q, 4, 4) == 4 && right_boundary(t, q) {
                        return true;
                    }
                }
            }
            if (run == 10 || run == 11) && t[i] == b'0' && t[i + 1] == b'1' && mobile_prefix(t[i + 2]) && right_boundary(t, p) {
                return true;
            }
            // XXX-XXXX-XXXX, 02-XXX-XXXX, 031-XXX-XXXX, 555-123-4567
            if i >= 2 && t[i - 1] == b'-' && alpha(t[i - 2]) {
                continue;
            }
            let mut p = i;
            let g1 = read_digits(&mut p, 2, 3);
            if g1 == 0 || p >= n {
                continue;
            }
            let sep = t[p];
            if sep != b'-' && sep != b' ' {
                continue;
            }
            let area = &t[i..i + g1];
            let kr = area == b"02"
                || (g1 == 3
                    && area[0] == b'0'
                    && ((area[1] == b'1' && mobile_prefix(area[2]))
                        || area == b"070"
                        || area == b"050"
                        || area == b"080"
                        || ((b'3'..=b'6').contains(&area[1]) && (b'1'..=b'5').contains(&area[2]))));
            let nanp = g1 == 3 && (b'2'..=b'9').contains(&area[0]) && sep == b'-';
            if !kr && !nanp {
                continue;
            }
            p += 1;
            let g2 = read_digits(&mut p, 3, 4);
            if g2 == 0 || p >= n || t[p] != sep || (nanp && !kr && g2 != 3) {
                continue;
            }
            p += 1;
            if read_digits(&mut p, 4, 4) == 4 && right_boundary(t, p) {
                return true;
            }
        }
    }
    false
}

fn mixed(s: &[u8]) -> bool {
    s.iter().any(|c| alpha(*c)) && s.iter().any(|c| digit(*c))
}

fn api_token(tok: &[u8]) -> bool {
    if tok.len() < 18 || !tok.iter().all(|c| token_char(*c)) {
        return false;
    }
    let pre = |p: &str, min_tail: usize| tok.len() >= p.len() + min_tail && tok.starts_with(p.as_bytes()) && mixed(&tok[p.len()..]);
    const P16: [&str; 15] = [
        "sk-ant-",
        "sk-proj-",
        "sk-live-",
        "sk-test-",
        "sk_live_",
        "sk_test_",
        "pk_live_",
        "rk_live_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "xoxs-",
        "github_pat_",
    ];
    for p in P16 {
        let min = if p == "github_pat_" { 18 } else { 16 };
        if pre(p, min) {
            return true;
        }
    }
    if pre("sk-", 20) || pre("hf_", 20) {
        return true;
    }
    for p in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        if pre(p, 18) {
            return true;
        }
    }
    if tok.len() == 20
        && (tok.starts_with(b"AKIA") || tok.starts_with(b"ASIA"))
        && tok[4..].iter().all(|c| c.is_ascii_uppercase() || digit(*c))
        && mixed(&tok[4..])
    {
        return true;
    }
    if tok.len() == 39 && tok.starts_with(b"AIza") && tok[4..].iter().all(|c| alnum(*c) || *c == b'_' || *c == b'-') && mixed(&tok[4..]) {
        return true;
    }
    if tok.len() >= 30 && tok.starts_with(b"SG.") {
        if let Some(d) = tok[3..].iter().position(|c| *c == b'.').map(|p| p + 3) {
            if d > 10 && tok.len() - d > 10 && mixed(&tok[3..]) {
                return true;
            }
        }
    }
    false
}

pub fn has_api_key(text: &str) -> bool {
    text.as_bytes().split(|c| !token_char(*c)).any(api_token)
}

/// Words that make a number next to them a bank account.
const ACCOUNT_WORDS: [&str; 10] = ["계좌", "은행", "예금주", "입금", "농협", "수협", "신협", "뱅크", "새마을금고", "account"];

/// Digit groups of Korean bank account numbers as banks print them. Dates, business numbers
/// (3-2-5), resident numbers (6-7) and phone numbers have other shapes.
const ACCOUNT_SHAPES: [&[usize]; 26] = [
    &[3, 3, 6],
    &[3, 2, 6],
    &[3, 2, 7],
    &[3, 6, 5],
    &[3, 6, 2, 3],
    &[6, 2, 6],
    &[6, 2, 5],
    &[4, 3, 6],
    &[4, 4, 3],
    &[4, 2, 7],
    &[4, 2, 6],
    &[3, 4, 4, 2],
    &[3, 4, 6],
    &[3, 6, 3],
    &[3, 7, 1, 3],
    &[4, 4, 4, 1],
    &[4, 4, 4, 2],
    &[3, 2, 5, 1],
    &[3, 3, 5, 1],
    &[3, 2, 6, 1],
    &[3, 3, 6, 1],
    &[3, 5, 3],
    &[3, 6, 2, 1],
    &[3, 2, 4, 3],
    &[3, 6, 6],
    &[2, 2, 6],
];

/// A bank account number: digits in groups a Korean bank uses, or 10 to 14 digits next to a word
/// such as 계좌 or 은행.
pub fn has_bank_account(text: &str) -> bool {
    let t = text.as_bytes();
    let named = || ACCOUNT_WORDS.iter().any(|w| if w.is_ascii() { text.to_ascii_lowercase().contains(w) } else { text.contains(w) });
    let mut i = 0;
    while i < t.len() {
        if !digit(t[i]) || !left_boundary(t, i) || (i >= 2 && t[i - 1] == b'-' && alnum(t[i - 2])) {
            i += 1;
            continue;
        }
        let mut groups: Vec<usize> = Vec::new();
        let mut p = i;
        loop {
            let from = p;
            while p < t.len() && digit(t[p]) {
                p += 1;
            }
            groups.push(p - from);
            if p + 1 < t.len() && t[p] == b'-' && digit(t[p + 1]) {
                p += 1;
            } else {
                break;
            }
        }
        if right_boundary(t, p) && t.get(p) != Some(&b'-') {
            let total: usize = groups.iter().sum();
            // a phone number has three groups too: 010-1234-5678, 02-123-4567
            if (ACCOUNT_SHAPES.contains(&groups.as_slice()) && !has_phone_number(&text[i..p])) || ((10..=14).contains(&total) && named()) {
                return true;
            }
        }
        i = p.max(i + 1);
    }
    false
}

/// The kind of PII in one cell text, if any (API keys and RRNs are checked first).
pub fn detect(text: &str) -> Option<PiiKind> {
    if text.is_empty() {
        None
    } else if has_api_key(text) {
        Some(PiiKind::ApiKey)
    } else if has_korean_rrn(text) {
        Some(PiiKind::KoreanRrn)
    } else if has_credit_card(text) {
        Some(PiiKind::CreditCard)
    } else if has_email(text) {
        Some(PiiKind::Email)
    } else if has_phone_number(text) {
        Some(PiiKind::PhoneNumber)
    } else if has_bank_account(text) {
        Some(PiiKind::BankAccount)
    } else {
        None
    }
}

/// Scans the plaintext, non-formula columns of a sheet.
pub fn scan_sheet(wb: &Workbook, sheet: &str, opts: &ScanOptions) -> Vec<ColumnFinding> {
    let Some(sh) = wb.sheet(sheet) else { return Vec::new() };
    // the titles may be the names of the columns: row 0 is a record then
    let header_row = opts.skip_header_row && !sh.names_are_titles();
    // col -> rows in order
    let mut by_col: BTreeMap<u32, Vec<(u64, &aegis_core::workbook::Cell)>> = BTreeMap::new();
    for (at, c) in sh.cells() {
        by_col.entry(at.col).or_default().push((at.row, c));
    }
    let mut out = Vec::new();
    for (col, cells) in by_col {
        if sh.is_encrypted(col) || cells.iter().any(|(_, c)| c.formula.is_some() || c.input.starts_with('=')) {
            continue;
        }
        let (mut scanned, mut matched) = (0u64, 0u64);
        let (mut row0, mut row0_hit) = (false, false);
        let mut counts: BTreeMap<PiiKind, u64> = BTreeMap::new();
        // a column titled 계좌번호 holds accounts even when they are written without hyphens
        let title = match cells.first() {
            Some((0, c)) if header_row => c.value.raw_string(),
            _ => sh.column(col).map(|c| c.name.clone()).unwrap_or_default(),
        };
        let accounts = title.contains("계좌") && !title.bytes().any(digit);
        for (row, c) in cells {
            if scanned >= opts.max_rows_to_scan {
                break;
            }
            if matches!(c.value, Value::Empty | Value::Error(_) | Value::Bool(_) | Value::Date(_)) {
                continue;
            }
            let text = c.value.raw_string();
            if text.trim().is_empty() {
                continue;
            }
            scanned += 1;
            let bare = || accounts && (10..=14).contains(&text.trim().len()) && text.trim().bytes().all(digit);
            let hit = detect(&text).or_else(|| bare().then_some(PiiKind::BankAccount));
            if row == 0 {
                row0 = true;
                row0_hit = hit.is_some();
            }
            if let Some(k) = hit {
                matched += 1;
                *counts.entry(k).or_default() += 1;
            }
        }
        if matched < opts.min_matches || scanned == 0 {
            continue;
        }
        let high = opts.always_flag_high_risk && counts.keys().any(|k| k.high_risk());
        let denom = if header_row && row0 && !row0_hit && scanned >= 2 { scanned - 1 } else { scanned };
        let ratio = matched as f64 / denom as f64;
        if ratio + 1e-12 < opts.match_threshold && !high {
            continue;
        }
        let dominant = counts.iter().fold((PiiKind::Email, 0), |best, (k, n)| if *n > best.1 { (*k, *n) } else { best }).0;
        out.push(ColumnFinding {
            sheet: sh.name.clone(),
            col,
            col_name: sh.column(col).map_or_else(|| aegis_core::value::col_name(col), |c| c.name.clone()),
            dominant,
            counts,
            scanned: denom,
            matched,
            ratio,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_detection() {
        assert_eq!(detect("900101-1234568"), Some(PiiKind::KoreanRrn));
        assert_eq!(detect("주민번호 9001011234568 입니다"), Some(PiiKind::KoreanRrn));
        assert_eq!(detect("8801234567893"), None, "EAN-13 barcode");
        assert_eq!(detect("4111 1111 1111 1111"), Some(PiiKind::CreditCard));
        assert_eq!(detect("4111 1111 1111 1112"), None, "bad Luhn");
        assert_eq!(detect("ORD-4111-1111-1111-1111"), None);
        assert_eq!(detect("kim.cs+tag@example.co.kr"), Some(PiiKind::Email));
        assert_eq!(detect("a@b.c"), None);
        assert_eq!(detect("010-1234-5678"), Some(PiiKind::PhoneNumber));
        assert_eq!(detect("01012345678"), Some(PiiKind::PhoneNumber));
        assert_eq!(detect("(02) 123-4567"), Some(PiiKind::PhoneNumber));
        assert_eq!(detect("+82-10-1234-5678"), Some(PiiKind::PhoneNumber));
        assert_eq!(detect("2026-12-09"), None);
        assert_eq!(detect("key ghp_aB3dE5gH7jK9mN1pQ3sT5"), Some(PiiKind::ApiKey));
        assert_eq!(detect("AKIAIOSFODNN7EXAMPLE"), Some(PiiKind::ApiKey));
        assert_eq!(detect("just some text 12345"), None);
        for account in ["110-123-456789", "국민 123456-04-123456", "3333-01-1234567", "1002-123-456789", "신한은행 110123456789", "입금계좌: 301-1234-5678-91"]
        {
            assert_eq!(detect(account), Some(PiiKind::BankAccount), "{account}");
        }
        // a business number, dates, an order number, an item code and a plain amount
        for other in ["123-45-67890", "2026-12-24", "20261224-000123", "ORD-110-123-456789", "110-123-456789-A", "1234567890123", "1-2-3", "12-34-56"] {
            assert_eq!(detect(other), None, "{other}");
        }
    }

    #[test]
    fn column_scan() {
        let mut wb = Workbook::new();
        for (i, t) in ["Email", "a1@corp.com", "b2@corp.com", "nobody"].iter().enumerate() {
            wb.set("Sheet1", aegis_core::CellCoord::new(i as u64, 0), t).unwrap();
        }
        wb.set_a1("Sheet1", "B1", "note").unwrap();
        wb.set_a1("Sheet1", "B5", "card 4111111111111111").unwrap();
        for r in 2..=4 {
            wb.set_a1("Sheet1", &format!("B{r}"), "ok").unwrap();
        }
        let f = scan_sheet(&wb, "Sheet1", &ScanOptions::default());
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].dominant, PiiKind::Email);
        assert!((f[0].ratio - 2.0 / 3.0).abs() < 1e-9);
        assert_eq!(f[1].dominant, PiiKind::CreditCard, "one card number is enough");
    }

    #[test]
    fn a_title_says_that_plain_digits_are_accounts() {
        let mut wb = Workbook::new();
        for (i, t) in ["계좌번호", "110123456789", "110123456790", "3333011234567"].iter().enumerate() {
            wb.set("Sheet1", aegis_core::CellCoord::new(i as u64, 0), t).unwrap();
        }
        for (i, t) in ["금액", "110123456789", "110123456790"].iter().enumerate() {
            wb.set("Sheet1", aegis_core::CellCoord::new(i as u64, 1), t).unwrap();
        }
        let f = scan_sheet(&wb, "Sheet1", &ScanOptions::default());
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].col, f[0].dominant, f[0].matched), (0, PiiKind::BankAccount, 3));
    }

    #[test]
    fn titles_in_the_column_names_leave_the_first_row_a_record() {
        let mut wb = Workbook::new();
        for (i, t) in ["nobody", "a1@corp.com", "b2@corp.com", "c3@corp.com"].iter().enumerate() {
            wb.set("Sheet1", aegis_core::CellCoord::new(i as u64, 0), t).unwrap();
        }
        assert_eq!(scan_sheet(&wb, "Sheet1", &ScanOptions::default())[0].scanned, 3);
        wb.sheet_mut("Sheet1").unwrap().column_mut(0).name = "메일".into();
        assert_eq!(scan_sheet(&wb, "Sheet1", &ScanOptions::default())[0].scanned, 4);
    }
}
