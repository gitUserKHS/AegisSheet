//! Stata's matrices: `matrix` and its expressions, `matrix accum`, `mkmat` and `svmat`, and the
//! matrices an estimation leaves behind (`e(b)`, `e(V)`, `r(table)`).

use crate::dataset::{number_value, valid_name, Column, Variable};
use crate::expr::{tokenize, Env, Parser, Tok, Val};
use crate::run::Ctx;
use crate::script::{self, Command};
use crate::table::{format_number, general, pad_left, pad_right};
use crate::Session;
use aegis_core::value::Value;
use aegis_stem::linalg::Matrix;
use aegis_stem::rng::Rng;
use std::cell::RefCell;
use std::sync::Arc;

const MAX_CELLS: usize = 4_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Mat {
    pub rows: usize,
    pub cols: usize,
    /// row by row
    pub v: Vec<f64>,
    pub row_names: Vec<String>,
    pub col_names: Vec<String>,
}

fn default_names(letter: char, n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("{letter}{i}")).collect()
}

impl Mat {
    pub fn new(rows: usize, cols: usize, v: Vec<f64>) -> Mat {
        Mat { rows, cols, v, row_names: default_names('r', rows), col_names: default_names('c', cols) }
    }

    pub fn from_rows(rows: &[Vec<f64>]) -> Mat {
        Mat::new(rows.len(), rows.first().map_or(0, Vec::len), rows.concat())
    }

    pub fn named(mut self, rows: Vec<String>, cols: Vec<String>) -> Mat {
        self.row_names = rows;
        self.col_names = cols;
        self
    }

    fn scalar(x: f64) -> Mat {
        Mat::new(1, 1, vec![x])
    }

    pub fn at(&self, r: usize, c: usize) -> f64 {
        self.v[r * self.cols + c]
    }

    fn is_scalar(&self) -> bool {
        self.rows == 1 && self.cols == 1
    }

    fn square(&self) -> Result<(), String> {
        if self.rows == self.cols && self.rows > 0 {
            Ok(())
        } else {
            Err("conformability error: a square matrix is needed".into())
        }
    }

    pub fn is_symmetric(&self) -> bool {
        self.rows == self.cols && (0..self.rows).all(|i| (0..i).all(|j| self.at(i, j) == self.at(j, i)))
    }

    fn engine(&self) -> Result<Matrix, String> {
        if self.v.iter().any(|x| !x.is_finite()) {
            return Err("the matrix has missing values".into());
        }
        Matrix::from_vec(self.rows, self.cols, self.v.clone()).map_err(|e| e.to_string())
    }

    fn of(m: &Matrix) -> Mat {
        Mat::from_rows(&m.to_rows())
    }

    pub fn transpose(&self) -> Mat {
        let v = (0..self.cols).flat_map(|c| (0..self.rows).map(move |r| (r, c))).map(|(r, c)| self.at(r, c)).collect();
        Mat { rows: self.cols, cols: self.rows, v, row_names: self.col_names.clone(), col_names: self.row_names.clone() }
    }

    fn map(&self, f: impl Fn(f64) -> f64) -> Mat {
        Mat { v: self.v.iter().map(|&x| f(x)).collect(), ..self.clone() }
    }

    fn zip(&self, b: &Mat, f: impl Fn(f64, f64) -> f64) -> Result<Mat, String> {
        if (self.rows, self.cols) != (b.rows, b.cols) {
            return Err("conformability error".into());
        }
        Ok(Mat { v: self.v.iter().zip(&b.v).map(|(x, y)| f(*x, *y)).collect(), ..self.clone() })
    }

    fn mul(&self, b: &Mat) -> Result<Mat, String> {
        if self.is_scalar() {
            return Ok(b.map(|x| x * self.v[0]));
        }
        if b.is_scalar() {
            return Ok(self.map(|x| x * b.v[0]));
        }
        if self.cols != b.rows {
            return Err("conformability error".into());
        }
        check_size(self.rows, b.cols)?;
        let mut v = vec![0.0; self.rows * b.cols];
        for i in 0..self.rows {
            for k in 0..self.cols {
                let x = self.at(i, k);
                for j in 0..b.cols {
                    v[i * b.cols + j] += x * b.at(k, j);
                }
            }
        }
        Ok(Mat { rows: self.rows, cols: b.cols, v, row_names: self.row_names.clone(), col_names: b.col_names.clone() })
    }

    /// The inverse; rows and columns that depend on earlier ones become zero (`invsym()`).
    pub fn invsym(&self) -> Result<Mat, String> {
        self.square()?;
        let n = self.rows;
        let mut a = self.clone();
        let size: Vec<f64> = (0..n).map(|i| self.at(i, i).abs()).collect();
        let mut dropped = Vec::new();
        for k in 0..n {
            if !(a.at(k, k).abs() > 1e-12 * size[k].max(f64::MIN_POSITIVE)) {
                dropped.push(k);
                continue;
            }
            a.sweep(k);
        }
        for &k in &dropped {
            for i in 0..n {
                a.v[k * n + i] = 0.0;
                a.v[i * n + k] = 0.0;
            }
        }
        // rounding must not cost the symmetry
        for i in 0..n {
            for j in 0..i {
                let m = (a.at(i, j) + a.at(j, i)) / 2.0;
                a.v[i * n + j] = m;
                a.v[j * n + i] = m;
            }
        }
        Ok(a)
    }

    /// The sweep operator on row and column `k`.
    fn sweep(&mut self, k: usize) {
        let n = self.rows;
        let d = self.at(k, k);
        for j in 0..n {
            self.v[k * n + j] /= d;
        }
        for i in (0..n).filter(|&i| i != k) {
            let b = self.at(i, k);
            for j in 0..n {
                self.v[i * n + j] -= b * self.v[k * n + j];
            }
            self.v[i * n + k] = -b / d;
        }
        self.v[k * n + k] = 1.0 / d;
    }

