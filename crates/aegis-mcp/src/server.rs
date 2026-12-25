//! MCP server: JSON-RPC 2.0 (`initialize`, `ping`, `tools/list`, `tools/call`,
//! `resources/list`, `resources/read`) over newline-delimited or Content-Length framed stdio,
//! a Windows named pipe or a Unix socket. The workbook tools' names, arguments and result
//! shapes match the C++ `aegis_mcp_server`; the help tools (`get_guide`, `list_functions`,
//! `describe_function`, `try_formula`) and the `instructions` sent on `initialize` are new in
//! 2.0.1 and are listed first, so an agent meeting the server finds them before anything else.

use crate::gatekeeper::{error_obj, obj, s, CapabilityToken, CellPatch, Gatekeeper};
use crate::help;
use aegis_core::json::Json;
use aegis_core::value::parse_input;
use aegis_core::{CellCoord, Value};
use std::io::{BufRead, Write};
use std::sync::Mutex;

pub const PROTOCOL_VERSION: &str = "2024-11-05";
/// Largest single request accepted on any transport.
pub const MAX_REQUEST_BYTES: usize = 8 * 1024 * 1024;

type Persist = Box<dyn Fn(&Gatekeeper) -> Result<(), String> + Send + Sync>;
type SyncIn = Box<dyn Fn(&mut Gatekeeper) + Send + Sync>;

pub struct McpServer {
    pub gatekeeper: Mutex<Gatekeeper>,
    pub token: CapabilityToken,
    /// saves the workbook after a change (applied edits and staged drafts alike)
    persist: Option<Persist>,
    /// brings the workbook up to date before a request (a host app that edits it too)
    sync_in: Option<SyncIn>,
}

fn rpc_result(id: &Json, result: Json) -> Json {
    obj(vec![("jsonrpc", s("2.0")), ("id", id.clone()), ("result", result)])
}

fn rpc_error(id: &Json, code: i64, message: &str) -> Json {
    obj(vec![("jsonrpc", s("2.0")), ("id", id.clone()), ("error", obj(vec![("code", Json::Int(code)), ("message", s(message))]))])
}

fn tool_response(payload: Json, is_error: bool) -> Json {
    let text = obj(vec![("type", s("text")), ("text", s(&payload.dump_pretty(2)))]);
    obj(vec![("content", Json::Arr(vec![text])), ("isError", Json::Bool(is_error)), ("structuredContent", payload)])
}

/// A tool result whose text is Markdown meant to be read as is (not a JSON dump).
fn text_response(text: &str, is_error: bool) -> Json {
    let item = obj(vec![("type", s("text")), ("text", s(text))]);
    obj(vec![("content", Json::Arr(vec![item])), ("isError", Json::Bool(is_error))])
}

fn prop(ty: &str, desc: &str) -> Json {
    obj(vec![("type", s(ty)), ("description", s(desc))])
}

fn tool(name: &str, desc: &str, props: Vec<(&str, Json)>, required: &[&str]) -> Json {
    let schema = obj(vec![("type", s("object")), ("properties", obj(props)), ("required", Json::Arr(required.iter().map(|r| s(r)).collect()))]);
    obj(vec![("name", s(name)), ("description", s(desc)), ("inputSchema", schema)])
}

/// Strict JSON-Schema clients reject an array property without `items`.
fn patch_array(desc: &str) -> Json {
    let value = obj(vec![
        ("type", Json::Arr(vec![s("string"), s("number"), s("boolean")])),
        ("description", s("New cell input: text, a number, a boolean or a formula starting with =")),
    ]);
    let item = obj(vec![
        ("type", s("object")),
        ("properties", obj(vec![("sheet", prop("string", "Sheet name")), ("cell", prop("string", "A1 address")), ("value", value)])),
        ("required", Json::Arr(vec![s("sheet"), s("cell"), s("value")])),
    ]);
    let mut arr = prop("array", desc);
    arr.set("items", item);
    arr
}

