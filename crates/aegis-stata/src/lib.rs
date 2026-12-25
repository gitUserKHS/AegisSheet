//! Stata-compatible package (`package = "stata"`): data management, descriptive statistics,
//! estimation, post-estimation and graphs written in Stata's command language, working on
//! sheets, CSV and `.dta` files. It is an independent implementation of the commonly used
//! commands and of its programming language; Mata, ado packages and survey estimation are not supported. `docs/PACKAGES.md` lists
//! the commands; `run.rs` maps their names (and abbreviations) to the functions that carry them out.

// `!(x > 0.0)` is used on purpose so that NaN (missing) takes the failing branch, and the
// estimators index parallel columns by position.
#![allow(clippy::neg_cmp_op_on_partial_ord, clippy::needless_range_loop, clippy::type_complexity, clippy::while_let_loop)]

mod data_cmds;
mod dataset;
mod dates;
mod dta_file;
mod expr;
mod functions;
mod graph_cmds;
mod look_cmds;
mod matrix;
mod model;
mod more_cmds;
mod program;
mod resample;
mod run;
mod script;
mod shape_cmds;
mod stat_cmds;
mod table;

use aegis_core::changes::{FileAccess, ScriptOutcome};
use aegis_core::formula::eval::Evaluator;
use aegis_core::formula::parser::Expr;
use aegis_core::formula::registry::{register_default_provider, set_message, FunctionInfo, FunctionProvider, FunctionRegistry};
use aegis_core::value::{Array, ErrorCode, Value};
use aegis_core::workbook::Workbook;
use aegis_stem::rng::Rng;
use dataset::Dataset;
use expr::Val;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// A command-window session: the data in memory, macros and results persist between runs.
pub struct Session {
    pub(crate) data: Dataset,
    /// the sheet area the data came from, where a bare `save, replace` writes it back
    pub(crate) source: Option<data_cmds::Source>,
    pub(crate) locals: HashMap<String, String>,
    pub(crate) globals: HashMap<String, String>,
    pub(crate) scalars: BTreeMap<String, Val>,
    pub(crate) r: BTreeMap<String, Val>,
    pub(crate) e: BTreeMap<String, Val>,
    /// matrices in `r()` and `e()`, and those made with `matrix`
    pub(crate) r_mat: BTreeMap<String, Arc<matrix::Mat>>,
    pub(crate) e_mat: BTreeMap<String, Arc<matrix::Mat>>,
    pub(crate) matrices: BTreeMap<String, Arc<matrix::Mat>>,
    pub(crate) programs: BTreeMap<String, program::Program>,
    /// datasets saved under a name from `tempfile`
    pub(crate) files: BTreeMap<String, Dataset>,
    pub(crate) posts: BTreeMap<String, more_cmds::Posting>,
    /// tables `outreg2` has written, for its `append`
    pub(crate) outreg: Vec<(String, Vec<model::OutregColumn>)>,
    pub(crate) estimate: Option<model::Estimate>,
    pub(crate) stored: Vec<(String, model::Estimate)>,
    /// names of the stored models that came from `eststo`: what `esttab` shows by itself
    pub(crate) eststo: Vec<String>,
    pub(crate) panel: Option<String>,
    pub(crate) time: Option<String>,
    /// periods between observations, from `tsset, delta()`
    pub(crate) delta: i64,
    pub(crate) preserved: Option<(Dataset, Option<data_cmds::Source>)>,
    pub(crate) rng: Rng,
    /// names handed out by `tempvar`
    pub(crate) temporary: u32,
    /// equations defined with `constraint`
    pub(crate) constraints: BTreeMap<u32, String>,
}

impl Default for Session {
    fn default() -> Session {
        Session {
            data: Dataset::default(),
            source: None,
            locals: HashMap::new(),
            globals: HashMap::new(),
            scalars: BTreeMap::new(),
            r: BTreeMap::new(),
            e: BTreeMap::new(),
            r_mat: BTreeMap::new(),
            e_mat: BTreeMap::new(),
            matrices: BTreeMap::new(),
            programs: BTreeMap::new(),
            files: BTreeMap::new(),
            posts: BTreeMap::new(),
            outreg: Vec::new(),
            estimate: None,
            stored: Vec::new(),
            eststo: Vec::new(),
            panel: None,
            time: None,
            delta: 1,
            preserved: None,
            rng: Rng::new(0),
            temporary: 0,
            constraints: BTreeMap::new(),
        }
    }
}

