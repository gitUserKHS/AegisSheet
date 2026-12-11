//! Package bundle manifest (`manifest.json`) schema, validation and SHA-256 digest checks.

use aegis_core::json::Json;
use aegis_core::packages::version_satisfies;
use aegis_core::sha256::sha256_hex;
use aegis_core::wasm::WasmAbi;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BundleKind {
    Wasm,
    Process,
}

impl BundleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BundleKind::Wasm => "wasm",
            BundleKind::Process => "process",
        }
    }

    pub fn parse(s: &str) -> Option<BundleKind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "wasm" => Some(BundleKind::Wasm),
            "process" | "exe" | "rpc" => Some(BundleKind::Process),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestFunction {
    /// Spreadsheet function name registered into `FunctionRegistry` (e.g. `ACME.SCALE2`).
    pub name: String,
    /// Exported WASM function name or JSON-RPC method function name (defaults to `name`).
    pub export: String,
    /// Calling convention (WASM packages: `Float64`, `Decimal128Scaled`, `ArrayF64`).
    pub abi: WasmAbi,
    pub category: String,
    pub params: String,
    pub summary: String,
    pub example: Option<String>,
    pub returns: Option<String>,
    /// External process functions MUST declare `pure: true` to be callable in spreadsheet formulas.
    pub pure: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestCommand {
    pub id: String,
    pub label: String,
    /// If true, the host asks the process package for a `form/describe` JSON form first.
    pub has_form: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestFormat {
    pub extension: String,
    pub label: String,
    pub import: bool,
    pub export: bool,
}

/// Complete `manifest.json` metadata for a third-party package bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub public_key: Option<String>,
    pub requires_core: String,
    pub kind: BundleKind,
    /// Relative entry path: defaults to `module.wasm` (WASM) or `bin/<id>.exe` (process).
    pub entry: String,
    pub functions: Vec<ManifestFunction>,
    pub commands: Vec<ManifestCommand>,
    pub formats: Vec<ManifestFormat>,
    /// Permissions declared for user consent & audit (NOT a sandbox for process packages!).
    pub permissions: Vec<String>,
    /// Map of bundle-relative path -> expected SHA-256 hex digest.
    pub sha256: BTreeMap<String, String>,
}

/// Validates a package ID (`[a-z0-9._-]`, 2..=64 chars, no leading/trailing dot, no `..`).
pub fn valid_package_id(id: &str) -> bool {
    let s = id.trim();
    if s.len() < 2 || s.len() > 64 || s.starts_with('.') || s.ends_with('.') || s.contains("..") {
        return false;
    }
    if matches!(s, "core" | "ai" | "stem" | "econ" | "db" | "bi" | "stata" | "matlab") {
        return false;
    }
    s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// Validates a relative path inside a package bundle (blocks zip-slip and absolute paths).
pub fn valid_rel_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with(['/', '\\']) || path.contains(':') || path.contains('\0') {
        return false;
    }
    for seg in path.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
    }
    true
}

impl PackageManifest {
    pub fn provider_package_id(&self) -> String {
        match self.kind {
            BundleKind::Wasm => format!("wasm:{}", self.id),
            BundleKind::Process => format!("proc:{}", self.id),
        }
    }

    pub fn from_json_str(text: &str) -> Result<PackageManifest, String> {
        let j = Json::parse(text).map_err(|e| format!("malformed manifest.json: {e}"))?;
        Self::from_json(&j)
    }

    pub fn from_json(j: &Json) -> Result<PackageManifest, String> {
        let id = j.str_of("id").ok_or("manifest.json: missing 'id'")?.trim().to_ascii_lowercase();
        if !valid_package_id(&id) {
            return Err(format!("manifest.json: invalid package id '{id}'"));
        }
        let name = j.str_of("name").unwrap_or(&id).trim().to_string();
        let version = j.str_of("version").ok_or("manifest.json: missing 'version'")?.trim().to_string();
        if version.is_empty() || version.contains(['/', '\\', ' ']) || version.contains("..") {
            return Err(format!("manifest.json: invalid version '{version}'"));
        }
        let publisher = j.str_of("publisher").unwrap_or("unknown").trim().to_string();
        let public_key = j.str_of("public_key").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let requires_core = j.str_of("requires_core").unwrap_or("2.0.0").trim().to_string();
        let kind_str = j.str_of("kind").ok_or("manifest.json: missing 'kind' (wasm|process)")?;
        let kind = BundleKind::parse(kind_str).ok_or_else(|| format!("manifest.json: unsupported kind '{kind_str}'"))?;
        let default_entry = match kind {
            BundleKind::Wasm => "module.wasm".to_string(),
            BundleKind::Process => {
                if cfg!(windows) {
                    format!("bin/{id}.exe")
                } else {
                    format!("bin/{id}")
                }
            }
        };
        let entry = j.str_of("entry").map(|s| s.replace('\\', "/")).filter(|s| !s.is_empty()).unwrap_or(default_entry);
        if !valid_rel_path(&entry) {
            return Err(format!("manifest.json: unsafe entry path '{entry}'"));
        }

        let mut functions = Vec::new();
        for f in j.get("functions").and_then(Json::as_arr).unwrap_or(&[]) {
            let fname = f.str_of("name").ok_or("manifest function missing 'name'")?.trim().to_ascii_uppercase();
            if fname.is_empty() || !fname.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
                return Err(format!("manifest function has invalid name '{fname}'"));
            }
            let export = f.str_of("export").unwrap_or(&fname).trim().to_string();
            let abi = f.str_of("abi").and_then(WasmAbi::parse).unwrap_or(WasmAbi::Float64);
            let category = f.str_of("category").unwrap_or("third-party").to_string();
            let params = f.str_of("params").unwrap_or("...").to_string();
            let summary = f.str_of("summary").unwrap_or("").to_string();
            let example = f.str_of("example").map(str::to_string).filter(|s| !s.is_empty());
            let returns = f.str_of("returns").map(str::to_string).filter(|s| !s.is_empty());
            let pure = f.get("pure").and_then(Json::as_bool).unwrap_or(kind == BundleKind::Wasm);
            functions.push(ManifestFunction { name: fname, export, abi, category, params, summary, example, returns, pure });
        }