/// The `params` object of the db tools, typed like cell input.
fn parameters(args: &Json) -> Result<Vec<(String, Value)>, String> {
    match args.get("params") {
        None | Some(Json::Null) => Ok(Vec::new()),
        Some(Json::Obj(items)) => items
            .iter()
            .map(|(k, v)| {
                let value = match v {
                    Json::Null => Value::Empty,
                    Json::Bool(b) => Value::Bool(*b),
                    Json::Int(i) => Value::int(*i),
                    Json::Num(x) => Value::num(*x),
                    Json::Str(t) => parse_input(t),
                    _ => return Err(format!("parameter '{k}' must be a number, string, boolean or null")),
                };
                Ok((k.clone(), value))
            })
            .collect(),
        Some(_) => Err("'params' must be an object of name: value".into()),
    }
}

pub fn tools_list() -> Json {
    let sheet_cell = || vec![("sheet", prop("string", "Sheet name")), ("cell", prop("string", "A1 coordinate (e.g. E1)"))];
    let mut lineage = sheet_cell();
    lineage.push(("max_depth", prop("integer", "Levels to follow in each direction (1-16, default 6)")));
    let mut wasm_args = prop("array", "Numeric arguments");
    wasm_args.set("items", obj(vec![("type", s("number"))]));
    let tools = vec![
        tool(
            "get_guide",
            "START HERE if you are new to AegisSheet: how to address cells, the rules for proposing edits (drafts a person approves), every tool, and how to write STEM formulas (equations, parameters, distributions) with tested examples. Returns Markdown.",
            vec![("topic", prop("string", "Optional: only the guide sections whose heading contains this word, e.g. STEM, tools, addresses, session"))],
            &[],
        ),
        tool(
            "list_functions",
            "Lists the formula functions across visible packages: STEM (62), Economics (11), DB (5), BI (6), installed WASM packages, and ~230 Excel-compatible spreadsheet functions. Filter by category, package ID, or a search word.",
            vec![
                (
                    "category",
                    prop(
                        "string",
                        "Optional: package ID (stem, econ, db, bi) or category (linear algebra, differential equations, Monte Carlo, finance, optimization, calculus, sensitivity, statistics, structures, Econometrics, Database, BI, or spreadsheet)",
                    ),
                ),
                ("search", prop("string", "Optional: keep names or signatures containing this text, e.g. ODE, ECON, DB, BI, lookup")),
            ],
            &[],
        ),
        tool(
            "describe_function",
            "Explains one function: signature (optional arguments in [brackets]), package, category, what it returns, and for package functions a tested example formula together with that example's actual result.",
            vec![("name", prop("string", "Function name, e.g. ODE.SOLVE, ECON.ARIMA, DB.LOOKUP, BI.GROWTH, XLOOKUP"))],
            &["name"],
        ),
        tool(
            "try_formula",
            "Evaluates a formula in an empty scratch workbook (never the session workbook) and returns the result grid, its shape, and for failures the reason (e.g. 'matrix is singular'). Use it to get a STEM call right before proposing it for a cell. Cell references see only the empty scratch sheet: pass inputs as literals such as {1,2;3,4} or \"k=4, m=1\".",
            vec![
                ("formula", prop("string", "Formula, with or without the leading =, e.g. =ODE.FINAL(\"dx/dt = -k*x\", \"x=1\", 5, 0.1, \"RK4\", \"k=0.5\")")),
                ("max_rows", prop("integer", "Rows of the result to return (1-200, default 20)")),
                ("max_cols", prop("integer", "Columns of the result to return (1-50, default 12)")),
            ],
            &["formula"],
        ),
        tool(
            "get_schema",
            "Token-efficient semantic schema summary: column names, strong types, units, stats, and DAG topology.",
            vec![("sheet", prop("string", "Optional sheet name filter"))],
            &[],
        ),
        tool(
            "read_range",
            "Reads a bounded cell range with AEAD encrypted column redaction and prompt-injection scanning.",
            vec![
                ("sheet", prop("string", "Sheet name")),
                ("start_row", prop("integer", "0-based start row")),
                ("start_col", prop("integer", "0-based start column")),
                ("end_row", prop("integer", "0-based end row")),
                ("end_col", prop("integer", "0-based end column")),
            ],
            &["sheet"],
        ),
        tool(
            "query_sql",
            "Executes a read-only SQL query over sheets with encrypted column side-channel protection and type-safe mixed-column comparison/sorting.",
            vec![(
                "sql",
                prop(
                    "string",
                    "SQL SELECT/JOIN/WHERE/GROUP BY/ORDER BY/LIMIT query over sheets (supports ISNUMERIC(col), TRY_CAST(col AS NUMBER), type-safe mixed-column comparisons, and + - * / on columns and aggregates). Columns go by title or letter; a title row is not counted as a record.",
                ),
            )],
            &["sql"],
        ),
        tool(
            "db_query",
            "Access-style query over sheets as tables (package db): SELECT with joins, subqueries, window functions, TOP n, #date#, &, LIKE '*', Nz/Format/Left/Mid, parameters, saved query names, and crosstabs (TRANSFORM Sum(x) SELECT ... GROUP BY ... PIVOT col). get_schema lists the DB tables and saved queries. Text goes in quotes ('..' or \"..\"), names with spaces in [..]; Yes is -1 (WHERE active = True). DLookup/DCount/DSum and > ALL (SELECT ..) work. Encrypted values read as ****.",
            vec![
                ("sql", prop("string", "One query, or the name of a saved query")),
                ("params", prop("object", "Optional parameter values, e.g. {\"MinAmount\": 100000} for :MinAmount or a PARAMETERS clause")),
            ],
            &["sql"],
        ),
        tool(
            "db_write",
            "Access-style action query (INSERT / UPDATE / DELETE, also with subqueries) on a DB table. Keys, relationships (cascade rules) and types are checked first; the cell edits then become a draft like propose_batch_patch.",
            vec![
                ("sql", prop("string", "One action query, or the name of a saved action query")),
                ("params", prop("object", "Optional parameter values")),
                ("rationale", prop("string", "Optional rationale recorded in the audit log")),
            ],
            &["sql"],
        ),
        tool(
            "run_stata",
            "Runs Stata-syntax commands (package stata): use/generate/egen/collapse/reshape/merge, summarize, tabulate, regress (robust, cluster), ivregress, logit, probit, poisson, nbreg, glm, tobit, qreg, xtreg, mixed, arima, predict, test, margins, bootstrap, matrix, program define ... end. No Mata, weights or svy. Data comes from the current sheet or `import excel using \"workbook\", sheet(\"Name\") firstrow`. No file access. Writes to existing sheets become a draft; new sheets and graphs are not created.",
            vec![
                ("code", prop("string", "Commands, one per line")),
                ("sheet", prop("string", "Sheet the data is taken from (default: the first)")),
                ("rationale", prop("string", "Optional rationale recorded in the audit log")),
            ],
            &["code"],
        ),
        tool(
            "run_matlab",
            "Runs MATLAB-syntax code (package matlab): matrices, A\\b, linear algebra, statistics, fitting, fft, ode45, fzero, fminsearch, text, tables (T(rows, vars), joins), struct arrays, containers.Map, arrays of any number of dimensions, functions and loops. No classdef or toolboxes. Read sheets with readmatrix('Sheet1!A1:C10'), write with writematrix(M, 'Sheet1!E1'). No file access. Writes to existing sheets become a draft; new sheets and plots are not created.",
            vec![
                ("code", prop("string", "MATLAB code")),
                ("sheet", prop("string", "Sheet that ranges without a sheet name refer to (default: the first)")),
                ("rationale", prop("string", "Optional rationale recorded in the audit log")),
            ],
            &["code"],
        ),
        tool("inspect_dag", "Inspects upstream precedents and downstream dependents in the formula DAG.", sheet_cell(), &["sheet", "cell"]),
        tool(
            "inspect_formula_lineage",
            "Formula X-Ray: precedent and dependent trees (ranges expanded to the formulas inside them), the reference-cycle path through the cell, and per-cell last recalculation time in microseconds with the slowest 5% flagged as bottlenecks. Encrypted values are masked as ****.",
            lineage,
            &["sheet", "cell"],
        ),
        tool(
            "debug_formula",
            "Runs a step-by-step evaluation trace on a formula cell (every sub-expression with the value it produced).",
            vec![("sheet", prop("string", "Sheet name")), ("cell", prop("string", "A1 formula cell coordinate"))],
            &["sheet", "cell"],
        ),
        tool(
            "simulate_proposal",
            "Dry-run impact preview: simulates direct edits and all cascaded downstream formula recalculations (Before -> After + Delta) on an overlay without mutating the workbook or creating a staging branch.",
            vec![
                ("description", prop("string", "Optional label for the dry-run simulation")),
                ("rationale", prop("string", "Optional rationale recorded in the audit log")),
                ("patches", patch_array("Array of {sheet, cell, value} candidate patch items")),
            ],
            &["patches"],
        ),
        tool(
            "propose_batch_patch",
            "Validates a batch of edits. The host approval setting determines whether it is staged for review or applied immediately.",
            vec![
                ("branch_name", prop("string", "Draft branch name (prefixed with draft/)")),
                ("description", prop("string", "Human-readable explanation of proposed edits")),
                ("rationale", prop("string", "Optional business/audit rationale recorded on commit")),
                ("patches", patch_array("Array of {sheet, cell, value} atomic patch items")),
            ],
            &["description", "patches"],
        ),
        tool(
            "get_staging_diff",
            "Computes Git-style cell and cascaded formula diff between main and a staging branch.",
            vec![("branch_name", prop("string", "Staging branch name"))],
            &["branch_name"],
        ),
        tool(
            "list_audit_log",
            "Returns the SHA-256 hash-chained immutable audit log and verification status.",
            vec![("limit", prop("integer", "Max recent audit entries to return"))],
            &[],
        ),
        tool(
            "get_scientific_briefing",
            "Token-efficient scientific data briefing: 3-Layer schema provenance, ColumnProfile (missing %, distinct, 5-number summary, IQR/MAD outliers, top-5), duplicate clusters, Pearson correlations, and bloat summary. Encrypted columns are always masked as ****.",
            vec![("sheet", prop("string", "Sheet name to profile and brief"))],
            &["sheet"],
        ),
        tool(
            "tidy_sheet",
            "Non-destructive 3-Layer Tidy Data normalization: skips title rows, flattens merged/multi-row headers, separates subtotals, unpivots wide period columns, marks source as read-only RawSnapshot, and builds _Tidy_<Sheet> + _Digest_<Sheet> with Decimal128 subtotal reconciliation.",
            vec![
                ("sheet", prop("string", "Source sheet name to analyze or normalize")),
                ("dry_run", prop("boolean", "If true, only analyze layout and return suggested TidyRecipe without modifying the workbook (works in read-only mode)")),
                ("recipe_json", prop("string", "Optional TidyRecipe JSON from a prior dry_run or template; omitted = auto-detect")),
            ],
            &["sheet"],
        ),
        tool(
            "import_xlsx",
            "Adds the sheets of an Excel (.xlsx/.xlsm) file to the workbook, with ZIP bomb, zip-slip and XXE guards. A sheet whose name is taken is added under a new name (see `sheets` and `warnings`); nothing existing is overwritten.",
            vec![
                ("path", prop("string", "Absolute or relative path to a local .xlsx or .xlsm Excel workbook")),
                ("replace_workbook", prop("boolean", "If true, replaces the whole workbook instead (default false). Refused unless the host applies changes automatically, and always while a column is encrypted")),
            ],
            &["path"],
        ),
        tool(
            "run_wasm_udf",
            "Executes a sandboxed fuel-metered WebAssembly UDF if permitted by capability token.",
            vec![("module", prop("string", "Registered WASM module name")), ("func", prop("string", "Exported function name")), ("args", wasm_args)],
            &["module", "func"],
        ),
    ];
    obj(vec![("tools", Json::Arr(tools))])
}

