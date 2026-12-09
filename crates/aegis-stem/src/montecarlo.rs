//! Monte Carlo engine: random inputs described as text (`N(0,1)`, `U(2,5)`, `LN(0,0.25)` ...)
//! drive any compiled expression; work is split into fixed-size chunks with their own
//! generator streams so the result depends only on the seed, never on the thread count.

use crate::expr::{ExprError, Function};
use crate::rng::Rng;
use crate::stats::{summarize, Summary};

#[derive(Debug, Clone, PartialEq)]
pub enum Dist {
    Const(f64),
    Uniform(f64, f64),
    Normal(f64, f64),
    /// log-normal with the mean and sd of the underlying normal
    LogNormal(f64, f64),
    Exponential(f64),
    Triangular(f64, f64, f64),
    Beta(f64, f64),
    Gamma(f64, f64),
    StudentT(f64),
    Poisson(f64),
    Bernoulli(f64),
    /// integer uniform in [a, b]
    DiscreteUniform(i64, i64),
}

impl Dist {
    /// Parses `N(mu, sd)`, `normal(mu, sd)`, `U(a, b)`, `LN(mu, s)`, `exp(rate)`, `tri(a, c, b)`,
    /// `beta(a, b)`, `gamma(k, theta)`, `t(nu)`, `pois(l)`, `bern(p)`, `int(a, b)` or a number.
    pub fn parse(text: &str) -> Result<Dist, String> {
        let s = text.trim();
        if let Ok(v) = s.parse::<f64>() {
            return Ok(Dist::Const(v));
        }
        let open = s.find('(').ok_or_else(|| format!("'{s}' is not a distribution such as N(0,1) or U(0,1)"))?;
        if !s.ends_with(')') {
            return Err(format!("missing ')' in '{s}'"));
        }
        let name = s[..open].trim().to_ascii_lowercase();
        let args: Result<Vec<f64>, String> = crate::expr::split_top_level(&s[open + 1..s.len() - 1])
            .iter()
            .map(|a| {
                let a = a.trim();
                crate::expr::Program::from_source(a, &crate::expr::Symbols::new()).map(|p| p.eval(&[])).map_err(|e| format!("bad argument '{a}': {e}"))
            })
            .collect();
        let a = args?;
        let need = |k: usize| -> Result<(), String> {
            if a.len() == k {
                Ok(())
            } else {
                Err(format!("{name}() needs {k} argument(s), got {}", a.len()))
            }
        };
        let d = match name.as_str() {
            "n" | "norm" | "normal" | "gauss" => {
                need(2)?;
                if a[1] < 0.0 {
                    return Err("normal sd must be >= 0".into());
                }
                Dist::Normal(a[0], a[1])
            }
            "u" | "unif" | "uniform" => {
                need(2)?;
                if a[1] < a[0] {
                    return Err("uniform needs a <= b".into());
                }
                Dist::Uniform(a[0], a[1])
            }
            "ln" | "lognorm" | "lognormal" => {
                need(2)?;
                Dist::LogNormal(a[0], a[1])
            }
            "exp" | "expon" | "exponential" => {
                need(1)?;
                if a[0] <= 0.0 {
                    return Err("exponential rate must be > 0".into());
                }
                Dist::Exponential(a[0])
            }
            "tri" | "triangular" => {
                need(3)?;
                if !(a[0] <= a[1] && a[1] <= a[2] && a[0] < a[2]) {
                    return Err("triangular needs min <= mode <= max".into());
                }
                Dist::Triangular(a[0], a[1], a[2])
            }
            "beta" => {
                need(2)?;
                if a[0] <= 0.0 || a[1] <= 0.0 {
                    return Err("beta parameters must be > 0".into());
                }
                Dist::Beta(a[0], a[1])
            }
            "gamma" => {
                need(2)?;
                if a[0] <= 0.0 || a[1] <= 0.0 {
                    return Err("gamma parameters must be > 0".into());
                }
                Dist::Gamma(a[0], a[1])
            }
            "t" | "student" => {
                need(1)?;
                if a[0] <= 0.0 {
                    return Err("t degrees of freedom must be > 0".into());
                }
                Dist::StudentT(a[0])
            }
            "pois" | "poisson" => {
                need(1)?;
                if a[0] < 0.0 {
                    return Err("poisson mean must be >= 0".into());
                }
                Dist::Poisson(a[0])
            }
            "bern" | "bernoulli" => {
                need(1)?;
                if !(0.0..=1.0).contains(&a[0]) {
                    return Err("bernoulli p must be in [0, 1]".into());
                }
                Dist::Bernoulli(a[0])
            }
            "int" | "randint" | "dunif" => {
                need(2)?;
                Dist::DiscreteUniform(a[0].round() as i64, a[1].round() as i64)
            }
            "const" => {
                need(1)?;
                Dist::Const(a[0])
            }
            _ => return Err(format!("unknown distribution '{name}'")),
        };
        Ok(d)
    }

