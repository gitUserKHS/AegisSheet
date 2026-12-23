//! Passphrase-protected keys and per-column cell encryption, compatible with the C++ AegisSheet
//! `.aegis` files.
//!
//! - Key: PBKDF2-HMAC-SHA256 (16-byte random salt, 600,000 iterations by default) -> 32 bytes.
//! - Verifier: AES-256-GCM of `AEGIS_KEY_OK` with AAD `verifier:<key id>`, so a wrong passphrase
//!   is rejected before any cell is touched.
//! - Cells: AES-256-GCM, fresh 12-byte nonce per encryption, AAD `AEGIS-AAD-v2|<enc_uid>|<key id>`
//!   (legacy files: `<sheet>:<column name>:<row>`, upgraded to v2 when unlocked).
//!
//! Locked cells show `****`; their ciphertext is written back unchanged on save. The title of a
//! column can stay readable (`ColumnSchema::title_cell`).

use crate::sys;
use aegis_core::value::{input_text, parse_typed, StrongType};
use aegis_core::{CellCoord, EncryptedBlob, Value, Workbook};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const DEFAULT_KDF_ITERATIONS: u32 = 600_000;
pub const MIN_KDF_ITERATIONS: u32 = 50_000;
pub const MAX_KDF_ITERATIONS: u32 = 10_000_000;
const VERIFIER_TEXT: &[u8] = b"AEGIS_KEY_OK";

/// A 256-bit key that is wiped when dropped.
pub struct Key([u8; 32]);

impl Drop for Key {
    fn drop(&mut self) {
        sys::secure_zero(&mut self.0);
    }
}

/// Salt, PBKDF2 cost and verifier of one key (stored in the file; the key itself never is).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyMetadata {
    pub salt: Vec<u8>,
    pub iterations: u32,
    pub verifier: EncryptedBlob,
}

/// AES-256-GCM with a fresh random nonce.
pub fn encrypt(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> Result<EncryptedBlob, String> {
    let mut nonce = [0u8; 12];
    if !sys::random_bytes(&mut nonce) {
        return Err("secure random generator unavailable".into());
    }
    let (ct, tag) = sys::aes256_gcm_encrypt(key, &nonce, plain, aad).ok_or("AES-256-GCM encryption failed (no OS crypto library?)")?;
    Ok(EncryptedBlob { nonce: nonce.to_vec(), ct, tag: tag.to_vec() })
}

/// AES-256-GCM decryption; None when the tag (key, AAD or data) does not verify.
pub fn decrypt(key: &[u8; 32], blob: &EncryptedBlob, aad: &[u8]) -> Option<Vec<u8>> {
    let nonce: [u8; 12] = blob.nonce.as_slice().try_into().ok()?;
    let tag: [u8; 16] = blob.tag.as_slice().try_into().ok()?;
    sys::aes256_gcm_decrypt(key, &nonce, &blob.ct, &tag, aad)
}

/// PBKDF2-HMAC-SHA256 to a 32-byte key.
pub fn derive_key(pass: &str, salt: &[u8], iterations: u32) -> Option<Key> {
    let mut k = [0u8; 32];
    sys::pbkdf2_sha256(pass.as_bytes(), salt, iterations, &mut k).then_some(Key(k))
}

/// 32 random hex digits: a new column encryption identity.
pub fn new_column_uid() -> Result<String, String> {
    let mut b = [0u8; 16];
    if !sys::random_bytes(&mut b) {
        return Err("secure random generator unavailable".into());
    }
    Ok(crate::to_hex(&b))
}

/// Legacy (v1) cell AAD.
pub fn legacy_aad(sheet: &str, column: &str, row: u64) -> String {
    format!("{sheet}:{column}:{row}")
}

/// AAD of a cell in an encrypted column.
pub fn cell_aad(enc_uid: &str, key_id: &str, sheet: &str, column: &str, row: u64) -> String {
    if enc_uid.is_empty() {
        legacy_aad(sheet, column, row)
    } else {
        format!("AEGIS-AAD-v2|{enc_uid}|{key_id}")
    }
}

/// What is encrypted for a cell: its text, with the leading `'` that keeps a number or a date
/// typed as text from coming back as a number (versions since 1.x read it that way).
pub fn sealed_text(v: &Value, ty: StrongType) -> String {
    match v {
        Value::Text(_) if matches!(ty, StrongType::Any | StrongType::String) => input_text(v),
        v => v.storage_string(),
    }
}

/// Shows `****` in the cells whose column is encrypted with a key that `of` picks, and in the
/// results of formulas that read encrypted columns until they are calculated again.
fn hide(wb: &mut Workbook, of: &dyn Fn(&str) -> bool) {
    wb.hide_secret_results();
    for sheet in wb.sheets_mut() {
        let hidden: Vec<CellCoord> =
            sheet.blobs().filter(|(at, _)| sheet.column(at.col).is_some_and(|c| c.encrypted && of(&c.key_id))).map(|(at, _)| *at).collect();
        for at in hidden {
            // a title that was typed over is a value like the others
            if sheet.is_encrypted_cell(at) && sheet.column(at.col).and_then(|c| c.title_cell()).is_some_and(|(row, _)| row == at.row) {
                sheet.column_mut(at.col).set_title_cell(None);
            }
            sheet.put_locked(at);
        }
    }
}

/// Which cell of a column stays readable when the column is encrypted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleRow {
    /// The topmost cell, only when it clearly is a title (`Sheet::sure_title_row`)
    Auto,
    None,
    /// The cell in this row (0-based)
    At(u64),
}

