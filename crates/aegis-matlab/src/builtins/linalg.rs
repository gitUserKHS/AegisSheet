//! Array manipulation, linear algebra, polynomials, interpolation, quadrature of data and FFT.

use super::{arg, like, matrix, one, reals, scalar, text_arg, Handled, Outputs};
use crate::index::{self, Index};
use crate::interp::{join, transpose, Interp};
use crate::ops::{self, from_stem, stem_matrix};
use crate::value::{check_size, MValue, Matrix, StructValue};
use num_complex::Complex64;
use rustfft::FftPlanner;

fn square(m: &Matrix) -> Result<usize, String> {
    if m.rows != m.cols {
        return Err(format!("a square matrix is needed, got {}x{}", m.rows, m.cols));
    }
    if m.rows > 1500 {
        return Err("the matrix is too large (limit 1500x1500)".into());
    }
    Ok(m.rows)
}

fn positions(pos: Vec<usize>) -> Index {
    let n = pos.len();
    Index::List { pos, rows: 1, cols: n, mask: false }
}

/// LU factorisation with partial pivoting: (L, U, row permutation, sign).
fn lu(a: &Matrix) -> (Vec<f64>, Vec<f64>, Vec<usize>, f64) {
    let (m, n) = (a.rows, a.cols);
    let k = m.min(n);
    let mut u = a.to_row_major();
    let mut l = vec![0.0; m * k];
    let mut perm: Vec<usize> = (0..m).collect();
    let mut sign = 1.0;
    for c in 0..k {
        let p = (c..m).max_by(|&i, &j| u[i * n + c].abs().total_cmp(&u[j * n + c].abs())).unwrap_or(c);
        if p != c {
            for j in 0..n {
                u.swap(c * n + j, p * n + j);
            }
            for j in 0..k {
                l.swap(c * k + j, p * k + j);
            }
            perm.swap(c, p);
            sign = -sign;
        }
        l[c * k + c] = 1.0;
        let pivot = u[c * n + c];
        if pivot == 0.0 {
            continue;
        }
        for r in c + 1..m {
            let f = u[r * n + c] / pivot;
            l[r * k + c] = f;
            for j in c..n {
                u[r * n + j] -= f * u[c * n + j];
            }
        }
    }
    (l, u[..k * n].to_vec(), perm, sign)
}

/// Householder QR, everything column-major: the first `keep` columns of `Q` and the first `keep`
/// rows of `R`. `keep` is the number of rows, or for the economy form the smaller dimension.
fn qr(a: &Matrix, keep: usize, with_q: bool) -> (Vec<f64>, Vec<f64>) {
    let (m, n) = (a.rows, a.cols);
    let mut r = a.re.clone();
    let reflect = |column: &mut [f64], v: &[f64], vv: f64, k: usize| {
        let d: f64 = column[k..].iter().zip(v).map(|(x, y)| x * y).sum();
        let f = 2.0 * d / vv;
        column[k..].iter_mut().zip(v).for_each(|(x, y)| *x -= f * y);
    };
    let mut reflections: Vec<(usize, Vec<f64>, f64)> = Vec::new();
    for k in 0..n.min(m.saturating_sub(1)) {
        let mut v = r[k * m + k..(k + 1) * m].to_vec();
        let norm = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        if norm == 0.0 {
            continue;
        }
        let alpha = if v[0] > 0.0 { -norm } else { norm };
        v[0] -= alpha;
        let vv: f64 = v.iter().map(|x| x * x).sum();
        if vv == 0.0 {
            continue;
        }
        for c in k..n {
            reflect(&mut r[c * m..(c + 1) * m], &v, vv, k);
        }
        r[k * m + k + 1..(k + 1) * m].fill(0.0);
        if with_q {
            reflections.push((k, v, vv));
        }
    }
    let mut q = Vec::new();
    if with_q {
        // the reflections applied to the unit vectors, last one first
        q = vec![0.0; m * keep];
        for (c, column) in q.chunks_exact_mut(m.max(1)).enumerate() {
            column[c] = 1.0;
            for (k, v, vv) in reflections.iter().rev() {
                reflect(column, v, *vv, *k);
            }
        }
    }
    let r = (0..n).flat_map(|c| r[c * m..c * m + keep].iter().copied()).collect();
    (q, r)
}

/// Extends orthonormal columns (each of length `m`) to a basis of all `m` dimensions.
fn complete_basis(mut columns: Vec<Vec<f64>>, m: usize) -> Vec<Vec<f64>> {
    let mut e = 0;
    while columns.len() < m && e < m {
        let mut v = vec![0.0; m];
        v[e] = 1.0;
        e += 1;
        for _ in 0..2 {
            for c in &columns {
                let d: f64 = c.iter().zip(&v).map(|(a, b)| a * b).sum();
                v.iter_mut().zip(c).for_each(|(x, y)| *x -= d * y);
            }
        }
        let norm = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        if norm > 1e-8 {
            v.iter_mut().for_each(|x| *x /= norm);
            columns.push(v);
        }
    }
    columns
}

