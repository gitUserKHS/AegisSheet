//! Zero-trust checks for untrusted input: CSV formula injection, ZIP bombs and zip-slip paths,
//! XXE / billion-laughs XML.

/// True for a CSV field a spreadsheet would run as a formula (`=`, `@`, tab, CR, `+`, or `-`
/// that does not start a plain number).
pub fn is_formula_injection(field: &str) -> bool {
    match field.as_bytes().first() {
        Some(b'=' | b'@' | b'\t' | b'\r') => true,
        // like C++ std::from_chars, a leading '+' never makes a plain number
        Some(b'+') => true,
        Some(b'-') => field.trim().parse::<f64>().is_err(),
        _ => false,
    }
}

/// Prefixes a dangerous CSV field with `'` so spreadsheets show it as text.
pub fn neutralize_csv_field(field: &str) -> String {
    if is_formula_injection(field) {
        format!("'{field}")
    } else {
        field.to_string()
    }
}

#[derive(Clone, Debug)]
pub struct ZipLimits {
    pub max_uncompressed_bytes: u64,
    pub max_compression_ratio: f64,
    pub max_entries: u32,
}

impl Default for ZipLimits {
    fn default() -> Self {
        ZipLimits { max_uncompressed_bytes: 100 * 1024 * 1024, max_compression_ratio: 100.0, max_entries: 1000 }
    }
}

fn rd16(d: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([d[p], d[p + 1]])
}
fn rd32(d: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]])
}

/// Absolute paths, drive letters, `..` components and NUL bytes are refused.
pub fn is_unsafe_zip_path(name: &[u8]) -> bool {
    if name.is_empty() || name[0] == b'/' || name[0] == b'\\' || name.contains(&0) {
        return true;
    }
    if name.len() >= 2 && name[0].is_ascii_alphabetic() && name[1] == b':' {
        return true;
    }
    name.split(|c| *c == b'/' || *c == b'\\').any(|c| c == b"..")
}

/// Checks a ZIP archive before anything is decompressed: entry count, declared sizes and
/// ratios, zip-slip names, local headers that disagree with the central directory and
/// overlapping entries (quine / overlap bombs). ZIP64 is refused.
pub fn validate_zip(data: &[u8], lim: &ZipLimits) -> Result<(), String> {
    if data.len() < 22 {
        return Err("Truncated or invalid ZIP archive".into());
    }
    let lowest = data.len().saturating_sub(22 + 65535);
    let eocd =
        (lowest..=data.len() - 22).rev().find(|&p| rd32(data, p) == 0x0605_4B50).ok_or("No valid ZIP entries found (missing end of central directory)")?;
    let total = rd16(data, eocd + 10);
    let cd_size = rd32(data, eocd + 12);
    let cd_off = rd32(data, eocd + 16);
    if total == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_off == 0xFFFF_FFFF {
        return Err("ZIP64 archives are not supported".into());
    }
    let cd_end = cd_off as u64 + cd_size as u64;
    if cd_end > eocd as u64 {
        return Err("ZIP central directory exceeds archive bounds".into());
    }
    if total == 0 {
        return Err("No valid ZIP entries found".into());
    }
    if total as u32 > lim.max_entries {
        return Err("ZIP entry count exceeds security limit".into());
    }
    let cd_end = cd_end as usize;
    let mut spans: Vec<(u64, u64)> = Vec::with_capacity(total as usize);
    let mut declared = 0u64;
    let mut p = cd_off as usize;
    for _ in 0..total {
        if p + 46 > cd_end || rd32(data, p) != 0x0201_4B50 {
            return Err("Truncated ZIP central directory".into());
        }
        let flags = rd16(data, p + 8);
        let comp = rd32(data, p + 20);
        let uncomp = rd32(data, p + 24);
        let (nl, xl, cl) = (rd16(data, p + 28) as usize, rd16(data, p + 30) as usize, rd16(data, p + 32) as usize);
        let local = rd32(data, p + 42);
        if p + 46 + nl + xl + cl > cd_end {
            return Err("ZIP central directory entry exceeds archive bounds".into());
        }
        let name = &data[p + 46..p + 46 + nl];
        if is_unsafe_zip_path(name) {
            return Err(format!("Unsafe ZIP central directory path traversal: {}", String::from_utf8_lossy(name)));
        }
        if comp == 0xFFFF_FFFF || uncomp == 0xFFFF_FFFF || local == 0xFFFF_FFFF {
            return Err("ZIP64 archives are not supported".into());
        }
        declared += uncomp as u64;
        if uncomp as u64 > lim.max_uncompressed_bytes || declared > lim.max_uncompressed_bytes {
            return Err("ZIP bomb blocked: uncompressed size exceeds limit".into());
        }
        if uncomp > 1024 && uncomp as f64 / comp.max(1) as f64 > lim.max_compression_ratio {
            return Err("ZIP bomb blocked: suspicious compression ratio".into());
        }
        let lp = local as usize;
        if local as u64 + 30 > cd_off as u64 || rd32(data, lp) != 0x0403_4B50 {
            return Err(format!("ZIP local file header missing for {}", String::from_utf8_lossy(name)));
        }
        let lflags = rd16(data, lp + 6);
        let lcomp = rd32(data, lp + 18);
        let luncomp = rd32(data, lp + 22);
        let lname = rd16(data, lp + 26) as usize;
        let lextra = rd16(data, lp + 28) as usize;
        let data_off = local as u64 + 30 + lname as u64 + lextra as u64;
        if data_off + comp as u64 > cd_off as u64 {
            return Err("ZIP entry payload truncated or oversized".into());
        }
        if &data[lp + 30..lp + 30 + lname] != name {
            return Err("ZIP local header names a different file than the central directory".into());
        }
        let streamed = (flags & 8) != 0 || (lflags & 8) != 0;
        let disagree = if streamed { (lcomp != 0 && lcomp != comp) || (luncomp != 0 && luncomp != uncomp) } else { lcomp != comp || luncomp != uncomp };
        if disagree {
            return Err("ZIP local header sizes disagree with the central directory".into());
        }
        spans.push((local as u64, data_off + comp as u64));
        p += 46 + nl + xl + cl;
    }
    spans.sort_unstable();
    if spans.windows(2).any(|w| w[1].0 < w[0].1) {
        return Err("ZIP bomb blocked: overlapping entries".into());
    }
    Ok(())
}

