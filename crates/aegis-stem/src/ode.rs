//! Ordinary differential equation solvers for `y' = f(t, y)`.
//!
//! * `Euler`, `Heun` (RK2), `Rk4`: fixed step
//! * `Rk45`: Dormand–Prince 5(4) with adaptive step and error control; output is sampled on the
//!   requested grid with cubic Hermite interpolation (FSAL derivatives at both ends)
//! * `Implicit`: adaptive-free backward Euler / trapezoid (Crank–Nicolson) with Newton iterations
//!   and a finite-difference Jacobian, for stiff systems (chemical kinetics, Van der Pol μ≫1)

use crate::linalg::{Lu, Matrix};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Euler,
    Heun,
    Rk4,
    Rk45,
    /// Implicit trapezoid rule (A-stable, 2nd order)
    Implicit,
}

impl Method {
    pub fn parse(s: &str) -> Option<Method> {
        Some(match s.trim().to_ascii_uppercase().as_str() {
            "EULER" => Method::Euler,
            "HEUN" | "RK2" => Method::Heun,
            "RK4" | "" => Method::Rk4,
            "RK45" | "DOPRI" | "DOPRI5" | "ADAPTIVE" | "AUTO" => Method::Rk45,
            "IMPLICIT" | "STIFF" | "TRAPEZOID" | "BDF" => Method::Implicit,
            _ => return None,
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Method::Euler => "EULER",
            Method::Heun => "HEUN",
            Method::Rk4 => "RK4",
            Method::Rk45 => "RK45",
            Method::Implicit => "IMPLICIT",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub method: Method,
    /// Output spacing (and the fixed step for fixed-step methods)
    pub dt: f64,
    pub rtol: f64,
    pub atol: f64,
    /// Upper bound on internal steps
    pub max_steps: usize,
    /// Upper bound on output rows
    pub max_rows: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options { method: Method::Rk4, dt: 0.01, rtol: 1e-8, atol: 1e-10, max_steps: 20_000_000, max_rows: 1_000_000 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum OdeError {
    BadInput(String),
    NonFinite { t: f64 },
    TooManySteps { t: f64 },
    StepTooSmall { t: f64 },
}

impl fmt::Display for OdeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OdeError::BadInput(s) => write!(f, "{s}"),
            OdeError::NonFinite { t } => write!(f, "solution became infinite or NaN at t = {t}"),
            OdeError::TooManySteps { t } => write!(f, "step limit reached at t = {t}"),
            OdeError::StepTooSmall { t } => write!(f, "step size underflow at t = {t} (stiff or singular system: try IMPLICIT)"),
        }
    }
}

impl std::error::Error for OdeError {}

/// Time series result: `t[i]` and the state row `y[i]`.
#[derive(Debug, Clone, Default)]
pub struct Solution {
    pub t: Vec<f64>,
    pub y: Vec<Vec<f64>>,
    pub steps: usize,
    pub evaluations: usize,
}

impl Solution {
    pub fn last(&self) -> Option<(f64, &[f64])> {
        Some((*self.t.last()?, self.y.last()?.as_slice()))
    }
}

fn output_grid(t0: f64, t1: f64, dt: f64, max_rows: usize) -> Result<Vec<f64>, OdeError> {
    if !t0.is_finite() || !t1.is_finite() || !dt.is_finite() || dt <= 0.0 {
        return Err(OdeError::BadInput("t0, t1 must be finite and dt > 0".into()));
    }
    let span = (t1 - t0).abs();
    let n = (span / dt - 1e-9).ceil().max(0.0);
    if n + 1.0 > max_rows as f64 {
        return Err(OdeError::BadInput(format!("{} output rows exceed the limit of {max_rows}; increase dt", n as u64 + 1)));
    }
    let n = n as usize;
    let dir = if t1 >= t0 { 1.0 } else { -1.0 };
    let mut g: Vec<f64> = (0..=n).map(|i| t0 + dir * dt * i as f64).collect();
    if let Some(last) = g.last_mut() {
        *last = t1;
    }
    if n == 0 {
        g = vec![t0];
        if t1 != t0 {
            g.push(t1);
        }
    }
    Ok(g)
}

/// Integrates `f(t, y, dy)` from `t0` to `t1` starting at `y0`.
pub fn solve<F>(mut f: F, t0: f64, y0: &[f64], t1: f64, opt: &Options) -> Result<Solution, OdeError>
where
    F: FnMut(f64, &[f64], &mut [f64]),
{
    if y0.is_empty() {
        return Err(OdeError::BadInput("no state variables".into()));
    }
    if y0.iter().any(|v| !v.is_finite()) {
        return Err(OdeError::BadInput("initial values must be finite".into()));
    }
    let grid = output_grid(t0, t1, opt.dt, opt.max_rows)?;
    match opt.method {
        Method::Rk45 => dopri5(&mut f, &grid, y0, opt),
        Method::Implicit => implicit(&mut f, &grid, y0, opt),
        m => fixed(&mut f, &grid, y0, m, opt),
    }
}

fn fixed<F>(f: &mut F, grid: &[f64], y0: &[f64], method: Method, opt: &Options) -> Result<Solution, OdeError>
where
    F: FnMut(f64, &[f64], &mut [f64]),
{
    let n = y0.len();
    let mut sol = Solution { t: Vec::with_capacity(grid.len()), y: Vec::with_capacity(grid.len()), ..Default::default() };
    let mut y = y0.to_vec();
    let (mut k1, mut k2, mut k3, mut k4, mut tmp) = (vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    sol.t.push(grid[0]);
    sol.y.push(y.clone());
    for w in grid.windows(2) {
        let (t, h) = (w[0], w[1] - w[0]);
        match method {
            Method::Euler => {
                f(t, &y, &mut k1);
                for i in 0..n {
                    y[i] += h * k1[i];
                }
                sol.evaluations += 1;
            }
            Method::Heun => {
                f(t, &y, &mut k1);
                for i in 0..n {
                    tmp[i] = y[i] + h * k1[i];
                }
                f(t + h, &tmp, &mut k2);
                for i in 0..n {
                    y[i] += 0.5 * h * (k1[i] + k2[i]);
                }
                sol.evaluations += 2;
            }
            _ => {
                f(t, &y, &mut k1);
                for i in 0..n {
                    tmp[i] = y[i] + 0.5 * h * k1[i];
                }
                f(t + 0.5 * h, &tmp, &mut k2);
                for i in 0..n {
                    tmp[i] = y[i] + 0.5 * h * k2[i];
                }
                f(t + 0.5 * h, &tmp, &mut k3);
                for i in 0..n {
                    tmp[i] = y[i] + h * k3[i];
                }
                f(t + h, &tmp, &mut k4);
                for i in 0..n {
                    y[i] += h / 6.0 * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]);
                }
                sol.evaluations += 4;
            }
        }
        sol.steps += 1;
        if y.iter().any(|v| !v.is_finite()) {
            return Err(OdeError::NonFinite { t: w[1] });
        }
        if sol.steps > opt.max_steps {
            return Err(OdeError::TooManySteps { t: w[1] });
        }
        sol.t.push(w[1]);
        sol.y.push(y.clone());
    }
    Ok(sol)
}

// Dormand–Prince coefficients
const C2: f64 = 1.0 / 5.0;
const C3: f64 = 3.0 / 10.0;
const C4: f64 = 4.0 / 5.0;
const C5: f64 = 8.0 / 9.0;
const A21: f64 = 1.0 / 5.0;
const A31: f64 = 3.0 / 40.0;
const A32: f64 = 9.0 / 40.0;
const A41: f64 = 44.0 / 45.0;
const A42: f64 = -56.0 / 15.0;
const A43: f64 = 32.0 / 9.0;
const A51: f64 = 19372.0 / 6561.0;
const A52: f64 = -25360.0 / 2187.0;
const A53: f64 = 64448.0 / 6561.0;
const A54: f64 = -212.0 / 729.0;
const A61: f64 = 9017.0 / 3168.0;
const A62: f64 = -355.0 / 33.0;
const A63: f64 = 46732.0 / 5247.0;
const A64: f64 = 49.0 / 176.0;
const A65: f64 = -5103.0 / 18656.0;
const B1: f64 = 35.0 / 384.0;
const B3: f64 = 500.0 / 1113.0;
const B4: f64 = 125.0 / 192.0;
const B5: f64 = -2187.0 / 6784.0;
const B6: f64 = 11.0 / 84.0;
const E1: f64 = 71.0 / 57600.0;
const E3: f64 = -71.0 / 16695.0;
const E4: f64 = 71.0 / 1920.0;
const E5: f64 = -17253.0 / 339200.0;
const E6: f64 = 22.0 / 525.0;
const E7: f64 = -1.0 / 40.0;

fn dopri5<F>(f: &mut F, grid: &[f64], y0: &[f64], opt: &Options) -> Result<Solution, OdeError>
where
    F: FnMut(f64, &[f64], &mut [f64]),
{
    let n = y0.len();
    let t_end = *grid.last().unwrap_or(&grid[0]);
    let dir = if t_end >= grid[0] { 1.0 } else { -1.0 };
    let mut sol = Solution { t: Vec::with_capacity(grid.len()), y: Vec::with_capacity(grid.len()), ..Default::default() };
    let mut t = grid[0];
    let mut y = y0.to_vec();
    let mut k: Vec<Vec<f64>> = (0..7).map(|_| vec![0.0; n]).collect();
    let mut ytmp = vec![0.0; n];
    let mut ynew = vec![0.0; n];
    let mut err = vec![0.0; n];
    f(t, &y, &mut k[0]);
    sol.evaluations += 1;
    sol.t.push(t);
    sol.y.push(y.clone());
    let mut next_out = 1;
    if grid.len() == 1 {
        return Ok(sol);
    }
    // Initial step guess (Hairer's heuristic simplified)
    let d0 = rms(&y, &y, opt);
    let d1 = rms(&k[0], &y, opt);
    let mut h = if d0 < 1e-5 || d1 < 1e-5 { 1e-6 } else { 0.01 * d0 / d1 };
    h = h.min((t_end - t).abs()).min(opt.dt.max(1e-12) * 1.0).max(1e-12) * dir;
    let mut fac_old = 1e-4f64;
    let span = (t_end - grid[0]).abs();
    while next_out < grid.len() {
        if sol.steps >= opt.max_steps {
            return Err(OdeError::TooManySteps { t });
        }
        if (t + h - t_end) * dir > 0.0 {
            h = t_end - t;
        }
        if h.abs() < span * 1e-15 + f64::MIN_POSITIVE * 1e3 {
            return Err(OdeError::StepTooSmall { t });
        }
        let stage = |k: &[Vec<f64>], coeffs: &[(usize, f64)], out: &mut [f64], y: &[f64], h: f64| {
            for i in 0..n {
                let mut s = 0.0;
                for &(j, a) in coeffs {
                    s += a * k[j][i];
                }
                out[i] = y[i] + h * s;
            }
        };
        stage(&k, &[(0, A21)], &mut ytmp, &y, h);
        f(t + C2 * h, &ytmp, &mut k[1]);
        stage(&k, &[(0, A31), (1, A32)], &mut ytmp, &y, h);
        f(t + C3 * h, &ytmp, &mut k[2]);
        stage(&k, &[(0, A41), (1, A42), (2, A43)], &mut ytmp, &y, h);
        f(t + C4 * h, &ytmp, &mut k[3]);
        stage(&k, &[(0, A51), (1, A52), (2, A53), (3, A54)], &mut ytmp, &y, h);
        f(t + C5 * h, &ytmp, &mut k[4]);
        stage(&k, &[(0, A61), (1, A62), (2, A63), (3, A64), (4, A65)], &mut ytmp, &y, h);
        f(t + h, &ytmp, &mut k[5]);
        stage(&k, &[(0, B1), (2, B3), (3, B4), (4, B5), (5, B6)], &mut ynew, &y, h);
        f(t + h, &ynew, &mut k[6]);
        sol.evaluations += 6;
        sol.steps += 1;
        for i in 0..n {
            err[i] = h * (E1 * k[0][i] + E3 * k[2][i] + E4 * k[3][i] + E5 * k[4][i] + E6 * k[5][i] + E7 * k[6][i]);
        }
        let mut en = 0.0;
        for i in 0..n {
            let sc = opt.atol + opt.rtol * y[i].abs().max(ynew[i].abs());
            en += (err[i] / sc).powi(2);
        }
        let en = (en / n as f64).sqrt();
        if !en.is_finite() {
            h *= 0.2;
            if ynew.iter().any(|v| !v.is_finite()) && h.abs() < span * 1e-12 {
                return Err(OdeError::NonFinite { t });
            }
            continue;
        }
        if en <= 1.0 {
            // Accept: emit all output points in (t, t+h] with Hermite interpolation
            let t_new = t + h;
            while next_out < grid.len() && (grid[next_out] - t_new) * dir <= 1e-12 * span.max(1.0) {
                let tg = grid[next_out];
                let th = (tg - t) / h;
                let row: Vec<f64> = (0..n).map(|i| hermite(th, h, y[i], ynew[i], k[0][i], k[6][i])).collect();
                sol.t.push(tg);
                sol.y.push(if next_out == grid.len() - 1 { ynew.clone() } else { row });
                next_out += 1;
            }
            t = t_new;
            y.copy_from_slice(&ynew);
            let last = k[6].clone();
            k[0].copy_from_slice(&last);
            // PI step-size control
            let fac = (0.9 * en.powf(-0.7 / 5.0) * fac_old.powf(0.4 / 5.0)).clamp(0.2, 10.0);
            fac_old = en.max(1e-4);
            h *= fac;
            if ynew.iter().any(|v| !v.is_finite()) {
                return Err(OdeError::NonFinite { t });
            }
        } else {
            h *= (0.9 * en.powf(-0.2)).max(0.2);
        }
    }
    Ok(sol)
}

#[inline]
fn hermite(th: f64, h: f64, y0: f64, y1: f64, f0: f64, f1: f64) -> f64 {
    let th2 = th * th;
    let th3 = th2 * th;
    (2.0 * th3 - 3.0 * th2 + 1.0) * y0 + (th3 - 2.0 * th2 + th) * h * f0 + (-2.0 * th3 + 3.0 * th2) * y1 + (th3 - th2) * h * f1
}

fn rms(v: &[f64], y: &[f64], opt: &Options) -> f64 {
    let s: f64 = v.iter().zip(y).map(|(a, b)| (a / (opt.atol + opt.rtol * b.abs())).powi(2)).sum();
    (s / v.len() as f64).sqrt()
}

fn implicit<F>(f: &mut F, grid: &[f64], y0: &[f64], opt: &Options) -> Result<Solution, OdeError>
where
    F: FnMut(f64, &[f64], &mut [f64]),
{
    // Implicit trapezoid with substeps: each output interval is split until Newton converges.
    let n = y0.len();
    let mut sol = Solution { t: Vec::with_capacity(grid.len()), y: Vec::with_capacity(grid.len()), ..Default::default() };
    let mut y = y0.to_vec();
    let mut fy = vec![0.0; n];
    let mut fz = vec![0.0; n];
    sol.t.push(grid[0]);
    sol.y.push(y.clone());
    for w in grid.windows(2) {
        let (ta, tb) = (w[0], w[1]);
        let mut sub = 1usize;
        'interval: loop {
            let h = (tb - ta) / sub as f64;
            let mut yy = y.clone();
            let mut ok = true;
            for s in 0..sub {
                let t = ta + h * s as f64;
                f(t, &yy, &mut fy);
                sol.evaluations += 1;
                // Newton on G(z) = z - yy - h/2 (f(t,yy) + f(t+h, z)) = 0
                let mut z: Vec<f64> = (0..n).map(|i| yy[i] + h * fy[i]).collect();
                let mut converged = false;
                for _it in 0..12 {
                    f(t + h, &z, &mut fz);
                    sol.evaluations += 1;
                    let g: Vec<f64> = (0..n).map(|i| z[i] - yy[i] - 0.5 * h * (fy[i] + fz[i])).collect();
                    // Jacobian of G: I - h/2 J
                    let mut jac = Matrix::identity(n);
                    let mut zp = z.clone();
                    let mut fp = vec![0.0; n];
                    for j in 0..n {
                        let eps = 1e-7 * z[j].abs().max(1e-3);
                        zp[j] = z[j] + eps;
                        f(t + h, &zp, &mut fp);
                        sol.evaluations += 1;
                        zp[j] = z[j];
                        for i in 0..n {
                            jac[(i, j)] -= 0.5 * h * (fp[i] - fz[i]) / eps;
                        }
                    }
                    let delta = match Lu::new(&jac).and_then(|lu| lu.solve(&g)) {
                        Ok(d) => d,
                        Err(_) => break,
                    };
                    let mut dn = 0.0f64;
                    for i in 0..n {
                        z[i] -= delta[i];
                        dn = dn.max(delta[i].abs() / (opt.atol + opt.rtol * z[i].abs()));
                    }
                    if !dn.is_finite() {
                        break;
                    }
                    if dn < 1.0 {
                        converged = true;
                        break;
                    }
                }
                sol.steps += 1;
                if !converged || z.iter().any(|v| !v.is_finite()) {
                    ok = false;
                    break;
                }
                yy = z;
            }
            if ok {
                y = yy;
                break 'interval;
            }
            sub *= 2;
            if sub > 1 << 20 || sol.steps > opt.max_steps {
                return Err(OdeError::StepTooSmall { t: ta });
            }
        }
        sol.t.push(tb);
        sol.y.push(y.clone());
    }
    Ok(sol)
}

