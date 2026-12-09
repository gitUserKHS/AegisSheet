//! Sensitivity analysis: one-at-a-time tornado scans with elasticities, two-parameter
//! response surfaces, and variance-based global sensitivity (Sobol first-order and total
//! indices with the Saltelli/Jansen estimators).

use crate::rng::Rng;

#[derive(Debug, Clone, PartialEq)]
pub struct TornadoBar {
    pub name: String,
    pub base_param: f64,
    pub low_param: f64,
    pub high_param: f64,
    pub low_output: f64,
    pub high_output: f64,
    /// |high_output - low_output|
    pub swing: f64,
    /// d ln(output) / d ln(param) at the base point
    pub elasticity: f64,
}

/// Varies each parameter by ±`pct` (0.1 = 10 %) around its base value while holding the others,
/// returning bars sorted by swing (largest first) and the base output.
pub fn tornado<F: FnMut(&[f64]) -> f64>(mut f: F, names: &[String], base: &[f64], pct: f64) -> Result<(f64, Vec<TornadoBar>), String> {
    if names.len() != base.len() {
        return Err("names and base values differ in count".into());
    }
    if !(pct > 0.0 && pct < 10.0) {
        return Err("the change must be a positive fraction such as 0.1 for 10%".into());
    }
    let y0 = f(base);
    if !y0.is_finite() {
        return Err("the model is not finite at the base point".into());
    }
    let mut bars = Vec::with_capacity(base.len());
    let mut x = base.to_vec();
    for (i, name) in names.iter().enumerate() {
        let b = base[i];
        let delta = if b != 0.0 { b.abs() * pct } else { pct };
        let (lo, hi) = (b - delta, b + delta);
        x[i] = lo;
        let ylo = f(&x);
        x[i] = hi;
        let yhi = f(&x);
        // elasticity from a small symmetric step
        let h = if b != 0.0 { b.abs() * 1e-5 } else { 1e-5 };
        x[i] = b + h;
        let yp = f(&x);
        x[i] = b - h;
        let ym = f(&x);
        x[i] = b;
        let elasticity = if y0 != 0.0 && b != 0.0 { (yp - ym) / (2.0 * h) * b / y0 } else { f64::NAN };
        bars.push(TornadoBar {
            name: name.clone(),
            base_param: b,
            low_param: lo,
            high_param: hi,
            low_output: ylo,
            high_output: yhi,
            swing: (yhi - ylo).abs(),
            elasticity,
        });
    }
    bars.sort_by(|a, b| b.swing.partial_cmp(&a.swing).unwrap_or(std::cmp::Ordering::Equal));
    Ok((y0, bars))
}

/// Evaluates f on an (n1 x n2) grid of two parameters (others fixed at `base`).
/// Returns (values of p1, values of p2, z[i][j] = f at p1[i], p2[j]).
pub fn surface<F: FnMut(&[f64]) -> f64>(
    mut f: F,
    base: &[f64],
    i1: usize,
    range1: (f64, f64, usize),
    i2: usize,
    range2: (f64, f64, usize),
) -> Result<(Vec<f64>, Vec<f64>, Vec<Vec<f64>>), String> {
    if i1 >= base.len() || i2 >= base.len() || i1 == i2 {
        return Err("choose two different parameters".into());
    }
    let (n1, n2) = (range1.2.clamp(2, 2000), range2.2.clamp(2, 2000));
    if n1 * n2 > 1_000_000 {
        return Err("grid too large (limit 1,000,000 points)".into());
    }
    let g1: Vec<f64> = (0..n1).map(|k| range1.0 + (range1.1 - range1.0) * k as f64 / (n1 - 1) as f64).collect();
    let g2: Vec<f64> = (0..n2).map(|k| range2.0 + (range2.1 - range2.0) * k as f64 / (n2 - 1) as f64).collect();
    let mut x = base.to_vec();
    let z = g1
        .iter()
        .map(|&a| {
            x[i1] = a;
            g2.iter()
                .map(|&b| {
                    x[i2] = b;
                    f(&x)
                })
                .collect()
        })
        .collect();
    Ok((g1, g2, z))
}