/// What `encrypt_column_titled` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Encrypted {
    /// values encrypted (without the title)
    pub cells: usize,
    /// row and text of the title that stays readable
    pub title: Option<(u64, String)>,
}

#[derive(Default)]
pub struct KeyStore {
    keys: BTreeMap<String, Key>,
    meta: BTreeMap<String, KeyMetadata>,
}

impl KeyStore {
    pub fn new() -> KeyStore {
        KeyStore::default()
    }

    /// Creates a key from a passphrase (new salt and verifier) and leaves it unlocked.
    pub fn create_key(&mut self, key_id: &str, pass: &str, iterations: u32) -> Result<(), String> {
        if key_id.trim().is_empty() {
            return Err("key id is empty".into());
        }
        if pass.chars().count() < 8 {
            return Err("passphrase must have at least 8 characters".into());
        }
        if !(MIN_KDF_ITERATIONS..=MAX_KDF_ITERATIONS).contains(&iterations) {
            return Err(format!("PBKDF2 iterations must be {MIN_KDF_ITERATIONS}..{MAX_KDF_ITERATIONS}"));
        }
        let mut salt = vec![0u8; 16];
        if !sys::random_bytes(&mut salt) {
            return Err("secure random generator unavailable".into());
        }
        let key = derive_key(pass, &salt, iterations).ok_or("PBKDF2 failed (no OS crypto library?)")?;
        let verifier = encrypt(&key.0, VERIFIER_TEXT, format!("verifier:{key_id}").as_bytes())?;
        self.meta.insert(key_id.to_string(), KeyMetadata { salt, iterations, verifier });
        self.keys.insert(key_id.to_string(), key);
        Ok(())
    }

    /// Unlocks a key whose metadata is known; a wrong passphrase is rejected by the verifier.
    pub fn unlock(&mut self, key_id: &str, pass: &str) -> Result<(), String> {
        let m = self.meta.get(key_id).ok_or_else(|| format!("unknown key '{key_id}'"))?;
        if !(MIN_KDF_ITERATIONS..=MAX_KDF_ITERATIONS).contains(&m.iterations) {
            return Err(format!("key '{key_id}' has an invalid PBKDF2 iteration count"));
        }
        let key = derive_key(pass, &m.salt, m.iterations).ok_or("PBKDF2 failed (no OS crypto library?)")?;
        let mut check = decrypt(&key.0, &m.verifier, format!("verifier:{key_id}").as_bytes()).ok_or("wrong passphrase")?;
        let ok = check == VERIFIER_TEXT;
        sys::secure_zero(&mut check);
        if !ok {
            return Err("wrong passphrase".into());
        }
        self.keys.insert(key_id.to_string(), key);
        Ok(())
    }

    pub fn is_unlocked(&self, key_id: &str) -> bool {
        self.keys.contains_key(key_id)
    }

    pub fn metadata(&self) -> &BTreeMap<String, KeyMetadata> {
        &self.meta
    }

    pub fn set_metadata(&mut self, key_id: &str, meta: KeyMetadata) {
        self.meta.insert(key_id.to_string(), meta);
    }

