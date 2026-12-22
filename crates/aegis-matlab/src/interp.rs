//! Tree-walking interpreter.

use crate::ast::{Access, Expr, Function, Program, Stmt, Target};
use crate::host::Host;
use crate::index::{self, Index};
use crate::ops;
use crate::value::{CellArray, Class, Func, Lambda, MValue, Matrix, StructValue};
use crate::{builtins, format};
use aegis_stem::rng::Rng;
use num_complex::Complex64;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 400_000;
const MAX_CALL_DEPTH: usize = 60;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_steps: u64,
    pub time: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { max_steps: 20_000_000, time: Duration::from_secs(60) }
    }
}

enum Flow {
    Next,
    Break,
    Continue,
    Return,
}

pub struct Interp<'a> {
    pub(crate) scopes: Vec<HashMap<String, MValue>>,
    pub(crate) functions: HashMap<String, Rc<Function>>,
    pub out: String,
    pub host: Host<'a>,
    pub limits: Limits,
    pub format_long: bool,
    pub rng: Rng,
    pub last_error_id: String,
    steps: u64,
    started: Instant,
    depth: usize,
    /// sizes `end` refers to, innermost last
    ends: Vec<usize>,
    /// value of the last expression or assignment, for `MATLAB.EVAL`
    pub last_value: Option<MValue>,
}

