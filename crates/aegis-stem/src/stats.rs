//! Statistics: descriptive summaries, percentiles, histograms, correlation, ordinary least
//! squares with inference, and Levenberg–Marquardt nonlinear curve fitting.

use crate::linalg::{Matrix, Qr};
use crate::special::{f_cdf, t_cdf, t_inv};

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub n: usize,
    pub mean: f64,
    pub sd: f64,
    pub se: f64,
    pub min: f64,
    pub max: f64,
    pub skew: f64,
    pub kurtosis: f64,
    pub ci95: (f64, f64),
    /// (p, value) for p = 1, 5, 25, 50, 75, 95, 99 %
    pub percentiles: Vec<(f64, f64)>,
}

/// Excel PERCENTILE.INC on sorted data (p in [0, 1]).
pub fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let p = p.clamp(0.0, 1.0);
    let h = (sorted.len() - 1) as f64 * p;
    let lo = h.floor() as usize;
    let hi = h.ceil() as usize;
    sorted[lo] + (h - lo as f64) * (sorted[hi] - sorted[lo])
}

pub fn mean(x: &[f64]) -> f64 {
    if x.is_empty() {
        return f64::NAN;
    }
    // Pairwise-ish: Kahan summation for accuracy on long Monte Carlo runs
    let (mut s, mut c) = (0.0, 0.0);
    for &v in x {
        let y = v - c;
        let t = s + y;
        c = (t - s) - y;
        s = t;
    }
    s / x.len() as f64
}

/// Sample variance (n - 1).
pub fn variance(x: &[f64]) -> f64 {
    if x.len() < 2 {
        return f64::NAN;
    }
    let m = mean(x);
    x.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / (x.len() - 1) as f64
}

pub fn summarize(x: &[f64]) -> Summary {
    let n = x.len();
    let mut sorted: Vec<f64> = x.iter().copied().filter(|v| !v.is_nan()).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let m = mean(&sorted);
    let nn = sorted.len() as f64;
    let (mut m2, mut m3, mut m4) = (0.0, 0.0, 0.0);
    for &v in &sorted {
        let d = v - m;
        let d2 = d * d;
        m2 += d2;
        m3 += d2 * d;
        m4 += d2 * d2;
    }
    let var = if nn > 1.0 { m2 / (nn - 1.0) } else { f64::NAN };
    let sd = var.sqrt();
    let se = sd / nn.sqrt();
    let pop_var = m2 / nn;
    let skew = if pop_var > 0.0 { (m3 / nn) / pop_var.powf(1.5) } else { 0.0 };
    let kurtosis = if pop_var > 0.0 { (m4 / nn) / (pop_var * pop_var) - 3.0 } else { 0.0 };
    let tq = if nn > 30.0 {
        1.959_963_984_540_054
    } else if nn > 1.0 {
        t_inv(0.975, nn - 1.0)
    } else {
        f64::NAN
    };
    Summary {
        n,
        mean: m,
        sd,
        se,
        min: sorted.first().copied().unwrap_or(f64::NAN),
        max: sorted.last().copied().unwrap_or(f64::NAN),
        skew,
        kurtosis,
        ci95: (m - tq * se, m + tq * se),
        percentiles: [0.01, 0.05, 0.25, 0.5, 0.75, 0.95, 0.99].iter().map(|&p| (p, percentile_sorted(&sorted, p))).collect(),
    }
}

/// Equal-width histogram: (bin lower edge, bin upper edge, count).
pub fn histogram(x: &[f64], bins: usize) -> Vec<(f64, f64, usize)> {
    let bins = bins.max(1);
    let finite: Vec<f64> = x.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        return Vec::new();
    }
    let lo = finite.iter().copied().fold(f64::INFINITY, f64::min);
    let mut hi = finite.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if hi == lo {
        hi = lo + 1.0;
    }
    let w = (hi - lo) / bins as f64;
    let mut counts = vec![0usize; bins];
    for v in finite {
        let k = (((v - lo) / w) as usize).min(bins - 1);
        counts[k] += 1;
    }
    counts.into_iter().enumerate().map(|(i, c)| (lo + w * i as f64, lo + w * (i + 1) as f64, c)).collect()
}

pub fn covariance(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len().min(y.len());
    if n < 2 {
        return f64::NAN;
    }
    let (mx, my) = (mean(&x[..n]), mean(&y[..n]));
    x.iter().zip(y).map(|(a, b)| (a - mx) * (b - my)).sum::<f64>() / (n - 1) as f64
}

pub fn correlation(x: &[f64], y: &[f64]) -> f64 {
    covariance(x, y) / (variance(x).sqrt() * variance(y).sqrt())
}