    /// Runs `f` with an unlocked key (the key bytes never leave the store).
    pub fn with_key<R>(&self, key_id: &str, f: impl FnOnce(&[u8; 32]) -> R) -> Result<R, String> {
        self.key(key_id).map(f)
    }

    fn key(&self, key_id: &str) -> Result<&[u8; 32], String> {
        self.keys.get(key_id).map(|k| &k.0).ok_or_else(|| format!("key '{key_id}' is locked"))
    }

    /// Decrypts every encrypted cell whose key is unlocked into its plaintext value and marks those
    /// columns editable. Legacy (v1) columns get a v2 identity; their cells are encrypted again on
    /// the next save. Returns the number of cells revealed.
    pub fn reveal(&self, wb: &mut Workbook) -> Result<usize, String> {
        let mut revealed = 0;
        let mut failed = 0;
        for key_id in self.keys.keys() {
            wb.set_key_unlocked(key_id, true);
        }
        for sheet in wb.sheets_mut() {
            let sheet_name = sheet.name.clone();
            for ci in 0..sheet.columns.len() {
                let cs = sheet.columns[ci].clone();
                if !cs.encrypted {
                    continue;
                }
                let Ok(key) = self.key(&cs.key_id) else { continue };
                let cells: Vec<(CellCoord, EncryptedBlob)> = sheet.blobs().filter(|(at, _)| at.col == ci as u32).map(|(a, b)| (*a, b.clone())).collect();
                let legacy = cs.enc_uid.is_empty();
                for (at, blob) in cells {
                    let aad = cell_aad(&cs.enc_uid, &cs.key_id, &sheet_name, &cs.name, at.row);
                    let Some(mut plain) = decrypt(key, &blob, aad.as_bytes()) else {
                        failed += 1;
                        continue;
                    };
                    let text = String::from_utf8_lossy(&plain).into_owned();
                    sys::secure_zero(&mut plain);
                    let value = parse_typed(&text, cs.ty, cs.unit.as_ref()).unwrap_or_else(|_| Value::text(text.clone()));
                    sheet.put_value(at, text, value);
                    if legacy {
                        sheet.set_blob(at, None);
                    }
                    revealed += 1;
                }
                if legacy {
                    sheet.columns[ci].enc_uid = new_column_uid()?;
                }
            }
        }
        if failed > 0 {
            return Err(format!("{failed} encrypted cell(s) failed authentication and stay locked"));
        }
        Ok(revealed)
    }

    /// Encrypts every plaintext cell of an unlocked encrypted column that has no ciphertext yet.
    pub fn seal(&self, wb: &mut Workbook) -> Result<usize, String> {
        let mut sealed = 0;
        for sheet in wb.sheets_mut() {
            let sheet_name = sheet.name.clone();
            for ci in 0..sheet.columns.len() {
                if !sheet.columns[ci].encrypted {
                    continue;
                }
                let pending: Vec<CellCoord> = sheet.cells().filter(|(at, _)| at.col == ci as u32 && sheet.blob(**at).is_none()).map(|(at, _)| *at).collect();
                if pending.is_empty() {
                    continue;
                }
                let key = self.key(&sheet.columns[ci].key_id)?;
                if sheet.columns[ci].enc_uid.is_empty() {
                    sheet.columns[ci].enc_uid = new_column_uid()?;
                }
                let cs = sheet.columns[ci].clone();
                for at in pending {
                    let Some(cell) = sheet.cell(at) else { continue };
                    if cell.formula.is_some() || cell.input.starts_with('=') {
                        return Err(format!("{}!{}: formulas cannot be stored in encrypted column '{}'", sheet_name, at.to_a1(), cs.name));
                    }
                    let plain = sealed_text(&cell.value, cs.ty);
                    let aad = cell_aad(&cs.enc_uid, &cs.key_id, &sheet_name, &cs.name, at.row);
                    let blob = encrypt(key, plain.as_bytes(), aad.as_bytes())?;
                    sheet.set_blob(at, Some(blob));
                    sealed += 1;
                }
            }
        }
        Ok(sealed)
    }

    /// Encrypts pending cells, hides every cell of the key's columns and forgets the key.
    pub fn lock(&mut self, wb: &mut Workbook, key_id: &str) -> Result<(), String> {
        if self.is_unlocked(key_id) {
            self.seal(wb)?;
        }
        hide(wb, &|id| id == key_id);
        wb.set_key_unlocked(key_id, false);
        self.keys.remove(key_id);
        Ok(())
    }

