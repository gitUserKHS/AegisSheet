//! Values of the matrix language: numeric / logical / char matrices (column-major, optionally
//! complex), cell arrays, structs and arrays of them, tables, maps, function handles, and arrays with
//! more than two dimensions.

use crate::ast::Expr;
use crate::map::MapHandle;
use crate::strings::StrArray;
use num_complex::Complex64;
use std::rc::Rc;

/// Largest number of elements one array may hold.
pub const MAX_ELEMENTS: usize = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Double,
    Logical,
    Char,
    /// serial day numbers, see `time`
    Datetime,
    /// days
    Duration,
    /// whole calendar months
    Months,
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
    /// a table: every field is a column, and all of them have the same number of rows
    pub table: bool,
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

    pub fn names(&self) -> Vec<String> {
        self.fields.iter().map(|f| f.0.clone()).collect()
    }

    /// The rows of a table; one line of text is one row.
    pub fn height(&self) -> usize {
        self.fields.first().map_or(0, |f| if f.1.is_char() { 1 } else { f.1.dims().0 })
    }
}

/// Structs side by side, all with the same fields. A single one is a `Struct`.
#[derive(Clone, Debug, Default)]
pub struct StructArray {
    pub rows: usize,
    pub cols: usize,
    pub keys: Vec<String>,
    /// column-major; the values of each struct in the order of `keys`
    pub data: Vec<Vec<MValue>>,
}

impl StructArray {
    /// Structs of any number, and `[]` as none of them.
    pub fn of(v: &MValue) -> Option<StructArray> {
        match v {
            MValue::Structs(a) => Some((**a).clone()),
            MValue::Struct(s) if !s.table => Some(StructArray::single((**s).clone())),
            MValue::Num(m) if m.is_empty() => Some(StructArray { rows: m.rows, cols: m.cols, ..StructArray::default() }),
            _ => None,
        }
    }

    pub fn single(s: StructValue) -> StructArray {
        let (keys, row): (Vec<String>, Vec<MValue>) = s.fields.into_iter().unzip();
        StructArray { rows: 1, cols: 1, keys, data: vec![row] }
    }

    pub fn into_value(mut self) -> MValue {
        if self.rows == 1 && self.cols == 1 {
            let row = self.data.pop().unwrap_or_default();
            return MValue::Struct(Box::new(StructValue { fields: self.keys.into_iter().zip(row).collect(), table: false }));
        }
        MValue::Structs(Box::new(self))
    }

    pub fn element(&self, i: usize) -> StructValue {
        StructValue { fields: self.keys.iter().cloned().zip(self.data[i].iter().cloned()).collect(), table: false }
    }

    pub fn column(&self, name: &str) -> Option<Vec<MValue>> {
        let k = self.keys.iter().position(|n| n == name)?;
        Some(self.data.iter().map(|row| row[k].clone()).collect())
    }

    /// Adds the fields that are not there yet, empty in every struct.
    pub fn widen<'n>(&mut self, names: impl IntoIterator<Item = &'n String>) {
        for n in names {
            if !self.keys.contains(n) {
                self.keys.push(n.clone());
                self.data.iter_mut().for_each(|row| row.push(MValue::empty()));
            }
        }
    }

    /// The same structs with their fields in the order of `keys`.
    pub fn aligned(mut self, keys: &[String]) -> Result<StructArray, String> {
        if self.keys == keys {
            return Ok(self);
        }
        let from: Option<Vec<usize>> = keys.iter().map(|k| self.keys.iter().position(|n| n == k)).collect();
        let from = from.filter(|f| f.len() == self.keys.len()).ok_or_else(|| {
            let list = |k: &[String]| k.join(", ");
            format!("the structs have different fields ({} and {})", list(keys), list(&self.keys))
        })?;
        self.data = self.data.into_iter().map(|row| from.iter().map(|&k| row[k].clone()).collect()).collect();
        self.keys = keys.to_vec();
        Ok(self)
    }
}

/// An array with more than two dimensions. The last one is never 1.
#[derive(Clone, Debug)]
pub struct NdArray {
    pub dims: Vec<usize>,
    /// the elements in the same order, with everything after the first dimension side by side
    pub flat: MValue,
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
    /// text in double quotes: an array of whole texts
    Str(StrArray),
    Cell(CellArray),
    Struct(Box<StructValue>),
    Structs(Box<StructArray>),
    Func(Func),
    /// `containers.Map`: every copy is the same map
    Map(MapHandle),
    /// more than two dimensions
    Nd(Box<NdArray>),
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
                Class::Datetime => "datetime",
                Class::Duration => "duration",
                Class::Months => "calendarDuration",
            },
            MValue::Str(_) => "string",
            MValue::Cell(_) => "cell",
            MValue::Struct(s) if s.table => "table",
            MValue::Struct(_) | MValue::Structs(_) => "struct",
            MValue::Map(_) => "containers.Map",
            MValue::Nd(a) => a.flat.class_name(),
            MValue::Func(_) => "function_handle",
        }
    }

    pub fn dims(&self) -> (usize, usize) {
        match self {
            MValue::Num(m) => (m.rows, m.cols),
            MValue::Str(s) => (s.rows, s.cols),
            MValue::Cell(c) => (c.rows, c.cols),
            MValue::Struct(s) if s.table => (s.height(), s.fields.len()),
            MValue::Struct(_) | MValue::Func(_) => (1, 1),
            MValue::Structs(a) => (a.rows, a.cols),
            MValue::Map(m) => (m.borrow().items.len(), 1),
            MValue::Nd(a) => a.flat.dims(),
        }
    }

    /// The whole size: two numbers, or more for an array with more dimensions.
    pub fn size(&self) -> Vec<usize> {
        match self {
            MValue::Nd(a) => a.dims.clone(),
            other => {
                let (r, c) = other.dims();
                vec![r, c]
            }
        }
    }

    /// `2x3` or `2x3x4`
    pub fn size_text(&self) -> String {
        self.size().iter().map(usize::to_string).collect::<Vec<_>>().join("x")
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
            other => Err(not_numeric(other)),
        }
    }

    pub fn into_num(self) -> Result<Matrix, String> {
        match self {
            MValue::Num(m) => Ok(m),
            other => Err(not_numeric(&other)),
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
            MValue::Str(s) if s.data.len() == 1 => Ok(s.data[0].clone()),
            MValue::Cell(c) if c.data.len() == 1 => c.data[0].to_text(),
            other => Err(format!("expected text, got a {}", other.class_name())),
        }
    }

    pub fn is_char(&self) -> bool {
        matches!(self, MValue::Num(m) if m.class == Class::Char)
    }

    /// One text, in single or in double quotes.
    pub fn is_text(&self) -> bool {
        self.is_char() || matches!(self, MValue::Str(s) if s.data.len() == 1)
    }
}

fn not_numeric(v: &MValue) -> String {
    match v {
        MValue::Nd(a) if matches!(a.flat, MValue::Num(_)) => {
            format!("this works on two dimensions, not on a {} array; take one page such as A(:,:,1)", v.size_text())
        }
        MValue::Structs(_) => format!("expected a numeric array, got a {} struct array", v.size_text()),
        other => format!("expected a numeric array, got a {}", other.class_name()),
    }
}
