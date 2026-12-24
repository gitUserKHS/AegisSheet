//! String arrays, the class of text in double quotes. Every element is one whole text, so
//! `"a" + "b"` is `"ab"`, `["a" "b"]` has two elements and `length("abc")` is 1, while text in
//! single quotes is an array of characters.

use crate::format::num2str;
use crate::ops::broadcast_dims;
use crate::value::{char_of, check_size, CellArray, Class, MValue, Matrix};

const MAX_BYTES: usize = 50_000_000;

#[derive(Clone, Debug, Default)]
pub struct StrArray {
    pub rows: usize,
    pub cols: usize,
    /// column-major
    pub data: Vec<String>,
}

impl StrArray {
    pub fn scalar(s: impl Into<String>) -> StrArray {
        StrArray { rows: 1, cols: 1, data: vec![s.into()] }
    }

    pub fn transpose(&self) -> StrArray {
        let mut data = Vec::with_capacity(self.data.len());
        for r in 0..self.rows {
            data.extend((0..self.cols).map(|c| self.data[c * self.rows + r].clone()));
        }
        StrArray { rows: self.cols, cols: self.rows, data }
    }
}

/// The lines of a char matrix.
fn lines(m: &Matrix) -> Vec<String> {
    if m.rows <= 1 {
        return vec![m.text()];
    }
    (0..m.rows).map(|r| (0..m.cols).map(|c| char_of(m.at(r, c))).collect()).collect()
}

/// What `string(v)` gives.
pub fn to_strings(v: &MValue) -> Result<StrArray, String> {
    match v {
        MValue::Str(s) => Ok(s.clone()),
        MValue::Num(m) if m.class == Class::Char => {
            let data = lines(m);
            Ok(StrArray { rows: data.len(), cols: 1, data })
        }
        MValue::Num(m) => {
            let one = |i: usize| match m.class {
                Class::Logical => if m.re[i] != 0.0 { "true" } else { "false" }.to_string(),
                Class::Datetime | Class::Duration | Class::Months => crate::time::text(m.class, m.re[i]),
                _ => match &m.im {
                    Some(im) if im[i] != 0.0 => format!("{}{}{}i", num2str(m.re[i]), if im[i] < 0.0 { "-" } else { "+" }, num2str(im[i].abs())),
                    _ => num2str(m.re[i]),
                },
            };
            Ok(StrArray { rows: m.rows, cols: m.cols, data: (0..m.len()).map(one).collect() })
        }
        MValue::Cell(c) => {
            let mut data = Vec::with_capacity(c.data.len());
            for x in &c.data {
                let mut one = to_strings(x)?;
                if one.data.len() != 1 {
                    return Err("only cells holding one text or number each can become strings".into());
                }
                data.append(&mut one.data);
            }
            Ok(StrArray { rows: c.rows, cols: c.cols, data })
        }
        other => Err(format!("a {} cannot be converted to a string", other.class_name())),
    }
}

/// Operators where at least one side is a string: `+` joins, comparisons compare whole texts.
pub fn binary(op: &str, a: &MValue, b: &MValue) -> Result<MValue, String> {
    use std::cmp::Ordering;
    let compare: Option<fn(Ordering) -> bool> = match op {
        "+" => None,
        "==" => Some(|o| o == Ordering::Equal),
        "~=" => Some(|o| o != Ordering::Equal),
        "<" => Some(|o| o == Ordering::Less),
        "<=" => Some(|o| o != Ordering::Greater),
        ">" => Some(|o| o == Ordering::Greater),
        ">=" => Some(|o| o != Ordering::Less),
        _ => return Err(format!("operator '{op}' is not defined for strings (str2double turns text into a number)")),
    };
    let (x, y) = (to_strings(a)?, to_strings(b)?);
    match compare {
        Some(test) => {
            let mut out = Vec::with_capacity(x.data.len().max(y.data.len()));
            let (rows, cols) = broadcast_dims((x.rows, x.cols), (y.rows, y.cols), |i, j| out.push(f64::from(u8::from(test(x.data[i].cmp(&y.data[j]))))))?;
            Ok(MValue::Num(Matrix::new(rows, cols, out).into_logical()))
        }
        None => {
            let mut data = Vec::with_capacity(x.data.len().max(y.data.len()));
            let mut bytes = 0usize;
            let (rows, cols) = broadcast_dims((x.rows, x.cols), (y.rows, y.cols), |i, j| {
                bytes += x.data[i].len() + y.data[j].len();
                data.push(if bytes > MAX_BYTES { String::new() } else { format!("{}{}", x.data[i], y.data[j]) });
            })?;
            if bytes > MAX_BYTES {
                return Err("the text is too long".into());
            }
            Ok(MValue::Str(StrArray { rows, cols, data }))
        }
    }
}

