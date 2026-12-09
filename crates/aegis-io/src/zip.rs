//! ZIP container (ZIP32, stored or DEFLATE entries) for .xlsx and .aegis v3.
//!
//! Reading runs the zero-trust checks of `aegis_security::guard::validate_zip` first (zip bombs,
//! zip-slip names, overlapping entries) and bounds every decompression.

use crate::deflate::{crc32, deflate, inflate};
use aegis_security::guard::{validate_zip, ZipLimits};

const ZIP32: u64 = 0xFFFF_FFFF;

/// One part of an archive.
pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
}

/// Packs entries in order. Each is deflated unless that does not make it smaller (or `store`
/// lists its name, e.g. the `mimetype` part). Fails past the ZIP32 limits.
pub fn pack(entries: &[(&str, &[u8])], store: &[&str]) -> Result<Vec<u8>, String> {
    if entries.len() > 60_000 {
        return Err("too many parts".into());
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        if data.len() as u64 >= ZIP32 {
            return Err(format!("part {name} is larger than 4 GiB"));
        }
        let crc = crc32(data);
        let z = if store.contains(name) { None } else { Some(deflate(data)).filter(|z| z.len() < data.len()) };
        let (method, body): (u16, &[u8]) = match &z {
            Some(z) => (8, z),
            None => (0, data),
        };
        let offset = out.len() as u64;
        if offset >= ZIP32 {
            return Err("the file would be larger than 4 GiB (ZIP32)".into());
        }
        let flags: u16 = if name.is_ascii() { 0 } else { 0x0800 }; // UTF-8 names
        let header = |sig: u32, central: bool| {
            let mut h = Vec::with_capacity(46 + name.len());
            h.extend_from_slice(&sig.to_le_bytes());
            if central {
                h.extend_from_slice(&20u16.to_le_bytes()); // made by
            }
            h.extend_from_slice(&20u16.to_le_bytes()); // needed
            h.extend_from_slice(&flags.to_le_bytes());
            h.extend_from_slice(&method.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes()); // time 00:00
            h.extend_from_slice(&0x21u16.to_le_bytes()); // date 1980-01-01
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&(body.len() as u32).to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes()); // extra
            if central {
                h.extend_from_slice(&0u16.to_le_bytes()); // comment
                h.extend_from_slice(&0u16.to_le_bytes()); // disk
                h.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
                h.extend_from_slice(&0u32.to_le_bytes()); // external attributes
                h.extend_from_slice(&(offset as u32).to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        out.extend_from_slice(&header(0x0403_4B50, false));
        out.extend_from_slice(body);
        central.extend_from_slice(&header(0x0201_4B50, true));
    }
    let cd_off = out.len() as u64;
    out.extend_from_slice(&central);
    if out.len() as u64 + 22 >= ZIP32 {
        return Err("the file would be larger than 4 GiB (ZIP32)".into());
    }
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]); // disk numbers
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&(cd_off as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

fn rd16(d: &[u8], p: usize) -> usize {
    u16::from_le_bytes([d[p], d[p + 1]]) as usize
}
fn rd32(d: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]])
}

/// True when the bytes start like a ZIP archive.
pub fn looks_like_zip(data: &[u8]) -> bool {
    data.starts_with(b"PK\x03\x04")
}

/// Unpacks every entry after the zero-trust checks; directory entries are skipped.
pub fn unpack(data: &[u8], limits: &ZipLimits) -> Result<Vec<Entry>, String> {
    validate_zip(data, limits).map_err(|e| format!("rejected by zero-trust ZIP check: {e}"))?;
    let eocd = (data.len().saturating_sub(22 + 65535)..=data.len() - 22).rev().find(|&p| rd32(data, p) == 0x0605_4B50).ok_or("not a ZIP archive")?;
    let count = rd16(data, eocd + 10);
    let mut p = rd32(data, eocd + 16) as usize;
    let mut budget = limits.max_uncompressed_bytes;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let method = rd16(data, p + 10);
        let crc = rd32(data, p + 16);
        let comp = rd32(data, p + 20) as usize;
        let uncomp = rd32(data, p + 24) as u64;
        let (nl, xl, cl) = (rd16(data, p + 28), rd16(data, p + 30), rd16(data, p + 32));
        let local = rd32(data, p + 42) as usize;
        let name = String::from_utf8_lossy(&data[p + 46..p + 46 + nl]).replace('\\', "/");
        p += 46 + nl + xl + cl;
        if name.ends_with('/') {
            continue;
        }
        let start = local + 30 + rd16(data, local + 26) + rd16(data, local + 28);
        let body = &data[start..start + comp];
        let bytes = match method {
            0 => body.to_vec(),
            8 => {
                let cap = budget.min(uncomp.max(1) + 16) as usize;
                inflate(body, cap).map_err(|e| format!("DEFLATE error in {name}: {e}"))?
            }
            m => return Err(format!("unsupported ZIP compression method {m} in {name}")),
        };
        if bytes.len() as u64 > budget {
            return Err("archive exceeds the uncompressed size limit".into());
        }
        if bytes.len() as u64 != uncomp || crc32(&bytes) != crc {
            return Err(format!("CRC or size mismatch in {name}"));
        }
        budget -= bytes.len() as u64;
        out.push(Entry { name, data: bytes });
    }
    Ok(out)
}

/// Case-insensitive part lookup.
pub fn find<'a>(entries: &'a [Entry], name: &str) -> Option<&'a Entry> {
    entries.iter().find(|e| e.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_unpack() {
        let big = "hello world, ".repeat(10_000);
        let z = pack(&[("mimetype", b"application/x"), ("data/a.json", big.as_bytes()), ("시트.json", b"{}")], &["mimetype"]).unwrap();
        assert!(looks_like_zip(&z));
        let lim = ZipLimits { max_uncompressed_bytes: 1 << 20, max_compression_ratio: 2000.0, max_entries: 10 };
        let e = unpack(&z, &lim).unwrap();
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].data, b"application/x");
        assert_eq!(find(&e, "DATA/A.JSON").unwrap().data.len(), big.len());
        assert_eq!(e[2].name, "시트.json");
        // the stored mimetype must sit uncompressed right after the first local header
        assert_eq!(&z[30..38], b"mimetype");
        // tampering is caught by the CRC
        let mut bad = z.clone();
        let pos = bad.windows(13).position(|w| w == b"application/x").unwrap();
        bad[pos] = b'A';
        assert!(unpack(&bad, &lim).is_err());
        // a bomb limit
        let small = ZipLimits { max_uncompressed_bytes: 1000, ..lim };
        assert!(unpack(&z, &small).is_err());
    }
}