/// Patch items accept a string, number or boolean value; null clears the cell (when the token
/// allows deletes). Numbers keep their exact text.
fn parse_patches(arr: Option<&Json>) -> Result<Vec<CellPatch>, String> {
    let items = arr.and_then(Json::as_arr).ok_or("Missing 'patches' array")?;
    let mut out = Vec::with_capacity(items.len());
    for p in items {
        let (Some(sheet), Some(cell), Some(v)) = (p.str_of("sheet"), p.str_of("cell"), p.get("value")) else {
            return Err("Each patch requires {sheet, cell, value}".into());
        };
        let text = match v {
            Json::Str(t) => t.clone(),
            Json::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            Json::Int(i) => i.to_string(),
            Json::Num(x) => format!("{x}"),
            Json::Raw(r) => r.clone(),
            Json::Null => String::new(),
            _ => return Err("Patch value must be a string, number, boolean or null".into()),
        };
        let at = CellCoord::from_a1(cell).ok_or_else(|| format!("Invalid cell coordinate: {cell}"))?;
        out.push(CellPatch { sheet: sheet.to_string(), at, text });
    }
    Ok(out)
}

fn sheet_and_cell(args: &Json) -> Result<(String, CellCoord), Json> {
    let (Some(sheet), Some(cell)) = (args.str_of("sheet"), args.str_of("cell")) else { return Err(error_obj("Missing 'sheet' or 'cell'")) };
    let at = CellCoord::from_a1(cell).ok_or_else(|| error_obj("Invalid A1 coordinate"))?;
    Ok((sheet.to_string(), at))
}