    fn position(names: &[String], wanted: &str) -> Option<usize> {
        names.iter().position(|n| n == wanted).or_else(|| names.iter().position(|n| n.rsplit(':').next() == Some(wanted)))
    }

    /// The element a pair of subscripts names; out of range is missing.
    pub fn element(&self, r: &Val, c: &Val) -> f64 {
        let find = |v: &Val, names: &[String]| match v {
            Val::Str(s) => Mat::position(names, s),
            Val::Num(x) => (*x >= 1.0 && *x < names.len() as f64 + 1.0).then(|| *x as usize - 1),
        };
        match (find(r, &self.row_names), find(c, &self.col_names)) {
            (Some(r), Some(c)) => self.at(r, c),
            _ => f64::NAN,
        }
    }

    /// `A , B` and `A \ B`; an empty matrix gives way to the other.
    fn join(self, b: Mat, below: bool) -> Result<Mat, String> {
        if self.rows * self.cols == 0 {
            return Ok(b);
        }
        if b.rows * b.cols == 0 {
            return Ok(self);
        }
        if below {
            if self.cols != b.cols {
                return Err("conformability error".into());
            }
            check_size(self.rows + b.rows, self.cols)?;
            let row_names = joined_names('r', &self.row_names, &b.row_names);
            return Ok(Mat { rows: self.rows + b.rows, cols: self.cols, v: [self.v, b.v].concat(), row_names, col_names: self.col_names });
        }
        if self.rows != b.rows {
            return Err("conformability error".into());
        }
        check_size(self.rows, self.cols + b.cols)?;
        let v = (0..self.rows).flat_map(|r| [&self.v[r * self.cols..(r + 1) * self.cols], &b.v[r * b.cols..(r + 1) * b.cols]].concat()).collect();
        let col_names = joined_names('c', &self.col_names, &b.col_names);
        Ok(Mat { rows: self.rows, cols: self.cols + b.cols, v, row_names: self.row_names, col_names })
    }

    fn part(&self, rows: std::ops::Range<usize>, cols: std::ops::Range<usize>) -> Mat {
        Mat {
            rows: rows.len(),
            cols: cols.len(),
            v: rows.clone().flat_map(|r| cols.clone().map(move |c| (r, c))).map(|(r, c)| self.at(r, c)).collect(),
            row_names: self.row_names[rows].to_vec(),
            col_names: self.col_names[cols].to_vec(),
        }
    }

    /// The matrix as rows of a sheet, with its names.
    pub fn to_table(&self) -> Vec<Vec<Value>> {
        let mut out = vec![std::iter::once(Value::Empty).chain(self.col_names.iter().map(|n| Value::text(n.clone()))).collect::<Vec<_>>()];
        for r in 0..self.rows {
            out.push(std::iter::once(Value::text(self.row_names[r].clone())).chain((0..self.cols).map(|c| number_value(self.at(r, c)))).collect());
        }
        out
    }
}

/// Names that were only numbers of rows or columns are numbered on.
fn joined_names(letter: char, a: &[String], b: &[String]) -> Vec<String> {
    let numbered = |names: &[String]| names == default_names(letter, names.len());
    if numbered(a) && numbered(b) {
        return default_names(letter, a.len() + b.len());
    }
    a.iter().chain(b).cloned().collect()
}

fn check_size(rows: usize, cols: usize) -> Result<(), String> {
    if rows.saturating_mul(cols) > MAX_CELLS {
        return Err(format!("a matrix of {rows} x {cols} is too large"));
    }
    Ok(())
}

// ---- expressions --------------------------------------------------------------------------------

/// Functions that give a number and may be used in any expression.
pub const SCALAR_FUNCTIONS: [&str; 10] = ["rowsof", "colsof", "trace", "det", "el", "rownumb", "colnumb", "mreldif", "issymmetric", "matmissing"];
const FUNCTIONS: [&str; 17] = [
    "inv",
    "invsym",
    "syminv",
    "cholinv",
    "I",
    "J",
    "diag",
    "vecdiag",
    "cholesky",
    "corr",
    "hadamard",
    "nullmat",
    "vec",
    "sweep",
    "get",
    "matuniform",
    "dopen",
];

struct Eval<'a> {
    s: &'a Session,
    rng: &'a RefCell<Rng>,
    text: &'a str,
    toks: Vec<(Tok, usize)>,
    pos: usize,
    depth: usize,
}

/// Evaluates a matrix expression.
pub fn evaluate(s: &Session, rng: &RefCell<Rng>, text: &str) -> Result<Mat, String> {
    let mut e = Eval { s, rng, text, toks: tokenize(text)?, pos: 0, depth: 0 };
    let m = e.joined()?;
    if e.pos < e.toks.len() {
        return Err(format!("invalid matrix expression: {}", text.trim()));
    }
    Ok(m)
}

/// The matrix a name stands for: one of `matrix define`, `e(...)` or `r(...)`.
pub fn find(s: &Session, name: &str) -> Option<Arc<Mat>> {
    let inner = |class: &str| name.strip_prefix(class).and_then(|r| r.strip_prefix('(')).and_then(|r| r.strip_suffix(')')).map(str::trim);
    if let Some(key) = inner("e") {
        if let Some(m) = s.e_mat.get(key) {
            return Some(m.clone());
        }
        let est = s.estimate.as_ref()?;
        let names: Vec<String> = est.terms.iter().map(|t| t.name.clone()).collect();
        return match key {
            "b" => Some(Arc::new(Mat::from_rows(std::slice::from_ref(&est.b)).named(vec!["y1".into()], names))),
            "V" => Some(Arc::new(Mat::from_rows(&est.v).named(names.clone(), names))),
            _ => None,
        };
    }
    if let Some(key) = inner("r") {
        return s.r_mat.get(key).cloned();
    }
    s.matrices.get(name).cloned()
}