    #[inline]
    pub fn sample(&self, r: &mut Rng) -> f64 {
        match *self {
            Dist::Const(v) => v,
            Dist::Uniform(a, b) => r.range(a, b),
            Dist::Normal(m, s) => m + s * r.normal(),
            Dist::LogNormal(m, s) => (m + s * r.normal()).exp(),
            Dist::Exponential(l) => r.exponential(l),
            Dist::Triangular(a, c, b) => r.triangular(a, c, b),
            Dist::Beta(a, b) => r.beta(a, b),
            Dist::Gamma(k, t) => r.gamma(k, t),
            Dist::StudentT(nu) => r.student_t(nu),
            Dist::Poisson(l) => r.poisson(l),
            Dist::Bernoulli(p) => {
                if r.uniform() < p {
                    1.0
                } else {
                    0.0
                }
            }
            Dist::DiscreteUniform(a, b) => {
                let (lo, hi) = (a.min(b), a.max(b));
                (lo + r.below((hi - lo + 1) as u64) as i64) as f64
            }
        }
    }

    /// Theoretical mean (NaN when undefined).
    pub fn mean(&self) -> f64 {
        match *self {
            Dist::Const(v) => v,
            Dist::Uniform(a, b) => 0.5 * (a + b),
            Dist::Normal(m, _) => m,
            Dist::LogNormal(m, s) => (m + 0.5 * s * s).exp(),
            Dist::Exponential(l) => 1.0 / l,
            Dist::Triangular(a, c, b) => (a + b + c) / 3.0,
            Dist::Beta(a, b) => a / (a + b),
            Dist::Gamma(k, t) => k * t,
            Dist::StudentT(nu) => {
                if nu > 1.0 {
                    0.0
                } else {
                    f64::NAN
                }
            }
            Dist::Poisson(l) => l,
            Dist::Bernoulli(p) => p,
            Dist::DiscreteUniform(a, b) => 0.5 * (a + b) as f64,
        }
    }
}

/// Chunk size of one generator stream; fixed so results are independent of thread count.
pub const CHUNK: usize = 16_384;
pub const MAX_SAMPLES: usize = 100_000_000;

fn threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 64)
}

/// Runs `body(rng, out_slice)` over `n` samples in parallel chunks; returns all samples in
/// order (chunk k always uses stream k of `seed`).
pub fn parallel_samples<F>(n: usize, seed: u64, body: F) -> Vec<f64>
where
    F: Fn(&mut Rng, &mut [f64]) + Sync,
{
    let mut out = vec![0.0; n];
    let chunks: Vec<(usize, &mut [f64])> = out.chunks_mut(CHUNK).enumerate().collect();
    let workers = threads().min(chunks.len().max(1));
    let queue = std::sync::Mutex::new(chunks);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let job = queue.lock().map(|mut q| q.pop()).unwrap_or(None);
                let Some((k, slice)) = job else { break };
                // Stream per chunk: seed mixed with chunk index (cheaper than k jumps, still
                // independent through SplitMix64 seeding)
                let mut r = Rng::new(seed ^ (k as u64).wrapping_mul(0xD1B5_4A32_D192_ED03).wrapping_add(k as u64));
                body(&mut r, slice);
            });
        }
    });
    out
}

#[derive(Debug, Clone)]
pub struct Simulation {
    pub samples: Vec<f64>,
    pub summary: Summary,
    /// Probability estimates: P(result > 0) is often what people want (profit, success)
    pub p_positive: f64,
}