    /// The workbook as someone without the passphrase sees it, results of formulas included: what
    /// an AI agent gets. `reveal` turns it back.
    pub fn locked_copy(&self, wb: &Workbook) -> Result<Workbook, String> {
        let mut copy = wb.clone();
        if self.keys.is_empty() {
            return Ok(copy);
        }
        self.seal(&mut copy)?;
        hide(&mut copy, &|_| true);
        for key_id in self.keys.keys() {
            copy.set_key_unlocked(key_id, false);
        }
        copy.recalc();
        Ok(copy)
    }

    /// `encrypt_column_titled` with a clear title kept readable; returns the number of values.
    pub fn encrypt_column(&self, wb: &mut Workbook, sheet: &str, col: u32, key_id: &str) -> Result<usize, String> {
        self.encrypt_column_titled(wb, sheet, col, key_id, TitleRow::Auto).map(|e| e.cells)
    }

    /// Turns a plaintext column into an encrypted one (the key must be unlocked). Its title can stay
    /// readable, so that people and queries still find the column.
    pub fn encrypt_column_titled(&self, wb: &mut Workbook, sheet: &str, col: u32, key_id: &str, title: TitleRow) -> Result<Encrypted, String> {
        self.key(key_id)?;
        let sh = wb.sheet_mut(sheet).ok_or_else(|| format!("no sheet '{sheet}'"))?;
        if sh.is_encrypted(col) {
            return Err("column is already encrypted".into());
        }
        if sh.cells().any(|(at, c)| at.col == col && (c.formula.is_some() || c.input.starts_with('='))) {
            return Err("columns with formulas cannot be encrypted".into());
        }
        let title = match title {
            TitleRow::None => None,
            TitleRow::Auto => sh.sure_title_row(col),
            TitleRow::At(row) => Some(row),
        };
        let title = match title {
            Some(row) => match sh.value(CellCoord::new(row, col)) {
                Value::Text(t) if !t.trim().is_empty() => Some((row, t.to_string())),
                _ => return Err(format!("{} has no title text", CellCoord::new(row, col).to_a1())),
            },
            None => None,
        };
        let uid = new_column_uid()?;
        let name = sh.name.clone();
        let cs = sh.column_mut(col);
        cs.set_title_cell(title.as_ref().map(|(row, text)| (*row, text.as_str())));
        cs.encrypted = true;
        cs.key_id = key_id.to_string();
        cs.enc_uid = uid;
        let schema = cs.clone();
        wb.set_key_unlocked(key_id, true);
        self.seal(wb)?;
        let cells = wb.sheet(&name).map_or(0, |s| s.blobs().filter(|(at, _)| at.col == col).count()) - usize::from(title.is_some());
        // history and scenario snapshots must not keep the plaintext either; the snapshots are
        // encrypted first, because `redact_column` clears whatever is still readable
        let key = self.key(key_id)?;
        let aad = cell_aad(&schema.enc_uid, &schema.key_id, &name, &schema.name, 0);
        // a value the branches share keeps one ciphertext, or a merge would see every cell changed
        let mut known: HashMap<(u64, String), EncryptedBlob> = HashMap::new();
        if let Some(sh) = wb.sheet(&name) {
            for (at, cell) in sh.cells().filter(|(at, _)| at.col == col) {
                if let Some(b) = sh.blob(*at) {
                    known.insert((at.row, sealed_text(&cell.value, schema.ty)), b.clone());
                }
            }
        }
        wb.history.encrypt_scenario_column(&name, col, &schema, &mut |row, text| {
            let slot = (row, text.to_string());
            if !known.contains_key(&slot) {
                known.insert(slot.clone(), encrypt(key, text.as_bytes(), aad.as_bytes()).ok()?);
            }
            known.get(&slot).cloned()
        });
        // an imported chart has copies of the cells that name its series
        let mut hidden: HashSet<String> = wb.history.redact_column(&name, col).into_iter().map(|t| t.trim().to_string()).collect();
        hidden.extend(known.keys().map(|(_, text)| text.strip_prefix('\'').unwrap_or(text).trim().to_string()));
        if let Some(sh) = wb.sheet(&name) {
            hidden.extend(sh.cells().filter(|(at, _)| at.col == col).map(|(_, cell)| cell.value.display().trim().to_string()));
        }
        if let Some((_, text)) = &title {
            hidden.remove(text.trim());
        }
        let sheets: Vec<String> = wb.sheets().iter().map(|s| s.name.clone()).collect();
        for sheet in sheets {
            let Some(sh) = wb.sheet_mut(&sheet) else { continue };
            for ch in &mut sh.look.charts {
                ch.series_names.iter_mut().filter(|s| hidden.contains(s.trim())).for_each(String::clear);
                if ch.series_names.iter().all(String::is_empty) {
                    ch.series_names.clear();
                }
            }
        }
        Ok(Encrypted { cells, title })
    }