#[derive(Debug, Clone, PartialEq)]
pub struct SobolIndex {
    pub name: String,
    /// First-order index S_i (share of variance explained by the parameter alone)
    pub first: f64,
    /// Total index ST_i (including all interactions)
    pub total: f64,
}

/// Variance-based global sensitivity with uniform parameter ranges. Cost: n (k + 2) evaluations.
pub fn sobol<F: FnMut(&[f64]) -> f64>(mut f: F, names: &[String], ranges: &[(f64, f64)], n: usize, seed: u64) -> Result<(Vec<SobolIndex>, f64), String> {
    let k = ranges.len();
    if names.len() != k || k == 0 {
        return Err("each parameter needs a name and a (min, max) range".into());
    }
    if n < 64 || n * (k + 2) > 50_000_000 {
        return Err("sample size must be at least 64 and n*(k+2) at most 50,000,000".into());
    }
    let mut rng = Rng::new(seed);
    let draw = |rng: &mut Rng| -> Vec<f64> { ranges.iter().map(|(a, b)| rng.range(*a, *b)).collect() };
    let a: Vec<Vec<f64>> = (0..n).map(|_| draw(&mut rng)).collect();
    let b: Vec<Vec<f64>> = (0..n).map(|_| draw(&mut rng)).collect();
    let fa: Vec<f64> = a.iter().map(|x| f(x)).collect();
    let fb: Vec<f64> = b.iter().map(|x| f(x)).collect();
    let all: Vec<f64> = fa.iter().chain(&fb).copied().collect();
    let mean = all.iter().sum::<f64>() / all.len() as f64;
    let var = all.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (all.len() - 1) as f64;
    if !(var > 0.0) {
        return Err("the output does not vary over the ranges".into());
    }
    let mut out = Vec::with_capacity(k);
    for i in 0..k {
        let mut s1 = 0.0;
        let mut st = 0.0;
        for j in 0..n {
            let mut abi = a[j].clone();
            abi[i] = b[j][i];
            let fab = f(&abi);
            s1 += fb[j] * (fab - fa[j]); // Saltelli 2010
            st += (fa[j] - fab).powi(2); // Jansen 1999
        }
        out.push(SobolIndex { name: names[i].clone(), first: s1 / n as f64 / var, total: st / (2.0 * n as f64) / var });
    }
    Ok((out, var))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tornado_orders_by_swing() {
        let names = vec!["a".to_string(), "b".to_string()];
        // y = a * b^2: elasticities 1 and 2
        let (y0, bars) = tornado(|x| x[0] * x[1] * x[1], &names, &[2.0, 3.0], 0.1).unwrap();
        assert_eq!(y0, 18.0);
        assert_eq!(bars[0].name, "b");
        assert!((bars[0].elasticity - 2.0).abs() < 1e-6);
        assert!((bars[1].elasticity - 1.0).abs() < 1e-6);
    }

    #[test]
    fn response_surface() {
        let (g1, g2, z) = surface(|x| x[0] + 10.0 * x[1], &[0.0, 0.0, 5.0], 0, (0.0, 1.0, 3), 1, (0.0, 2.0, 5)).unwrap();
        assert_eq!(g1.len(), 3);
        assert_eq!(g2.len(), 5);
        assert_eq!(z[2][4], 21.0);
    }

    #[test]
    fn sobol_linear_model() {
        // y = x1 + 2 x2 with uniform(0,1): variances 1/12 and 4/12 -> S = 0.2, 0.8
        let names = vec!["x1".to_string(), "x2".to_string()];
        let (idx, _) = sobol(|x| x[0] + 2.0 * x[1], &names, &[(0.0, 1.0), (0.0, 1.0)], 40_000, 3).unwrap();
        assert!((idx[0].first - 0.2).abs() < 0.03 && (idx[1].first - 0.8).abs() < 0.03);
        assert!((idx[1].total - 0.8).abs() < 0.03);
    }
}
