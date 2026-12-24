//! Stata expressions: parsed once per command, evaluated per observation. A missing number is
//! NaN; in comparisons it is larger than every number, as in Stata.

use crate::dataset::{stata_days, Column, Dataset};
use crate::dates::DAY_MS;
use crate::matrix::{Mat, SCALAR_FUNCTIONS};
use aegis_core::date::IsoDate;
use aegis_stem::rng::Rng;
use aegis_stem::special;
use regex::Regex;
use std::collections::HashMap;
use std::sync::Arc;

const MAX_DEPTH: usize = 100;
const MAX_STRING: usize = 100_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Num(f64),
    Str(String),
}

impl Val {
    pub fn num(&self) -> Result<f64, String> {
        match self {
            Val::Num(x) => Ok(*x),
            Val::Str(_) => Err("type mismatch: a number is needed".into()),
        }
    }

    pub fn str(&self) -> Result<&str, String> {
        match self {
            Val::Str(s) => Ok(s),
            Val::Num(_) => Err("type mismatch: a string is needed".into()),
        }
    }

    pub fn truthy(&self) -> Result<bool, String> {
        Ok(self.num()? != 0.0)
    }
}

#[derive(Debug)]
pub enum Ex {
    Num(f64),
    Str(String),
    Var(usize),
    /// `x[expr]`
    Sub(usize, Box<Ex>),
    /// lag (positive k) or lead (negative k) of a variable in time order
    Lag(usize, i64),
    /// k-th difference
    Diff(usize, u32),
    Row,
    Total,
    /// `e(sample)`
    Sample,
    /// `A[row, column]`
    Cell(Arc<Mat>, Box<Ex>, Box<Ex>),
    Not(Box<Ex>),
    Neg(Box<Ex>),
    Binary(&'static str, Box<Ex>, Box<Ex>),
    Call(String, Vec<Ex>, usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    /// time-series operator before a variable: (letter, count)
    Ts(char, u32),
    Op(&'static str),
    Open,
    Close,
    OpenBracket,
    CloseBracket,
    Comma,
    /// not part of expressions; `display` formats start with one
    Other(char),
}

const OPS: [&str; 18] = ["==", "!=", "~=", ">=", "<=", "+", "-", "*", "/", "^", "&", "|", "!", "~", "=", "<", ">", "#"];

/// Tokens with the byte offset where each starts.
pub fn tokenize(text: &str) -> Result<Vec<(Tok, usize)>, String> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let at = |i: usize| chars.get(i).map_or('\0', |c| c.1);
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = at(i);
        let start = chars[i].0;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let tok = if c == '`' && at(i + 1) == '"' {
            // compound quotes: `"text with "quotes""'
            i += 2;
            let mut s = String::new();
            let mut depth = 1;
            loop {
                if i >= chars.len() {
                    return Err("unmatched quote".into());
                }
                if at(i) == '`' && at(i + 1) == '"' {
                    depth += 1;
                }
                if at(i) == '"' && at(i + 1) == '\'' {
                    depth -= 1;
                    if depth == 0 {
                        i += 2;
                        break;
                    }
                }
                s.push(at(i));
                i += 1;
            }
            Tok::Str(s)
        } else if c == '"' {
            i += 1;
            let mut s = String::new();
            loop {
                if i >= chars.len() {
                    return Err("unmatched quote".into());
                }
                if at(i) == '"' {
                    i += 1;
                    break;
                }
                s.push(at(i));
                i += 1;
            }
            Tok::Str(s)
        } else if c.is_ascii_digit() || (c == '.' && at(i + 1).is_ascii_digit()) {
            let mut s = String::new();
            while at(i).is_ascii_digit() || (at(i) == '.' && !s.contains('.')) {
                s.push(at(i));
                i += 1;
            }
            if matches!(at(i), 'e' | 'E') && (at(i + 1).is_ascii_digit() || (matches!(at(i + 1), '+' | '-') && at(i + 2).is_ascii_digit())) {
                s.push('e');
                i += 1;
                if matches!(at(i), '+' | '-') {
                    s.push(at(i));
                    i += 1;
                }
                while at(i).is_ascii_digit() {
                    s.push(at(i));
                    i += 1;
                }
            }
            Tok::Num(s.parse().map_err(|_| format!("bad number {s}"))?)
        } else if c == '.' {
            // missing value: . or .a to .z
            i += 1;
            if at(i).is_ascii_lowercase() && !(at(i + 1).is_alphanumeric() || at(i + 1) == '_') {
                i += 1;
            }
            Tok::Num(f64::NAN)
        } else if c.is_alphabetic() || c == '_' {
            let mut s = String::new();
            while at(i).is_alphanumeric() || at(i) == '_' {
                s.push(at(i));
                i += 1;
            }
            let mut rest = s.chars();
            let op = rest.next().map(|c| c.to_ascii_uppercase()).unwrap_or(' ');
            let digits: String = rest.collect();
            if at(i) == '.' && matches!(op, 'L' | 'D' | 'F') && digits.chars().all(|d| d.is_ascii_digit()) && (at(i + 1).is_alphabetic() || at(i + 1) == '_') {
                i += 1;
                Tok::Ts(op, if digits.is_empty() { 1 } else { digits.parse().unwrap_or(1) })
            } else if at(i) == '(' && matches!(s.as_str(), "td" | "tm" | "tq" | "tw" | "th" | "ty") {
                let close = (i..chars.len()).find(|&k| at(k) == ')').ok_or_else(|| format!("{s}(: missing )"))?;
                let literal: String = chars[i + 1..close].iter().map(|c| c.1).collect();
                i = close + 1;
                Tok::Num(date_literal(&s, &literal).ok_or_else(|| format!("{s}({literal}) is not a date"))?)
            } else {
                Tok::Ident(s)
            }
        } else if let Some(op) = OPS.iter().find(|op| op.chars().enumerate().all(|(k, ch)| at(i + k) == ch)) {
            i += op.len();
            Tok::Op(match *op {
                "~=" => "!=",
                "~" => "!",
                other => other,
            })
        } else {
            i += 1;
            match c {
                '(' => Tok::Open,
                ')' => Tok::Close,
                '[' => Tok::OpenBracket,
                ']' => Tok::CloseBracket,
                ',' => Tok::Comma,
                other => Tok::Other(other),
            }
        };
        out.push((tok, start));
    }
    Ok(out)
}

/// The number a date literal stands for: `td(01jan2024)`, `tm(2024m3)`, `tq(2024q1)`, `ty(2024)`.
fn date_literal(kind: &str, text: &str) -> Option<f64> {
    let text = text.trim().to_lowercase();
    let period = |letter: char, per_year: f64| {
        let (y, k) = text.split_once(letter)?;
        let (y, k): (f64, f64) = (y.trim().parse().ok()?, k.trim().parse().ok()?);
        ((1.0..=per_year).contains(&k) && k.fract() == 0.0).then_some((y - 1960.0) * per_year + k - 1.0)
    };
    match kind {
        "td" => {
            // 01jan2024, 1 Jan 2024, 01-jan-2024
            let month = text.find(|c: char| c.is_alphabetic())?;
            let after = text[month..].find(|c: char| !c.is_alphabetic())? + month;
            let v = parse_date(&format!("{} {} {}", &text[..month], &text[month..after], &text[after..]), "DMY");
            (!v.is_nan()).then_some(v)
        }
        "tm" => period('m', 12.0),
        "tq" => period('q', 4.0),
        "tw" => period('w', 52.0),
        "th" => period('h', 2.0),
        "ty" => text.parse().ok(),
        _ => None,
    }
}

/// Values that are fixed while a command runs: stored results, scalars and coefficients.
pub trait Constants {
    /// `r(name)`, `e(name)`, `c(name)`
    fn stored(&self, class: &str, name: &str) -> Option<Val>;
    /// `_b[name]` or `_se[name]`
    fn coefficient(&self, standard_error: bool, name: &str) -> Option<f64>;
    fn scalar(&self, name: &str) -> Option<Val>;
    /// a matrix by name, or `e(b)`, `r(table)`
    fn matrix(&self, name: &str) -> Option<Arc<Mat>>;
    /// a function of matrices that gives a number: `rowsof(A)`
    fn matrix_number(&self, text: &str) -> Result<f64, String>;
}

pub struct Parser<'a> {
    text: String,
    pub toks: Vec<(Tok, usize)>,
    pub pos: usize,
    data: &'a Dataset,
    constants: &'a dyn Constants,
    depth: usize,
    /// number of stateful calls (`sum()`), each of which gets a slot
    pub slots: usize,
}