impl Session {
    pub fn new() -> Session {
        Session::default()
    }

    /// Runs commands. With no data loaded, the first command that needs data reads `sheet`.
    pub fn run(&mut self, code: &str, workbook: Option<&Workbook>, sheet: &str, files: FileAccess) -> ScriptOutcome {
        let mut ctx = run::Ctx::new(self, workbook, sheet, files);
        let error = ctx.run_script(code).err();
        ctx.finish(error)
    }

    /// (observations, variable names) of the data in memory.
    pub fn data_summary(&self) -> (usize, Vec<String>) {
        (self.data.n, self.data.vars.iter().map(|v| v.name.clone()).collect())
    }
}

/// Runs commands in a fresh session.
pub fn run(code: &str, workbook: Option<&Workbook>, sheet: &str, files: FileAccess) -> ScriptOutcome {
    Session::new().run(code, workbook, sheet, files)
}

// ---- the spreadsheet function ------------------------------------------------------------------

/// `STATA.RUN`: the range (names in its first row) is the data; returns the table of the last
/// command's results, or the data after the commands. Commands are separated by `;` or newlines.
pub fn run_formula(range: &Array, code: &str) -> Result<Value, String> {
    let mut session = Session::new();
    session.data = Dataset::from_table(range.rows, range.cols, &range.data, &[])?;
    let code = script::split_top(code, ';').join("\n");
    let mut ctx = run::Ctx::new(&mut session, None, "", FileAccess::None);
    ctx.limit(500_000, Duration::from_secs(5));
    ctx.run_script(&code)?;
    let table = ctx.table.take();
    let output = std::mem::take(&mut ctx.out);
    let rows = match table {
        Some(t) => t,
        None => {
            let text = output.trim_end();
            if !text.is_empty() {
                text.lines().map(|l| vec![Value::text(l)]).collect()
            } else {
                session.data.to_table(true)
            }
        }
    };
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if rows.len().saturating_mul(width) > 500_000 || width > 1024 {
        return Err("the result is too large for a sheet".into());
    }
    if width == 0 {
        return Ok(Value::text(""));
    }
    let rows = rows
        .into_iter()
        .map(|mut r| {
            r.resize(width, Value::Empty);
            // an empty cell in a spilled table would read as 0
            r.into_iter().map(|v| if v.is_empty() { Value::text("") } else { v }).collect()
        })
        .collect();
    Ok(Value::array(Array::from_rows(rows)))
}

struct StataProvider {
    infos: Vec<FunctionInfo>,
}

impl FunctionProvider for StataProvider {
    fn package(&self) -> &str {
        "stata"
    }

    fn functions(&self) -> &[FunctionInfo] {
        &self.infos
    }

    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        if name != "STATA.RUN" {
            return None;
        }
        let result = (|| {
            if args.len() != 2 || args.iter().any(|a| matches!(a, Expr::Missing)) {
                set_message("STATA.RUN needs a data range and a command");
                return Err(ErrorCode::Value);
            }
            let range = ev.table(&args[0])?;
            let code = ev.text(&args[1])?;
            run_formula(&range, &code).map_err(|m| {
                set_message(m);
                ErrorCode::Value
            })
        })();
        Some(result.unwrap_or_else(Value::err))
    }
}

fn infos() -> Vec<FunctionInfo> {
    vec![FunctionInfo {
        name: Cow::Borrowed("STATA.RUN"),
        package: Cow::Borrowed("stata"),
        category: Cow::Borrowed("Stata"),
        params: Cow::Borrowed("range, command"),
        summary: Cow::Borrowed("첫 행이 변수 이름인 범위에 Stata 문법 명령을 실행해 결과 표를 돌려줍니다"),
        example: Some(Cow::Borrowed("=STATA.RUN({\"x\",\"y\";1,3;2,5;3,7;4,10}, \"regress y x\")")),
        returns: Some(Cow::Borrowed("결과 표 (넘침)")),
        pure: true,
    }]
}

pub fn provider() -> Arc<dyn FunctionProvider> {
    static PROVIDER: OnceLock<Arc<StataProvider>> = OnceLock::new();
    PROVIDER.get_or_init(|| Arc::new(StataProvider { infos: infos() })).clone()
}

pub fn register_default() {
    register_default_provider(provider());
}

/// A registry with this package, for tests and tools.
pub fn registry() -> FunctionRegistry {
    FunctionRegistry::with_providers(vec![provider()])
}
