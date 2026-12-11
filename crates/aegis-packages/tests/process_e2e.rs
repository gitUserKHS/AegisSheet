//! End-to-end external process package test (Stage 4).
//! When invoked with `--aegis-extension`, this binary acts as a real child extension server over
//! stdio JSON-RPC (reusing `aegis_core::rpc::serve_stdio`). Otherwise it runs the test suite
//! spawning itself as a real child process!

use aegis_core::formula::registry::{self, FunctionProvider, FunctionRegistry};
use aegis_core::json::Json;
use aegis_core::wasm::WasmAbi;
use aegis_core::{Value, Workbook};
use aegis_packages::forms::{FormField, FormSpec, FormSubmission};
use aegis_packages::manifest::{BundleKind, ManifestCommand, ManifestFormat, ManifestFunction, PackageManifest};
use aegis_packages::process_pkg::{serve_extension_stdio, ProcessConfig, ProcessPackageHost, EXTENSION_PROTOCOL_VERSION, REDACTED_ENCRYPTED};
use aegis_security::{from_hex, to_hex, KeyStore};
use std::collections::BTreeMap;
use std::time::Duration;

fn run_extension_server() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let _ = serve_extension_stdio(stdin.lock(), stdout.lock(), |method, params| match method {
        "initialize" => {
            Ok(Json::Obj(vec![("protocolVersion".into(), Json::Str(EXTENSION_PROTOCOL_VERSION.into())), ("name".into(), Json::Str("Demo Ext".into()))]))
        }
        "functions/call" => {
            let calls = params.get("calls").and_then(Json::as_arr).ok_or("missing calls")?;
            let mut results = Vec::with_capacity(calls.len());
            for c in calls {
                let func = c.str_of("func").unwrap_or("");
                let args = c.get("args").and_then(Json::as_arr).unwrap_or(&[]);
                match func {
                    "triple" => {
                        let x = args.first().and_then(Json::as_f64).unwrap_or(0.0);
                        results.push(Json::Num(x * 3.0));
                    }
                    "slow_hang" => {
                        std::thread::sleep(Duration::from_millis(600));
                        results.push(Json::Num(1.0));
                    }
                    _ => results.push(Json::Obj(vec![("error".into(), Json::Str("#NAME?".into()))])),
                }
            }
            Ok(Json::Obj(vec![("results".into(), Json::Arr(results))]))
        }
        "form/describe" => {
            let spec = FormSpec {
                title: "외부 보고서".into(),
                ok_label: "실행".into(),
                fields: vec![
                    FormField::Text { key: "tag".into(), label: "태그".into(), default: "OK".into(), password: false },
                    FormField::Check { key: "apply".into(), label: "초안 생성".into(), default: true },
                ],
            };
            Ok(spec.to_json())
        }
        "command/run" => {
            // Confirm that any encrypted column arrived redacted
            let wb_dump = params.get("workbook").map(Json::dump).unwrap_or_default();
            if wb_dump.contains("SECRET-SSN-999") {
                return Err("SECURITY FAILURE: plaintext secret leaked to extension!".into());
            }
            let tag = params.get("values").and_then(|v| v.str_of("tag")).unwrap_or("NONE");
            let saw_redacted = wb_dump.contains(REDACTED_ENCRYPTED);
            Ok(Json::Obj(vec![
                ("message".into(), Json::Str(format!("tag={tag},redacted={saw_redacted}"))),
                (
                    "patches".into(),
                    Json::Arr(vec![Json::Obj(vec![
                        ("sheet".into(), Json::Str("Sheet1".into())),
                        ("cell".into(), Json::Str("C1".into())),
                        ("value".into(), Json::Str(format!("ext:{tag}"))),
                    ])]),
                ),
            ]))
        }
        "format/import" => {
            let hex = params.str_of("data_hex").ok_or("missing data_hex")?;
            let bytes = from_hex(hex).ok_or("bad hex")?;
            let text = String::from_utf8_lossy(&bytes);
            let rows: Vec<Json> = text.lines().map(|l| Json::Arr(l.split('|').map(|c| Json::Str(c.to_string())).collect())).collect();
            Ok(Json::Obj(vec![("sheet".into(), Json::Str("PipeData".into())), ("rows".into(), Json::Arr(rows))]))
        }
        "format/export" => {
            let snap = params.get("workbook").ok_or("missing workbook")?;
            let out = snap.dump();
            Ok(Json::Obj(vec![("data_hex".into(), Json::Str(to_hex(out.as_bytes())))]))
        }
        other => Err(format!("unknown method {other}")),
    });
}

fn demo_manifest() -> PackageManifest {
    PackageManifest {
        id: "demo.proc".into(),
        name: "Demo Process Extension".into(),
        version: "1.0.0".into(),
        publisher: "Test".into(),
        public_key: None,
        requires_core: "2.0.0".into(),
        kind: BundleKind::Process,
        entry: "bin/demo.exe".into(),
        functions: vec![
            ManifestFunction {
                name: "DEMO.TRIPLE".into(),
                export: "triple".into(),
                abi: WasmAbi::Float64,
                category: "external".into(),
                params: "x".into(),
                summary: "Multiplies x by 3".into(),
                example: Some("=DEMO.TRIPLE(7)".into()),
                returns: Some("number".into()),
                pure: true,
            },
            ManifestFunction {
                name: "DEMO.IMPURE".into(),
                export: "triple".into(),
                abi: WasmAbi::Float64,
                category: "external".into(),
                params: "x".into(),
                summary: "Should NOT be registered because pure=false".into(),
                example: None,
                returns: None,
                pure: false,
            },
            ManifestFunction {
                name: "DEMO.SLOW".into(),
                export: "slow_hang".into(),
                abi: WasmAbi::Float64,
                category: "external".into(),
                params: "".into(),
                summary: "Sleeps past timeout".into(),
                example: None,
                returns: None,
                pure: true,
            },
        ],
        commands: vec![ManifestCommand { id: "report".into(), label: "외부 보고서".into(), has_form: true }],
        formats: vec![ManifestFormat { extension: "pipe".into(), label: "Pipe Table".into(), import: true, export: true }],
        permissions: vec!["read_active_sheet".into(), "write_draft".into(), "import_format".into(), "export_format".into()],
        sha256: BTreeMap::new(),
    }
}