/// Simulates `expr` where each input name follows a distribution; `params` are fixed values.
pub fn simulate(expr: &str, inputs: &[(String, Dist)], params: &[(String, f64)], n: usize, seed: u64) -> Result<Simulation, ExprError> {
    if n == 0 || n > MAX_SAMPLES {
        return Err(ExprError { message: format!("sample count must be 1..{MAX_SAMPLES}"), position: 0 });
    }
    let names: Vec<String> = inputs.iter().map(|(n, _)| n.clone()).collect();
    let f = Function::new(expr, &names, params)?;
    let dists: Vec<Dist> = inputs.iter().map(|(_, d)| d.clone()).collect();
    let samples = parallel_samples(n, seed, |r, out| {
        let mut f = f.clone();
        let mut x = vec![0.0; dists.len()];
        let mut st = Vec::with_capacity(32);
        for o in out.iter_mut() {
            for (xi, d) in x.iter_mut().zip(&dists) {
                *xi = d.sample(r);
            }
            *o = f.call_with(&x, &mut st);
        }
    });
    let summary = summarize(&samples);
    let p_positive = samples.iter().filter(|v| **v > 0.0).count() as f64 / n as f64;
    Ok(Simulation { samples, summary, p_positive })
}

/// Monte Carlo integral of `expr` over a box; returns (estimate, standard error).
pub fn integrate(expr: &str, bounds: &[(String, f64, f64)], params: &[(String, f64)], n: usize, seed: u64) -> Result<(f64, f64), ExprError> {
    let inputs: Vec<(String, Dist)> = bounds.iter().map(|(v, a, b)| (v.clone(), Dist::Uniform(*a, *b))).collect();
    let volume: f64 = bounds.iter().map(|(_, a, b)| b - a).product();
    let sim = simulate(expr, &inputs, params, n, seed)?;
    Ok((volume * sim.summary.mean, volume * sim.summary.se))
}

/// Estimates π from random points in the unit square: (estimate, standard error).
pub fn estimate_pi(n: usize, seed: u64) -> (f64, f64) {
    let hits = parallel_samples(n, seed, |r, out| {
        for o in out.iter_mut() {
            let x = r.uniform();
            let y = r.uniform();
            *o = if x * x + y * y <= 1.0 { 1.0 } else { 0.0 };
        }
    });
    let p = hits.iter().sum::<f64>() / n as f64;
    (4.0 * p, 4.0 * (p * (1.0 - p) / n as f64).sqrt())
}

/// Random walk / Brownian paths: `paths` x `steps+1` grid of a standard Wiener process scaled
/// by `sigma` with drift `mu` over time `t`.
pub fn brownian_paths(paths: usize, steps: usize, t: f64, mu: f64, sigma: f64, x0: f64, seed: u64) -> Vec<Vec<f64>> {
    let dt = t / steps as f64;
    (0..paths)
        .map(|p| {
            let mut r = Rng::new(seed ^ (p as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut x = x0;
            let mut row = Vec::with_capacity(steps + 1);
            row.push(x);
            for _ in 0..steps {
                x += mu * dt + sigma * dt.sqrt() * r.normal();
                row.push(x);
            }
            row
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dist_parsing() {
        assert_eq!(Dist::parse("N(0, 1)").unwrap(), Dist::Normal(0.0, 1.0));
        assert_eq!(Dist::parse("U(2,5)").unwrap(), Dist::Uniform(2.0, 5.0));
        assert_eq!(Dist::parse("3.5").unwrap(), Dist::Const(3.5));
        assert_eq!(Dist::parse("tri(0, 1/2, 1)").unwrap(), Dist::Triangular(0.0, 0.5, 1.0));
        assert!(Dist::parse("N(0)").is_err());
        assert!(Dist::parse("foo(1)").is_err());
        assert!(Dist::parse("U(5,1)").is_err());
    }

    #[test]
    fn simulation_is_deterministic_and_accurate() {
        let inputs = vec![("x".to_string(), Dist::Normal(10.0, 2.0)), ("y".to_string(), Dist::Uniform(0.0, 1.0))];
        let a = simulate("x + 3*y", &inputs, &[], 200_000, 1).unwrap();
        let b = simulate("x + 3*y", &inputs, &[], 200_000, 1).unwrap();
        assert_eq!(a.summary.mean, b.summary.mean);
        assert!((a.summary.mean - 11.5).abs() < 4.0 * a.summary.se);
        let sd = (4.0f64 + 9.0 / 12.0).sqrt();
        assert!((a.summary.sd - sd).abs() < 0.02);
    }

    #[test]
    fn pi_and_integral() {
        let (pi, se) = estimate_pi(1_000_000, 3);
        assert!((pi - std::f64::consts::PI).abs() < 5.0 * se);
        let (v, se) = integrate("x^2 + y^2", &[("x".into(), 0.0, 1.0), ("y".into(), 0.0, 2.0)], &[], 400_000, 9).unwrap();
        // ∫0^1∫0^2 x²+y² dy dx = 2/3 + 8/3 = 10/3
        assert!((v - 10.0 / 3.0).abs() < 5.0 * se);
    }
}
