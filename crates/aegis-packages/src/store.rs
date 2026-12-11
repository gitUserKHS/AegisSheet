//! User-local package store (`%LOCALAPPDATA%\AegisSheet\packages`), ZIP bundle installer
//! (reusing `aegis-io`'s ZIP bomb and zip-slip guards), Ed25519 signature verification,
//! consent metadata and documentation lookup (`docs/README.md`).

use crate::manifest::{valid_rel_path, BundleKind, PackageManifest};
use crate::signing::{SignatureStatus, TrustStore};
use crate::wasm_pkg::WasmPackageProvider;
use aegis_core::formula::registry::{FunctionProvider, FunctionRegistry};
use aegis_core::json::Json;
use aegis_core::sha256::sha256_hex;
use aegis_core::wasm::WasmPolicy;
use aegis_io::zip;
use aegis_security::guard::ZipLimits;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Maximum unpacked size for a single package bundle (64 MiB).
pub const MAX_PACKAGE_UNPACKED: u64 = 64 * 1024 * 1024;
pub const MAX_PACKAGE_ENTRIES: u32 = 2048;

/// Policy enforced when installing a package ZIP bundle.
#[derive(Clone, Debug)]
pub struct InstallPolicy {
    /// Core version string for `requires_core` checks (default: workspace version).
    pub core_version: String,
    /// If true, allow installing packages whose Ed25519 key is not yet in `TrustStore` or unsigned,
    /// recording the warning in `InstalledPackage`. Tampered/invalid signatures are ALWAYS rejected.
    pub allow_untrusted: bool,
    /// Permissions explicitly consented to by the user (empty = accept manifest permissions when
    /// `auto_consent` is true).
    pub consented_permissions: Vec<String>,
    pub auto_consent: bool,
    pub wasm_policy: WasmPolicy,
}

impl Default for InstallPolicy {
    fn default() -> InstallPolicy {
        InstallPolicy {
            core_version: env!("CARGO_PKG_VERSION").to_string(),
            allow_untrusted: false,
            consented_permissions: Vec::new(),
            auto_consent: false,
            wasm_policy: WasmPolicy::default(),
        }
    }
}

/// Metadata for an installed third-party package on disk.
#[derive(Clone, Debug)]
pub struct InstalledPackage {
    pub manifest: PackageManifest,
    pub dir: PathBuf,
    pub signature_status: SignatureStatus,
    pub consented_permissions: Vec<String>,
    pub docs_readme: Option<String>,
}

impl InstalledPackage {
    /// Entry file path on disk (`module.wasm` or `bin/<id>.exe`).
    pub fn entry_path(&self) -> PathBuf {
        self.dir.join(&self.manifest.entry)
    }

    /// Clear security notice shown in UI when installing or running this package (§10).
    pub fn security_notice_ko(&self) -> String {
        match self.manifest.kind {
            BundleKind::Wasm => format!(
                "WASM 샌드박스 패키지 ({}) — 연료·메모리 제한으로 격리 실행되며 파일·네트워크 접근 권한이 없습니다. [{}]",
                self.manifest.id,
                self.signature_status.label_ko()
            ),
            BundleKind::Process => format!(
                "주의: 외부 프로세스 패키지({})는 사용자 권한으로 실행됩니다(샌드박스 격리 아님). 동의한 권한: [{}]. [{}]",
                self.manifest.id,
                if self.consented_permissions.is_empty() { "없음".to_string() } else { self.consented_permissions.join(", ") },
                self.signature_status.label_ko()
            ),
        }
    }
}

/// Manages `%LOCALAPPDATA%\AegisSheet\packages` (per-user, no admin privileges required).
#[derive(Clone, Debug)]
pub struct PackageStore {
    root: PathBuf,
}

