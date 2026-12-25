//! Numerical econometric algorithms backing `ECON.*` spreadsheet functions:
//! - Lag & seasonal/regular differencing
//! - Hodrick–Prescott filter (exact O(n) pentadiagonal banded solver)
//! - Sample ACF & PACF (Durbin–Levinson)
//! - Augmented Dickey–Fuller (ADF) unit-root test with MacKinnon critical values & auto-AIC lag
//! - KPSS stationarity test with Newey–West Bartlett long-run variance
//! - Heteroskedasticity-consistent (HC0/HC1/HC2/HC3) & cluster-robust OLS
//! - One-way and two-way fixed-effects panel regression (exact unbalanced alternating demeaning)
//! - ARIMA(p, d, q) CSS estimation, standard errors, AIC/BIC and multi-step forecasts with 95% PIs

use aegis_stem::linalg::Matrix;
use aegis_stem::special::{f_cdf, norm_cdf, t_cdf, t_inv};
use std::collections::BTreeMap;
use std::f64::consts::PI;

// ---- Lag & Diff --------------------------------------------------------------------------------

/// Shifts `y` by `k` periods (`k > 0`: lag, `k < 0`: lead). `None` marks out-of-bounds entries.
pub fn lag<T: Clone>(y: &[T], k: isize) -> Vec<Option<T>> {
    (0..y.len()).map(|i| (i as isize).checked_sub(k).and_then(|j| usize::try_from(j).ok()).and_then(|j| y.get(j)).cloned()).collect()
}

/// Applies `d` rounds of lag-`s` differencing (`s = 1` for regular diff, `s = 4/12` seasonal).
pub fn diff(y: &[f64], d: usize, s: usize) -> Result<Vec<f64>, String> {
    diff_by(y, d, s, |x, prev| x - prev)
}

pub(crate) fn diff_by<T: Clone>(y: &[T], d: usize, s: usize, subtract: impl Fn(&T, &T) -> T) -> Result<Vec<T>, String> {
    if s == 0 {
        return Err("seasonal period s must be >= 1".into());
    }
    let mut cur = y.to_vec();
    for _ in 0..d {
        if cur.len() <= s {
            return Err("series too short for requested differencing order".into());
        }
        cur = (s..cur.len()).map(|i| subtract(&cur[i], &cur[i - s])).collect();
    }
    Ok(cur)
}

// ---- Hodrick-Prescott Filter -------------------------------------------------------------------

/// Exact O(n) Hodrick–Prescott filter solving `(I + lambda * D'D) * trend = y`
/// via symmetric positive-definite pentadiagonal LDLᵀ factorization.
pub fn hp_filter(y: &[f64], lambda: f64) -> Result<(Vec<f64>, Vec<f64>), String> {
    let n = y.len();
    if n < 4 {
        return Err("HP filter requires at least 4 observations".into());
    }
    if !(lambda >= 0.0) || !lambda.is_finite() {
        return Err("lambda must be finite and >= 0".into());
    }
    if lambda == 0.0 {
        return Ok((y.to_vec(), vec![0.0; n]));
    }
    // Build diagonals of symmetric banded SPD matrix A = I + lambda * D'D:
    // main diagonal a[i], first off-diagonal b[i] = A[i, i+1], second off-diagonal c[i] = A[i, i+2]
    let mut a = vec![1.0; n];
    let mut b = vec![0.0; n];
    let mut c = vec![0.0; n];
    for t in 0..(n - 2) {
        // Row t of D has [+1, -2, +1] at (t, t+1, t+2)
        a[t] += lambda;
        a[t + 1] += 4.0 * lambda;
        a[t + 2] += lambda;
        b[t] -= 2.0 * lambda;
        b[t + 1] -= 2.0 * lambda;
        c[t] += lambda;
    }
    // Pentadiagonal LDLᵀ factorization: A = L * diag(d) * Lᵀ where L has 1s on diag, l1[i]=L[i+1,i], l2[i]=L[i+2,i]
    let mut d = vec![0.0; n];
    let mut l1 = vec![0.0; n];
    let mut l2 = vec![0.0; n];
    for i in 0..n {
        let mut diag = a[i];
        if i >= 1 {
            diag -= l1[i - 1] * l1[i - 1] * d[i - 1];
        }
        if i >= 2 {
            diag -= l2[i - 2] * l2[i - 2] * d[i - 2];
        }
        if !(diag > 1e-18) {
            return Err("HP filter matrix became ill-conditioned".into());
        }
        d[i] = diag;
        if i + 1 < n {
            let mut off1 = b[i];
            if i >= 1 {
                off1 -= l2[i - 1] * l1[i - 1] * d[i - 1];
            }
            l1[i] = off1 / diag;
        }
        if i + 2 < n {
            l2[i] = c[i] / diag;
        }
    }
    // Forward solve L z = y
    let mut z = vec![0.0; n];
    for i in 0..n {
        let mut s = y[i];
        if i >= 1 {
            s -= l1[i - 1] * z[i - 1];
        }
        if i >= 2 {
            s -= l2[i - 2] * z[i - 2];
        }
        z[i] = s;
    }
    // Diagonal solve D w = z
    for i in 0..n {
        z[i] /= d[i];
    }
    // Backward solve Lᵀ trend = w
    let mut trend = vec![0.0; n];
    for i in (0..n).rev() {
        let mut s = z[i];
        if i + 1 < n {
            s -= l1[i] * trend[i + 1];
        }
        if i + 2 < n {
            s -= l2[i] * trend[i + 2];
        }
        trend[i] = s;
    }
    let cycle: Vec<f64> = y.iter().zip(&trend).map(|(yi, ti)| yi - ti).collect();
    Ok((trend, cycle))
}

// ---- ACF & PACF --------------------------------------------------------------------------------

pub fn acf(y: &[f64], max_lag: usize) -> Result<Vec<f64>, String> {
    let n = y.len();
    if n < 3 {
        return Err("ACF requires at least 3 observations".into());
    }
    let m = max_lag.min(n - 1);
    let mean = y.iter().sum::<f64>() / n as f64;
    let denom: f64 = y.iter().map(|&v| (v - mean).powi(2)).sum();
    if denom <= 0.0 {
        return Err("series is constant (zero variance)".into());
    }
    let mut out = Vec::with_capacity(m + 1);
    out.push(1.0);
    for k in 1..=m {
        let num: f64 = (k..n).map(|t| (y[t] - mean) * (y[t - k] - mean)).sum();
        out.push(num / denom);
    }
    Ok(out)
}

/// Sample partial autocorrelation via Durbin–Levinson recursion (lags 1..=max_lag).
pub fn pacf(y: &[f64], max_lag: usize) -> Result<Vec<f64>, String> {
    let r = acf(y, max_lag)?;
    let m = r.len() - 1;
    let mut phi = vec![vec![0.0; m + 1]; m + 1];
    let mut out = Vec::with_capacity(m);
    if m == 0 {
        return Ok(out);
    }
    phi[1][1] = r[1];
    out.push(phi[1][1]);
    for k in 2..=m {
        let mut num = r[k];
        let mut den = 1.0;
        for j in 1..k {
            num -= phi[k - 1][j] * r[k - j];
            den -= phi[k - 1][j] * r[j];
        }
        if den.abs() < 1e-14 {
            out.push(0.0);
            continue;
        }
        let phikk = (num / den).clamp(-0.9999, 0.9999);
        phi[k][k] = phikk;
        for j in 1..k {
            phi[k][j] = phi[k - 1][j] - phikk * phi[k - 1][k - j];
        }
        out.push(phikk);
    }
    Ok(out)
}

// ---- Core OLS & Robust / Clustered Covariance --------------------------------------------------