fn eigen(a: &Matrix, nargout: usize) -> Outputs {
    let n = square(a)?;
    if a.is_complex() {
        return Err("eig of a complex matrix is not supported".into());
    }
    let s = stem_matrix(a)?;
    let diagonal = |values: &[Complex64]| {
        let mut d = vec![Complex64::new(0.0, 0.0); n * n];
        for (i, v) in values.iter().enumerate() {
            d[i * n + i] = *v;
        }
        Matrix::from_complex(n, n, d)
    };
    if s.is_symmetric(1e-12) {
        let (values, vectors) = s.eig_symmetric().map_err(|e| e.to_string())?;
        // ascending, as MATLAB returns them
        let ascending: Vec<f64> = values.iter().rev().copied().collect();
        if nargout <= 1 {
            return one(Matrix::column(ascending));
        }
        let v = from_stem(&vectors);
        let reversed = index::index_value(&v.into(), &[Index::All, positions((0..n).rev().collect())])?;
        let d = diagonal(&ascending.iter().map(|&x| Complex64::new(x, 0.0)).collect::<Vec<_>>());
        return Ok(vec![reversed, d.into()]);
    }
    let mut values: Vec<Complex64> = s.eigenvalues().map_err(|e| e.to_string())?.into_iter().map(|(re, im)| Complex64::new(re, im)).collect();
    values.sort_by(|a, b| a.re.total_cmp(&b.re).then(a.im.total_cmp(&b.im)));
    if nargout <= 1 {
        return one(Matrix::from_complex(n, usize::from(n > 0), values));
    }
    if n > 200 {
        return Err("eigenvectors of a non-symmetric matrix are limited to 200x200".into());
    }
    // inverse iteration, in complex arithmetic
    let scale = a.re.iter().fold(1.0f64, |m, x| m.max(x.abs()));
    let mut vectors = Vec::with_capacity(n * n);
    for &lambda in &values {
        let mut shifted = a.complex_values();
        let shift = lambda + Complex64::new(scale * 1e-10, 0.0);
        for i in 0..n {
            shifted[i * n + i] -= shift;
        }
        let m = Matrix {
            rows: n,
            cols: n,
            re: shifted.iter().map(|z| z.re).collect(),
            im: Some(shifted.iter().map(|z| z.im).collect()),
            class: crate::value::Class::Double,
        };
        let mut v: Vec<Complex64> = (0..n).map(|i| Complex64::new(1.0 + 0.1 * i as f64, 0.0)).collect();
        for _ in 0..4 {
            let rhs = Matrix {
                rows: n,
                cols: 1,
                re: v.iter().map(|z| z.re).collect(),
                im: Some(v.iter().map(|z| z.im).collect()),
                class: crate::value::Class::Double,
            };
            let Ok((x, _)) = ops::gauss(&m, &rhs) else { break };
            let norm = x.iter().map(|z| z.norm_sqr()).sum::<f64>().sqrt();
            if !(norm > 0.0 && norm.is_finite()) {
                break;
            }
            v = x.into_iter().map(|z| z / norm).collect();
        }
        let norm = v.iter().map(|z| z.norm_sqr()).sum::<f64>().sqrt();
        let big = v.iter().copied().fold(Complex64::new(0.0, 0.0), |a, z| if z.norm() > a.norm() + 1e-12 { z } else { a });
        // make the largest component real and positive
        let phase = if big.norm() > 0.0 { big.conj() / big.norm() } else { Complex64::new(1.0, 0.0) };
        vectors.extend(v.into_iter().map(|z| {
            let w = z * phase / norm;
            if lambda.im == 0.0 {
                Complex64::new(w.re, 0.0)
            } else {
                w
            }
        }));
    }
    Ok(vec![Matrix::from_complex(n, n, vectors).into(), diagonal(&values).into()])
}

fn svd(args: &[MValue], nargout: usize) -> Outputs {
    let a = matrix(args, 0)?;
    let d = stem_matrix(a)?.svd().map_err(|e| e.to_string())?;
    if nargout <= 1 {
        return one(Matrix::column(d.s));
    }
    let (m, n) = (a.rows, a.cols);
    let k = d.s.len();
    let economy = args.len() > 1;
    let columns = |mat: &aegis_stem::linalg::Matrix, size: usize| -> Vec<Vec<f64>> {
        let thin: Vec<Vec<f64>> = (0..k).map(|c| mat.col(c)).collect();
        if economy {
            thin
        } else {
            // rank-deficient columns come back as zeros: rebuild them too
            complete_basis(thin.into_iter().filter(|c| c.iter().map(|x| x * x).sum::<f64>() > 0.5).collect(), size)
        }
    };
    let u = columns(&d.u, m);
    let v = columns(&d.v, n);
    let (sr, sc) = if economy { (k, k) } else { (m, n) };
    let mut s = vec![0.0; sr * sc];
    for i in 0..k {
        s[i * sr + i] = d.s[i];
    }
    let flat = |c: Vec<Vec<f64>>, rows: usize| {
        let cols = c.len();
        Matrix::new(rows, cols, c.into_iter().flatten().collect())
    };
    Ok(vec![flat(u, m).into(), Matrix::new(sr, sc, s).into(), flat(v, n).into()])
}

