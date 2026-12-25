//! Operators: element-wise arithmetic with implicit expansion, matrix algebra.

use crate::value::{check_size, MValue, Matrix};
use crate::{nd, strings, time};
use aegis_stem::linalg;
use num_complex::Complex64;

/// Element-wise combination of two arrays whose dimensions are equal or 1.
pub fn broadcast<F>(a: &Matrix, b: &Matrix, f: F) -> Result<(usize, usize), String>
where
    F: FnMut(usize, usize),
{
    broadcast_dims((a.rows, a.cols), (b.rows, b.cols), f)
}

/// The same for the sizes alone; `f` gets the positions of each pair of elements.
pub fn broadcast_dims<F>(a: (usize, usize), b: (usize, usize), mut f: F) -> Result<(usize, usize), String>
where
    F: FnMut(usize, usize),
{
    let dim = |x: usize, y: usize| -> Result<usize, String> {
        if x == y || y == 1 {
            Ok(x)
        } else if x == 1 {
            Ok(y)
        } else {
            Err(format!("array sizes do not match ({}x{} and {}x{})", a.0, a.1, b.0, b.1))
        }
    };
    let rows = dim(a.0, b.0)?;
    let cols = dim(a.1, b.1)?;
    check_size(rows, cols)?;
    for c in 0..cols {
        for r in 0..rows {
            let ia = if a.1 == 1 { 0 } else { c } * a.0 + if a.0 == 1 { 0 } else { r };
            let ib = if b.1 == 1 { 0 } else { c } * b.0 + if b.0 == 1 { 0 } else { r };
            f(ia, ib);
        }
    }
    Ok((rows, cols))
}

fn complex_pow(a: Complex64, b: Complex64) -> Complex64 {
    if a.im == 0.0 && b.im == 0.0 && (a.re >= 0.0 || b.re.fract() == 0.0) {
        return Complex64::new(a.re.powf(b.re), 0.0);
    }
    if a.re == 0.0 && a.im == 0.0 {
        return Complex64::new(if b.re > 0.0 { 0.0 } else { f64::INFINITY }, 0.0);
    }
    if b.im == 0.0 && b.re.fract() == 0.0 && b.re.abs() <= 64.0 {
        return a.powi(b.re as i32);
    }
    (b * a.ln()).exp()
}

fn divide(a: Complex64, b: Complex64) -> Complex64 {
    if a.im == 0.0 && b.im == 0.0 {
        Complex64::new(a.re / b.re, 0.0)
    } else {
        a / b
    }
}

fn product(a: Complex64, b: Complex64) -> Complex64 {
    if a.im == 0.0 && b.im == 0.0 {
        Complex64::new(a.re * b.re, 0.0)
    } else {
        a * b
    }
}

pub fn elementwise(op: &str, a: &Matrix, b: &Matrix) -> Result<Matrix, String> {
    let f: fn(Complex64, Complex64) -> Complex64 = match op {
        "+" => |x, y| x + y,
        "-" => |x, y| x - y,
        "*" | ".*" => product,
        "/" | "./" => divide,
        "\\" | ".\\" => |x, y| divide(y, x),
        "^" | ".^" => complex_pow,
        "==" => |x, y| flag(x == y),
        "~=" => |x, y| flag(x != y),
        "<" => |x, y| flag(x.re < y.re),
        "<=" => |x, y| flag(x.re <= y.re),
        ">" => |x, y| flag(x.re > y.re),
        ">=" => |x, y| flag(x.re >= y.re),
        "&" => |x, y| flag(x.re != 0.0 && y.re != 0.0),
        "|" => |x, y| flag(x.re != 0.0 || y.re != 0.0),
        other => return Err(format!("unsupported operator '{other}'")),
    };
    let logical = matches!(op, "==" | "~=" | "<" | "<=" | ">" | ">=" | "&" | "|");
    let mut out = Vec::with_capacity(a.len().max(b.len()));
    let (rows, cols) = broadcast(a, b, |i, j| out.push(f(a.z(i), b.z(j))))?;
    let m = Matrix::from_complex(rows, cols, out);
    Ok(if logical { m.into_logical() } else { m })
}

fn flag(b: bool) -> Complex64 {
    Complex64::new(f64::from(u8::from(b)), 0.0)
}

