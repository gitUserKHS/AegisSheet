//! MATLAB-compatible package (`package = "matlab"`): an interpreter for the matrix language with
//! linear algebra, statistics, polynomials, interpolation, ODE and optimisation, FFT, text,
//! tables, struct arrays, maps, arrays of any number of dimensions (`nd.rs`), `.mat` files, and
//! plots that become sheet charts. It is an independent implementation of the
//! common core of the language; toolboxes, classdef, Simulink and MEX are not supported.

#![allow(clippy::neg_cmp_op_on_partial_ord, clippy::manual_range_contains, clippy::float_cmp)]

mod ast;
mod builtins;
mod format;
mod host;
mod index;
mod interp;
mod lexer;
mod map;
mod matfile;
mod nd;
mod ops;
mod parser;
mod strings;
mod tables;
mod time;
mod value;

use aegis_core::changes::{FileAccess, ScriptOutcome};
use aegis_core::formula::eval::Evaluator;
use aegis_core::formula::parser::Expr;
use aegis_core::formula::registry::{register_default_provider, set_message, FunctionInfo, FunctionProvider, FunctionRegistry};
use aegis_core::value::{Array, ErrorCode, Value};
use aegis_core::workbook::Workbook;
use aegis_stem::rng::Rng;
use host::Host;
use interp::{Interp, Limits};
use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use value::{CellArray, Class, MValue, Matrix};

/// A command-window session: variables and functions persist from one run to the next.
pub struct Session {
    variables: HashMap<String, MValue>,
    functions: HashMap<String, Rc<ast::Function>>,
    format_long: bool,
    rng: Rng,
}

impl Default for Session {
    fn default() -> Session {
        Session { variables: HashMap::new(), functions: HashMap::new(), format_long: false, rng: Rng::new(0) }
    }
}

impl Session {
    pub fn new() -> Session {
        Session::default()
    }

    /// Runs a script. `sheet` is where addresses without a sheet name point.
    pub fn run(&mut self, code: &str, workbook: Option<&Workbook>, sheet: &str, files: FileAccess) -> ScriptOutcome {
        let program = match parser::parse(code) {
            Ok(p) => p,
            Err(e) => return ScriptOutcome { error: Some(e), ..ScriptOutcome::default() },
        };
        let mut it = Interp::new(Host::new(workbook, sheet, files));
        it.scopes[0] = std::mem::take(&mut self.variables);
        it.functions = std::mem::take(&mut self.functions);
        it.format_long = self.format_long;
        it.rng = self.rng.clone();
        let result = it.run(&program);
        it.host.finish();
        it.scopes.truncate(1);
        self.variables = std::mem::take(&mut it.scopes[0]);
        self.functions = std::mem::take(&mut it.functions);
        self.format_long = it.format_long;
        self.rng = it.rng.clone();
        ScriptOutcome { output: std::mem::take(&mut it.out), changes: std::mem::take(&mut it.host.changes), error: result.err() }
    }

    /// (name, one-line description) of every variable, sorted by name.
    pub fn variables(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> =
            self.variables.iter().filter(|(k, _)| !k.ends_with("__")).map(|(k, v)| (k.clone(), format::brief(v, false))).collect();
        out.sort();
        out
    }
}

/// Runs a script in a fresh session.
pub fn run(code: &str, workbook: Option<&Workbook>, sheet: &str, files: FileAccess) -> ScriptOutcome {
    Session::new().run(code, workbook, sheet, files)
}

// ---- the spreadsheet function ------------------------------------------------------------------

/// A range or array argument as a script value: numbers become a matrix, anything with text a
/// cell array.
fn from_sheet(a: &Array) -> MValue {
    let numeric = a.data.iter().all(|v| v.is_empty() || v.is_numeric() || matches!(v, Value::Bool(_) | Value::Date(_)));
    if a.data.len() == 1 {
        return from_scalar(&a.data[0]);
    }
    let mut column_major = Vec::with_capacity(a.data.len());
    for c in 0..a.cols {
        for r in 0..a.rows {
            column_major.push(a.at(r, c));
        }
    }
    if numeric {
        let all_bool = column_major.iter().all(|v| matches!(v, Value::Bool(_)));
        let values = column_major.iter().map(|v| number_of(v)).collect();
        let m = Matrix::new(a.rows, a.cols, values);
        MValue::Num(if all_bool { m.into_logical() } else { m })
    } else {
        MValue::Cell(CellArray { rows: a.rows, cols: a.cols, data: column_major.into_iter().map(from_scalar).collect() })
    }
}

