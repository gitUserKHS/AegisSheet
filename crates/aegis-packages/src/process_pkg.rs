//! External process package host (Stage 4):
//! - Spawns `bin/<id>.exe --aegis-extension` (no console window, never steals focus).
//! - Speaks JSON-RPC 2.0 over stdio using `aegis_core::rpc` framing (same framing as `aegis-mcp`).
//! - Methods: `initialize`, `functions/call` (batched), `command/run`, `format/import`,
//!   `format/export`, `form/describe`.
//! - Security mediation: enforces user-consented permissions, ALWAYS redacts encrypted columns
//!   as `<REDACTED:ENCRYPTED>` (identical to MCP), stages workbook edits as draft branches, and
//!   records every call in a SHA-256 hash-chained audit log.
//! - Formula calls: ONLY functions declared `pure: true` are registered, deterministic results are
//!   cached by canonical argument key, and responses exceeding the timeout return `#N/A` + reason.

use crate::forms::{FormSpec, FormSubmission};
use crate::manifest::{BundleKind, PackageManifest};
use aegis_core::formula::eval::Evaluator;
use aegis_core::formula::parser::Expr;
use aegis_core::formula::registry::{set_message, FunctionInfo, FunctionProvider};
use aegis_core::history::{RawCellState, StagingBranch};
use aegis_core::json::Json;
use aegis_core::rpc::{read_message, write_message, Framing, MAX_RPC_BYTES};
use aegis_core::sha256::sha256_hex;
use aegis_core::value::{Array, CellCoord, ErrorCode, Value};
use aegis_core::Workbook;
use aegis_security::{from_hex, to_hex};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const EXTENSION_PROTOCOL_VERSION: &str = "1.0";
pub const REDACTED_ENCRYPTED: &str = "<REDACTED:ENCRYPTED>";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

// ---- SHA-256 hash-chained audit log for external process calls ---------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionAuditEntry {
    pub seq: u64,
    pub package_id: String,
    pub method: String,
    pub allowed: bool,
    pub elapsed_ms: u64,
    pub detail: String,
    pub prev_hash: String,
    pub hash: String,
}

#[derive(Clone, Debug, Default)]
pub struct ExtensionAuditLog {
    entries: Vec<ExtensionAuditEntry>,
}

impl ExtensionAuditLog {
    pub fn record(&mut self, package_id: &str, method: &str, allowed: bool, elapsed_ms: u64, detail: &str) {
        let seq = self.entries.len() as u64 + 1;
        let prev_hash = self.entries.last().map(|e| e.hash.clone()).unwrap_or_else(|| "0".repeat(64));
        let payload = format!("{seq}|{package_id}|{method}|{allowed}|{elapsed_ms}|{detail}|{prev_hash}");
        let hash = sha256_hex(payload.as_bytes());
        self.entries.push(ExtensionAuditEntry {
            seq,
            package_id: package_id.to_string(),
            method: method.to_string(),
            allowed,
            elapsed_ms,
            detail: detail.to_string(),
            prev_hash,
            hash,
        });
    }

    pub fn entries(&self) -> &[ExtensionAuditEntry] {
        &self.entries
    }

    pub fn verify(&self) -> bool {
        let mut prev = "0".repeat(64);
        for (i, e) in self.entries.iter().enumerate() {
            if e.seq != i as u64 + 1 || e.prev_hash != prev {
                return false;
            }
            let payload = format!("{}|{}|{}|{}|{}|{}|{}", e.seq, e.package_id, e.method, e.allowed, e.elapsed_ms, e.detail, e.prev_hash);
            if sha256_hex(payload.as_bytes()) != e.hash {
                return false;
            }
            prev = e.hash.clone();
        }
        true
    }
}

// ---- Value <-> JSON conversion -----------------------------------------------------------------