#[derive(Clone, Debug)]
pub struct RobustOls {
    pub names: Vec<String>,
    pub coef: Vec<f64>,
    pub se: Vec<f64>,
    pub t: Vec<f64>,
    pub p: Vec<f64>,
    pub ci_lo: Vec<f64>,
    pub ci_hi: Vec<f64>,
    pub r2: f64,
    pub adj_r2: f64,
    pub n: usize,
    pub df: usize,
    pub groups: Option<usize>,
    pub se_label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HcType {
    Hc0,
    Hc1,
    Hc2,
    Hc3,
}

impl HcType {
    pub fn parse(s: &str) -> Result<HcType, String> {
        match s.trim().to_ascii_uppercase().as_str() {
            "HC0" | "0" => Ok(HcType::Hc0),
            "HC1" | "1" | "ROBUST" | "" => Ok(HcType::Hc1),
            "HC2" | "2" => Ok(HcType::Hc2),
            "HC3" | "3" => Ok(HcType::Hc3),
            other => Err(format!("unknown HC type '{other}' (use HC0, HC1, HC2 or HC3)")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            HcType::Hc0 => "HC0",
            HcType::Hc1 => "HC1",
            HcType::Hc2 => "HC2",
            HcType::Hc3 => "HC3",
        }
    }
}

fn build_design(x_cols: &[Vec<f64>], names: &[String], intercept: bool) -> Result<(Matrix, Vec<String>), String> {
    if x_cols.is_empty() {
        return Err("X must have at least one regressor column".into());
    }
    let n = x_cols[0].len();
    if x_cols.iter().any(|c| c.len() != n) {
        return Err("all X columns must have the same length".into());
    }
    let k = x_cols.len() + usize::from(intercept);
    if n <= k {
        return Err(format!("need more observations ({n}) than parameters ({k})"));
    }
    let mut dm = Matrix::zeros(n, k);
    let mut out_names = Vec::with_capacity(k);
    let mut col_idx = 0;
    if intercept {
        for r in 0..n {
            dm[(r, 0)] = 1.0;
        }
        out_names.push("(intercept)".to_string());
        col_idx = 1;
    }
    for (j, col) in x_cols.iter().enumerate() {
        for (r, &v) in col.iter().enumerate() {
            dm[(r, col_idx + j)] = v;
        }
        out_names.push(names.get(j).cloned().unwrap_or_else(|| format!("x{}", j + 1)));
    }
    Ok((dm, out_names))
}

fn xtx_inv_and_beta(x: &Matrix, y: &[f64]) -> Result<(Matrix, Vec<f64>, Vec<f64>), String> {
    let (n, k) = (x.rows, x.cols);
    let xt = x.transpose();
    let xtx = xt.mul(x).map_err(|e| e.to_string())?;
    let xtx_inv = xtx.inverse().map_err(|_| "design matrix X'X is singular (collinear regressors)".to_string())?;
    let y_col = Matrix::from_vec(n, 1, y.to_vec()).map_err(|e| e.to_string())?;
    let xty = xt.mul(&y_col).map_err(|e| e.to_string())?;
    let beta_m = xtx_inv.mul(&xty).map_err(|e| e.to_string())?;
    let beta: Vec<f64> = (0..k).map(|j| beta_m[(j, 0)]).collect();
    let mut resid = Vec::with_capacity(n);
    for i in 0..n {
        let mut yhat = 0.0;
        for j in 0..k {
            yhat += x[(i, j)] * beta[j];
        }
        resid.push(y[i] - yhat);
    }
    Ok((xtx_inv, beta, resid))
}

fn r2_stats(y: &[f64], resid: &[f64], k: usize, intercept: bool) -> (f64, f64) {
    let n = y.len() as f64;
    let sse: f64 = resid.iter().map(|e| e * e).sum();
    let sst: f64 = if intercept {
        let mean = y.iter().sum::<f64>() / n;
        y.iter().map(|v| (v - mean).powi(2)).sum()
    } else {
        y.iter().map(|v| v * v).sum()
    };
    let r2 = if sst > 0.0 { 1.0 - sse / sst } else { 0.0 };
    let df_t = if intercept { n - 1.0 } else { n };
    let adj_r2 = if n > k as f64 && df_t > 0.0 { 1.0 - (1.0 - r2) * df_t / (n - k as f64) } else { r2 };
    (r2, adj_r2)
}

fn summarize_cov(
    names: Vec<String>,
    beta: Vec<f64>,
    vcov: &Matrix,
    df: usize,
    r2: f64,
    adj_r2: f64,
    n: usize,
    groups: Option<usize>,
    se_label: String,
) -> RobustOls {
    let k = beta.len();
    let tcrit = t_inv(0.975, df.max(1) as f64);
    let mut se = Vec::with_capacity(k);
    let mut t = Vec::with_capacity(k);
    let mut p = Vec::with_capacity(k);
    let mut ci_lo = Vec::with_capacity(k);
    let mut ci_hi = Vec::with_capacity(k);
    for j in 0..k {
        let s = vcov[(j, j)].max(0.0).sqrt();
        let tj = if s > 0.0 { beta[j] / s } else { 0.0 };
        let pj = (2.0 * (1.0 - t_cdf(tj.abs(), df.max(1) as f64))).clamp(0.0, 1.0);
        se.push(s);
        t.push(tj);
        p.push(pj);
        ci_lo.push(beta[j] - tcrit * s);
        ci_hi.push(beta[j] + tcrit * s);
    }
    RobustOls { names, coef: beta, se, t, p, ci_lo, ci_hi, r2, adj_r2, n, df, groups, se_label }
}

/// OLS with Heteroskedasticity-Consistent standard errors (`HC0`, `HC1`, `HC2`, `HC3`).
pub fn regress_hc(y: &[f64], x_cols: &[Vec<f64>], names: &[String], hc: HcType, intercept: bool) -> Result<RobustOls, String> {
    let (x, out_names) = build_design(x_cols, names, intercept)?;
    if y.len() != x.rows {
        return Err("y and X must have the same number of observations".into());
    }
    let (n, k) = (x.rows, x.cols);
    let (xtx_inv, beta, resid) = xtx_inv_and_beta(&x, y)?;

    let mut meat = Matrix::zeros(k, k);
    for i in 0..n {
        // Compute leverage h_ii = x_i' (X'X)^{-1} x_i
        let mut h_ii = 0.0;
        if matches!(hc, HcType::Hc2 | HcType::Hc3) {
            for a in 0..k {
                let mut row_s = 0.0;
                for b in 0..k {
                    row_s += xtx_inv[(a, b)] * x[(i, b)];
                }
                h_ii += x[(i, a)] * row_s;
            }
            if h_ii >= 1.0 - 1e-12 {
                return Err(format!("leverage h_ii ≈ 1 at observation {}; {} is undefined", i + 1, hc.as_str()));
            }
        }
        let w = match hc {
            HcType::Hc0 => 1.0,
            HcType::Hc1 => n as f64 / (n - k) as f64,
            HcType::Hc2 => 1.0 / (1.0 - h_ii),
            HcType::Hc3 => 1.0 / (1.0 - h_ii).powi(2),
        };
        let scale = w * resid[i] * resid[i];
        for a in 0..k {
            for b in 0..k {
                meat[(a, b)] += scale * x[(i, a)] * x[(i, b)];
            }
        }
    }
    let vcov = xtx_inv.mul(&meat).and_then(|m| m.mul(&xtx_inv)).map_err(|e| e.to_string())?;
    let (r2, adj_r2) = r2_stats(y, &resid, k, intercept);
    Ok(summarize_cov(out_names, beta, &vcov, n - k, r2, adj_r2, n, None, hc.as_str().to_string()))
}

/// OLS with Cluster-Robust (Liang–Zeger / Stata small-sample adjusted) standard errors.
pub fn regress_cluster(y: &[f64], x_cols: &[Vec<f64>], clusters: &[String], names: &[String], intercept: bool) -> Result<RobustOls, String> {
    let (x, out_names) = build_design(x_cols, names, intercept)?;
    if y.len() != x.rows || clusters.len() != x.rows {
        return Err("y, X and cluster IDs must have the same number of observations".into());
    }
    let (n, k) = (x.rows, x.cols);
    let (xtx_inv, beta, resid) = xtx_inv_and_beta(&x, y)?;

    let mut cluster_scores: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    for i in 0..n {
        let u = cluster_scores.entry(clusters[i].as_str()).or_insert_with(|| vec![0.0; k]);
        for j in 0..k {
            u[j] += resid[i] * x[(i, j)];
        }
    }
    let g = cluster_scores.len();
    if g < 2 {
        return Err("cluster-robust SE requires at least 2 distinct clusters".into());
    }
    let mut meat = Matrix::zeros(k, k);
    for u in cluster_scores.values() {
        for a in 0..k {
            for b in 0..k {
                meat[(a, b)] += u[a] * u[b];
            }
        }
    }
    // Stata / Cameron-Miller small-sample correction: (G/(G-1)) * ((N-1)/(N-k))
    let factor = (g as f64 / (g - 1) as f64) * ((n - 1) as f64 / (n - k) as f64);
    let mut vcov = xtx_inv.mul(&meat).and_then(|m| m.mul(&xtx_inv)).map_err(|e| e.to_string())?;
    for a in 0..k {
        for b in 0..k {
            vcov[(a, b)] *= factor;
        }
    }
    let (r2, adj_r2) = r2_stats(y, &resid, k, intercept);
    Ok(summarize_cov(out_names, beta, &vcov, g - 1, r2, adj_r2, n, Some(g), format!("Cluster ({g} groups)")))
}

// ---- Fixed-Effects Panel Regression ------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct PanelFeResult {
    pub names: Vec<String>,
    pub coef: Vec<f64>,
    pub se: Vec<f64>,
    pub t: Vec<f64>,
    pub p: Vec<f64>,
    pub within_r2: f64,
    pub overall_r2: f64,
    pub f_stat: f64,
    pub f_p: f64,
    pub n: usize,
    pub entities: usize,
    pub times: Option<usize>,
    pub df: usize,
    pub clustered: bool,
}

fn demean_group(v: &mut [f64], groups: &[usize], ng: usize) {
    let mut sum = vec![0.0; ng];
    let mut cnt = vec![0usize; ng];
    for (&val, &g) in v.iter().zip(groups) {
        sum[g] += val;
        cnt[g] += 1;
    }
    for (val, &g) in v.iter_mut().zip(groups) {
        if cnt[g] > 0 {
            *val -= sum[g] / cnt[g] as f64;
        }
    }
}

fn index_ids(ids: &[String]) -> (Vec<usize>, usize) {
    let mut map: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out = Vec::with_capacity(ids.len());
    for s in ids {
        let next = map.len();
        let idx = *map.entry(s.as_str()).or_insert(next);
        out.push(idx);
    }
    (out, map.len())
}

/// One-way (entity) or two-way (entity + time) fixed-effects panel regression.
/// Handles unbalanced panels via alternating projection demeaning (converges to 1e-12).
pub fn panel_fe(
    y: &[f64],
    x_cols: &[Vec<f64>],
    entity_ids: &[String],
    time_ids: Option<&[String]>,
    cluster_se: bool,
    names: &[String],
) -> Result<PanelFeResult, String> {
    let n = y.len();
    let k = x_cols.len();
    if k == 0 || n < 3 {
        return Err("panel FE requires at least 1 regressor and 3 observations".into());
    }
    if x_cols.iter().any(|c| c.len() != n) || entity_ids.len() != n || time_ids.is_some_and(|t| t.len() != n) {
        return Err("y, X, entity_ids and time_ids must have matching row counts".into());
    }
    let (e_idx, n_ent) = index_ids(entity_ids);
    if n_ent < 2 {
        return Err("panel FE requires at least 2 distinct entities".into());
    }
    let time_info = time_ids.map(index_ids);
    let absorbed = n_ent + time_info.as_ref().map_or(0, |(_, nt)| nt.saturating_sub(1));
    if n <= absorbed + k {
        return Err(format!("not enough degrees of freedom (n={n}, absorbed FE={absorbed}, k={k})"));
    }
    let df_resid = n - absorbed - k;

    let demean = |src: &[f64]| -> Vec<f64> {
        let mut v = src.to_vec();
        match &time_info {
            None => demean_group(&mut v, &e_idx, n_ent),
            Some((t_idx, n_time)) => {
                // Exact Gauss-Seidel alternating projections for arbitrary unbalanced 2-way panels
                for _ in 0..200 {
                    let prev = v.clone();
                    demean_group(&mut v, &e_idx, n_ent);
                    demean_group(&mut v, t_idx, *n_time);
                    let diff_max = v.iter().zip(&prev).map(|(a, b)| (a - b).abs()).fold(0.0_f64, f64::max);
                    if diff_max < 1e-12 {
                        break;
                    }
                }
            }
        }
        v
    };

    let y_tilde = demean(y);
    let x_tilde_cols: Vec<Vec<f64>> = x_cols.iter().map(|c| demean(c)).collect();
    let mut x_tilde = Matrix::zeros(n, k);
    for (j, col) in x_tilde_cols.iter().enumerate() {
        for (i, &val) in col.iter().enumerate() {
            x_tilde[(i, j)] = val;
        }
    }
    let (xtx_inv, beta, resid) =
        xtx_inv_and_beta(&x_tilde, &y_tilde).map_err(|_| "within-transformed X is singular (drop time-invariant regressors)".to_string())?;

    let sse: f64 = resid.iter().map(|e| e * e).sum();
    let sst_within: f64 = y_tilde.iter().map(|v| v * v).sum();
    let within_r2 = if sst_within > 0.0 { 1.0 - sse / sst_within } else { 0.0 };

    // Overall R² = corr(y, X*beta)^2
    let mut xb = vec![0.0; n];
    for i in 0..n {
        for j in 0..k {
            xb[i] += x_cols[j][i] * beta[j];
        }
    }
    let ym = y.iter().sum::<f64>() / n as f64;
    let xbm = xb.iter().sum::<f64>() / n as f64;
    let cov_num: f64 = y.iter().zip(&xb).map(|(a, b)| (a - ym) * (b - xbm)).sum();
    let var_y: f64 = y.iter().map(|a| (a - ym).powi(2)).sum();
    let var_xb: f64 = xb.iter().map(|b| (b - xbm).powi(2)).sum();
    let overall_r2 = if var_y > 0.0 && var_xb > 0.0 { (cov_num * cov_num) / (var_y * var_xb) } else { 0.0 };

    let f_stat = if sse > 0.0 { ((sst_within - sse) / k as f64) / (sse / df_resid as f64) } else { f64::INFINITY };
    let f_p = if f_stat.is_finite() && f_stat >= 0.0 { (1.0 - f_cdf(f_stat, k as f64, df_resid as f64)).clamp(0.0, 1.0) } else { 0.0 };

    let (vcov, df_se) = if cluster_se {
        let mut scores = vec![vec![0.0; k]; n_ent];
        for i in 0..n {
            for j in 0..k {
                scores[e_idx[i]][j] += resid[i] * x_tilde[(i, j)];
            }
        }
        let mut meat = Matrix::zeros(k, k);
        for u in &scores {
            for a in 0..k {
                for b in 0..k {
                    meat[(a, b)] += u[a] * u[b];
                }
            }
        }
        let factor = (n_ent as f64 / (n_ent - 1) as f64) * ((n - 1) as f64 / df_resid as f64);
        let mut v = xtx_inv.mul(&meat).and_then(|m| m.mul(&xtx_inv)).map_err(|e| e.to_string())?;
        for a in 0..k {
            for b in 0..k {
                v[(a, b)] *= factor;
            }
        }
        (v, n_ent - 1)
    } else {
        let s2 = sse / df_resid as f64;
        let mut v = xtx_inv.clone();
        for a in 0..k {
            for b in 0..k {
                v[(a, b)] *= s2;
            }
        }
        (v, df_resid)
    };

    let mut se = Vec::with_capacity(k);
    let mut t = Vec::with_capacity(k);
    let mut p = Vec::with_capacity(k);
    for j in 0..k {
        let s = vcov[(j, j)].max(0.0).sqrt();
        let tj = if s > 0.0 { beta[j] / s } else { 0.0 };
        let pj = (2.0 * (1.0 - t_cdf(tj.abs(), df_se.max(1) as f64))).clamp(0.0, 1.0);
        se.push(s);
        t.push(tj);
        p.push(pj);
    }
    let out_names: Vec<String> = (0..k).map(|j| names.get(j).cloned().unwrap_or_else(|| format!("x{}", j + 1))).collect();
    Ok(PanelFeResult {
        names: out_names,
        coef: beta,
        se,
        t,
        p,
        within_r2,
        overall_r2,
        f_stat,
        f_p,
        n,
        entities: n_ent,
        times: time_info.map(|(_, nt)| nt),
        df: df_se,
        clustered: cluster_se,
    })
}

// ---- ADF & KPSS Unit-Root / Stationarity Tests -------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrendSpec {
    None,
    Constant,
    ConstantTrend,
}

