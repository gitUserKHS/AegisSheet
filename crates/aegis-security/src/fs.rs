//! Safe file writes and text decoding.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::SystemTime;

/// Replaces `path` with `data` atomically: the bytes go to a temporary file in the same folder,
/// are flushed to disk and then renamed over the target, so a crash never leaves a half-written
/// file. With `expected_modified`, the write fails if the file changed on disk since it was read
/// (another program or instance saved it).
pub fn atomic_write(path: &Path, data: &[u8], expected_modified: Option<SystemTime>) -> Result<(), String> {
    if let Some(exp) = expected_modified {
        if let Ok(now) = fs::metadata(path).and_then(|m| m.modified()) {
            if now != exp {
                return Err(format!("{} was changed by another program since it was opened", path.display()));
            }
        }
    }
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let file_name = path.file_name().ok_or_else(|| format!("not a file path: {}", path.display()))?;
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let tmp = dir.join(format!(".{}.{}.{nanos}.tmp", file_name.to_string_lossy(), std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut f = File::options().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot write {}: {e}", path.display()));
    }
    Ok(())
}

/// Reads a whole file, refusing files larger than `max_bytes`.
pub fn read_limited(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let len = fs::metadata(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?.len();
    if len > max_bytes {
        return Err(format!("{} is too large ({} MiB; limit {} MiB)", path.display(), len >> 20, max_bytes >> 20));
    }
    fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Decodes text in the system ANSI code page (CP949 on Korean Windows) to UTF-8. None when the
/// bytes are not valid in that code page or no conversion exists on this system.
#[cfg(windows)]
pub fn ansi_to_utf8(bytes: &[u8]) -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn MultiByteToWideChar(cp: u32, flags: u32, src: *const u8, cb: i32, dst: *mut u16, cch: i32) -> i32;
    }
    const CP_ACP: u32 = 0;
    const MB_ERR_INVALID_CHARS: u32 = 0x8;
    if bytes.is_empty() {
        return Some(String::new());
    }
    if bytes.len() > i32::MAX as usize {
        return None;
    }
    // SAFETY: a null destination asks for the required length only.
    let n = unsafe { MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes.as_ptr(), bytes.len() as i32, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return None;
    }
    let mut wide = vec![0u16; n as usize];
    // SAFETY: `wide` holds exactly `n` UTF-16 units.
    let m = unsafe { MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes.as_ptr(), bytes.len() as i32, wide.as_mut_ptr(), n) };
    if m != n {
        return None;
    }
    String::from_utf16(&wide).ok()
}

#[cfg(not(windows))]
pub fn ansi_to_utf8(_bytes: &[u8]) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_replace_and_conflict() {
        let dir = std::env::temp_dir().join(format!("aegis-fs-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.txt");
        atomic_write(&p, b"one", None).unwrap();
        let stamp = fs::metadata(&p).unwrap().modified().unwrap();
        atomic_write(&p, b"two", Some(stamp)).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        assert!(atomic_write(&p, b"three", Some(stamp - std::time::Duration::from_secs(5))).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temporary files left");
        assert!(read_limited(&p, 2).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