pub fn value_to_json(v: &Value) -> Json {
    match v {
        Value::Empty => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i, None) => Json::Int(*i),
        Value::Double(x, None) if x.is_finite() => Json::Num(*x),
        Value::Decimal(d, None) => Json::Str(d.to_string()),
        Value::Text(s) => Json::Str(s.to_string()),
        Value::Date(d) => Json::Str(d.to_string()),
        Value::Error(e) => Json::Obj(vec![("error".into(), Json::Str(e.as_str().to_string()))]),
        Value::Array(arr) => {
            let rows: Vec<Json> = (0..arr.rows).map(|r| Json::Arr(arr.row(r).iter().map(value_to_json).collect())).collect();
            Json::Obj(vec![("rows".into(), Json::Arr(rows))])
        }
        other => Json::Str(other.display()),
    }
}

pub fn json_to_value(j: &Json) -> Value {
    match j {
        Json::Null => Value::Empty,
        Json::Bool(b) => Value::Bool(*b),
        Json::Int(i) => Value::int(*i),
        Json::Num(x) => Value::num(*x),
        Json::Str(s) => Value::text(s.as_str()),
        Json::Obj(_) => {
            if let Some(code) = j.str_of("error") {
                if let Some(msg) = j.str_of("reason") {
                    set_message(msg);
                }
                return Value::err(ErrorCode::parse(code).unwrap_or(ErrorCode::Value));
            }
            if let Some(rows) = j.get("rows").and_then(Json::as_arr) {
                let grid: Vec<Vec<Value>> = rows.iter().map(|r| r.as_arr().unwrap_or(&[]).iter().map(json_to_value).collect()).collect();
                if grid.is_empty() {
                    return Value::Empty;
                }
                return Value::array(Array::from_rows(grid));
            }
            Value::text(j.dump())
        }
        Json::Arr(items) => {
            if items.is_empty() {
                return Value::Empty;
            }
            if items.iter().all(|x| x.as_arr().is_some()) {
                let grid: Vec<Vec<Value>> = items.iter().map(|r| r.as_arr().unwrap_or(&[]).iter().map(json_to_value).collect()).collect();
                Value::array(Array::from_rows(grid))
            } else {
                let col: Vec<Vec<Value>> = items.iter().map(|v| vec![json_to_value(v)]).collect();
                Value::array(Array::from_rows(col))
            }
        }
        Json::Raw(r) => Value::text(r.as_str()),
    }
}

/// Builds a redacted JSON snapshot of allowed sheets in `wb`. Encrypted columns are ALWAYS
/// masked as `<REDACTED:ENCRYPTED>` (identical to MCP's gatekeeper redaction rule).
pub fn redacted_workbook_snapshot(wb: &Workbook, allowed_sheets: Option<&[String]>, max_rows: u64) -> Json {
    let mut sheets_json = Vec::new();
    for sh in wb.sheets() {
        if let Some(allowed) = allowed_sheets {
            if !allowed.iter().any(|a| a.eq_ignore_ascii_case(&sh.name)) {
                continue;
            }
        }
        let (used_r, used_c) = sh.used_size();
        let rows_cap = used_r.min(max_rows);
        let mut grid = Vec::with_capacity(rows_cap as usize);
        for r in 0..rows_cap {
            let mut row = Vec::with_capacity(used_c as usize);
            for c in 0..used_c {
                if sh.is_encrypted(c) {
                    row.push(Json::Str(REDACTED_ENCRYPTED.to_string()));
                } else {
                    row.push(value_to_json(&sh.value(CellCoord::new(r, c))));
                }
            }
            grid.push(Json::Arr(row));
        }
        let cols: Vec<Json> =
            sh.columns.iter().map(|c| Json::Obj(vec![("name".into(), Json::Str(c.name.clone())), ("encrypted".into(), Json::Bool(c.encrypted))])).collect();
        sheets_json.push(Json::Obj(vec![("name".into(), Json::Str(sh.name.clone())), ("columns".into(), Json::Arr(cols)), ("rows".into(), Json::Arr(grid))]));
    }
    Json::Obj(vec![("sheets".into(), Json::Arr(sheets_json))])
}