/// Sample covariance matrix of columns.
pub fn covariance_matrix(cols: &[Vec<f64>]) -> Matrix {
    let k = cols.len();
    let mut m = Matrix::zeros(k, k);
    for i in 0..k {
        for j in i..k {
            let c = covariance(&cols[i], &cols[j]);
            m[(i, j)] = c;
            m[(j, i)] = c;
        }
    }
    m
}

#[derive(Debug, Clone)]
pub struct Regression {
    /// Coefficient names in order (`intercept` first when fitted)
    pub names: Vec<String>,
    pub coef: Vec<f64>,
    pub se: Vec<f64>,
    pub t: Vec<f64>,
    pub p: Vec<f64>,
    pub r2: f64,
    pub adj_r2: f64,
    pub sigma: f64,
    pub f_stat: f64,
    pub f_p: f64,
    pub n: usize,
    pub df: usize,
    pub residuals: Vec<f64>,
}

/// Ordinary least squares y = X b (+ intercept) via QR.
pub fn ols(y: &[f64], x_cols: &[Vec<f64>], names: &[String], intercept: bool) -> Result<Regression, String> {
    let n = y.len();
    if x_cols.iter().any(|c| c.len() != n) {
        return Err("every X column needs as many rows as y".into());
    }
    let k = x_cols.len() + usize::from(intercept);
    if n <= k {
        return Err(format!("need more observations ({n}) than coefficients ({k})"));
    }
    let mut x = Matrix::zeros(n, k);
    for r in 0..n {
        let mut c = 0;
        if intercept {
            x[(r, 0)] = 1.0;
            c = 1;
        }
        for (j, col) in x_cols.iter().enumerate() {
            x[(r, c + j)] = col[r];
        }
    }
    let qr = Qr::new(&x);
    let coef = qr.least_squares(y).map_err(|_| "the X columns are collinear (rank deficient)".to_string())?;
    let fitted = x.mul_vec(&coef).map_err(|e| e.to_string())?;
    let residuals: Vec<f64> = y.iter().zip(&fitted).map(|(a, b)| a - b).collect();
    let sse: f64 = residuals.iter().map(|e| e * e).sum();
    let ym = mean(y);
    let sst: f64 = if intercept { y.iter().map(|v| (v - ym).powi(2)).sum() } else { y.iter().map(|v| v * v).sum() };
    let df = n - k;
    let sigma2 = sse / df as f64;
    // Var(b) = sigma^2 (R^T R)^-1
    let r = qr.r();
    let rinv = r.inverse().map_err(|_| "singular design matrix".to_string())?;
    let cov = rinv.mul(&rinv.transpose()).map_err(|e| e.to_string())?;
    let se: Vec<f64> = (0..k).map(|i| (sigma2 * cov[(i, i)]).sqrt()).collect();
    let t: Vec<f64> = coef.iter().zip(&se).map(|(b, s)| b / s).collect();
    let p: Vec<f64> = t.iter().map(|tv| 2.0 * (1.0 - t_cdf(tv.abs(), df as f64))).collect();
    let r2 = if sst > 0.0 { 1.0 - sse / sst } else { 1.0 };
    let pk = (k - usize::from(intercept)) as f64;
    let adj_r2 = 1.0 - (1.0 - r2) * ((n - usize::from(intercept)) as f64) / df as f64;
    let f_stat = if pk > 0.0 { ((sst - sse) / pk) / sigma2 } else { f64::NAN };
    let f_p = if pk > 0.0 { 1.0 - f_cdf(f_stat, pk, df as f64) } else { f64::NAN };
    let mut all_names = Vec::new();
    if intercept {
        all_names.push("intercept".to_string());
    }
    for j in 0..x_cols.len() {
        all_names.push(names.get(j).cloned().unwrap_or_else(|| format!("x{}", j + 1)));
    }
    Ok(Regression { names: all_names, coef, se, t, p, r2, adj_r2, sigma: sigma2.sqrt(), f_stat, f_p, n, df, residuals })
}

#[derive(Debug, Clone)]
pub struct CurveFit {
    pub params: Vec<f64>,
    pub se: Vec<f64>,
    pub sse: f64,
    pub r2: f64,
    pub iterations: usize,
    pub converged: bool,
}

