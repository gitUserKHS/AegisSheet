//! Nonlinear optimization beyond Excel's Solver: Nelder–Mead, BFGS, gradient descent,
//! differential evolution and a real-coded genetic algorithm, all with box bounds, plus
//! constraints written as text (`x + y <= 10`, `x*y = 2`) handled by an increasing penalty.

use crate::calculus::gradient;
use crate::expr::{parse, Function};
use crate::rng::Rng;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    NelderMead,
    Bfgs,
    GradientDescent,
    DifferentialEvolution,
    Genetic,
}

impl Algorithm {
    pub fn parse(s: &str) -> Option<Algorithm> {
        Some(match s.trim().to_ascii_uppercase().replace(['-', '_', ' '], "").as_str() {
            "" | "NM" | "NELDERMEAD" | "SIMPLEX" | "AUTO" => Algorithm::NelderMead,
            "BFGS" | "QUASINEWTON" => Algorithm::Bfgs,
            "GD" | "GRADIENT" | "GRADIENTDESCENT" => Algorithm::GradientDescent,
            "DE" | "DIFFERENTIALEVOLUTION" | "EVOLUTION" => Algorithm::DifferentialEvolution,
            "GA" | "GENETIC" => Algorithm::Genetic,
            _ => return None,
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Algorithm::NelderMead => "NELDER-MEAD",
            Algorithm::Bfgs => "BFGS",
            Algorithm::GradientDescent => "GRADIENT",
            Algorithm::DifferentialEvolution => "DE",
            Algorithm::Genetic => "GA",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Problem {
    pub x0: Vec<f64>,
    /// Per-variable (lower, upper); use ±infinity for unbounded
    pub bounds: Vec<(f64, f64)>,
    pub maximize: bool,
    pub max_evals: usize,
    pub tol: f64,
    pub seed: u64,
}

impl Problem {
    pub fn new(x0: Vec<f64>) -> Problem {
        let n = x0.len();
        Problem { x0, bounds: vec![(f64::NEG_INFINITY, f64::INFINITY); n], maximize: false, max_evals: 200_000, tol: 1e-10, seed: 1 }
    }

    fn clamp(&self, x: &mut [f64]) {
        for (v, (lo, hi)) in x.iter_mut().zip(&self.bounds) {
            *v = v.clamp(*lo, *hi);
        }
    }

    fn finite_bounds(&self) -> bool {
        self.bounds.iter().all(|(a, b)| a.is_finite() && b.is_finite())
    }
}

#[derive(Debug, Clone)]
pub struct OptResult {
    pub x: Vec<f64>,
    pub value: f64,
    pub evaluations: usize,
    pub iterations: usize,
    pub converged: bool,
    pub message: String,
}

/// Minimizes (or maximizes) `f` with the chosen algorithm.
pub fn optimize<F: FnMut(&[f64]) -> f64>(mut f: F, p: &Problem, alg: Algorithm) -> Result<OptResult, String> {
    let n = p.x0.len();
    if n == 0 {
        return Err("no decision variables".into());
    }
    if p.bounds.len() != n {
        return Err("bounds do not match the variables".into());
    }
    if p.bounds.iter().any(|(a, b)| a > b) {
        return Err("a lower bound exceeds its upper bound".into());
    }
    let sign = if p.maximize { -1.0 } else { 1.0 };
    let mut evals = 0usize;
    let mut obj = |x: &[f64]| {
        evals += 1;
        let v = sign * f(x);
        if v.is_nan() {
            f64::INFINITY
        } else {
            v
        }
    };
    let mut x0 = p.x0.clone();
    p.clamp(&mut x0);
    let mut r = match alg {
        Algorithm::NelderMead => nelder_mead(&mut obj, &x0, p),
        Algorithm::Bfgs => bfgs(&mut obj, &x0, p, false),
        Algorithm::GradientDescent => bfgs(&mut obj, &x0, p, true),
        Algorithm::DifferentialEvolution | Algorithm::Genetic => {
            if !p.finite_bounds() {
                return Err(format!("{} needs finite lower and upper bounds for every variable", alg.name()));
            }
            if alg == Algorithm::Genetic {
                genetic(&mut obj, &x0, p)
            } else {
                differential_evolution(&mut obj, &x0, p)
            }
        }
    };
    r.value *= sign;
    r.evaluations = evals;
    Ok(r)
}

fn nelder_mead<F: FnMut(&[f64]) -> f64>(f: &mut F, x0: &[f64], p: &Problem) -> OptResult {
    let n = x0.len();
    let mut simplex: Vec<Vec<f64>> = vec![x0.to_vec()];
    for i in 0..n {
        let mut v = x0.to_vec();
        let step = if v[i] != 0.0 { 0.05 * v[i].abs() } else { 0.00025 };
        v[i] += step;
        if v[i] > p.bounds[i].1 {
            v[i] = x0[i] - step;
        }
        p.clamp(&mut v);
        simplex.push(v);
    }
    let mut vals: Vec<f64> = simplex.iter().map(|v| f(v)).collect();
    let (alpha, gamma, rho, sigma) = (1.0, 1.0 + 2.0 / n as f64, 0.75 - 0.5 / n as f64, 1.0 - 1.0 / n as f64);
    let mut it = 0;
    let mut converged = false;
    let max_iter = p.max_evals.max(100);
    let mut restarts = 0;
    while it < max_iter {
        it += 1;
        let mut idx: Vec<usize> = (0..=n).collect();
        idx.sort_by(|&a, &b| vals[a].partial_cmp(&vals[b]).unwrap_or(std::cmp::Ordering::Equal));
        simplex = idx.iter().map(|&i| simplex[i].clone()).collect();
        vals = idx.iter().map(|&i| vals[i]).collect();
        let spread = (vals[n] - vals[0]).abs();
        let size = simplex.iter().skip(1).map(|v| v.iter().zip(&simplex[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max)).fold(0.0, f64::max);
        if spread <= p.tol * (vals[0].abs() + 1e-12) && size <= p.tol.sqrt() * (1.0 + simplex[0].iter().map(|v| v.abs()).fold(0.0, f64::max)) {
            // Restart once around the best point to escape false convergence
            if restarts < 2 {
                restarts += 1;
                let best = simplex[0].clone();
                for i in 0..n {
                    let mut v = best.clone();
                    v[i] += 0.05 * v[i].abs().max(1e-3);
                    p.clamp(&mut v);
                    simplex[i + 1] = v;
                    vals[i + 1] = f(&simplex[i + 1]);
                }
                continue;
            }
            converged = true;
            break;
        }
        let centroid: Vec<f64> = (0..n).map(|j| simplex[..n].iter().map(|v| v[j]).sum::<f64>() / n as f64).collect();
        let along = |t: f64| -> Vec<f64> {
            let mut v: Vec<f64> = (0..n).map(|j| centroid[j] + t * (simplex[n][j] - centroid[j])).collect();
            p.clamp(&mut v);
            v
        };
        let xr = along(-alpha);
        let fr = f(&xr);
        if fr < vals[0] {
            let xe = along(-alpha * gamma);
            let fe = f(&xe);
            if fe < fr {
                simplex[n] = xe;
                vals[n] = fe;
            } else {
                simplex[n] = xr;
                vals[n] = fr;
            }
        } else if fr < vals[n - 1] {
            simplex[n] = xr;
            vals[n] = fr;
        } else {
            let (xc, fc) = if fr < vals[n] {
                let x = along(-alpha * rho);
                let v = f(&x);
                (x, v)
            } else {
                let x = along(rho);
                let v = f(&x);
                (x, v)
            };
            if fc < vals[n].min(fr) {
                simplex[n] = xc;
                vals[n] = fc;
            } else {
                for i in 1..=n {
                    let mut v: Vec<f64> = (0..n).map(|j| simplex[0][j] + sigma * (simplex[i][j] - simplex[0][j])).collect();
                    p.clamp(&mut v);
                    vals[i] = f(&v);
                    simplex[i] = v;
                }
            }
        }
        if it * (n + 2) > p.max_evals {
            break;
        }
    }
    let best = (0..=n).min_by(|&a, &b| vals[a].partial_cmp(&vals[b]).unwrap_or(std::cmp::Ordering::Equal)).unwrap_or(0);
    OptResult {
        x: simplex[best].clone(),
        value: vals[best],
        evaluations: 0,
        iterations: it,
        converged,
        message: if converged { "converged".into() } else { "evaluation limit reached".into() },
    }
}

fn bfgs<F: FnMut(&[f64]) -> f64>(f: &mut F, x0: &[f64], p: &Problem, plain_gradient: bool) -> OptResult {
    let n = x0.len();
    let mut x = x0.to_vec();
    let mut fx = f(&x);
    let project = |x: &mut [f64]| p.clamp(x);
    // Projected gradient: components pushing against an active bound are zeroed
    let proj_grad = |x: &[f64], g: &mut [f64]| {
        for i in 0..n {
            let (lo, hi) = p.bounds[i];
            if (x[i] <= lo && g[i] > 0.0) || (x[i] >= hi && g[i] < 0.0) {
                g[i] = 0.0;
            }
        }
    };
    let mut g = gradient(&mut *f, &x);
    proj_grad(&x, &mut g);
    let mut h = crate::linalg::Matrix::identity(n);
    let mut it = 0;
    let mut converged = false;
    let mut evals_guard = 0usize;
    while it < 10_000 && evals_guard < p.max_evals {
        it += 1;
        let gn = g.iter().map(|v| v * v).sum::<f64>().sqrt();
        if gn < p.tol.sqrt() * (1.0 + fx.abs()) * 1e-2 || gn == 0.0 {
            converged = true;
            break;
        }
        let d: Vec<f64> = if plain_gradient { g.iter().map(|v| -v).collect() } else { h.mul_vec(&g).unwrap_or_default().iter().map(|v| -v).collect() };
        let slope: f64 = d.iter().zip(&g).map(|(a, b)| a * b).sum();
        let d = if slope >= 0.0 {
            h = crate::linalg::Matrix::identity(n);
            g.iter().map(|v| -v).collect()
        } else {
            d
        };
        let slope: f64 = d.iter().zip(&g).map(|(a, b)| a * b).sum();
        // Armijo backtracking
        let mut t = 1.0;
        let mut xn;
        let mut fxn;
        loop {
            xn = x.iter().zip(&d).map(|(a, b)| a + t * b).collect::<Vec<f64>>();
            project(&mut xn);
            fxn = f(&xn);
            evals_guard += 1;
            if fxn <= fx + 1e-4 * t * slope || t < 1e-16 {
                break;
            }
            t *= 0.5;
        }
        if t < 1e-16 || (fx - fxn).abs() <= p.tol * (fx.abs() + 1e-12) {
            if fxn < fx {
                x = xn;
                fx = fxn;
            }
            converged = true;
            break;
        }
        let mut gn_vec = gradient(&mut *f, &xn);
        evals_guard += 2 * n;
        proj_grad(&xn, &mut gn_vec);
        let s: Vec<f64> = xn.iter().zip(&x).map(|(a, b)| a - b).collect();
        let yv: Vec<f64> = gn_vec.iter().zip(&g).map(|(a, b)| a - b).collect();
        let sy: f64 = s.iter().zip(&yv).map(|(a, b)| a * b).sum();
        if !plain_gradient && sy > 1e-12 {
            // H = (I - ρ s yᵀ) H (I - ρ y sᵀ) + ρ s sᵀ
            let rho = 1.0 / sy;
            let hy = h.mul_vec(&yv).unwrap_or_default();
            let yhy: f64 = yv.iter().zip(&hy).map(|(a, b)| a * b).sum();
            for i in 0..n {
                for j in 0..n {
                    h[(i, j)] += -rho * (s[i] * hy[j] + hy[i] * s[j]) + (rho * rho * yhy + rho) * s[i] * s[j];
                }
            }
        }
        x = xn;
        fx = fxn;
        g = gn_vec;
    }
    OptResult {
        x,
        value: fx,
        evaluations: 0,
        iterations: it,
        converged,
        message: if converged { "converged".into() } else { "iteration limit reached".into() },
    }
}

fn differential_evolution<F: FnMut(&[f64]) -> f64>(f: &mut F, x0: &[f64], p: &Problem) -> OptResult {
    let n = x0.len();
    let np = (10 * n).clamp(20, 200);
    let mut rng = Rng::new(p.seed);
    let mut pop: Vec<Vec<f64>> = (0..np).map(|k| if k == 0 { x0.to_vec() } else { p.bounds.iter().map(|(lo, hi)| rng.range(*lo, *hi)).collect() }).collect();
    let mut fit: Vec<f64> = pop.iter().map(|x| f(x)).collect();
    let mut evals = np;
    let mut gen = 0;
    let mut converged = false;
    while evals + np <= p.max_evals {
        gen += 1;
        for i in 0..np {
            let pick = |rng: &mut Rng, avoid: &[usize]| loop {
                let k = rng.below(np as u64) as usize;
                if !avoid.contains(&k) {
                    break k;
                }
            };
            let a = pick(&mut rng, &[i]);
            let b = pick(&mut rng, &[i, a]);
            let c = pick(&mut rng, &[i, a, b]);
            let fw = 0.5 + 0.3 * rng.uniform(); // dithered F
            let jr = rng.below(n as u64) as usize;
            let mut trial = pop[i].clone();
            for j in 0..n {
                if j == jr || rng.uniform() < 0.9 {
                    let mut v = pop[a][j] + fw * (pop[b][j] - pop[c][j]);
                    let (lo, hi) = p.bounds[j];
                    if v < lo {
                        v = lo + rng.uniform() * (pop[i][j] - lo);
                    }
                    if v > hi {
                        v = hi - rng.uniform() * (hi - pop[i][j]);
                    }
                    trial[j] = v;
                }
            }
            let ft = f(&trial);
            evals += 1;
            if ft <= fit[i] {
                pop[i] = trial;
                fit[i] = ft;
            }
        }
        let best = fit.iter().copied().fold(f64::INFINITY, f64::min);
        let worst = fit.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if (worst - best).abs() <= p.tol * (best.abs() + 1e-12) {
            converged = true;
            break;
        }
    }
    let bi = (0..np).min_by(|&a, &b| fit[a].partial_cmp(&fit[b]).unwrap_or(std::cmp::Ordering::Equal)).unwrap_or(0);
    // Polish the best point locally
    let mut polished = nelder_mead(f, &pop[bi], &Problem { max_evals: 2000 * n, ..p.clone() });
    if polished.value > fit[bi] {
        polished.x = pop[bi].clone();
        polished.value = fit[bi];
    }
    OptResult { x: polished.x, value: polished.value, evaluations: 0, iterations: gen, converged, message: format!("{gen} generations") }
}

fn genetic<F: FnMut(&[f64]) -> f64>(f: &mut F, x0: &[f64], p: &Problem) -> OptResult {
    let n = x0.len();
    let np = (20 * n).clamp(40, 400);
    let mut rng = Rng::new(p.seed);
    let mut pop: Vec<Vec<f64>> = (0..np).map(|k| if k == 0 { x0.to_vec() } else { p.bounds.iter().map(|(lo, hi)| rng.range(*lo, *hi)).collect() }).collect();
    let mut fit: Vec<f64> = pop.iter().map(|x| f(x)).collect();
    let mut evals = np;
    let mut gen = 0;
    let (eta_c, eta_m) = (15.0, 20.0);
    while evals + np <= p.max_evals && gen < 5000 {
        gen += 1;
        let elite = (0..np).min_by(|&a, &b| fit[a].partial_cmp(&fit[b]).unwrap_or(std::cmp::Ordering::Equal)).unwrap_or(0);
        let mut next = vec![pop[elite].clone()];
        let mut next_fit = vec![fit[elite]];
        let tournament = |rng: &mut Rng, fit: &[f64]| {
            let a = rng.below(np as u64) as usize;
            let b = rng.below(np as u64) as usize;
            if fit[a] <= fit[b] {
                a
            } else {
                b
            }
        };
        while next.len() < np {
            let pa = &pop[tournament(&mut rng, &fit)];
            let pb = &pop[tournament(&mut rng, &fit)];
            let mut c1 = pa.clone();
            let mut c2 = pb.clone();
            // Simulated binary crossover
            for j in 0..n {
                if rng.uniform() < 0.5 {
                    let u = rng.uniform();
                    let beta = if u <= 0.5 { (2.0 * u).powf(1.0 / (eta_c + 1.0)) } else { (1.0 / (2.0 * (1.0 - u))).powf(1.0 / (eta_c + 1.0)) };
                    c1[j] = 0.5 * ((1.0 + beta) * pa[j] + (1.0 - beta) * pb[j]);
                    c2[j] = 0.5 * ((1.0 - beta) * pa[j] + (1.0 + beta) * pb[j]);
                }
            }
            for c in [&mut c1, &mut c2] {
                for j in 0..n {
                    if rng.uniform() < 1.0 / n as f64 {
                        let (lo, hi) = p.bounds[j];
                        let u = rng.uniform();
                        let delta = if u < 0.5 { (2.0 * u).powf(1.0 / (eta_m + 1.0)) - 1.0 } else { 1.0 - (2.0 * (1.0 - u)).powf(1.0 / (eta_m + 1.0)) };
                        c[j] += delta * (hi - lo);
                    }
                }
                p.clamp(c);
            }
            for c in [c1, c2] {
                if next.len() < np {
                    let v = f(&c);
                    evals += 1;
                    next.push(c);
                    next_fit.push(v);
                }
            }
        }
        pop = next;
        fit = next_fit;
    }
    let bi = (0..np).min_by(|&a, &b| fit[a].partial_cmp(&fit[b]).unwrap_or(std::cmp::Ordering::Equal)).unwrap_or(0);
    let mut polished = nelder_mead(f, &pop[bi], &Problem { max_evals: 2000 * n, ..p.clone() });
    if polished.value > fit[bi] {
        polished.x = pop[bi].clone();
        polished.value = fit[bi];
    }
    OptResult { x: polished.x, value: polished.value, evaluations: 0, iterations: gen, converged: true, message: format!("{gen} generations") }
}

/// A constraint parsed from text: `lhs <= rhs`, `lhs >= rhs` or `lhs = rhs`.
#[derive(Debug, Clone)]
pub struct Constraint {
    pub text: String,
    /// g(x) where the constraint is g <= 0 (inequality) or g = 0 (equality)
    pub g: Function,
    pub equality: bool,
}

impl Constraint {
    pub fn parse(text: &str, vars: &[String], params: &[(String, f64)]) -> Result<Constraint, String> {
        let t = text.trim();
        let (lhs, rhs, kind) = if let Some(i) = t.find("<=") {
            (&t[..i], &t[i + 2..], -1)
        } else if let Some(i) = t.find(">=") {
            (&t[..i], &t[i + 2..], 1)
        } else if let Some(i) = t.find("==") {
            (&t[..i], &t[i + 2..], 0)
        } else if let Some(i) = t.find('=') {
            (&t[..i], &t[i + 1..], 0)
        } else if let Some(i) = t.find('<') {
            (&t[..i], &t[i + 1..], -1)
        } else if let Some(i) = t.find('>') {
            (&t[..i], &t[i + 1..], 1)
        } else {
            return Err(format!("constraint '{t}' needs <=, >= or ="));
        };
        let expr = match kind {
            1 => format!("({rhs}) - ({lhs})"),
            _ => format!("({lhs}) - ({rhs})"),
        };
        let g = Function::new(&expr, vars, params).map_err(|e| format!("constraint '{t}': {e}"))?;
        Ok(Constraint { text: t.to_string(), g, equality: kind == 0 })
    }

    pub fn violation(&mut self, x: &[f64]) -> f64 {
        let v = self.g.call(x);
        if self.equality {
            v.abs()
        } else {
            v.max(0.0)
        }
    }
}

/// Optimizes an objective with constraints by a sequence of penalized problems.
pub fn optimize_constrained<F: FnMut(&[f64]) -> f64>(
    mut f: F,
    constraints: &mut [Constraint],
    p: &Problem,
    alg: Algorithm,
) -> Result<(OptResult, f64), String> {
    if constraints.is_empty() {
        return optimize(f, p, alg).map(|r| (r, 0.0));
    }
    let sign = if p.maximize { -1.0 } else { 1.0 };
    let mut x = p.x0.clone();
    let mut mu = 10.0;
    let mut last = None;
    let mut total_evals = 0;
    for _round in 0..12 {
        let mut sub = p.clone();
        sub.x0 = x.clone();
        sub.maximize = false;
        let r = {
            let cs = &mut *constraints;
            let fref = &mut f;
            optimize(
                |v| {
                    let mut pen = 0.0;
                    for c in cs.iter_mut() {
                        let viol = c.violation(v);
                        pen += viol * viol;
                    }
                    sign * fref(v) + mu * pen
                },
                &sub,
                alg,
            )?
        };
        total_evals += r.evaluations;
        x = r.x.clone();
        let viol: f64 = constraints.iter_mut().map(|c| c.violation(&x)).fold(0.0, f64::max);
        let value = f(&x);
        last = Some((OptResult { x: x.clone(), value, evaluations: total_evals, iterations: r.iterations, converged: r.converged, message: r.message }, viol));
        if viol < 1e-8 {
            break;
        }
        mu *= 10.0;
    }
    last.ok_or_else(|| "optimization failed".into())
}

/// Splits a text objective's free names into decision variables when they are not parameters.
pub fn free_names(expr: &str, params: &[(String, f64)]) -> Result<Vec<String>, String> {
    let node = parse(expr).map_err(|e| e.to_string())?;
    Ok(node.variables().into_iter().filter(|v| !params.iter().any(|(n, _)| n == v) && !matches!(v.as_str(), "pi" | "e")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rosen(x: &[f64]) -> f64 {
        (1.0 - x[0]).powi(2) + 100.0 * (x[1] - x[0] * x[0]).powi(2)
    }

    #[test]
    fn local_methods_find_rosenbrock_minimum() {
        for alg in [Algorithm::NelderMead, Algorithm::Bfgs] {
            let r = optimize(rosen, &Problem::new(vec![-1.2, 1.0]), alg).unwrap();
            assert!((r.x[0] - 1.0).abs() < 1e-4 && (r.x[1] - 1.0).abs() < 1e-4, "{alg:?} {:?}", r.x);
        }
        let r = optimize(|x| (x[0] - 3.0).powi(2) + (x[1] + 1.0).powi(2), &Problem::new(vec![0.0, 0.0]), Algorithm::GradientDescent).unwrap();
        assert!((r.x[0] - 3.0).abs() < 1e-4 && (r.x[1] + 1.0).abs() < 1e-4);
    }

    #[test]
    fn global_methods_and_bounds() {
        // Rastrigin: global minimum 0 at origin, many local minima
        let rastrigin = |x: &[f64]| 20.0 + x.iter().map(|v| v * v - 10.0 * (2.0 * std::f64::consts::PI * v).cos()).sum::<f64>();
        let mut p = Problem::new(vec![3.3, -2.7]);
        p.bounds = vec![(-5.12, 5.12); 2];
        for alg in [Algorithm::DifferentialEvolution, Algorithm::Genetic] {
            let r = optimize(rastrigin, &p, alg).unwrap();
            assert!(r.value < 1e-6, "{alg:?} {:?} {}", r.x, r.value);
        }
        // bounded: min (x-5)^2 with x <= 2 -> x = 2
        let mut p = Problem::new(vec![0.0]);
        p.bounds = vec![(-10.0, 2.0)];
        let r = optimize(|x| (x[0] - 5.0).powi(2), &p, Algorithm::Bfgs).unwrap();
        assert!((r.x[0] - 2.0).abs() < 1e-8);
        assert!(optimize(|x| x[0], &Problem::new(vec![0.0]), Algorithm::Genetic).is_err());
    }

    #[test]
    fn constrained_utility_maximization() {
        // max x^0.5 y^0.5  s.t. 2x + y <= 100  ->  x = 25, y = 50
        let vars = vec!["x".to_string(), "y".to_string()];
        let mut cons = vec![Constraint::parse("2*x + y <= 100", &vars, &[]).unwrap()];
        let mut p = Problem::new(vec![10.0, 10.0]);
        p.maximize = true;
        p.bounds = vec![(0.0, 100.0), (0.0, 100.0)];
        let (r, viol) = optimize_constrained(|v| v[0].max(0.0).sqrt() * v[1].max(0.0).sqrt(), &mut cons, &p, Algorithm::NelderMead).unwrap();
        assert!(viol < 1e-6);
        assert!((r.x[0] - 25.0).abs() < 1e-2 && (r.x[1] - 50.0).abs() < 2e-2, "{:?}", r.x);
    }
}