impl TrendSpec {
    pub fn parse(s: &str) -> Result<TrendSpec, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "n" | "nc" | "none" => Ok(TrendSpec::None),
            "c" | "const" | "constant" | "drift" | "" => Ok(TrendSpec::Constant),
            "ct" | "trend" | "constant+trend" => Ok(TrendSpec::ConstantTrend),
            other => Err(format!("unknown trend '{other}' (use \"n\", \"c\" or \"ct\")")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TrendSpec::None => "n",
            TrendSpec::Constant => "c",
            TrendSpec::ConstantTrend => "ct",
        }
    }
}

#[derive(Clone, Debug)]
pub struct AdfResult {
    pub stat: f64,
    pub p_value: f64,
    pub lags: usize,
    pub n_obs: usize,
    pub trend: TrendSpec,
    pub crit_1: f64,
    pub crit_5: f64,
    pub crit_10: f64,
    pub stationary_5pct: bool,
}

/// MacKinnon (1994/2010) response-surface finite-sample critical values: b_inf + b_1/T + b_2/T^2.
fn mackinnon_cv(trend: TrendSpec, t: f64) -> (f64, f64, f64) {
    let inv = 1.0 / t.max(10.0);
    let inv2 = inv * inv;
    let eval = |c: (f64, f64, f64)| c.0 + c.1 * inv + c.2 * inv2;
    match trend {
        TrendSpec::None => (eval((-2.56574, -2.2358, -3.627)), eval((-1.94100, -0.2686, -3.365)), eval((-1.61682, 0.2656, -2.714))),
        TrendSpec::Constant => (eval((-3.43035, -6.5393, -16.786)), eval((-2.86154, -2.8903, -4.234)), eval((-2.56677, -1.5384, -2.809))),
        TrendSpec::ConstantTrend => (eval((-3.95877, -9.0531, -28.42)), eval((-3.41049, -4.3904, -9.036)), eval((-3.12705, -2.5856, -3.925))),
    }
}

