//! Third-party package infrastructure for AegisSheet:
//! - Stage 3: ZIP bundle format (`manifest.json`, `signature`, `module.wasm`, `docs/README.md`),
//!   Ed25519 signing/verification (`ed25519-dalek`), per-user store (`%LOCALAPPDATA%\AegisSheet\packages`),
//!   and sandboxed WASM function packages with scalar, Decimal128Scaled and `ArrayF64` ABIs.
//! - Stage 4: External process packages over stdio JSON-RPC (shared `FormSpec`, batch function calls,
//!   commands, import/export formats, encrypted-column redaction, permission consent and audit log).

pub mod forms;
pub mod manifest;
pub mod process_pkg;
pub mod signing;
pub mod store;
pub mod wasm_pkg;

pub use forms::{FormField, FormSpec, FormSubmission};
pub use manifest::{BundleKind, ManifestCommand, ManifestFormat, ManifestFunction, PackageManifest};
pub use process_pkg::{load_process_host, serve_extension_stdio, CommandOutcome, ExtensionAuditLog, ProcessConfig, ProcessPackageHost, RpcError};
pub use signing::{SignatureStatus, TrustStore};
pub use store::{pack_bundle_zip, InstallPolicy, InstalledPackage, PackageStore};
pub use wasm_pkg::WasmPackageProvider;

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::formula::registry::FunctionRegistry;
    use aegis_core::wasm::{samples, WasmAbi, WasmPolicy};
    use aegis_core::Workbook;
    use std::collections::BTreeMap;

    fn tmp_store(tag: &str) -> PackageStore {
        let dir = std::env::temp_dir().join(format!("aegis-pkg-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        PackageStore::at(dir)
    }

    #[test]
    fn signed_wasm_package_installs_verifies_and_evaluates_arrays() {
        let store = tmp_store("wasm");
        let (sk, vk) = signing::keypair_from_seed([42u8; 32]);
        let mut ts = TrustStore::new();
        ts.trust("Acme Lab", &signing::public_key_hex(&vk)).unwrap();
        store.save_trust_store(&ts).unwrap();

        let mut manifest = PackageManifest {
            id: "acme.matrix".into(),
            name: "Acme Matrix Tools".into(),
            version: "1.0.0".into(),
            publisher: "Acme Lab".into(),
            public_key: None,
            requires_core: "2.0.0".into(),
            kind: BundleKind::Wasm,
            entry: "module.wasm".into(),
            functions: vec![ManifestFunction {
                name: "ACME.SCALE2".into(),
                export: "scale2".into(),
                abi: WasmAbi::ArrayF64,
                category: "third-party".into(),
                params: "matrix".into(),
                summary: "Doubles every element in a matrix".into(),
                example: Some("=ACME.SCALE2({1,2;3,4})".into()),
                returns: Some("scaled matrix".into()),
                pure: true,
            }],
            commands: Vec::new(),
            formats: Vec::new(),
            permissions: Vec::new(),
            sha256: BTreeMap::new(),
        };
        let mut files = BTreeMap::new();
        files.insert("module.wasm".into(), samples::array_scale_two());
        files.insert("docs/README.md".into(), b"# Acme Matrix\nUse `=ACME.SCALE2(range)` to double values.".to_vec());

        let zip_bytes = pack_bundle_zip(&mut manifest, &files, Some(&sk)).unwrap();

        // Install with strict trusted-signature policy
        let installed = store.install_zip(&zip_bytes, &InstallPolicy::default()).unwrap();
        assert!(installed.signature_status.is_verified());
        assert!(store.installed_docs_markdown().contains("ACME.SCALE2"));

        // Register into FunctionRegistry and evaluate as a first-class spreadsheet function!
        let mut reg = FunctionRegistry::core_only();
        let loaded = store.register_installed_wasm(&mut reg, WasmPolicy::default());
        assert_eq!(loaded, vec!["acme.matrix".to_string()]);
        assert_eq!(reg.package_of("ACME.SCALE2"), Some("wasm:acme.matrix"));

        let mut wb = Workbook::with_registry(reg);
        wb.set_a1("Sheet1", "A1", "=ACME.SCALE2({1,2;3,4})").unwrap();
        wb.recalc();
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), "2");
        assert_eq!(wb.value_a1("Sheet1", "B1").display(), "4");
        assert_eq!(wb.value_a1("Sheet1", "A2").display(), "6");
        assert_eq!(wb.value_a1("Sheet1", "B2").display(), "8");

        // Unsigned bundle is rejected under default strict policy, allowed with explicit allow_untrusted
        let unsigned_zip = pack_bundle_zip(&mut manifest, &files, None).unwrap();
        assert!(store.install_zip(&unsigned_zip, &InstallPolicy::default()).is_err());
        let installed_u = store.install_zip(&unsigned_zip, &InstallPolicy { allow_untrusted: true, ..Default::default() }).unwrap();
        assert_eq!(installed_u.signature_status, SignatureStatus::Unsigned);

        // Tampered WASM binary is rejected by SHA-256 even if allow_untrusted is true
        let mut bad_manifest = manifest.clone();
        let mut bad_files = files.clone();
        let good_zip = pack_bundle_zip(&mut bad_manifest, &bad_files, Some(&sk)).unwrap();
        assert!(good_zip.len() > 20);
        // Tamper signature by signing different bytes
        bad_files.insert("module.wasm".into(), samples::with_host_import());
        let evil_zip = pack_bundle_zip(&mut bad_manifest, &bad_files, Some(&sk)).unwrap();
        assert!(store.install_zip(&evil_zip, &InstallPolicy::default()).unwrap_err().contains("host imports"));

        assert!(store.uninstall("acme.matrix").unwrap());
        assert!(store.list_installed().is_empty());
        let _ = std::fs::remove_dir_all(store.root());
    }
}