fn number_of(v: &Value) -> f64 {
    match v {
        Value::Empty => f64::NAN,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Date(d) => d.to_excel_serial(),
        other => other.as_f64().unwrap_or(f64::NAN),
    }
}

fn from_scalar(v: &Value) -> MValue {
    match v {
        Value::Empty => MValue::empty(),
        Value::Bool(b) => MValue::boolean(*b),
        Value::Text(s) => MValue::string(s),
        Value::Error(_) => MValue::scalar(f64::NAN),
        other => MValue::scalar(number_of(other)),
    }
}

fn cell_result(m: &Matrix, i: usize) -> Value {
    if m.class == Class::Logical {
        return Value::Bool(m.re[i] != 0.0);
    }
    if time::is_time(m.class) {
        return time::to_cell(m.class, m.re[i]);
    }
    match &m.im {
        Some(im) if im[i] != 0.0 => Value::text(format::complex_str(m.re[i], im[i], &|x| format::fmt_g(x, 15))),
        _ if m.re[i].is_nan() => Value::err(ErrorCode::Num),
        _ => Value::num(m.re[i]),
    }
}

fn to_sheet(v: &MValue) -> Result<Value, String> {
    let shape = |rows: usize, cols: usize| -> Result<(), String> {
        if rows * cols > 500_000 || cols > 1024 {
            return Err(format!("the result is too large for a sheet ({rows}x{cols})"));
        }
        Ok(())
    };
    match v {
        MValue::Num(m) if m.class == Class::Char && m.rows <= 1 => Ok(Value::text(m.text())),
        MValue::Num(m) if m.is_empty() => Ok(Value::text("")),
        MValue::Num(m) if m.class == Class::Char => Ok(Value::array(Array::from_rows(m.text().lines().map(|l| vec![Value::text(l)]).collect()))),
        MValue::Num(m) if m.is_scalar() => Ok(cell_result(m, 0)),
        MValue::Num(m) => {
            shape(m.rows, m.cols)?;
            Ok(Value::array(Array::from_rows((0..m.rows).map(|r| (0..m.cols).map(|c| cell_result(m, c * m.rows + r)).collect()).collect())))
        }
        MValue::Str(s) if s.data.is_empty() => Ok(Value::text("")),
        MValue::Str(s) if s.data.len() == 1 => Ok(Value::text(s.data[0].clone())),
        MValue::Str(s) => {
            shape(s.rows, s.cols)?;
            Ok(Value::array(Array::from_rows((0..s.rows).map(|r| (0..s.cols).map(|c| Value::text(s.data[c * s.rows + r].clone())).collect()).collect())))
        }
        MValue::Cell(c) if c.data.is_empty() => Ok(Value::text("")),
        MValue::Cell(c) => {
            shape(c.rows, c.cols)?;
            let mut rows = Vec::with_capacity(c.rows);
            for r in 0..c.rows {
                let mut row = Vec::with_capacity(c.cols);
                for col in 0..c.cols {
                    row.push(match &c.data[col * c.rows + r] {
                        MValue::Cell(_) => return Err("nested cell arrays cannot be shown on a sheet".into()),
                        x @ MValue::Num(m) if m.len() > 1 && m.class != Class::Char => Value::text(format::brief(x, false)),
                        x => to_sheet(x)?,
                    });
                }
                rows.push(row);
            }
            Ok(Value::array(Array::from_rows(rows)))
        }
        MValue::Struct(_) if v.class_name() == "table" => Ok(Value::array(Array::from_rows(sheet_rows(v)?))),
        MValue::Structs(a) if a.data.is_empty() => Ok(Value::text("")),
        MValue::Structs(_) => Ok(Value::array(Array::from_rows(sheet_rows(v)?))),
        MValue::Map(m) if m.borrow().items.is_empty() => Ok(Value::text("")),
        MValue::Map(m) => {
            let m = m.borrow();
            shape(m.items.len(), 2)?;
            let one = |x: &MValue| match x {
                MValue::Num(n) if n.len() > 1 && n.class != Class::Char => Ok(Value::text(format::brief(x, false))),
                MValue::Num(_) | MValue::Str(_) => to_sheet(x),
                other => Ok(Value::text(format::brief(other, false))),
            };
            let rows = m.items.iter().map(|(k, x)| Ok(vec![one(&k.value())?, one(x)?])).collect::<Result<_, String>>()?;
            Ok(Value::array(Array::from_rows(rows)))
        }
        MValue::Nd(_) => Err(format!("a {} array has too many dimensions for a sheet; give one page, as in A(:,:,1)", v.size_text())),
        MValue::Struct(s) => {
            let rows = s.fields.iter().map(|f| vec![Value::text(f.0.clone()), Value::text(format::brief(&f.1, false))]).collect();
            Ok(Value::array(Array::from_rows(rows)))
        }
        MValue::Func(f) => Ok(Value::text(f.describe())),
    }
}