/// Approximate p-value of a Dickey-Fuller statistic: MacKinnon's (1994) response surfaces, a
/// normal probability of a polynomial, one for the lower tail and one for the rest.
fn adf_approx_p(stat: f64, trend: TrendSpec) -> f64 {
    let (lowest, highest, split, small, large) = match trend {
        TrendSpec::None => (-19.04, f64::INFINITY, -1.04, [0.6344, 1.2378, 0.032496], [0.4797, 0.93557, -0.06999, 0.033066]),
        TrendSpec::Constant => (-18.83, 2.74, -1.61, [2.1659, 1.4412, 0.038269], [1.7339, 0.93202, -0.12745, -0.010368]),
        TrendSpec::ConstantTrend => (-16.18, 0.7, -2.89, [3.2512, 1.6047, 0.049588], [2.5261, 0.61654, -0.37956, -0.060285]),
    };
    if stat.is_nan() {
        return f64::NAN;
    }
    if stat <= lowest {
        return 0.0;
    }
    if stat >= highest {
        return 1.0;
    }
    let polynomial = |c: &[f64]| c.iter().rev().fold(0.0, |sum, a| sum * stat + a);
    norm_cdf(if stat <= split { polynomial(&small) } else { polynomial(&large) })
}

/// NaN stands for a period without an observation: regressions that would need it are left out.
fn adf_fit(y: &[f64], lags: usize, trend: TrendSpec) -> Result<(f64, f64, usize), String> {
    let n = y.len();
    if y.iter().filter(|v| !v.is_nan()).count() <= lags + 5 {
        return Err("series too short for ADF test with requested lag order".into());
    }
    let dy: Vec<f64> = (1..n).map(|i| y[i] - y[i - 1]).collect();
    // Observation indices t = lags+1 .. n-1 => dy index = t-1 = lags .. n-2
    let used: Vec<usize> = (lags..dy.len()).filter(|&idx| !y[idx].is_nan() && (0..=lags).all(|l| !dy[idx - l].is_nan())).collect();
    let m = used.len();
    let mut y_reg = Vec::with_capacity(m);
    let mut cols: Vec<Vec<f64>> = Vec::new();
    // Column 0 is ALWAYS y_{t-1} (gamma coefficient)
    let mut y_lag1 = Vec::with_capacity(m);
    for &idx in &used {
        y_reg.push(dy[idx]);
        y_lag1.push(y[idx]); // dy[idx] = y[idx+1] - y[idx], so level lag is y[idx]
    }
    cols.push(y_lag1);
    for l in 1..=lags {
        let mut c = Vec::with_capacity(m);
        for &idx in &used {
            c.push(dy[idx - l]);
        }
        cols.push(c);
    }
    if matches!(trend, TrendSpec::Constant | TrendSpec::ConstantTrend) {
        cols.push(vec![1.0; m]);
    }
    if trend == TrendSpec::ConstantTrend {
        cols.push(used.iter().map(|&idx| (idx - lags + 1) as f64).collect());
    }
    let k = cols.len();
    if m <= k + 1 {
        return Err("insufficient observations for ADF regression".into());
    }
    let mut xm = Matrix::zeros(m, k);
    for (j, col) in cols.iter().enumerate() {
        for (i, &val) in col.iter().enumerate() {
            xm[(i, j)] = val;
        }
    }
    let (xtx_inv, beta, resid) = xtx_inv_and_beta(&xm, &y_reg)?;
    let sse: f64 = resid.iter().map(|e| e * e).sum();
    let s2 = sse / (m - k) as f64;
    let se_gamma = (s2 * xtx_inv[(0, 0)]).max(0.0).sqrt();
    if se_gamma == 0.0 {
        return Err("zero standard error in ADF regression (constant series)".into());
    }
    let tau = beta[0] / se_gamma;
    let aic = m as f64 * (sse / m as f64).max(1e-300).ln() + 2.0 * k as f64;
    Ok((tau, aic, m))
}

/// Augmented Dickey–Fuller unit-root test (`lags = None` selects optimal lag via AIC). NaN marks a
/// period without an observation.
pub fn adf_test(y: &[f64], lags: Option<usize>, trend: TrendSpec) -> Result<AdfResult, String> {
    let n = y.iter().filter(|v| !v.is_nan()).count();
    if n < 8 {
        return Err("ADF test requires at least 8 observations".into());
    }
    let chosen_lags = match lags {
        Some(l) => l,
        None => {
            let max_l = ((12.0 * (n as f64 / 100.0).powf(0.25)).floor() as usize).min(n.saturating_sub(8) / 2);
            let mut best_l = 0usize;
            let mut best_aic = f64::INFINITY;
            for l in 0..=max_l {
                if let Ok((_, aic, _)) = adf_fit(y, l, trend) {
                    if aic < best_aic {
                        best_aic = aic;
                        best_l = l;
                    }
                }
            }
            best_l
        }
    };
    let (stat, _, n_obs) = adf_fit(y, chosen_lags, trend)?;
    let (crit_1, crit_5, crit_10) = mackinnon_cv(trend, n_obs as f64);
    let p_value = adf_approx_p(stat, trend);
    Ok(AdfResult { stat, p_value, lags: chosen_lags, n_obs, trend, crit_1, crit_5, crit_10, stationary_5pct: stat < crit_5 })
}

#[derive(Clone, Debug)]
pub struct KpssResult {
    pub stat: f64,
    pub lags: usize,
    pub n_obs: usize,
    pub trend: TrendSpec,
    pub crit_10: f64,
    pub crit_5: f64,
    pub crit_2_5: f64,
    pub crit_1: f64,
    pub stationary_5pct: bool,
}

/// KPSS stationarity test ($H_0$: level or trend stationary) with Newey–West Bartlett kernel.
pub fn kpss_test(y: &[f64], trend: TrendSpec, lags: Option<usize>) -> Result<KpssResult, String> {
    let n = y.len();
    if n < 6 {
        return Err("KPSS test requires at least 6 observations".into());
    }
    if trend == TrendSpec::None {
        return Err("KPSS test requires trend \"c\" (level) or \"ct\" (trend)".into());
    }
    // Detrend via OLS
    let resid: Vec<f64> = if trend == TrendSpec::Constant {
        let mean = y.iter().sum::<f64>() / n as f64;
        y.iter().map(|v| v - mean).collect()
    } else {
        let mut xm = Matrix::zeros(n, 2);
        for i in 0..n {
            xm[(i, 0)] = 1.0;
            xm[(i, 1)] = (i + 1) as f64;
        }
        let (_, _, r) = xtx_inv_and_beta(&xm, y)?;
        r
    };
    let l = lags.unwrap_or_else(|| ((4.0 * (n as f64 / 100.0).powf(0.25)).floor() as usize).min(n - 2));
    // Partial sums S_t
    let mut s_sq_sum = 0.0;
    let mut acc = 0.0;
    for &e in &resid {
        acc += e;
        s_sq_sum += acc * acc;
    }
    // Newey-West Bartlett long-run variance
    let mut lrv: f64 = resid.iter().map(|e| e * e).sum::<f64>() / n as f64;
    for j in 1..=l {
        let w = 1.0 - j as f64 / (l + 1) as f64;
        let gamma_j: f64 = (j..n).map(|t| resid[t] * resid[t - j]).sum::<f64>() / n as f64;
        lrv += 2.0 * w * gamma_j;
    }
    if !(lrv > 1e-18) {
        return Err("KPSS long-run variance is non-positive (constant series)".into());
    }
    let stat = s_sq_sum / ((n as f64).powi(2) * lrv);
    let (crit_10, crit_5, crit_2_5, crit_1) = match trend {
        TrendSpec::Constant => (0.347, 0.463, 0.574, 0.739),
        TrendSpec::ConstantTrend => (0.119, 0.146, 0.176, 0.216),
        TrendSpec::None => unreachable!(),
    };
    Ok(KpssResult { stat, lags: l, n_obs: n, trend, crit_10, crit_5, crit_2_5, crit_1, stationary_5pct: stat <= crit_5 })
}

// ---- ARIMA(p, d, q) Estimation & Forecasting ---------------------------------------------------

#[derive(Clone, Debug)]
pub struct ArimaResult {
    pub p: usize,
    pub d: usize,
    pub q: usize,
    pub include_mean: bool,
    pub mean_coef: Option<f64>,
    pub mean_se: Option<f64>,
    pub ar: Vec<f64>,
    pub ar_se: Vec<f64>,
    pub ma: Vec<f64>,
    pub ma_se: Vec<f64>,
    pub sigma2: f64,
    pub loglik: f64,
    pub aic: f64,
    pub bic: f64,
    pub n_used: usize,
    /// Multi-step forecasts in original level scale: (point, lower95, upper95)
    pub forecasts: Vec<(f64, f64, f64)>,
}