fn norm(args: &[MValue]) -> Outputs {
    let a = matrix(args, 0)?;
    let p = match args.get(1) {
        Some(v) if v.is_char() => match v.to_text()?.to_ascii_lowercase().as_str() {
            "fro" => None,
            "inf" => Some(f64::INFINITY),
            other => return Err(format!("unknown norm '{other}'")),
        },
        Some(v) => Some(v.to_scalar()?),
        None => Some(2.0),
    };
    let magnitude: Vec<f64> = (0..a.len()).map(|i| a.z(i).norm()).collect();
    let frobenius = || magnitude.iter().map(|x| x * x).sum::<f64>().sqrt();
    let value = if a.rows == 1 || a.cols == 1 || a.is_empty() {
        match p {
            None => frobenius(),
            Some(2.0) => frobenius(),
            Some(p) if p == f64::INFINITY => magnitude.iter().fold(0.0f64, |m, &x| m.max(x)),
            Some(p) if p == f64::NEG_INFINITY => magnitude.iter().fold(f64::INFINITY, |m, &x| m.min(x)),
            Some(p) => magnitude.iter().map(|x| x.powf(p)).sum::<f64>().powf(1.0 / p),
        }
    } else {
        match p {
            None => frobenius(),
            Some(1.0) => (0..a.cols).map(|c| magnitude[c * a.rows..(c + 1) * a.rows].iter().sum()).fold(0.0, f64::max),
            Some(p) if p == f64::INFINITY => (0..a.rows).map(|r| (0..a.cols).map(|c| magnitude[c * a.rows + r]).sum()).fold(0.0, f64::max),
            Some(2.0) => stem_matrix(a)?.svd().map_err(|e| e.to_string())?.s.first().copied().unwrap_or(0.0),
            Some(p) => return Err(format!("the {p}-norm of a matrix is not supported")),
        }
    };
    one(Matrix::scalar(value))
}

fn roots(coefficients: &[f64]) -> Result<Matrix, String> {
    let first = coefficients.iter().position(|&c| c != 0.0);
    let Some(first) = first else { return Ok(Matrix::empty()) };
    let last = coefficients.iter().rposition(|&c| c != 0.0).unwrap_or(first);
    let zeros = coefficients.len() - 1 - last;
    let c = &coefficients[first..=last];
    let n = c.len() - 1;
    if n > 300 {
        return Err("roots is limited to degree 300".into());
    }
    let mut values: Vec<Complex64> = Vec::new();
    if n > 0 {
        let mut companion = aegis_stem::linalg::Matrix::zeros(n, n);
        for j in 0..n {
            companion[(0, j)] = -c[j + 1] / c[0];
        }
        for i in 1..n {
            companion[(i, i - 1)] = 1.0;
        }
        values = companion.eigenvalues().map_err(|e| e.to_string())?.into_iter().map(|(re, im)| Complex64::new(re, im)).collect();
    }
    values.extend(std::iter::repeat_n(Complex64::new(0.0, 0.0), zeros));
    let len = values.len();
    Ok(Matrix::from_complex(len, usize::from(len > 0), values))
}

pub fn polyval(p: &[f64], x: Complex64) -> Complex64 {
    p.iter().fold(Complex64::new(0.0, 0.0), |acc, &c| acc * x + c)
}

fn convolve(a: &[f64], b: &[f64]) -> Result<Vec<f64>, String> {
    if a.is_empty() || b.is_empty() {
        return Ok(Vec::new());
    }
    if (a.len() as u64) * (b.len() as u64) > 100_000_000 {
        return Err("conv: the inputs are too long".into());
    }
    let mut out = vec![0.0; a.len() + b.len() - 1];
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            out[i + j] += x * y;
        }
    }
    Ok(out)
}

/// Second derivatives of the not-a-knot cubic spline through (x, y).
fn spline_moments(x: &[f64], y: &[f64]) -> Vec<f64> {
    let n = x.len();
    if n < 3 {
        return vec![0.0; n];
    }
    let h: Vec<f64> = x.windows(2).map(|w| w[1] - w[0]).collect();
    let d: Vec<f64> = (0..n - 1).map(|i| (y[i + 1] - y[i]) / h[i]).collect();
    if n == 3 {
        let m = 2.0 * (d[1] - d[0]) / (h[0] + h[1]);
        return vec![m; 3];
    }
    let k = n - 2;
    let mut lower = vec![0.0; k];
    let mut diag = vec![0.0; k];
    let mut upper = vec![0.0; k];
    let mut rhs = vec![0.0; k];
    for i in 0..k {
        lower[i] = h[i];
        diag[i] = 2.0 * (h[i] + h[i + 1]);
        upper[i] = h[i + 1];
        rhs[i] = 6.0 * (d[i + 1] - d[i]);
    }
    diag[0] = (h[0] + h[1]) * (h[0] / h[1] + 2.0);
    upper[0] = h[1] - h[0] * h[0] / h[1];
    let (a, b) = (h[n - 3], h[n - 2]);
    diag[k - 1] = (a + b) * (b / a + 2.0);
    lower[k - 1] = a - b * b / a;
    for i in 1..k {
        let f = lower[i] / diag[i - 1];
        diag[i] -= f * upper[i - 1];
        rhs[i] -= f * rhs[i - 1];
    }
    let mut m = vec![0.0; n];
    m[k] = rhs[k - 1] / diag[k - 1];
    for i in (0..k - 1).rev() {
        m[i + 1] = (rhs[i] - upper[i] * m[i + 2]) / diag[i];
    }
    m[0] = ((h[0] + h[1]) * m[1] - h[0] * m[2]) / h[1];
    m[n - 1] = ((a + b) * m[n - 2] - b * m[n - 3]) / a;
    m
}