/// A table or a struct array with its titles, for a sheet.
fn sheet_rows(v: &MValue) -> Result<Vec<Vec<Value>>, String> {
    let rows = builtins::table_rows(v)?;
    let cols = rows.first().map_or(0, Vec::len);
    if cols == 0 {
        return Ok(vec![vec![Value::text("")]]);
    }
    if rows.len() * cols > 500_000 || cols > 1024 {
        return Err(format!("the result is too large for a sheet ({}x{cols})", rows.len()));
    }
    Ok(rows)
}

/// `MATLAB.EVAL`: evaluates code with the arguments bound to `x1`, `x2`, ... (also `x`, `y`, `z`
/// for the first three) and returns the last value. A function handle is called with them.
pub fn eval_formula(code: &str, args: &[Array]) -> Result<Value, String> {
    let program = parser::parse(code)?;
    let mut it = Interp::new(Host::new(None, "", FileAccess::None));
    it.limits = Limits { max_steps: 2_000_000, time: Duration::from_secs(5) };
    it.clock = false;
    let values: Vec<MValue> = args.iter().map(from_sheet).collect();
    for (i, v) in values.iter().enumerate() {
        it.set_var(&format!("x{}", i + 1), v.clone());
        if let Some(short) = ["x", "y", "z"].get(i) {
            it.set_var(short, v.clone());
        }
    }
    it.run(&program)?;
    let result = match it.last_value.take() {
        Some(MValue::Func(f)) => it.call_handle(&f, values, 1)?.into_iter().next(),
        other => other,
    };
    match result {
        Some(v) => to_sheet(&v),
        None => Err("the code did not produce a value; end with an expression".into()),
    }
}

struct MatlabProvider {
    infos: Vec<FunctionInfo>,
}

impl FunctionProvider for MatlabProvider {
    fn package(&self) -> &str {
        "matlab"
    }

    fn functions(&self) -> &[FunctionInfo] {
        &self.infos
    }

    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        if name != "MATLAB.EVAL" {
            return None;
        }
        let result = (|| {
            let code = match args.first() {
                Some(e) if !matches!(e, Expr::Missing) => ev.text(e)?,
                _ => {
                    set_message("MATLAB.EVAL needs the code as its first argument");
                    return Err(ErrorCode::Value);
                }
            };
            let mut arrays = Vec::with_capacity(args.len().saturating_sub(1));
            for e in &args[1..] {
                arrays.push((*ev.array(e)?).clone());
            }
            eval_formula(&code, &arrays).map_err(|m| {
                set_message(m);
                ErrorCode::Value
            })
        })();
        Some(result.unwrap_or_else(Value::err))
    }
}

fn infos() -> Vec<FunctionInfo> {
    vec![FunctionInfo {
        name: Cow::Borrowed("MATLAB.EVAL"),
        package: Cow::Borrowed("matlab"),
        category: Cow::Borrowed("MATLAB"),
        params: Cow::Borrowed("code, [x1], [x2], ..."),
        summary: Cow::Borrowed("MATLAB 문법 코드를 실행해 마지막 값을 돌려줍니다 (인수는 x1, x2, ... 또는 x, y, z)"),
        example: Some(Cow::Borrowed("=MATLAB.EVAL(\"sum((1:x).^2)\", 10)")),
        returns: Some(Cow::Borrowed("스칼라, 문자열 또는 배열 (넘침)")),
        pure: true,
    }]
}

pub fn provider() -> Arc<dyn FunctionProvider> {
    static PROVIDER: OnceLock<Arc<MatlabProvider>> = OnceLock::new();
    PROVIDER.get_or_init(|| Arc::new(MatlabProvider { infos: infos() })).clone()
}

pub fn register_default() {
    register_default_provider(provider());
}

/// A registry with this package, for tests and tools.
pub fn registry() -> FunctionRegistry {
    FunctionRegistry::with_providers(vec![provider()])
}