/// Fixed-point helper: finds equilibria of `y' = f(y)` near a guess with Newton's method and
/// classifies them from the Jacobian eigenvalues.
pub fn equilibrium<F>(mut f: F, guess: &[f64]) -> Result<(Vec<f64>, Vec<(f64, f64)>, &'static str), OdeError>
where
    F: FnMut(f64, &[f64], &mut [f64]),
{
    let n = guess.len();
    let mut y = guess.to_vec();
    let mut fy = vec![0.0; n];
    let mut fp = vec![0.0; n];
    let jac_at = |f: &mut F, y: &[f64], fy: &[f64], fp: &mut [f64]| {
        let mut j = Matrix::zeros(n, n);
        let mut yp = y.to_vec();
        for c in 0..n {
            let eps = 1e-7 * y[c].abs().max(1e-4);
            yp[c] = y[c] + eps;
            f(0.0, &yp, fp);
            yp[c] = y[c];
            for r in 0..n {
                j[(r, c)] = (fp[r] - fy[r]) / eps;
            }
        }
        j
    };
    for _ in 0..100 {
        f(0.0, &y, &mut fy);
        let nrm = fy.iter().map(|v| v.abs()).fold(0.0, f64::max);
        if nrm < 1e-12 {
            break;
        }
        let j = jac_at(&mut f, &y, &fy, &mut fp);
        let d = Lu::new(&j).and_then(|lu| lu.solve(&fy)).map_err(|_| OdeError::BadInput("singular Jacobian".into()))?;
        for i in 0..n {
            y[i] -= d[i];
        }
        if y.iter().any(|v| !v.is_finite()) {
            return Err(OdeError::NonFinite { t: 0.0 });
        }
    }
    f(0.0, &y, &mut fy);
    if fy.iter().map(|v| v.abs()).fold(0.0, f64::max) > 1e-8 {
        return Err(OdeError::BadInput("Newton iteration did not find an equilibrium".into()));
    }
    let j = jac_at(&mut f, &y, &fy, &mut fp);
    let ev = j.eigenvalues().map_err(|e| OdeError::BadInput(e.to_string()))?;
    let max_re = ev.iter().map(|e| e.0).fold(f64::NEG_INFINITY, f64::max);
    let min_re = ev.iter().map(|e| e.0).fold(f64::INFINITY, f64::min);
    let complex = ev.iter().any(|e| e.1.abs() > 1e-9);
    let kind = if max_re.abs() < 1e-9 && complex {
        "center"
    } else if max_re < 0.0 {
        if complex {
            "stable spiral"
        } else {
            "stable node"
        }
    } else if min_re > 0.0 {
        if complex {
            "unstable spiral"
        } else {
            "unstable node"
        }
    } else if max_re > 0.0 && min_re < 0.0 {
        "saddle"
    } else {
        "non-hyperbolic"
    };
    Ok((y, ev, kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decay(_t: f64, y: &[f64], dy: &mut [f64]) {
        dy[0] = -y[0];
    }

    fn osc(_t: f64, y: &[f64], dy: &mut [f64]) {
        dy[0] = y[1];
        dy[1] = -y[0];
    }

    #[test]
    fn fixed_step_orders() {
        for (m, tol) in [(Method::Euler, 2e-2), (Method::Heun, 1e-4), (Method::Rk4, 1e-9)] {
            let opt = Options { method: m, dt: 0.01, ..Default::default() };
            let s = solve(decay, 0.0, &[1.0], 1.0, &opt).unwrap();
            assert_eq!(s.t.len(), 101);
            assert!((s.y[100][0] - (-1f64).exp()).abs() < tol, "{m:?}");
        }
    }

    #[test]
    fn adaptive_matches_exact() {
        let opt = Options { method: Method::Rk45, dt: 0.5, rtol: 1e-10, atol: 1e-12, ..Default::default() };
        let s = solve(osc, 0.0, &[1.0, 0.0], 20.0, &opt).unwrap();
        for (t, y) in s.t.iter().zip(&s.y) {
            assert!((y[0] - t.cos()).abs() < 1e-7, "t={t} y={}", y[0]);
        }
        assert!(s.steps < 2000);
        // backwards in time
        let s = solve(decay, 1.0, &[(-1f64).exp()], 0.0, &opt).unwrap();
        assert!((s.y.last().unwrap()[0] - 1.0).abs() < 1e-8);
    }

    #[test]
    fn stiff_implicit() {
        // y' = -1000 (y - cos t): explicit RK4 with dt=0.01 explodes, the trapezoid rule does not
        let f = |t: f64, y: &[f64], dy: &mut [f64]| dy[0] = -1000.0 * (y[0] - t.cos());
        let rk4 = solve(f, 0.0, &[0.0], 2.0, &Options { dt: 0.01, ..Default::default() });
        assert!(rk4.is_err());
        let s = solve(f, 0.0, &[0.0], 2.0, &Options { method: Method::Implicit, dt: 0.01, ..Default::default() }).unwrap();
        assert!((s.y.last().unwrap()[0] - 2f64.cos()).abs() < 1e-3);
    }

    #[test]
    fn equilibrium_classification() {
        // damped oscillator: stable spiral at origin
        let f = |_t: f64, y: &[f64], dy: &mut [f64]| {
            dy[0] = y[1];
            dy[1] = -y[0] - 0.5 * y[1];
        };
        let (p, _ev, kind) = equilibrium(f, &[0.3, -0.2]).unwrap();
        assert!(p.iter().all(|v| v.abs() < 1e-9));
        assert_eq!(kind, "stable spiral");
        // Lotka-Volterra interior point is a center
        let lv = |_t: f64, y: &[f64], dy: &mut [f64]| {
            dy[0] = y[0] * (1.0 - y[1]);
            dy[1] = y[1] * (y[0] - 1.0);
        };
        let (p, _, kind) = equilibrium(lv, &[0.8, 1.2]).unwrap();
        assert!((p[0] - 1.0).abs() < 1e-9 && (p[1] - 1.0).abs() < 1e-9);
        assert_eq!(kind, "center");
    }
}
