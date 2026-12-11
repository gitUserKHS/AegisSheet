//! AegisSheet security layer.
//!
//! - [`keystore`]: passphrase keys (PBKDF2-HMAC-SHA256) and AES-256-GCM column encryption,
//!   file-compatible with the C++ AegisSheet.
//! - [`sys`]: the OS crypto library (Windows CNG, OpenSSL libcrypto elsewhere) behind three
//!   functions. Encryption, key derivation and random numbers are never implemented by hand.
//! - [`pii`]: PII detection (Korean RRN, cards, e-mail, phones, API keys).
//! - [`guard`]: CSV formula injection, ZIP bomb / zip-slip and XXE checks.
//! - [`fs`]: atomic file replacement and ANSI code page decoding.
//! - [`sha256`]: SHA-256 for public data (audit hash chains).
//!
//! Rust standard library only; the OS libraries are reached through `extern` declarations.

pub mod fs;
pub mod guard;
pub mod keystore;
pub mod pii;
pub use aegis_core::sha256;
pub mod sys;

pub use keystore::{KeyMetadata, KeyStore};

/// Lower-case hex.
pub fn to_hex(bytes: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(D[(b >> 4) as usize] as char);
        s.push(D[(b & 15) as usize] as char);
    }
    s
}

/// Hex (either case) to bytes; None on odd length or a non-hex digit.
pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if !b.len().is_multiple_of(2) {
        return None;
    }
    let v = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    b.chunks(2).map(|p| Some(v(p[0])? << 4 | v(p[1])?)).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn hex_round_trip() {
        assert_eq!(super::to_hex(&[0, 0xab, 0x10]), "00ab10");
        assert_eq!(super::from_hex("00AB10"), Some(vec![0, 0xab, 0x10]));
        assert_eq!(super::from_hex("0g"), None);
        assert_eq!(super::from_hex("abc"), None);
    }
}