impl McpServer {
    pub fn new(gk: Gatekeeper, token: CapabilityToken) -> McpServer {
        McpServer { gatekeeper: Mutex::new(gk), token, persist: None, sync_in: None }
    }

    pub fn set_persist(&mut self, f: impl Fn(&Gatekeeper) -> Result<(), String> + Send + Sync + 'static) {
        self.persist = Some(Box::new(f));
    }

    /// Runs `f` before every request that reads or changes the workbook, with the gatekeeper
    /// locked: a host that edits the same workbook hands over its current state here.
    pub fn set_sync_in(&mut self, f: impl Fn(&mut Gatekeeper) + Send + Sync + 'static) {
        self.sync_in = Some(Box::new(f));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Gatekeeper> {
        // a panic in one request must not take the session down: the data is still consistent
        let mut gk = self.gatekeeper.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = &self.sync_in {
            f(&mut gk);
        }
        gk
    }

    fn save(&self, gk: &Gatekeeper) -> Result<(), String> {
        match &self.persist {
            Some(f) => f(gk),
            None => Ok(()),
        }
    }

    pub fn call_tool(&self, name: &str, args: &Json) -> Json {
        // help tools: no workbook, no lock
        match name {
            "get_guide" => {
                let (text, err) = help::get_guide(args.str_of("topic"));
                return text_response(&text, err);
            }
            "list_functions" => {
                let reg = self.lock().wb.registry.clone();
                let (out, err) = help::list_functions_in(&reg, args.str_of("category"), args.str_of("search"));
                return tool_response(out, err);
            }
            "describe_function" => {
                let reg = self.lock().wb.registry.clone();
                let (out, err) = match args.str_of("name") {
                    Some(n) => help::describe_function_in(&reg, n),
                    None => (error_obj("Missing required 'name' string"), true),
                };
                return tool_response(out, err);
            }
            "try_formula" => {
                let reg = self.lock().wb.registry.clone();
                let n = |k: &str, d: i64, hi: i64| args.get(k).and_then(Json::as_i64).unwrap_or(d).clamp(1, hi) as usize;
                let (out, err) = match args.str_of("formula") {
                    Some(f) => help::evaluate_in(&reg, f, n("max_rows", 20, 200), n("max_cols", 12, 50)),
                    None => (error_obj("Missing required 'formula' string"), true),
                };
                return tool_response(out, err);
            }
            _ => {}
        }
        let tok = &self.token;
        let mut gk = self.lock();
        let (payload, err) = match name {
            "get_schema" => gk.get_schema(tok, args.str_of("sheet")),
            "read_range" => {
                let Some(sheet) = args.str_of("sheet") else { return tool_response(error_obj("Missing required 'sheet' string"), true) };
                let n = |k: &str, d: i64| args.get(k).and_then(Json::as_i64).unwrap_or(d).max(0);
                gk.read_range(tok, sheet, n("start_row", 0) as u64, n("start_col", 0) as u32, n("end_row", 50) as u64, n("end_col", 16) as u32)
            }
            "query_sql" => match args.str_of("sql") {
                Some(q) => gk.query_sql(tok, q),
                None => (error_obj("Missing 'sql'"), true),
            },
            "db_query" => match (args.str_of("sql"), parameters(args)) {
                (Some(q), Ok(p)) => gk.db_query(tok, q, &p),
                (None, _) => (error_obj("Missing 'sql'"), true),
                (_, Err(e)) => (error_obj(&e), true),
            },
            "db_write" | "run_stata" | "run_matlab" => {
                let rationale = args.str_of("rationale").unwrap_or("");
                let (mut out, err, _) = if name == "db_write" {
                    match (args.str_of("sql"), parameters(args)) {
                        (Some(q), Ok(p)) => gk.db_write(tok, q, &p, rationale),
                        (None, _) => (error_obj("Missing 'sql'"), true, false),
                        (_, Err(e)) => (error_obj(&e), true, false),
                    }
                } else {
                    match args.str_of("code") {
                        Some(code) => gk.run_script(tok, &name[4..], code, args.str_of("sheet").unwrap_or(""), rationale),
                        None => (error_obj("Missing 'code'"), true, false),
                    }
                };
                // a staged draft is saved so that it can be reviewed after this process ends
                if !err && (out.get("branch_name").is_some() || out.get("draft").is_some()) {
                    if let Err(e) = self.save(&gk) {
                        out.set("status", s("applied_in_memory_save_failed"));
                        out.set("error", s(&e));
                        return tool_response(out, true);
                    }
                }
                (out, err)
            }
            "inspect_dag" => match sheet_and_cell(args) {
                Ok((sh, at)) => gk.inspect_dag(tok, &sh, at),
                Err(e) => (e, true),
            },
            "inspect_formula_lineage" => match sheet_and_cell(args) {
                Ok((sh, at)) => {
                    let depth = args.get("max_depth").and_then(Json::as_i64).unwrap_or(6).clamp(1, 16) as usize;
                    gk.inspect_formula_lineage(tok, &sh, at, depth)
                }
                Err(e) => (e, true),
            },
            "debug_formula" => match sheet_and_cell(args) {
                Ok((sh, at)) => gk.debug_formula(tok, &sh, at),
                Err(e) => (e, true),
            },
            "simulate_proposal" => match parse_patches(args.get("patches")) {
                Ok(p) => gk.simulate_proposal(tok, args.str_of("description").unwrap_or("dry-run"), &p, args.str_of("rationale").unwrap_or("")),
                Err(e) => (error_obj(&e), true),
            },
            "propose_batch_patch" => {
                let patches = match parse_patches(args.get("patches")) {
                    Ok(p) => p,
                    Err(e) => return tool_response(error_obj(&e), true),
                };
                let desc = args.str_of("description").unwrap_or("AI proposed batch update");
                let (mut out, err, _) =
                    gk.propose_batch_patch(tok, args.str_of("branch_name").unwrap_or(""), desc, &patches, args.str_of("rationale").unwrap_or(""));
                // a staged draft is saved too: it must outlive this process to be reviewed
                if !err {
                    if let Err(e) = self.save(&gk) {
                        out.set("status", s("applied_in_memory_save_failed"));
                        out.set("error", s(&e));
                        return tool_response(out, true);
                    }
                }
                (out, err)
            }
            "get_staging_diff" => match args.str_of("branch_name") {
                Some(b) => gk.get_staging_diff(tok, b),
                None => (error_obj("Missing 'branch_name'"), true),
            },
            "list_audit_log" => gk.audit_log(args.get("limit").and_then(Json::as_i64).map_or(50, |l| l.max(1) as usize)),
            "get_scientific_briefing" => match args.str_of("sheet") {
                Some(sh) => gk.scientific_briefing(tok, sh),
                None => (error_obj("Missing required 'sheet' string"), true),
            },
            "tidy_sheet" => {
                let Some(sheet) = args.str_of("sheet") else { return tool_response(error_obj("Missing required 'sheet' string"), true) };
                let dry = args.get("dry_run").and_then(Json::as_bool).unwrap_or(false);
                let (mut out, err, changed) = gk.tidy_sheet(tok, sheet, dry, args.str_of("recipe_json").unwrap_or(""));
                if changed {
                    if let Err(e) = self.save(&gk) {
                        out.set("warning", s(&format!("Applied in memory, save failed: {e}")));
                    }
                }
                (out, err)
            }
            "import_xlsx" => {
                let Some(path) = args.str_of("path").filter(|p| !p.is_empty()) else { return tool_response(error_obj("Missing required 'path' string"), true) };
                let replace = args.get("replace_workbook").and_then(Json::as_bool).unwrap_or(false);
                let (mut out, err, changed) = gk.import_xlsx(tok, path, replace);
                if changed {
                    if let Err(e) = self.save(&gk) {
                        out.set("warning", s(&format!("Imported in memory, save failed: {e}")));
                    }
                }
                (out, err)
            }
            "run_wasm_udf" => {
                let (Some(m), Some(f)) = (args.str_of("module"), args.str_of("func")) else {
                    return tool_response(error_obj("Missing 'module' or 'func'"), true);
                };
                let nums: Vec<f64> = args.get("args").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_f64).collect();
                gk.run_wasm_udf(tok, m, f, &nums)
            }
            _ => (error_obj(&format!("Unknown MCP tool: {name}")), true),
        };
        tool_response(payload, err)
    }

