//! Values of the matrix language: numeric / logical / char matrices (column-major, optionally
//! complex), cell arrays, scalar structs and function handles.

use crate::ast::Expr;
use num_complex::Complex64;
use std::rc::Rc;

/// Largest number of elements one array may hold.
pub const MAX_ELEMENTS: usize = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Double,
    Logical,
    Char,
}

#[derive(Clone, Debug)]
pub struct Matrix {
    pub rows: usize,
    pub cols: usize,
    /// column-major
    pub re: Vec<f64>,
    pub im: Option<Vec<f64>>,
    pub class: Class,
}

pub fn check_size(rows: usize, cols: usize) -> Result<usize, String> {
    rows.checked_mul(cols)
        .filter(|n| *n <= MAX_ELEMENTS && rows <= MAX_ELEMENTS && cols <= MAX_ELEMENTS)
        .ok_or_else(|| format!("array of {rows}x{cols} is too large (limit {MAX_ELEMENTS} elements)"))
}

impl Matrix {
    pub fn new(rows: usize, cols: usize, re: Vec<f64>) -> Matrix {
        debug_assert_eq!(rows * cols, re.len());
        Matrix { rows, cols, re, im: None, class: Class::Double }
    }

    pub fn scalar(v: f64) -> Matrix {
        Matrix::new(1, 1, vec![v])
    }

    pub fn boolean(v: bool) -> Matrix {
        Matrix::new(1, 1, vec![f64::from(u8::from(v))]).into_logical()
    }

    pub fn empty() -> Matrix {
        Matrix::new(0, 0, Vec::new())
    }

    pub fn row(v: Vec<f64>) -> Matrix {
        let n = v.len();
        Matrix::new(usize::from(n > 0), n, v)
    }

    pub fn column(v: Vec<f64>) -> Matrix {
        let n = v.len();
        Matrix::new(n, usize::from(n > 0), v)
    }

    pub fn string(s: &str) -> Matrix {
        let re: Vec<f64> = s.chars().map(|c| f64::from(u32::from(c))).collect();
        let n = re.len();
        Matrix { rows: usize::from(n > 0), cols: n, re, im: None, class: Class::Char }
    }

    pub fn filled(rows: usize, cols: usize, v: f64) -> Result<Matrix, String> {
        let n = check_size(rows, cols)?;
        Ok(Matrix::new(rows, cols, vec![v; n]))
    }

    pub fn into_logical(mut self) -> Matrix {
        self.class = Class::Logical;
        self
    }

    pub fn len(&self) -> usize {
        self.re.len()
    }

    pub fn is_empty(&self) -> bool {
        self.re.is_empty()
    }

    pub fn is_scalar(&self) -> bool {
        self.re.len() == 1
    }

    pub fn is_vector(&self) -> bool {
        (self.rows == 1 || self.cols == 1) && !self.re.is_empty()
    }

    pub fn is_complex(&self) -> bool {
        self.im.is_some()
    }

    #[inline]
    pub fn at(&self, r: usize, c: usize) -> f64 {
        self.re[c * self.rows + r]
    }

    #[inline]
    pub fn z(&self, i: usize) -> Complex64 {
        Complex64::new(self.re[i], self.im.as_ref().map_or(0.0, |v| v[i]))
    }

    /// A matrix from complex values; stays real when every imaginary part is zero.
    pub fn from_complex(rows: usize, cols: usize, v: Vec<Complex64>) -> Matrix {
        let real = v.iter().all(|z| z.im == 0.0);
        let re = v.iter().map(|z| z.re).collect();
        let im = (!real).then(|| v.iter().map(|z| z.im).collect());
        Matrix { rows, cols, re, im, class: Class::Double }
    }

    pub fn complex_values(&self) -> Vec<Complex64> {
        (0..self.len()).map(|i| self.z(i)).collect()
    }