impl<'a> Parser<'a> {
    pub fn new(text: &str, data: &'a Dataset, constants: &'a dyn Constants) -> Result<Parser<'a>, String> {
        Ok(Parser { text: text.to_string(), toks: tokenize(text)?, pos: 0, data, constants, depth: 0, slots: 0 })
    }

    pub fn done(&self) -> bool {
        self.pos >= self.toks.len()
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|t| &t.0)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).map(|t| t.0.clone());
        self.pos += 1;
        t
    }

    fn expect(&mut self, t: Tok, what: &str) -> Result<(), String> {
        if self.next() == Some(t) {
            Ok(())
        } else {
            Err(format!("{what} expected"))
        }
    }

    pub fn expr(&mut self) -> Result<Ex, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("the expression is nested too deeply".into());
        }
        let e = self.level(0);
        self.depth -= 1;
        e
    }

    fn level(&mut self, level: usize) -> Result<Ex, String> {
        const LEVELS: [&[&str]; 5] = [&["|"], &["&"], &["==", "!=", "<", "<=", ">", ">=", "="], &["+", "-"], &["*", "/"]];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut left = self.level(level + 1)?;
        loop {
            let op: &'static str = match self.peek() {
                Some(Tok::Op(o)) => o,
                _ => break,
            };
            if !LEVELS[level].contains(&op) {
                break;
            }
            self.pos += 1;
            let right = self.level(level + 1)?;
            left = Ex::Binary(if op == "=" { "==" } else { op }, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Ex, String> {
        match self.peek() {
            Some(Tok::Op("-")) => {
                self.pos += 1;
                Ok(Ex::Neg(Box::new(self.unary_guarded()?)))
            }
            Some(Tok::Op("+")) => {
                self.pos += 1;
                self.unary_guarded()
            }
            _ => self.power(),
        }
    }

    fn unary_guarded(&mut self) -> Result<Ex, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("the expression is nested too deeply".into());
        }
        let e = self.unary();
        self.depth -= 1;
        e
    }

    fn power(&mut self) -> Result<Ex, String> {
        let mut left = self.negation()?;
        while self.peek() == Some(&Tok::Op("^")) {
            self.pos += 1;
            let right = if self.peek() == Some(&Tok::Op("-")) {
                self.pos += 1;
                Ex::Neg(Box::new(self.negation()?))
            } else {
                self.negation()?
            };
            left = Ex::Binary("^", Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn negation(&mut self) -> Result<Ex, String> {
        if self.peek() == Some(&Tok::Op("!")) {
            self.pos += 1;
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return Err("the expression is nested too deeply".into());
            }
            let inner = self.negation()?;
            self.depth -= 1;
            return Ok(Ex::Not(Box::new(inner)));
        }
        self.primary()
    }

    fn constant(v: Val) -> Ex {
        match v {
            Val::Num(x) => Ex::Num(x),
            Val::Str(s) => Ex::Str(s),
        }
    }

    /// The name inside `[...]` or `(...)`, as written: coefficient names may contain dots and `#`.
    fn raw_name(&mut self, close: Tok) -> Result<String, String> {
        let from = self.toks.get(self.pos).map(|t| t.1).ok_or("a closing bracket is missing")?;
        let mut depth = 0i32;
        loop {
            let (t, at) = self.toks.get(self.pos).cloned().ok_or("a closing bracket is missing")?;
            self.pos += 1;
            if t == close && depth == 0 {
                return Ok(self.text.get(from..at).unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect());
            }
            match t {
                Tok::Open => depth += 1,
                Tok::Close => depth -= 1,
                _ => {}
            }
        }
    }

    fn primary(&mut self) -> Result<Ex, String> {
        match self.next() {
            Some(Tok::Num(x)) => Ok(Ex::Num(x)),
            Some(Tok::Str(s)) => Ok(Ex::Str(s)),
            Some(Tok::Open) => {
                let e = self.expr()?;
                self.expect(Tok::Close, ")")?;
                Ok(e)
            }
            Some(Tok::Ts(op, k)) => {
                let name = match self.next() {
                    Some(Tok::Ident(n)) => n,
                    _ => return Err("a variable name must follow the time-series operator".into()),
                };
                let var = self.data.index_of(&name)?;
                self.data.vars[var].numbers()?;
                Ok(match op {
                    'L' => Ex::Lag(var, i64::from(k)),
                    'F' => Ex::Lag(var, -i64::from(k)),
                    _ => Ex::Diff(var, k),
                })
            }
            Some(Tok::Ident(name)) => self.identifier(name),
            // [equation]_b[variable], or [equation]variable
            Some(Tok::OpenBracket) => {
                let equation = self.raw_name(Tok::CloseBracket)?;
                let Some(Tok::Ident(word)) = self.next() else { return Err(format!("[{equation}]_b[name] expected")) };
                let name = if matches!(word.as_str(), "_b" | "_se") {
                    if self.next() != Some(Tok::OpenBracket) {
                        return Err(format!("[{equation}]{word}[name] expected"));
                    }
                    self.raw_name(Tok::CloseBracket)?
                } else {
                    word.clone()
                };
                let v = self.constants.coefficient(word == "_se", &format!("{equation}:{name}"));
                v.map(Ex::Num).ok_or_else(|| format!("[{equation}]{name} not found"))
            }
            _ => Err("an expression is incomplete".into()),
        }
    }

    /// `[row, column]` after a matrix
    fn cell(&mut self, m: Arc<Mat>) -> Result<Ex, String> {
        self.expect(Tok::OpenBracket, "[")?;
        let row = self.expr()?;
        self.expect(Tok::Comma, "a matrix needs two subscripts: ,")?;
        let col = self.expr()?;
        self.expect(Tok::CloseBracket, "]")?;
        Ok(Ex::Cell(m, Box::new(row), Box::new(col)))
    }

    fn identifier(&mut self, name: String) -> Result<Ex, String> {
        match name.as_str() {
            "_n" => return Ok(Ex::Row),
            "_N" => return Ok(Ex::Total),
            "_pi" => return Ok(Ex::Num(std::f64::consts::PI)),
            "_b" | "_se" => {
                let close = match self.next() {
                    Some(Tok::OpenBracket) => Tok::CloseBracket,
                    Some(Tok::Open) => Tok::Close,
                    _ => return Err(format!("{name}[...] expected")),
                };
                let coefficient = self.raw_name(close)?;
                let v = self.constants.coefficient(name == "_se", &coefficient).ok_or_else(|| format!("{name}[{coefficient}] not found"))?;
                return Ok(Ex::Num(v));
            }
            _ => {}
        }
        if self.peek() == Some(&Tok::Open) {
            if matches!(name.as_str(), "r" | "e" | "c") {
                self.pos += 1;
                let key = self.raw_name(Tok::Close)?;
                if name == "e" && key == "sample" {
                    return Ok(Ex::Sample);
                }
                if name == "c" && key == "pi" {
                    return Ok(Ex::Num(std::f64::consts::PI));
                }
                if name == "c" && key == "N" {
                    return Ok(Ex::Num(self.data.n as f64));
                }
                if self.peek() == Some(&Tok::OpenBracket) {
                    let full = format!("{name}({key})");
                    let m = self.constants.matrix(&full).ok_or_else(|| format!("matrix {full} not found"))?;
                    return self.cell(m);
                }
                return Ok(match self.constants.stored(&name, &key) {
                    Some(v) => Parser::constant(v),
                    None => Ex::Num(f64::NAN),
                });
            }
            if SCALAR_FUNCTIONS.contains(&name.as_str()) {
                let from = self.toks.get(self.pos + 1).map_or(0, |t| t.1);
                self.pos += 1;
                self.raw_name(Tok::Close)?;
                let to = self.toks.get(self.pos - 1).map_or(self.text.len(), |t| t.1);
                let inside = self.text.get(from..to).unwrap_or("");
                return self.constants.matrix_number(&format!("{name}({inside})")).map(Ex::Num);
            }
            self.pos += 1;
            let mut args = Vec::new();
            if self.peek() == Some(&Tok::Close) {
                self.pos += 1;
            } else {
                loop {
                    args.push(self.expr()?);
                    match self.next() {
                        Some(Tok::Comma) => {}
                        Some(Tok::Close) => break,
                        _ => return Err(") expected".into()),
                    }
                }
            }
            check_arity(&name, args.len())?;
            let slot = self.slots;
            if name == "sum" {
                self.slots += 1;
            }
            return Ok(Ex::Call(name, args, slot));
        }
        if self.peek() == Some(&Tok::OpenBracket) {
            if self.data.find(&name).is_none() {
                if let Some(m) = self.constants.matrix(&name) {
                    return self.cell(m);
                }
            }
            self.pos += 1;
            let var = self.data.index_of(&name)?;
            let index = self.expr()?;
            self.expect(Tok::CloseBracket, "]")?;
            return Ok(Ex::Sub(var, Box::new(index)));
        }
        match self.data.index_of(&name) {
            Ok(i) => Ok(Ex::Var(i)),
            Err(e) => self.constants.scalar(&name).map(Parser::constant).ok_or(e),
        }
    }
}

const FUNCTIONS: &[(&str, usize, usize)] = &[
    ("abs", 1, 1),
    ("reldif", 2, 2),
    ("ceil", 1, 1),
    ("floor", 1, 1),
    ("int", 1, 1),
    ("trunc", 1, 1),
    ("round", 1, 2),
    ("sqrt", 1, 1),
    ("exp", 1, 1),
    ("ln", 1, 1),
    ("log", 1, 1),
    ("log10", 1, 1),
    ("mod", 2, 2),
    ("min", 1, 255),
    ("max", 1, 255),
    ("sum", 1, 1),
    ("sign", 1, 1),
    ("cond", 3, 4),
    ("inlist", 2, 255),
    ("inrange", 3, 3),
    ("missing", 1, 255),
    ("mi", 1, 255),
    ("runiform", 0, 2),
    ("rnormal", 0, 2),
    ("runiformint", 2, 2),
    ("normal", 1, 1),
    ("normalden", 1, 3),
    ("invnormal", 1, 1),
    ("ttail", 2, 2),
    ("invttail", 2, 2),
    ("chi2", 2, 2),
    ("chi2tail", 2, 2),
    ("F", 3, 3),
    ("Ftail", 3, 3),
    ("lngamma", 1, 1),
    ("comb", 2, 2),
    ("lnfactorial", 1, 1),
    ("logit", 1, 1),
    ("invlogit", 1, 1),
    ("sin", 1, 1),
    ("cos", 1, 1),
    ("tan", 1, 1),
    ("asin", 1, 1),
    ("acos", 1, 1),
    ("atan", 1, 1),
    ("atan2", 2, 2),
    ("strlen", 1, 1),
    ("length", 1, 1),
    ("ustrlen", 1, 1),
    ("substr", 3, 3),
    ("usubstr", 3, 3),
    ("strpos", 2, 2),
    ("upper", 1, 1),
    ("strupper", 1, 1),
    ("ustrupper", 1, 1),
    ("lower", 1, 1),
    ("strlower", 1, 1),
    ("ustrlower", 1, 1),
    ("proper", 1, 1),
    ("strproper", 1, 1),
    ("trim", 1, 1),
    ("strtrim", 1, 1),
    ("ltrim", 1, 1),
    ("strltrim", 1, 1),
    ("rtrim", 1, 1),
    ("strrtrim", 1, 1),
    ("itrim", 1, 1),
    ("stritrim", 1, 1),
    ("subinstr", 4, 4),
    ("reverse", 1, 1),
    ("strreverse", 1, 1),
    ("string", 1, 2),
    ("strofreal", 1, 2),
    ("real", 1, 1),
    ("word", 2, 2),
    ("wordcount", 1, 1),
    ("abbrev", 2, 2),
    ("regexm", 2, 2),
    ("regexs", 1, 1),
    ("regexr", 3, 3),
    ("ustrregexm", 2, 3),
    ("ustrregexra", 3, 3),
    ("mdy", 3, 3),
    ("date", 2, 2),
    ("td", 1, 1),
    ("year", 1, 1),
    ("month", 1, 1),
    ("day", 1, 1),
    ("dow", 1, 1),
    ("doy", 1, 1),
    ("quarter", 1, 1),
    ("ym", 2, 2),
    ("yq", 2, 2),
    ("mofd", 1, 1),
    ("qofd", 1, 1),
    ("yofd", 1, 1),
    ("yh", 2, 2),
    ("yw", 2, 2),
    ("hofd", 1, 1),
    ("wofd", 1, 1),
    ("week", 1, 1),
    ("halfyear", 1, 1),
    ("dofm", 1, 1),
    ("dofq", 1, 1),
    ("dofh", 1, 1),
    ("dofw", 1, 1),
    ("dofy", 1, 1),
    ("dofc", 1, 1),
    ("cofd", 1, 1),
    ("monthly", 2, 2),
    ("quarterly", 2, 2),
    ("halfyearly", 2, 2),
    ("yearly", 2, 2),
    ("clock", 2, 2),
    ("mdyhms", 6, 6),
    ("hh", 1, 1),
    ("mm", 1, 1),
    ("ss", 1, 1),
];

fn check_arity(name: &str, n: usize) -> Result<(), String> {
    let Some(&(_, lo, hi)) = FUNCTIONS.iter().find(|f| f.0 == name) else {
        return Err(format!("unknown function {name}()"));
    };
    if n < lo || n > hi {
        return Err(format!("{name}() takes {lo} to {hi} arguments"));
    }
    Ok(())
}

/// Position of each observation's time neighbours, per panel.
pub struct TimeIndex {
    /// (panel key, time) -> observation
    map: HashMap<(u64, i64), usize>,
    keys: Vec<Option<(u64, i64)>>,
    delta: i64,
}

impl TimeIndex {
    pub fn new(data: &Dataset, panel: Option<usize>, time: usize, delta: i64) -> Result<TimeIndex, String> {
        let t = data.vars[time].numbers()?;
        let panel_key = |i: usize| -> u64 {
            match panel.map(|p| &data.vars[p].data) {
                Some(Column::Num(v)) => (v[i] + 0.0).to_bits(),
                Some(Column::Str(v)) => {
                    // strings are rare as panel ids; hash them
                    v[i].bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
                }
                None => 0,
            }
        };
        let mut map = HashMap::new();
        let mut first: HashMap<u64, i64> = HashMap::new();
        let mut keys = Vec::with_capacity(data.n);
        for i in 0..data.n {
            if t[i].is_nan() {
                keys.push(None);
                continue;
            }
            if t[i].fract() != 0.0 {
                return Err("the time variable must hold whole numbers".into());
            }
            let key = (panel_key(i), t[i] as i64);
            if key.1.wrapping_sub(*first.entry(key.0).or_insert(key.1)) % delta != 0 {
                return Err(format!("time values with periods less than delta() found: {delta} apart is what delta() asks for"));
            }
            if map.insert(key, i).is_some() {
                return Err("repeated time values within panel".into());
            }
            keys.push(Some(key));
        }
        Ok(TimeIndex { map, keys, delta })
    }

    /// Stretches of time without one of these observations between two of them.
    pub fn gaps(&self, rows: impl IntoIterator<Item = usize>) -> usize {
        let mut keys: Vec<(u64, i64)> = rows.into_iter().filter_map(|r| self.keys.get(r).copied().flatten()).collect();
        keys.sort_unstable();
        keys.windows(2).filter(|w| w[0].0 == w[1].0 && w[1].1 - w[0].1 > self.delta).count()
    }

    /// First and last time of the data.
    pub fn span(&self) -> Option<(i64, i64)> {
        let times = || self.map.keys().map(|k| k.1);
        Some((times().min()?, times().max()?))
    }

    pub fn lag(&self, row: usize, k: i64) -> Option<usize> {
        let (panel, t) = self.keys.get(row).copied().flatten()?;
        self.map.get(&(panel, t.checked_sub(k.checked_mul(self.delta)?)?)).copied()
    }
}

/// Where an evaluation stands: which observation, in which by-group.
pub struct Env<'a> {
    pub data: &'a Dataset,
    pub row: usize,
    /// first observation of the group and its size
    pub start: usize,
    pub len: usize,
    pub time: Option<&'a TimeIndex>,
    pub rng: &'a mut Rng,
    /// running sums
    pub sums: Vec<f64>,
    /// groups captured by the last `regexm`
    pub captures: Vec<String>,
}