        let mut commands = Vec::new();
        for c in j.get("commands").and_then(Json::as_arr).unwrap_or(&[]) {
            let cid = c.str_of("id").ok_or("manifest command missing 'id'")?.trim().to_string();
            let label = c.str_of("label").unwrap_or(&cid).to_string();
            let has_form = c.get("form").and_then(Json::as_bool).unwrap_or(false);
            commands.push(ManifestCommand { id: cid, label, has_form });
        }

        let mut formats = Vec::new();
        for fm in j.get("formats").and_then(Json::as_arr).unwrap_or(&[]) {
            let extension = fm.str_of("extension").ok_or("manifest format missing 'extension'")?.trim().trim_start_matches('.').to_ascii_lowercase();
            let label = fm.str_of("label").unwrap_or(&extension).to_string();
            let import = fm.get("import").and_then(Json::as_bool).unwrap_or(false);
            let export = fm.get("export").and_then(Json::as_bool).unwrap_or(false);
            formats.push(ManifestFormat { extension, label, import, export });
        }

        let permissions: Vec<String> =
            j.get("permissions").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(|s| s.trim().to_string()).collect();

        let mut sha256 = BTreeMap::new();
        for (k, v) in j.get("sha256").and_then(Json::as_obj).unwrap_or(&[]) {
            let norm = k.replace('\\', "/");
            if !valid_rel_path(&norm) {
                return Err(format!("manifest.json: unsafe sha256 path '{k}'"));
            }
            if let Some(hex) = v.as_str() {
                sha256.insert(norm, hex.trim().to_ascii_lowercase());
            }
        }

        Ok(PackageManifest { id, name, version, publisher, public_key, requires_core, kind, entry, functions, commands, formats, permissions, sha256 })
    }

    pub fn to_json(&self) -> Json {
        let s = |v: &str| Json::Str(v.to_string());
        let mut o = Json::Obj(vec![
            ("id".into(), s(&self.id)),
            ("name".into(), s(&self.name)),
            ("version".into(), s(&self.version)),
            ("publisher".into(), s(&self.publisher)),
            ("requires_core".into(), s(&self.requires_core)),
            ("kind".into(), s(self.kind.as_str())),
            ("entry".into(), s(&self.entry)),
        ]);
        if let Some(pk) = &self.public_key {
            o.set("public_key", s(pk));
        }
        let fns: Vec<Json> = self
            .functions
            .iter()
            .map(|f| {
                let mut fo = Json::Obj(vec![
                    ("name".into(), s(&f.name)),
                    ("export".into(), s(&f.export)),
                    ("abi".into(), s(f.abi.as_str())),
                    ("category".into(), s(&f.category)),
                    ("params".into(), s(&f.params)),
                    ("summary".into(), s(&f.summary)),
                    ("pure".into(), Json::Bool(f.pure)),
                ]);
                if let Some(ex) = &f.example {
                    fo.set("example", s(ex));
                }
                if let Some(r) = &f.returns {
                    fo.set("returns", s(r));
                }
                fo
            })
            .collect();
        o.set("functions", Json::Arr(fns));
        let cmds: Vec<Json> = self
            .commands
            .iter()
            .map(|c| Json::Obj(vec![("id".into(), s(&c.id)), ("label".into(), s(&c.label)), ("form".into(), Json::Bool(c.has_form))]))
            .collect();
        o.set("commands", Json::Arr(cmds));
        let fmts: Vec<Json> = self
            .formats
            .iter()
            .map(|f| {
                Json::Obj(vec![
                    ("extension".into(), s(&f.extension)),
                    ("label".into(), s(&f.label)),
                    ("import".into(), Json::Bool(f.import)),
                    ("export".into(), Json::Bool(f.export)),
                ])
            })
            .collect();
        o.set("formats", Json::Arr(fmts));
        o.set("permissions", Json::Arr(self.permissions.iter().map(|p| s(p)).collect()));
        o.set("sha256", Json::Obj(self.sha256.iter().map(|(k, v)| (k.clone(), s(v))).collect()));
        o
    }

    /// Verifies `requires_core` against the running core version and checks every file listed in
    /// `sha256` (including mandatory coverage of `self.entry`).
    pub fn verify_files(&self, core_version: &str, files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
        if !version_satisfies(core_version, &self.requires_core) {
            return Err(format!("package '{}' requires AegisSheet core >= {} (running {core_version})", self.id, self.requires_core));
        }
        if !files.contains_key(&self.entry) {
            return Err(format!("package '{}' is missing entry file '{}'", self.id, self.entry));
        }
        if !self.sha256.contains_key(&self.entry) {
            return Err(format!("package '{}' manifest.json must include sha256 digest for '{}'", self.id, self.entry));
        }
        for (rel, expected) in &self.sha256 {
            let Some(data) = files.get(rel) else {
                return Err(format!("package '{}' is missing file '{}' declared in sha256", self.id, rel));
            };
            let actual = sha256_hex(data);
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(format!("SHA-256 mismatch for '{}' in package '{}' (expected {expected}, got {actual})", rel, self.id));
            }
        }
        Ok(())
    }
}