// ---- External Process JSON-RPC Client ----------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutcome {
    pub message: String,
    pub staged_branch: Option<String>,
    pub patch_count: usize,
}

#[derive(Clone, Debug)]
pub struct ProcessConfig {
    pub executable: PathBuf,
    pub extra_args: Vec<String>,
    pub timeout: Duration,
}

impl ProcessConfig {
    pub fn for_executable(executable: impl Into<PathBuf>) -> ProcessConfig {
        ProcessConfig { executable: executable.into(), extra_args: vec!["--aegis-extension".into()], timeout: DEFAULT_TIMEOUT }
    }
}

struct ChildSession {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    rx: Receiver<Result<String, String>>,
    next_id: i64,
    initialized: bool,
}

impl ChildSession {
    fn spawn(cfg: &ProcessConfig) -> Result<ChildSession, String> {
        let mut cmd = Command::new(&cfg.executable);
        cmd.args(&cfg.extra_args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| format!("failed to launch extension '{}': {e}", cfg.executable.display()))?;
        let stdin = BufWriter::new(child.stdin.take().ok_or("failed to capture extension stdin")?);
        let stdout = child.stdout.take().ok_or("failed to capture extension stdout")?;
        let (tx, rx) = mpsc::channel::<Result<String, String>>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_message(&mut reader, MAX_RPC_BYTES) {
                    Ok(Some((msg, _))) => {
                        if tx.send(Ok(msg)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(Err(e.to_string()));
                        break;
                    }
                }
            }
        });
        Ok(ChildSession { child, stdin, rx, next_id: 1, initialized: false })
    }

    fn request(&mut self, method: &str, params: Json, timeout: Duration) -> Result<Json, RpcError> {
        let id = self.next_id;
        self.next_id += 1;
        let req = Json::Obj(vec![
            ("jsonrpc".into(), Json::Str("2.0".into())),
            ("id".into(), Json::Int(id)),
            ("method".into(), Json::Str(method.to_string())),
            ("params".into(), params),
        ]);
        if let Err(e) = write_message(&mut self.stdin, &req.dump(), Framing::ContentLength) {
            return Err(RpcError::Transport(format!("write failed: {e}")));
        }
        match self.rx.recv_timeout(timeout) {
            Ok(Ok(line)) => {
                let resp = Json::parse(&line).map_err(|e| RpcError::Protocol(format!("malformed JSON-RPC response: {e}")))?;
                if let Some(err) = resp.get("error") {
                    let msg = err.str_of("message").unwrap_or("extension error").to_string();
                    return Err(RpcError::Remote(msg));
                }
                Ok(resp.get("result").cloned().unwrap_or(Json::Null))
            }
            Ok(Err(e)) => Err(RpcError::Transport(e)),
            Err(RecvTimeoutError::Timeout) => {
                let _ = self.child.kill();
                let _ = self.child.wait();
                Err(RpcError::Timeout(timeout))
            }
            Err(RecvTimeoutError::Disconnected) => Err(RpcError::Transport("extension process exited unexpectedly".into())),
        }
    }
}

impl Drop for ChildSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone, Debug)]
pub enum RpcError {
    Timeout(Duration),
    Transport(String),
    Protocol(String),
    Remote(String),
    PermissionDenied(String),
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcError::Timeout(d) => write!(f, "extension timed out after {} ms", d.as_millis()),
            RpcError::Transport(m) => write!(f, "extension transport error: {m}"),
            RpcError::Protocol(m) => write!(f, "extension protocol error: {m}"),
            RpcError::Remote(m) => write!(f, "extension error: {m}"),
            RpcError::PermissionDenied(m) => write!(f, "permission denied: {m}"),
        }
    }
}

