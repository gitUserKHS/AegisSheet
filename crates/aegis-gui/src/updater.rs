//! Update check against GitHub Releases, without the network layer: version comparison, release
//! JSON, the SHA-256 manifest and the choice of download. `check` takes the HTTPS fetcher as a
//! parameter (WinHTTP in the app, a fake in tests). Fail-closed: nothing is kept or run unless
//! the release lists it in SHA256SUMS.txt with a matching hash.

use aegis_core::json::Json;
use aegis_core::sha256::sha256_hex;
use std::path::{Path, PathBuf};

pub const LATEST_API_URL: &str = "https://api.github.com/repos/gitUserKHS/AegisSheet/releases/latest";
pub const MAX_API_BYTES: usize = 4 << 20;
pub const MAX_ASSET_BYTES: usize = 256 << 20;

/// HTTPS GET of a URL with a size limit.
pub type Fetch<'a> = &'a dyn Fn(&str, usize) -> Result<Vec<u8>, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

/// "v1.2.3", "1.2.3-rc1" or "1.2.3+build" (the suffix is ignored).
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let raw = raw.trim();
    let raw = raw.strip_prefix(['v', 'V']).unwrap_or(raw);
    let core = raw.split(['-', '+']).next()?;
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let num = |s: &str| (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<u32>().ok()).flatten();
    Some(SemVer { major: num(parts[0])?, minor: num(parts[1])?, patch: num(parts[2])? })
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    matches!((parse_semver(current), parse_semver(candidate)), (Some(c), Some(n)) if n > c)
}

/// HTTPS on the project's GitHub release hosts only.
pub fn is_trusted_release_url(url: &str) -> bool {
    [
        "https://github.com/gitUserKHS/AegisSheet/",
        "https://api.github.com/repos/gitUserKHS/AegisSheet/",
        "https://objects.githubusercontent.com/",
        "https://release-assets.githubusercontent.com/",
    ]
    .iter()
    .any(|p| url.starts_with(p))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub html_url: String,
    pub notes: String,
    pub setup: Option<(String, String)>,
    pub portable: Option<(String, String)>,
    pub sha256sums_url: Option<String>,
}

/// Reads the `releases/latest` answer; drafts, prereleases and bad tags are refused.
pub fn parse_release(text: &str) -> Result<ReleaseInfo, String> {
    let root = Json::parse(text).map_err(|e| format!("Invalid GitHub release JSON: {e}"))?;
    if root.as_obj().is_none() {
        return Err("Invalid GitHub release JSON".into());
    }
    if root.get("draft").and_then(Json::as_bool) == Some(true) {
        return Err("Release is a draft".into());
    }
    if root.get("prerelease").and_then(Json::as_bool) == Some(true) {
        return Err("Release is a prerelease".into());
    }
    let tag = root.str_of("tag_name").filter(|t| parse_semver(t).is_some()).ok_or("Missing or invalid tag_name")?.to_string();
    let html_url = match root.str_of("html_url").filter(|u| is_trusted_release_url(u)) {
        Some(u) => u.to_string(),
        None => format!("https://github.com/gitUserKHS/AegisSheet/releases/tag/{tag}"),
    };
    let mut info = ReleaseInfo { notes: root.str_of("body").unwrap_or("").to_string(), tag, html_url, ..Default::default() };
    for a in root.get("assets").and_then(Json::as_arr).unwrap_or(&[]) {
        let (Some(name), Some(url)) = (a.str_of("name"), a.str_of("browser_download_url")) else { continue };
        if !is_trusted_release_url(url) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let pair = Some((name.to_string(), url.to_string()));
        if lower.ends_with("-win-x64-setup.exe") {
            info.setup = pair;
        } else if lower.ends_with("-win-x64-portable.zip") {
            info.portable = pair;
        } else if lower.ends_with("sha256sums.txt") {
            info.sha256sums_url = Some(url.to_string());
        }
    }
    Ok(info)
}

/// Finds `<64 hex>  <file>` (or `<hex> *<file>`) in a SHA256SUMS.txt; returns lowercase hex.
pub fn sha256_for(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let line = line.trim();
        let (hex, rest) = (line.get(..64)?, line.get(64..)?);
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) || !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let name = rest.trim();
        let name = name.strip_prefix('*').unwrap_or(name);
        (name == file).then(|| hex.to_ascii_lowercase())
    })
}

#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub latest: String,
    pub html_url: String,
    pub notes: String,
    pub update_available: bool,
    /// a verified file is ready to run (installer) or to show (portable ZIP)
    pub downloaded: Option<PathBuf>,
    pub is_installer: bool,
    pub sha256: String,
}

