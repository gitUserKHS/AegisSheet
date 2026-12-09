//! Tree-walking formula evaluator over a `Host` (the workbook), with argument helpers shared
//! by the function library.

use super::parser::{parse_formula, BinOp, Expr, RefExpr};
use super::{functions, ops, stem};
use crate::date::IsoDate;
use crate::value::{Array, CellCoord, ErrorCode, Value};
use std::sync::Arc;

/// Largest range a formula may read at once.
pub const MAX_RANGE_CELLS: u64 = 4_000_000;

/// What the evaluator needs from the workbook.
pub trait Host {
    fn cell(&self, sheet: &str, at: CellCoord) -> Value;
    /// Spill size anchored at `anchor` (rows, cols), if that cell spilled an array.
    fn spill_extent(&self, sheet: &str, anchor: CellCoord) -> Option<(u64, u32)>;
    /// Number of used rows (for whole-column references).
    fn used_rows(&self, sheet: &str) -> u64;
    fn has_sheet(&self, sheet: &str) -> bool;
    /// Formula text of a defined name (case-insensitive lookup).
    fn name_formula(&self, _name: &str) -> Option<String> {
        None
    }
    /// Current date-time (UTC by default; hosts may supply local time).
    fn now(&self) -> IsoDate {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        IsoDate::from_days_secs(secs.div_euclid(86_400), secs.rem_euclid(86_400))
    }
    /// A sandboxed WASM call: `module` is empty for a registered UDF (`=WASM.NAME(...)`).
    /// Hosts without a sandbox refuse it.
    fn wasm_call(&self, _module: &str, _func: &str, _args: &[Value]) -> Value {
        Value::err(ErrorCode::Security)
    }
}

pub type R = Result<Value, ErrorCode>;

pub struct Evaluator<'h> {
    pub host: &'h dyn Host,
    pub sheet: String,
    pub cell: Option<CellCoord>,
    locals: Vec<(String, Value)>,
    names_in_use: Vec<String>,
    depth: usize,
}

/// Resolved rectangular range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rect {
    pub sheet: String,
    pub r0: u64,
    pub c0: u32,
    pub r1: u64,
    pub c1: u32,
}

impl Rect {
    pub fn rows(&self) -> u64 {
        self.r1 - self.r0 + 1
    }
    pub fn cols(&self) -> u32 {
        self.c1 - self.c0 + 1
    }
}