/// Manages an external process package: lifecycle, protocol calls, permission enforcement,
/// redacted workbook mediation, deterministic pure-function cache and hash-chained audit log.
pub struct ProcessPackageHost {
    pub manifest: PackageManifest,
    pub consented_permissions: HashSet<String>,
    config: ProcessConfig,
    session: Mutex<Option<ChildSession>>,
    cache: Mutex<HashMap<String, Value>>,
    audit: Mutex<ExtensionAuditLog>,
    infos: Vec<FunctionInfo>,
    /// UPPERCASE function name -> manifest export name (ONLY pure: true functions!)
    pure_exports: HashMap<String, String>,
    provider_pkg_id: String,
}

impl ProcessPackageHost {
    pub fn new(
        manifest: PackageManifest,
        executable: impl Into<PathBuf>,
        consented_permissions: impl IntoIterator<Item = String>,
    ) -> Result<Arc<Self>, String> {
        Self::with_config(manifest, ProcessConfig::for_executable(executable), consented_permissions)
    }

    pub fn with_config(manifest: PackageManifest, config: ProcessConfig, consented_permissions: impl IntoIterator<Item = String>) -> Result<Arc<Self>, String> {
        if manifest.kind != BundleKind::Process {
            return Err(format!("package '{}' is not a process package", manifest.id));
        }
        let provider_pkg_id = manifest.provider_package_id();
        let mut infos = Vec::new();
        let mut pure_exports = HashMap::new();
        // Only functions declared `pure: true` may be called during deterministic formula recalc (§7.3)
        for f in &manifest.functions {
            if !f.pure {
                continue;
            }
            infos.push(FunctionInfo {
                name: Cow::Owned(f.name.to_ascii_uppercase()),
                package: Cow::Owned(provider_pkg_id.clone()),
                category: Cow::Owned(f.category.clone()),
                params: Cow::Owned(f.params.clone()),
                summary: Cow::Owned(f.summary.clone()),
                example: f.example.clone().map(Cow::Owned),
                returns: f.returns.clone().map(Cow::Owned),
                pure: true,
            });
            pure_exports.insert(f.name.to_ascii_uppercase(), f.export.clone());
        }
        Ok(Arc::new(ProcessPackageHost {
            manifest,
            consented_permissions: consented_permissions.into_iter().collect(),
            config,
            session: Mutex::new(None),
            cache: Mutex::new(HashMap::new()),
            audit: Mutex::new(ExtensionAuditLog::default()),
            infos,
            pure_exports,
            provider_pkg_id,
        }))
    }

