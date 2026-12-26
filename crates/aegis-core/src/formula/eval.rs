//! Tree-walking formula evaluator over a `Host` (the workbook), with argument helpers shared
//! by the function library.

use super::parser::{parse_name_formula, BinOp, Expr, RefExpr, RefPart, StructRef, INTERSECT, INVOKE, RANGE, UNION};
use super::registry::FunctionRegistry;
use super::{functions, ops};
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
    /// Number of used columns (for whole-row references).
    fn used_cols(&self, _sheet: &str) -> u32 {
        16_384
    }
    /// Position of a sheet in the workbook (0-based).
    fn sheet_number(&self, _sheet: &str) -> Option<usize> {
        None
    }
    fn sheet_count(&self) -> usize {
        1
    }
    /// Name of the sheet at a position (0-based).
    fn sheet_name(&self, _i: usize) -> Option<String> {
        None
    }
    /// Formula text of a cell, with the leading `=`.
    fn formula_text(&self, _sheet: &str, _at: CellCoord) -> Option<String> {
        None
    }
    fn is_aggregate_cell(&self, _sheet: &str, _at: CellCoord) -> bool {
        false
    }
    fn pivot_table(&self, _sheet: &str, _at: CellCoord) -> Option<crate::pivot::PivotTable> {
        None
    }
    /// The rows from `_r0` to `_r1` a filter hides, or with `_include_manual` also a person
    fn rows_hidden(&self, _sheet: &str, _r0: u64, _r1: u64, _include_manual: bool) -> std::collections::BTreeSet<u64> {
        Default::default()
    }
    /// Formula text of a defined name (case-insensitive lookup).
    fn name_formula(&self, _name: &str) -> Option<String> {
        None
    }
    /// `name_formula` as a formula of the cell `at` sees it (some names count from there).
    fn name_formula_at(&self, name: &str, _at: Option<CellCoord>) -> Option<String> {
        self.name_formula(name)
    }
    /// What a structured reference means when it reads a table; None when there is no such table.
    fn table_ref(&self, _sheet: &str, _at: Option<CellCoord>, _s: &StructRef) -> Option<Result<RefExpr, ErrorCode>> {
        None
    }
    /// The current date and time where the person is, as in Excel (`TODAY` in Seoul must not be
    /// yesterday until nine in the morning).
    fn now(&self) -> IsoDate {
        crate::date::local_now()
    }
    /// A sandboxed WASM call: `module` is empty for a registered UDF (`=WASM.NAME(...)`).
    /// Hosts without a sandbox refuse it.
    fn wasm_call(&self, _module: &str, _func: &str, _args: &[Value]) -> Value {
        Value::err(ErrorCode::Security)
    }
    /// Index of the column whose schema name is `name` (structured references).
    fn column_index(&self, _sheet: &str, _name: &str) -> Option<u32> {
        None
    }
    /// Whether the titles of the block from `row` down in columns `c0..=c1` are the names of those
    /// columns (a CSV file), so that its first row is a record.
    fn titled_by_names(&self, _sheet: &str, _row: u64, _c0: u32, _c1: u32) -> bool {
        false
    }
    /// The name of a column, or its letter.
    fn column_title(&self, _sheet: &str, col: u32) -> String {
        crate::value::col_name(col)
    }
    /// How a cell looks, for `CELL("format", A1)`: color, format, parentheses, prefix, protect, width.
    fn cell_look(&self, _sheet: &str, _at: CellCoord, _what: &str) -> Option<Value> {
        None
    }
    /// The results of a what-if data table (`DATATABLE`).
    fn data_table(&self, _t: &crate::data_table::DataTable) -> R {
        Err(ErrorCode::NA)
    }
    /// Whether `col` on `sheet` is an encrypted column (formula providers that scan sheets must refuse it).
    fn is_encrypted(&self, _sheet: &str, _col: u32) -> bool {
        false
    }

    /// Whether any column from `c0` to `c1` is encrypted.
    fn any_encrypted(&self, sheet: &str, c0: u32, c1: u32) -> bool {
        (c0..=c1).any(|c| self.is_encrypted(sheet, c))
    }
    /// The workbook's exchange rates (`CONVERT_FX`); hosts without a table give #N/A.
    fn fx(&self) -> Option<&crate::fx::FxTable> {
        None
    }
    /// Function provider registry (core + optional packages). Hosts returning `None` fall back to core functions.
    fn registry(&self) -> Option<&FunctionRegistry> {
        None
    }
}