    /// The text of a char matrix, rows joined with newlines.
    pub fn text(&self) -> String {
        if self.rows <= 1 {
            return self.re.iter().map(|c| char_of(*c)).collect();
        }
        (0..self.rows).map(|r| (0..self.cols).map(|c| char_of(self.at(r, c))).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    pub fn transpose(&self, conjugate: bool) -> Matrix {
        let swap = |v: &[f64]| {
            let mut out = vec![0.0; v.len()];
            for r in 0..self.rows {
                for c in 0..self.cols {
                    out[r * self.cols + c] = v[c * self.rows + r];
                }
            }
            out
        };
        let im = self.im.as_ref().map(|v| {
            let mut t = swap(v);
            if conjugate {
                t.iter_mut().for_each(|x| *x = -*x);
            }
            t
        });
        Matrix { rows: self.cols, cols: self.rows, re: swap(&self.re), im, class: self.class }
    }

    /// Real values in row-major order (for the linear algebra routines).
    pub fn to_row_major(&self) -> Vec<f64> {
        self.transpose(false).re
    }

    pub fn from_row_major(rows: usize, cols: usize, data: &[f64]) -> Matrix {
        let mut re = vec![0.0; rows * cols];
        for r in 0..rows {
            for c in 0..cols {
                re[c * rows + r] = data[r * cols + c];
            }
        }
        Matrix::new(rows, cols, re)
    }

    pub fn truthy(&self) -> bool {
        !self.re.is_empty() && self.re.iter().all(|v| *v != 0.0)
    }
}

pub fn char_of(code: f64) -> char {
    char::from_u32(code as u32).unwrap_or('\u{fffd}')
}

#[derive(Clone, Debug)]
pub struct CellArray {
    pub rows: usize,
    pub cols: usize,
    /// column-major
    pub data: Vec<MValue>,
}

impl CellArray {
    pub fn row(data: Vec<MValue>) -> CellArray {
        let n = data.len();
        CellArray { rows: usize::from(n > 0), cols: n, data }
    }
}

#[derive(Clone, Debug, Default)]
pub struct StructValue {
    pub fields: Vec<(String, MValue)>,
}

impl StructValue {
    pub fn get(&self, name: &str) -> Option<&MValue> {
        self.fields.iter().find(|f| f.0 == name).map(|f| &f.1)
    }

    pub fn set(&mut self, name: &str, v: MValue) {
        match self.fields.iter_mut().find(|f| f.0 == name) {
            Some(f) => f.1 = v,
            None => self.fields.push((name.to_string(), v)),
        }
    }
}

#[derive(Debug)]
pub struct Lambda {
    pub params: Vec<String>,
    pub body: Expr,
    pub captured: Vec<(String, MValue)>,
    pub source: String,
}

#[derive(Clone, Debug)]
pub enum Func {
    Named(String),
    Anonymous(Rc<Lambda>),
}

impl Func {
    pub fn describe(&self) -> String {
        match self {
            Func::Named(n) => format!("@{n}"),
            Func::Anonymous(l) => l.source.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum MValue {
    Num(Matrix),
    Cell(CellArray),
    Struct(Box<StructValue>),
    Func(Func),
}

impl Default for MValue {
    fn default() -> MValue {
        MValue::Num(Matrix::empty())
    }
}

impl From<Matrix> for MValue {
    fn from(m: Matrix) -> MValue {
        MValue::Num(m)
    }
}

impl MValue {
    pub fn scalar(v: f64) -> MValue {
        MValue::Num(Matrix::scalar(v))
    }

    pub fn boolean(v: bool) -> MValue {
        MValue::Num(Matrix::boolean(v))
    }

    pub fn string(s: &str) -> MValue {
        MValue::Num(Matrix::string(s))
    }

    pub fn empty() -> MValue {
        MValue::default()
    }

    pub fn class_name(&self) -> &'static str {
        match self {
            MValue::Num(m) => match m.class {
                Class::Double => "double",
                Class::Logical => "logical",
                Class::Char => "char",
            },
            MValue::Cell(_) => "cell",
            MValue::Struct(_) => "struct",
            MValue::Func(_) => "function_handle",
        }
    }

    pub fn dims(&self) -> (usize, usize) {
        match self {
            MValue::Num(m) => (m.rows, m.cols),
            MValue::Cell(c) => (c.rows, c.cols),
            MValue::Struct(_) | MValue::Func(_) => (1, 1),
        }
    }

    pub fn numel(&self) -> usize {
        let (r, c) = self.dims();
        r * c
    }

    pub fn is_empty(&self) -> bool {
        self.numel() == 0
    }

    pub fn num(&self) -> Result<&Matrix, String> {
        match self {
            MValue::Num(m) => Ok(m),
            other => Err(format!("expected a numeric array, got a {}", other.class_name())),
        }
    }

    pub fn into_num(self) -> Result<Matrix, String> {
        match self {
            MValue::Num(m) => Ok(m),
            other => Err(format!("expected a numeric array, got a {}", other.class_name())),
        }
    }

    pub fn to_scalar(&self) -> Result<f64, String> {
        let m = self.num()?;
        if m.len() != 1 {
            return Err(format!("expected a scalar, got a {}x{} array", m.rows, m.cols));
        }
        Ok(m.re[0])
    }

    /// A non-negative whole number used as a size or count.
    pub fn to_count(&self) -> Result<usize, String> {
        let v = self.to_scalar()?;
        if !(v.is_finite() && v.fract() == 0.0 && v <= MAX_ELEMENTS as f64) {
            return Err(format!("expected a whole number up to {MAX_ELEMENTS}, got {v}"));
        }
        Ok(v.max(0.0) as usize)
    }

    pub fn to_text(&self) -> Result<String, String> {
        match self {
            MValue::Num(m) if m.class == Class::Char || m.is_empty() => Ok(m.text()),
            MValue::Cell(c) if c.data.len() == 1 => c.data[0].to_text(),
            other => Err(format!("expected text, got a {}", other.class_name())),
        }
    }

    pub fn is_char(&self) -> bool {
        matches!(self, MValue::Num(m) if m.class == Class::Char)
    }
}