impl Eval<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|t| &t.0)
    }

    fn take(&mut self, t: &Tok) -> bool {
        let hit = self.peek() == Some(t);
        self.pos += usize::from(hit);
        hit
    }

    /// `a, b \ c, d`
    fn joined(&mut self) -> Result<Mat, String> {
        self.depth += 1;
        if self.depth > 100 {
            return Err("the expression is nested too deeply".into());
        }
        let mut out = self.row()?;
        while self.take(&Tok::Other('\\')) {
            let next = self.row()?;
            out = out.join(next, true)?;
        }
        self.depth -= 1;
        Ok(out)
    }

    fn row(&mut self) -> Result<Mat, String> {
        let mut out = self.sum()?;
        while self.take(&Tok::Comma) {
            let next = self.sum()?;
            out = out.join(next, false)?;
        }
        Ok(out)
    }

    fn sum(&mut self) -> Result<Mat, String> {
        let mut left = self.product()?;
        loop {
            let minus = match self.peek() {
                Some(Tok::Op("+")) => false,
                Some(Tok::Op("-")) => true,
                _ => return Ok(left),
            };
            self.pos += 1;
            let right = self.product()?;
            left = left.zip(&right, |a, b| if minus { a - b } else { a + b })?;
        }
    }

    fn product(&mut self) -> Result<Mat, String> {
        let mut left = self.unary()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Op(o @ ("*" | "/" | "#"))) => *o,
                _ => return Ok(left),
            };
            self.pos += 1;
            let right = self.unary()?;
            left = match op {
                "*" => left.mul(&right)?,
                "/" if right.is_scalar() => left.map(|x| x / right.v[0]),
                "/" => return Err("a matrix can only be divided by a number".into()),
                _ => {
                    check_size(left.rows * right.rows, left.cols * right.cols)?;
                    let (rows, cols) = (left.rows * right.rows, left.cols * right.cols);
                    let v = (0..rows * cols)
                        .map(|i| (i / cols, i % cols))
                        .map(|(r, c)| left.at(r / right.rows, c / right.cols) * right.at(r % right.rows, c % right.cols))
                        .collect();
                    Mat::new(rows, cols, v)
                }
            };
        }
    }

    fn unary(&mut self) -> Result<Mat, String> {
        self.depth += 1;
        if self.depth > 100 {
            return Err("the expression is nested too deeply".into());
        }
        let out = if self.take(&Tok::Op("-")) {
            self.unary()?.map(|x| -x)
        } else if self.take(&Tok::Op("+")) {
            self.unary()?
        } else {
            self.postfix()?
        };
        self.depth -= 1;
        Ok(out)
    }

    fn postfix(&mut self) -> Result<Mat, String> {
        let mut out = self.primary()?;
        loop {
            if self.take(&Tok::Other('\'')) {
                out = out.transpose();
            } else if self.take(&Tok::Op("^")) {
                let power = self.unary()?;
                if !out.is_scalar() || !power.is_scalar() {
                    return Err("^ works on numbers only".into());
                }
                out = Mat::scalar(out.v[0].powf(power.v[0]));
            } else if self.take(&Tok::OpenBracket) {
                let inside = self.raw(&Tok::OpenBracket, &Tok::CloseBracket)?;
                out = self.subscript(&out, &inside)?;
            } else {
                return Ok(out);
            }
        }
    }

    /// The text up to the bracket that closes the one just read.
    fn raw(&mut self, open: &Tok, close: &Tok) -> Result<String, String> {
        let from = self.toks.get(self.pos).map(|t| t.1).ok_or("a closing bracket is missing")?;
        let mut depth = 0;
        while let Some((t, at)) = self.toks.get(self.pos) {
            self.pos += 1;
            if t == close {
                if depth == 0 {
                    return Ok(self.text.get(from..*at).unwrap_or("").trim().to_string());
                }
                depth -= 1;
            } else if t == open {
                depth += 1;
            }
        }
        Err("a closing bracket is missing".into())
    }

    fn number(&self, text: &str) -> Result<Val, String> {
        let mut p = Parser::new(text.trim(), &self.s.data, self.s)?;
        let ex = p.expr()?;
        if !p.done() {
            return Err(format!("invalid expression: {}", text.trim()));
        }
        let slots = p.slots;
        Env::new(&self.s.data, None, &mut self.rng.borrow_mut(), slots).eval(&ex)
    }

    /// `[2, 3]`, `[1..2, 3...]`, `["price", 1]`
    fn subscript(&self, m: &Mat, inside: &str) -> Result<Mat, String> {
        let parts = script::split_top(inside, ',');
        let [r, c] = parts.as_slice() else { return Err("a matrix needs two subscripts: A[row, column]".into()) };
        let span = |text: &str, names: &[String]| -> Result<std::ops::Range<usize>, String> {
            let bound = |t: &str| -> Result<usize, String> {
                let k = match self.number(t)? {
                    Val::Num(x) if x >= 1.0 && x < names.len() as f64 + 1.0 => Some(x as usize - 1),
                    Val::Str(s) => {
                        let whole = names.iter().position(|n| n.split_once(':').is_some_and(|(eq, _)| s.strip_suffix(':') == Some(eq)));
                        whole.or_else(|| Mat::position(names, &s))
                    }
                    Val::Num(_) => None,
                };
                k.ok_or_else(|| format!("subscript {} is out of range", t.trim()))
            };
            let text = text.trim();
            if let Some(from) = text.strip_suffix("...") {
                return Ok(bound(from)?..names.len());
            }
            if let Some((a, b)) = text.split_once("..") {
                let (a, b) = (bound(a)?, bound(b)?);
                return if a <= b { Ok(a..b + 1) } else { Err(format!("subscript {text} is out of range")) };
            }
            // "eq:" names every row of an equation
            if let Some(eq) = text.strip_prefix('"').and_then(|t| t.strip_suffix(":\"")) {
                let inside = |n: &String| n.split_once(':').is_some_and(|x| x.0 == eq);
                let from = names.iter().position(inside).ok_or_else(|| format!("equation {eq} not found"))?;
                return Ok(from..from + names[from..].iter().take_while(|n| inside(n)).count());
            }
            let a = bound(text)?;
            Ok(a..a + 1)
        };
        Ok(m.part(span(r, &m.row_names)?, span(c, &m.col_names)?))
    }

    fn primary(&mut self) -> Result<Mat, String> {
        let from = self.toks.get(self.pos).map_or(0, |t| t.1);
        let tok = self.toks.get(self.pos).map(|t| t.0.clone());
        self.pos += 1;
        match tok {
            Some(Tok::Num(x)) => Ok(Mat::scalar(x)),
            Some(Tok::Open) => {
                let m = self.joined()?;
                if !self.take(&Tok::Close) {
                    return Err(") expected".into());
                }
                Ok(m)
            }
            Some(Tok::Ident(name)) => {
                if self.take(&Tok::Open) {
                    if FUNCTIONS.contains(&name.as_str()) || SCALAR_FUNCTIONS.contains(&name.as_str()) {
                        return self.call(&name);
                    }
                    let inside = self.raw(&Tok::Open, &Tok::Close)?;
                    if matches!(name.as_str(), "e" | "r") {
                        if let Some(m) = find(self.s, &format!("{name}({inside})")) {
                            return Ok((*m).clone());
                        }
                    }
                    return match self.number(&format!("{name}({inside})"))? {
                        Val::Num(x) => Ok(Mat::scalar(x)),
                        Val::Str(_) => Err("type mismatch: a number is needed".into()),
                    };
                }
                if let Some(m) = find(self.s, &name) {
                    return Ok((*m).clone());
                }
                let mut text = name.clone();
                if self.take(&Tok::OpenBracket) {
                    self.raw(&Tok::OpenBracket, &Tok::CloseBracket)?;
                    let end = self.toks.get(self.pos).map_or(self.text.len(), |t| t.1);
                    text = self.text.get(from..end).unwrap_or("").to_string();
                }
                match self.number(&text) {
                    Ok(Val::Num(x)) => Ok(Mat::scalar(x)),
                    Ok(Val::Str(_)) => Err("type mismatch: a number is needed".into()),
                    Err(_) if !text.contains('[') => Err(format!("matrix {name} not found")),
                    Err(e) => Err(e),
                }
            }
            _ => Err("a matrix expression is incomplete".into()),
        }
    }

    fn call(&mut self, name: &str) -> Result<Mat, String> {
        if name == "nullmat" || name == "get" {
            let inside = self.raw(&Tok::Open, &Tok::Close)?;
            let key = match (name, inside.as_str()) {
                ("get", "_b") => "e(b)".to_string(),
                ("get", "VCE") => "e(V)".to_string(),
                _ => inside,
            };
            return match find(self.s, &key) {
                Some(m) => Ok((*m).clone()),
                None if name == "nullmat" => Ok(Mat::new(0, 0, Vec::new())),
                None => Err(format!("matrix {key} not found")),
            };
        }
        let mut args = Vec::new();
        let mut label = None;
        if !self.take(&Tok::Close) {
            loop {
                match self.peek() {
                    Some(Tok::Str(s)) => {
                        label = Some(s.clone());
                        self.pos += 1;
                    }
                    _ => args.push(self.sum()?),
                }
                if self.take(&Tok::Close) {
                    break;
                }
                if !self.take(&Tok::Comma) {
                    return Err(") expected".into());
                }
            }
        }
        let wanted = match name {
            "J" | "el" => 3,
            "hadamard" | "sweep" | "matuniform" | "mreldif" => 2,
            _ => 1,
        };
        if args.len() != wanted {
            return Err(format!("{name}() takes {wanted} argument{}", if wanted == 1 { "" } else { "s" }));
        }
        let a = args[0].clone();
        let size = |m: &Mat| -> Result<usize, String> {
            let x = m.v.first().copied().filter(|x| m.is_scalar() && *x >= 1.0 && *x <= MAX_CELLS as f64);
            x.map(|x| x as usize).ok_or_else(|| format!("{name}() needs a positive whole number"))
        };
        Ok(match name {
            "inv" | "cholinv" => {
                a.square()?;
                let m = a.engine()?.inverse().map_err(|_| "matrix is singular")?;
                Mat::of(&m).named(a.col_names.clone(), a.row_names.clone())
            }
            "invsym" | "syminv" => a.invsym()?,
            "I" => {
                let n = size(&a)?;
                check_size(n, n)?;
                Mat::new(n, n, (0..n * n).map(|i| f64::from(u8::from(i / n == i % n))).collect())
            }
            "J" | "matuniform" => {
                let (r, c) = (size(&a)?, size(&args[1])?);
                check_size(r, c)?;
                if name == "J" {
                    if !args[2].is_scalar() {
                        return Err("J(rows, columns, number)".into());
                    }
                    Mat::new(r, c, vec![args[2].v[0]; r * c])
                } else {
                    let mut rng = self.rng.borrow_mut();
                    Mat::new(r, c, (0..r * c).map(|_| rng.uniform()).collect())
                }
            }
            "diag" => {
                if a.rows != 1 && a.cols != 1 {
                    return Err("diag() needs a row or column vector".into());
                }
                let n = a.v.len();
                check_size(n, n)?;
                let names = if a.rows == 1 { a.col_names.clone() } else { a.row_names.clone() };
                Mat::new(n, n, (0..n * n).map(|i| if i / n == i % n { a.v[i / n] } else { 0.0 }).collect()).named(names.clone(), names)
            }
            "vecdiag" => {
                a.square()?;
                Mat::new(1, a.rows, (0..a.rows).map(|i| a.at(i, i)).collect()).named(vec!["r1".into()], a.col_names.clone())
            }
            "cholesky" => {
                a.square()?;
                let m = a.engine()?.cholesky().map_err(|_| "matrix is not positive definite")?;
                Mat::of(&m).named(a.row_names.clone(), a.col_names.clone())
            }
            "corr" => {
                a.square()?;
                let sd: Vec<f64> = (0..a.rows).map(|i| a.at(i, i).sqrt()).collect();
                let v = (0..a.v.len()).map(|i| if i / a.cols == i % a.cols { 1.0 } else { a.v[i] / sd[i / a.cols] / sd[i % a.cols] }).collect();
                Mat { v, ..a }
            }
            "hadamard" => a.zip(&args[1], |x, y| x * y)?,
            "vec" => {
                let v = a.transpose().v;
                let names = a.col_names.iter().flat_map(|c| a.row_names.iter().map(move |r| format!("{c}:{r}"))).collect();
                Mat::new(v.len(), 1, v).named(names, vec!["c1".into()])
            }
            "sweep" => {
                a.square()?;
                let k = size(&args[1])?;
                if k > a.rows {
                    return Err("sweep() is out of range".into());
                }
                let mut a = a;
                a.sweep(k - 1);
                a
            }
            "trace" => {
                a.square()?;
                Mat::scalar((0..a.rows).map(|i| a.at(i, i)).sum())
            }
            "det" => {
                a.square()?;
                Mat::scalar(a.engine()?.det().map_err(|e| e.to_string())?)
            }
            "rowsof" => Mat::scalar(a.rows as f64),
            "colsof" => Mat::scalar(a.cols as f64),
            "el" => {
                let index = |m: &Mat| Val::Num(m.v.first().copied().unwrap_or(f64::NAN));
                Mat::scalar(a.element(&index(&args[1]), &index(&args[2])))
            }
            "rownumb" | "colnumb" => {
                let names = if name == "rownumb" { &a.row_names } else { &a.col_names };
                let label = label.ok_or_else(|| format!("{name}(matrix, \"name\")"))?;
                Mat::scalar(Mat::position(names, &label).map_or(f64::NAN, |i| i as f64 + 1.0))
            }
            "mreldif" => Mat::scalar(a.zip(&args[1], |x, y| (x - y).abs() / (y.abs() + 1.0))?.v.iter().fold(0.0, |m: f64, x| m.max(*x))),
            "issymmetric" => Mat::scalar(f64::from(u8::from(a.is_symmetric()))),
            "matmissing" => Mat::scalar(f64::from(u8::from(a.v.iter().any(|x| x.is_nan())))),
            _ => return Err(format!("unknown function {name}()")),
        })
    }
}