/// `["a" "b"]`, `["a"; "b"]`: anything beside a string becomes one, and `[]` disappears.
pub fn join(items: &[MValue], down: bool) -> Result<MValue, String> {
    let parts: Vec<StrArray> =
        items.iter().filter(|v| !matches!(v, MValue::Num(m) if m.is_empty() && m.class != Class::Char)).map(to_strings).collect::<Result<_, _>>()?;
    let parts: Vec<StrArray> = parts.into_iter().filter(|p| !p.data.is_empty()).collect();
    let Some(first) = parts.first() else { return Ok(MValue::Str(StrArray::default())) };
    let (rows, cols) = if down {
        if parts.iter().any(|p| p.cols != first.cols) {
            return Err("vertical concatenation needs the same number of columns".into());
        }
        (parts.iter().map(|p| p.rows).sum(), first.cols)
    } else {
        if parts.iter().any(|p| p.rows != first.rows) {
            return Err("horizontal concatenation needs the same number of rows".into());
        }
        (first.rows, parts.iter().map(|p| p.cols).sum())
    };
    check_size(rows, cols)?;
    let mut data = Vec::with_capacity(rows * cols);
    if down {
        for c in 0..cols {
            for p in &parts {
                data.extend_from_slice(&p.data[c * p.rows..(c + 1) * p.rows]);
            }
        }
    } else {
        parts.into_iter().for_each(|p| data.extend(p.data));
    }
    Ok(MValue::Str(StrArray { rows, cols, data }))
}