pub fn multiply(a: &Matrix, b: &Matrix) -> Result<Matrix, String> {
    if a.is_scalar() || b.is_scalar() {
        return elementwise(".*", a, b);
    }
    if a.cols != b.rows {
        return Err(format!("inner matrix dimensions must agree ({}x{} * {}x{}); use .* for element-wise", a.rows, a.cols, b.rows, b.cols));
    }
    check_size(a.rows, b.cols)?;
    if (a.rows as u128) * (a.cols as u128) * (b.cols as u128) > 2_000_000_000 {
        return Err("the matrix product is too large to compute here".into());
    }
    if a.im.is_none() && b.im.is_none() {
        let mut out = vec![0.0; a.rows * b.cols];
        for j in 0..b.cols {
            for k in 0..a.cols {
                let bv = b.re[j * b.rows + k];
                if bv == 0.0 {
                    continue;
                }
                for i in 0..a.rows {
                    out[j * a.rows + i] += a.re[k * a.rows + i] * bv;
                }
            }
        }
        return Ok(Matrix::new(a.rows, b.cols, out));
    }
    let mut out = vec![Complex64::new(0.0, 0.0); a.rows * b.cols];
    for j in 0..b.cols {
        for k in 0..a.cols {
            for i in 0..a.rows {
                out[j * a.rows + i] += a.z(k * a.rows + i) * b.z(j * b.rows + k);
            }
        }
    }
    Ok(Matrix::from_complex(a.rows, b.cols, out))
}

/// Gaussian elimination with partial pivoting: solves `A X = B` for square `A`.
/// Returns the solution (column-major) and the determinant of `A`.
pub fn gauss(a: &Matrix, b: &Matrix) -> Result<(Vec<Complex64>, Complex64), String> {
    let n = a.rows;
    let m = b.cols;
    let mut lu = a.complex_values();
    let mut x = b.complex_values();
    let scale = lu.iter().map(|z| z.norm()).fold(0.0f64, f64::max);
    let mut det = Complex64::new(1.0, 0.0);
    for k in 0..n {
        let pivot = (k..n).max_by(|&i, &j| lu[k * n + i].norm().total_cmp(&lu[k * n + j].norm())).unwrap_or(k);
        if lu[k * n + pivot].norm() <= scale * 1e-14 * n as f64 {
            return Err("the matrix is singular to working precision".into());
        }
        if pivot != k {
            for c in 0..n {
                lu.swap(c * n + k, c * n + pivot);
            }
            for c in 0..m {
                x.swap(c * n + k, c * n + pivot);
            }
            det = -det;
        }
        let p = lu[k * n + k];
        det *= p;
        for i in k + 1..n {
            let factor = lu[k * n + i] / p;
            if factor.norm() == 0.0 {
                continue;
            }
            for c in k..n {
                let v = lu[c * n + k];
                lu[c * n + i] -= factor * v;
            }
            for c in 0..m {
                let v = x[c * n + k];
                x[c * n + i] -= factor * v;
            }
        }
    }
    for c in 0..m {
        for i in (0..n).rev() {
            let mut s = x[c * n + i];
            for j in i + 1..n {
                s -= lu[j * n + i] * x[c * n + j];
            }
            x[c * n + i] = s / lu[i * n + i];
        }
    }
    Ok((x, det))
}

pub fn stem_matrix(m: &Matrix) -> Result<linalg::Matrix, String> {
    if m.is_complex() {
        return Err("complex matrices are not supported by this function".into());
    }
    if m.rows * m.cols > 1_000_000 || m.rows.min(m.cols) > 1500 {
        return Err("the matrix is too large for this decomposition (limit 1500 in the smaller dimension)".into());
    }
    linalg::Matrix::from_vec(m.rows, m.cols, m.to_row_major()).map_err(|e| e.to_string())
}

pub fn from_stem(m: &linalg::Matrix) -> Matrix {
    Matrix::from_row_major(m.rows, m.cols, &m.data)
}

