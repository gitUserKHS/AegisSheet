//! Saved settings, recent files and autosave copies, in the same files the C++ app used
//! (%LOCALAPPDATA%\AegisSheet\settings.txt, recent.txt and recovery\recovery-<pid>.aegis + .txt),
//! so an installed copy keeps them when it is upgraded to this app.

use aegis_core::packages::PackageSet;
use std::path::{Path, PathBuf};

pub const MAX_RECENT: usize = 10;
/// Autosave skips workbooks larger than this (the copy would pause typing).
pub const AUTOSAVE_MAX_CELLS: usize = 2_000_000;
pub const AUTOSAVE_MINUTES: u32 = 5;

/// %LOCALAPPDATA%\AegisSheet (the temp folder when LOCALAPPDATA is not set).
pub fn dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("AegisSheet")
}

fn read_lines(file: &Path) -> Vec<String> {
    std::fs::read_to_string(file).map(|t| t.lines().map(|l| l.trim_end_matches('\r').to_string()).filter(|l| !l.is_empty()).collect()).unwrap_or_default()
}

fn write_lines(file: &Path, lines: &[String]) -> std::io::Result<()> {
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(file, text)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub dark: bool,
    /// check for an update when the app starts
    pub auto_update: bool,
    pub zoom: f32,
    /// the inspector panel is open, and the share of the window the grid keeps beside it
    pub inspector: bool,
    pub inspector_ratio: f32,
    pub kpi_bar: bool,
    /// only the tabs of the ribbon show
    pub ribbon_folded: bool,
    /// recent files and samples show when the app starts without a file
    pub start_screen: bool,
    /// Enabled (visible) feature packages; saved as `packages=core,stem,...`
    pub packages: PackageSet,
    /// lines this app does not use, written back unchanged
    other: Vec<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            dark: false,
            auto_update: true,
            zoom: 1.0,
            inspector: false,
            inspector_ratio: 0.66,
            kpi_bar: false,
            ribbon_folded: false,
            start_screen: true,
            packages: PackageSet::default(),
            other: Vec::new(),
        }
    }
}

impl Settings {
    pub fn load_from(file: &Path) -> Settings {
        let mut s = Settings::default();
        for l in read_lines(file) {
            match l.as_str() {
                "theme=light" => s.dark = false,
                "theme=dark" => s.dark = true,
                "auto_update=on" => s.auto_update = true,
                "auto_update=off" => s.auto_update = false,
                "inspector=open" => s.inspector = true,
                "inspector=closed" => s.inspector = false,
                "kpi_bar=on" => s.kpi_bar = true,
                "kpi_bar=off" => s.kpi_bar = false,
                "ribbon=open" => s.ribbon_folded = false,
                "ribbon=folded" => s.ribbon_folded = true,
                "start_screen=on" => s.start_screen = true,
                "start_screen=off" => s.start_screen = false,
                _ => {
                    let num = |p: &str| l.strip_prefix(p).and_then(|z| z.parse::<f32>().ok()).filter(|z| z.is_finite());
                    if let Some(z) = num("zoom=") {
                        s.zoom = z.clamp(0.5, 3.0);
                    } else if let Some(r) = num("inspector_ratio=") {
                        s.inspector_ratio = r.clamp(0.30, 0.88);
                    } else if let Some(p) = l.strip_prefix("packages=") {
                        s.packages = PackageSet::parse(p);
                    } else {
                        s.other.push(l);
                    }
                }
            }
        }
        s
    }

    pub fn save_to(&self, file: &Path) -> std::io::Result<()> {
        let mut lines = vec![
            if self.dark { "theme=dark" } else { "theme=light" }.to_string(),
            if self.auto_update { "auto_update=on" } else { "auto_update=off" }.to_string(),
            format!("zoom={}", self.zoom),
            if self.inspector { "inspector=open" } else { "inspector=closed" }.to_string(),
            format!("inspector_ratio={}", self.inspector_ratio),
            if self.kpi_bar { "kpi_bar=on" } else { "kpi_bar=off" }.to_string(),
            if self.ribbon_folded { "ribbon=folded" } else { "ribbon=open" }.to_string(),
            if self.start_screen { "start_screen=on" } else { "start_screen=off" }.to_string(),
            format!("packages={}", self.packages.to_setting_value()),
        ];
        lines.extend(self.other.iter().cloned());
        write_lines(file, &lines)
    }

    pub fn load() -> Settings {
        Settings::load_from(&dir().join("settings.txt"))
    }

    pub fn save(&self) {
        let _ = self.save_to(&dir().join("settings.txt"));
    }
}

/// Recently opened or saved files, newest first.
pub fn recent_in(file: &Path) -> Vec<String> {
    read_lines(file)
}

/// Puts a path at the top of the list (files in the temp folder are not worth listing).
pub fn add_recent_in(file: &Path, path: &Path) {
    let p = path.to_string_lossy().to_string();
    let tmp = std::env::temp_dir().to_string_lossy().to_lowercase();
    if p.is_empty() || (!tmp.is_empty() && p.to_lowercase().starts_with(&tmp)) {
        return;
    }
    let mut list = recent_in(file);
    list.retain(|x| !x.eq_ignore_ascii_case(&p));
    list.insert(0, p);
    list.truncate(MAX_RECENT);
    let _ = write_lines(file, &list);
}