fn interpolate(x: &[f64], y: &[f64], at: &Matrix, method: &str, extrapolate: Option<f64>) -> Result<Matrix, String> {
    let n = x.len();
    if n < 2 || y.len() != n {
        return Err("interpolation needs at least two points and matching x and y".into());
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&i, &j| x[i].total_cmp(&x[j]));
    let sx: Vec<f64> = order.iter().map(|&i| x[i]).collect();
    let sy: Vec<f64> = order.iter().map(|&i| y[i]).collect();
    if sx.windows(2).any(|w| w[1] <= w[0]) {
        return Err("the x values must be distinct".into());
    }
    let moments = match method {
        "spline" => spline_moments(&sx, &sy),
        "pchip" => super::more::pchip_slopes(&sx, &sy),
        _ => Vec::new(),
    };
    let out = at
        .re
        .iter()
        .map(|&v| {
            let outside = v < sx[0] || v > sx[n - 1];
            if v.is_nan() {
                return f64::NAN;
            }
            if outside && !(matches!(method, "spline" | "pchip") && extrapolate.is_none_or(f64::is_nan)) {
                if let Some(fill) = extrapolate {
                    return fill;
                }
            }
            let i = sx.partition_point(|&p| p <= v).clamp(1, n - 1) - 1;
            let h = sx[i + 1] - sx[i];
            let t = (v - sx[i]) / h;
            match method {
                "nearest" => sy[if t < 0.5 { i } else { i + 1 }],
                "previous" => sy[if v >= sx[i + 1] { i + 1 } else { i }],
                "next" => sy[if v <= sx[i] { i } else { i + 1 }],
                "pchip" => {
                    let (a, b) = (1.0 - t, t);
                    (1.0 + 2.0 * t) * a * a * sy[i] + b * b * (3.0 - 2.0 * t) * sy[i + 1] + h * (t * a * a * moments[i] - b * b * a * moments[i + 1])
                }
                "spline" if n == 2 => sy[i] + t * (sy[i + 1] - sy[i]),
                "spline" => {
                    let (a, b) = (sx[i + 1] - v, v - sx[i]);
                    moments[i] * a * a * a / (6.0 * h)
                        + moments[i + 1] * b * b * b / (6.0 * h)
                        + (sy[i] / h - moments[i] * h / 6.0) * a
                        + (sy[i + 1] / h - moments[i + 1] * h / 6.0) * b
                }
                _ => sy[i] + t * (sy[i + 1] - sy[i]),
            }
        })
        .collect();
    Ok(like(at, out))
}

fn transform(args: &[MValue], inverse: bool) -> Outputs {
    let m = matrix(args, 0)?;
    let along_row = m.rows == 1;
    let (length, count) = if along_row { (m.cols, 1) } else { (m.rows, m.cols) };
    let n = if args.len() > 1 && !args[1].is_empty() && !args[1].is_char() { arg(args, 1)?.to_count()? } else { length };
    check_size(n, count)?;
    if n == 0 {
        return one(Matrix::empty());
    }
    let mut planner = FftPlanner::<f64>::new();
    let fft = if inverse { planner.plan_fft_inverse(n) } else { planner.plan_fft_forward(n) };
    let mut out = Vec::with_capacity(n * count);
    for c in 0..count {
        let mut buffer: Vec<Complex64> = (0..n).map(|k| if k < length { m.z(c * length + k) } else { Complex64::new(0.0, 0.0) }).collect();
        fft.process(&mut buffer);
        if inverse {
            let peak = buffer.iter().fold(0.0f64, |a, z| a.max(z.norm()));
            for z in &mut buffer {
                *z /= n as f64;
                // rounding noise would make a real signal look complex
                if z.im.abs() <= peak / n as f64 * 1e-13 {
                    z.im = 0.0;
                }
            }
        }
        out.extend(buffer);
    }
    let (rows, cols) = if along_row { (1, n) } else { (n, count) };
    one(Matrix::from_complex(rows, cols, out))
}

fn trapezoid(args: &[MValue], cumulative: bool) -> Outputs {
    let (x, y) = if args.len() > 1 { (Some(reals(args, 0)?), matrix(args, 1)?) } else { (None, matrix(args, 0)?) };
    let along_row = y.rows == 1;
    let (length, count) = if along_row { (y.cols, 1) } else { (y.rows, y.cols) };
    if let Some(x) = &x {
        if x.len() != length && x.len() != 1 {
            return Err("trapz: x and y differ in length".into());
        }
    }
    let step = |k: usize| match &x {
        Some(x) if x.len() == 1 => x[0],
        Some(x) => x[k] - x[k - 1],
        None => 1.0,
    };
    let mut out = Vec::new();
    for c in 0..count {
        let mut total = 0.0;
        if cumulative && length > 0 {
            out.push(0.0);
        }
        for k in 1..length {
            total += step(k) * (y.re[c * length + k] + y.re[c * length + k - 1]) / 2.0;
            if cumulative {
                out.push(total);
            }
        }
        if !cumulative {
            out.push(total);
        }
    }
    if cumulative {
        one(like(y, out))
    } else if along_row {
        one(Matrix::scalar(out.first().copied().unwrap_or(0.0)))
    } else {
        one(Matrix::new(1, count, out))
    }
}

/// The magic squares MATLAB gives (rows, columns and diagonals have one sum).
fn magic(n: usize) -> Result<Matrix, String> {
    if n > 2000 {
        return Err("magic is limited to 2000".into());
    }
    let mut m = Matrix::new(n, n, vec![0.0; n * n]);
    let odd = |n: usize, r: usize, c: usize| {
        let (i, j) = (r + 1, c + 1);
        let a = (i + j + (3 * n - 3) / 2 - n) % n;
        let b = (i + 2 * j + 2 * n - 2) % n;
        (n * a + b + 1) as f64
    };
    if n % 2 == 1 {
        for c in 0..n {
            for r in 0..n {
                m.re[c * n + r] = odd(n, r, c);
            }
        }
    } else if n.is_multiple_of(4) {
        for c in 0..n {
            for r in 0..n {
                let v = (r * n + c + 1) as f64;
                let keep = ((r + 1) % 4 / 2) == ((c + 1) % 4 / 2);
                m.re[c * n + r] = if keep { (n * n + 1) as f64 - v } else { v };
            }
        }
    } else if n > 2 {
        // four odd squares, then rows are exchanged between the halves
        let p = n / 2;
        for c in 0..p {
            for r in 0..p {
                let v = odd(p, r, c);
                let q = (p * p) as f64;
                m.re[c * n + r] = v;
                m.re[(c + p) * n + r + p] = v + q;
                m.re[(c + p) * n + r] = v + 2.0 * q;
                m.re[c * n + r + p] = v + 3.0 * q;
            }
        }
        let k = (n - 2) / 4;
        for r in 0..p {
            for c in (0..k).chain(n + 1 - k..n) {
                m.re.swap(c * n + r, c * n + r + p);
            }
        }
        for c in [0, k] {
            m.re.swap(c * n + k, c * n + k + p);
        }
    } else if n == 2 {
        m.re = vec![1.0, 4.0, 3.0, 2.0];
    }
    Ok(m)
}