/// `matrix_scalar("rowsof(A)")`, for ordinary expressions.
pub fn number(s: &Session, text: &str) -> Result<f64, String> {
    let m = evaluate(s, &RefCell::new(s.rng.clone()), text)?;
    m.v.first().copied().filter(|_| m.is_scalar()).ok_or_else(|| format!("{text} is not a number"))
}

// ---- commands -----------------------------------------------------------------------------------

pub fn assign(ctx: &mut Ctx, name: &str, m: Mat) -> Result<(), String> {
    let name = name.trim();
    valid_name(name)?;
    if ctx.s.matrices.len() >= 2_000 {
        return Err("too many matrices".into());
    }
    ctx.s.matrices.insert(name.to_string(), Arc::new(m));
    Ok(())
}

/// Evaluates a matrix expression, moving the random numbers on.
pub fn value_of(ctx: &mut Ctx, text: &str) -> Result<Mat, String> {
    ctx.step()?;
    let rng = RefCell::new(ctx.s.rng.clone());
    let m = evaluate(ctx.s, &rng, text)?;
    ctx.s.rng = rng.into_inner();
    Ok(m)
}

/// The two names of `matrix symeigen X v = A` and the like, and the matrix after the `=`.
fn targets(ctx: &mut Ctx, rest: &str, usage: &str) -> Result<(Vec<String>, Mat), String> {
    let (names, source) = rest.split_once('=').ok_or(usage)?;
    let names: Vec<String> = names.split_whitespace().map(String::from).collect();
    if names.len() != usage.split('=').next().unwrap_or("").split_whitespace().count() - 2 {
        return Err(usage.into());
    }
    Ok((names, value_of(ctx, source)?))
}