    /// Turns an encrypted column back into plaintext (the key must be unlocked).
    pub fn decrypt_column(&self, wb: &mut Workbook, sheet: &str, col: u32) -> Result<(), String> {
        let key_id = wb.sheet(sheet).and_then(|s| s.column(col)).filter(|c| c.encrypted).map(|c| c.key_id.clone()).ok_or("column is not encrypted")?;
        self.key(&key_id)?;
        self.reveal(wb)?;
        let schema = wb.sheet(sheet).and_then(|s| s.column(col)).cloned().ok_or("column is not encrypted")?;
        let name = wb.sheet(sheet).map(|s| s.name.clone()).unwrap_or_default();
        let key = self.key(&key_id)?;
        wb.history.decrypt_scenario_column(&name, col, &schema, &mut |row, blob| {
            let aad = cell_aad(&schema.enc_uid, &schema.key_id, &name, &schema.name, row);
            decrypt(key, blob, aad.as_bytes()).map(|mut p| {
                let t = String::from_utf8_lossy(&p).into_owned();
                sys::secure_zero(&mut p);
                t
            })
        });
        let sh = wb.sheet_mut(sheet).ok_or_else(|| format!("no sheet '{sheet}'"))?;
        let blobs: Vec<CellCoord> = sh.blobs().filter(|(at, _)| at.col == col).map(|(a, _)| *a).collect();
        for at in blobs {
            sh.set_blob(at, None);
        }
        let cs = sh.column_mut(col);
        cs.encrypted = false;
        cs.key_id.clear();
        cs.enc_uid.clear();
        cs.set_title_cell(None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::LOCKED_TEXT;

    fn hex(s: &str) -> Vec<u8> {
        crate::from_hex(s).unwrap()
    }

    #[test]
    fn aes_gcm_matches_nist_vectors() {
        if !sys::available() {
            return;
        }
        // NIST GCM test case 16 (AES-256, 60-byte plaintext, 20-byte AAD)
        let key: [u8; 32] = hex("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308").try_into().unwrap();
        let nonce: [u8; 12] = hex("cafebabefacedbaddecaf888").try_into().unwrap();
        let pt = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
        let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let (ct, tag) = sys::aes256_gcm_encrypt(&key, &nonce, &pt, &aad).unwrap();
        assert_eq!(
            crate::to_hex(&ct),
            "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662"
        );
        assert_eq!(crate::to_hex(&tag), "76fc6ece0f4e1768cddf8853bb2d551b");
        assert_eq!(sys::aes256_gcm_decrypt(&key, &nonce, &ct, &tag, &aad).unwrap(), pt);
        let mut bad = tag;
        bad[0] ^= 1;
        assert!(sys::aes256_gcm_decrypt(&key, &nonce, &ct, &bad, &aad).is_none());
    }

    #[test]
    fn pbkdf2_matches_rfc7914_vector() {
        if !sys::available() {
            return;
        }
        // RFC 7914 section 11: PBKDF2-HMAC-SHA256("passwd", "salt", 1) first 32 bytes
        let mut out = [0u8; 32];
        assert!(sys::pbkdf2_sha256(b"passwd", b"salt", 1, &mut out));
        assert_eq!(crate::to_hex(&out), "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc");
    }

    #[test]
    fn create_unlock_and_cell_round_trip() {
        if !sys::available() {
            return;
        }
        let mut ks = KeyStore::new();
        ks.create_key("hr", "correct horse", MIN_KDF_ITERATIONS).unwrap();
        let meta = ks.metadata()["hr"].clone();
        let mut other = KeyStore::new();
        other.set_metadata("hr", meta);
        assert_eq!(other.unlock("hr", "wrong pass!").unwrap_err(), "wrong passphrase");
        other.unlock("hr", "correct horse").unwrap();

        let mut wb = Workbook::new();
        wb.set_a1("Sheet1", "A1", "900101-1234567").unwrap();
        wb.set_a1("Sheet1", "A2", "42").unwrap();
        wb.set_a1("Sheet1", "B1", "=A2*2").unwrap();
        assert!(ks.encrypt_column(&mut wb, "Sheet1", 1, "hr").is_err(), "formula column");
        assert_eq!(ks.encrypt_column(&mut wb, "Sheet1", 0, "hr").unwrap(), 2);
        ks.lock(&mut wb, "hr").unwrap();
        wb.recalc();
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), LOCKED_TEXT);
        assert!(wb.set_a1("Sheet1", "A3", "x").is_err(), "locked column refuses edits");
        // reveal with the second store (same passphrase)
        assert_eq!(other.reveal(&mut wb).unwrap(), 2);
        wb.recalc();
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), "900101-1234567");
        assert_eq!(wb.value_a1("Sheet1", "B1").display(), "84");
        wb.set_a1("Sheet1", "A3", "new").unwrap();
        assert_eq!(other.seal(&mut wb).unwrap(), 1);
        other.decrypt_column(&mut wb, "Sheet1", 0).unwrap();
        assert!(!wb.sheet("Sheet1").unwrap().is_encrypted(0));
        assert_eq!(wb.sheet("Sheet1").unwrap().blobs().count(), 0);
    }

    fn payroll() -> Workbook {
        let mut wb = Workbook::new();
        let rows = [
            ["사번", "성명", "주민등록번호", "기본급"],
            ["EMP-001", "김도현", "900101-1234567", "3200000"],
            ["EMP-002", "이서연", "920202-2345678", "3100000"],
            ["EMP-003", "박민재", "'9303031", "2900000"],
        ];
        for (r, row) in rows.iter().enumerate() {
            for (c, t) in row.iter().enumerate() {
                wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
            }
        }
        wb.recalc();
        wb
    }

    #[test]
    fn a_clear_title_stays_readable_and_a_doubtful_one_does_not() {
        if !sys::available() {
            return;
        }
        let mut ks = KeyStore::new();
        ks.create_key("hr", "correct horse", MIN_KDF_ITERATIONS).unwrap();
        let mut wb = payroll();
        let done = ks.encrypt_column_titled(&mut wb, "Sheet1", 2, "hr", TitleRow::Auto).unwrap();
        assert_eq!((done.cells, done.title), (3, Some((0, "주민등록번호".to_string()))));
        // names: nothing tells the title from a first record, unless a person says so
        assert_eq!(wb.sheet("Sheet1").unwrap().sure_title_row(1), None);
        assert_eq!(ks.encrypt_column(&mut wb, "Sheet1", 1, "hr").unwrap(), 4);
        ks.lock(&mut wb, "hr").unwrap();
        assert_eq!(wb.value_a1("Sheet1", "C1").display(), "주민등록번호");
        assert_eq!(wb.value_a1("Sheet1", "C2").display(), LOCKED_TEXT);
        assert_eq!(wb.value_a1("Sheet1", "B1").display(), LOCKED_TEXT);
        // the title moves with its row
        wb.insert_rows("Sheet1", 0, 2).unwrap();
        let sh = wb.sheet("Sheet1").unwrap();
        assert_eq!(sh.readable_title(2), Some((2, "주민등록번호".into())));
        assert!(sh.is_encrypted_cell(CellCoord::new(3, 2)) && !sh.is_encrypted_cell(CellCoord::new(2, 2)));
        wb.delete_rows("Sheet1", 0, 2).unwrap();
        ks.unlock("hr", "correct horse").unwrap();
        ks.reveal(&mut wb).unwrap();
        // text that looks like a number is still text
        assert_eq!(wb.value_a1("Sheet1", "C4"), Value::text("9303031"));
        // a value typed or sorted over the title is hidden like the others
        wb.set_a1("Sheet1", "C1", "880808-1000000").unwrap();
        assert!(wb.sheet("Sheet1").unwrap().is_encrypted_cell(CellCoord::new(0, 2)));
        ks.lock(&mut wb, "hr").unwrap();
        assert_eq!(wb.value_a1("Sheet1", "C1").display(), LOCKED_TEXT);

        let mut wb = payroll();
        ks.create_key("k2", "correct horse", MIN_KDF_ITERATIONS).unwrap();
        assert!(ks.encrypt_column_titled(&mut wb, "Sheet1", 1, "k2", TitleRow::At(9)).is_err());
        assert!(!wb.sheet("Sheet1").unwrap().is_encrypted(1));
        assert_eq!(ks.encrypt_column_titled(&mut wb, "Sheet1", 1, "k2", TitleRow::At(0)).unwrap().cells, 3);
        assert_eq!(ks.encrypt_column_titled(&mut wb, "Sheet1", 2, "k2", TitleRow::None).unwrap(), Encrypted { cells: 4, title: None });
        ks.lock(&mut wb, "k2").unwrap();
        assert_eq!(wb.value_a1("Sheet1", "B1").display(), "성명");
        assert_eq!(wb.value_a1("Sheet1", "C1").display(), LOCKED_TEXT);
    }

    #[test]
    fn encrypting_clears_the_copies_of_values_in_charts() {
        use aegis_core::present::{Area, Chart, ChartKind};
        if !sys::available() {
            return;
        }
        let at = |s: &str| CellCoord::from_a1(s).unwrap();
        let mut ks = KeyStore::new();
        ks.create_key("hr", "correct horse", MIN_KDF_ITERATIONS).unwrap();
        let mut wb = payroll();
        wb.add_sheet("요약").unwrap();
        wb.create_scenario("plan", "").unwrap();
        wb.checkout_scenario("plan").unwrap();
        wb.set_a1("Sheet1", "B4", "최가은").unwrap();
        wb.checkout_scenario("main").unwrap();
        let mut ch = Chart::new(ChartKind::Column, Area::new(at("D2"), at("D4")), at("F1"));
        ch.sheet = "Sheet1".into();
        // a value, a name a person typed, the readable title and a value of another scenario
        ch.series_names = ["김도현", "올해", "성명", "최가은"].map(String::from).to_vec();
        wb.sheet_mut("요약").unwrap().look.charts.push(ch.clone());
        ch.series_names = vec!["이서연".into()];
        wb.sheet_mut("Sheet1").unwrap().look.charts.push(ch);
        ks.encrypt_column_titled(&mut wb, "Sheet1", 1, "hr", TitleRow::At(0)).unwrap();
        assert_eq!(wb.sheet("요약").unwrap().look.charts[0].series_names, ["", "올해", "성명", ""]);
        assert!(wb.sheet("Sheet1").unwrap().look.charts[0].series_names.is_empty());
    }

    #[test]
    fn encrypting_keeps_the_values_of_saved_scenarios() {
        if !sys::available() {
            return;
        }
        let mut ks = KeyStore::new();
        ks.create_key("hr", "correct horse", MIN_KDF_ITERATIONS).unwrap();
        let mut wb = payroll();
        wb.create_scenario("plan", "").unwrap();
        wb.checkout_scenario("plan").unwrap();
        wb.set_a1("Sheet1", "C2", "'19990909").unwrap();
        wb.checkout_scenario("main").unwrap();
        ks.encrypt_column(&mut wb, "Sheet1", 2, "hr").unwrap();
        // only the edited cell differs between the branches
        let changed: Vec<String> = wb.diff_scenarios("main", "plan").entries.iter().map(|e| e.at.to_a1()).collect();
        assert_eq!(changed, ["C2"]);
        wb.checkout_scenario("plan").unwrap();
        assert_eq!(wb.value_a1("Sheet1", "C1").display(), "주민등록번호");
        assert_eq!(wb.value_a1("Sheet1", "C2").display(), LOCKED_TEXT);
        assert_eq!(ks.reveal(&mut wb).unwrap(), 4);
        assert_eq!(wb.value_a1("Sheet1", "C2"), Value::text("19990909"));
        assert_eq!(wb.value_a1("Sheet1", "C3").display(), "920202-2345678");
        ks.decrypt_column(&mut wb, "Sheet1", 2).unwrap();
        wb.checkout_scenario("main").unwrap();
        assert_eq!(wb.value_a1("Sheet1", "C2").display(), "900101-1234567");
        assert_eq!(wb.value_a1("Sheet1", "C4"), Value::text("9303031"));
    }
}