/// Checks for a newer release and, with `download`, fetches and verifies the asset for this copy
/// (Setup.exe for an installed copy, else the portable ZIP) into `dir`. `fetch(url, max_bytes)`
/// does the HTTPS GET.
pub fn check(current: &str, dir: &Path, download: bool, installed: bool, fetch: Fetch) -> Result<Outcome, String> {
    let api = fetch(LATEST_API_URL, MAX_API_BYTES)?;
    let rel = parse_release(&String::from_utf8_lossy(&api))?;
    let mut out = Outcome { latest: rel.tag.clone(), html_url: rel.html_url.clone(), notes: rel.notes.clone(), ..Default::default() };
    if !is_newer_version(current, &rel.tag) {
        return Ok(out);
    }
    out.update_available = true;
    if !download {
        return Ok(out);
    }
    let ((name, url), is_installer) = match (&rel.setup, &rel.portable) {
        (Some(s), p) if installed || p.is_none() => (s.clone(), true),
        (_, Some(p)) => (p.clone(), false),
        _ => return Err(format!("No compatible Windows x64 asset found in release {}", rel.tag)),
    };
    if name.contains(['/', '\\', ':']) || name.starts_with('.') {
        return Err(format!("Unsafe asset name: {name}"));
    }
    let sums_url = rel.sha256sums_url.as_ref().ok_or_else(|| format!("Release {} is missing SHA256SUMS.txt (refusing unverified update)", rel.tag))?;
    let sums = fetch(sums_url, MAX_API_BYTES).map_err(|e| format!("Failed to fetch SHA256SUMS.txt: {e}"))?;
    let expected = sha256_for(&String::from_utf8_lossy(&sums), &name).ok_or_else(|| format!("No SHA-256 entry found for {name} in SHA256SUMS.txt"))?;
    let target = dir.join(&name);
    out.is_installer = is_installer;
    out.sha256 = expected.clone();
    if std::fs::read(&target).is_ok_and(|b| sha256_hex(&b) == expected) {
        out.downloaded = Some(target);
        return Ok(out);
    }
    let payload = fetch(&url, MAX_ASSET_BYTES).map_err(|e| format!("Failed to download {name}: {e}"))?;
    if sha256_hex(&payload) != expected {
        return Err(format!("SHA-256 verification failed for {name} (download discarded)"));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    aegis_security::fs::atomic_write(&target, &payload, None)?;
    out.downloaded = Some(target);
    Ok(out)
}

/// Re-reads the downloaded file right before it is run (time-of-check / time-of-use).
pub fn reverify(out: &Outcome) -> Result<PathBuf, String> {
    let p = out.downloaded.clone().ok_or("No verified update file available")?;
    match std::fs::read(&p) {
        Ok(b) if b.len() <= MAX_ASSET_BYTES && sha256_hex(&b) == out.sha256 => Ok(p),
        _ => Err("Downloaded update file failed pre-launch SHA-256 re-verification".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const API: &str = r#"{"tag_name":"v9.1.0","html_url":"https://github.com/gitUserKHS/AegisSheet/releases/tag/v9.1.0","body":"notes","draft":false,"prerelease":false,
      "assets":[{"name":"AegisSheet-v9.1.0-win-x64-setup.exe","browser_download_url":"https://github.com/gitUserKHS/AegisSheet/releases/download/v9.1.0/AegisSheet-v9.1.0-win-x64-setup.exe"},
                {"name":"AegisSheet-v9.1.0-win-x64-portable.zip","browser_download_url":"https://evil.example.com/x.zip"},
                {"name":"AegisSheet-v9.1.0-SHA256SUMS.txt","browser_download_url":"https://github.com/gitUserKHS/AegisSheet/releases/download/v9.1.0/AegisSheet-v9.1.0-SHA256SUMS.txt"}]}"#;

    #[test]
    fn versions_and_release_json() {
        assert!(is_newer_version("2.0.0-alpha.1", "v2.0.1"));
        assert!(!is_newer_version("2.0.0", "v2.0.0-rc1"));
        assert!(!is_newer_version("1.3.4", "v1.3"));
        assert_eq!(parse_semver("v01.2.3"), Some(SemVer { major: 1, minor: 2, patch: 3 }));
        let r = parse_release(API).unwrap();
        assert_eq!(r.tag, "v9.1.0");
        assert!(r.setup.is_some() && r.portable.is_none(), "an asset on another host is ignored");
        assert!(parse_release(&API.replace("\"draft\":false", "\"draft\":true")).is_err());
        let sums = format!("{}  a.zip\n{} *AegisSheet-v9.1.0-win-x64-setup.exe\n", "0".repeat(64), "AB".repeat(32));
        assert_eq!(sha256_for(&sums, "AegisSheet-v9.1.0-win-x64-setup.exe"), Some("ab".repeat(32)));
        assert_eq!(sha256_for(&sums, "missing"), None);
    }

    #[test]
    fn download_is_verified() {
        let dir = std::env::temp_dir().join(format!("aegis_upd_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let payload = b"installer bytes".to_vec();
        let good = format!("{}  AegisSheet-v9.1.0-win-x64-setup.exe\n", sha256_hex(&payload));
        let fake = |sums: String, body: Vec<u8>| {
            move |url: &str, _: usize| -> Result<Vec<u8>, String> {
                Ok(if url == LATEST_API_URL {
                    API.as_bytes().to_vec()
                } else if url.ends_with("SHA256SUMS.txt") {
                    sums.clone().into_bytes()
                } else {
                    body.clone()
                })
            }
        };
        let out = check("2.0.0", &dir, true, true, &fake(good.clone(), payload.clone())).unwrap();
        assert!(out.update_available && out.is_installer);
        let path = reverify(&out).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), payload);
        std::fs::write(&path, b"tampered").unwrap();
        assert!(reverify(&out).is_err());
        let _ = std::fs::remove_file(&path);
        let err = check("2.0.0", &dir, true, true, &fake(good, b"other bytes".to_vec())).unwrap_err();
        assert!(err.contains("verification failed") && !path.exists(), "{err}");
        assert!(!check("9.1.0", &dir, true, true, &fake(String::new(), Vec::new())).unwrap().update_available);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