fn css_residuals(w: &[f64], p: usize, q: usize, include_mean: bool, theta: &[f64]) -> (f64, Vec<f64>) {
    let mut idx = 0;
    let mu = if include_mean {
        let v = theta[0];
        idx = 1;
        v
    } else {
        0.0
    };
    let ar = &theta[idx..idx + p];
    let ma = &theta[idx + p..idx + p + q];

    // Gentle stability penalty if AR/MA roots look explosive (allow stationary higher-order
    // processes like AR(2) phi=[1.5, -0.55] where L1 sum > 2 while all roots stay inside unit circle)
    let ar_abs: f64 = ar.iter().map(|v| v.abs()).sum();
    let ma_abs: f64 = ma.iter().map(|v| v.abs()).sum();
    let ar_cap = if p <= 1 { 0.999 } else { (p as f64 * 1.75).max(3.5) };
    let ma_cap = if q <= 1 { 0.999 } else { (q as f64 * 1.75).max(3.5) };
    let mut penalty = 0.0;
    if p > 0 && ar_abs > ar_cap {
        penalty += 1e6 * (ar_abs - ar_cap).powi(2);
    }
    if q > 0 && ma_abs > ma_cap {
        penalty += 1e6 * (ma_abs - ma_cap).powi(2);
    }

    let n = w.len();
    let mut eps = vec![0.0; n];
    let mut sse = 0.0;
    for t in 0..n {
        let mut pred = mu;
        for i in 0..p {
            if t > i {
                pred += ar[i] * (w[t - 1 - i] - mu);
            }
        }
        for j in 0..q {
            if t > j {
                pred += ma[j] * eps[t - 1 - j];
            }
        }
        let e = w[t] - pred;
        if !e.is_finite() || e.abs() > 1e12 {
            return (1e30, eps);
        }
        eps[t] = e;
        if t >= p {
            sse += e * e;
        }
    }
    (sse + penalty, eps)
}

/// Nelder–Mead + coordinate refinement optimizer for ARIMA CSS objective.
fn minimize_css(w: &[f64], p: usize, q: usize, include_mean: bool, init: Vec<f64>) -> Vec<f64> {
    let dim = init.len();
    if dim == 0 {
        return init;
    }
    let eval = |x: &[f64]| css_residuals(w, p, q, include_mean, x).0;
    let mut simplex: Vec<(Vec<f64>, f64)> = Vec::with_capacity(dim + 1);
    simplex.push((init.clone(), eval(&init)));
    for i in 0..dim {
        let mut v = init.clone();
        v[i] += if v[i].abs() > 1e-4 { 0.1 * v[i].abs() } else { 0.05 };
        let f = eval(&v);
        simplex.push((v, f));
    }
    for _ in 0..2000 {
        simplex.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let spread = (simplex[dim].1 - simplex[0].1).abs();
        if spread < 1e-12 * simplex[0].1.abs().max(1.0) {
            break;
        }
        let mut centroid = vec![0.0; dim];
        for (pt, _) in &simplex[..dim] {
            for j in 0..dim {
                centroid[j] += pt[j] / dim as f64;
            }
        }
        let worst = &simplex[dim].0;
        let xr: Vec<f64> = (0..dim).map(|j| centroid[j] + (centroid[j] - worst[j])).collect();
        let fr = eval(&xr);
        if fr < simplex[0].1 {
            let xe: Vec<f64> = (0..dim).map(|j| centroid[j] + 2.0 * (xr[j] - centroid[j])).collect();
            let fe = eval(&xe);
            simplex[dim] = if fe < fr { (xe, fe) } else { (xr, fr) };
        } else if fr < simplex[dim - 1].1 {
            simplex[dim] = (xr, fr);
        } else {
            let xc: Vec<f64> = if fr < simplex[dim].1 {
                (0..dim).map(|j| centroid[j] + 0.5 * (xr[j] - centroid[j])).collect()
            } else {
                (0..dim).map(|j| centroid[j] + 0.5 * (worst[j] - centroid[j])).collect()
            };
            let fc = eval(&xc);
            if fc < simplex[dim].1 {
                simplex[dim] = (xc, fc);
            } else {
                let best = simplex[0].0.clone();
                for (pt, fv) in simplex.iter_mut().skip(1) {
                    for j in 0..dim {
                        pt[j] = best[j] + 0.5 * (pt[j] - best[j]);
                    }
                    *fv = eval(pt);
                }
            }
        }
    }
    simplex.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    simplex[0].0.clone()
}

/// Fits ARIMA(p, d, q) via Conditional Sum of Squares and computes `horizon`-step level forecasts.
pub fn arima_fit(y: &[f64], p: usize, d: usize, q: usize, horizon: usize, include_mean: bool) -> Result<ArimaResult, String> {
    if p > 6 || d > 2 || q > 6 {
        return Err("ARIMA orders must satisfy p <= 6, d <= 2, q <= 6".into());
    }
    if horizon > 200 {
        return Err("forecast horizon must be <= 200".into());
    }
    let w = diff(y, d, 1)?;
    let n_eff = w.len().saturating_sub(p);
    let n_params = p + q + usize::from(include_mean);
    if n_eff <= n_params + 2 {
        return Err(format!("series too short for ARIMA({p},{d},{q}): need more observations"));
    }

    // Initialize parameters: sample mean + OLS AR(p) + small 0.0 MA(q)
    let mut init = Vec::with_capacity(n_params);
    let w_mean = w.iter().sum::<f64>() / w.len() as f64;
    if include_mean {
        init.push(w_mean);
    }
    if p > 0 {
        let mut x_cols = vec![Vec::with_capacity(n_eff); p];
        let mut y_ar = Vec::with_capacity(n_eff);
        let mu0 = if include_mean { w_mean } else { 0.0 };
        for t in p..w.len() {
            y_ar.push(w[t] - mu0);
            for i in 0..p {
                x_cols[i].push(w[t - 1 - i] - mu0);
            }
        }
        let mut xm = Matrix::zeros(n_eff, p);
        for (j, col) in x_cols.iter().enumerate() {
            for (i, &val) in col.iter().enumerate() {
                xm[(i, j)] = val;
            }
        }
        let ar_init = xtx_inv_and_beta(&xm, &y_ar).map(|(_, b, _)| b).unwrap_or_else(|_| vec![0.1; p]);
        let ar_bound = if p <= 1 { 0.95 } else { 2.5 };
        for v in ar_init {
            init.push(v.clamp(-ar_bound, ar_bound));
        }
    }
    init.resize(init.len() + q, 0.0);

    let opt = if q == 0 && p > 0 {
        // Refine OLS estimate slightly (exact for CSS AR(p))
        minimize_css(&w, p, q, include_mean, init)
    } else {
        minimize_css(&w, p, q, include_mean, init)
    };

    let (_, eps) = css_residuals(&w, p, q, include_mean, &opt);
    // Compute true unpenalized residual sum of squares for sigma², SEs, loglik, AIC and BIC
    let sse: f64 = eps[p..].iter().map(|e| e * e).sum();
    let df = (n_eff - n_params).max(1);
    let sigma2 = (sse / n_eff as f64).max(1e-18);
    let s2_df = (sse / df as f64).max(1e-18);

    // Numerical Gauss-Newton Jacobian J_t = d(eps_t)/d(theta) => Cov(theta) ≈ s2 * (J'J)^{-1}
    let se_vec: Vec<f64> = if n_params > 0 {
        let h = 1e-5;
        let mut jac = Matrix::zeros(n_eff, n_params);
        for j in 0..n_params {
            let mut th_p = opt.clone();
            let mut th_m = opt.clone();
            th_p[j] += h;
            th_m[j] -= h;
            let (_, ep) = css_residuals(&w, p, q, include_mean, &th_p);
            let (_, em) = css_residuals(&w, p, q, include_mean, &th_m);
            for (row, t) in (p..w.len()).enumerate() {
                jac[(row, j)] = (ep[t] - em[t]) / (2.0 * h);
            }
        }
        let jtj = jac.transpose().mul(&jac);
        if let Ok(inv) = jtj.and_then(|m| m.inverse()) {
            (0..n_params).map(|j| (s2_df * inv[(j, j)]).max(0.0).sqrt()).collect()
        } else {
            vec![f64::NAN; n_params]
        }
    } else {
        Vec::new()
    };

    let mut idx = 0;
    let (mean_coef, mean_se) = if include_mean {
        idx = 1;
        (Some(opt[0]), Some(se_vec[0]))
    } else {
        (None, None)
    };
    let ar = opt[idx..idx + p].to_vec();
    let ar_se = se_vec[idx..idx + p].to_vec();
    let ma = opt[idx + p..idx + p + q].to_vec();
    let ma_se = se_vec[idx + p..idx + p + q].to_vec();

    let loglik = -0.5 * (n_eff as f64) * ((2.0 * PI * sigma2).ln() + 1.0);
    let k_ic = (n_params + 1) as f64;
    let aic = -2.0 * loglik + 2.0 * k_ic;
    let bic = -2.0 * loglik + k_ic * (n_eff as f64).ln();

    // Multi-step forecasts in differenced series w, then integrate d times back to original level y
    let mu = mean_coef.unwrap_or(0.0);
    let mut w_ext = w.clone();
    let mut e_ext = eps.clone();
    for _ in 0..horizon {
        let t = w_ext.len();
        let mut pred = mu;
        for i in 0..p {
            if t > i {
                pred += ar[i] * (w_ext[t - 1 - i] - mu);
            }
        }
        for j in 0..q {
            if t > j {
                pred += ma[j] * e_ext[t - 1 - j];
            }
        }
        w_ext.push(pred);
        e_ext.push(0.0);
    }
    let w_fc = &w_ext[w.len()..];

    // Undifference point forecasts back to level y
    let level_fc: Vec<f64> = match d {
        0 => w_fc.to_vec(),
        1 => {
            let mut last = *y.last().unwrap_or(&0.0);
            w_fc.iter()
                .map(|&dw| {
                    last += dw;
                    last
                })
                .collect()
        }
        2 => {
            let d1 = diff(y, 1, 1)?;
            let mut last_d1 = *d1.last().unwrap_or(&0.0);
            let mut last_y = *y.last().unwrap_or(&0.0);
            w_fc.iter()
                .map(|&ddw| {
                    last_d1 += ddw;
                    last_y += last_d1;
                    last_y
                })
                .collect()
        }
        _ => unreachable!(),
    };

    // MA(infinity) psi weights of the integrated AR polynomial (1 - L)^d * phi(L) for 95% PI
    // Expand combined AR polynomial phi_star(L) = 1 - sum_{i=1}^{p+d} a_i L^i
    let mut poly = vec![1.0];
    for &c in &ar {
        poly.push(-c);
    }
    for _ in 0..d {
        let mut next = vec![0.0; poly.len() + 1];
        for (i, &c) in poly.iter().enumerate() {
            next[i] += c;
            next[i + 1] -= c;
        }
        poly = next;
    }
    let ar_star: Vec<f64> = poly.iter().skip(1).map(|c| -c).collect();
    let mut psi = vec![0.0; horizon];
    if horizon > 0 {
        psi[0] = 1.0;
        for h in 1..horizon {
            let mut val = if h <= q { ma[h - 1] } else { 0.0 };
            for (i, &a_i) in ar_star.iter().enumerate() {
                if h > i {
                    val += a_i * psi[h - 1 - i];
                }
            }
            psi[h] = val;
        }
    }
    let mut forecasts = Vec::with_capacity(horizon);
    let mut cum_psi2 = 0.0;
    for (h, &pt) in level_fc.iter().enumerate() {
        cum_psi2 += psi[h] * psi[h];
        let se_h = (sigma2 * cum_psi2).sqrt();
        let half = 1.959_963_984_540_054 * se_h;
        forecasts.push((pt, pt - half, pt + half));
    }

    Ok(ArimaResult { p, d, q, include_mean, mean_coef, mean_se, ar, ar_se, ma, ma_se, sigma2, loglik, aic, bic, n_used: n_eff, forecasts })
}

