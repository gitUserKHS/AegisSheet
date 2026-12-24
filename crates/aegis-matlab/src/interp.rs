//! Tree-walking interpreter.

use crate::ast::{Access, Expr, Function, Program, Stmt, Target};
use crate::host::Host;
use crate::index::{self, Index};
use crate::ops;
use crate::strings::StrArray;
use crate::value::{CellArray, Class, Func, Lambda, MValue, Matrix, StructArray, StructValue};
use crate::{builtins, format, map, nd, strings, tables, time};
use aegis_stem::rng::Rng;
use num_complex::Complex64;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 400_000;
const MAX_CALL_DEPTH: usize = 60;
/// How deep cells and structs may hold each other.
const MAX_NESTING: usize = 100;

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
    /// whether today's date may be used: not in formulas, which must give the same result every time
    pub clock: bool,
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
            clock: true,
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
                let mut values = self.eval_multi(expr, 0)?;
                // c{:} and s.name show every value, a function only its first
                if !matches!(expr, Expr::CellIndex(..) | Expr::Field(..) | Expr::DynField(..)) {
                    values.truncate(1);
                }
                for v in values {
                    self.set_var("ans", v.clone());
                    self.last_value = Some(v.clone());
                    if *show {
                        let text = format::show("ans", &v, self.format_long);
                        self.print(&text);
                    }
                }
                Ok(Flow::Next)
            }
            Stmt::Assign { targets, bracket, value, show, .. } => {
                let several = if *bracket { self.targets_of(targets)? } else { None };
                let targets = several.as_ref().unwrap_or(targets);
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
                    self.assign(t, v, is_empty_literal(value))?;
                    if *show && several.is_none() {
                        self.show_var(&t.name);
                    }
                }
                if let Some(t) = targets.last().filter(|t| t.name != "~") {
                    self.last_value = self.get_var(&t.name).cloned();
                    if *show && several.is_some() {
                        self.show_var(&t.name);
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
                let mut ready = None;
                if let Expr::Range(a, step, b) = over {
                    let first = self.eval(a)?;
                    let by = step.as_ref().map(|s| self.eval(s)).transpose()?;
                    let last = self.eval(b)?;
                    if time::has_time(&first) || time::has_time(&last) {
                        ready = Some(time::range(&first, by.as_ref(), &last)?);
                    } else {
                        let inc = by.map_or(Ok(1.0), |s| s.to_scalar())?;
                        return self.count(var, (first.to_scalar()?, inc, last.to_scalar()?), body);
                    }
                }
                let v = match ready {
                    Some(v) => v,
                    None => self.eval(over)?,
                };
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

    /// `for var = start:step:stop`
    fn count(&mut self, var: &str, (start, inc, stop): (f64, f64, f64), body: &[Stmt]) -> Result<Flow, String> {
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
        Ok(Flow::Next)
    }

    fn condition(&mut self, e: &Expr) -> Result<bool, String> {
        let v = self.eval(e)?;
        Ok(nd::flat(&v).num()?.truthy())
    }

    fn show_var(&mut self, name: &str) {
        let text = self.get_var(name).map(|v| format::show(name, v, self.format_long)).unwrap_or_default();
        self.print(&text);
    }

    // ---- assignment --------------------------------------------------------------------------

    /// The single targets behind `[s.x] = ...`, `[s(1:2).x] = ...` and `[c{1:3}] = ...`; `None`
    /// when every target is one already.
    fn targets_of(&mut self, targets: &[Target]) -> Result<Option<Vec<Target>>, String> {
        let mut out = Vec::with_capacity(targets.len());
        let mut several = false;
        for t in targets {
            match self.elements_of(t)? {
                Some(paths) => {
                    several = true;
                    out.extend(paths.into_iter().map(|path| Target { name: t.name.clone(), path }));
                }
                None => out.push(t.clone()),
            }
        }
        Ok(several.then_some(out))
    }

    fn elements_of(&mut self, t: &Target) -> Result<Option<Vec<Vec<Access>>>, String> {
        let Some((last, before)) = t.path.split_last() else { return Ok(None) };
        // the array the last step works on: before a field, or before its own subscripts
        let (holder, args) = match (last, before.split_last()) {
            (Access::Brace(args), _) => (before, Some(args)),
            (Access::Field(_) | Access::DynField(_), Some((Access::Paren(args), rest))) => (rest, Some(args)),
            (Access::Field(_) | Access::DynField(_), _) => (before, None),
            _ => return Ok(None),
        };
        let mut expr = Expr::Ident(t.name.clone());
        for step in holder {
            expr = match step.clone() {
                Access::Paren(args) => Expr::Index(Box::new(expr), args),
                Access::Brace(args) => Expr::CellIndex(Box::new(expr), args),
                Access::Field(n) => Expr::Field(Box::new(expr), n),
                Access::DynField(n) => Expr::DynField(Box::new(expr), Box::new(n)),
            };
        }
        // what does not exist yet is empty
        let known = self.get_var(&t.name).is_some();
        let current = if known { self.eval(&expr).unwrap_or_default() } else { MValue::empty() };
        if matches!(&current, MValue::Struct(s) if s.table) || matches!(current, MValue::Map(_)) {
            return Ok(None);
        }
        let size = current.size();
        let subscripts: Vec<Vec<usize>> = match args {
            Some(args) => {
                let idx = self.indices(args, &size)?;
                idx.iter().zip(nd::seen_by(&size, idx.len())).map(|(i, d)| i.positions(d)).collect()
            }
            None => vec![(0..current.numel()).collect()],
        };
        let count = nd::count(&subscripts.iter().map(Vec::len).collect::<Vec<_>>())?;
        if count == 1 || (count == 0 && args.is_none()) {
            return Ok(None);
        }
        let number = |p: usize| Expr::Num((p + 1) as f64);
        let mut paths = Vec::with_capacity(count);
        for mut k in 0..count {
            let at: Vec<Expr> = subscripts
                .iter()
                .map(|list| {
                    let p = list[k % list.len()];
                    k /= list.len();
                    number(p)
                })
                .collect();
            let mut path = holder.to_vec();
            if matches!(last, Access::Brace(_)) {
                path.push(Access::Brace(at));
            } else {
                path.extend([Access::Paren(at), last.clone()]);
            }
            paths.push(path);
        }
        Ok(Some(paths))
    }

    fn assign(&mut self, t: &Target, value: MValue, delete: bool) -> Result<(), String> {
        if nesting(&value, MAX_NESTING) >= MAX_NESTING {
            return Err(format!("cells and structs may hold each other at most {MAX_NESTING} deep"));
        }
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
                if matches!(slot, MValue::Num(m) if m.is_empty()) || matches!(slot, MValue::Structs(a) if a.data.is_empty()) {
                    *slot = MValue::Struct(Box::default());
                }
                let s = match slot {
                    MValue::Struct(s) => s,
                    MValue::Structs(_) => {
                        return Err(format!("'{name}' is a field of {} structs; set one with s(k).{name} or all with [s.{name}] = deal(...)", slot.numel()))
                    }
                    _ => return Err(format!("cannot set the field '{name}' of a {}", slot.class_name())),
                };
                if s.table && name == "Properties" {
                    let mut p = tables::properties(s);
                    if rest.is_empty() {
                        p = value;
                    } else {
                        self.assign_path(&mut p, rest, value, delete)?;
                    }
                    return tables::set_properties(s, &p);
                }
                if rest.is_empty() {
                    if s.table && delete {
                        s.fields.retain(|f| f.0 != name);
                        return Ok(());
                    }
                    if s.table {
                        return tables::set_column(s, &name, value);
                    }
                    s.set(&name, value);
                    return Ok(());
                }
                // the field is taken out and put back, so that changing a part does not copy the whole
                if s.table {
                    // a column of the wrong length must leave the table as it was
                    let mut column = s.get(&name).cloned().unwrap_or_default();
                    self.assign_path(&mut column, rest, value, delete)?;
                    return tables::set_column(s, &name, column);
                }
                let mut field = s.fields.iter_mut().find(|f| f.0 == name).map(|f| std::mem::take(&mut f.1)).unwrap_or_default();
                let result = self.assign_path(&mut field, rest, value, delete);
                if result.is_ok() || s.get(&name).is_some() {
                    s.set(&name, field);
                }
                result
            }
            Access::Paren(args) if matches!(slot, MValue::Map(_)) => {
                let keys = self.arguments(args)?;
                let ([key], MValue::Map(m)) = (&keys[..], &*slot) else { return Err("a map takes one key, as in m(key) = value".into()) };
                let m = m.clone();
                if rest.is_empty() {
                    return m.borrow_mut().set(key, value);
                }
                let mut element = m.borrow().get(key).unwrap_or_default();
                self.assign_path(&mut element, rest, value, delete)?;
                let result = m.borrow_mut().set(key, element);
                result
            }
            Access::Paren(args) | Access::Brace(args) if matches!(slot, MValue::Struct(s) if s.table) => {
                let brace = matches!(first, Access::Brace(_));
                let MValue::Struct(t) = &*slot else { unreachable!("matched above") };
                let (names, height) = (t.names(), t.height());
                let part = self.table_part(args, &names, height)?;
                let mut value = value;
                if !rest.is_empty() {
                    let MValue::Struct(t) = &*slot else { unreachable!("matched above") };
                    let mut element = if brace { tables::contents(t, &part)? } else { tables::value(tables::get(t, &part)?) };
                    self.assign_path(&mut element, rest, value, delete)?;
                    value = element;
                }
                let MValue::Struct(t) = slot else { unreachable!("matched above") };
                if delete && rest.is_empty() && !brace {
                    return tables::delete(t, &part);
                }
                tables::set(t, &part, &value, brace)
            }
            Access::Paren(args) => {
                let idx = self.indices(args, &slot.size())?;
                if rest.is_empty() {
                    if delete {
                        return index::delete_value(slot, &idx);
                    }
                    return index::assign_value(slot, &idx, &value);
                }
                let structs = matches!(nd::flat(slot), MValue::Struct(_) | MValue::Structs(_));
                if structs || slot.is_empty() && matches!(rest[0], Access::Field(_) | Access::DynField(_)) {
                    return self.assign_in_struct(slot, &idx, rest, value, delete);
                }
                let mut element = index::index_value(slot, &idx)?;
                self.assign_path(&mut element, rest, value, delete)?;
                index::assign_value(slot, &idx, &element)
            }
            Access::Brace(args) => {
                if matches!(slot, MValue::Num(m) if m.is_empty()) {
                    *slot = MValue::Cell(CellArray { rows: 0, cols: 0, data: Vec::new() });
                }
                if slot.class_name() != "cell" {
                    return Err(format!("brace indexing needs a cell array, not a {}", slot.class_name()));
                }
                let idx = self.indices(args, &slot.size())?;
                let at = single(&idx, &slot.size()).map_err(|_| "brace assignment must address one cell; [c{1:3}] = deal(...) sets several")?;
                if let (Some(p), MValue::Cell(c)) = (at, &mut *slot) {
                    if rest.is_empty() {
                        c.data[p] = value;
                        return Ok(());
                    }
                    let mut element = std::mem::take(&mut c.data[p]);
                    let result = self.assign_path(&mut element, rest, value, delete);
                    c.data[p] = element;
                    return result;
                }
                let mut element = MValue::empty();
                if rest.is_empty() {
                    element = value;
                } else {
                    self.assign_path(&mut element, rest, value, delete)?;
                }
                index::assign_value(slot, &idx, &MValue::Cell(CellArray::row(vec![element])))
            }
        }
    }

    /// `s(k).name... = value`, which may add a struct and a field
    fn assign_in_struct(&mut self, slot: &mut MValue, idx: &[Index], rest: &[Access], value: MValue, delete: bool) -> Result<(), String> {
        let at = single(idx, &slot.size()).map_err(|_| "a field can be set in one struct at a time; [s(1:2).name] = deal(...) sets several")?;
        if let (Some(p), MValue::Structs(a)) = (at, &mut *slot) {
            // the struct is taken out and put back, so that changing a part does not copy the whole
            let row = std::mem::take(&mut a.data[p]);
            let mut element = MValue::Struct(Box::new(StructValue { fields: a.keys.iter().cloned().zip(row).collect(), table: false }));
            let result = self.assign_path(&mut element, rest, value, delete);
            let MValue::Struct(s) = element else { return Err("internal: expected a struct".into()) };
            let blank = vec![MValue::empty(); a.keys.len()];
            a.data[p] = blank;
            a.widen(s.fields.iter().map(|f| &f.0));
            // the first fields are still in their order and new ones follow
            a.data[p] = s.fields.into_iter().map(|f| f.1).collect();
            return result;
        }
        let mut element = match at {
            Some(_) => index::index_value(slot, idx)?,
            None => MValue::Struct(Box::default()),
        };
        self.assign_path(&mut element, rest, value, delete)?;
        index::adopt(slot, &element);
        index::widen(slot, &element);
        // the other way round: fields the new struct does not have are empty in it
        if let (MValue::Struct(new), Some(a)) = (&mut element, StructArray::of(nd::flat(slot))) {
            let mut one = StructArray::single(std::mem::take(&mut **new));
            one.widen(&a.keys);
            element = one.into_value();
        }
        index::assign_value(slot, idx, &element)
    }

    fn table_part(&mut self, args: &[Expr], names: &[String], height: usize) -> Result<tables::Part, String> {
        let [rows, vars] = args else { return Err("a table takes rows and variables, as in T(1:3, :) or T{:, 'Name'}".into()) };
        let rows = match self.subscript(rows, height)? {
            None => Index::All,
            Some(v) if v.is_text() || matches!(v, MValue::Cell(_)) => return Err("the rows of this table have no names; use numbers or a condition".into()),
            Some(v) => Index::from_value(&v)?,
        };
        let vars = match self.subscript(vars, names.len())? {
            None => (0..names.len()).collect(),
            Some(v) => tables::variables(names, &v)?,
        };
        Ok(tables::Part { rows, vars })
    }

    // ---- expressions -------------------------------------------------------------------------

    pub fn eval(&mut self, e: &Expr) -> Result<MValue, String> {
        let mut v = self.eval_multi(e, 1)?;
        if v.is_empty() {
            return Err("the expression does not return a value".into());
        }
        if v.len() > 1 {
            match e {
                Expr::CellIndex(..) => return Err("this cell index gives several values where one is needed".into()),
                Expr::Field(..) | Expr::DynField(..) => {
                    return Err("this field gives the values of several structs where one is needed; [s.name] or {s.name} collects them".into())
                }
                _ => {}
            }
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
            Expr::DStr(s) => one(MValue::Str(StrArray::scalar(s.clone()))),
            Expr::Field(..) if self.place(e).is_some() => one(self.place(e).cloned().unwrap_or_default()),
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
                if let MValue::Nd(_) = &v {
                    let name = match *op {
                        "+" => "uplus",
                        "-" => "uminus",
                        _ => "not",
                    };
                    return self.call(name, vec![v], 1);
                }
                let m = v.num()?;
                if time::is_time(m.class) {
                    return match *op {
                        "+" => one(v),
                        "-" => one(time::binary("*", &v, &MValue::scalar(-1.0))?),
                        _ => Err(format!("operator '{op}' is not defined for a {}", v.class_name())),
                    };
                }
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
                let first = self.condition(a)?;
                let result = if *op == "&&" { first && self.condition(b)? } else { first || self.condition(b)? };
                one(MValue::boolean(result))
            }
            Expr::Binary(op, a, b) => {
                let x = self.eval(a)?;
                let y = self.eval(b)?;
                self.step()?;
                one(ops::binary(op, &x, &y)?)
            }
            Expr::Range(a, step, b) => {
                let first = self.eval(a)?;
                let by = step.as_ref().map(|s| self.eval(s)).transpose()?;
                let last = self.eval(b)?;
                if time::has_time(&first) || time::has_time(&last) {
                    return one(time::range(&first, by.as_ref(), &last)?);
                }
                let (start, inc, stop) = (first.to_scalar()?, by.map_or(Ok(1.0), |s| s.to_scalar())?, last.to_scalar()?);
                let n = range_len(start, inc, stop);
                crate::value::check_size(1, n)?;
                let values: Vec<f64> = (0..n).map(|k| start + inc * k as f64).collect();
                let cols = values.len();
                one(MValue::Num(Matrix::new(1, cols, values)))
            }
            Expr::Transpose(a, conjugate) => {
                let v = self.eval(a)?;
                if matches!(v, MValue::Nd(_) | MValue::Map(_)) || matches!(&v, MValue::Struct(s) if s.table) {
                    return Err(format!("a {} {} cannot be transposed (permute and pagetranspose turn arrays)", v.size_text(), v.class_name()));
                }
                one(transpose(v, *conjugate))
            }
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
                        // a cell array among the elements is one element: {c} holds c
                        .map(|v| MValue::Cell(CellArray::row(vec![v])))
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
                        let mut values = self.arguments(args)?;
                        // the columns of a table are named after the variables they come from
                        if name == "table" && values.len() == args.len() && !values.iter().any(|v| v.is_text()) {
                            let names = args.iter().enumerate().map(|(i, a)| match a {
                                Expr::Ident(n) => MValue::string(n),
                                _ => MValue::string(&format!("Var{}", i + 1)),
                            });
                            let names = MValue::Cell(CellArray::row(names.collect()));
                            values.extend([MValue::string("VariableNames"), names]);
                        }
                        return self.call(name, values, nargout);
                    }
                }
                // index variables and their fields in place, without copying them first
                if let Some(size) = self.place(base).filter(|v| plain(v)).map(MValue::size) {
                    let idx = self.indices(args, &size)?;
                    let v = self.place(base).ok_or("the variable was cleared")?;
                    return one(index::index_value(v, &idx)?);
                }
                if self.is_map_class(base) {
                    let values = self.arguments(args)?;
                    return map::create(&values);
                }
                let target = match base.as_ref() {
                    Expr::Field(holder, name) if self.place(base).is_none() => {
                        let holder = self.eval(holder)?;
                        // m.isKey('a') is isKey(m, 'a')
                        if matches!(&holder, MValue::Map(m) if m.borrow().property(name).is_none()) {
                            let mut values = vec![holder];
                            values.extend(self.arguments(args)?);
                            return self.call(name, values, nargout);
                        }
                        let mut values = self.field_of(&holder, name, 1)?;
                        if values.len() != 1 {
                            return Err(format!("'{name}' is a field of {} structs here; take one with s(k).{name}", values.len()));
                        }
                        values.swap_remove(0)
                    }
                    _ => self.eval(base)?,
                };
                match &target {
                    MValue::Func(f) => {
                        let values = self.arguments(args)?;
                        return self.call_handle(f, values, nargout);
                    }
                    MValue::Map(m) => {
                        let keys = self.arguments(args)?;
                        let [key] = &keys[..] else { return Err("a map takes one key, as in m(key); values(m, {k1, k2}) looks up several".into()) };
                        let found = m.borrow().get(key);
                        return one(found?);
                    }
                    MValue::Struct(t) if t.table => {
                        let part = self.table_part(args, &t.names(), t.height())?;
                        return one(tables::value(tables::get(t, &part)?));
                    }
                    _ => {}
                }
                let idx = self.indices(args, &target.size())?;
                one(index::index_value(&target, &idx)?)
            }
            Expr::CellIndex(base, args) => {
                if let Some(size) = self.place(base).filter(|v| matches!(v, MValue::Cell(_))).map(MValue::size) {
                    let idx = self.indices(args, &size)?;
                    let v = self.place(base).ok_or("the variable was cleared")?;
                    return match index::index_value(v, &idx)? {
                        MValue::Cell(c) => Ok(c.data),
                        other => one(other),
                    };
                }
                let target = self.eval(base)?;
                if let MValue::Struct(t) = &target {
                    if t.table {
                        let part = self.table_part(args, &t.names(), t.height())?;
                        return one(tables::contents(t, &part)?);
                    }
                }
                if let MValue::Str(_) = &target {
                    // s{1} is the text as characters
                    let idx = self.indices(args, &target.size())?;
                    return match index::index_value(&target, &idx)? {
                        MValue::Str(s) => Ok(s.data.iter().map(|t| MValue::string(t)).collect()),
                        other => one(other),
                    };
                }
                if target.class_name() != "cell" {
                    return Err(format!("brace indexing needs a cell array, not a {}", target.class_name()));
                }
                let idx = self.indices(args, &target.size())?;
                match index::index_value(&target, &idx)? {
                    MValue::Cell(c) => Ok(c.data),
                    MValue::Nd(a) => match a.flat {
                        MValue::Cell(c) => Ok(c.data),
                        other => one(other),
                    },
                    other => one(other),
                }
            }
            Expr::Field(..) if self.is_map_class(e) => map::create(&[]),
            Expr::Field(base, name) => {
                let target = self.eval(base)?;
                self.field_of(&target, name, nargout)
            }
            Expr::DynField(base, name) => {
                let target = self.eval(base)?;
                let name = self.eval(name)?.to_text()?;
                self.field_of(&target, &name, nargout)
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

    /// The variable, or the field of a struct in one, that an expression names.
    fn place(&self, e: &Expr) -> Option<&MValue> {
        match e {
            Expr::Ident(name) => self.get_var(name),
            Expr::Field(base, name) => match self.place(base)? {
                MValue::Struct(s) => s.get(name),
                _ => None,
            },
            _ => None,
        }
    }

    fn is_map_class(&self, e: &Expr) -> bool {
        matches!(e, Expr::Field(base, name) if name == "Map" && matches!(base.as_ref(), Expr::Ident(n) if n == "containers" && self.get_var(n).is_none()))
    }

    /// The field of a struct, or of every struct in an array.
    fn field_of(&mut self, v: &MValue, name: &str, nargout: usize) -> Result<Vec<MValue>, String> {
        let one = |v: MValue| Ok(vec![v]);
        match nd::flat(v) {
            MValue::Struct(s) => match s.get(name) {
                Some(x) => one(x.clone()),
                None if s.table && name == "Properties" => one(tables::properties(s)),
                None if s.table => Err(format!("the table has no variable '{name}' (it has {})", s.names().join(", "))),
                None => Err(format!("there is no field '{name}'")),
            },
            MValue::Structs(a) => a.column(name).ok_or_else(|| format!("there is no field '{name}'")),
            MValue::Num(m) if m.class == Class::Datetime => time::field(m, name).map(|v| vec![v]),
            MValue::Map(m) => {
                let property = m.borrow().property(name);
                match property {
                    Some(p) => one(p),
                    None if matches!(name, "keys" | "values" | "length" | "numel") => self.call(name, vec![v.clone()], nargout),
                    None => Err(format!("a containers.Map has no property '{name}' (Count, KeyType, ValueType)")),
                }
            }
            other => Err(format!("a {} has no fields", other.class_name())),
        }
    }

    /// Call or cell/matrix elements, where `c{:}` and `s.name` expand to several values.
    fn elements(&mut self, exprs: &[Expr]) -> Result<Vec<MValue>, String> {
        let mut out = Vec::with_capacity(exprs.len());
        for e in exprs {
            if matches!(e, Expr::CellIndex(..) | Expr::Field(..) | Expr::DynField(..)) {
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

    fn indices(&mut self, args: &[Expr], size: &[usize]) -> Result<Vec<Index>, String> {
        let mut out = Vec::with_capacity(args.len());
        for (a, extent) in args.iter().zip(nd::seen_by(size, args.len())) {
            // c{:} among subscripts gives one subscript each
            if matches!(a, Expr::CellIndex(..)) {
                self.ends.push(extent);
                let values = self.eval_multi(a, 1);
                self.ends.pop();
                for v in values? {
                    out.push(subscript_index(&v)?);
                }
                continue;
            }
            out.push(match self.subscript(a, extent)? {
                Some(v) => subscript_index(&v)?,
                None => Index::All,
            });
        }
        Ok(out)
    }

    /// The value of a subscript, with `end` as `extent`; `None` for a colon.
    fn subscript(&mut self, e: &Expr, extent: usize) -> Result<Option<MValue>, String> {
        if matches!(e, Expr::Colon) {
            return Ok(None);
        }
        self.ends.push(extent);
        let v = self.eval(e);
        self.ends.pop();
        let v = v?;
        // `":"` passed through a variable also selects everything
        Ok(if v.is_text() && v.to_text().is_ok_and(|t| t == ":") { None } else { Some(v) })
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
            v if v.is_text() => self.call(&v.to_text()?, args, 1)?,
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

/// Values that are indexed by position.
fn plain(v: &MValue) -> bool {
    !matches!(v, MValue::Func(_) | MValue::Map(_)) && !matches!(v, MValue::Struct(s) if s.table)
}

fn subscript_index(v: &MValue) -> Result<Index, String> {
    if v.is_text() && v.to_text().is_ok_and(|t| t == ":") {
        return Ok(Index::All);
    }
    Index::from_value(v)
}

/// The position of the one element that subscripts address, `None` when it does not exist yet.
fn single(idx: &[Index], size: &[usize]) -> Result<Option<usize>, ()> {
    let mut at = Some(0);
    let mut stride = 1;
    for (i, d) in idx.iter().zip(nd::seen_by(size, idx.len())) {
        let p = match i {
            Index::All if d == 1 => 0,
            Index::List { pos, .. } if pos.len() == 1 => pos[0],
            _ => return Err(()),
        };
        at = at.filter(|_| p < d).map(|a| a + p * stride);
        stride *= d;
    }
    Ok(at)
}

/// How deep a value holds others, counted up to `limit`.
fn nesting(v: &MValue, limit: usize) -> usize {
    if limit == 0 {
        return 0;
    }
    let deepest = |items: &mut dyn Iterator<Item = &MValue>| {
        let mut most = 0;
        for x in items {
            most = most.max(1 + nesting(x, limit - 1));
            if most >= limit {
                break;
            }
        }
        most
    };
    match v {
        MValue::Cell(c) => deepest(&mut c.data.iter()),
        MValue::Struct(s) => deepest(&mut s.fields.iter().map(|f| &f.1)),
        MValue::Structs(a) => deepest(&mut a.data.iter().flatten()),
        MValue::Nd(a) => nesting(&a.flat, limit),
        _ => 0,
    }
}

fn is_empty_literal(e: &Expr) -> bool {
    matches!(e, Expr::Matrix(rows) if rows.is_empty())
}

fn switch_match(v: &MValue, case: &MValue) -> bool {
    match (v, case) {
        (a, b) if a.is_text() || b.is_text() => a.is_text() && b.is_text() && a.to_text().ok() == b.to_text().ok(),
        (MValue::Num(a), MValue::Num(b)) => a.is_scalar() && b.re.contains(&a.re[0]),
        _ => false,
    }
}

pub fn transpose(v: MValue, conjugate: bool) -> MValue {
    match v {
        MValue::Num(m) => MValue::Num(m.transpose(conjugate)),
        MValue::Str(s) => MValue::Str(s.transpose()),
        MValue::Cell(c) => {
            let mut data = Vec::with_capacity(c.data.len());
            for r in 0..c.rows {
                for col in 0..c.cols {
                    data.push(c.data[col * c.rows + r].clone());
                }
            }
            MValue::Cell(CellArray { rows: c.cols, cols: c.rows, data })
        }
        MValue::Structs(a) => {
            let (rows, cols) = (a.rows, a.cols);
            let data = (0..rows).flat_map(|r| (0..cols).map(move |c| c * rows + r)).map(|i| a.data[i].clone()).collect();
            MValue::Structs(Box::new(StructArray { rows: cols, cols: rows, keys: a.keys, data }))
        }
        other => other,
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
    if items.iter().any(|v| matches!(v, MValue::Nd(_))) && !items.iter().any(|v| matches!(v, MValue::Cell(_))) {
        return nd::cat(items, usize::from(!down));
    }
    if items.iter().any(|v| matches!(v, MValue::Struct(s) if s.table)) {
        return tables::join(items, down);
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
    if items.iter().any(|v| matches!(v, MValue::Str(_))) {
        return strings::join(&items, down);
    }
    if items.iter().any(|v| matches!(v, MValue::Map(_))) {
        return if down { map::join(&items) } else { Err("maps are joined with a semicolon: [m1; m2]".into()) };
    }
    if items.iter().any(|v| matches!(v, MValue::Struct(_) | MValue::Structs(_))) {
        let mut parts = Vec::with_capacity(items.len());
        let mut keys: Option<Vec<String>> = None;
        for v in items.iter().filter(|v| !v.is_empty()) {
            let a = StructArray::of(v).ok_or_else(|| format!("a struct and a {} cannot be joined into one array", v.class_name()))?;
            let known = keys.get_or_insert_with(|| a.keys.clone());
            let a = a.aligned(known)?;
            parts.push((a.rows, a.cols, a.data));
        }
        let (rows, cols, data) = join_parts(parts, down)?;
        return Ok(StructArray { rows, cols, keys: keys.unwrap_or_default(), data }.into_value());
    }
    if items.iter().any(|v| !matches!(v, MValue::Num(_))) {
        return Err("only arrays and cells can be concatenated".into());
    }
    let times = items.iter().find(|v| time::has_time(v)).cloned();
    if let Some(first) = &times {
        if let Some(other) = items.iter().find(|v| !v.is_empty() && v.class_name() != first.class_name()) {
            return Err(format!("a {} and a {} cannot be joined into one array", first.class_name(), other.class_name()));
        }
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
    m.class = if let Some(MValue::Num(first)) = &times {
        first.class
    } else if all_char {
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
        Expr::Num(_) | Expr::Imag(_) | Expr::Str(_) | Expr::DStr(_) | Expr::Colon | Expr::End | Expr::FuncHandle(_) => {}
    }
}