impl PackageStore {
    /// Default per-user directory: `%LOCALAPPDATA%\AegisSheet\packages` on Windows,
    /// `$XDG_DATA_HOME/AegisSheet/packages` (or `$HOME/.local/share/AegisSheet/packages`) on Unix.
    pub fn default_dir() -> PathBuf {
        #[cfg(windows)]
        {
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("AegisSheet").join("packages")
        }
        #[cfg(not(windows))]
        {
            if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
                return PathBuf::from(xdg).join("AegisSheet").join("packages");
            }
            if let Some(home) = std::env::var_os("HOME") {
                return PathBuf::from(home).join(".local").join("share").join("AegisSheet").join("packages");
            }
            std::env::temp_dir().join("AegisSheet").join("packages")
        }
    }

    pub fn default_store() -> PackageStore {
        PackageStore { root: Self::default_dir() }
    }

    pub fn at(root: impl Into<PathBuf>) -> PackageStore {
        PackageStore { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn trust_store_path(&self) -> PathBuf {
        self.root.join("trusted_keys.json")
    }

    pub fn load_trust_store(&self) -> TrustStore {
        TrustStore::load(&self.trust_store_path())
    }

    pub fn save_trust_store(&self, ts: &TrustStore) -> Result<(), String> {
        std::fs::create_dir_all(&self.root).map_err(|e| format!("failed to create packages dir: {e}"))?;
        ts.save(&self.trust_store_path())
    }

    /// Unpacks, verifies (ZIP limits, zip-slip, SHA-256, Ed25519 signature, WASM validation) and
    /// installs a package `.zip` bundle into `<root>/<id>-<version>/`.
    pub fn install_zip(&self, zip_bytes: &[u8], policy: &InstallPolicy) -> Result<InstalledPackage, String> {
        let lim = ZipLimits { max_uncompressed_bytes: MAX_PACKAGE_UNPACKED, max_compression_ratio: 200.0, max_entries: MAX_PACKAGE_ENTRIES };
        let entries = zip::unpack(zip_bytes, &lim)?;
        if entries.is_empty() {
            return Err("package ZIP is empty".into());
        }
        // Normalize paths and strip a single shared top-level directory (e.g. `id-1.0.0/`) if present.
        let mut raw_files: Vec<(String, Vec<u8>)> = Vec::with_capacity(entries.len());
        for e in entries {
            let norm = e.name.replace('\\', "/");
            if norm.ends_with('/') {
                continue;
            }
            if !valid_rel_path(&norm) {
                return Err(format!("unsafe path in package ZIP: '{}'", e.name));
            }
            raw_files.push((norm, e.data));
        }
        let strip_prefix = {
            let first_dir = raw_files.first().and_then(|(p, _)| p.split_once('/').map(|(d, _)| d.to_string()));
            match first_dir {
                Some(ref dir) if !raw_files.iter().any(|(p, _)| p == "manifest.json") && raw_files.iter().all(|(p, _)| p.starts_with(&format!("{dir}/"))) => {
                    Some(format!("{dir}/"))
                }
                _ => None,
            }
        };
        let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (p, data) in raw_files {
            let rel = match &strip_prefix {
                Some(pre) => p.strip_prefix(pre).unwrap_or(&p).to_string(),
                None => p,
            };
            if !valid_rel_path(&rel) {
                return Err(format!("unsafe relative path in package ZIP: '{rel}'"));
            }
            files.insert(rel, data);
        }

        let manifest_bytes = files.get("manifest.json").ok_or("package ZIP is missing manifest.json")?;
        let manifest_text = std::str::from_utf8(manifest_bytes).map_err(|_| "manifest.json is not valid UTF-8")?;
        let manifest = PackageManifest::from_json_str(manifest_text)?;
        manifest.verify_files(&policy.core_version, &files)?;

        // Verify Ed25519 signature over raw manifest.json bytes
        let sig_text = files.get("signature").and_then(|b| std::str::from_utf8(b).ok());
        let trust = self.load_trust_store();
        let sig_status = trust.verify_manifest(manifest.public_key.as_deref(), manifest_bytes, sig_text);
        match &sig_status {
            SignatureStatus::Invalid(reason) => return Err(format!("package '{}' signature verification failed: {reason}", manifest.id)),
            SignatureStatus::Unsigned | SignatureStatus::UntrustedKey { .. } if !policy.allow_untrusted => {
                return Err(format!(
                    "package '{}' cannot be installed without a trusted Ed25519 signature ({}); trust its key or allow untrusted install explicitly",
                    manifest.id,
                    sig_status.label_ko()
                ));
            }
            _ => {}
        }

        // Check permissions consent for process packages
        let consented = if manifest.kind == BundleKind::Process {
            let granted = if policy.auto_consent { manifest.permissions.clone() } else { policy.consented_permissions.clone() };
            for req in &manifest.permissions {
                if !granted.iter().any(|g| g == req) {
                    return Err(format!("package '{}' requires permission '{req}' which was not consented to", manifest.id));
                }
            }
            granted
        } else {
            Vec::new()
        };

        // Pre-validate WASM modules in the sandbox before writing to disk
        if manifest.kind == BundleKind::Wasm {
            let wasm_bytes = files.get(&manifest.entry).ok_or("missing module.wasm")?;
            let _ = WasmPackageProvider::load(&manifest, wasm_bytes, policy.wasm_policy)?;
        }

        // Remove any older version of the same package ID, then write files cleanly
        let _ = self.uninstall(&manifest.id);
        let target_dir = self.root.join(format!("{}-{}", manifest.id, manifest.version));
        std::fs::create_dir_all(&target_dir).map_err(|e| format!("failed to create package folder: {e}"))?;
        for (rel, data) in &files {
            let dst = target_dir.join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
            }
            std::fs::write(&dst, data).map_err(|e| format!("failed to write '{}': {e}", dst.display()))?;
        }
        // Save consent metadata
        let consent_json = Json::Obj(vec![
            ("consented_permissions".into(), Json::Arr(consented.iter().map(|p| Json::Str(p.clone())).collect())),
            ("signature_status".into(), Json::Str(sig_status.label_ko())),
        ]);
        let _ = std::fs::write(target_dir.join(".aegis_consent.json"), consent_json.dump_pretty(2));

        let docs_readme = files.get("docs/README.md").and_then(|b| std::str::from_utf8(b).ok()).map(str::to_string);
        Ok(InstalledPackage { manifest, dir: target_dir, signature_status: sig_status, consented_permissions: consented, docs_readme })
    }

    /// Lists all installed packages in `self.root`, re-verifying their manifest and signature status.
    pub fn list_installed(&self) -> Vec<InstalledPackage> {
        let Ok(rd) = std::fs::read_dir(&self.root) else { return Vec::new() };
        let trust = self.load_trust_store();
        let mut out = Vec::new();
        for entry in rd.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let manifest_path = dir.join("manifest.json");
            let Ok(manifest_bytes) = std::fs::read(&manifest_path) else { continue };
            let Ok(manifest_text) = std::str::from_utf8(&manifest_bytes) else { continue };
            let Ok(manifest) = PackageManifest::from_json_str(manifest_text) else { continue };
            let sig_text = std::fs::read_to_string(dir.join("signature")).ok();
            let signature_status = trust.verify_manifest(manifest.public_key.as_deref(), &manifest_bytes, sig_text.as_deref());
            let consented_permissions = std::fs::read_to_string(dir.join(".aegis_consent.json"))
                .ok()
                .and_then(|t| Json::parse(&t).ok())
                .and_then(|j| j.get("consented_permissions").and_then(Json::as_arr).map(|a| a.to_vec()))
                .map(|arr| arr.iter().filter_map(Json::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let docs_readme = std::fs::read_to_string(dir.join("docs").join("README.md")).ok();
            out.push(InstalledPackage { manifest, dir, signature_status, consented_permissions, docs_readme });
        }
        out.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        out
    }

    /// Finds an installed package by ID.
    pub fn get(&self, id: &str) -> Option<InstalledPackage> {
        self.list_installed().into_iter().find(|p| p.manifest.id.eq_ignore_ascii_case(id))
    }

    /// Uninstalls all installed versions matching `id`.
    pub fn uninstall(&self, id: &str) -> Result<bool, String> {
        let mut removed = false;
        for pkg in self.list_installed() {
            if pkg.manifest.id.eq_ignore_ascii_case(id) {
                std::fs::remove_dir_all(&pkg.dir).map_err(|e| format!("failed to remove '{}': {e}", pkg.dir.display()))?;
                removed = true;
            }
        }
        Ok(removed)
    }

    /// Loads an installed WASM package as a [`FunctionProvider`] (re-checking SHA-256 of `module.wasm`).
    pub fn load_wasm_provider(&self, pkg: &InstalledPackage, policy: WasmPolicy) -> Result<Arc<dyn FunctionProvider>, String> {
        if pkg.manifest.kind != BundleKind::Wasm {
            return Err(format!("package '{}' is not a WASM package", pkg.manifest.id));
        }
        let bytes = std::fs::read(pkg.entry_path()).map_err(|e| format!("failed to read WASM entry: {e}"))?;
        if let Some(expected) = pkg.manifest.sha256.get(&pkg.manifest.entry) {
            let actual = sha256_hex(&bytes);
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(format!("WASM binary '{}' was modified on disk (SHA-256 mismatch)", pkg.manifest.id));
            }
        }
        let prov = WasmPackageProvider::load(&pkg.manifest, &bytes, policy)?;
        Ok(prov)
    }

    /// Loads and registers every valid installed WASM package into `registry`.
    pub fn register_installed_wasm(&self, registry: &mut FunctionRegistry, policy: WasmPolicy) -> Vec<String> {
        let mut loaded = Vec::new();
        for pkg in self.list_installed() {
            if pkg.manifest.kind == BundleKind::Wasm {
                if let Ok(prov) = self.load_wasm_provider(&pkg, policy) {
                    registry.register(prov);
                    loaded.push(pkg.manifest.id);
                }
            }
        }
        loaded
    }

    /// Loads and registers every valid installed WASM package into the process-wide default registry.
    pub fn register_installed_wasm_default(&self, policy: WasmPolicy) -> Vec<String> {
        let mut loaded = Vec::new();
        for pkg in self.list_installed() {
            if pkg.manifest.kind == BundleKind::Wasm {
                if let Ok(prov) = self.load_wasm_provider(&pkg, policy) {
                    aegis_core::formula::registry::register_default_provider(prov);
                    loaded.push(pkg.manifest.id);
                }
            }
        }
        loaded
    }

    /// Collects Markdown docs (`docs/README.md`) of all installed packages for MCP `get_guide`.
    pub fn installed_docs_markdown(&self) -> String {
        let mut out = String::new();
        for pkg in self.list_installed() {
            if let Some(readme) = pkg.docs_readme {
                out.push_str(&format!("\n## Package: {} ({} {})\n\n{}\n", pkg.manifest.name, pkg.manifest.id, pkg.manifest.version, readme.trim()));
            }
        }
        out
    }
}