const SUBCOMMANDS: [(&str, usize); 18] = [
    ("define", 3),
    ("input", 3),
    ("list", 1),
    ("dir", 3),
    ("drop", 4),
    ("rename", 3),
    ("rownames", 4),
    ("colnames", 4),
    ("accum", 3),
    ("vecaccum", 6),
    ("symeigen", 4),
    ("eigenvalues", 5),
    ("svd", 3),
    ("score", 5),
    ("post", 4),
    ("coleq", 5),
    ("roweq", 5),
    ("clear", 5),
];

pub fn matrix(ctx: &mut Ctx, text: &str) -> Result<(), String> {
    let text = text.trim();
    let end = text.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(text.len());
    let (word, rest) = (&text[..end], text[end..].trim_start());
    // `matrix list = (1,2)` would be a matrix named list
    let sub = if rest.starts_with(['=', '[']) { None } else { SUBCOMMANDS.iter().find(|(full, min)| script::matches_abbrev(word, full, *min)).map(|s| s.0) };
    let Some(sub) = sub else { return define(ctx, text) };
    match sub {
        "define" | "input" => define(ctx, rest),
        "list" => list(ctx, rest),
        "dir" => {
            let lines: Vec<String> = ctx.s.matrices.iter().map(|(n, m)| format!("{}[{},{}]", pad_left(n, 14), m.rows, m.cols)).collect();
            ctx.table =
                Some(ctx.s.matrices.iter().map(|(n, m)| vec![Value::text(n.clone()), number_value(m.rows as f64), number_value(m.cols as f64)]).collect());
            ctx.print(&lines.join("\n"));
            Ok(())
        }
        "clear" => {
            ctx.s.matrices.clear();
            Ok(())
        }
        "drop" => {
            for name in rest.split_whitespace() {
                if name == "_all" {
                    ctx.s.matrices.clear();
                } else if ctx.s.matrices.remove(name).is_none() {
                    return Err(format!("matrix {name} not found"));
                }
            }
            Ok(())
        }
        "rename" => {
            let words: Vec<&str> = rest.split_whitespace().collect();
            let [from, to] = words.as_slice() else { return Err("matrix rename oldname newname".into()) };
            let m = ctx.s.matrices.remove(*from).ok_or_else(|| format!("matrix {from} not found"))?;
            assign(ctx, to, (*m).clone())
        }
        "rownames" | "colnames" | "roweq" | "coleq" => names(ctx, sub, rest),
        "accum" | "vecaccum" => accumulate(ctx, sub, rest),
        "symeigen" => {
            let (names, m) = targets(ctx, rest, "matrix symeigen vectors values = matrix")?;
            m.square()?;
            let (values, vectors) = m.engine()?.eig_symmetric().map_err(|e| e.to_string())?;
            let columns: Vec<String> = (1..=m.rows).map(|k| format!("e{k}")).collect();
            let vectors = signed(Mat::of(&vectors)).named(m.row_names.clone(), columns.clone());
            assign(ctx, &names[0], vectors)?;
            assign(ctx, &names[1], Mat::from_rows(&[values]).named(vec!["r1".into()], columns))
        }
        "eigenvalues" => {
            let (names, m) = targets(ctx, rest, "matrix eigenvalues real imaginary = matrix")?;
            m.square()?;
            let values = m.engine()?.eigenvalues().map_err(|e| e.to_string())?;
            assign(ctx, &names[0], Mat::from_rows(&[values.iter().map(|v| v.0).collect()]))?;
            assign(ctx, &names[1], Mat::from_rows(&[values.iter().map(|v| v.1).collect()]))
        }
        "svd" => {
            let (names, m) = targets(ctx, rest, "matrix svd U w V = matrix")?;
            if m.rows < m.cols {
                return Err("matrix svd needs at least as many rows as columns".into());
            }
            let svd = m.engine()?.svd().map_err(|e| e.to_string())?;
            let columns = default_names('c', m.cols);
            assign(ctx, &names[0], Mat::of(&svd.u).part(0..m.rows, 0..m.cols).named(m.row_names.clone(), columns.clone()))?;
            assign(ctx, &names[1], Mat::from_rows(std::slice::from_ref(&svd.s)).named(vec!["r1".into()], columns.clone()))?;
            assign(ctx, &names[2], Mat::of(&svd.v).named(m.col_names.clone(), columns))
        }
        "score" => score(ctx, rest),
        _ => Err(format!("matrix {word} is not supported")),
    }
}