    pub fn audit_snapshot(&self) -> ExtensionAuditLog {
        self.audit.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn clear_cache(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn require_permission(&self, perm: &str, method: &str) -> Result<(), RpcError> {
        if !self.manifest.permissions.iter().any(|p| p == perm) || !self.consented_permissions.contains(perm) {
            self.audit.lock().unwrap_or_else(|e| e.into_inner()).record(&self.manifest.id, method, false, 0, &format!("missing permission '{perm}'"));
            return Err(RpcError::PermissionDenied(format!("package '{}' lacks consented permission '{perm}'", self.manifest.id)));
        }
        Ok(())
    }

    fn rpc(&self, method: &str, params: Json) -> Result<Json, RpcError> {
        let started = Instant::now();
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let mut sess = ChildSession::spawn(&self.config).map_err(RpcError::Transport)?;
            let init_params = Json::Obj(vec![
                ("protocolVersion".into(), Json::Str(EXTENSION_PROTOCOL_VERSION.into())),
                ("coreVersion".into(), Json::Str(env!("CARGO_PKG_VERSION").into())),
                ("packageId".into(), Json::Str(self.manifest.id.clone())),
            ]);
            let res = sess.request("initialize", init_params, self.config.timeout)?;
            if let Some(v) = res.str_of("protocolVersion") {
                if v != EXTENSION_PROTOCOL_VERSION {
                    return Err(RpcError::Protocol(format!("unsupported extension protocolVersion '{v}' (expected {EXTENSION_PROTOCOL_VERSION})")));
                }
            }
            sess.initialized = true;
            *guard = Some(sess);
        }
        let res = guard.as_mut().expect("session").request(method, params, self.config.timeout);
        if matches!(res, Err(RpcError::Timeout(_) | RpcError::Transport(_))) {
            *guard = None;
        }
        let ms = started.elapsed().as_millis() as u64;
        let detail = match &res {
            Ok(_) => "ok".to_string(),
            Err(e) => e.to_string(),
        };
        self.audit.lock().unwrap_or_else(|e| e.into_inner()).record(&self.manifest.id, method, res.is_ok(), ms, &detail);
        res
    }

    /// Calls `initialize` explicitly and returns the negotiated protocol info.
    pub fn initialize(&self) -> Result<Json, RpcError> {
        self.rpc(
            "initialize",
            Json::Obj(vec![
                ("protocolVersion".into(), Json::Str(EXTENSION_PROTOCOL_VERSION.into())),
                ("coreVersion".into(), Json::Str(env!("CARGO_PKG_VERSION").into())),
                ("packageId".into(), Json::Str(self.manifest.id.clone())),
            ]),
        )
    }

    /// Batched `functions/call`: checks cache first, sends all uncached calls in ONE JSON-RPC
    /// round-trip, caches results, and returns values in input order (returning `#N/A` on timeout).
    pub fn call_functions_batch(&self, calls: &[(&str, Vec<Value>)]) -> Vec<Value> {
        let mut results: Vec<Option<Value>> = vec![None; calls.len()];
        let mut pending: Vec<(usize, String, String, Vec<Json>)> = Vec::new();
        {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            for (idx, (func, args)) in calls.iter().enumerate() {
                let json_args: Vec<Json> = args.iter().map(value_to_json).collect();
                let key = format!("{func}:{}", Json::Arr(json_args.clone()).dump());
                if let Some(hit) = cache.get(&key) {
                    results[idx] = Some(hit.clone());
                } else {
                    pending.push((idx, func.to_string(), key, json_args));
                }
            }
        }
        if !pending.is_empty() {
            let payload_calls: Vec<Json> = pending
                .iter()
                .map(|(_, func, _, args)| Json::Obj(vec![("func".into(), Json::Str(func.clone())), ("args".into(), Json::Arr(args.clone()))]))
                .collect();
            let params = Json::Obj(vec![("calls".into(), Json::Arr(payload_calls))]);
            match self.rpc("functions/call", params) {
                Ok(resp) => {
                    let arr = resp.get("results").and_then(Json::as_arr).map(|a| a.to_vec()).unwrap_or_default();
                    let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    for (k, (orig_idx, _, key, _)) in pending.into_iter().enumerate() {
                        let val = arr.get(k).map(json_to_value).unwrap_or_else(|| Value::err(ErrorCode::NA));
                        cache.insert(key, val.clone());
                        results[orig_idx] = Some(val);
                    }
                }
                Err(e) => {
                    set_message(format!("external package '{}': {e}", self.manifest.id));
                    for (orig_idx, _, _, _) in pending {
                        results[orig_idx] = Some(Value::err(ErrorCode::NA));
                    }
                }
            }
        }
        results.into_iter().map(|v| v.unwrap_or_else(|| Value::err(ErrorCode::NA))).collect()
    }

    /// Requests a declarative JSON [`FormSpec`] for a command so the host GUI renders it natively.
    pub fn describe_form(&self, command_id: &str) -> Result<FormSpec, RpcError> {
        let params = Json::Obj(vec![("command".into(), Json::Str(command_id.to_string()))]);
        let resp = self.rpc("form/describe", params)?;
        FormSpec::from_json(&resp).map_err(RpcError::Protocol)
    }

    /// Runs a menu command (`command/run`), passing a redacted workbook snapshot ONLY if the
    /// package has consented read permission, and staging any returned cell patches onto a draft
    /// branch (never writing to encrypted columns).
    pub fn run_command(
        &self,
        wb: &mut Workbook,
        command_id: &str,
        form_values: &FormSubmission,
        active_sheet: Option<&str>,
    ) -> Result<CommandOutcome, RpcError> {
        let mut params = Json::Obj(vec![("command".into(), Json::Str(command_id.to_string())), ("values".into(), form_values.to_json())]);
        if self.consented_permissions.contains("read_workbook") && self.manifest.permissions.iter().any(|p| p == "read_workbook") {
            params.set("workbook", redacted_workbook_snapshot(wb, None, 10_000));
        } else if self.consented_permissions.contains("read_active_sheet") && self.manifest.permissions.iter().any(|p| p == "read_active_sheet") {
            let allowed: Vec<String> = active_sheet.map(|s| vec![s.to_string()]).unwrap_or_default();
            params.set("workbook", redacted_workbook_snapshot(wb, Some(&allowed), 10_000));
        }
        let resp = self.rpc("command/run", params)?;
        let message = resp.str_of("message").unwrap_or("명령을 실행했습니다").to_string();
        let patches_arr = resp.get("patches").and_then(Json::as_arr).map(|a| a.to_vec()).unwrap_or_default();
        if patches_arr.is_empty() {
            return Ok(CommandOutcome { message, staged_branch: None, patch_count: 0 });
        }
        self.require_permission("write_draft", "command/run")?;
        let mut overlay = std::collections::BTreeMap::new();
        for p in &patches_arr {
            let (Some(sh), Some(a1), Some(val)) = (p.str_of("sheet"), p.str_of("cell"), p.str_of("value")) else { continue };
            let Some(at) = CellCoord::from_a1(a1) else { continue };
            // Never allow an external process to modify an encrypted column
            if wb.sheet(sh).is_some_and(|s| s.is_encrypted(at.col)) {
                return Err(RpcError::PermissionDenied(format!("external package '{}' cannot patch encrypted column {sh}!{a1}", self.manifest.id)));
            }
            let state = if val.is_empty() {
                RawCellState::default()
            } else {
                RawCellState { exists: true, is_formula: val.starts_with('=') && val.len() > 1, raw_input: val.to_string(), value: Value::text(val) }
            };
            overlay.insert((sh.to_string(), at), state);
        }
        if overlay.is_empty() {
            return Ok(CommandOutcome { message, staged_branch: None, patch_count: 0 });
        }
        let base_branch = format!("draft/ext-{}-{command_id}", self.manifest.id.replace('.', "-"));
        let mut branch = base_branch.clone();
        let mut suffix = 2usize;
        while wb.history.staging(&branch).is_some() {
            branch = format!("{base_branch}-{suffix}");
            suffix += 1;
        }
        let count = overlay.len();
        wb.history
            .create_staging(StagingBranch {
                name: branch.clone(),
                author: format!("ext:{}", self.manifest.id),
                description: format!("Extension {} command {}", self.manifest.id, command_id),
                capability_token_id: format!("ext:{}", self.manifest.id),
                rationale: message.clone(),
                overlay,
                ..Default::default()
            })
            .map_err(RpcError::Remote)?;
        Ok(CommandOutcome { message, staged_branch: Some(branch), patch_count: count })
    }

    /// Calls `format/import` to convert custom file bytes into a new sheet grid.
    pub fn import_format(&self, extension: &str, bytes: &[u8]) -> Result<(String, Vec<Vec<String>>), RpcError> {
        self.require_permission("import_format", "format/import")?;
        let params = Json::Obj(vec![("extension".into(), Json::Str(extension.to_string())), ("data_hex".into(), Json::Str(to_hex(bytes)))]);
        let resp = self.rpc("format/import", params)?;
        let sheet = resp.str_of("sheet").unwrap_or("Imported").to_string();
        let rows: Vec<Vec<String>> = resp
            .get("rows")
            .and_then(Json::as_arr)
            .unwrap_or(&[])
            .iter()
            .map(|r| r.as_arr().unwrap_or(&[]).iter().map(|c| json_to_value(c).display()).collect())
            .collect();
        Ok((sheet, rows))
    }

    /// Calls `format/export` with redacted sheet values to obtain exported file bytes.
    pub fn export_format(&self, wb: &Workbook, sheet: &str, extension: &str) -> Result<Vec<u8>, RpcError> {
        self.require_permission("export_format", "format/export")?;
        let snap = redacted_workbook_snapshot(wb, Some(&[sheet.to_string()]), 100_000);
        let params =
            Json::Obj(vec![("extension".into(), Json::Str(extension.to_string())), ("sheet".into(), Json::Str(sheet.to_string())), ("workbook".into(), snap)]);
        let resp = self.rpc("format/export", params)?;
        let hex = resp.str_of("data_hex").ok_or_else(|| RpcError::Protocol("format/export response missing 'data_hex'".into()))?;
        from_hex(hex).ok_or_else(|| RpcError::Protocol("format/export returned invalid hex".into()))
    }
}

impl FunctionProvider for ProcessPackageHost {
    fn package(&self) -> &str {
        &self.provider_pkg_id
    }