/// ARIMA by exact maximum likelihood.
#[derive(Clone, Debug)]
pub struct ArimaMl {
    /// mean (when included), AR and MA coefficients, then sigma
    pub b: Vec<f64>,
    /// covariance from the outer product of the gradients
    pub opg: Vec<Vec<f64>>,
    /// covariance from the observed information
    pub oim: Vec<Vec<f64>>,
    pub loglik: f64,
    pub n: usize,
}

/// True when `1 - c1 z - c2 z^2 - ...` has its roots outside the unit circle.
fn roots_outside(c: &[f64]) -> bool {
    let mut a = c.to_vec();
    while let Some(&last) = a.last() {
        if last.abs() >= 1.0 || !last.is_finite() {
            return false;
        }
        let k = a.len() - 1;
        a = (0..k).map(|i| (a[i] + last * a[k - 1 - i]) / (1.0 - last * last)).collect();
    }
    true
}

/// One-step prediction errors of an ARMA process and their variances in units of sigma^2, from the
/// Kalman filter started at the stationary distribution. A NaN is a period without an observation: the
/// state moves on by one step and there is no error for it.
fn arma_innovations(z: &[f64], ar: &[f64], ma: &[f64]) -> Option<(Vec<f64>, Vec<f64>)> {
    let negative: Vec<f64> = ma.iter().map(|m| -m).collect();
    if !roots_outside(ar) || !roots_outside(&negative) {
        return None;
    }
    let r = ar.len().max(ma.len() + 1);
    let phi = |i: usize| ar.get(i).copied().unwrap_or(0.0);
    let load = |i: usize| if i == 0 { 1.0 } else { ma.get(i - 1).copied().unwrap_or(0.0) };
    let product = |a: &[f64], b: &[f64], flip: bool| -> Vec<f64> {
        let mut out = vec![0.0; r * r];
        for i in 0..r {
            for k in 0..r {
                let x = a[i * r + k];
                if x != 0.0 {
                    for j in 0..r {
                        out[i * r + j] += x * if flip { b[j * r + k] } else { b[k * r + j] };
                    }
                }
            }
        }
        out
    };
    // the stationary variance is the sum of T^k R R' T'^k, doubled at each step
    let mut power = vec![0.0; r * r];
    let mut p = vec![0.0; r * r];
    for i in 0..r {
        power[i * r] = phi(i);
        if i + 1 < r {
            power[i * r + i + 1] = 1.0;
        }
        for j in 0..r {
            p[i * r + j] = load(i) * load(j);
        }
    }
    for _ in 0..60 {
        let more = product(&product(&power, &p, false), &power, true);
        p.iter_mut().zip(&more).for_each(|(a, b)| *a += b);
        power = product(&power, &power, false);
        if power.iter().all(|x| x.abs() < 1e-18) {
            break;
        }
    }
    if p.iter().any(|x| !x.is_finite()) || power.iter().any(|x| x.abs() > 1e-6) {
        return None;
    }
    let stationary = p.clone();
    // nothing is known any more after a long stretch without observations
    let mut forgotten = false;
    let mut a = vec![0.0; r];
    let mut gain = vec![0.0; r];
    let (mut errors, mut variances) = (Vec::with_capacity(z.len()), Vec::with_capacity(z.len()));
    let mut steady = 0;
    for &x in z {
        let missing = x.is_nan();
        if missing && forgotten {
            continue;
        }
        let f = p[0];
        let v = if missing { 0.0 } else { x - a[0] };
        if !missing {
            errors.push(v);
            variances.push(f);
        }
        let next = |m: &[f64], i: usize, step: usize, at: usize| phi(i) * m[at] + if i + 1 < r { m[(i + 1) * step + at] } else { 0.0 };
        if missing {
            steady = 0;
        }
        if steady < 3 {
            for i in 0..r {
                gain[i] = if missing { 0.0 } else { (phi(i) * p[0] + if i + 1 < r { p[(i + 1) * r] } else { 0.0 }) / f };
            }
            // T P T' + R R' - K K' F
            let tp: Vec<f64> = (0..r * r).map(|ij| next(&p, ij / r, r, ij % r)).collect();
            for i in 0..r {
                for j in 0..r {
                    let tpt = tp[i * r] * phi(j) + if j + 1 < r { tp[i * r + j + 1] } else { 0.0 };
                    p[i * r + j] = tpt + load(i) * load(j) - gain[i] * gain[j] * f;
                }
            }
            steady = if !missing && (p[0] - f).abs() < 1e-14 && (f - 1.0).abs() < 1e-12 { steady + 1 } else { 0 };
        }
        let first = a[0];
        for i in 0..r {
            a[i] = phi(i) * first + if i + 1 < r { a[i + 1] } else { 0.0 } + gain[i] * v;
        }
        forgotten = missing && a.iter().all(|x| x.abs() < 1e-17) && p.iter().zip(&stationary).all(|(x, y)| (x - y).abs() < 1e-16 * (1.0 + y.abs()));
    }
    (variances.iter().all(|f| *f > 0.0) && errors.iter().all(|v| v.is_finite())).then_some((errors, variances))
}