/// Eigenvectors with their largest part positive, so that a result does not depend on the method.
pub fn signed(mut m: Mat) -> Mat {
    for c in 0..m.cols {
        let largest = (0..m.rows).map(|r| m.at(r, c)).fold(0.0f64, |a, x| if x.abs() > a.abs() + 1e-9 { x } else { a });
        if largest < 0.0 {
            (0..m.rows).for_each(|r| m.v[r * m.cols + c] = -m.at(r, c));
        }
    }
    m
}

/// `A = expression` and `A[2,3] = number`.
fn define(ctx: &mut Ctx, text: &str) -> Result<(), String> {
    let (left, right) = text.split_once('=').ok_or("matrix name = expression")?;
    let m = value_of(ctx, right)?;
    let Some((name, inside)) = left.trim().split_once('[') else { return assign(ctx, left, m) };
    let name = name.trim();
    let inside = inside.trim_end().strip_suffix(']').ok_or("matrix name[row, column] = number")?;
    let mut old = (*ctx.s.matrices.get(name).cloned().ok_or_else(|| format!("matrix {name} not found"))?).clone();
    let parts = script::split_top(inside, ',');
    let [r, c] = parts.as_slice() else { return Err("a matrix needs two subscripts: A[row, column]".into()) };
    let mut index = |t: &str, names: &[String]| -> Result<usize, String> {
        let k = match ctx.evaluate(t)? {
            Val::Num(x) if x >= 1.0 && x < names.len() as f64 + 1.0 => Some(x as usize - 1),
            Val::Str(s) => Mat::position(names, &s),
            Val::Num(_) => None,
        };
        k.ok_or_else(|| format!("subscript {} is out of range", t.trim()))
    };
    let (r, c) = (index(r, &old.row_names)?, index(c, &old.col_names)?);
    if r + m.rows > old.rows || c + m.cols > old.cols {
        return Err("conformability error".into());
    }
    for i in 0..m.rows {
        for j in 0..m.cols {
            old.v[(r + i) * old.cols + c + j] = m.at(i, j);
        }
    }
    assign(ctx, name, old)
}

