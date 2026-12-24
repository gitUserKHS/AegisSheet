//! Number formatting and the display of values in the command window.

use crate::value::{char_of, Class, MValue, Matrix, NdArray};
use crate::{nd, strings, tables, time};

const MAX_ROWS: usize = 100;
const MAX_COLS: usize = 20;
/// Pages of an array with more dimensions.
const MAX_PAGES: usize = 40;

/// Characters a text takes up in the command window (Korean and CJK take two).
pub fn width(s: &str) -> usize {
    let wide = |c: char| matches!(c, '\u{1100}'..='\u{115f}' | '\u{2e80}'..='\u{d7a3}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ff60}');
    s.chars().map(|c| if wide(c) { 2 } else { 1 }).sum()
}

/// C-style `%.*g`.
pub fn fmt_g(v: f64, precision: usize) -> String {
    if !v.is_finite() {
        return special(v).to_string();
    }
    if v == 0.0 {
        return "0".into();
    }
    let p = precision.clamp(1, 17);
    let sci = format!("{:.*e}", p - 1, v);
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if exp < -4 || exp >= p as i32 {
        let m = trim_zeros(mantissa);
        format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    } else {
        let decimals = (p as i32 - 1 - exp).max(0) as usize;
        trim_zeros(&format!("{v:.decimals$}")).to_string()
    }
}

/// `1.5000e-01`: the exponent has a sign and at least two digits.
fn exponent(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$e}");
    match s.split_once('e') {
        Some((m, e)) => {
            let (sign, digits) = e.strip_prefix('-').map_or(('+', e), |d| ('-', d));
            format!("{m}e{sign}{digits:0>2}")
        }
        None => s,
    }
}

fn trim_zeros(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

pub fn special(v: f64) -> &'static str {
    if v.is_nan() {
        "NaN"
    } else if v > 0.0 {
        "Inf"
    } else {
        "-Inf"
    }
}