impl<'a> Interp<'a> {
    pub fn new(host: Host<'a>) -> Interp<'a> {
        Interp {
            scopes: vec![HashMap::new()],
            functions: HashMap::new(),
            out: String::new(),
            host,
            limits: Limits::default(),
            format_long: false,
            rng: Rng::new(0),
            last_error_id: String::new(),
            steps: 0,
            started: Instant::now(),
            depth: 0,
            ends: Vec::new(),
            last_value: None,
        }
    }

    pub fn variables(&self) -> Vec<(String, MValue)> {
        let mut v: Vec<(String, MValue)> = self.scopes[0].iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    pub fn get_var(&self, name: &str) -> Option<&MValue> {
        self.scopes.last().and_then(|s| s.get(name))
    }

    pub fn set_var(&mut self, name: &str, value: MValue) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string(), value);
        }
    }

    pub fn clear_vars(&mut self, names: &[String]) {
        if let Some(s) = self.scopes.last_mut() {
            if names.is_empty() || names.iter().any(|n| n == "all") {
                s.clear();
            } else {
                for n in names {
                    s.remove(n);
                }
            }
        }
    }

    pub fn print(&mut self, text: &str) {
        if self.out.len() >= MAX_OUTPUT {
            return;
        }
        self.out.push_str(text);
        if self.out.len() >= MAX_OUTPUT {
            self.out.push_str("\n... output truncated ...\n");
        }
    }

    /// Counts work and stops runaway scripts.
    pub fn step(&mut self) -> Result<(), String> {
        self.steps += 1;
        if self.steps > self.limits.max_steps {
            return Err("the script ran for too many steps and was stopped".into());
        }
        if self.steps.is_multiple_of(256) && self.started.elapsed() > self.limits.time {
            return Err(format!("the script ran longer than {} s and was stopped", self.limits.time.as_secs()));
        }
        Ok(())
    }

    pub fn run(&mut self, program: &Program) -> Result<(), String> {
        for f in &program.functions {
            self.functions.insert(f.name.clone(), Rc::new(f.clone()));
        }
        self.block(&program.body).map(|_| ())
    }

    fn block(&mut self, stmts: &[Stmt]) -> Result<Flow, String> {
        for s in stmts {
            match self.statement(s)? {
                Flow::Next => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Next)
    }

    fn statement(&mut self, s: &Stmt) -> Result<Flow, String> {
        let line = match s {
            Stmt::Expr { line, .. }
            | Stmt::Assign { line, .. }
            | Stmt::If { line, .. }
            | Stmt::For { line, .. }
            | Stmt::While { line, .. }
            | Stmt::Switch { line, .. }
            | Stmt::Command { line, .. } => Some(*line),
            _ => None,
        };
        let result = self.step().and_then(|()| self.statement_inner(s));
        result.map_err(|e| match line {
            Some(l) if !e.starts_with("line ") => format!("line {l}: {e}"),
            _ => e,
        })
    }

    fn statement_inner(&mut self, s: &Stmt) -> Result<Flow, String> {
        match s {
            Stmt::Expr { expr, show, .. } => {
                // a bare variable shows under its own name; anything else becomes `ans`
                if let Expr::Ident(name) = expr {
                    if let Some(v) = self.get_var(name).cloned() {
                        self.last_value = Some(v.clone());
                        if *show {
                            let text = format::show(name, &v, self.format_long);
                            self.print(&text);
                        }
                        return Ok(Flow::Next);
                    }
                }
                let values = self.eval_multi(expr, 0)?;
                if let Some(v) = values.into_iter().next() {
                    self.set_var("ans", v.clone());
                    self.last_value = Some(v.clone());
                    if *show {
                        let text = format::show("ans", &v, self.format_long);
                        self.print(&text);
                    }
                }
                Ok(Flow::Next)
            }
            Stmt::Assign { targets, value, show, .. } => {
                let values = if targets.len() == 1 {
                    vec![self.eval(value)?]
                } else {
                    let values = self.eval_multi(value, targets.len())?;
                    if values.len() < targets.len() {
                        return Err(format!("{} outputs requested, but only {} are returned", targets.len(), values.len()));
                    }
                    values
                };
                for (t, v) in targets.iter().zip(values) {
                    if t.name == "~" {
                        continue;
                    }
                    let delete = t.path.len() == 1 && matches!(t.path[0], Access::Paren(_)) && is_empty_literal(value);
                    self.assign(t, v, delete)?;
                    let stored = self.get_var(&t.name).cloned().unwrap_or_default();
                    self.last_value = Some(stored.clone());
                    if *show {
                        let text = format::show(&t.name, &stored, self.format_long);
                        self.print(&text);
                    }
                }
                Ok(Flow::Next)
            }
            Stmt::If { arms, otherwise, .. } => {
                for (cond, body) in arms {
                    if self.condition(cond)? {
                        return self.block(body);
                    }
                }
                self.block(otherwise)
            }
            Stmt::For { var, over, body, .. } => {
                // `for i = 1:n` iterates without building the whole range
                if let Expr::Range(a, step, b) = over {
                    let start = self.eval(a)?.to_scalar()?;
                    let inc = match step {
                        Some(s) => self.eval(s)?.to_scalar()?,
                        None => 1.0,
                    };
                    let stop = self.eval(b)?.to_scalar()?;
                    let count = range_len(start, inc, stop);
                    if count == 0 {
                        self.set_var(var, MValue::empty());
                    }
                    for k in 0..count {
                        self.step()?;
                        self.set_var(var, MValue::scalar(start + inc * k as f64));
                        match self.block(body)? {
                            Flow::Break => break,
                            Flow::Return => return Ok(Flow::Return),
                            _ => {}
                        }
                    }
                    return Ok(Flow::Next);
                }
                let v = self.eval(over)?;
                let (rows, cols) = v.dims();
                if rows == 0 || cols == 0 {
                    self.set_var(var, MValue::empty());
                }
                for c in 0..if rows == 0 { 0 } else { cols } {
                    self.step()?;
                    let column = index::index_value(&v, &[Index::All, Index::List { pos: vec![c], rows: 1, cols: 1, mask: false }])?;
                    self.set_var(var, column);
                    match self.block(body)? {
                        Flow::Break => break,
                        Flow::Return => return Ok(Flow::Return),
                        _ => {}
                    }
                }
                Ok(Flow::Next)
            }
            Stmt::While { cond, body, .. } => {
                while self.condition(cond)? {
                    self.step()?;
                    match self.block(body)? {
                        Flow::Break => break,
                        Flow::Return => return Ok(Flow::Return),
                        _ => {}
                    }
                }
                Ok(Flow::Next)
            }
            Stmt::Switch { subject, cases, otherwise, .. } => {
                let v = self.eval(subject)?;
                for (case, body) in cases {
                    let c = self.eval(case)?;
                    let hit = match &c {
                        MValue::Cell(a) => a.data.iter().any(|x| switch_match(&v, x)),
                        x => switch_match(&v, x),
                    };
                    if hit {
                        return self.block(body);
                    }
                }
                self.block(otherwise)
            }
            Stmt::Try { body, error_var, handler } => {
                let depth = self.scopes.len();
                let ends = self.ends.len();
                let calls = self.depth;
                match self.block(body) {
                    Ok(flow) => Ok(flow),
                    Err(e) => {
                        // limits are not catchable: a script must not be able to run forever
                        if e.contains("was stopped") {
                            return Err(e);
                        }
                        self.scopes.truncate(depth);
                        self.ends.truncate(ends);
                        self.depth = calls;
                        if let Some(name) = error_var {
                            let message = match e.split_once(": ") {
                                Some((l, rest)) if l.starts_with("line ") => rest.to_string(),
                                _ => e,
                            };
                            let mut s = StructValue::default();
                            s.set("message", MValue::string(&message));
                            s.set("identifier", MValue::string(&self.last_error_id));
                            self.set_var(name, MValue::Struct(Box::new(s)));
                        }
                        self.block(handler)
                    }
                }
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
            Stmt::Return => Ok(Flow::Return),
            Stmt::Command { name, args, .. } => {
                match name.as_str() {
                    "format" => self.format_long = args.first().is_some_and(|a| a == "long"),
                    "clear" => self.clear_vars(args),
                    "hold" => self.host.hold(args.first().map(String::as_str)),
                    "close" => self.host.close_figures(),
                    "load" | "save" => {
                        let words = args.iter().map(|a| MValue::string(a)).collect();
                        self.call(name, words, 0)?;
                    }
                    // display-only settings have nothing to change here
                    _ => {}
                }
                Ok(Flow::Next)
            }
        }
    }

    fn condition(&mut self, e: &Expr) -> Result<bool, String> {
        let v = self.eval(e)?;
        Ok(v.num()?.truthy())
    }

    // ---- assignment --------------------------------------------------------------------------

    fn assign(&mut self, t: &Target, value: MValue, delete: bool) -> Result<(), String> {
        if t.path.is_empty() {
            self.set_var(&t.name, value);
            return Ok(());
        }
        // take the variable out to avoid copying it, unless a subscript reads it (`v(v > 0) = 1`)
        let mut mentioned = Vec::new();
        for access in &t.path {
            match access {
                Access::Paren(args) | Access::Brace(args) => args.iter().for_each(|e| identifiers(e, &mut mentioned)),
                Access::DynField(e) => identifiers(e, &mut mentioned),
                Access::Field(_) => {}
            }
        }
        let current = if mentioned.contains(&t.name) { self.get_var(&t.name).cloned() } else { self.scopes.last_mut().and_then(|s| s.remove(&t.name)) };
        let mut slot = current.unwrap_or_default();
        let result = self.assign_path(&mut slot, &t.path, value, delete);
        self.set_var(&t.name, slot);
        result
    }

    fn assign_path(&mut self, slot: &mut MValue, path: &[Access], value: MValue, delete: bool) -> Result<(), String> {
        let (first, rest) = (&path[0], &path[1..]);
        match first {
            Access::Field(_) | Access::DynField(_) => {
                let name = match first {
                    Access::Field(n) => n.clone(),
                    Access::DynField(e) => self.eval(e)?.to_text()?,
                    _ => unreachable!("matched above"),
                };
                if slot.is_empty() && !matches!(slot, MValue::Struct(_)) {
                    *slot = MValue::Struct(Box::default());
                }
                let MValue::Struct(s) = slot else { return Err(format!("cannot set the field '{name}' of a {}", slot.class_name())) };
                let mut field = s.get(&name).cloned().unwrap_or_default();
                if rest.is_empty() {
                    field = value;
                } else {
                    self.assign_path(&mut field, rest, value, delete)?;
                }
                s.set(&name, field);
                Ok(())
            }
            Access::Paren(args) => {
                if matches!(slot, MValue::Struct(_)) {
                    return Err("struct arrays are not supported; use a cell array of structs".into());
                }
                let idx = self.indices(args, slot.dims())?;
                if rest.is_empty() {
                    if delete {
                        return index::delete_value(slot, &idx);
                    }
                    return index::assign_value(slot, &idx, &value);
                }
                let mut element = index::index_value(slot, &idx)?;
                self.assign_path(&mut element, rest, value, delete)?;
                index::assign_value(slot, &idx, &element)
            }
            Access::Brace(args) => {
                if matches!(slot, MValue::Num(m) if m.is_empty()) {
                    *slot = MValue::Cell(CellArray { rows: 0, cols: 0, data: Vec::new() });
                }
                if !matches!(slot, MValue::Cell(_)) {
                    return Err(format!("brace indexing needs a cell array, not a {}", slot.class_name()));
                }
                let idx = self.indices(args, slot.dims())?;
                let mut element = match index::index_value(slot, &idx) {
                    Ok(MValue::Cell(c)) if c.data.len() == 1 => c.data[0].clone(),
                    Ok(MValue::Cell(c)) if !c.data.is_empty() => return Err("brace assignment must address one cell".into()),
                    _ => MValue::empty(),
                };
                if rest.is_empty() {
                    element = value;
                } else {
                    self.assign_path(&mut element, rest, value, delete)?;
                }
                index::assign_value(slot, &idx, &MValue::Cell(CellArray::row(vec![element])))
            }
        }
    }

    // ---- expressions -------------------------------------------------------------------------

    pub fn eval(&mut self, e: &Expr) -> Result<MValue, String> {
        let mut v = self.eval_multi(e, 1)?;
        if v.is_empty() {
            return Err("the expression does not return a value".into());
        }
        if matches!(e, Expr::CellIndex(..)) && v.len() > 1 {
            return Err("this cell index gives several values where one is needed".into());
        }
        Ok(v.swap_remove(0))
    }

    /// Evaluates an expression that may give several values (calls and `c{:}`).
    pub fn eval_multi(&mut self, e: &Expr, nargout: usize) -> Result<Vec<MValue>, String> {
        let one = |v: MValue| Ok(vec![v]);
        match e {
            Expr::Num(v) => one(MValue::scalar(*v)),
            Expr::Imag(v) => one(MValue::Num(Matrix::from_complex(1, 1, vec![Complex64::new(0.0, *v)]))),
            Expr::Str(s) => one(MValue::string(s)),
            Expr::Ident(name) => match self.get_var(name) {
                Some(v) => one(v.clone()),
                None => self.call(name, Vec::new(), nargout),
            },
            Expr::Colon => one(MValue::string(":")),
            Expr::End => {
                let n = *self.ends.last().ok_or("'end' is only valid inside an index")?;
                one(MValue::scalar(n as f64))
            }
            Expr::Unary(op, a) => {
                let v = self.eval(a)?;
                let m = v.num()?;
                match *op {
                    "+" => one(MValue::Num(Matrix { class: Class::Double, ..m.clone() })),
                    "-" => {
                        let mut out = m.clone();
                        out.class = Class::Double;
                        out.re.iter_mut().for_each(|x| *x = -*x);
                        if let Some(im) = &mut out.im {
                            im.iter_mut().for_each(|x| *x = -*x);
                        }
                        one(MValue::Num(out))
                    }
                    _ => one(MValue::Num(Matrix::new(m.rows, m.cols, m.re.iter().map(|x| f64::from(u8::from(*x == 0.0))).collect()).into_logical())),
                }
            }
            Expr::Binary(op @ ("&&" | "||"), a, b) => {
                let first = self.eval(a)?.num()?.truthy();
                let result = if *op == "&&" { first && self.eval(b)?.num()?.truthy() } else { first || self.eval(b)?.num()?.truthy() };
                one(MValue::boolean(result))
            }
            Expr::Binary(op, a, b) => {
                let x = self.eval(a)?;
                let y = self.eval(b)?;
                self.step()?;
                one(ops::binary(op, &x, &y)?)
            }
            Expr::Range(a, step, b) => {
                let start = self.eval(a)?.to_scalar()?;
                let inc = match step {
                    Some(s) => self.eval(s)?.to_scalar()?,
                    None => 1.0,
                };
                let stop = self.eval(b)?.to_scalar()?;
                let n = range_len(start, inc, stop);
                crate::value::check_size(1, n)?;
                let values: Vec<f64> = (0..n).map(|k| start + inc * k as f64).collect();
                let cols = values.len();
                one(MValue::Num(Matrix::new(1, cols, values)))
            }
            Expr::Transpose(a, conjugate) => match self.eval(a)? {
                MValue::Num(m) => one(MValue::Num(m.transpose(*conjugate))),
                MValue::Cell(c) => {
                    let mut data = Vec::with_capacity(c.data.len());
                    for r in 0..c.rows {
                        for col in 0..c.cols {
                            data.push(c.data[col * c.rows + r].clone());
                        }
                    }
                    one(MValue::Cell(CellArray { rows: c.cols, cols: c.rows, data }))
                }
                other => one(other),
            },
            Expr::Matrix(rows) => {
                let mut built = Vec::with_capacity(rows.len());
                for row in rows {
                    built.push(self.elements(row)?);
                }
                one(concatenate(built)?)
            }
            Expr::CellLiteral(rows) => {
                let mut blocks = Vec::with_capacity(rows.len());
                for row in rows {
                    let items = self
                        .elements(row)?
                        .into_iter()
                        .map(|v| match v {
                            MValue::Cell(c) => MValue::Cell(c),
                            other => MValue::Cell(CellArray::row(vec![other])),
                        })
                        .collect();
                    blocks.push(items);
                }
                match concatenate(blocks)? {
                    MValue::Num(m) if m.is_empty() => one(MValue::Cell(CellArray { rows: 0, cols: 0, data: Vec::new() })),
                    v => one(v),
                }
            }
            Expr::Index(base, args) => {
                if let Expr::Ident(name) = base.as_ref() {
                    if self.get_var(name).is_none() {
                        let values = self.arguments(args)?;
                        return self.call(name, values, nargout);
                    }
                    // index the variable in place, without copying it first
                    if !matches!(self.get_var(name), Some(MValue::Func(_))) {
                        let dims = self.get_var(name).map(MValue::dims).unwrap_or((0, 0));
                        let idx = self.indices(args, dims)?;
                        let v = self.get_var(name).ok_or("the variable was cleared")?;
                        return one(index::index_value(v, &idx)?);
                    }
                }
                let target = self.eval(base)?;
                if let MValue::Func(f) = &target {
                    let values = self.arguments(args)?;
                    return self.call_handle(f, values, nargout);
                }
                let idx = self.indices(args, target.dims())?;
                one(index::index_value(&target, &idx)?)
            }
            Expr::CellIndex(base, args) => {
                let target = self.eval(base)?;
                if !matches!(target, MValue::Cell(_)) {
                    return Err(format!("brace indexing needs a cell array, not a {}", target.class_name()));
                }
                let idx = self.indices(args, target.dims())?;
                match index::index_value(&target, &idx)? {
                    MValue::Cell(c) => Ok(c.data),
                    other => one(other),
                }
            }
            Expr::Field(base, name) => {
                let target = self.eval(base)?;
                one(field_of(&target, name)?)
            }
            Expr::DynField(base, name) => {
                let target = self.eval(base)?;
                let name = self.eval(name)?.to_text()?;
                one(field_of(&target, &name)?)
            }
            Expr::FuncHandle(name) => one(MValue::Func(Func::Named(name.clone()))),
            Expr::Lambda(params, body, source) => {
                let mut names = Vec::new();
                identifiers(body, &mut names);
                let captured = names.into_iter().filter(|n| !params.contains(n)).filter_map(|n| self.get_var(&n).map(|v| (n.clone(), v.clone()))).collect();
                one(MValue::Func(Func::Anonymous(Rc::new(Lambda { params: params.clone(), body: (**body).clone(), captured, source: source.clone() }))))
            }
        }
    }

    /// Call or cell/matrix elements, where `c{:}` expands to several values.
    fn elements(&mut self, exprs: &[Expr]) -> Result<Vec<MValue>, String> {
        let mut out = Vec::with_capacity(exprs.len());
        for e in exprs {
            if matches!(e, Expr::CellIndex(..)) {
                out.extend(self.eval_multi(e, 1)?);
            } else {
                out.push(self.eval(e)?);
            }
        }
        Ok(out)
    }

    fn arguments(&mut self, exprs: &[Expr]) -> Result<Vec<MValue>, String> {
        self.elements(exprs)
    }

    fn indices(&mut self, args: &[Expr], dims: (usize, usize)) -> Result<Vec<Index>, String> {
        let n = args.len();
        let mut out = Vec::with_capacity(n);
        for (k, a) in args.iter().enumerate() {
            if matches!(a, Expr::Colon) {
                out.push(Index::All);
                continue;
            }
            let extent = match (n, k) {
                (1, _) => dims.0 * dims.1,
                (_, 0) => dims.0,
                (_, 1) => dims.1,
                _ => 1,
            };
            self.ends.push(extent);
            let v = self.eval(a);
            self.ends.pop();
            let v = v?;
            // `":"` passed through a variable also selects everything
            if v.is_char() && v.to_text().is_ok_and(|t| t == ":") {
                out.push(Index::All);
            } else {
                out.push(Index::from_value(&v)?);
            }
        }
        Ok(out)
    }

    // ---- calls -------------------------------------------------------------------------------

    pub fn call(&mut self, name: &str, args: Vec<MValue>, nargout: usize) -> Result<Vec<MValue>, String> {
        self.step()?;
        if let Some(f) = self.functions.get(name).cloned() {
            return self.call_user(&f, args, nargout);
        }
        match builtins::call(self, name, &args, nargout) {
            Some(r) => r,
            None if args.is_empty() => Err(format!("undefined variable or function '{name}'")),
            None => Err(format!("undefined function '{name}' (it is not one of the supported functions)")),
        }
    }

    fn call_user(&mut self, f: &Function, args: Vec<MValue>, nargout: usize) -> Result<Vec<MValue>, String> {
        let variadic = f.params.last().is_some_and(|p| p == "varargin");
        let fixed = if variadic { f.params.len() - 1 } else { f.params.len() };
        if args.len() > fixed && !variadic {
            return Err(format!("too many input arguments for '{}'", f.name));
        }
        self.depth += 1;
        if self.depth > MAX_CALL_DEPTH {
            self.depth -= 1;
            return Err(format!("'{}' recursed too deeply and was stopped", f.name));
        }
        let mut scope = HashMap::new();
        scope.insert("nargin__".to_string(), MValue::scalar(args.len() as f64));
        scope.insert("nargout__".to_string(), MValue::scalar(nargout as f64));
        let mut rest = args;
        let extra = if rest.len() > fixed { rest.split_off(fixed) } else { Vec::new() };
        for (p, v) in f.params.iter().take(fixed).zip(rest) {
            scope.insert(p.clone(), v);
        }
        if variadic {
            scope.insert("varargin".into(), MValue::Cell(CellArray::row(extra)));
        }
        self.scopes.push(scope);
        let result = self.block(&f.body);
        let scope = self.scopes.pop().unwrap_or_default();
        self.depth -= 1;
        result?;
        let wanted = nargout.max(1);
        let mut out = Vec::new();
        for (i, name) in f.outputs.iter().enumerate() {
            if i >= wanted {
                break;
            }
            if name == "varargout" {
                if let Some(MValue::Cell(c)) = scope.get(name) {
                    out.extend(c.data.iter().take(wanted - i).cloned());
                }
                break;
            }
            match scope.get(name) {
                Some(v) => out.push(v.clone()),
                None if i < nargout.max(1) && (nargout > 0 || i == 0) => {
                    if nargout == 0 {
                        break;
                    }
                    return Err(format!("output '{name}' of '{}' was never assigned", f.name));
                }
                None => break,
            }
        }
        Ok(out)
    }

    pub fn call_handle(&mut self, f: &Func, args: Vec<MValue>, nargout: usize) -> Result<Vec<MValue>, String> {
        match f {
            Func::Named(n) => self.call(n, args, nargout),
            Func::Anonymous(l) => {
                if args.len() > l.params.len() {
                    return Err(format!("too many input arguments for {}", l.source));
                }
                self.step()?;
                self.depth += 1;
                if self.depth > MAX_CALL_DEPTH {
                    self.depth -= 1;
                    return Err("an anonymous function recursed too deeply and was stopped".into());
                }
                let mut scope: HashMap<String, MValue> = l.captured.iter().cloned().collect();
                for (p, v) in l.params.iter().zip(args) {
                    scope.insert(p.clone(), v);
                }
                // `end` inside the body refers to its own indexing, not the caller's
                let ends = std::mem::take(&mut self.ends);
                self.scopes.push(scope);
                let result = self.eval_multi(&l.body, nargout);
                self.scopes.pop();
                self.ends = ends;
                self.depth -= 1;
                result
            }
        }
    }

    /// Calls a function value or a function name and returns its first result.
    pub fn apply(&mut self, f: &MValue, args: Vec<MValue>) -> Result<MValue, String> {
        let out = match f {
            MValue::Func(f) => self.call_handle(f, args, 1)?,
            v if v.is_char() => self.call(&v.to_text()?, args, 1)?,
            other => return Err(format!("expected a function handle, got a {}", other.class_name())),
        };
        out.into_iter().next().ok_or_else(|| "the function returned no value".into())
    }

    pub fn nargs(&self, which: &str) -> Result<MValue, String> {
        self.get_var(which).cloned().ok_or_else(|| "nargin/nargout are only available inside a function".into())
    }

    pub fn is_user_function(&self, name: &str) -> bool {
        self.functions.contains_key(name)
    }
}

fn field_of(v: &MValue, name: &str) -> Result<MValue, String> {
    match v {
        MValue::Struct(s) => s.get(name).cloned().ok_or_else(|| format!("there is no field '{name}'")),
        other => Err(format!("a {} has no fields", other.class_name())),
    }
}

fn is_empty_literal(e: &Expr) -> bool {
    matches!(e, Expr::Matrix(rows) if rows.is_empty())
}

fn switch_match(v: &MValue, case: &MValue) -> bool {
    match (v, case) {
        (a, b) if a.is_char() || b.is_char() => a.is_char() && b.is_char() && a.to_text().ok() == b.to_text().ok(),
        (MValue::Num(a), MValue::Num(b)) => a.is_scalar() && b.re.contains(&a.re[0]),
        _ => false,
    }
}

/// Number of elements of `start:step:stop`.
pub fn range_len(start: f64, step: f64, stop: f64) -> usize {
    if !(start.is_finite() && step.is_finite() && stop.is_finite()) || step == 0.0 {
        return 0;
    }
    let n = ((stop - start) / step * (1.0 + 1e-12) + 1e-10).floor();
    if n < 0.0 {
        0
    } else {
        (n as usize).saturating_add(1)
    }
}

/// `[a b; c d]`: join each row horizontally, then the rows vertically.
pub fn concatenate(rows: Vec<Vec<MValue>>) -> Result<MValue, String> {
    let mut joined = Vec::with_capacity(rows.len());
    for row in rows {
        if !row.is_empty() {
            joined.push(join(row, false)?);
        }
    }
    if joined.is_empty() {
        return Ok(MValue::empty());
    }
    join(joined, true)
}

/// Joins values vertically (`down`) or horizontally. Empty numeric arrays disappear.
pub fn join(items: Vec<MValue>, down: bool) -> Result<MValue, String> {
    if items.len() == 1 {
        return Ok(items.into_iter().next().unwrap_or_default());
    }
    if items.iter().any(|v| matches!(v, MValue::Cell(_))) {
        let mut cells = Vec::with_capacity(items.len());
        for v in items {
            match v {
                MValue::Cell(c) => cells.push(c),
                v if v.is_empty() => {}
                other => cells.push(CellArray::row(vec![other])),
            }
        }
        cells.retain(|c| !c.data.is_empty());
        let parts: Vec<(usize, usize, Vec<MValue>)> = cells.into_iter().map(|c| (c.rows, c.cols, c.data)).collect();
        let (rows, cols, data) = join_parts(parts, down)?;
        return Ok(MValue::Cell(CellArray { rows, cols, data }));
    }
    if items.iter().any(|v| !matches!(v, MValue::Num(_))) {
        return Err("only arrays and cells can be concatenated".into());
    }
    let matrices: Vec<Matrix> = items.into_iter().filter_map(|v| v.into_num().ok()).collect();
    let all_char = matrices.iter().any(|m| m.class == Class::Char);
    let all_logical = matrices.iter().all(|m| m.class == Class::Logical);
    let complex = matrices.iter().any(Matrix::is_complex);
    if all_char && down {
        let widths: Vec<usize> = matrices.iter().filter(|m| !m.is_empty()).map(|m| m.cols).collect();
        if widths.windows(2).any(|w| w[0] != w[1]) {
            return Err("text rows have different lengths; use a cell array {'a'; 'bbb'}".into());
        }
    }
    let parts: Vec<(usize, usize, Vec<Complex64>)> = matrices.into_iter().filter(|m| !m.is_empty()).map(|m| (m.rows, m.cols, m.complex_values())).collect();
    let (rows, cols, data) = join_parts(parts, down)?;
    let mut m = if complex { Matrix::from_complex(rows, cols, data) } else { Matrix::new(rows, cols, data.into_iter().map(|z| z.re).collect()) };
    m.class = if all_char {
        Class::Char
    } else if all_logical && !m.is_empty() {
        Class::Logical
    } else {
        Class::Double
    };
    Ok(MValue::Num(m))
}

fn join_parts<T: Clone>(parts: Vec<(usize, usize, Vec<T>)>, down: bool) -> Result<(usize, usize, Vec<T>), String> {
    if parts.is_empty() {
        return Ok((0, 0, Vec::new()));
    }
    let (r0, c0) = (parts[0].0, parts[0].1);
    if down {
        if parts.iter().any(|p| p.1 != c0) {
            return Err("vertical concatenation needs the same number of columns".into());
        }
        let rows: usize = parts.iter().map(|p| p.0).sum();
        crate::value::check_size(rows, c0)?;
        let mut data = Vec::with_capacity(rows * c0);
        for c in 0..c0 {
            for p in &parts {
                data.extend_from_slice(&p.2[c * p.0..(c + 1) * p.0]);
            }
        }
        Ok((rows, c0, data))
    } else {
        if parts.iter().any(|p| p.0 != r0) {
            return Err("horizontal concatenation needs the same number of rows".into());
        }
        let cols: usize = parts.iter().map(|p| p.1).sum();
        crate::value::check_size(r0, cols)?;
        let mut data = Vec::with_capacity(r0 * cols);
        for p in parts {
            data.extend(p.2);
        }
        Ok((r0, cols, data))
    }
}

/// Every identifier an expression mentions (to capture variables in a lambda).
fn identifiers(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Ident(n) => {
            if !out.contains(n) {
                out.push(n.clone());
            }
        }
        Expr::Unary(_, a) | Expr::Transpose(a, _) | Expr::Field(a, _) => identifiers(a, out),
        Expr::Binary(_, a, b) | Expr::DynField(a, b) => {
            identifiers(a, out);
            identifiers(b, out);
        }
        Expr::Range(a, s, b) => {
            identifiers(a, out);
            if let Some(s) = s {
                identifiers(s, out);
            }
            identifiers(b, out);
        }
        Expr::Matrix(rows) | Expr::CellLiteral(rows) => rows.iter().flatten().for_each(|e| identifiers(e, out)),
        Expr::Index(a, args) | Expr::CellIndex(a, args) => {
            identifiers(a, out);
            args.iter().for_each(|e| identifiers(e, out));
        }
        Expr::Lambda(_, body, _) => identifiers(body, out),
        Expr::Num(_) | Expr::Imag(_) | Expr::Str(_) | Expr::Colon | Expr::End | Expr::FuncHandle(_) => {}
    }
}