/// Fits ARIMA(p, d, q) by exact (unconditional) maximum likelihood, the default of Stata's `arima`.
/// NaN marks a period without an observation.
pub fn arima_ml(y: &[f64], p: usize, d: usize, q: usize, include_mean: bool) -> Result<ArimaMl, String> {
    if p > 6 || d > 2 || q > 6 {
        return Err("ARIMA orders must satisfy p <= 6, d <= 2, q <= 6".into());
    }
    let w = diff(y, d, 1)?;
    let observed: Vec<f64> = w.iter().copied().filter(|v| !v.is_nan()).collect();
    let n = observed.len();
    let m = usize::from(include_mean);
    let k = m + p + q;
    if n <= k + 1 {
        return Err(format!("series too short for ARIMA({p},{d},{q}): need more observations"));
    }
    let mean = observed.iter().sum::<f64>() / n as f64;
    let center = if include_mean { mean } else { 0.0 };
    let scale = (observed.iter().map(|x| (x - center) * (x - center)).sum::<f64>() / n as f64).sqrt();
    if !(scale.is_finite() && scale > 1e-12 * mean.abs()) || scale == 0.0 {
        return Err("the series does not vary".into());
    }
    // in units of the spread around the mean every parameter is of the order of one
    let z: Vec<f64> = w.iter().map(|x| (x - center) / scale).collect();
    let nf = n as f64;
    let filter = |x: &[f64]| {
        let mu = if include_mean { x[0] } else { 0.0 };
        arma_innovations(&z.iter().map(|v| v - mu).collect::<Vec<_>>(), &x[m..m + p], &x[m + p..m + p + q])
    };
    let spread = |v: &[f64], f: &[f64]| v.iter().zip(f).map(|(v, f)| v * v / f).sum::<f64>() / nf;
    // minus the log likelihood per observation, without its constants
    let objective = |x: &[f64]| filter(x).map_or(f64::INFINITY, |(v, f)| 0.5 * spread(&v, &f).ln() + 0.5 * f.iter().map(|f| f.ln()).sum::<f64>() / nf);
    let gradient = |x: &[f64]| -> Vec<f64> {
        (0..k)
            .map(|i| {
                let h = 1e-5;
                let at = |s: f64| {
                    let mut t = x.to_vec();
                    t[i] += s;
                    objective(&t)
                };
                match (at(h), at(-h)) {
                    (a, b) if a.is_finite() && b.is_finite() => (a - b) / (2.0 * h),
                    (a, _) if a.is_finite() => (a - objective(x)) / h,
                    (_, b) if b.is_finite() => (objective(x) - b) / h,
                    _ => 0.0,
                }
            })
            .collect()
    };
    // from the conditional estimates (drawn in until stationary) and from white noise
    let mut starts = vec![vec![0.0; k]];
    if let Ok(css) = arima_fit(&observed, p, 0, q, 0, include_mean) {
        let mut x: Vec<f64> = css.mean_coef.iter().map(|c| (c - center) / scale).chain(css.ar).chain(css.ma).collect();
        while !objective(&x).is_finite() && x[m..].iter().any(|v| v.abs() > 1e-3) {
            x[m..].iter_mut().for_each(|v| *v *= 0.9);
        }
        starts.push(x);
    }
    let mut best: Option<(f64, Vec<f64>)> = None;
    for mut x in starts {
        let mut fx = objective(&x);
        if !fx.is_finite() {
            continue;
        }
        let mut g = gradient(&x);
        let unit = || (0..k).map(|i| (0..k).map(|j| f64::from(u8::from(i == j))).collect::<Vec<f64>>()).collect::<Vec<_>>();
        let mut h = unit();
        for round in 0..500 {
            let mut step: Vec<f64> = h.iter().map(|r| -r.iter().zip(&g).map(|(a, b)| a * b).sum::<f64>()).collect();
            let mut slope: f64 = step.iter().zip(&g).map(|(a, b)| a * b).sum();
            if slope >= 0.0 {
                h = unit();
                step = g.iter().map(|v| -v).collect();
                slope = -g.iter().map(|v| v * v).sum::<f64>();
            }
            let mut t = 1.0;
            let mut found = None;
            for _ in 0..60 {
                let next: Vec<f64> = x.iter().zip(&step).map(|(a, s)| a + t * s).collect();
                let f = objective(&next);
                if f <= fx + 1e-4 * t * slope {
                    found = Some((next, f));
                    break;
                }
                t *= 0.5;
            }
            let Some((next, f)) = found else {
                if round > 0 && h != unit() {
                    h = unit();
                    continue;
                }
                break;
            };
            let new = gradient(&next);
            let s: Vec<f64> = next.iter().zip(&x).map(|(a, b)| a - b).collect();
            let u: Vec<f64> = new.iter().zip(&g).map(|(a, b)| a - b).collect();
            let su: f64 = s.iter().zip(&u).map(|(a, b)| a * b).sum();
            if su > 1e-18 {
                let hu: Vec<f64> = h.iter().map(|r| r.iter().zip(&u).map(|(a, b)| a * b).sum()).collect();
                let uhu: f64 = u.iter().zip(&hu).map(|(a, b)| a * b).sum();
                for i in 0..k {
                    for j in 0..k {
                        h[i][j] += (1.0 + uhu / su) * s[i] * s[j] / su - (hu[i] * s[j] + s[i] * hu[j]) / su;
                    }
                }
            }
            let small = s.iter().all(|v| v.abs() < 1e-9) || new.iter().all(|v| v.abs() < 1e-9);
            (x, fx, g) = (next, f, new);
            if small {
                break;
            }
        }
        if best.as_ref().is_none_or(|b| fx < b.0) {
            best = Some((fx, x));
        }
    }
    let (_, x) = best.ok_or("the likelihood has no maximum with a stationary AR and an invertible MA part")?;
    let (v, f) = filter(&x).ok_or("the estimates are not stationary")?;
    let sigma = spread(&v, &f).sqrt();
    let mut theta = x;
    theta.push(sigma);

    // log likelihood of each observation, given those before it
    let each = |t: &[f64]| -> Option<Vec<f64>> {
        let (v, f) = filter(&t[..k])?;
        let s2 = t[k] * t[k];
        Some(v.iter().zip(&f).map(|(v, f)| -0.5 * ((2.0 * PI * s2 * f).ln() + v * v / (s2 * f))).collect())
    };
    let shifted = |changes: &[(usize, f64)]| {
        let mut t = theta.clone();
        changes.iter().for_each(|&(i, h)| t[i] += h);
        each(&t)
    };
    let invert = |m: &Matrix| -> Vec<Vec<f64>> {
        // blank standard errors where the information is singular, as at the edge of the region
        let inverse = m.inverse().ok().filter(|v| (0..=k).all(|i| v[(i, i)] > 0.0 && v[(i, i)].is_finite()));
        let unit = |i: usize| if (include_mean && i == 0) || i == k { scale } else { 1.0 };
        (0..=k).map(|i| (0..=k).map(|j| inverse.as_ref().map_or(f64::NAN, |v| v[(i, j)] * unit(i) * unit(j))).collect()).collect()
    };
    let h = 1e-5;
    let scores: Option<Vec<Vec<f64>>> =
        (0..=k).map(|i| Some(shifted(&[(i, h)])?.iter().zip(&shifted(&[(i, -h)])?).map(|(a, b)| (a - b) / (2.0 * h)).collect())).collect();
    let mut outer = Matrix::zeros(k + 1, k + 1);
    (0..=k).for_each(|i| (0..=k).for_each(|j| outer[(i, j)] = f64::NAN));
    let mut information = outer.clone();
    if let Some(g) = scores {
        let h = 1e-4;
        for i in 0..=k {
            for j in 0..=k {
                outer[(i, j)] = g[i].iter().zip(&g[j]).map(|(a, b)| a * b).sum();
                let total = |a: f64, b: f64| shifted(&[(i, a), (j, b)]).map_or(f64::NAN, |l| l.iter().sum::<f64>());
                information[(i, j)] = -(total(h, h) - total(h, -h) - total(-h, h) + total(-h, -h)) / (4.0 * h * h);
            }
        }
    }
    let loglik = each(&theta).ok_or("the estimates are not stationary")?.iter().sum::<f64>() - nf * scale.ln();
    let mut b = theta;
    if include_mean {
        b[0] = b[0] * scale + center;
    }
    b[k] *= scale;
    Ok(ArimaMl { b, opg: invert(&outer), oim: invert(&information), loglik, n })
}