impl<'a> Env<'a> {
    pub fn new(data: &'a Dataset, time: Option<&'a TimeIndex>, rng: &'a mut Rng, slots: usize) -> Env<'a> {
        Env { data, row: 0, start: 0, len: data.n, time, rng, sums: vec![0.0; slots], captures: Vec::new() }
    }

    pub fn set_group(&mut self, start: usize, len: usize) {
        self.start = start;
        self.len = len;
        self.sums.iter_mut().for_each(|s| *s = 0.0);
    }

    fn value(&self, var: usize, row: usize) -> Val {
        match &self.data.vars[var].data {
            Column::Num(v) => Val::Num(v[row]),
            Column::Str(v) => Val::Str(v[row].clone()),
        }
    }

    fn lagged(&self, var: usize, k: i64) -> Result<f64, String> {
        let time = self.time.ok_or("time-series operators need tsset or xtset first")?;
        Ok(match time.lag(self.row, k) {
            Some(i) => self.data.vars[var].numbers()?[i],
            None => f64::NAN,
        })
    }

    pub fn eval(&mut self, e: &Ex) -> Result<Val, String> {
        Ok(match e {
            Ex::Num(x) => Val::Num(*x),
            Ex::Str(s) => Val::Str(s.clone()),
            Ex::Var(v) => {
                if self.row >= self.data.n {
                    Val::Num(f64::NAN)
                } else {
                    self.value(*v, self.row)
                }
            }
            Ex::Sub(v, index) => {
                let k = self.eval(index)?.num()?;
                if k.is_finite() && k.fract() == 0.0 && k >= 1.0 && (k as usize) <= self.len {
                    self.value(*v, self.start + k as usize - 1)
                } else if self.data.vars[*v].data.is_string() {
                    Val::Str(String::new())
                } else {
                    Val::Num(f64::NAN)
                }
            }
            Ex::Lag(v, k) => Val::Num(self.lagged(*v, *k)?),
            Ex::Diff(v, order) => {
                // D2 = x - 2*L.x + L2.x
                let mut total = 0.0;
                let mut coefficient = 1.0;
                for j in 0..=(*order).min(10) {
                    total += coefficient * self.lagged(*v, i64::from(j))?;
                    coefficient *= -f64::from(*order - j) / f64::from(j + 1);
                }
                Val::Num(total)
            }
            Ex::Cell(m, r, c) => {
                let (r, c) = (self.eval(r)?, self.eval(c)?);
                Val::Num(m.element(&r, &c))
            }
            Ex::Row => Val::Num((self.row - self.start + 1) as f64),
            Ex::Total => Val::Num(self.len as f64),
            Ex::Sample => Val::Num(f64::from(u8::from(self.data.sample.get(self.row).copied().unwrap_or(false)))),
            Ex::Not(a) => Val::Num(f64::from(u8::from(!self.eval(a)?.truthy()?))),
            Ex::Neg(a) => Val::Num(-self.eval(a)?.num()?),
            Ex::Binary(op, a, b) => {
                let x = self.eval(a)?;
                let y = self.eval(b)?;
                binary(op, x, y)?
            }
            Ex::Call(name, args, slot) => {
                if name == "cond" {
                    // only the chosen branch is evaluated
                    let c = self.eval(&args[0])?.num()?;
                    let pick = if c.is_nan() && args.len() == 4 {
                        3
                    } else if c != 0.0 {
                        1
                    } else {
                        2
                    };
                    return self.eval(&args[pick]);
                }
                let mut values = Vec::with_capacity(args.len());
                for a in args {
                    values.push(self.eval(a)?);
                }
                self.call(name, &values, *slot)?
            }
        })
    }

    fn call(&mut self, name: &str, a: &[Val], slot: usize) -> Result<Val, String> {
        let n = |i: usize| a[i].num();
        let s = |i: usize| a[i].str();
        let num = |x: f64| Ok(Val::Num(if x.is_finite() { x } else { f64::NAN }));
        let text = |x: String| {
            if x.len() > MAX_STRING {
                Err("a string is too long".to_string())
            } else {
                Ok(Val::Str(x))
            }
        };
        let flag = |b: bool| Ok(Val::Num(f64::from(u8::from(b))));
        let whole = |x: f64| if x.is_finite() { x.trunc() } else { 0.0 };
        match name {
            "abs" => num(n(0)?.abs()),
            "reldif" => num((n(0)? - n(1)?).abs() / (n(1)?.abs() + 1.0)),
            "ceil" => num(n(0)?.ceil()),
            "floor" => num(n(0)?.floor()),
            "int" | "trunc" => num(n(0)?.trunc()),
            "round" => {
                let unit = if a.len() > 1 { n(1)? } else { 1.0 };
                let x = n(0)?;
                num(if unit == 0.0 { x } else { (x / unit).round() * unit })
            }
            "sqrt" => num(n(0)?.sqrt()),
            "exp" => num(n(0)?.exp()),
            "ln" | "log" => num(n(0)?.ln()),
            "log10" => num(n(0)?.log10()),
            "mod" => {
                let (x, y) = (n(0)?, n(1)?);
                num(if y > 0.0 { x - y * (x / y).floor() } else { f64::NAN })
            }
            "min" | "max" => {
                let mut best = f64::NAN;
                for v in a {
                    let x = v.num()?;
                    best = if name == "min" { best.min(x) } else { best.max(x) };
                }
                num(best)
            }
            "sum" => {
                let x = n(0)?;
                if !x.is_nan() {
                    self.sums[slot] += x;
                }
                num(self.sums[slot])
            }
            "sign" => {
                let x = n(0)?;
                num(if x.is_nan() {
                    x
                } else if x > 0.0 {
                    1.0
                } else if x < 0.0 {
                    -1.0
                } else {
                    0.0
                })
            }
            "inlist" => {
                let first = &a[0];
                flag(a[1..].iter().any(|v| v == first || matches!((v, first), (Val::Num(x), Val::Num(y)) if x.is_nan() && y.is_nan())))
            }
            "inrange" => {
                let (x, lo, hi) = (n(0)?, n(1)?, n(2)?);
                flag(!x.is_nan() && (lo.is_nan() || x >= lo) && (hi.is_nan() || x <= hi))
            }
            "missing" | "mi" => flag(a.iter().any(|v| match v {
                Val::Num(x) => x.is_nan(),
                Val::Str(s) => s.is_empty(),
            })),
            "runiform" => {
                let u = self.rng.uniform();
                num(if a.len() == 2 { n(0)? + u * (n(1)? - n(0)?) } else { u })
            }
            "runiformint" => {
                let (lo, hi) = (n(0)?, n(1)?);
                num((lo + (self.rng.uniform() * (hi - lo + 1.0)).floor()).min(hi))
            }
            "rnormal" => {
                let z = self.rng.normal();
                let mu = if a.is_empty() { 0.0 } else { n(0)? };
                let sd = if a.len() > 1 { n(1)? } else { 1.0 };
                num(mu + sd * z)
            }
            "normal" => num(if n(0)?.is_nan() { f64::NAN } else { special::norm_cdf(n(0)?) }),
            "normalden" => {
                let x = n(0)?;
                let mu = if a.len() == 3 { n(1)? } else { 0.0 };
                let sd = if a.len() == 3 {
                    n(2)?
                } else if a.len() == 2 {
                    n(1)?
                } else {
                    1.0
                };
                num((-0.5 * ((x - mu) / sd).powi(2)).exp() / (sd * (2.0 * std::f64::consts::PI).sqrt()))
            }
            "invnormal" => num(special::norm_inv(n(0)?)),
            "ttail" => num(t_tail(n(1)?, n(0)?)),
            "invttail" => num(special::t_inv(1.0 - n(1)?, n(0)?)),
            "chi2" => num(special::chi2_cdf(n(1)?, n(0)?)),
            "chi2tail" => num(if n(1)? <= 0.0 { 1.0 } else { special::gamma_q(n(0)? / 2.0, n(1)? / 2.0) }),
            "F" => num(special::f_cdf(n(2)?, n(0)?, n(1)?)),
            "Ftail" => num(f_tail(n(2)?, n(0)?, n(1)?)),
            "lngamma" => num(special::ln_gamma(n(0)?)),
            "lnfactorial" => num(special::ln_gamma(n(0)? + 1.0)),
            "comb" => {
                let (x, k) = (n(0)?, n(1)?);
                num((special::ln_gamma(x + 1.0) - special::ln_gamma(k + 1.0) - special::ln_gamma(x - k + 1.0)).exp().round())
            }
            "logit" => num((n(0)? / (1.0 - n(0)?)).ln()),
            "invlogit" => num(1.0 / (1.0 + (-n(0)?).exp())),
            "sin" => num(n(0)?.sin()),
            "cos" => num(n(0)?.cos()),
            "tan" => num(n(0)?.tan()),
            "asin" => num(n(0)?.asin()),
            "acos" => num(n(0)?.acos()),
            "atan" => num(n(0)?.atan()),
            "atan2" => num(n(0)?.atan2(n(1)?)),
            // strlen counts bytes in Stata, ustrlen characters
            "strlen" | "length" => num(s(0)?.len() as f64),
            "ustrlen" => num(s(0)?.chars().count() as f64),
            "substr" | "usubstr" => {
                let chars: Vec<char> = s(0)?.chars().collect();
                let len = chars.len() as f64;
                let start = whole(n(1)?);
                let start = if start < 0.0 { (len + start).max(0.0) } else { (start - 1.0).max(0.0) } as usize;
                let count = if n(2)?.is_nan() { usize::MAX } else { whole(n(2)?).max(0.0) as usize };
                text(chars.into_iter().skip(start).take(count).collect())
            }
            "strpos" => {
                let (hay, needle) = (s(0)?, s(1)?);
                num(hay.find(needle).map_or(0.0, |b| (hay[..b].chars().count() + 1) as f64))
            }
            "upper" | "strupper" | "ustrupper" => text(s(0)?.to_uppercase()),
            "lower" | "strlower" | "ustrlower" => text(s(0)?.to_lowercase()),
            "proper" | "strproper" => {
                let mut up = true;
                text(
                    s(0)?
                        .chars()
                        .map(|c| {
                            let out = if up { c.to_uppercase().next().unwrap_or(c) } else { c.to_lowercase().next().unwrap_or(c) };
                            up = !c.is_alphabetic();
                            out
                        })
                        .collect(),
                )
            }
            "trim" | "strtrim" => text(s(0)?.trim().to_string()),
            "ltrim" | "strltrim" => text(s(0)?.trim_start().to_string()),
            "rtrim" | "strrtrim" => text(s(0)?.trim_end().to_string()),
            "itrim" | "stritrim" => {
                let mut out = String::new();
                for c in s(0)?.chars() {
                    if !(c == ' ' && out.ends_with(' ')) {
                        out.push(c);
                    }
                }
                text(out)
            }
            "subinstr" => {
                let (hay, from, to) = (s(0)?, s(1)?, s(2)?);
                let count = if n(3)?.is_nan() { usize::MAX } else { whole(n(3)?).max(0.0) as usize };
                if from.is_empty() {
                    return text(hay.to_string());
                }
                if hay.matches(from).count().saturating_mul(to.len()) > MAX_STRING {
                    return Err("a string is too long".into());
                }
                text(hay.replacen(from, to, count))
            }
            "reverse" | "strreverse" => text(s(0)?.chars().rev().collect()),
            "string" | "strofreal" => {
                let x = n(0)?;
                let format = if a.len() > 1 { s(1)? } else { "%9.0g" };
                let out = if format.starts_with("%td") {
                    crate::dataset::date_of(x).map_or_else(|| ".".into(), |d| d.to_string())
                } else {
                    crate::table::format_number(x, format)
                };
                text(out)
            }
            "real" => num(s(0)?.trim().parse().unwrap_or(f64::NAN)),
            "word" => {
                let words: Vec<&str> = s(0)?.split_whitespace().collect();
                let k = whole(n(1)?) as i64;
                let i = if k < 0 { words.len() as i64 + k } else { k - 1 };
                text(usize::try_from(i).ok().and_then(|i| words.get(i)).map_or(String::new(), |w| w.to_string()))
            }
            "wordcount" => num(s(0)?.split_whitespace().count() as f64),
            "abbrev" => {
                let k = whole(n(1)?).max(5.0) as usize;
                text(s(0)?.chars().take(k).collect())
            }
            "regexm" | "ustrregexm" => {
                let re = pattern(s(1)?)?;
                match re.captures(s(0)?) {
                    Some(c) => {
                        self.captures = (0..c.len()).map(|i| c.get(i).map_or(String::new(), |m| m.as_str().to_string())).collect();
                        flag(true)
                    }
                    None => {
                        self.captures.clear();
                        flag(false)
                    }
                }
            }
            "regexs" => text(self.captures.get(whole(n(0)?).max(0.0) as usize).cloned().unwrap_or_default()),
            "regexr" => text(pattern(s(1)?)?.replace(s(0)?, regex::NoExpand(s(2)?)).into_owned()),
            "ustrregexra" => text(pattern(s(1)?)?.replace_all(s(0)?, regex::NoExpand(s(2)?)).into_owned()),
            "mdy" => num(ymd(n(2)?, n(0)?, n(1)?)),
            // a sheet or .dta file may hold real dates already
            "date" => num(match &a[0] {
                Val::Str(v) => parse_date(v, s(1)?),
                Val::Num(v) => *v,
            }),
            "td" => num(match &a[0] {
                Val::Str(v) => parse_date(v, "YMD"),
                Val::Num(v) => *v,
            }),
            "year" | "month" | "day" | "dow" | "doy" | "quarter" | "mofd" | "qofd" | "yofd" | "hofd" | "wofd" | "week" | "halfyear" => {
                // text such as 2026-01-31 is accepted as well as a date
                let x = match &a[0] {
                    Val::Str(v) => parse_date(v, "YMD"),
                    Val::Num(v) => *v,
                };
                let Some(d) = crate::dataset::date_of(x) else { return num(f64::NAN) };
                let (y, m, day) = (f64::from(d.year), f64::from(d.month), f64::from(d.day));
                num(match name {
                    "year" | "yofd" => y,
                    "month" => m,
                    "day" => day,
                    // 0 = Sunday; 1960-01-01 was a Friday
                    "dow" => (x.floor() as i64 + 5).rem_euclid(7) as f64,
                    "doy" => x.floor() - ymd(y, 1.0, 1.0) + 1.0,
                    "quarter" => ((m - 1.0) / 3.0).floor() + 1.0,
                    "mofd" => (y - 1960.0) * 12.0 + m - 1.0,
                    "halfyear" => ((m - 1.0) / 6.0).floor() + 1.0,
                    "hofd" => (y - 1960.0) * 2.0 + ((m - 1.0) / 6.0).floor(),
                    "week" | "wofd" => {
                        // seven days each from 1 January; the last week takes the rest of the year
                        let week = ((x.floor() - ymd(y, 1.0, 1.0)) / 7.0).floor().min(51.0);
                        if name == "week" {
                            week + 1.0
                        } else {
                            (y - 1960.0) * 52.0 + week
                        }
                    }
                    _ => (y - 1960.0) * 4.0 + ((m - 1.0) / 3.0).floor(),
                })
            }
            "ym" => num((n(0)? - 1960.0) * 12.0 + n(1)? - 1.0),
            "yq" => num((n(0)? - 1960.0) * 4.0 + n(1)? - 1.0),
            "yh" => num((n(0)? - 1960.0) * 2.0 + n(1)? - 1.0),
            "yw" => num((n(0)? - 1960.0) * 52.0 + n(1)? - 1.0),
            "dofm" => num(crate::dates::day_of_month(n(0)?)),
            "dofq" => num(crate::dates::day_of_month(n(0)?.floor() * 3.0)),
            "dofh" => num(crate::dates::day_of_month(n(0)?.floor() * 6.0)),
            "dofw" => num(crate::dates::day_of_week_number(n(0)?)),
            "dofy" => num(ymd(n(0)?, 1.0, 1.0)),
            "dofc" => num((n(0)? / DAY_MS).floor()),
            "cofd" => num(n(0)? * DAY_MS),
            "monthly" => num(parse_period(s(0)?, s(1)?, 12.0)),
            "quarterly" => num(parse_period(s(0)?, s(1)?, 4.0)),
            "halfyearly" => num(parse_period(s(0)?, s(1)?, 2.0)),
            "yearly" => num(s(0)?.trim().parse().unwrap_or(f64::NAN)),
            "clock" => num(parse_clock(s(0)?, s(1)?)),
            "mdyhms" => num(ymd(n(2)?, n(0)?, n(1)?) * DAY_MS + 1000.0 * (3600.0 * n(3)? + 60.0 * n(4)? + n(5)?)),
            "hh" => num((n(0)?.rem_euclid(DAY_MS) / 3_600_000.0).floor()),
            "mm" => num((n(0)?.rem_euclid(3_600_000.0) / 60_000.0).floor()),
            "ss" => num(n(0)?.rem_euclid(60_000.0) / 1000.0),
            other => Err(format!("unknown function {other}()")),
        }
    }
}

/// Upper tail of the t distribution, accurate for very small probabilities.
pub fn t_tail(t: f64, df: f64) -> f64 {
    let outer = special::beta_inc(df / 2.0, 0.5, df / (df + t * t)) / 2.0;
    if t >= 0.0 {
        outer
    } else {
        1.0 - outer
    }
}

/// Upper tail of the chi-squared distribution.
pub fn chi2_tail(x: f64, df: f64) -> f64 {
    if !(df > 0.0) || x.is_nan() {
        f64::NAN
    } else {
        special::gamma_q(df / 2.0, (x / 2.0).max(0.0))
    }
}

/// Upper tail of the F distribution, accurate for very small probabilities.
pub fn f_tail(f: f64, d1: f64, d2: f64) -> f64 {
    if f <= 0.0 {
        1.0
    } else {
        special::beta_inc(d2 / 2.0, d1 / 2.0, d2 / (d2 + d1 * f))
    }
}

fn pattern(p: &str) -> Result<Regex, String> {
    if p.len() > 2000 {
        return Err("the regular expression is too long".into());
    }
    regex::RegexBuilder::new(p).size_limit(1 << 20).build().map_err(|e| format!("bad regular expression: {e}"))
}

/// Stata date of a year, month and day; missing if they are not a date.
pub fn ymd(y: f64, m: f64, d: f64) -> f64 {
    if !(y.fract() == 0.0 && m.fract() == 0.0 && d.fract() == 0.0 && (1.0..=9999.0).contains(&y) && (1.0..=12.0).contains(&m) && (1.0..=31.0).contains(&d)) {
        return f64::NAN;
    }
    match IsoDate::from_ymd(y as i64, m as i64, d as i64).filter(|date| u32::from(date.day) == d as u32) {
        Some(date) => stata_days(date),
        None => f64::NAN,
    }
}

/// `monthly("2026m3", "YM")`, `quarterly("1/2026", "QY")`: periods since 1960.
fn parse_period(text: &str, mask: &str, per_year: f64) -> f64 {
    let numbers: Vec<f64> = text.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect();
    let numbers = match numbers.as_slice() {
        // 202603
        [whole] if per_year == 12.0 && text.trim().len() == 6 => vec![(whole / 100.0).floor(), whole % 100.0],
        other => other.to_vec(),
    };
    let [first, second] = numbers.as_slice() else { return f64::NAN };
    let year_first = mask.trim().to_ascii_uppercase().starts_with('Y');
    let (year, period) = if year_first { (*first, *second) } else { (*second, *first) };
    if (1.0..=per_year).contains(&period) && (100.0..=9999.0).contains(&year) {
        (year - 1960.0) * per_year + period - 1.0
    } else {
        f64::NAN
    }
}

/// `clock("2026-01-31 14:30:00", "YMDhms")`: milliseconds since 1960.
fn parse_clock(text: &str, mask: &str) -> f64 {
    let (date_mask, time_mask): (String, String) = mask.chars().filter(|c| c.is_ascii_alphabetic()).partition(|c| c.is_ascii_uppercase());
    let lower = text.trim().to_lowercase();
    // the date is everything before the first number followed by a colon
    let colon = lower.find(':');
    let start = colon.map_or(lower.len(), |c| lower[..c].rfind(|ch: char| !ch.is_ascii_digit()).map_or(0, |i| i + 1));
    let day = parse_date(&lower[..start], &date_mask);
    let mut time = 0.0;
    for (c, part) in time_mask.chars().zip(lower[start..].split(|c: char| !(c.is_ascii_digit() || c == '.')).filter(|p| !p.is_empty())) {
        let value: f64 = part.parse().unwrap_or(f64::NAN);
        time += match c {
            'h' if lower.ends_with("pm") && value < 12.0 => (value + 12.0) * 3600.0,
            'h' if lower.ends_with("am") && value == 12.0 => 0.0,
            'h' => value * 3600.0,
            'm' => value * 60.0,
            _ => value,
        };
    }
    if colon.is_none() && !time_mask.is_empty() {
        return f64::NAN;
    }
    day * DAY_MS + time * 1000.0
}

/// `date("2026-01-31", "YMD")`
fn parse_date(text: &str, mask: &str) -> f64 {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let lower = text.to_lowercase();
    let mut parts: Vec<String> = lower.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).map(String::from).collect();
    let order: Vec<char> = mask.to_ascii_uppercase().chars().filter(|c| matches!(c, 'Y' | 'M' | 'D')).collect();
    if parts.len() == 1 && parts[0].len() == 8 && parts[0].chars().all(|c| c.is_ascii_digit()) {
        let digits = parts[0].clone();
        parts.clear();
        let mut at = 0;
        for c in &order {
            let len = if *c == 'Y' { 4 } else { 2 };
            parts.push(digits.get(at..at + len).unwrap_or("").to_string());
            at += len;
        }
    }
    if order.len() != 3 || parts.len() < 3 {
        return f64::NAN;
    }
    let (mut y, mut m, mut d) = (f64::NAN, f64::NAN, f64::NAN);
    for (c, p) in order.iter().zip(&parts) {
        let number = || p.parse::<f64>().unwrap_or(f64::NAN);
        match c {
            'Y' => y = number(),
            'M' => m = MONTHS.iter().position(|name| p.starts_with(name)).map_or_else(number, |i| (i + 1) as f64),
            _ => d = number(),
        }
    }
    ymd(y, m, d)
}