fn main() {
    if std::env::args().any(|a| a == "--aegis-extension") {
        run_extension_server();
        return;
    }

    let exe = std::env::current_exe().expect("current_exe");
    let cfg = ProcessConfig { executable: exe, extra_args: vec!["--aegis-extension".into()], timeout: Duration::from_millis(250) };
    let host = ProcessPackageHost::with_config(
        demo_manifest(),
        cfg,
        vec!["read_active_sheet".into(), "write_draft".into(), "import_format".into(), "export_format".into()],
    )
    .expect("host");

    // 1. Only pure: true functions are registered!
    let fns: Vec<&str> = host.functions().iter().map(|f| f.name.as_ref()).collect();
    assert!(fns.contains(&"DEMO.TRIPLE") && fns.contains(&"DEMO.SLOW"));
    assert!(!fns.contains(&"DEMO.IMPURE"), "impure external functions must not be allowed in formulas");

    // 2. Batched functions/call + deterministic cache
    let batch = host.call_functions_batch(&[("triple", vec![Value::num(4.0)]), ("triple", vec![Value::num(10.0)])]);
    assert_eq!((batch[0].display(), batch[1].display()), ("12".into(), "30".into()));
    let audit_before_cache = host.audit_snapshot().entries().len();
    let batch_cached = host.call_functions_batch(&[("triple", vec![Value::num(4.0)]), ("triple", vec![Value::num(10.0)])]);
    assert_eq!((batch_cached[0].display(), batch_cached[1].display()), ("12".into(), "30".into()));
    assert_eq!(host.audit_snapshot().entries().len(), audit_before_cache, "identical arguments must hit cache without RPC");

    // 3. Formula evaluation through FunctionRegistry
    let mut reg = FunctionRegistry::core_only();
    reg.register(host.clone());
    let mut wb = Workbook::with_registry(reg);
    wb.set_a1("Sheet1", "A1", "=DEMO.TRIPLE(14)").unwrap();
    wb.set_a1("Sheet1", "B1", "SECRET-SSN-999").unwrap();
    wb.recalc();
    assert_eq!(wb.value_a1("Sheet1", "A1").display(), "42");

    // 4. Encrypt column B and verify command/run redacts it and stages edits as a draft branch!
    if aegis_security::sys::available() {
        let mut ks = KeyStore::new();
        ks.create_key("pii", "long passphrase", aegis_security::keystore::MIN_KDF_ITERATIONS).unwrap();
        ks.encrypt_column(&mut wb, "Sheet1", 1, "pii").unwrap();
    } else {
        wb.sheet_mut("Sheet1").unwrap().column_mut(1).encrypted = true;
    }
    let spec = host.describe_form("report").expect("form/describe");
    assert_eq!(spec.title, "외부 보고서");
    let mut sub = FormSubmission::default();
    sub.values.insert("tag".into(), Json::Str("Q4".into()));
    let outcome = host.run_command(&mut wb, "report", &sub, Some("Sheet1")).expect("command/run");
    assert!(outcome.message.contains("tag=Q4") && outcome.message.contains("redacted=true"), "{}", outcome.message);
    assert_eq!(outcome.patch_count, 1);
    assert!(outcome.staged_branch.as_deref().unwrap().starts_with("draft/ext-demo-proc-"));

    // 5. format/import and format/export (export also redacts encrypted column!)
    let (sh_name, rows) = host.import_format("pipe", b"a|b\n1|2\n").expect("format/import");
    assert_eq!(sh_name, "PipeData");
    assert_eq!(rows, vec![vec!["a", "b"], vec!["1", "2"]]);
    let exported = host.export_format(&wb, "Sheet1", "pipe").expect("format/export");
    let exported_text = String::from_utf8(exported).unwrap();
    assert!(!exported_text.contains("SECRET-SSN-999") && exported_text.contains(REDACTED_ENCRYPTED));

    // 6. Timeout produces #N/A + diagnostic message
    registry::clear_message();
    let mut wb2 = Workbook::with_registry(FunctionRegistry::with_providers([host.clone() as std::sync::Arc<dyn FunctionProvider>]));
    wb2.set_a1("Sheet1", "A1", "=DEMO.SLOW()").unwrap();
    wb2.recalc();
    assert_eq!(wb2.value_a1("Sheet1", "A1").display(), "#N/A");
    assert!(registry::last_message().is_some_and(|m| m.contains("timed out")));

    // 7. Audit log SHA-256 hash chain verifies cleanly
    let audit = host.audit_snapshot();
    assert!(audit.entries().len() >= 5);
    assert!(audit.verify());

    println!("process_e2e: all 7 Stage 4 end-to-end assertions passed!");
}