pub fn list(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let c = script::command("matrix list", rest)?;
    c.allow(&[("format", 4), ("title", 5), ("noheader", 3), ("nonames", 5), ("nohalf", 5), ("noblank", 3)])?;
    let name = c.body.trim();
    let m = find(ctx.s, name).ok_or_else(|| format!("matrix {name} not found"))?;
    if let Some(title) = c.option("title", 5) {
        ctx.print(&script::unquote(title));
    }
    let half = m.is_symmetric() && !c.has("nohalf", 5) && m.rows > 1;
    if !c.has("noheader", 3) {
        ctx.print(&format!("\n{}{name}[{},{}]", if half { "symmetric " } else { "" }, m.rows, m.cols));
    }
    let format = c.option("format", 4).map(str::to_string);
    print(ctx, &m, format.as_deref(), half, !c.has("nonames", 5));
    ctx.table = Some(m.to_table());
    Ok(())
}

/// Prints a matrix under its names, in blocks that fit the window.
pub fn print(ctx: &mut Ctx, m: &Mat, format: Option<&str>, half: bool, named: bool) {
    let shown = |x: f64| match format {
        Some(f) => format_number(x, f).trim().to_string(),
        None => general(x, 10),
    };
    let cells: Vec<Vec<String>> = (0..m.rows).map(|r| (0..m.cols).map(|c| if half && c > r { String::new() } else { shown(m.at(r, c)) }).collect()).collect();
    let split = |n: &str| n.split_once(':').map_or((String::new(), n.to_string()), |(a, b)| (format!("{a}:"), b.to_string()));
    let equations = m.col_names.iter().any(|n| n.contains(':'));
    let side = if named { m.row_names.iter().map(|n| crate::table::width(n)).max().unwrap_or(0) } else { 0 };
    let widths: Vec<usize> = (0..m.cols)
        .map(|c| {
            let (eq, name) = split(&m.col_names[c]);
            let title = if named { crate::table::width(&name).max(crate::table::width(&eq)) } else { 0 };
            cells.iter().map(|r| r[c].len()).max().unwrap_or(0).max(title) + 2
        })
        .collect();
    let mut from = 0;
    let mut out = String::new();
    while from < m.cols {
        let mut to = from;
        let mut width = side;
        while to < m.cols && (to == from || width + widths[to] <= 100) {
            width += widths[to];
            to += 1;
        }
        if named {
            if equations {
                out.push_str(&" ".repeat(side));
                (from..to).for_each(|c| out.push_str(&pad_left(&split(&m.col_names[c]).0, widths[c])));
                out.push('\n');
            }
            out.push_str(&" ".repeat(side));
            (from..to).for_each(|c| out.push_str(&pad_left(&split(&m.col_names[c]).1, widths[c])));
            out.push('\n');
        }
        for (r, row) in cells.iter().enumerate() {
            if named {
                out.push_str(&pad_right(&m.row_names[r], side));
            }
            (from..to).for_each(|c| out.push_str(&pad_left(&row[c], widths[c])));
            out.push('\n');
        }
        from = to;
        if from < m.cols {
            out.push('\n');
        }
    }
    ctx.print(&out);
}

/// `matrix rownames A = a b c`; the last name goes on for the rows that are left.
fn names(ctx: &mut Ctx, what: &str, rest: &str) -> Result<(), String> {
    let (name, list) = rest.split_once('=').ok_or_else(|| format!("matrix {what} name = names"))?;
    let name = name.trim();
    let mut m = (*ctx.s.matrices.get(name).cloned().ok_or_else(|| format!("matrix {name} not found"))?).clone();
    let list: Vec<String> = script::words(list).iter().map(|w| script::unquote(w)).collect();
    let last = list.last().cloned().ok_or("no names were given")?;
    let equation = what.ends_with("eq");
    let old = if what.starts_with("row") { &mut m.row_names } else { &mut m.col_names };
    for (i, n) in old.iter_mut().enumerate() {
        let given = list.get(i).unwrap_or(&last);
        *n = if equation { format!("{given}:{}", n.rsplit(':').next().unwrap_or("")) } else { given.clone() };
    }
    assign(ctx, name, m)
}

/// Columns of `vars` over the selected observations that miss none of them.
fn complete_columns(ctx: &mut Ctx, c: &Command, vars: &[usize]) -> Result<Vec<Vec<f64>>, String> {
    let rows = ctx.selection(c)?;
    let columns = vars.iter().map(|&v| ctx.s.data.vars[v].numbers()).collect::<Result<Vec<_>, _>>()?;
    let rows: Vec<usize> = rows.into_iter().filter(|&i| columns.iter().all(|x| !x[i].is_nan())).collect();
    if rows.is_empty() {
        return Err("no observations".into());
    }
    Ok(columns.iter().map(|x| rows.iter().map(|&i| x[i]).collect()).collect())
}