pub fn recent() -> Vec<String> {
    recent_in(&dir().join("recent.txt"))
}

pub fn add_recent(path: &Path) {
    add_recent_in(&dir().join("recent.txt"), path)
}

pub fn recovery_dir() -> PathBuf {
    dir().join("recovery")
}

/// Where this process writes its autosave copy, and the side file naming the original.
pub fn recovery_paths(pid: u32) -> (PathBuf, PathBuf) {
    let base = recovery_dir().join(format!("recovery-{pid}"));
    (base.with_extension("aegis"), base.with_extension("txt"))
}

/// Records which file an autosave copy belongs to ("" for an unsaved workbook).
pub fn write_recovery_note(side: &Path, original: Option<&Path>) {
    let line = original.map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let _ = write_lines(side, &[line]);
}

/// An autosave copy left by a process that is no longer running.
#[derive(Clone, Debug, PartialEq)]
pub struct Leftover {
    pub copy: PathBuf,
    pub side: PathBuf,
    pub original: Option<PathBuf>,
    pub pid: u32,
}

/// Copies in `dir`; `alive(pid)` says whether the process that wrote one still runs.
pub fn leftovers_in(dir: &Path, own_pid: u32, alive: &dyn Fn(u32) -> bool) -> Vec<Leftover> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("aegis") {
            continue;
        }
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let Some(pid) = stem.strip_prefix("recovery-").and_then(|n| n.parse::<u32>().ok()) else { continue };
        if pid == own_pid || alive(pid) {
            continue;
        }
        let side = p.with_extension("txt");
        let original = read_lines(&side).first().filter(|l| !l.trim().is_empty()).map(PathBuf::from);
        out.push(Leftover { copy: p, side, original, pid });
    }
    out.sort_by(|a, b| a.copy.cmp(&b.copy));
    out
}

pub fn remove_copy(copy: &Path, side: &Path) {
    let _ = std::fs::remove_file(copy);
    let _ = std::fs::remove_file(side);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aegis-gui-settings-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn settings_keep_unknown_lines() {
        let d = tmp("s");
        let f = d.join("settings.txt");
        std::fs::write(&f, "theme=dark\nauto_update=off\ninspector=open\ninspector_ratio=0.5\n").unwrap();
        let mut s = Settings::load_from(&f);
        assert!(s.dark && !s.auto_update);
        s.zoom = 1.2;
        s.save_to(&f).unwrap();
        assert!(s.inspector && s.inspector_ratio == 0.5);
        std::fs::write(&f, "theme=dark\nauto_update=off\ninspector=open\ninspector_ratio=0.5\nother=1\n").unwrap();
        let mut s = Settings::load_from(&f);
        s.zoom = 1.2;
        s.save_to(&f).unwrap();
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(t.contains("inspector=open") && t.contains("other=1") && t.contains("zoom=1.2") && t.starts_with("theme=dark"));
        assert_eq!(Settings::load_from(&f).zoom, 1.2);
        assert_eq!(Settings::load_from(&d.join("missing.txt")), Settings::default());
        std::fs::write(&f, "packages=core,stem\n").unwrap();
        let p = Settings::load_from(&f);
        assert!(p.packages.is_enabled("core") && p.packages.is_enabled("stem") && !p.packages.is_enabled("db"));
        p.save_to(&f).unwrap();
        assert!(std::fs::read_to_string(&f).unwrap().contains("packages=core,stem"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recent_and_recovery() {
        let d = tmp("r");
        let f = d.join("recent.txt");
        for i in 0..12 {
            add_recent_in(&f, Path::new(&format!("C:\\data\\book{i}.aegis")));
        }
        add_recent_in(&f, Path::new("C:\\DATA\\BOOK5.aegis"));
        let list = recent_in(&f);
        assert_eq!(list.len(), MAX_RECENT);
        assert_eq!(list[0], "C:\\DATA\\BOOK5.aegis");
        assert_eq!(list.iter().filter(|p| p.eq_ignore_ascii_case("C:\\data\\book5.aegis")).count(), 1);

        std::fs::write(d.join("recovery-11.aegis"), b"x").unwrap();
        write_recovery_note(&d.join("recovery-11.txt"), Some(Path::new("C:\\a.aegis")));
        std::fs::write(d.join("recovery-12.aegis"), b"x").unwrap();
        std::fs::write(d.join("recovery-13.aegis"), b"x").unwrap();
        let left = leftovers_in(&d, 13, &|pid| pid == 12);
        assert_eq!(left.len(), 1);
        assert_eq!((left[0].pid, left[0].original.as_deref()), (11, Some(Path::new("C:\\a.aegis"))));
        remove_copy(&left[0].copy, &left[0].side);
        assert!(leftovers_in(&d, 13, &|_| false).iter().all(|l| l.pid != 11));
        let _ = std::fs::remove_dir_all(&d);
    }
}