    fn functions(&self) -> &[FunctionInfo] {
        &self.infos
    }

    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        let export = self.pure_exports.get(name).or_else(|| self.pure_exports.get(&name.to_ascii_uppercase()))?;
        let mut vals = Vec::with_capacity(args.len());
        for a in args {
            let v = ev.eval(a);
            if v.error().is_some() {
                return Some(v);
            }
            vals.push(v);
        }
        let mut out = self.call_functions_batch(&[(export.as_str(), vals)]);
        Some(out.pop().unwrap_or_else(|| Value::err(ErrorCode::NA)))
    }
}

/// Helper for building external process extension binaries: serves JSON-RPC over stdin/stdout
/// using the exact same framing as `aegis-mcp` (`aegis_core::rpc::serve_stdio`).
pub fn serve_extension_stdio(
    input: impl std::io::BufRead,
    output: impl std::io::Write,
    handler: impl Fn(&str, &Json) -> Result<Json, String>,
) -> std::io::Result<()> {
    aegis_core::rpc::serve_stdio(input, output, move |raw| {
        let req = match Json::parse(raw) {
            Ok(j) => j,
            Err(e) => {
                return Json::Obj(vec![
                    ("jsonrpc".into(), Json::Str("2.0".into())),
                    ("id".into(), Json::Null),
                    ("error".into(), Json::Obj(vec![("code".into(), Json::Int(-32700)), ("message".into(), Json::Str(format!("Parse error: {e}")))])),
                ])
                .dump();
            }
        };
        let Some(id) = req.get("id").cloned() else { return String::new() };
        let Some(method) = req.str_of("method") else {
            return Json::Obj(vec![
                ("jsonrpc".into(), Json::Str("2.0".into())),
                ("id".into(), id),
                ("error".into(), Json::Obj(vec![("code".into(), Json::Int(-32600)), ("message".into(), Json::Str("Missing method".into()))])),
            ])
            .dump();
        };
        let empty = Json::obj();
        let params = req.get("params").unwrap_or(&empty);
        match handler(method, params) {
            Ok(result) => Json::Obj(vec![("jsonrpc".into(), Json::Str("2.0".into())), ("id".into(), id), ("result".into(), result)]).dump(),
            Err(msg) => Json::Obj(vec![
                ("jsonrpc".into(), Json::Str("2.0".into())),
                ("id".into(), id),
                ("error".into(), Json::Obj(vec![("code".into(), Json::Int(-32000)), ("message".into(), Json::Str(msg))])),
            ])
            .dump(),
        }
    })
}

/// Loads an installed process package from `dir` as a [`ProcessPackageHost`].
pub fn load_process_host(pkg: &crate::store::InstalledPackage) -> Result<Arc<ProcessPackageHost>, String> {
    if pkg.manifest.kind != BundleKind::Process {
        return Err(format!("package '{}' is not a process package", pkg.manifest.id));
    }
    let exe: PathBuf = pkg.entry_path();
    if !Path::new(&exe).exists() {
        return Err(format!("extension executable not found: {}", exe.display()));
    }
    ProcessPackageHost::new(pkg.manifest.clone(), exe, pkg.consented_permissions.clone())
}