/// The strings laid out as `disp` shows them.
pub fn body(s: &StrArray, max_rows: usize, max_cols: usize) -> String {
    if s.data.len() == 1 {
        return format!("{}\n", s.data[0]);
    }
    let quoted = |r: usize, c: usize| format!("\"{}\"", s.data[c * s.rows + r]);
    let (rows, cols) = (s.rows.min(max_rows), s.cols.min(max_cols));
    let widths: Vec<usize> = (0..cols).map(|c| (0..rows).map(|r| quoted(r, c).chars().count()).max().unwrap_or(0)).collect();
    let mut out = String::new();
    for r in 0..rows {
        let mut line = String::new();
        for (c, w) in widths.iter().enumerate() {
            line.push_str(&format!("    {:<w$}", quoted(r, c), w = *w));
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    if rows < s.rows || cols < s.cols {
        out.push_str(&format!("   [{}x{} string]\n", s.rows, s.cols));
    }
    out
}

pub fn short(s: &StrArray) -> String {
    match s.data.len() {
        0 => format!("strings({}x{})", s.rows, s.cols),
        1 => format!("\"{}\"", s.data[0]),
        n if s.rows == 1 && n <= 8 => format!("[{}]", s.data.iter().map(|t| format!("\"{t}\"")).collect::<Vec<_>>().join(" ")),
        _ => format!("[{}x{} string]", s.rows, s.cols),
    }
}

// ---- strings and the built-in functions ----------------------------------------------------------

/// Functions that look at string arrays themselves. The others get a string as a char array and a
/// string array as a cell array of text, which MATLAB's text functions accept alike.
const RAW: &[&str] = &[
    "size",
    "numel",
    "length",
    "ndims",
    "rows",
    "columns",
    "height",
    "width",
    "isempty",
    "isscalar",
    "isvector",
    "isrow",
    "iscolumn",
    "ismatrix",
    "issquare",
    "class",
    "isa",
    "isnumeric",
    "isfloat",
    "ischar",
    "isstring",
    "islogical",
    "isbool",
    "iscell",
    "isstruct",
    "isreal",
    "iscellstr",
    "isdatetime",
    "isduration",
    "is_function_handle",
    "repmat",
    "reshape",
    "horzcat",
    "vertcat",
    "cat",
    "transpose",
    "ctranspose",
    "fliplr",
    "flipud",
    "flip",
    "circshift",
    "isequal",
    "isequaln",
    "struct",
    "setfield",
    "cellfun",
    "arrayfun",
    "feval",
    "deal",
    "num2cell",
    "string",
    "char",
    "cellstr",
    "double",
    "disp",
    "display",
    "strlength",
    "ismissing",
    "sprintf",
    "fprintf",
    "error",
    "warning",
    "assert",
    "MException",
    "strcat",
    "plus",
    "minus",
    "times",
    "rdivide",
    "ldivide",
    "power",
    "mtimes",
    "mrdivide",
    "mldivide",
    "mpower",
    "and",
    "or",
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
    "table",
];

/// Functions whose text results have the class of the text they were given.
const SAME_CLASS: &[&str] = &[
    "sprintf",
    "upper",
    "lower",
    "strtrim",
    "deblank",
    "strip",
    "strrep",
    "replace",
    "erase",
    "regexprep",
    "regexp",
    "regexpi",
    "strsplit",
    "split",
    "splitlines",
    "strjoin",
    "join",
    "extract",
    "extractBefore",
    "extractAfter",
    "extractBetween",
    "insertBefore",
    "insertAfter",
    "reverse",
    "pad",
    "unique",
    "sort",
    "union",
    "intersect",
    "setdiff",
    "setxor",
    "rmmissing",
];

pub fn takes_strings(name: &str) -> bool {
    RAW.contains(&name)
}

/// Whether argument `i` is a list of texts, also when there is only one (`sort("ba")` is `"ba"`).
pub fn wants_list(name: &str, i: usize) -> bool {
    match name {
        "sort" | "unique" | "strjoin" | "join" | "numunique" | "findgroups" => i == 0,
        "union" | "intersect" | "setdiff" | "setxor" | "ismember" => i < 2,
        _ => false,
    }
}

pub fn keeps_class(name: &str, args: &[MValue]) -> bool {
    let is_string = |v: &MValue| matches!(v, MValue::Str(_));
    let set = matches!(name, "union" | "intersect" | "setdiff" | "setxor");
    SAME_CLASS.contains(&name) && if set { args.iter().any(is_string) } else { args.first().is_some_and(is_string) }
}

/// A string or a string array as a cell array of text.
pub fn to_list(v: &MValue) -> MValue {
    match v {
        MValue::Str(s) => MValue::Cell(CellArray { rows: s.rows, cols: s.cols, data: s.data.iter().map(|t| MValue::string(t)).collect() }),
        other => other.clone(),
    }
}

/// A string as a char array, a string array as a cell array of text.
pub fn to_plain(v: &MValue) -> MValue {
    match v {
        MValue::Str(s) if s.data.len() == 1 => MValue::string(&s.data[0]),
        other => to_list(other),
    }
}

/// The reverse: char arrays and cell arrays of text as strings, also inside cells (`tokens`).
pub fn to_string_class(v: MValue) -> MValue {
    match v {
        MValue::Num(m) if m.class == Class::Char && m.rows <= 1 => MValue::Str(StrArray::scalar(m.text())),
        MValue::Cell(c) if c.data.iter().all(MValue::is_char) => {
            let data = c.data.iter().map(|x| x.to_text().unwrap_or_default()).collect();
            MValue::Str(StrArray { rows: c.rows, cols: c.cols, data })
        }
        MValue::Cell(c) => MValue::Cell(CellArray { rows: c.rows, cols: c.cols, data: c.data.into_iter().map(to_string_class).collect() }),
        other => other,
    }
}

/// `strcat` with a string among its arguments keeps white space, unlike the char version.
pub fn strcat(args: &[MValue]) -> Result<MValue, String> {
    let mut out = args.first().cloned().unwrap_or_default();
    for a in args.iter().skip(1) {
        out = binary("+", &out, a)?;
    }
    to_strings(&out).map(MValue::Str)
}

/// `double("12.5")`: the number the text spells, NaN if it is not one.
pub fn to_numbers(s: &StrArray, parse: impl Fn(&str) -> f64) -> Matrix {
    Matrix::new(s.rows, s.cols, s.data.iter().map(|t| parse(t)).collect())
}
