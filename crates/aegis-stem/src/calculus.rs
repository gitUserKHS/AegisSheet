//! Numerical calculus: derivatives (Richardson-extrapolated central differences), gradients,
//! Hessians, adaptive Gauss–Kronrod integration (including infinite ranges), Brent's root
//! finder and Newton's method for nonlinear systems.

use crate::linalg::{Lu, Matrix};

/// f'(x) by Ridders/Richardson extrapolation of central differences.
pub fn derivative<F: FnMut(f64) -> f64>(mut f: F, x: f64) -> f64 {
    let mut h = 0.1 * x.abs().max(1.0);
    const N: usize = 10;
    let mut a = [[0.0f64; N]; N];
    a[0][0] = (f(x + h) - f(x - h)) / (2.0 * h);
    let mut best = a[0][0];
    let mut err = f64::INFINITY;
    for i in 1..N {
        h /= 1.4;
        a[0][i] = (f(x + h) - f(x - h)) / (2.0 * h);
        let mut fac = 1.4f64 * 1.4;
        for j in 1..=i {
            a[j][i] = (a[j - 1][i] * fac - a[j - 1][i - 1]) / (fac - 1.0);
            fac *= 1.4 * 1.4;
            let e = (a[j][i] - a[j - 1][i]).abs().max((a[j][i] - a[j - 1][i - 1]).abs());
            if e <= err {
                err = e;
                best = a[j][i];
            }
        }
        if (a[i][i] - a[i - 1][i - 1]).abs() >= 2.0 * err {
            break;
        }
    }
    best
}

/// f''(x) by a central second difference with a scaled step.
pub fn second_derivative<F: FnMut(f64) -> f64>(mut f: F, x: f64) -> f64 {
    let h = 1e-4 * x.abs().max(1.0);
    (f(x + h) - 2.0 * f(x) + f(x - h)) / (h * h)
}

pub fn gradient<F: FnMut(&[f64]) -> f64>(mut f: F, x: &[f64]) -> Vec<f64> {
    let mut xp = x.to_vec();
    (0..x.len())
        .map(|i| {
            let h = 1e-6 * x[i].abs().max(1.0);
            xp[i] = x[i] + h;
            let fp = f(&xp);
            xp[i] = x[i] - h;
            let fm = f(&xp);
            xp[i] = x[i];
            (fp - fm) / (2.0 * h)
        })
        .collect()
}

pub fn hessian<F: FnMut(&[f64]) -> f64>(mut f: F, x: &[f64]) -> Matrix {
    let n = x.len();
    let mut h = Matrix::zeros(n, n);
    let mut xp = x.to_vec();
    let f0 = f(x);
    let step: Vec<f64> = x.iter().map(|v| 1e-4 * v.abs().max(1.0)).collect();
    for i in 0..n {
        for j in i..n {
            let v = if i == j {
                xp[i] = x[i] + step[i];
                let fp = f(&xp);
                xp[i] = x[i] - step[i];
                let fm = f(&xp);
                xp[i] = x[i];
                (fp - 2.0 * f0 + fm) / (step[i] * step[i])
            } else {
                let mut e = |di: f64, dj: f64| {
                    xp[i] = x[i] + di * step[i];
                    xp[j] = x[j] + dj * step[j];
                    let v = f(&xp);
                    xp[i] = x[i];
                    xp[j] = x[j];
                    v
                };
                (e(1.0, 1.0) - e(1.0, -1.0) - e(-1.0, 1.0) + e(-1.0, -1.0)) / (4.0 * step[i] * step[j])
            };
            h[(i, j)] = v;
            h[(j, i)] = v;
        }
    }
    h
}

const XGK: [f64; 8] = [
    0.991_455_371_120_812_6,
    0.949_107_912_342_758_5,
    0.864_864_423_359_769_1,
    0.741_531_185_599_394_4,
    0.586_087_235_467_691_1,
    0.405_845_151_377_397_2,
    0.207_784_955_007_898_5,
    0.0,
];
const WGK: [f64; 8] = [
    0.022_935_322_010_529_22,
    0.063_092_092_629_978_55,
    0.104_790_010_322_250_2,
    0.140_653_259_715_525_9,
    0.169_004_726_639_267_9,
    0.190_350_578_064_785_4,
    0.204_432_940_075_298_9,
    0.209_482_141_084_727_8,
];
const WG: [f64; 4] = [0.129_484_966_168_869_7, 0.279_705_391_489_276_7, 0.381_830_050_505_118_9, 0.417_959_183_673_469_4];