/// Rejects XML that is not UTF-8 or declares a DOCTYPE / ENTITY / external reference.
pub fn validate_xml(xml: &[u8]) -> Result<(), String> {
    let body = xml.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(xml);
    if std::str::from_utf8(body).is_err() {
        return Err("Malformed XML: the part is not valid UTF-8".into());
    }
    let up = body.to_ascii_uppercase();
    let has = |pat: &[u8]| up.windows(pat.len()).any(|w| w == pat);
    if has(b"<!DOCTYPE") {
        return Err("XXE blocked: <!DOCTYPE declarations are forbidden".into());
    }
    if has(b"<!ENTITY") {
        return Err("XXE / Billion-Laughs blocked: <!ENTITY declarations are forbidden".into());
    }
    if has(b"SYSTEM \"") || has(b"PUBLIC \"") {
        return Err("XXE blocked: external SYSTEM/PUBLIC entity references are forbidden".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_injection() {
        for bad in ["=cmd|' /C calc'!A0", "@SUM(1)", "+cmd", "+82-10-1234-5678", "-2+3", "\tx"] {
            assert!(is_formula_injection(bad), "{bad}");
        }
        for ok in ["-12.5", "hello", ""] {
            assert!(!is_formula_injection(ok), "{ok}");
        }
        assert_eq!(neutralize_csv_field("=1+1"), "'=1+1");
    }

    #[test]
    fn zip_paths_and_xml() {
        assert!(is_unsafe_zip_path(b"../evil"));
        assert!(is_unsafe_zip_path(b"a/../../b"));
        assert!(is_unsafe_zip_path(b"C:/x"));
        assert!(is_unsafe_zip_path(b"/etc/passwd"));
        assert!(!is_unsafe_zip_path(b"xl/worksheets/sheet1.xml"));
        assert!(!is_unsafe_zip_path(b"a..b/c"));
        assert!(validate_xml(b"<!DOCTYPE x [<!ENTITY a 'b'>]><x/>").is_err());
        assert!(validate_xml(b"<a>\xff</a>").is_err());
        assert!(validate_xml("<a>한글</a>".as_bytes()).is_ok());
    }
}
