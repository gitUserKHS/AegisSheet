//! Ed25519 digital signature creation, verification and publisher trust store for third-party
//! AegisSheet packages (`manifest.json` + `signature`).

use aegis_core::json::Json;
use aegis_core::sha256::sha256_hex;
use aegis_security::{from_hex, to_hex};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use std::collections::BTreeMap;
use std::path::Path;

/// Outcome of verifying a package bundle's Ed25519 signature over `manifest.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignatureStatus {
    /// Valid Ed25519 signature by a key present in the user's trusted publishers store.
    Verified { publisher: String, key_fingerprint: String },
    /// Cryptographically valid Ed25519 signature, but the public key is not yet in the trust store.
    UntrustedKey { key_hex: String, key_fingerprint: String },
    /// Signature file is missing or empty.
    Unsigned,
    /// Signature bytes or public key are malformed or do not match `manifest.json`.
    Invalid(String),
}

impl SignatureStatus {
    pub fn is_verified(&self) -> bool {
        matches!(self, SignatureStatus::Verified { .. })
    }

    pub fn is_valid_crypto(&self) -> bool {
        matches!(self, SignatureStatus::Verified { .. } | SignatureStatus::UntrustedKey { .. })
    }

    pub fn label_ko(&self) -> String {
        match self {
            SignatureStatus::Verified { publisher, key_fingerprint } => format!("서명 확인됨 ({publisher}, {key_fingerprint})"),
            SignatureStatus::UntrustedKey { key_fingerprint, .. } => format!("출처 미확인 서명 (키 {key_fingerprint})"),
            SignatureStatus::Unsigned => "서명 없음 (출처를 알 수 없는 패키지)".into(),
            SignatureStatus::Invalid(reason) => format!("서명 오류: {reason}"),
        }
    }
}

/// Generates a new Ed25519 keypair from 32 random bytes (via OS CSPRNG in `aegis-security`).
pub fn generate_keypair() -> Result<(SigningKey, VerifyingKey), String> {
    let mut seed = [0u8; 32];
    if !aegis_security::sys::random_bytes(&mut seed) {
        return Err("OS CSPRNG unavailable for Ed25519 key generation".into());
    }
    let sk = SigningKey::from_bytes(&seed);
    let vk = sk.verifying_key();
    Ok((sk, vk))
}

/// Creates a deterministic Ed25519 keypair from a 32-byte seed (for reproducible tests & tooling).
pub fn keypair_from_seed(seed: [u8; 32]) -> (SigningKey, VerifyingKey) {
    let sk = SigningKey::from_bytes(&seed);
    let vk = sk.verifying_key();
    (sk, vk)
}

/// Hex-encoded 32-byte public key.
pub fn public_key_hex(vk: &VerifyingKey) -> String {
    to_hex(vk.as_bytes())
}

/// Hex-encoded 32-byte secret seed.
pub fn secret_key_hex(sk: &SigningKey) -> String {
    to_hex(&sk.to_bytes())
}

/// Parses a 64-char hex Ed25519 verifying key.
pub fn parse_public_key(hex: &str) -> Result<VerifyingKey, String> {
    let bytes = from_hex(hex.trim()).ok_or("invalid hex Ed25519 public key")?;
    let arr: [u8; 32] = bytes.try_into().map_err(|_| "Ed25519 public key must be 32 bytes (64 hex chars)")?;
    VerifyingKey::from_bytes(&arr).map_err(|e| format!("invalid Ed25519 public key: {e}"))
}

/// Parses a 64-char hex Ed25519 secret seed.
pub fn parse_secret_key(hex: &str) -> Result<SigningKey, String> {
    let bytes = from_hex(hex.trim()).ok_or("invalid hex Ed25519 secret key")?;
    let arr: [u8; 32] = bytes.try_into().map_err(|_| "Ed25519 secret key must be 32 bytes (64 hex chars)")?;
    Ok(SigningKey::from_bytes(&arr))
}

/// Short human-readable key fingerprint (`sha256(pubkey)[0..16]`).
pub fn key_fingerprint(vk: &VerifyingKey) -> String {
    sha256_hex(vk.as_bytes()).chars().take(16).collect()
}

/// Signs `manifest_bytes` with Ed25519 and returns the lowercase hex signature (128 hex chars).
pub fn sign_manifest(sk: &SigningKey, manifest_bytes: &[u8]) -> String {
    let sig: Signature = sk.sign(manifest_bytes);
    to_hex(&sig.to_bytes())
}