/// Two-sided normal p-value helper (re-exported for tests/reporting).
pub fn normal_p_two_sided(z: f64) -> f64 {
    (2.0 * (1.0 - norm_cdf(z.abs()))).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hp_filter_recovers_linear_trend_exactly() {
        // Pure linear trend has zero second difference => cycle must be ~0!
        let y: Vec<f64> = (0..40).map(|t| 10.0 + 2.5 * t as f64).collect();
        let (trend, cycle) = hp_filter(&y, 1600.0).unwrap();
        for (a, b) in y.iter().zip(&trend) {
            assert!((a - b).abs() < 1e-9, "{a} vs {b}");
        }
        assert!(cycle.iter().all(|c| c.abs() < 1e-9));

        // Linear trend + sine wave: HP filter separates smooth trend and oscillating cycle
        let y2: Vec<f64> = (0..60).map(|t| 100.0 + 0.5 * t as f64 + 3.0 * (0.7 * t as f64).sin()).collect();
        let (tr2, cy2) = hp_filter(&y2, 1600.0).unwrap();
        assert_eq!(tr2.len(), 60);
        let cy_mean = cy2.iter().sum::<f64>() / cy2.len() as f64;
        assert!(cy_mean.abs() < 0.2, "cycle mean should be ~0, got {cy_mean}");
    }

    #[test]
    fn adf_and_kpss_distinguish_stationary_vs_random_walk() {
        // Stationary oscillating AR(1) with phi = -0.3 around 0
        let mut stat = vec![0.0; 80];
        for t in 1..80 {
            let shock = ((t * 37 % 17) as f64 - 8.0) / 8.0;
            stat[t] = -0.3 * stat[t - 1] + shock;
        }
        let adf_s = adf_test(&stat, Some(0), TrendSpec::Constant).unwrap();
        assert!(adf_s.stationary_5pct, "stationary series should reject unit root: {adf_s:?}");
        let kpss_s = kpss_test(&stat, TrendSpec::Constant, None).unwrap();
        assert!(kpss_s.stationary_5pct, "stationary series should pass KPSS: {kpss_s:?}");

        // Trending random-walk-like cumulative sum
        let mut rw = Vec::with_capacity(80);
        let mut v = 0.0;
        for t in 0..80 {
            v += 1.0 + 0.5 * ((t * 13 % 7) as f64 - 3.0);
            rw.push(v);
        }
        let kpss_rw = kpss_test(&rw, TrendSpec::Constant, None).unwrap();
        assert!(!kpss_rw.stationary_5pct, "drifting cumulative sum should fail level KPSS: {kpss_rw:?}");
    }

    #[test]
    fn hc_and_cluster_se_match_ols_beta_and_scale_correctly() {
        let x: Vec<f64> = (1..=20).map(|i| i as f64).collect();
        let y: Vec<f64> = x.iter().enumerate().map(|(i, &xi)| 2.0 + 3.0 * xi + if i % 2 == 0 { 0.5 } else { -0.5 } * (xi / 5.0)).collect();
        let hc0 = regress_hc(&y, std::slice::from_ref(&x), &["x".into()], HcType::Hc0, true).unwrap();
        let hc1 = regress_hc(&y, std::slice::from_ref(&x), &["x".into()], HcType::Hc1, true).unwrap();
        let hc3 = regress_hc(&y, std::slice::from_ref(&x), &["x".into()], HcType::Hc3, true).unwrap();
        assert!((hc1.coef[1] - 3.0).abs() < 0.05);
        assert!(hc1.se[1] > hc0.se[1] && hc3.se[1] > hc0.se[1]);

        let clusters: Vec<String> = (0..20).map(|i| format!("g{}", i / 4)).collect();
        let cl = regress_cluster(&y, &[x], &clusters, &["x".into()], true).unwrap();
        assert_eq!(cl.groups, Some(5));
        assert!((cl.coef[1] - hc1.coef[1]).abs() < 1e-12);
    }

    #[test]
    fn panel_fe_eliminates_entity_effects_and_recovers_slope() {
        // y_it = alpha_i + gamma_t + 2.5 * x_it + small noise
        let mut y = Vec::new();
        let mut x = Vec::new();
        let mut ent = Vec::new();
        let mut time = Vec::new();
        for i in 0..6 {
            let alpha = (i as f64) * 10.0;
            for t in 0..5 {
                let gamma = (t as f64) * 4.0;
                let xi = (i as f64) * 3.0 + (t as f64) * 1.2 + ((i * t) as f64) * 0.4;
                let noise = if (i + 2 * t) % 3 == 0 { 0.01 } else { -0.005 };
                y.push(alpha + gamma + 2.5 * xi + noise);
                x.push(xi);
                ent.push(format!("firm_{i}"));
                time.push(format!("202{t}"));
            }
        }
        let fe2 = panel_fe(&y, &[x.clone()], &ent, Some(&time), true, &["x".into()]).unwrap();
        assert!((fe2.coef[0] - 2.5).abs() < 0.02, "2-way FE slope={}", fe2.coef[0]);
        assert!(fe2.within_r2 > 0.99);

        // One-way panel without time effect
        let y1: Vec<f64> = (0..30).map(|idx| ((idx / 5) as f64) * 10.0 + 2.5 * x[idx]).collect();
        let fe1 = panel_fe(&y1, &[x], &ent, None, true, &["x".into()]).unwrap();
        assert!((fe1.coef[0] - 2.5).abs() < 1e-9, "1-way FE slope={}", fe1.coef[0]);
    }

    /// The exact likelihood of an AR(1) and an MA(1) written out, against the Kalman filter.
    #[test]
    fn exact_arima_maximizes_the_full_likelihood() {
        let mut seed = 7u64;
        let mut noise = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5
        };
        let mut y = vec![10.0];
        for t in 1..60 {
            y.push(10.0 + 0.6 * (y[t - 1] - 10.0) + noise());
        }
        let fit = arima_ml(&y, 1, 0, 0, true).unwrap();
        let ar1 = |b: &[f64]| {
            let (m, a, s2) = (b[0], b[1], b[2] * b[2]);
            let rest: f64 = y.windows(2).map(|w| (w[1] - m - a * (w[0] - m)).powi(2)).sum();
            -0.5 * (60.0 * (2.0 * PI * s2).ln() - (1.0 - a * a).ln() + ((1.0 - a * a) * (y[0] - m).powi(2) + rest) / s2)
        };
        assert!((ar1(&fit.b) - fit.loglik).abs() < 1e-9, "{} {}", ar1(&fit.b), fit.loglik);
        for i in 0..3 {
            for h in [-1e-4, 1e-4] {
                let mut b = fit.b.clone();
                b[i] += h;
                assert!(ar1(&b) < fit.loglik, "parameter {i}");
            }
        }
        assert!((0..3).all(|i| fit.opg[i][i] > 0.0 && (fit.opg[i][i] / fit.oim[i][i]).ln().abs() < 1.0));

        // MA(1): the covariance matrix is tridiagonal, so its determinant follows a recursion
        let e: Vec<f64> = (0..41).map(|_| noise()).collect();
        let x: Vec<f64> = e.windows(2).map(|w| w[1] + 0.5 * w[0]).collect();
        let fit = arima_ml(&x, 0, 0, 1, false).unwrap();
        let ma1 = |t: f64, s: f64| {
            let (mut f, mut v, mut l) = (1.0 + t * t, x[0], 0.0);
            for i in 0..x.len() {
                l -= 0.5 * ((2.0 * PI * s * s * f).ln() + v * v / (s * s * f));
                if i + 1 < x.len() {
                    (v, f) = (x[i + 1] - t / f * v, 1.0 + t * t - t * t / f);
                }
            }
            l
        };
        assert!((ma1(fit.b[0], fit.b[1]) - fit.loglik).abs() < 1e-9);
        assert!([(1e-4, 0.0), (-1e-4, 0.0), (0.0, 1e-4), (0.0, -1e-4)].iter().all(|(a, b)| ma1(fit.b[0] + a, fit.b[1] + b) < fit.loglik));

        for (p, d, q) in [(2, 0, 1), (0, 1, 1), (1, 1, 1), (3, 0, 2), (0, 0, 0)] {
            let fit = arima_ml(&y, p, d, q, d == 0).unwrap();
            assert!(fit.loglik.is_finite() && fit.b.len() == p + q + 1 + usize::from(d == 0), "{p} {d} {q}");
        }
        assert!(arima_ml(&[1.0; 30], 1, 0, 0, true).is_err());
        assert!(arima_ml(&[1.0, 2.0, 1.5], 1, 0, 0, true).is_err());
    }

    #[test]
    fn arima_estimates_ar1_and_forecasts() {
        // Deterministic AR(1) with phi = 0.7 around mean 10
        let mut y = vec![10.0; 60];
        for t in 1..60 {
            let eps = ((t * 29 % 19) as f64 - 9.0) * 0.08;
            y[t] = 3.0 + 0.7 * y[t - 1] + eps;
        }
        let fit = arima_fit(&y, 1, 0, 0, 4, true).unwrap();
        assert!((fit.ar[0] - 0.7).abs() < 0.25, "ar1={:?}", fit.ar);
        assert_eq!(fit.forecasts.len(), 4);
        assert!(fit.forecasts[0].1 < fit.forecasts[0].0 && fit.forecasts[0].0 < fit.forecasts[0].2);

        // Stationary AR(2) with |phi1| + |phi2| = 1.95 (phi1=1.4, phi2=-0.55, roots inside unit circle)
        // using uncorrelated xorshift innovations — verifies unpenalized sigma2/AIC and accurate AR(2) recovery
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut y2 = vec![0.0; 120];
        for t in 2..120 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let eps = ((state % 2001) as f64 / 1000.0 - 1.0) * 0.5;
            y2[t] = 1.4 * y2[t - 1] - 0.55 * y2[t - 2] + eps;
        }
        let fit2 = arima_fit(&y2, 2, 0, 0, 3, false).unwrap();
        assert!(fit2.sigma2 < 1.0 && fit2.aic.is_finite() && fit2.bic.is_finite(), "sigma2={} aic={}", fit2.sigma2, fit2.aic);
        assert!((fit2.ar[0] - 1.4).abs() < 0.20 && (fit2.ar[1] + 0.55).abs() < 0.20, "ar2={:?}", fit2.ar);
    }
}