fn gk15<F: FnMut(f64) -> f64>(f: &mut F, a: f64, b: f64) -> (f64, f64) {
    let c = 0.5 * (a + b);
    let h = 0.5 * (b - a);
    let fc = f(c);
    let mut k = fc * WGK[7];
    let mut g = fc * WG[3];
    for j in 0..7 {
        let x = h * XGK[j];
        let s = f(c - x) + f(c + x);
        k += WGK[j] * s;
        if j % 2 == 1 {
            g += WG[j / 2] * s;
        }
    }
    (k * h, ((k - g) * h).abs())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Integral {
    pub value: f64,
    pub error: f64,
    pub evaluations: usize,
}

/// Adaptive Gauss–Kronrod (7-15) integral of f over [a, b]; a and b may be ±infinity.
pub fn integrate<F: FnMut(f64) -> f64>(mut f: F, a: f64, b: f64, tol: f64) -> Result<Integral, String> {
    if a.is_nan() || b.is_nan() {
        return Err("integration bounds are NaN".into());
    }
    if a == b {
        return Ok(Integral { value: 0.0, error: 0.0, evaluations: 0 });
    }
    if a > b {
        let r = integrate(f, b, a, tol)?;
        return Ok(Integral { value: -r.value, ..r });
    }
    // Map infinite ranges onto finite ones
    match (a.is_infinite(), b.is_infinite()) {
        (true, true) => {
            let g = move |t: f64| {
                let x = t / (1.0 - t * t);
                f(x) * (1.0 + t * t) / (1.0 - t * t).powi(2)
            };
            return adaptive(g, -1.0, 1.0, tol);
        }
        (false, true) => {
            let g = move |t: f64| f(a + t / (1.0 - t)) / (1.0 - t).powi(2);
            return adaptive(g, 0.0, 1.0, tol);
        }
        (true, false) => {
            let g = move |t: f64| f(b - (1.0 - t) / t) / (t * t);
            return adaptive(g, 0.0, 1.0, tol);
        }
        _ => {}
    }
    adaptive(f, a, b, tol)
}

fn adaptive<F: FnMut(f64) -> f64>(mut f: F, a: f64, b: f64, tol: f64) -> Result<Integral, String> {
    let tol = if tol > 0.0 { tol } else { 1e-10 };
    let mut evals = 15;
    let (v0, e0) = gk15(&mut f, a, b);
    let mut intervals = vec![(a, b, v0, e0)];
    for _ in 0..2000 {
        let total: f64 = intervals.iter().map(|x| x.2).sum();
        let err: f64 = intervals.iter().map(|x| x.3).sum();
        if !total.is_finite() {
            return Err("the integrand is not finite on the interval".into());
        }
        if err <= tol * total.abs().max(1e-300) || err <= tol * 1e-3 {
            return Ok(Integral { value: total, error: err, evaluations: evals });
        }
        // bisect the interval with the largest error
        let (idx, _) = intervals.iter().enumerate().fold((0, -1.0), |acc, (i, x)| if x.3 > acc.1 { (i, x.3) } else { acc });
        let (lo, hi, _, _) = intervals.swap_remove(idx);
        let mid = 0.5 * (lo + hi);
        let l = gk15(&mut f, lo, mid);
        let r = gk15(&mut f, mid, hi);
        evals += 30;
        intervals.push((lo, mid, l.0, l.1));
        intervals.push((mid, hi, r.0, r.1));
    }
    let total: f64 = intervals.iter().map(|x| x.2).sum();
    let err: f64 = intervals.iter().map(|x| x.3).sum();
    Ok(Integral { value: total, error: err, evaluations: evals })
}

/// Brent's method: a root of f in [a, b] where f(a) and f(b) differ in sign.
pub fn brent<F: FnMut(f64) -> f64>(mut f: F, mut a: f64, mut b: f64, tol: f64) -> Result<f64, String> {
    let mut fa = f(a);
    let mut fb = f(b);
    if fa == 0.0 {
        return Ok(a);
    }
    if fb == 0.0 {
        return Ok(b);
    }
    if fa.signum() == fb.signum() {
        return Err(format!("f({a}) = {fa} and f({b}) = {fb} have the same sign: no bracketed root"));
    }
    let mut c = a;
    let mut fc = fa;
    let mut d = b - a;
    let mut e = d;
    for _ in 0..200 {
        if fb.signum() == fc.signum() {
            c = a;
            fc = fa;
            d = b - a;
            e = d;
        }
        if fc.abs() < fb.abs() {
            a = b;
            b = c;
            c = a;
            fa = fb;
            fb = fc;
            fc = fa;
        }
        let tol1 = 2.0 * f64::EPSILON * b.abs() + 0.5 * tol;
        let xm = 0.5 * (c - b);
        if xm.abs() <= tol1 || fb == 0.0 {
            return Ok(b);
        }
        if e.abs() >= tol1 && fa.abs() > fb.abs() {
            let s = fb / fa;
            let (mut p, mut q);
            if a == c {
                p = 2.0 * xm * s;
                q = 1.0 - s;
            } else {
                let qq = fa / fc;
                let r = fb / fc;
                p = s * (2.0 * xm * qq * (qq - r) - (b - a) * (r - 1.0));
                q = (qq - 1.0) * (r - 1.0) * (s - 1.0);
            }
            if p > 0.0 {
                q = -q;
            }
            p = p.abs();
            if 2.0 * p < (3.0 * xm * q - (tol1 * q).abs()).min((e * q).abs()) {
                e = d;
                d = p / q;
            } else {
                d = xm;
                e = d;
            }
        } else {
            d = xm;
            e = d;
        }
        a = b;
        fa = fb;
        b += if d.abs() > tol1 { d } else { tol1.copysign(xm) };
        fb = f(b);
    }
    Err("Brent's method did not converge".into())
}

/// Finds a bracket by expanding outward from x0, then applies Brent.
pub fn find_root<F: FnMut(f64) -> f64>(mut f: F, x0: f64) -> Result<f64, String> {
    let mut step = 0.1 * x0.abs().max(0.1);
    let f0 = f(x0);
    if f0 == 0.0 {
        return Ok(x0);
    }
    for _ in 0..200 {
        for &x in &[x0 - step, x0 + step] {
            let fx = f(x);
            if fx.is_finite() && fx.signum() != f0.signum() {
                let (lo, hi) = if x < x0 { (x, x0) } else { (x0, x) };
                return brent(&mut f, lo, hi, 1e-14);
            }
        }
        step *= 1.6;
    }
    Err("no sign change found near the starting point".into())
}

/// Newton's method with backtracking for F(x) = 0 (n equations, n unknowns).
pub fn newton_system<F: FnMut(&[f64], &mut [f64])>(mut f: F, x0: &[f64]) -> Result<Vec<f64>, String> {
    let n = x0.len();
    let mut x = x0.to_vec();
    let mut fx = vec![0.0; n];
    let mut fp = vec![0.0; n];
    let norm = |v: &[f64]| v.iter().map(|a| a * a).sum::<f64>().sqrt();
    f(&x, &mut fx);
    for _ in 0..200 {
        let r = norm(&fx);
        if !r.is_finite() {
            return Err("equations are not finite at the current point".into());
        }
        if r < 1e-12 {
            return Ok(x);
        }
        let mut jac = Matrix::zeros(n, n);
        let mut xp = x.clone();
        for j in 0..n {
            let h = 1e-7 * x[j].abs().max(1e-7);
            xp[j] = x[j] + h;
            f(&xp, &mut fp);
            xp[j] = x[j];
            for i in 0..n {
                jac[(i, j)] = (fp[i] - fx[i]) / h;
            }
        }
        let d = Lu::new(&jac).and_then(|lu| lu.solve(&fx)).map_err(|_| "singular Jacobian".to_string())?;
        let mut t = 1.0;
        loop {
            let xn: Vec<f64> = x.iter().zip(&d).map(|(a, b)| a - t * b).collect();
            f(&xn, &mut fp);
            if norm(&fp) < r || t < 1e-10 {
                x = xn;
                fx.copy_from_slice(&fp);
                break;
            }
            t *= 0.5;
        }
    }
    if norm(&fx) < 1e-8 {
        Ok(x)
    } else {
        Err("Newton's method did not converge".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derivatives() {
        assert!((derivative(f64::sin, 1.0) - 1f64.cos()).abs() < 1e-12);
        assert!((derivative(|x| x.powi(3), 2.0) - 12.0).abs() < 1e-10);
        assert!((second_derivative(f64::exp, 0.5) - 0.5f64.exp()).abs() < 1e-6);
        let g = gradient(|v| v[0] * v[0] + 3.0 * v[1], &[2.0, 1.0]);
        assert!((g[0] - 4.0).abs() < 1e-8 && (g[1] - 3.0).abs() < 1e-8);
        let h = hessian(|v| v[0] * v[0] * v[1], &[1.0, 2.0]);
        assert!((h[(0, 0)] - 4.0).abs() < 1e-5 && (h[(0, 1)] - 2.0).abs() < 1e-5);
    }

    #[test]
    fn integrals() {
        let r = integrate(f64::sin, 0.0, std::f64::consts::PI, 1e-12).unwrap();
        assert!((r.value - 2.0).abs() < 1e-12);
        let g = integrate(|x| (-x * x).exp(), f64::NEG_INFINITY, f64::INFINITY, 1e-10).unwrap();
        assert!((g.value - std::f64::consts::PI.sqrt()).abs() < 1e-9);
        let e = integrate(|x| (-x).exp(), 0.0, f64::INFINITY, 1e-10).unwrap();
        assert!((e.value - 1.0).abs() < 1e-9);
        let s = integrate(|x: f64| x.sqrt(), 0.0, 1.0, 1e-10).unwrap();
        assert!((s.value - 2.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn roots() {
        let r = brent(|x| x * x - 2.0, 0.0, 2.0, 1e-15).unwrap();
        assert!((r - std::f64::consts::SQRT_2).abs() < 1e-14);
        assert!(brent(|x| x * x + 1.0, -1.0, 1.0, 1e-12).is_err());
        let r = find_root(|x| x.cos() - x, 1.0).unwrap();
        assert!((r - 0.739_085_133_215_160_6).abs() < 1e-13);
        let s = newton_system(
            |x, out| {
                out[0] = x[0] * x[0] + x[1] * x[1] - 4.0;
                out[1] = x[0] - x[1];
            },
            &[1.0, 0.5],
        )
        .unwrap();
        assert!((s[0] - std::f64::consts::SQRT_2).abs() < 1e-10);
    }
}