/// `num2str` of one number: at least 5 significant digits, more for large values.
pub fn num2str(v: f64) -> String {
    if !v.is_finite() {
        return special(v).to_string();
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    let magnitude = v.abs().log10().floor() as i64;
    fmt_g(v, (magnitude + 5).max(5) as usize)
}

pub fn complex_str(re: f64, im: f64, f: &dyn Fn(f64) -> String) -> String {
    let sign = if im < 0.0 || (im == 0.0 && im.is_sign_negative()) { '-' } else { '+' };
    format!("{} {sign} {}i", f(re), f(im.abs()))
}

/// Formats every element of a numeric matrix with one common style.
fn cells_of(m: &Matrix, long: bool) -> Vec<String> {
    if time::is_time(m.class) {
        return m.re.iter().map(|&x| time::text(m.class, x)).collect();
    }
    let finite = |v: &&f64| v.is_finite();
    let parts = m.re.iter().chain(m.im.iter().flatten());
    let integers = parts.clone().filter(finite).all(|v| v.fract() == 0.0 && v.abs() < 1e10);
    let max = parts.clone().filter(finite).fold(0.0f64, |a, v| a.max(v.abs()));
    let min = parts.clone().filter(finite).filter(|v| **v != 0.0).fold(f64::INFINITY, |a, v| a.min(v.abs()));
    let decimals = if long { 15 } else { 4 };
    let scientific = !integers && (max >= 1e5 || min < 1e-4);
    let one = move |v: f64| -> String {
        if !v.is_finite() {
            special(v).to_string()
        } else if integers {
            format!("{v:.0}")
        } else if scientific {
            exponent(v, decimals)
        } else if v == 0.0 {
            "0".to_string()
        } else if long {
            // keep about 16 significant digits
            let whole = if v.abs() >= 1.0 { v.abs().log10().floor() as usize + 1 } else { 0 };
            format!("{v:.*}", 15usize.saturating_sub(whole.saturating_sub(1)))
        } else {
            format!("{v:.decimals$}")
        }
    };
    (0..m.len())
        .map(|i| match &m.im {
            Some(im) => complex_str(m.re[i], im[i], &one),
            None => one(m.re[i]),
        })
        .collect()
}

fn grid(m: &Matrix, long: bool) -> String {
    let rows = m.rows.min(MAX_ROWS);
    let cols = m.cols.min(MAX_COLS);
    let cells = cells_of(m, long);
    let width = (0..cols).flat_map(|c| (0..rows).map(move |r| (r, c))).map(|(r, c)| cells[c * m.rows + r].len()).max().unwrap_or(0);
    let mut out = String::new();
    for r in 0..rows {
        out.push_str("   ");
        for c in 0..cols {
            out.push_str(&format!("{:>w$}", cells[c * m.rows + r], w = width + 2));
        }
        if cols < m.cols {
            out.push_str("  ...");
        }
        out.push('\n');
    }
    if rows < m.rows {
        out.push_str("     ...\n");
    }
    if rows < m.rows || cols < m.cols {
        out.push_str(&format!("   [{}x{} {}]\n", m.rows, m.cols, MValue::Num(m.clone()).class_name()));
    }
    out
}

/// A one-line description for use inside cells and structs.
pub fn brief(v: &MValue, long: bool) -> String {
    match v {
        MValue::Num(m) if m.class == Class::Char && m.rows <= 1 => format!("'{}'", m.text()),
        MValue::Num(m) if m.is_empty() => "[]".into(),
        MValue::Num(m) if m.is_scalar() => cells_of(m, long)[0].clone(),
        MValue::Num(m) if m.rows == 1 && m.cols <= 8 => format!("[{}]", cells_of(m, long).join(" ")),
        MValue::Num(m) => format!("[{}x{} {}]", m.rows, m.cols, v.class_name()),
        MValue::Str(s) => strings::short(s),
        MValue::Cell(c) => format!("{{{}x{} cell}}", c.rows, c.cols),
        MValue::Struct(s) if s.table => format!("[{} table]", v.size_text()),
        MValue::Struct(_) | MValue::Structs(_) => format!("[{} struct]", v.size_text()),
        MValue::Nd(a) if matches!(a.flat, MValue::Cell(_)) => format!("{{{} cell}}", v.size_text()),
        MValue::Nd(_) => format!("[{} {}]", v.size_text(), v.class_name()),
        MValue::Map(m) => format!("[containers.Map with {} keys]", m.borrow().items.len()),
        MValue::Func(f) => f.describe(),
    }
}

/// The first `count` rows of a table column, one text each.
pub fn rows(v: &MValue, count: usize, long: bool) -> Vec<String> {
    match v {
        MValue::Num(m) if m.class == Class::Char => m.text().lines().take(count).map(String::from).collect(),
        MValue::Num(m) => {
            let cells = cells_of(m, long);
            (0..count).map(|r| (0..m.cols).map(|c| cells[c * m.rows + r].clone()).collect::<Vec<_>>().join("    ")).collect()
        }
        MValue::Str(s) => (0..count).map(|r| (0..s.cols).map(|c| format!("\"{}\"", s.data[c * s.rows + r])).collect::<Vec<_>>().join("    ")).collect(),
        MValue::Cell(a) => {
            (0..count).map(|r| (0..a.cols).map(|c| format!("{{{}}}", brief(&a.data[c * a.rows + r], long))).collect::<Vec<_>>().join("    ")).collect()
        }
        other => vec![brief(other, long); count],
    }
}

/// Every page of an array with more than two dimensions under its subscripts.
fn pages(name: &str, a: &NdArray, long: bool) -> String {
    let size = a.dims[0] * a.dims[1];
    let total: usize = a.dims[2..].iter().product();
    let mut out = String::new();
    for k in 0..total.min(MAX_PAGES) {
        let mut left = k;
        let at: Vec<String> = a.dims[2..]
            .iter()
            .map(|d| {
                let i = left % d + 1;
                left /= d;
                i.to_string()
            })
            .collect();
        let page = nd::gather(&a.flat, &(k * size..(k + 1) * size).collect::<Vec<_>>(), a.dims[..2].to_vec()).unwrap_or_default();
        out.push_str(&format!("{name}(:,:,{}) =\n{}", at.join(","), body(&page, long)));
    }
    if total > MAX_PAGES {
        out.push_str(&format!("... {} more pages\n", total - MAX_PAGES));
    }
    out
}

/// What `disp` prints.
pub fn body(v: &MValue, long: bool) -> String {
    match v {
        MValue::Num(m) if m.class == Class::Char => {
            let mut out = String::new();
            for r in 0..m.rows {
                out.extend((0..m.cols).map(|c| char_of(m.at(r, c))));
                out.push('\n');
            }
            out
        }
        MValue::Num(m) if m.is_empty() => String::new(),
        MValue::Num(m) => grid(m, long),
        MValue::Str(s) => strings::body(s, MAX_ROWS, MAX_COLS),
        MValue::Cell(c) => {
            let mut out = String::new();
            for r in 0..c.rows.min(MAX_ROWS) {
                out.push_str("   ");
                for col in 0..c.cols.min(MAX_COLS) {
                    out.push_str(&format!("  {{{}}}", brief(&c.data[col * c.rows + r], long)));
                }
                out.push('\n');
            }
            if c.rows > MAX_ROWS || c.cols > MAX_COLS {
                out.push_str(&format!("   [{}x{} cell]\n", c.rows, c.cols));
            }
            out
        }
        MValue::Struct(s) if s.table => tables::body(s, long, MAX_ROWS),
        MValue::Struct(s) => {
            let width = s.fields.iter().map(|f| f.0.chars().count()).max().unwrap_or(0);
            s.fields.iter().map(|f| format!("    {:>width$}: {}\n", f.0, brief(&f.1, long))).collect()
        }
        MValue::Structs(a) => {
            let fields: String = a.keys.iter().map(|k| format!("    {k}\n")).collect();
            format!("  {} struct array with fields:\n{fields}", v.size_text())
        }
        MValue::Map(m) => {
            let m = m.borrow();
            format!("  Map with properties:\n        Count: {}\n      KeyType: {}\n    ValueType: {}\n", m.items.len(), m.key_type, m.value_type)
        }
        MValue::Nd(a) => pages("", a, long),
        MValue::Func(f) => format!("    {}\n", f.describe()),
    }
}

/// What a statement without a semicolon prints.
pub fn show(name: &str, v: &MValue, long: bool) -> String {
    match v {
        MValue::Num(m) if m.is_empty() => {
            let empty = if m.class == Class::Char { "''" } else { "[]" };
            format!("{name} = {empty}({}x{})\n", m.rows, m.cols)
        }
        MValue::Num(m) if m.class == Class::Char && m.rows == 1 => format!("{name} = '{}'\n", m.text()),
        MValue::Num(m) if m.is_scalar() => format!("{name} = {}\n", cells_of(m, long)[0]),
        MValue::Str(s) if s.data.len() < 2 => format!("{name} = {}\n", strings::short(s)),
        MValue::Func(f) => format!("{name} = {}\n", f.describe()),
        MValue::Nd(a) if v.is_empty() => format!("{name} = []({})\n", a.dims.iter().map(usize::to_string).collect::<Vec<_>>().join("x")),
        MValue::Nd(a) => pages(name, a, long),
        _ => format!("{name} =\n{}", body(v, long)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matlab_style_numbers() {
        assert_eq!(num2str(std::f64::consts::PI), "3.1416");
        assert_eq!(num2str(314159.5), "314159.5");
        assert_eq!(num2str(0.000123456), "0.00012346");
        assert_eq!(num2str(-42.0), "-42");
        assert_eq!(fmt_g(1e20, 5), "1e+20");
        assert_eq!(fmt_g(0.1 + 0.2, 15), "0.3");
        assert_eq!(show("x", &MValue::scalar(0.00001234), false), "x = 1.2340e-05\n");
        assert_eq!(show("x", &MValue::scalar(1234567.5), false), "x = 1.2346e+06\n");
        assert_eq!(show("x", &MValue::scalar(2.5), false), "x = 2.5000\n");
        assert_eq!(show("v", &Matrix::row(vec![1.0, 2.0]).into(), false), "v =\n     1  2\n");
    }
}