impl<'h> Evaluator<'h> {
    pub fn new(host: &'h dyn Host, sheet: &str, cell: Option<CellCoord>) -> Evaluator<'h> {
        Evaluator { host, sheet: sheet.to_string(), cell, locals: Vec::new(), names_in_use: Vec::new(), depth: 0 }
    }

    /// Evaluates an expression; the result may be an array.
    pub fn eval(&mut self, e: &Expr) -> Value {
        self.depth += 1;
        if self.depth > 400 {
            self.depth -= 1;
            return Value::err(ErrorCode::Calc);
        }
        let v = self.eval_inner(e);
        self.depth -= 1;
        v
    }

    fn eval_inner(&mut self, e: &Expr) -> Value {
        match e {
            Expr::Lit(v) => v.clone(),
            Expr::Missing => Value::Empty,
            Expr::Ref(r) => self.eval_ref(r),
            Expr::Spill(r) => match self.spill_rect(r) {
                Ok(rect) => self.read_rect(&rect),
                Err(e) => Value::Error(e),
            },
            Expr::Name(n) => self.eval_name(n),
            Expr::Neg(a) => {
                let v = self.eval(a);
                ops::lift1(&v, &ops::neg)
            }
            Expr::Percent(a) => {
                let v = self.eval(a);
                ops::lift1(&v, &ops::percent)
            }
            Expr::Bin(op, a, b) => {
                let x = self.eval(a);
                let y = self.eval(b);
                let f: &dyn Fn(&Value, &Value) -> Value = match op {
                    BinOp::Add => &|p, q| ops::add_sub(p, q, false),
                    BinOp::Sub => &|p, q| ops::add_sub(p, q, true),
                    BinOp::Mul => &|p, q| ops::mul_div(p, q, false),
                    BinOp::Div => &|p, q| ops::mul_div(p, q, true),
                    BinOp::Pow => &ops::pow,
                    BinOp::Concat => &ops::concat,
                    cmp => {
                        let cmp = *cmp;
                        return ops::lift2(&x, &y, &move |p, q| ops::compare_op(p, q, cmp));
                    }
                };
                ops::lift2(&x, &y, f)
            }
            Expr::Array(rows) => {
                let r = rows.len();
                let c = rows.first().map_or(0, |x| x.len());
                let data = rows.iter().flatten().map(|x| self.eval(x).scalar()).collect();
                Value::array(Array::new(r, c, data))
            }
            Expr::Call(name, args) if name == "WASM" || name.starts_with("WASM.") => self.eval_wasm(name, args),
            Expr::Call(name, args) => {
                if let Some(v) = functions::call(self, name, args) {
                    return v;
                }
                if let Some(v) = stem::call(self, name, args) {
                    return v;
                }
                Value::err(ErrorCode::Name)
            }
        }
    }

    /// `=WASM("module", "func", args...)`, `=WASM.NAME(args...)` or `=WASM.MOD.FUNC(args...)`.
    fn eval_wasm(&mut self, name: &str, args: &[Expr]) -> Value {
        let mut vals = Vec::with_capacity(args.len());
        for a in args {
            let v = self.scalar(a);
            if v.error().is_some() {
                return v;
            }
            vals.push(v);
        }
        let (module, func, rest) = if name == "WASM" {
            if vals.len() < 2 {
                return Value::err(ErrorCode::Value);
            }
            let (Value::Text(m), Value::Text(f)) = (&vals[0], &vals[1]) else { return Value::err(ErrorCode::Type) };
            (m.to_string(), f.to_string(), &vals[2..])
        } else {
            let rest = &name[5..];
            let (m, f) = rest.split_once('.').unwrap_or(("", rest));
            if f.is_empty() {
                return Value::err(ErrorCode::Name);
            }
            (m.to_string(), f.to_string(), &vals[..])
        };
        self.host.wasm_call(&module, &func, rest)
    }

    fn eval_name(&mut self, n: &str) -> Value {
        let up = n.to_uppercase();
        if let Some((_, v)) = self.locals.iter().rev().find(|(k, _)| *k == up) {
            return v.clone();
        }
        if self.names_in_use.contains(&up) || self.names_in_use.len() > 32 {
            return Value::err(ErrorCode::Cycle);
        }
        let Some(text) = self.host.name_formula(&up) else { return Value::err(ErrorCode::Name) };
        let Ok(expr) = parse_formula(&text) else { return Value::err(ErrorCode::Name) };
        self.names_in_use.push(up);
        let v = self.eval(&expr);
        self.names_in_use.pop();
        v
    }

    pub fn push_local(&mut self, name: &str, v: Value) {
        self.locals.push((name.to_uppercase(), v));
    }

    pub fn pop_locals(&mut self, n: usize) {
        let keep = self.locals.len().saturating_sub(n);
        self.locals.truncate(keep);
    }

    pub fn sheet_of(&self, r: &RefExpr) -> String {
        r.sheet.clone().unwrap_or_else(|| self.sheet.clone())
    }

    /// Rectangle of a reference (whole columns end at the used rows).
    pub fn rect(&self, r: &RefExpr) -> Result<Rect, ErrorCode> {
        let sheet = self.sheet_of(r);
        if !self.host.has_sheet(&sheet) {
            return Err(ErrorCode::Ref);
        }
        let (mut r0, mut c0) = (r.start.row, r.start.col);
        let (mut r1, mut c1) = match &r.end {
            Some(e) => (e.row, e.col),
            None => (r0, c0),
        };
        if r.whole_col {
            r0 = 0;
            r1 = self.host.used_rows(&sheet).saturating_sub(1);
        }
        if r1 < r0 {
            std::mem::swap(&mut r0, &mut r1);
        }
        if c1 < c0 {
            std::mem::swap(&mut c0, &mut c1);
        }
        Ok(Rect { sheet, r0, c0, r1, c1 })
    }

    pub fn spill_rect(&self, r: &RefExpr) -> Result<Rect, ErrorCode> {
        let sheet = self.sheet_of(r);
        if !self.host.has_sheet(&sheet) {
            return Err(ErrorCode::Ref);
        }
        let (rows, cols) = self.host.spill_extent(&sheet, CellCoord::new(r.start.row, r.start.col)).ok_or(ErrorCode::Ref)?;
        Ok(Rect { sheet, r0: r.start.row, c0: r.start.col, r1: r.start.row + rows - 1, c1: r.start.col + cols - 1 })
    }

    pub fn read_rect(&self, rect: &Rect) -> Value {
        let (rows, cols) = (rect.rows(), rect.cols() as u64);
        if rows * cols > MAX_RANGE_CELLS {
            return Value::err(ErrorCode::Num);
        }
        let mut data = Vec::with_capacity((rows * cols) as usize);
        for r in rect.r0..=rect.r1 {
            for c in rect.c0..=rect.c1 {
                data.push(self.host.cell(&rect.sheet, CellCoord::new(r, c)));
            }
        }
        Value::array(Array::new(rows as usize, cols as usize, data))
    }

    pub fn eval_ref(&mut self, r: &RefExpr) -> Value {
        if !r.is_range() {
            let sheet = self.sheet_of(r);
            if !self.host.has_sheet(&sheet) {
                return Value::err(ErrorCode::Ref);
            }
            return self.host.cell(&sheet, CellCoord::new(r.start.row, r.start.col));
        }
        match self.rect(r) {
            Ok(rect) => self.read_rect(&rect),
            Err(e) => Value::Error(e),
        }
    }

    // ---- argument helpers ------------------------------------------------------------------

    /// Scalar value (top-left of an array).
    pub fn scalar(&mut self, e: &Expr) -> Value {
        self.eval(e).scalar()
    }

    /// Number argument: numbers, numeric text, booleans, empty (0) and dates (serial).
    pub fn number(&mut self, e: &Expr) -> Result<f64, ErrorCode> {
        to_number(&self.scalar(e))
    }

    pub fn number_or(&mut self, args: &[Expr], i: usize, default: f64) -> Result<f64, ErrorCode> {
        match args.get(i) {
            None | Some(Expr::Missing) => Ok(default),
            Some(e) => self.number(e),
        }
    }

    pub fn int_arg(&mut self, e: &Expr) -> Result<i64, ErrorCode> {
        let v = self.number(e)?;
        if v.abs() > 9.0e15 {
            return Err(ErrorCode::Num);
        }
        Ok(v.trunc() as i64)
    }

    pub fn int_or(&mut self, args: &[Expr], i: usize, default: i64) -> Result<i64, ErrorCode> {
        match args.get(i) {
            None | Some(Expr::Missing) => Ok(default),
            Some(e) => self.int_arg(e),
        }
    }

    pub fn text(&mut self, e: &Expr) -> Result<String, ErrorCode> {
        match self.scalar(e) {
            Value::Error(x) => Err(x),
            v => Ok(v.text_value()),
        }
    }

    pub fn text_or(&mut self, args: &[Expr], i: usize, default: &str) -> Result<String, ErrorCode> {
        match args.get(i) {
            None | Some(Expr::Missing) => Ok(default.to_string()),
            Some(e) => self.text(e),
        }
    }

    pub fn boolean(&mut self, e: &Expr) -> Result<bool, ErrorCode> {
        self.scalar(e).truthy()
    }

    pub fn bool_or(&mut self, args: &[Expr], i: usize, default: bool) -> Result<bool, ErrorCode> {
        match args.get(i) {
            None | Some(Expr::Missing) => Ok(default),
            Some(e) => self.boolean(e),
        }
    }

    /// Any value as a 2-D array (scalars become 1x1).
    pub fn array(&mut self, e: &Expr) -> Result<Arc<Array>, ErrorCode> {
        match self.eval(e) {
            Value::Array(a) => Ok(a),
            Value::Error(x) => Err(x),
            v => Ok(Arc::new(Array::new(1, 1, vec![v]))),
        }
    }

    /// Flattened argument values for aggregates. Values that come from references or arrays
    /// skip text, booleans and blanks (Excel); directly typed arguments are coerced.
    pub fn aggregate_values(&mut self, args: &[Expr], keep_errors: bool) -> Result<Vec<Value>, ErrorCode> {
        let mut out = Vec::new();
        for a in args {
            if matches!(a, Expr::Missing) {
                continue;
            }
            match self.eval(a) {
                Value::Array(arr) => {
                    for v in arr.data.iter() {
                        match v {
                            Value::Error(e) if !keep_errors => return Err(*e),
                            v if v.is_numeric() => out.push(v.clone()),
                            Value::Date(d) => out.push(Value::num(d.to_excel_serial())),
                            Value::Error(_) => out.push(v.clone()),
                            _ => {}
                        }
                    }
                }
                Value::Error(e) => {
                    if keep_errors {
                        out.push(Value::Error(e));
                    } else {
                        return Err(e);
                    }
                }
                v => {
                    let is_ref = matches!(a, Expr::Ref(_) | Expr::Spill(_) | Expr::Name(_));
                    match v {
                        v if v.is_numeric() => out.push(v),
                        Value::Date(d) => out.push(Value::num(d.to_excel_serial())),
                        Value::Bool(b) if !is_ref => out.push(Value::int(i64::from(b))),
                        Value::Text(s) if !is_ref => {
                            let p = ops::coerce_numeric_text(&Value::Text(s));
                            if p.is_numeric() {
                                out.push(p);
                            } else {
                                return Err(ErrorCode::Value);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(out)
    }

    /// Plain f64 numbers of an aggregate argument list.
    pub fn numbers(&mut self, args: &[Expr]) -> Result<Vec<f64>, ErrorCode> {
        Ok(self.aggregate_values(args, false)?.iter().filter_map(|v| v.as_f64()).collect())
    }

    /// Evaluates all arguments and applies `f` element-wise when any of them is an array.
    pub fn lift(&mut self, args: &[Expr], f: &dyn Fn(&[Value]) -> R) -> Value {
        let vals: Vec<Value> = args.iter().map(|a| self.eval(a)).collect();
        lift_values(&vals, f)
    }
}

pub fn lift_values(vals: &[Value], f: &dyn Fn(&[Value]) -> R) -> Value {
    let arrays: Vec<&Array> = vals.iter().filter_map(|v| if let Value::Array(a) = v { Some(a.as_ref()) } else { None }).collect();
    let wrap = |r: R| r.unwrap_or_else(Value::Error);
    if arrays.is_empty() {
        return wrap(f(vals));
    }
    let rows = arrays.iter().map(|a| a.rows).max().unwrap_or(1);
    let cols = arrays.iter().map(|a| a.cols).max().unwrap_or(1);
    let mut data = Vec::with_capacity(rows * cols);
    let mut buf = vec![Value::Empty; vals.len()];
    for r in 0..rows {
        for c in 0..cols {
            let mut missing = false;
            for (k, v) in vals.iter().enumerate() {
                buf[k] = match v {
                    Value::Array(a) => {
                        let rr = if a.rows == 1 { 0 } else { r };
                        let cc = if a.cols == 1 { 0 } else { c };
                        if rr < a.rows && cc < a.cols {
                            a.at(rr, cc).clone()
                        } else {
                            missing = true;
                            Value::Empty
                        }
                    }
                    v => v.clone(),
                };
            }
            data.push(if missing { Value::err(ErrorCode::NA) } else { wrap(f(&buf)) });
        }
    }
    Value::array(Array::new(rows, cols, data))
}

/// Number coercion for function arguments.
pub fn to_number(v: &Value) -> Result<f64, ErrorCode> {
    match v {
        Value::Error(e) => Err(*e),
        Value::Empty => Ok(0.0),
        Value::Bool(b) => Ok(f64::from(u8::from(*b))),
        Value::Date(d) => Ok(d.to_excel_serial()),
        Value::Text(_) => ops::coerce_numeric_text(v).as_f64().ok_or(ErrorCode::Value),
        Value::Array(a) => a.data.first().map_or(Ok(0.0), to_number),
        v => v.as_f64().ok_or(ErrorCode::Value),
    }
}

/// Date argument: a date value or an Excel serial number.
pub fn to_date(v: &Value) -> Result<IsoDate, ErrorCode> {
    match v {
        Value::Date(d) => Ok(*d),
        Value::Error(e) => Err(*e),
        Value::Text(s) => IsoDate::parse(s).ok_or(ErrorCode::Value),
        v => {
            let n = to_number(v)?;
            IsoDate::from_excel_serial(n).ok_or(ErrorCode::Num)
        }
    }
}