/// Packs a package manifest, optional Ed25519 signature, and payload files into a standard
/// AegisSheet package `.zip` bundle (`<id>-<version>/manifest.json`, ...), automatically filling
/// `manifest.sha256` before serializing and signing!
pub fn pack_bundle_zip(
    manifest: &mut PackageManifest,
    files: &BTreeMap<String, Vec<u8>>,
    signing_key: Option<&ed25519_dalek::SigningKey>,
) -> Result<Vec<u8>, String> {
    manifest.sha256.clear();
    for (rel, data) in files {
        if !valid_rel_path(rel) {
            return Err(format!("unsafe bundle path '{rel}'"));
        }
        manifest.sha256.insert(rel.clone(), sha256_hex(data));
    }
    if let Some(sk) = signing_key {
        manifest.public_key = Some(crate::signing::public_key_hex(&sk.verifying_key()));
    }
    let manifest_bytes = manifest.to_json().dump_pretty(2).into_bytes();
    let sig_bytes = signing_key.map(|sk| crate::signing::sign_manifest(sk, &manifest_bytes).into_bytes());

    let prefix = format!("{}-{}", manifest.id, manifest.version);
    let mut owned: Vec<(String, Vec<u8>)> = Vec::new();
    owned.push((format!("{prefix}/manifest.json"), manifest_bytes));
    if let Some(sig) = sig_bytes {
        owned.push((format!("{prefix}/signature"), sig));
    }
    for (rel, data) in files {
        owned.push((format!("{prefix}/{rel}"), data.clone()));
    }
    let refs: Vec<(&str, &[u8])> = owned.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
    zip::pack(&refs, &[])
}