/// Levenberg–Marquardt: fits `model(x, params)` to (x, y) starting from `p0`.
pub fn curve_fit<F>(mut model: F, x: &[f64], y: &[f64], p0: &[f64]) -> Result<CurveFit, String>
where
    F: FnMut(f64, &[f64]) -> f64,
{
    let n = x.len();
    let k = p0.len();
    if n != y.len() {
        return Err("x and y differ in length".into());
    }
    if n < k {
        return Err("need at least as many points as parameters".into());
    }
    let mut p = p0.to_vec();
    let resid = |model: &mut F, p: &[f64]| -> Vec<f64> { (0..n).map(|i| y[i] - model(x[i], p)).collect() };
    let mut r = resid(&mut model, &p);
    let mut sse: f64 = r.iter().map(|e| e * e).sum();
    if !sse.is_finite() {
        return Err("the model is not finite at the starting parameters".into());
    }
    let mut lambda = 1e-3;
    let mut converged = false;
    let mut it = 0;
    let mut jac = Matrix::zeros(n, k);
    while it < 500 {
        it += 1;
        // Jacobian of the model (forward differences)
        for j in 0..k {
            let h = 1e-7 * p[j].abs().max(1e-7);
            let mut pp = p.clone();
            pp[j] += h;
            for i in 0..n {
                jac[(i, j)] = (model(x[i], &pp) - model(x[i], &p)) / h;
            }
        }
        let jt = jac.transpose();
        let jtj = jt.mul(&jac).map_err(|e| e.to_string())?;
        let jtr = jt.mul_vec(&r).map_err(|e| e.to_string())?;
        let mut improved = false;
        for _ in 0..30 {
            let mut a = jtj.clone();
            for d in 0..k {
                a[(d, d)] += lambda * jtj[(d, d)].max(1e-12);
            }
            let Ok(delta) = a.solve(&jtr) else {
                lambda *= 10.0;
                continue;
            };
            let pn: Vec<f64> = p.iter().zip(&delta).map(|(a, b)| a + b).collect();
            let rn = resid(&mut model, &pn);
            let ssen: f64 = rn.iter().map(|e| e * e).sum();
            if ssen.is_finite() && ssen < sse {
                let rel = (sse - ssen) / sse.max(1e-300);
                let step = delta.iter().zip(&p).map(|(d, v)| d.abs() / (v.abs() + 1e-12)).fold(0.0, f64::max);
                p = pn;
                r = rn;
                sse = ssen;
                lambda = (lambda / 10.0).max(1e-12);
                improved = true;
                if rel < 1e-14 || step < 1e-12 {
                    converged = true;
                }
                break;
            }
            lambda *= 10.0;
        }
        if !improved {
            converged = true; // no descent direction left: at a (local) minimum
            break;
        }
        if converged {
            break;
        }
    }
    let ym = mean(y);
    let sst: f64 = y.iter().map(|v| (v - ym).powi(2)).sum();
    let jt = jac.transpose();
    let se = match jt.mul(&jac).and_then(|m| m.inverse()) {
        Ok(cov) if n > k => (0..k).map(|i| (cov[(i, i)] * sse / (n - k) as f64).sqrt()).collect(),
        _ => vec![f64::NAN; k],
    };
    Ok(CurveFit { params: p, se, sse, r2: if sst > 0.0 { 1.0 - sse / sst } else { 1.0 }, iterations: it, converged })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_and_percentiles() {
        let x: Vec<f64> = (1..=100).map(|v| v as f64).collect();
        let s = summarize(&x);
        assert_eq!(s.mean, 50.5);
        assert!((s.sd - 29.011_491_975_882_016).abs() < 1e-12);
        assert!((percentile_sorted(&x, 0.25) - 25.75).abs() < 1e-12);
        assert!(s.skew.abs() < 1e-12);
        let h = histogram(&x, 4);
        assert_eq!(h.iter().map(|b| b.2).sum::<usize>(), 100);
        assert!((correlation(&x, &x) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn ols_matches_known_fit() {
        let x = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        let y = vec![2.2, 4.1, 6.1, 7.9, 10.2];
        let r = ols(&y, &[x], &["x".into()], true).unwrap();
        assert!((r.coef[1] - 1.98).abs() < 1e-12);
        assert!((r.coef[0] - 0.16).abs() < 1e-12);
        assert!(r.r2 > 0.998);
        assert!(r.p[1] < 1e-4);
    }

    #[test]
    fn levenberg_marquardt_exponential() {
        let x: Vec<f64> = (0..20).map(|i| i as f64 * 0.25).collect();
        let y: Vec<f64> = x.iter().map(|t| 3.0 * (-0.7 * t).exp() + 0.5).collect();
        let fit = curve_fit(|t, p| p[0] * (-p[1] * t).exp() + p[2], &x, &y, &[1.0, 0.1, 0.0]).unwrap();
        assert!(fit.converged);
        assert!((fit.params[0] - 3.0).abs() < 1e-6 && (fit.params[1] - 0.7).abs() < 1e-6 && (fit.params[2] - 0.5).abs() < 1e-6);
    }
}
