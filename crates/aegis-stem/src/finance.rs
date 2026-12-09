//! Quantitative finance: Black–Scholes(-Merton) prices and Greeks, implied volatility,
//! binomial (American) trees, Monte Carlo pricing of European and Asian options, geometric
//! Brownian motion paths, Value-at-Risk / CVaR, and Markowitz efficient frontiers.

use crate::linalg::Matrix;
use crate::montecarlo::parallel_samples;
use crate::rng::Rng;
use crate::special::{norm_cdf, norm_inv, norm_pdf};
use crate::stats::{percentile_sorted, summarize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKind {
    Call,
    Put,
}

impl OptionKind {
    pub fn parse(s: &str) -> Option<OptionKind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "c" | "call" | "콜" => Some(OptionKind::Call),
            "p" | "put" | "풋" => Some(OptionKind::Put),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Greeks {
    pub price: f64,
    pub delta: f64,
    pub gamma: f64,
    /// per 1.00 change of volatility
    pub vega: f64,
    /// per year
    pub theta: f64,
    /// per 1.00 change of the rate
    pub rho: f64,
}

/// Black–Scholes–Merton with continuous dividend yield `q`.
pub fn black_scholes(kind: OptionKind, s: f64, k: f64, t: f64, r: f64, sigma: f64, q: f64) -> Result<Greeks, String> {
    if s <= 0.0 || k <= 0.0 {
        return Err("spot and strike must be > 0".into());
    }
    if t < 0.0 || sigma < 0.0 {
        return Err("time and volatility must be >= 0".into());
    }
    if t == 0.0 || sigma == 0.0 {
        // Deterministic forward
        let fwd = s * ((r - q) * t).exp();
        let df = (-r * t).exp();
        let intrinsic = match kind {
            OptionKind::Call => (fwd - k).max(0.0) * df,
            OptionKind::Put => (k - fwd).max(0.0) * df,
        };
        let itm = match kind {
            OptionKind::Call => fwd > k,
            OptionKind::Put => fwd < k,
        };
        let delta = if itm { (if kind == OptionKind::Call { 1.0 } else { -1.0 }) * (-q * t).exp() } else { 0.0 };
        return Ok(Greeks { price: intrinsic, delta, gamma: 0.0, vega: 0.0, theta: 0.0, rho: 0.0 });
    }
    let sq = t.sqrt();
    let d1 = ((s / k).ln() + (r - q + 0.5 * sigma * sigma) * t) / (sigma * sq);
    let d2 = d1 - sigma * sq;
    let dq = (-q * t).exp();
    let dr = (-r * t).exp();
    let pdf = norm_pdf(d1);
    let gamma = dq * pdf / (s * sigma * sq);
    let vega = s * dq * pdf * sq;
    Ok(match kind {
        OptionKind::Call => Greeks {
            price: s * dq * norm_cdf(d1) - k * dr * norm_cdf(d2),
            delta: dq * norm_cdf(d1),
            gamma,
            vega,
            theta: -s * dq * pdf * sigma / (2.0 * sq) - r * k * dr * norm_cdf(d2) + q * s * dq * norm_cdf(d1),
            rho: k * t * dr * norm_cdf(d2),
        },
        OptionKind::Put => Greeks {
            price: k * dr * norm_cdf(-d2) - s * dq * norm_cdf(-d1),
            delta: -dq * norm_cdf(-d1),
            gamma,
            vega,
            theta: -s * dq * pdf * sigma / (2.0 * sq) + r * k * dr * norm_cdf(-d2) - q * s * dq * norm_cdf(-d1),
            rho: -k * t * dr * norm_cdf(-d2),
        },
    })
}

/// Implied volatility from a market price (Newton with bisection safeguard).
pub fn implied_vol(kind: OptionKind, price: f64, s: f64, k: f64, t: f64, r: f64, q: f64) -> Result<f64, String> {
    let lo_p = black_scholes(kind, s, k, t, r, 1e-9, q)?.price;
    let hi_p = black_scholes(kind, s, k, t, r, 10.0, q)?.price;
    if !(price > lo_p - 1e-12 && price < hi_p) {
        return Err(format!("price {price} is outside the no-arbitrage range ({lo_p:.6}, {hi_p:.6})"));
    }
    let (mut lo, mut hi) = (1e-9, 10.0);
    let mut v = 0.2;
    for _ in 0..200 {
        let g = black_scholes(kind, s, k, t, r, v, q)?;
        let diff = g.price - price;
        if diff.abs() < 1e-12 * price.max(1.0) {
            return Ok(v);
        }
        if diff > 0.0 {
            hi = v;
        } else {
            lo = v;
        }
        let nv = if g.vega > 1e-12 { v - diff / g.vega } else { f64::NAN };
        v = if nv.is_finite() && nv > lo && nv < hi { nv } else { 0.5 * (lo + hi) };
    }
    Ok(v)
}

/// Cox–Ross–Rubinstein binomial tree; `american` allows early exercise.
pub fn binomial(kind: OptionKind, s: f64, k: f64, t: f64, r: f64, sigma: f64, q: f64, steps: usize, american: bool) -> Result<f64, String> {
    if steps == 0 || steps > 100_000 {
        return Err("steps must be 1..100000".into());
    }
    if s <= 0.0 || k <= 0.0 || t <= 0.0 || sigma <= 0.0 {
        return Err("spot, strike, time and volatility must be > 0".into());
    }
    let dt = t / steps as f64;
    let u = (sigma * dt.sqrt()).exp();
    let d = 1.0 / u;
    let p = (((r - q) * dt).exp() - d) / (u - d);
    if !(0.0..=1.0).contains(&p) {
        return Err("time step too large for these parameters (risk-neutral probability outside [0,1])".into());
    }
    let disc = (-r * dt).exp();
    let payoff = |st: f64| match kind {
        OptionKind::Call => (st - k).max(0.0),
        OptionKind::Put => (k - st).max(0.0),
    };
    let mut v: Vec<f64> = (0..=steps).map(|j| payoff(s * u.powi(j as i32) * d.powi((steps - j) as i32))).collect();
    for i in (0..steps).rev() {
        for j in 0..=i {
            let cont = disc * (p * v[j + 1] + (1.0 - p) * v[j]);
            v[j] = if american { cont.max(payoff(s * u.powi(j as i32) * d.powi((i - j) as i32))) } else { cont };
        }
    }
    Ok(v[0])
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct McPrice {
    pub price: f64,
    pub se: f64,
    pub ci95: (f64, f64),
}

/// Monte Carlo European option with antithetic variates.
pub fn mc_european(kind: OptionKind, s: f64, k: f64, t: f64, r: f64, sigma: f64, q: f64, n: usize, seed: u64) -> Result<McPrice, String> {
    if n < 2 {
        return Err("need at least 2 samples".into());
    }
    let drift = (r - q - 0.5 * sigma * sigma) * t;
    let vol = sigma * t.sqrt();
    let disc = (-r * t).exp();
    let payoff = move |st: f64| match kind {
        OptionKind::Call => (st - k).max(0.0),
        OptionKind::Put => (k - st).max(0.0),
    };
    let samples = parallel_samples(n, seed, |rng, out| {
        for o in out.iter_mut() {
            let z = rng.normal();
            let a = payoff(s * (drift + vol * z).exp());
            let b = payoff(s * (drift - vol * z).exp());
            *o = disc * 0.5 * (a + b);
        }
    });
    let sm = summarize(&samples);
    Ok(McPrice { price: sm.mean, se: sm.se, ci95: (sm.mean - 1.96 * sm.se, sm.mean + 1.96 * sm.se) })
}

/// Monte Carlo arithmetic-average Asian option (fixed strike, `fixings` equally spaced dates).
pub fn mc_asian(kind: OptionKind, s: f64, k: f64, t: f64, r: f64, sigma: f64, q: f64, fixings: usize, n: usize, seed: u64) -> Result<McPrice, String> {
    if fixings == 0 || fixings > 10_000 {
        return Err("fixings must be 1..10000".into());
    }
    let dt = t / fixings as f64;
    let drift = (r - q - 0.5 * sigma * sigma) * dt;
    let vol = sigma * dt.sqrt();
    let disc = (-r * t).exp();
    let samples = parallel_samples(n, seed, |rng, out| {
        for o in out.iter_mut() {
            let (mut x, mut y, mut sa, mut sb) = (s, s, 0.0, 0.0);
            for _ in 0..fixings {
                let z = rng.normal();
                x *= (drift + vol * z).exp();
                y *= (drift - vol * z).exp();
                sa += x;
                sb += y;
            }
            let (aa, ab) = (sa / fixings as f64, sb / fixings as f64);
            let pay = |avg: f64| match kind {
                OptionKind::Call => (avg - k).max(0.0),
                OptionKind::Put => (k - avg).max(0.0),
            };
            *o = disc * 0.5 * (pay(aa) + pay(ab));
        }
    });
    let sm = summarize(&samples);
    Ok(McPrice { price: sm.mean, se: sm.se, ci95: (sm.mean - 1.96 * sm.se, sm.mean + 1.96 * sm.se) })
}

/// Geometric Brownian motion paths (rows = time steps 0..=steps, columns = paths).
pub fn gbm_paths(s0: f64, mu: f64, sigma: f64, t: f64, steps: usize, paths: usize, seed: u64) -> Vec<Vec<f64>> {
    let dt = t / steps.max(1) as f64;
    let mut grid = vec![vec![0.0; paths]; steps + 1];
    for p in 0..paths {
        let mut r = Rng::new(seed ^ (p as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut x = s0;
        grid[0][p] = x;
        for row in grid.iter_mut().skip(1) {
            x *= ((mu - 0.5 * sigma * sigma) * dt + sigma * dt.sqrt() * r.normal()).exp();
            row[p] = x;
        }
    }
    grid
}

#[derive(Debug, Clone, PartialEq)]
pub struct VarResult {
    /// Loss threshold not exceeded with probability `confidence` (positive = loss)
    pub var: f64,
    /// Expected loss beyond VaR (expected shortfall)
    pub cvar: f64,
    pub mean: f64,
    pub sd: f64,
}

/// Parametric (variance–covariance) VaR of a portfolio value with weights `w` (money amounts),
/// expected returns `mu` and covariance `cov` over the horizon.
pub fn var_parametric(w: &[f64], mu: &[f64], cov: &Matrix, confidence: f64) -> Result<VarResult, String> {
    check_portfolio(w, mu, cov)?;
    let m: f64 = w.iter().zip(mu).map(|(a, b)| a * b).sum();
    let cw = cov.mul_vec(w).map_err(|e| e.to_string())?;
    let var_p: f64 = w.iter().zip(&cw).map(|(a, b)| a * b).sum();
    let sd = var_p.max(0.0).sqrt();
    let z = norm_inv(confidence);
    let var = -(m - z * sd);
    let cvar = -(m - sd * norm_pdf(z) / (1.0 - confidence));
    Ok(VarResult { var, cvar, mean: m, sd })
}

/// Monte Carlo VaR with correlated normal returns (Cholesky of the covariance).
pub fn var_monte_carlo(w: &[f64], mu: &[f64], cov: &Matrix, confidence: f64, n: usize, seed: u64) -> Result<VarResult, String> {
    check_portfolio(w, mu, cov)?;
    let l = cov.cholesky().map_err(|e| e.to_string())?;
    let k = w.len();
    let pnl = parallel_samples(n, seed, |rng, out| {
        let mut z = vec![0.0; k];
        for o in out.iter_mut() {
            for zi in z.iter_mut() {
                *zi = rng.normal();
            }
            let mut v = 0.0;
            for i in 0..k {
                let mut ri = mu[i];
                for j in 0..=i {
                    ri += l[(i, j)] * z[j];
                }
                v += w[i] * ri;
            }
            *o = v;
        }
    });
    Ok(var_from_pnl(&pnl, confidence))
}

/// Historical VaR from a profit-and-loss series.
pub fn var_from_pnl(pnl: &[f64], confidence: f64) -> VarResult {
    let mut s = pnl.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let q = percentile_sorted(&s, 1.0 - confidence);
    let tail: Vec<f64> = s.iter().copied().filter(|v| *v <= q).collect();
    let cvar = if tail.is_empty() { -q } else { -tail.iter().sum::<f64>() / tail.len() as f64 };
    let sm = summarize(&s);
    VarResult { var: -q, cvar, mean: sm.mean, sd: sm.sd }
}

fn check_portfolio(w: &[f64], mu: &[f64], cov: &Matrix) -> Result<(), String> {
    if w.len() != mu.len() || cov.rows != w.len() || cov.cols != w.len() {
        return Err(format!("{} weights, {} returns and a {}x{} covariance do not match", w.len(), mu.len(), cov.rows, cov.cols));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct FrontierPoint {
    pub ret: f64,
    pub risk: f64,
    pub weights: Vec<f64>,
}

/// Markowitz efficient frontier (fully invested, shorting allowed, closed form): `points`
/// target returns between the minimum-variance portfolio and `max_ret` (default: the largest
/// single-asset return).
pub fn efficient_frontier(mu: &[f64], cov: &Matrix, points: usize, max_ret: Option<f64>) -> Result<Vec<FrontierPoint>, String> {
    let n = mu.len();
    if cov.rows != n || cov.cols != n || n < 2 {
        return Err("need at least 2 assets with a matching covariance matrix".into());
    }
    let inv = cov.inverse().map_err(|e| format!("covariance: {e}"))?;
    let ones = vec![1.0; n];
    let inv1 = inv.mul_vec(&ones).map_err(|e| e.to_string())?;
    let invm = inv.mul_vec(mu).map_err(|e| e.to_string())?;
    let a: f64 = inv1.iter().sum();
    let b: f64 = invm.iter().sum();
    let c: f64 = mu.iter().zip(&invm).map(|(x, y)| x * y).sum();
    let d = a * c - b * b;
    if d.abs() < 1e-18 {
        return Err("all assets have the same expected return".into());
    }
    let r_min = b / a;
    let r_max = max_ret.unwrap_or_else(|| mu.iter().copied().fold(f64::NEG_INFINITY, f64::max)).max(r_min);
    let points = points.clamp(2, 10_000);
    Ok((0..points)
        .map(|i| {
            let r = r_min + (r_max - r_min) * i as f64 / (points - 1) as f64;
            let lam = (c - b * r) / d;
            let gam = (a * r - b) / d;
            let w: Vec<f64> = (0..n).map(|j| lam * inv1[j] + gam * invm[j]).collect();
            let risk = ((a * r * r - 2.0 * b * r + c) / d).max(0.0).sqrt();
            FrontierPoint { ret: r, risk, weights: w }
        })
        .collect())
}

/// Tangency (maximum Sharpe ratio) portfolio; `long_only` uses projected gradient ascent.
pub fn max_sharpe(mu: &[f64], cov: &Matrix, rf: f64, long_only: bool) -> Result<FrontierPoint, String> {
    let n = mu.len();
    if cov.rows != n || cov.cols != n {
        return Err("covariance size does not match the returns".into());
    }
    let excess: Vec<f64> = mu.iter().map(|m| m - rf).collect();
    let stats = |w: &[f64]| -> (f64, f64) {
        let r: f64 = w.iter().zip(mu).map(|(a, b)| a * b).sum();
        let cw = cov.mul_vec(w).unwrap_or_default();
        let v: f64 = w.iter().zip(&cw).map(|(a, b)| a * b).sum();
        (r, v.max(0.0).sqrt())
    };
    if !long_only {
        let z = cov.inverse().map_err(|e| e.to_string())?.mul_vec(&excess).map_err(|e| e.to_string())?;
        let s: f64 = z.iter().sum();
        if s.abs() < 1e-15 {
            return Err("no tangency portfolio (excess returns orthogonal)".into());
        }
        let w: Vec<f64> = z.iter().map(|v| v / s).collect();
        let (r, risk) = stats(&w);
        return Ok(FrontierPoint { ret: r, risk, weights: w });
    }
    let sharpe = |w: &[f64]| {
        let (r, s) = stats(w);
        if s > 0.0 {
            (r - rf) / s
        } else {
            f64::NEG_INFINITY
        }
    };
    let mut w = vec![1.0 / n as f64; n];
    let mut best = sharpe(&w);
    let mut step = 0.5;
    for _ in 0..20_000 {
        // numerical gradient of the Sharpe ratio
        let mut g = vec![0.0; n];
        for i in 0..n {
            let mut wp = w.clone();
            wp[i] += 1e-7;
            g[i] = (sharpe(&wp) - best) / 1e-7;
        }
        let cand = project_simplex(&w.iter().zip(&g).map(|(a, b)| a + step * b).collect::<Vec<_>>());
        let sc = sharpe(&cand);
        if sc > best + 1e-15 {
            let moved = cand.iter().zip(&w).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
            w = cand;
            best = sc;
            step *= 1.2;
            if moved < 1e-12 {
                break;
            }
        } else {
            step *= 0.5;
            if step < 1e-14 {
                break;
            }
        }
    }
    let (r, risk) = stats(&w);
    Ok(FrontierPoint { ret: r, risk, weights: w })
}

/// Euclidean projection onto the probability simplex {w >= 0, Σw = 1}.
pub fn project_simplex(v: &[f64]) -> Vec<f64> {
    let mut u = v.to_vec();
    u.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    let mut css = 0.0;
    let mut theta = 0.0;
    for (i, ui) in u.iter().enumerate() {
        css += ui;
        let t = (css - 1.0) / (i + 1) as f64;
        if ui - t > 0.0 {
            theta = t;
        }
    }
    v.iter().map(|x| (x - theta).max(0.0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_scholes_reference() {
        let c = black_scholes(OptionKind::Call, 100.0, 100.0, 1.0, 0.05, 0.2, 0.0).unwrap();
        assert!((c.price - 10.450_583_572_185_565).abs() < 1e-10);
        assert!((c.delta - 0.636_830_651_175_619).abs() < 1e-12);
        let p = black_scholes(OptionKind::Put, 100.0, 100.0, 1.0, 0.05, 0.2, 0.0).unwrap();
        // put-call parity
        assert!((c.price - p.price - (100.0 - 100.0 * (-0.05f64).exp())).abs() < 1e-10);
        let iv = implied_vol(OptionKind::Call, c.price, 100.0, 100.0, 1.0, 0.05, 0.0).unwrap();
        assert!((iv - 0.2).abs() < 1e-10);
    }

    #[test]
    fn binomial_and_monte_carlo_converge() {
        let bs = black_scholes(OptionKind::Call, 100.0, 110.0, 0.5, 0.03, 0.25, 0.01).unwrap().price;
        let tree = binomial(OptionKind::Call, 100.0, 110.0, 0.5, 0.03, 0.25, 0.01, 2000, false).unwrap();
        assert!((tree - bs).abs() < 5e-3);
        let mc = mc_european(OptionKind::Call, 100.0, 110.0, 0.5, 0.03, 0.25, 0.01, 400_000, 11).unwrap();
        assert!((mc.price - bs).abs() < 4.0 * mc.se);
        // American put >= European put
        let am = binomial(OptionKind::Put, 100.0, 110.0, 0.5, 0.05, 0.25, 0.0, 500, true).unwrap();
        let eu = black_scholes(OptionKind::Put, 100.0, 110.0, 0.5, 0.05, 0.25, 0.0).unwrap().price;
        assert!(am > eu);
        // Asian call is cheaper than the European call
        let asian = mc_asian(OptionKind::Call, 100.0, 100.0, 1.0, 0.05, 0.2, 0.0, 12, 100_000, 5).unwrap();
        assert!(asian.price < 10.45 && asian.price > 4.0);
    }

    #[test]
    fn value_at_risk() {
        let cov = Matrix::from_rows(&[vec![0.04, 0.006], vec![0.006, 0.09]]).unwrap();
        let w = [600.0, 400.0];
        let mu = [0.0, 0.0];
        let p = var_parametric(&w, &mu, &cov, 0.99).unwrap();
        let mc = var_monte_carlo(&w, &mu, &cov, 0.99, 400_000, 2).unwrap();
        assert!((p.var - mc.var).abs() / p.var < 0.02, "{} vs {}", p.var, mc.var);
        assert!(p.cvar > p.var);
    }

    #[test]
    fn frontier_and_sharpe() {
        let mu = [0.08, 0.12, 0.15];
        let cov = Matrix::from_rows(&[vec![0.04, 0.01, 0.0], vec![0.01, 0.09, 0.02], vec![0.0, 0.02, 0.16]]).unwrap();
        let f = efficient_frontier(&mu, &cov, 5, None).unwrap();
        for p in &f {
            assert!((p.weights.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
        assert!(f.windows(2).all(|w| w[1].risk >= w[0].risk - 1e-12));
        let t = max_sharpe(&mu, &cov, 0.03, false).unwrap();
        let lo = max_sharpe(&mu, &cov, 0.03, true).unwrap();
        assert!(lo.weights.iter().all(|w| *w >= 0.0));
        let s = |p: &FrontierPoint| (p.ret - 0.03) / p.risk;
        assert!(s(&t) >= s(&lo) - 1e-9);
        let pj = project_simplex(&[0.5, 0.8, -0.2]);
        assert!((pj.iter().sum::<f64>() - 1.0).abs() < 1e-12 && pj.iter().all(|v| *v >= 0.0));
    }
}