pub fn call(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    Some(match name {
        // ---- array manipulation ----
        "horzcat" => join(args.to_vec(), false).map(|v| vec![v]),
        "vertcat" => join(args.to_vec(), true).map(|v| vec![v]),
        "transpose" | "ctranspose" => arg(args, 0).map(|v| vec![transpose(v.clone(), name == "ctranspose")]),
        "rot90" => (|| {
            let mut m = matrix(args, 0)?.clone();
            let times = if args.len() > 1 { (scalar(args, 1)? as i64).rem_euclid(4) } else { 1 };
            for _ in 0..times {
                let t = m.transpose(false);
                let rows = t.rows;
                m = index::index_value(&t.into(), &[positions((0..rows).rev().collect()), Index::All])?.into_num()?;
            }
            one(m)
        })(),
        "diag" => (|| {
            let m = matrix(args, 0)?;
            let k = if args.len() > 1 { scalar(args, 1)? as i64 } else { 0 };
            if m.rows == 1 || m.cols == 1 {
                let n = m.len() + k.unsigned_abs() as usize;
                check_size(n, n)?;
                let mut out = vec![Complex64::new(0.0, 0.0); n * n];
                for i in 0..m.len() {
                    let (r, c) = if k >= 0 { (i, i + k as usize) } else { (i + (-k) as usize, i) };
                    out[c * n + r] = m.z(i);
                }
                return one(Matrix::from_complex(n, n, out));
            }
            let mut out = Vec::new();
            for r in 0..m.rows {
                let c = r as i64 + k;
                if c >= 0 && (c as usize) < m.cols {
                    out.push(m.z(c as usize * m.rows + r));
                }
            }
            let n = out.len();
            one(Matrix::from_complex(n, usize::from(n > 0), out))
        })(),
        "triu" | "tril" => (|| {
            let m = matrix(args, 0)?;
            let k = if args.len() > 1 { scalar(args, 1)? as i64 } else { 0 };
            let mut out = m.complex_values();
            for c in 0..m.cols {
                for r in 0..m.rows {
                    let d = c as i64 - r as i64;
                    if (name == "triu" && d < k) || (name == "tril" && d > k) {
                        out[c * m.rows + r] = Complex64::new(0.0, 0.0);
                    }
                }
            }
            one(Matrix::from_complex(m.rows, m.cols, out))
        })(),
        "sub2ind" => (|| {
            let size = reals(args, 0)?;
            let r = matrix(args, 1)?;
            let c = reals(args, 2)?;
            if r.len() != c.len() || size.len() < 2 {
                return Err("sub2ind: subscripts differ in length".into());
            }
            let mut out = Vec::with_capacity(c.len());
            for (i, &cv) in c.iter().enumerate() {
                if r.re[i] < 1.0 || r.re[i] > size[0] || cv < 1.0 || cv > size[1] {
                    return Err("sub2ind: subscript out of range".into());
                }
                out.push((cv - 1.0) * size[0] + r.re[i]);
            }
            one(like(r, out))
        })(),
        "ind2sub" => (|| {
            let size = reals(args, 0)?;
            let m = matrix(args, 1)?;
            let rows = size.first().copied().unwrap_or(1.0).max(1.0);
            if nargout < 2 {
                return one(m.clone());
            }
            Ok(vec![
                like(m, m.re.iter().map(|&i| (i - 1.0) % rows + 1.0).collect()).into(),
                like(m, m.re.iter().map(|&i| ((i - 1.0) / rows).floor() + 1.0).collect()).into(),
            ])
        })(),

        // ---- products ----
        "kron" => (|| {
            let a = matrix(args, 0)?;
            let b = matrix(args, 1)?;
            let (r, c) = (a.rows * b.rows, a.cols * b.cols);
            check_size(r, c)?;
            let mut out = vec![Complex64::new(0.0, 0.0); r * c];
            for ac in 0..a.cols {
                for ar in 0..a.rows {
                    for bc in 0..b.cols {
                        for br in 0..b.rows {
                            out[(ac * b.cols + bc) * r + ar * b.rows + br] = a.z(ac * a.rows + ar) * b.z(bc * b.rows + br);
                        }
                    }
                }
            }
            one(Matrix::from_complex(r, c, out))
        })(),
        "dot" => (|| {
            let a = matrix(args, 0)?;
            let b = matrix(args, 1)?;
            if a.len() != b.len() {
                return Err("dot: vectors differ in length".into());
            }
            if a.rows > 1 && a.cols > 1 {
                // column by column
                if (a.rows, a.cols) != (b.rows, b.cols) {
                    return Err("dot: the matrices differ in size".into());
                }
                let sums = (0..a.cols).map(|c| (c * a.rows..(c + 1) * a.rows).map(|i| a.z(i).conj() * b.z(i)).sum()).collect();
                return one(Matrix::from_complex(1, a.cols, sums));
            }
            let sum: Complex64 = (0..a.len()).map(|i| a.z(i).conj() * b.z(i)).sum();
            one(Matrix::from_complex(1, 1, vec![sum]))
        })(),
        "cross" => (|| {
            let a = reals(args, 0)?;
            let b = reals(args, 1)?;
            if a.len() != 3 || b.len() != 3 {
                return Err("cross needs two vectors of length 3".into());
            }
            let v = vec![a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
            one(like(matrix(args, 0)?, v))
        })(),

        // ---- decompositions and solves ----
        "det" => (|| {
            let a = matrix(args, 0)?;
            let n = square(a)?;
            if a.is_complex() {
                return Err("det of a complex matrix is not supported".into());
            }
            let (_, u, _, sign) = lu(a);
            one(Matrix::scalar((0..n).fold(sign, |acc, i| acc * u[i * n + i])))
        })(),
        "inv" => (|| {
            let a = matrix(args, 0)?;
            let n = square(a)?;
            let (x, _) = ops::gauss(a, &ops::identity(n)?)?;
            one(Matrix::from_complex(n, n, x))
        })(),
        "pinv" => matrix(args, 0).and_then(|a| stem_matrix(a)?.pinv().map_err(|e| e.to_string())).and_then(|m| one(from_stem(&m))),
        "rank" => matrix(args, 0).and_then(|a| stem_matrix(a)?.rank().map_err(|e| e.to_string())).and_then(|r| one(Matrix::scalar(r as f64))),
        "cond" => matrix(args, 0).and_then(|a| stem_matrix(a)?.cond().map_err(|e| e.to_string())).and_then(|r| one(Matrix::scalar(r))),
        "expm" => matrix(args, 0).and_then(|a| stem_matrix(a)?.expm().map_err(|e| e.to_string())).and_then(|m| one(from_stem(&m))),
        "trace" => matrix(args, 0).and_then(|a| {
            let n = square(a)?;
            one(Matrix::from_complex(1, 1, vec![(0..n).map(|i| a.z(i * n + i)).sum()]))
        }),
        "norm" => norm(args),
        "chol" => matrix(args, 0).and_then(|a| {
            let l = stem_matrix(a)?.cholesky().map_err(|e| e.to_string())?;
            let lower = args.get(1).map(MValue::to_text).transpose()?.is_some_and(|t| t.eq_ignore_ascii_case("lower"));
            one(if lower { from_stem(&l) } else { from_stem(&l).transpose(false) })
        }),
        "lu" => (|| {
            let a = matrix(args, 0)?;
            if a.is_complex() || a.len() > 1_000_000 {
                return Err("lu needs a real matrix of moderate size".into());
            }
            let (l, u, perm, _) = lu(a);
            let k = a.rows.min(a.cols);
            let u = Matrix::from_row_major(k, a.cols, &u);
            if nargout >= 3 {
                let mut p = vec![0.0; a.rows * a.rows];
                for (i, &j) in perm.iter().enumerate() {
                    p[j * a.rows + i] = 1.0;
                }
                return Ok(vec![Matrix::from_row_major(a.rows, k, &l).into(), u.into(), Matrix::new(a.rows, a.rows, p).into()]);
            }
            // two outputs: fold the permutation into L so that A = L*U
            let mut unpermuted = vec![0.0; a.rows * k];
            for (i, &j) in perm.iter().enumerate() {
                unpermuted[j * k..(j + 1) * k].copy_from_slice(&l[i * k..(i + 1) * k]);
            }
            Ok(vec![Matrix::from_row_major(a.rows, k, &unpermuted).into(), u.into()])
        })(),
        "qr" => (|| {
            let a = matrix(args, 0)?;
            if a.is_complex() {
                return Err("qr needs a real matrix".into());
            }
            let economy = match args.get(1) {
                None => false,
                Some(v) if v.is_char() => match v.to_text()?.as_str() {
                    "econ" | "0" => true,
                    other => return Err(format!("qr: the option '{other}' is not supported")),
                },
                Some(v) if v.to_scalar() == Ok(0.0) => true,
                Some(_) => return Err("qr(A) and qr(A, 0) are supported".into()),
            };
            let keep = if economy { a.rows.min(a.cols) } else { a.rows };
            // the work and the size of Q; a tall matrix is no problem in the economy form
            if (a.rows * a.cols) as f64 * a.rows.min(a.cols) as f64 > 4e9 {
                return Err("the matrix is too large for qr".into());
            }
            if nargout > 1 && a.rows * keep > crate::value::MAX_ELEMENTS {
                return Err(format!("Q would be {}x{keep}; use [Q, R] = qr(A, 0)", a.rows));
            }
            let (q, r) = qr(a, keep, nargout > 1);
            let r = Matrix::new(keep, a.cols, r);
            if nargout <= 1 {
                return one(r);
            }
            Ok(vec![Matrix::new(a.rows, keep, q).into(), r.into()])
        })(),
        "eig" => matrix(args, 0).and_then(|a| eigen(a, nargout)),
        "svd" => svd(args, nargout),
        "magic" => arg(args, 0).and_then(MValue::to_count).and_then(magic).and_then(one),
        "null" => (|| {
            // right singular vectors whose singular value is zero
            let a = matrix(args, 0)?.clone();
            let (rows, cols) = (a.rows, a.cols);
            // extra zero rows give the full set of right vectors
            let a = if rows < cols {
                let mut re = vec![0.0; cols * cols];
                for c in 0..cols {
                    re[c * cols..c * cols + rows].copy_from_slice(&a.re[c * rows..(c + 1) * rows]);
                }
                Matrix::new(cols, cols, re)
            } else {
                a
            };
            let parts = svd(&[a.clone().into()], 3)?;
            let (s, v) = (parts[1].num()?.clone(), parts[2].num()?.clone());
            let sigma: Vec<f64> = (0..cols).map(|i| s.at(i, i)).collect();
            let tol = a.rows.max(cols) as f64 * sigma.iter().fold(0.0f64, |m, x| m.max(*x)) * f64::EPSILON;
            let keep: Vec<usize> = (0..cols).filter(|&i| sigma[i] <= tol).collect();
            let re: Vec<f64> = keep.iter().flat_map(|&c| v.re[c * cols..(c + 1) * cols].to_vec()).collect();
            one(Matrix::new(cols, keep.len(), re))
        })(),
        "linsolve" => matrix(args, 0).and_then(|a| ops::left_divide(a, matrix(args, 1)?).and_then(one)),
        "lscov" => matrix(args, 0).and_then(|a| ops::left_divide(a, matrix(args, 1)?).and_then(one)),

        // ---- polynomials ----
        "polyfit" => (|| {
            let x = reals(args, 0)?;
            let y = reals(args, 1)?;
            let degree = arg(args, 2)?.to_count()?;
            if x.len() != y.len() || x.is_empty() {
                return Err("polyfit: x and y must have the same length".into());
            }
            if degree >= x.len() || degree > 20 {
                return Err("polyfit: the degree must be below the number of points (and at most 20)".into());
            }
            let columns = degree + 1;
            // with three outputs the fit is made in (x - mean) / std
            let (mut centre, mut scale) = (0.0, 1.0);
            let mut x = x;
            if nargout > 2 {
                centre = x.iter().sum::<f64>() / x.len() as f64;
                scale = super::data::variance(&x, false).sqrt();
                x.iter_mut().for_each(|v| *v = (*v - centre) / scale);
            }
            let mut v = Vec::with_capacity(x.len() * columns);
            for p in (0..columns).rev() {
                v.extend(x.iter().map(|xi| xi.powi(p as i32)));
            }
            let a = Matrix::new(x.len(), columns, v);
            let c = ops::left_divide(&a, &Matrix::column(y.clone()))?;
            if nargout < 2 {
                return one(Matrix::row(c.re));
            }
            // what polyval needs to give the uncertainty of a prediction
            let (_, r) = qr(&a, columns, false);
            let residual: Vec<f64> = (0..x.len()).map(|i| y[i] - (0..columns).map(|k| a.re[k * x.len() + i] * c.re[k]).sum::<f64>()).collect();
            let sse: f64 = residual.iter().map(|e| e * e).sum();
            let mean_y = y.iter().sum::<f64>() / y.len() as f64;
            let sst: f64 = y.iter().map(|v| (v - mean_y) * (v - mean_y)).sum();
            let mut s = StructValue::default();
            s.set("R", Matrix::new(columns, columns, r).into());
            s.set("df", MValue::scalar((x.len() - columns) as f64));
            s.set("normr", MValue::scalar(sse.sqrt()));
            s.set("rsquared", MValue::scalar(1.0 - sse / sst));
            let mut out = vec![Matrix::row(c.re).into(), MValue::Struct(Box::new(s))];
            if nargout > 2 {
                out.push(Matrix::column(vec![centre, scale]).into());
            }
            Ok(out)
        })(),
        "polyval" => (|| {
            let p = reals(args, 0)?;
            let mut x = matrix(args, 1)?.clone();
            if let Some(mu) = args.get(3) {
                let mu = mu.num()?;
                if mu.len() != 2 {
                    return Err("polyval: mu must be the third output of polyfit".into());
                }
                x.re.iter_mut().for_each(|v| *v = (*v - mu.re[0]) / mu.re[1]);
            }
            let v = (0..x.len()).map(|i| polyval(&p, x.z(i))).collect();
            let y = Matrix::from_complex(x.rows, x.cols, v);
            if nargout < 2 {
                return one(y);
            }
            // the standard error of a prediction, from the second output of polyfit
            let Some(MValue::Struct(s)) = args.get(2) else { return Err("polyval: the second output of polyfit is needed for the error".into()) };
            let get = |n: &str| s.get(n).ok_or_else(|| format!("polyval: the structure has no field '{n}'"));
            let r = get("R")?.num()?;
            let (df, normr) = (get("df")?.to_scalar()?, get("normr")?.to_scalar()?);
            if r.rows != p.len() || r.cols != p.len() {
                return Err("polyval: the structure belongs to another polynomial".into());
            }
            let mut delta = Vec::with_capacity(x.len());
            for &v in &x.re {
                // E = V / R, row by row
                let row = Matrix::row((0..p.len()).rev().map(|k| v.powi(k as i32)).collect());
                let e = ops::right_divide(&row, r)?;
                delta.push(normr / df.sqrt() * (1.0 + e.re.iter().map(|x| x * x).sum::<f64>()).sqrt());
            }
            Ok(vec![y.into(), like(&x, delta).into()])
        })(),
        "roots" => reals(args, 0).and_then(|c| roots(&c)).and_then(one),
        "poly" => (|| {
            let r = matrix(args, 0)?;
            if r.len() > 300 {
                return Err("poly is limited to 300 roots".into());
            }
            let mut c = vec![Complex64::new(1.0, 0.0)];
            for i in 0..r.len() {
                let root = r.z(i);
                c.push(Complex64::new(0.0, 0.0));
                for k in (1..c.len()).rev() {
                    let prev = c[k - 1];
                    c[k] -= root * prev;
                }
            }
            // complex roots in conjugate pairs give real coefficients
            let scale = c.iter().fold(0.0f64, |a, z| a.max(z.norm()));
            c.iter_mut().for_each(|z| {
                if z.im.abs() <= scale * 1e-12 {
                    z.im = 0.0;
                }
            });
            let n = c.len();
            one(Matrix::from_complex(1, n, c))
        })(),
        "polyder" => reals(args, 0).and_then(|p| {
            let n = p.len();
            let d: Vec<f64> = p.iter().enumerate().take(n.saturating_sub(1)).map(|(i, c)| c * (n - 1 - i) as f64).collect();
            one(if d.is_empty() { Matrix::scalar(0.0) } else { Matrix::row(d) })
        }),
        "polyint" => (|| {
            let p = reals(args, 0)?;
            let k = if args.len() > 1 { scalar(args, 1)? } else { 0.0 };
            let n = p.len();
            let mut d: Vec<f64> = p.iter().enumerate().map(|(i, c)| c / (n - i) as f64).collect();
            d.push(k);
            one(Matrix::row(d))
        })(),
        "conv" => (|| {
            let a = reals(args, 0)?;
            let b = reals(args, 1)?;
            let full = convolve(&a, &b)?;
            if args.len() > 2 && text_arg(args, 2)?.eq_ignore_ascii_case("same") {
                let start = b.len() / 2;
                return one(like(matrix(args, 0)?, full.into_iter().skip(start).take(a.len()).collect()));
            }
            let column = matrix(args, 0)?.cols == 1 && a.len() > 1;
            let full: Vec<f64> = if args.len() > 2 && text_arg(args, 2)?.eq_ignore_ascii_case("valid") {
                // only where the two overlap completely
                full.into_iter().skip(b.len().saturating_sub(1)).take((a.len() + 1).saturating_sub(b.len())).collect()
            } else {
                full
            };
            one(if column { Matrix::column(full) } else { Matrix::row(full) })
        })(),
        "deconv" => (|| {
            let mut remainder = reals(args, 0)?;
            let d = reals(args, 1)?;
            if d.first().is_none_or(|&c| c == 0.0) {
                return Err("deconv: the divisor needs a non-zero leading coefficient".into());
            }
            if d.len() > remainder.len() {
                return Ok(vec![Matrix::scalar(0.0).into(), Matrix::row(remainder).into()]);
            }
            let mut q = vec![0.0; remainder.len() - d.len() + 1];
            for i in 0..q.len() {
                q[i] = remainder[i] / d[0];
                for (j, c) in d.iter().enumerate() {
                    remainder[i + j] -= q[i] * c;
                }
            }
            Ok(vec![Matrix::row(q).into(), Matrix::row(remainder).into()])
        })(),
        "filter" => (|| {
            let b = reals(args, 0)?;
            let a = reals(args, 1)?;
            let x = reals(args, 2)?;
            let a0 = a.first().copied().unwrap_or(0.0);
            if a0 == 0.0 {
                return Err("filter: a(1) must not be zero".into());
            }
            if (b.len() + a.len()) as u64 * x.len() as u64 > 100_000_000 {
                return Err("filter: the inputs are too long".into());
            }
            let mut y = vec![0.0; x.len()];
            for n in 0..x.len() {
                let mut v = 0.0;
                for (k, bk) in b.iter().enumerate().take(n + 1) {
                    v += bk * x[n - k];
                }
                for (k, ak) in a.iter().enumerate().take(n + 1).skip(1) {
                    v -= ak * y[n - k];
                }
                y[n] = v / a0;
            }
            one(like(matrix(args, 2)?, y))
        })(),

        // ---- interpolation and quadrature of data ----
        "interp1" => (|| {
            let x = reals(args, 0)?;
            let y = reals(args, 1)?;
            let at = matrix(args, 2)?;
            let mut method = "linear".to_string();
            let mut extrapolate = Some(f64::NAN);
            for a in args.iter().skip(3) {
                if a.is_char() {
                    match a.to_text()?.to_ascii_lowercase().as_str() {
                        "extrap" => extrapolate = None,
                        "cubic" => method = "pchip".into(),
                        m @ ("linear" | "nearest" | "previous" | "next" | "spline" | "pchip") => method = m.to_string(),
                        other => return Err(format!("interp1: method '{other}' is not supported")),
                    }
                } else {
                    extrapolate = Some(a.to_scalar()?);
                }
            }
            one(interpolate(&x, &y, at, &method, extrapolate)?)
        })(),
        "spline" | "pchip" => (|| {
            let x = reals(args, 0)?;
            let y = reals(args, 1)?;
            one(interpolate(&x, &y, matrix(args, 2)?, name, None)?)
        })(),
        "trapz" => trapezoid(args, false),
        "cumtrapz" => trapezoid(args, true),

        // ---- Fourier ----
        "fft" => transform(args, false),
        "ifft" => it.step().and_then(|()| transform(args, true)),
        "fftshift" => (|| {
            let v = arg(args, 0)?;
            let (r, c) = v.dims();
            let shift = |n: usize| (0..n).map(|i| (i + n.div_ceil(2)) % n.max(1)).collect::<Vec<_>>();
            index::index_value(v, &[positions(shift(r)), positions(shift(c))]).map(|v| vec![v])
        })(),
        _ => return None,
    })
}