/// `A \ B`: exact solve for square `A`, least squares otherwise.
pub fn left_divide(a: &Matrix, b: &Matrix) -> Result<Matrix, String> {
    if a.is_scalar() {
        return elementwise(".\\", a, b);
    }
    if a.rows != b.rows {
        return Err(format!("A\\B needs the same number of rows ({} and {})", a.rows, b.rows));
    }
    if a.rows == a.cols {
        if a.rows > 2000 {
            return Err("the system is too large (limit 2000 unknowns)".into());
        }
        let (x, _) = gauss(a, b)?;
        return Ok(Matrix::from_complex(a.cols, b.cols, x));
    }
    let matrix = stem_matrix(a)?;
    let qr = (a.rows > a.cols).then(|| matrix.qr());
    let mut out = Vec::with_capacity(a.cols * b.cols);
    if b.is_complex() {
        return Err("complex least squares is not supported".into());
    }
    for c in 0..b.cols {
        let column = &b.re[c * b.rows..(c + 1) * b.rows];
        let solved = match &qr {
            Some(qr) => qr.least_squares(column),
            None => matrix.solve(column),
        };
        out.extend(solved.map_err(|e| e.to_string())?);
    }
    Ok(Matrix::new(a.cols, b.cols, out))
}

/// `A / B` = `(B' \ A')'`.
pub fn right_divide(a: &Matrix, b: &Matrix) -> Result<Matrix, String> {
    if b.is_scalar() {
        return elementwise("./", a, b);
    }
    Ok(left_divide(&b.transpose(false), &a.transpose(false))?.transpose(false))
}

pub fn identity(n: usize) -> Result<Matrix, String> {
    let mut m = Matrix::filled(n, n, 0.0)?;
    for i in 0..n {
        m.re[i * n + i] = 1.0;
    }
    Ok(m)
}

pub fn matrix_power(a: &Matrix, p: &Matrix) -> Result<Matrix, String> {
    if a.is_scalar() && p.is_scalar() {
        return elementwise(".^", a, p);
    }
    if a.is_scalar() && p.rows == p.cols && a.im.is_none() && a.re[0] > 0.0 {
        // 2^A = expm(log(2) A)
        let scaled = elementwise(".*", p, &Matrix::scalar(a.re[0].ln()))?;
        return Ok(from_stem(&stem_matrix(&scaled)?.expm().map_err(|e| e.to_string())?));
    }
    if !p.is_scalar() || a.rows != a.cols {
        return Err("matrix power needs a square matrix and a scalar exponent; use .^ for element-wise".into());
    }
    let k = p.re[0];
    if k.fract() != 0.0 || k.abs() > 1e6 {
        return Err("only whole-number matrix powers are supported".into());
    }
    if a.rows > 500 {
        return Err("the matrix is too large for a matrix power (limit 500)".into());
    }
    let mut base = a.clone();
    if k < 0.0 {
        let (x, _) = gauss(a, &identity(a.rows)?)?;
        base = Matrix::from_complex(a.rows, a.rows, x);
    }
    let mut result = identity(a.rows)?;
    let mut e = k.abs() as u64;
    while e > 0 {
        if e & 1 == 1 {
            result = multiply(&result, &base)?;
        }
        e >>= 1;
        if e > 0 {
            base = multiply(&base, &base)?;
        }
    }
    Ok(result)
}

pub fn binary(op: &str, a: &MValue, b: &MValue) -> Result<MValue, String> {
    if matches!(a, MValue::Nd(_)) || matches!(b, MValue::Nd(_)) {
        return nd::binary(op, a, b);
    }
    let strings = matches!(a, MValue::Str(_)) || matches!(b, MValue::Str(_));
    // "until " + d joins texts; any other operator reads text beside a date as a date
    if (time::has_time(a) || time::has_time(b)) && !(strings && op == "+") {
        return time::binary(op, a, b);
    }
    if strings {
        return strings::binary(op, a, b);
    }
    let (x, y) = match (a, b) {
        (MValue::Num(x), MValue::Num(y)) => (x, y),
        _ => return Err(format!("operator '{op}' is not defined between {} and {}", a.class_name(), b.class_name())),
    };
    let m = match op {
        "*" => multiply(x, y)?,
        "/" => right_divide(x, y)?,
        "\\" => left_divide(x, y)?,
        "^" => matrix_power(x, y)?,
        _ => elementwise(op, x, y)?,
    };
    Ok(MValue::Num(m))
}