    /// One JSON-RPC request; `None` for a notification (no reply).
    pub fn handle(&self, req: &Json) -> Option<Json> {
        let id = req.get("id").cloned();
        let Some(method) = req.str_of("method") else { return Some(rpc_error(&id.unwrap_or(Json::Null), -32600, "Invalid JSON-RPC request: missing method")) };
        let id = id?;
        Some(match method {
            "initialize" => rpc_result(
                &id,
                obj(vec![
                    ("protocolVersion", s(PROTOCOL_VERSION)),
                    ("capabilities", obj(vec![("tools", Json::obj()), ("resources", Json::obj())])),
                    ("serverInfo", obj(vec![("name", s("AegisSheet")), ("version", s(env!("CARGO_PKG_VERSION")))])),
                    ("instructions", s(help::INSTRUCTIONS)),
                ]),
            ),
            "ping" => rpc_result(&id, Json::obj()),
            "tools/list" => rpc_result(&id, tools_list()),
            "tools/call" => {
                let params = req.get("params");
                let Some(name) = params.and_then(|p| p.str_of("name")) else { return Some(rpc_error(&id, -32602, "tools/call requires params.name")) };
                let empty = Json::obj();
                let args = params.and_then(|p| p.get("arguments")).unwrap_or(&empty);
                rpc_result(&id, self.call_tool(name, args))
            }
            "resources/list" => {
                let r = |uri: &str, name: &str, mime: &str| obj(vec![("uri", s(uri)), ("name", s(name)), ("mimeType", s(mime))]);
                let list = vec![
                    r("aegis://guide", "Guide for AI agents (start here)", "text/markdown"),
                    r("aegis://schema", "Workbook Semantic Schema", "application/json"),
                    r("aegis://audit", "SHA-256 Audit Log", "application/json"),
                ];
                rpc_result(&id, obj(vec![("resources", Json::Arr(list))]))
            }
            "resources/read" => {
                let Some(uri) = req.get("params").and_then(|p| p.str_of("uri")) else {
                    return Some(rpc_error(&id, -32602, "resources/read requires params.uri"));
                };
                let (text, mime) = match uri {
                    "aegis://guide" => (help::get_guide(None).0, "text/markdown"),
                    "aegis://schema" => (self.lock().get_schema(&self.token, None).0.dump_pretty(2), "application/json"),
                    "aegis://audit" => (self.lock().audit_log(50).0.dump_pretty(2), "application/json"),
                    _ => return Some(rpc_error(&id, -32002, &format!("Unknown resource URI: {uri}"))),
                };
                let item = obj(vec![("uri", s(uri)), ("mimeType", s(mime)), ("text", s(&text))]);
                rpc_result(&id, obj(vec![("contents", Json::Arr(vec![item]))]))
            }
            _ => rpc_error(&id, -32601, &format!("Method not found: {method}")),
        })
    }

    /// One message as text in, the reply text out (empty for a notification).
    pub fn process(&self, text: &str) -> String {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        match Json::parse(text) {
            Ok(req) => self.handle(&req).map(|r| r.dump()).unwrap_or_default(),
            Err(e) => rpc_error(&Json::Null, -32700, &format!("Parse error: {e}")).dump(),
        }
    }

    pub fn run_stdio(&self, input: impl BufRead, output: impl Write) -> std::io::Result<()> {
        serve_stdio(input, output, |m| self.process(m))
    }
}

/// Newline-delimited JSON-RPC, or `Content-Length:` framed messages (replied in the same framing).
pub fn serve_stdio(input: impl BufRead, out: impl Write, process: impl Fn(&str) -> String) -> std::io::Result<()> {
    aegis_core::rpc::serve_stdio(input, out, process)
}
