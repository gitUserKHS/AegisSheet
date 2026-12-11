//! Sandboxed WASM function package provider (`package = "wasm:<id>"`).
//! Registers every function declared in `manifest.json` directly into `FunctionRegistry`, so
//! users write `=ACME.SCALE2(A1:B2)` just like built-in functions while execution remains fully
//! isolated (fuel-metered, bounded linear memory, zero host imports).

use crate::manifest::{BundleKind, ManifestFunction, PackageManifest};
use aegis_core::formula::eval::Evaluator;
use aegis_core::formula::parser::Expr;
use aegis_core::formula::registry::{set_message, FunctionInfo, FunctionProvider};
use aegis_core::value::{ErrorCode, Value};
use aegis_core::wasm::{WasmAbi, WasmPolicy, WasmSandbox};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

pub struct WasmPackageProvider {
    package_id: String,
    module_name: String,
    sandbox: WasmSandbox,
    infos: Vec<FunctionInfo>,
    /// UPPERCASE function name -> (export name, ABI)
    dispatch: HashMap<String, (String, WasmAbi)>,
}

impl WasmPackageProvider {
    /// Builds and validates a `WasmPackageProvider` from a parsed manifest and its `module.wasm` bytes.
    pub fn load(manifest: &PackageManifest, wasm_bytes: &[u8], policy: WasmPolicy) -> Result<Arc<WasmPackageProvider>, String> {
        if manifest.kind != BundleKind::Wasm {
            return Err(format!("package '{}' is not a WASM package", manifest.id));
        }
        let mut sandbox = WasmSandbox::default();
        sandbox.policy = policy;
        sandbox.register_module(&manifest.id, wasm_bytes)?;
        let module = sandbox.module(&manifest.id).ok_or("failed to load WASM module")?;

        let pkg_id = manifest.provider_package_id();
        let mut infos = Vec::with_capacity(manifest.functions.len());
        let mut dispatch = HashMap::with_capacity(manifest.functions.len());
        for f in &manifest.functions {
            if !module.exports.keys().any(|k| k.eq_ignore_ascii_case(&f.export)) {
                return Err(format!("WASM package '{}' does not export function '{}' (for {})", manifest.id, f.export, f.name));
            }
            infos.push(info_from_manifest(&pkg_id, f));
            dispatch.insert(f.name.to_ascii_uppercase(), (f.export.clone(), f.abi));
        }
        Ok(Arc::new(WasmPackageProvider { package_id: pkg_id, module_name: manifest.id.clone(), sandbox, infos, dispatch }))
    }
}

fn info_from_manifest(pkg_id: &str, f: &ManifestFunction) -> FunctionInfo {
    FunctionInfo {
        name: Cow::Owned(f.name.to_ascii_uppercase()),
        package: Cow::Owned(pkg_id.to_string()),
        category: Cow::Owned(f.category.clone()),
        params: Cow::Owned(f.params.clone()),
        summary: Cow::Owned(f.summary.clone()),
        example: f.example.clone().map(Cow::Owned),
        returns: f.returns.clone().map(Cow::Owned),
        pure: true,
    }
}

impl FunctionProvider for WasmPackageProvider {
    fn package(&self) -> &str {
        &self.package_id
    }

    fn functions(&self) -> &[FunctionInfo] {
        &self.infos
    }

    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        let (export, abi) = self.dispatch.get(name).or_else(|| self.dispatch.get(&name.to_ascii_uppercase()))?;
        let mut vals = Vec::with_capacity(args.len());
        for a in args {
            let v = match abi {
                WasmAbi::ArrayF64 => ev.eval(a),
                WasmAbi::Float64 | WasmAbi::Decimal128Scaled => ev.scalar(a),
            };
            if v.error().is_some() {
                return Some(v);
            }
            vals.push(v);
        }
        let res = self.sandbox.call(&self.module_name, export, &vals, *abi, 0);
        if !res.ok {
            if !res.error.is_empty() {
                set_message(&res.error);
            }
            return Some(Value::err(if res.limit_exceeded { ErrorCode::WasmLimit } else { ErrorCode::WasmTrap }));
        }
        Some(res.to_value())
    }
}