fn binary(op: &str, x: Val, y: Val) -> Result<Val, String> {
    let flag = |b: bool| Val::Num(f64::from(u8::from(b)));
    Ok(match (x, y) {
        (Val::Num(a), Val::Num(b)) => {
            // missing is larger than every number
            let order = |v: f64| if v.is_nan() { f64::INFINITY } else { v };
            let finite = |v: f64| Val::Num(if v.is_finite() { v } else { f64::NAN });
            match op {
                "+" => finite(a + b),
                "-" => finite(a - b),
                "*" => finite(a * b),
                "/" => finite(a / b),
                "^" => finite(if a.is_nan() || b.is_nan() { f64::NAN } else { a.powf(b) }),
                "==" => flag(order(a) == order(b)),
                "!=" => flag(order(a) != order(b)),
                "<" => flag(order(a) < order(b)),
                "<=" => flag(order(a) <= order(b)),
                ">" => flag(order(a) > order(b)),
                ">=" => flag(order(a) >= order(b)),
                "&" => flag(a != 0.0 && b != 0.0),
                "|" => flag(a != 0.0 || b != 0.0),
                other => return Err(format!("unknown operator {other}")),
            }
        }
        (Val::Str(a), Val::Str(b)) => match op {
            "+" => {
                if a.len() + b.len() > MAX_STRING {
                    return Err("a string is too long".into());
                }
                Val::Str(a + &b)
            }
            "==" => flag(a == b),
            "!=" => flag(a != b),
            "<" => flag(a < b),
            "<=" => flag(a <= b),
            ">" => flag(a > b),
            ">=" => flag(a >= b),
            _ => return Err("type mismatch".into()),
        },
        (Val::Str(s), Val::Num(k)) | (Val::Num(k), Val::Str(s)) if op == "*" => {
            let k = if k.is_finite() { k.max(0.0) as usize } else { 0 };
            if s.len().saturating_mul(k) > MAX_STRING {
                return Err("a string is too long".into());
            }
            Val::Str(s.repeat(k))
        }
        _ => return Err("type mismatch".into()),
    })
}