/// Verifies `signature_text` (hex) against `manifest_bytes` using `public_key_hex`.
pub fn verify_raw(public_key_hex: &str, manifest_bytes: &[u8], signature_text: &str) -> Result<VerifyingKey, String> {
    let vk = parse_public_key(public_key_hex)?;
    let sig_bytes = from_hex(signature_text.trim()).ok_or("invalid hex Ed25519 signature")?;
    let arr: [u8; 64] = sig_bytes.try_into().map_err(|_| "Ed25519 signature must be 64 bytes (128 hex chars)")?;
    let sig = Signature::from_bytes(&arr);
    vk.verify(manifest_bytes, &sig).map_err(|_| "Ed25519 signature verification failed".to_string())?;
    Ok(vk)
}

/// Store of trusted Ed25519 publisher public keys (`trusted_keys.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustStore {
    /// lowercase public_key_hex -> publisher label
    keys: BTreeMap<String, String>,
}

impl TrustStore {
    pub fn new() -> TrustStore {
        TrustStore::default()
    }

    pub fn load(path: &Path) -> TrustStore {
        let Ok(text) = std::fs::read_to_string(path) else { return TrustStore::default() };
        let Ok(j) = Json::parse(&text) else { return TrustStore::default() };
        let mut store = TrustStore::new();
        for item in j.get("trusted_keys").and_then(Json::as_arr).unwrap_or(&[]) {
            if let (Some(k), Some(p)) = (item.str_of("public_key"), item.str_of("publisher")) {
                let _ = store.trust(p, k);
            }
        }
        store
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let arr: Vec<Json> =
            self.keys.iter().map(|(k, p)| Json::Obj(vec![("publisher".into(), Json::Str(p.clone())), ("public_key".into(), Json::Str(k.clone()))])).collect();
        let root = Json::Obj(vec![("trusted_keys".into(), Json::Arr(arr))]);
        aegis_security::fs::atomic_write(path, root.dump_pretty(2).as_bytes(), None)
    }

    pub fn trust(&mut self, publisher: &str, key_hex: &str) -> Result<String, String> {
        let vk = parse_public_key(key_hex)?;
        let canon = public_key_hex(&vk);
        self.keys.insert(canon.clone(), publisher.trim().to_string());
        Ok(canon)
    }

    pub fn revoke(&mut self, key_hex: &str) -> bool {
        self.keys.remove(&key_hex.trim().to_ascii_lowercase()).is_some()
    }

    pub fn trusted_publisher(&self, key_hex: &str) -> Option<&str> {
        self.keys.get(&key_hex.trim().to_ascii_lowercase()).map(String::as_str)
    }

    pub fn keys(&self) -> &BTreeMap<String, String> {
        &self.keys
    }

    /// Evaluates the Ed25519 signature of `manifest_bytes`.
    pub fn verify_manifest(&self, manifest_pubkey: Option<&str>, manifest_bytes: &[u8], signature_text: Option<&str>) -> SignatureStatus {
        let Some(sig) = signature_text.map(str::trim).filter(|s| !s.is_empty()) else {
            return SignatureStatus::Unsigned;
        };
        let Some(pk) = manifest_pubkey.map(str::trim).filter(|s| !s.is_empty()) else {
            return SignatureStatus::Invalid("manifest.json has no public_key for signature verification".into());
        };
        match verify_raw(pk, manifest_bytes, sig) {
            Ok(vk) => {
                let canon = public_key_hex(&vk);
                let fp = key_fingerprint(&vk);
                match self.trusted_publisher(&canon) {
                    Some(pub_name) => SignatureStatus::Verified { publisher: pub_name.to_string(), key_fingerprint: fp },
                    None => SignatureStatus::UntrustedKey { key_hex: canon, key_fingerprint: fp },
                }
            }
            Err(e) => SignatureStatus::Invalid(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_sign_verify_and_tamper_detection() {
        let (sk, vk) = keypair_from_seed([7u8; 32]);
        let pk_hex = public_key_hex(&vk);
        let manifest = br#"{"id":"acme.calc","version":"1.0.0"}"#;
        let sig = sign_manifest(&sk, manifest);

        let mut trust = TrustStore::new();
        assert!(matches!(trust.verify_manifest(Some(&pk_hex), manifest, Some(&sig)), SignatureStatus::UntrustedKey { .. }));

        trust.trust("Acme Corp", &pk_hex).unwrap();
        assert!(matches!(
            trust.verify_manifest(Some(&pk_hex), manifest, Some(&sig)),
            SignatureStatus::Verified { ref publisher, .. } if publisher == "Acme Corp"
        ));

        // One flipped byte in manifest invalidates signature
        let tampered = br#"{"id":"acme.calc","version":"1.0.1"}"#;
        assert!(matches!(trust.verify_manifest(Some(&pk_hex), tampered, Some(&sig)), SignatureStatus::Invalid(_)));
        assert_eq!(trust.verify_manifest(Some(&pk_hex), manifest, None), SignatureStatus::Unsigned);
    }
}