pub type R = Result<Value, ErrorCode>;

pub struct Evaluator<'h> {
    pub host: &'h dyn Host,
    pub sheet: String,
    pub cell: Option<CellCoord>,
    locals: Vec<(String, Value)>,
    /// LAMBDA bindings: name, the LAMBDA call node, index of its slot in `locals`
    lambdas: Vec<(String, Arc<Expr>, usize)>,
    /// Lists of areas bound to names, with their position in `locals`.
    area_lists: Vec<(Arc<Vec<Expr>>, usize)>,
    names_in_use: Vec<String>,
    depth: usize,
    /// areas read through computed references (OFFSET, INDIRECT ...), which the formula text
    /// does not show; recalculation orders cells by them
    dynamic: Vec<Rect>,
}

/// What a LET name or a LAMBDA parameter stands for.
pub enum Bound {
    Value(Value),
    Lambda(Arc<Expr>),
    /// `(A1:A4,D1:D4)`, each area already resolved
    Areas(Arc<Vec<Expr>>),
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
        Evaluator {
            host,
            sheet: sheet.to_string(),
            cell,
            locals: Vec::new(),
            lambdas: Vec::new(),
            area_lists: Vec::new(),
            names_in_use: Vec::new(),
            depth: 0,
            dynamic: Vec::new(),
        }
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
            Expr::Struct(s) => match self.struct_ref(s) {
                Ok(r) => self.eval_ref(&r),
                Err(e) => Value::Error(e),
            },
            Expr::Neg(a) => {
                let v = self.eval(a);
                ops::lift1(&v, &ops::neg)
            }
            Expr::Percent(a) => {
                let v = self.eval(a);
                ops::lift1(&v, &ops::percent)
            }
            Expr::Bin(op @ (BinOp::Add | BinOp::Sub), a, b) if self.host.fx().is_some_and(|t| !t.rates().is_empty()) => {
                let x = self.eval(a);
                let y = self.eval(b);
                let fx = self.host.fx();
                let sub = *op == BinOp::Sub;
                // KRW + USD: the right side is converted into the left side's currency
                ops::lift2(&x, &y, &move |p, q| {
                    let (p, q) = (ops::coerce_numeric_text(p), ops::coerce_numeric_text(q));
                    if let (Some(fx), Some(u), Some(w)) = (fx, p.unit().filter(|u| u.is_pure_currency()), q.unit().filter(|u| u.is_pure_currency())) {
                        if let (Some(cp), Some(cq)) = (u.currency, w.currency) {
                            if cp != cq && p.is_numeric() && q.is_numeric() {
                                if let Some(c) = super::functions::convert_currency(&q, cq, cp, fx, None) {
                                    return ops::add_sub(&p, &c, sub);
                                }
                            }
                        }
                    }
                    ops::add_sub(&p, &q, sub)
                })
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
            Expr::Call(name, _) if name == "LAMBDA" => Value::err(ErrorCode::Calc),
            Expr::Call(name, args) if name == INVOKE => match args.split_first() {
                Some((callee, rest)) => match self.lambda_of(callee) {
                    Some(lam) => self.invoke(&lam, rest),
                    None => Value::err(ErrorCode::Value),
                },
                None => Value::err(ErrorCode::Value),
            },
            Expr::Call(name, args) if matches!(name.as_str(), RANGE | INTERSECT) => match self.as_ref(e).unwrap_or(Err(ErrorCode::Value)) {
                Ok(r) if args.len() == 2 && r.rows() == 1 && r.cols() == 1 => self.host.cell(&r.sheet, CellCoord::new(r.r0, r.c0)),
                Ok(r) => self.read_rect(&r),
                Err(e) => Value::Error(e),
            },
            // several areas have no value of their own; `spread` hands them to functions
            Expr::Call(name, _) if name == UNION => Value::err(ErrorCode::Value),
            Expr::Call(name, args) => {
                if let Some(lam) = self.local_lambda(name) {
                    return self.invoke(&lam, args);
                }
                let spread = match self.spread(name, args) {
                    Ok(s) => s,
                    Err(e) => return Value::Error(e),
                };
                let args = spread.as_deref().unwrap_or(args);
                if let Some(reg) = self.host.registry() {
                    if let Some(v) = reg.call(self, name, args) {
                        return v;
                    }
                } else if let Some(v) = functions::call(self, name, args) {
                    return v;
                }
                if let Some(lam) = self.lambda_of(&Expr::Name(name.clone())) {
                    return self.invoke(&lam, args);
                }
                Value::err(ErrorCode::Name)
            }
        }
    }

    /// The areas of `(A1:A4,D1:D4)` or of a name defined as such a list; None for anything else.
    pub fn areas(&self, e: &Expr) -> Option<Result<Vec<Expr>, ErrorCode>> {
        if !self.is_union(e) {
            return None;
        }
        let mut out = Vec::new();
        Some(self.collect_areas(e, 0, &mut out).map(|()| out))
    }

    fn is_union(&self, e: &Expr) -> bool {
        match e {
            Expr::Call(n, _) => n == UNION,
            Expr::Ref(r) => r.sheet_span().is_some(),
            Expr::Name(n) => self.local_areas(n).is_some() || self.union_name(e).is_some(),
            _ => false,
        }
    }

    /// The list of areas a defined name stands for.
    fn union_name(&self, e: &Expr) -> Option<Expr> {
        let Expr::Name(n) = e else { return None };
        let up = n.to_uppercase();
        if self.locals.iter().any(|(k, _)| *k == up) {
            return None;
        }
        let text = self.host.name_formula_at(&up, self.cell).filter(|t| t.contains(',') || t.contains(':') && t.contains('!'))?;
        let list = parse_name_formula(&text).ok()?;
        if matches!(&list, Expr::Ref(r) if r.sheet_span().is_some()) {
            return Some(list);
        }
        let Expr::Call(n, areas) = &list else { return None };
        // its areas are evaluated outside the name, so they must not lead back to it
        let safe = |a: &Expr| {
            let (mut known, mut calls, mut names) = (true, false, false);
            a.visit_calls(&mut |c| {
                calls |= !matches!(c, UNION | RANGE | INTERSECT);
                known &= matches!(c, UNION | RANGE | INTERSECT | "OFFSET" | "INDEX" | "MATCH" | "COUNT" | "COUNTA" | "ROWS" | "COLUMNS");
            });
            a.visit_names(&mut |_| names = true);
            known && !(calls && names)
        };
        (n == UNION && areas.iter().all(safe)).then_some(list)
    }

    /// `Sheet1:Sheet3!A1` as one reference for every sheet between the two, in workbook order.
    fn on_each_sheet(&self, r: &RefExpr) -> Result<Vec<RefExpr>, ErrorCode> {
        let (a, b) = r.sheet_span().ok_or(ErrorCode::Ref)?;
        let (a, b) = (self.host.sheet_number(a).ok_or(ErrorCode::Ref)?, self.host.sheet_number(b).ok_or(ErrorCode::Ref)?);
        (a.min(b)..=a.max(b)).map(|i| Ok(RefExpr { sheet: Some(self.host.sheet_name(i).ok_or(ErrorCode::Ref)?), ..r.clone() })).collect()
    }

    fn collect_areas(&self, e: &Expr, depth: usize, out: &mut Vec<Expr>) -> Result<(), ErrorCode> {
        if depth > 8 {
            return Err(ErrorCode::Cycle);
        }
        if let Some(areas) = if let Expr::Name(n) = e { self.local_areas(n) } else { None } {
            out.extend(areas.iter().cloned());
            return if out.len() > 4096 { Err(ErrorCode::Value) } else { Ok(()) };
        }
        let named = self.union_name(e);
        match named.as_ref().unwrap_or(e) {
            Expr::Call(n, areas) if n == UNION => areas.iter().try_for_each(|a| self.collect_areas(a, depth + 1, out)),
            Expr::Ref(r) if r.sheet_span().is_some() => {
                out.extend(self.on_each_sheet(r)?.into_iter().map(Expr::Ref));
                if out.len() > 4096 {
                    return Err(ErrorCode::Value);
                }
                Ok(())
            }
            _ if out.len() >= 4096 => Err(ErrorCode::Value),
            e => {
                out.push(e.clone());
                Ok(())
            }
        }
    }

    /// The arguments of a function that accepts several areas as one argument, with those areas
    /// spread out (`SUM((A1:A4,D1:D4))`), joined (`LARGE`) or picked (`INDEX`). None when there
    /// is nothing to change.
    fn spread(&mut self, name: &str, args: &[Expr]) -> Result<Option<Vec<Expr>>, ErrorCode> {
        if name == "INDEX" {
            return self.index_area(args);
        }
        let join = match name {
            "SUM" | "AVERAGE" | "AVG" | "AVERAGEA" | "MIN" | "MAX" | "MINA" | "MAXA" | "COUNT" | "COUNTA" | "PRODUCT" | "SUMSQ" | "MEDIAN" | "MODE"
            | "MODE.SNGL" | "MODE.MULT" | "STDEV" | "STDEV.S" | "STDEV.P" | "STDEVP" | "STDEVA" | "STDEVPA" | "VAR" | "VAR.S" | "VAR.P" | "VARP" | "VARA"
            | "VARPA" | "DEVSQ" | "AVEDEV" | "GEOMEAN" | "HARMEAN" | "SKEW" | "SKEW.P" | "KURT" | "AND" | "OR" | "XOR" | "NPV" | "CONCAT" | "TEXTJOIN"
            | "VSTACK" | "HSTACK" => false,
            "LARGE" | "SMALL" | "RANK" | "RANK.EQ" | "RANK.AVG" | "PERCENTILE" | "PERCENTILE.INC" | "PERCENTILE.EXC" | "QUARTILE" | "QUARTILE.INC"
            | "QUARTILE.EXC" | "PERCENTRANK" | "PERCENTRANK.INC" | "PERCENTRANK.EXC" | "TRIMMEAN" | "FREQUENCY" | "IRR" => true,
            _ => return Ok(None),
        };
        if !args.iter().any(|a| self.is_union(a)) {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(args.len() + 4);
        for a in args {
            match self.areas(a).transpose()? {
                None => out.push(a.clone()),
                Some(areas) if join => {
                    let mut values = Vec::new();
                    for x in &areas {
                        match self.eval(x) {
                            Value::Array(m) => values.extend(m.data.iter().cloned()),
                            v => values.push(v),
                        }
                    }
                    out.push(Expr::Lit(Value::array(Array::column(values))));
                }
                Some(areas) => out.extend(areas),
            }
        }
        Ok(Some(out))
    }

    /// `INDEX((A1:B4,D1:E4), row, column, area)` as INDEX over that one area.
    pub fn index_area(&mut self, args: &[Expr]) -> Result<Option<Vec<Expr>>, ErrorCode> {
        let Some(first) = args.first().filter(|a| args.len() == 4 || self.is_union(a)) else { return Ok(None) };
        let areas = self.areas(first).unwrap_or_else(|| Ok(vec![first.clone()]))?;
        let k = self.classic_or(args, 3, 1.0)?.trunc() as i64;
        let area = usize::try_from(k - 1).ok().and_then(|k| areas.get(k)).ok_or(if k < 1 { ErrorCode::Value } else { ErrorCode::Ref })?;
        let mut out = vec![area.clone()];
        out.extend(args.iter().skip(1).take(2).cloned());
        Ok(Some(out))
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
        let Some(text) = self.host.name_formula_at(&up, self.cell) else { return Value::err(ErrorCode::Name) };
        let Ok(expr) = parse_name_formula(&text) else { return Value::err(ErrorCode::Name) };
        self.names_in_use.push(up);
        let v = self.eval(&expr);
        self.names_in_use.pop();
        v
    }

    pub fn push_local(&mut self, name: &str, v: Value) {
        self.locals.push((name.to_uppercase(), v));
    }

    /// What an argument or LET value stands for: a LAMBDA, several areas or a value.
    pub fn bound(&mut self, e: &Expr) -> Bound {
        let lambda = match e {
            Expr::Call(n, _) if n == "LAMBDA" => Some(Arc::new(e.clone())),
            Expr::Name(n) => self.local_lambda(n),
            _ => None,
        };
        if let Some(l) = lambda {
            return Bound::Lambda(l);
        }
        match self.areas(e) {
            None => Bound::Value(self.eval(e)),
            Some(Err(e)) => Bound::Value(Value::Error(e)),
            // resolved now: names inside may mean something else where the list is used
            Some(Ok(areas)) => Bound::Areas(Arc::new(areas.iter().map(|a| self.resolved(a)).collect())),
        }
    }

    /// An area as a plain reference, or as its value when it is not one.
    fn resolved(&mut self, e: &Expr) -> Expr {
        match self.as_ref(e) {
            Some(Ok(r)) => {
                let part = |row: u64, col: u32| RefPart { row, col, row_abs: true, col_abs: true };
                let end = (r.r0 != r.r1 || r.c0 != r.c1).then(|| part(r.r1, r.c1));
                Expr::Ref(RefExpr { sheet: Some(r.sheet), start: part(r.r0, r.c0), end, whole_col: false })
            }
            Some(Err(c)) => Expr::Lit(Value::Error(c)),
            None => Expr::Lit(self.eval(e)),
        }
    }

    /// Binds a LET name or a LAMBDA parameter.
    pub fn bind(&mut self, name: &str, b: Bound) {
        let slot = self.locals.len();
        match b {
            Bound::Value(v) => self.push_local(name, v),
            Bound::Lambda(l) => {
                // it can then be called like a function
                self.push_local(name, Value::err(ErrorCode::Calc));
                self.lambdas.push((name.to_uppercase(), l, slot));
            }
            Bound::Areas(a) => {
                self.push_local(name, Value::err(ErrorCode::Value));
                self.area_lists.push((a, slot));
            }
        }
    }

    pub fn pop_locals(&mut self, n: usize) {
        let keep = self.locals.len().saturating_sub(n);
        self.locals.truncate(keep);
        self.lambdas.retain(|l| l.2 < keep);
        self.area_lists.retain(|a| a.1 < keep);
    }

    /// The areas a LET name or a LAMBDA parameter stands for.
    fn local_areas(&self, name: &str) -> Option<Arc<Vec<Expr>>> {
        if self.area_lists.is_empty() {
            return None;
        }
        let up = name.to_uppercase();
        let slot = self.locals.iter().rposition(|(k, _)| *k == up)?;
        self.area_lists.iter().rev().find(|a| a.1 == slot).map(|a| a.0.clone())
    }

    /// The LAMBDA a LET name is bound to, if the innermost binding of that name is one.
    fn local_lambda(&self, name: &str) -> Option<Arc<Expr>> {
        let up = name.to_uppercase();
        let slot = self.locals.iter().rposition(|(k, _)| *k == up)?;
        self.lambdas.iter().rev().find(|l| l.2 == slot).map(|l| l.1.clone())
    }

    /// The LAMBDA an expression stands for: a LAMBDA itself, a LET name or a defined name.
    fn lambda_of(&self, e: &Expr) -> Option<Arc<Expr>> {
        match e {
            Expr::Call(n, _) if n == "LAMBDA" => Some(Arc::new(e.clone())),
            Expr::Name(n) => {
                if let Some(l) = self.local_lambda(n) {
                    return Some(l);
                }
                let up = n.to_uppercase();
                if self.locals.iter().any(|(k, _)| *k == up) {
                    return None;
                }
                let e = parse_name_formula(&self.host.name_formula_at(&up, self.cell)?).ok()?;
                matches!(&e, Expr::Call(n, _) if n == "LAMBDA").then(|| Arc::new(e))
            }
            _ => None,
        }
    }

    /// Calls a LAMBDA: the arguments are evaluated here, then bound to its parameters.
    fn invoke(&mut self, lambda: &Expr, args: &[Expr]) -> Value {
        let Expr::Call(_, parts) = lambda else { return Value::err(ErrorCode::Value) };
        let Some((body, params)) = parts.split_last() else { return Value::err(ErrorCode::Calc) };
        if params.len() != args.len() || params.len() > 253 {
            return Value::err(ErrorCode::Value);
        }
        let mut bound = Vec::with_capacity(args.len());
        for (p, a) in params.iter().zip(args) {
            let Expr::Name(p) = p else { return Value::err(ErrorCode::Value) };
            bound.push((p, self.bound(a)));
        }
        let n = bound.len();
        for (p, b) in bound {
            self.bind(p, b);
        }
        let v = self.eval(body);
        self.pop_locals(n);
        v
    }

    /// Calls a LAMBDA (or a function given by name, as in `BYROW(A1:C3, SUM)`) with values.
    pub fn call_lambda(&mut self, f: &Expr, args: Vec<Value>) -> R {
        let args: Vec<Expr> = args.into_iter().map(Expr::Lit).collect();
        if matches!(f, Expr::Call(n, _) if n == "LAMBDA") {
            return Ok(self.invoke(f, &args));
        }
        if let Some(l) = self.lambda_of(f) {
            return Ok(self.invoke(&l, &args));
        }
        match f {
            Expr::Name(n) => Ok(self.eval(&Expr::Call(n.to_uppercase(), args))),
            _ => Err(ErrorCode::Value),
        }
    }

    /// The cells an expression refers to, or None when it is a value: references, names of
    /// references, and OFFSET, INDIRECT and INDEX over references.
    pub fn as_ref(&mut self, e: &Expr) -> Option<Result<Rect, ErrorCode>> {
        match e {
            Expr::Ref(r) => Some(self.rect(r)),
            Expr::Spill(r) => Some(self.spill_rect(r)),
            Expr::Struct(s) => Some(self.struct_ref(s).and_then(|r| self.rect(&r))),
            Expr::Name(n) => {
                let up = n.to_uppercase();
                if self.locals.iter().any(|(k, _)| *k == up) || self.names_in_use.contains(&up) || self.names_in_use.len() > 32 {
                    return None;
                }
                let e = parse_name_formula(&self.host.name_formula_at(&up, self.cell)?).ok()?;
                self.names_in_use.push(up);
                let r = self.as_ref(&e);
                self.names_in_use.pop();
                r
            }
            Expr::Call(n, args) if n == RANGE => Some(self.computed_range(args)),
            Expr::Call(n, args) if n == INTERSECT => Some(self.intersection(args)),
            Expr::Call(n, args) => super::functions_more::computed_ref(self, n, args),
            _ => None,
        }
    }

    /// `A1:INDEX(A:A, 5)`: the smallest area around both ends.
    fn computed_range(&mut self, ends: &[Expr]) -> Result<Rect, ErrorCode> {
        let [a, b] = ends else { return Err(ErrorCode::Value) };
        let a = self.as_ref(a).ok_or(ErrorCode::Value)??;
        let b = self.as_ref(b).ok_or(ErrorCode::Value)??;
        if !a.sheet.eq_ignore_ascii_case(&b.sheet) {
            return Err(ErrorCode::Value);
        }
        let r = Rect { r0: a.r0.min(b.r0), c0: a.c0.min(b.c0), r1: a.r1.max(b.r1), c1: a.c1.max(b.c1), sheet: a.sheet };
        self.note_dynamic(&r)?;
        Ok(r)
    }

    /// `A1:B5 B2:C9`: the cells both have, `#NULL!` when there are none.
    fn intersection(&mut self, sides: &[Expr]) -> Result<Rect, ErrorCode> {
        let [a, b] = sides else { return Err(ErrorCode::Value) };
        let a = self.as_ref(a).ok_or(ErrorCode::Value)??;
        let b = self.as_ref(b).ok_or(ErrorCode::Value)??;
        let r = Rect { r0: a.r0.max(b.r0), c0: a.c0.max(b.c0), r1: a.r1.min(b.r1), c1: a.c1.min(b.c1), sheet: a.sheet };
        if !r.sheet.eq_ignore_ascii_case(&b.sheet) || r.r0 > r.r1 || r.c0 > r.c1 {
            return Err(ErrorCode::Null);
        }
        Ok(r)
    }

    /// Records an area the formula reads that its text does not show. Such an area may not
    /// touch an encrypted column: whoever checks a formula by its text could not see it.
    pub fn note_dynamic(&mut self, r: &Rect) -> Result<(), ErrorCode> {
        if self.host.any_encrypted(&r.sheet, r.c0, r.c1) {
            return Err(ErrorCode::Ref);
        }
        if !self.dynamic.contains(r) {
            self.dynamic.push(r.clone());
        }
        Ok(())
    }

    /// The areas read through computed references so far.
    pub fn take_dynamic(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.dynamic)
    }

    /// The reference a structured reference stands for: cells of a table, or the columns of a
    /// sheet with those names (with `@` in the formula's own row).
    pub fn struct_ref(&self, s: &StructRef) -> Result<RefExpr, ErrorCode> {
        if let Some(r) = self.host.table_ref(&self.sheet, self.cell, s) {
            return r;
        }
        if s.headers || s.totals || s.column.is_empty() {
            return Err(ErrorCode::Ref);
        }
        let sheet = s.table.clone().unwrap_or_else(|| self.sheet.clone());
        let find = |name: &str| self.host.column_index(&sheet, name).ok_or(ErrorCode::Ref);
        let a = find(&s.column)?;
        let b = s.last.as_deref().map_or(Ok(a), find)?;
        let part = |row: u64, col: u32| RefPart { row, col, row_abs: true, col_abs: true };
        let sheet = s.table.clone();
        if s.at {
            let row = self.cell.ok_or(ErrorCode::Value)?.row;
            return Ok(RefExpr { sheet, start: part(row, a.min(b)), end: (a != b).then(|| part(row, a.max(b))), whole_col: false });
        }
        Ok(RefExpr { sheet, start: part(0, a.min(b)), end: Some(part(0, a.max(b))), whole_col: true })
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
        } else if r.start.col == 0 && r.end.is_some_and(|e| e.col == 16_383) {
            c1 = self.host.used_cols(&sheet).clamp(1, 16_384) - 1;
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
        if rows.saturating_mul(cols) > MAX_RANGE_CELLS {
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

    /// `number_or` of the functions Excel had before dynamic arrays: an argument left empty between
    /// commas is 0, not the default.
    pub fn classic_or(&mut self, args: &[Expr], i: usize, default: f64) -> Result<f64, ErrorCode> {
        args.get(i).map_or(Ok(default), |e| self.number(e))
    }

    /// `bool_or` of those functions: empty is FALSE.
    pub fn classic_bool(&mut self, args: &[Expr], i: usize, default: bool) -> Result<bool, ErrorCode> {
        args.get(i).map_or(Ok(default), |e| self.boolean(e))
    }

    /// The cells of a criteria range or of `COUNTBLANK`: an error in the only cell stays a value.
    pub fn cells(&mut self, e: &Expr) -> Result<Arc<Array>, ErrorCode> {
        match self.eval(e) {
            Value::Array(a) => Ok(a),
            Value::Error(x) if !matches!(self.as_ref(e), Some(Ok(_))) => Err(x),
            v => Ok(Arc::new(Array::new(1, 1, vec![v]))),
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

    /// `array` for a range that is a table with its titles in the first row. Titles that are the
    /// names of the sheet's columns instead are put on top of it.
    pub fn table(&mut self, e: &Expr) -> Result<Arc<Array>, ErrorCode> {
        let a = self.array(e)?;
        let Some(Ok(r)) = self.as_ref(e) else { return Ok(a) };
        if r.cols() as usize != a.cols || !self.host.titled_by_names(&r.sheet, r.r0, r.c0, r.c1) {
            return Ok(a);
        }
        let titles = (r.c0..=r.c1).map(|c| Value::text(self.host.column_title(&r.sheet, c)));
        Ok(Arc::new(Array::new(a.rows + 1, a.cols, titles.chain(a.data.iter().cloned()).collect())))
    }

    /// Flattened argument values for aggregates. Values that come from references or arrays
    /// skip text, booleans and blanks (Excel); directly typed arguments are coerced.
    pub fn aggregate_values(&mut self, args: &[Expr], keep_errors: bool) -> Result<Vec<Value>, ErrorCode> {
        self.collect_values(args, keep_errors).map(|(v, _)| v)
    }

    /// `aggregate_values` without errors, and whether every value was a date (MIN and MAX of
    /// dates are dates).
    pub fn aggregate_values_dates(&mut self, args: &[Expr]) -> Result<(Vec<Value>, bool), ErrorCode> {
        self.collect_values(args, false).map(|(v, dates)| {
            let all = !v.is_empty() && dates == v.len();
            (v, all)
        })
    }

    /// The values and how many of them were dates.
    fn collect_values(&mut self, args: &[Expr], keep_errors: bool) -> Result<(Vec<Value>, usize), ErrorCode> {
        let mut out = Vec::new();
        let mut dates = 0;
        for a in args {
            // `MIN(5,)`: an omitted argument is 0
            if matches!(a, Expr::Missing) {
                out.push(Value::int(0));
                continue;
            }
            match self.eval(a) {
                Value::Array(arr) => {
                    for v in arr.data.iter() {
                        match v {
                            Value::Error(e) if !keep_errors => return Err(*e),
                            v if v.is_numeric() => out.push(v.clone()),
                            Value::Date(d) => {
                                dates += 1;
                                out.push(Value::num(d.to_excel_serial()));
                            }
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
                    let is_ref = functions::is_reference(a) || matches!(a, Expr::Name(_));
                    match v {
                        v if v.is_numeric() => out.push(v),
                        Value::Date(d) => {
                            dates += 1;
                            out.push(Value::num(d.to_excel_serial()));
                        }
                        Value::Bool(b) if !is_ref => out.push(Value::int(i64::from(b))),
                        Value::Text(s) if !is_ref => {
                            let p = ops::coerce_numeric_text(&Value::Text(s));
                            out.push(if p.is_numeric() { p } else { Value::num(to_number(&p)?) });
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok((out, dates))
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
        Value::Text(s) => match ops::coerce_numeric_text(v).as_f64() {
            Some(x) => Ok(x),
            None => functions::text_date(s).map_or(Err(ErrorCode::Value), |d| to_number(&d)),
        },
        Value::Array(a) => a.data.first().map_or(Ok(0.0), to_number),
        v => v.as_f64().ok_or(ErrorCode::Value),
    }
}

/// Date argument: a date value, an Excel serial number (0 is `1900-01-00`) or either as text.
pub fn to_date(v: &Value) -> Result<IsoDate, ErrorCode> {
    let serial = |n: f64| if (0.0..1.0).contains(&n) { IsoDate::from_serial(0) } else { IsoDate::from_excel_serial(n) }.ok_or(ErrorCode::Num);
    match v {
        Value::Date(d) => Ok(*d),
        Value::Error(e) => Err(*e),
        Value::Text(s) => match functions::read_date(s) {
            Some(d) => Ok(d),
            None => serial(to_number(v)?),
        },
        v => serial(to_number(v)?),
    }
}