/// `matrix accum A = varlist` is `X'X`, `matrix vecaccum a = y varlist` is `y'X`.
fn accumulate(ctx: &mut Ctx, what: &str, rest: &str) -> Result<(), String> {
    let (name, rest) = rest.split_once('=').ok_or_else(|| format!("matrix {what} name = varlist"))?;
    let c = script::command("matrix accum", rest)?;
    c.allow(&[("noconstant", 3), ("deviations", 3), ("means", 1)])?;
    ctx.ensure_data()?;
    let vars = ctx.numeric_list(&c.body)?;
    let mut names: Vec<String> = vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect();
    let mut x = complete_columns(ctx, &c, &vars)?;
    let n = x[0].len();
    if !c.has("noconstant", 3) {
        x.push(vec![1.0; n]);
        names.push("_cons".into());
    }
    let means: Vec<f64> = x.iter().map(|x| x.iter().sum::<f64>() / n as f64).collect();
    if let Some(target) = c.option("means", 1) {
        let target = target.to_string();
        assign(ctx, &target, Mat::from_rows(std::slice::from_ref(&means)).named(vec!["r1".into()], names.clone()))?;
    }
    if c.has("deviations", 3) {
        for (x, m) in x.iter_mut().zip(&means).take(vars.len()) {
            x.iter_mut().for_each(|x| *x -= m);
        }
    }
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let m = if what == "accum" {
        Mat::from_rows(&x.iter().map(|a| x.iter().map(|b| dot(a, b)).collect()).collect::<Vec<_>>()).named(names.clone(), names)
    } else {
        let row = x[1..].iter().map(|b| dot(&x[0], b)).collect();
        Mat::from_rows(&[row]).named(vec![names.remove(0)], names)
    };
    ctx.clear_results();
    ctx.s.r.insert("N".into(), Val::Num(n as f64));
    ctx.print(&format!("(obs={n})"));
    assign(ctx, name, m)
}

/// `matrix score newvar = b`: the linear combination of the variables that name the columns.
fn score(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let (target, rest) = rest.split_once('=').ok_or("matrix score newvar = b")?;
    let c = script::command("matrix score", rest)?;
    c.allow(&[])?;
    let b = value_of(ctx, &c.body)?;
    let rows = ctx.selection(&c)?;
    let mut out = vec![f64::NAN; ctx.s.data.n];
    rows.iter().for_each(|&i| out[i] = 0.0);
    for (k, name) in b.col_names.iter().enumerate() {
        let name = name.rsplit(':').next().unwrap_or("");
        let column = match name {
            "_cons" => None,
            _ => Some(ctx.s.data.var(name)?.numbers()?),
        };
        for &i in &rows {
            out[i] += b.at(0, k) * column.map_or(1.0, |x| x[i]);
        }
    }
    valid_name(target.trim())?;
    ctx.s.data.add(Variable::new(target.trim(), Column::Num(out)))?;
    Ok(())
}

/// `mkmat varlist, matrix(X)`: variables become the columns of a matrix (or one matrix each).
pub fn mkmat(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("matrix", 3), ("nomissing", 5), ("rownames", 7)])?;
    let vars = ctx.numeric_list(&c.body)?;
    let mut rows = ctx.selection(c)?;
    if c.has("nomissing", 5) {
        rows.retain(|&i| vars.iter().all(|&v| !ctx.column(v).is_missing(i)));
    }
    check_size(rows.len(), vars.len())?;
    if rows.is_empty() {
        return Err("no observations".into());
    }
    let labels: Vec<String> = match c.option("rownames", 7) {
        Some(v) => {
            let v = ctx.s.data.index_of(v)?;
            rows.iter().map(|&i| ctx.s.data.display_raw(v, i).replace(' ', "_")).collect()
        }
        None => default_names('r', rows.len()),
    };
    let names: Vec<String> = vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect();
    let columns = vars.iter().map(|&v| ctx.s.data.vars[v].numbers().map(|x| rows.iter().map(|&i| x[i]).collect())).collect::<Result<Vec<Vec<f64>>, _>>()?;
    match c.option("matrix", 3) {
        Some(name) => {
            let v = (0..rows.len()).flat_map(|r| columns.iter().map(move |x| x[r])).collect();
            let name = name.to_string();
            assign(ctx, &name, Mat::new(rows.len(), vars.len(), v).named(labels, names))
        }
        None => {
            for (name, x) in names.iter().zip(columns) {
                assign(ctx, name, Mat::new(rows.len(), 1, x).named(labels.clone(), vec![name.clone()]))?;
            }
            Ok(())
        }
    }
}

/// `svmat A, names(col)`: the columns of a matrix become variables.
pub fn svmat(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("names", 1)])?;
    let words: Vec<&str> = c.body.split_whitespace().collect();
    let name = *words.last().ok_or("svmat matrix")?;
    let m = find(ctx.s, name).ok_or_else(|| format!("matrix {name} not found"))?;
    let stub = c.option("names", 1).unwrap_or(name).trim().to_string();
    let names: Vec<String> = (0..m.cols)
        .map(|k| match stub.as_str() {
            "col" => m.col_names[k].rsplit(':').next().unwrap_or("").to_string(),
            "eqcol" | "matcol" => {
                let column = m.col_names[k].replace(':', "");
                if stub == "matcol" {
                    format!("{name}{column}")
                } else {
                    column
                }
            }
            stub => format!("{}{}", stub.trim_end_matches('*').replace(['(', ')'], "_"), k + 1),
        })
        .enumerate()
        .map(|(k, n)| crate::dataset::clean_name(&n, k))
        .collect();
    if ctx.s.data.n < m.rows {
        ctx.s.data.extend(m.rows);
    }
    let n = ctx.s.data.n;
    for (k, name) in names.iter().enumerate() {
        let x = (0..n).map(|r| if r < m.rows { m.at(r, k) } else { f64::NAN }).collect();
        ctx.s.data.add(Variable::new(name, Column::Num(x)))?;
    }
    Ok(())
}
