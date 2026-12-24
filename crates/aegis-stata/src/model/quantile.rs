//! Quantile regression: `qreg` and `bsqreg`. The coefficients are an exact vertex of the linear
//! program, reached by moving along edges with a weighted median as the step length.

use super::*;

/// The sum the regression minimizes.
fn objective(residuals: &[f64], tau: f64) -> f64 {
    residuals.iter().map(|&r| if r >= 0.0 { tau * r } else { (tau - 1.0) * r }).sum()
}

/// Which observations have a zero residual, picked by size and kept while independent.
fn basis(x: &[Vec<f64>], residuals: &[f64]) -> Option<Vec<usize>> {
    let k = x.len();
    let mut order: Vec<usize> = (0..residuals.len()).collect();
    order.sort_by(|&a, &b| residuals[a].abs().total_cmp(&residuals[b].abs()));
    let mut chosen = Vec::with_capacity(k);
    let mut q: Vec<Vec<f64>> = Vec::with_capacity(k);
    for i in order {
        let mut v: Vec<f64> = x.iter().map(|c| c[i]).collect();
        let before = dot(&v, &v).sqrt();
        for _ in 0..2 {
            for u in &q {
                let s = dot(u, &v);
                v.iter_mut().zip(u).for_each(|(a, b)| *a -= s * b);
            }
        }
        let after = dot(&v, &v).sqrt();
        if after > 1e-7 * before {
            v.iter_mut().for_each(|a| *a /= after);
            q.push(v);
            chosen.push(i);
            if chosen.len() == k {
                return Some(chosen);
            }
        }
    }
    None
}

/// Coefficients of the `tau` quantile. `x` holds columns; `start` may give nearby coefficients.
pub(super) fn solve(ctx: &mut Ctx, x: &[Vec<f64>], y: &[f64], tau: f64, start: Option<&[f64]>) -> Result<Vec<f64>, String> {
    let (n, k) = (y.len(), x.len());
    // columns of unit size, and tiny distinct shifts so that no two points tie
    let scale: Vec<f64> = x.iter().map(|c| (dot(c, c) / n as f64).sqrt().max(1e-300)).collect();
    let z: Vec<Vec<f64>> = x.iter().zip(&scale).map(|(c, s)| c.iter().map(|v| v / s).collect()).collect();
    let size = (total_squares(y, true) / n as f64).sqrt().max(1e-12 * mean(y).abs()).max(1e-300);
    let mut noise = aegis_stem::rng::Rng::new(20_261_224);
    let w: Vec<f64> = y.iter().map(|v| v + 1e-9 * size * (noise.uniform() - 0.5)).collect();
    let mut b: Vec<f64> = match start {
        Some(b) => b.iter().zip(&scale).map(|(b, s)| b * s).collect(),
        None => qr(&z.iter().map(Vec::as_slice).collect::<Vec<_>>()).coefficients(&w),
    };
    let residuals = |b: &[f64]| -> Vec<f64> { w.iter().zip(fitted(&z, b, n)).map(|(y, h)| y - h).collect() };
    let rows = |set: &[usize]| Matrix::from_rows(&set.iter().map(|&i| z.iter().map(|c| c[i]).collect()).collect::<Vec<Vec<f64>>>()).map_err(|e| e.to_string());
    // the median of the residuals is a better place to choose the first points from
    if start.is_none() {
        let mut r = residuals(&b);
        let mut sorted = r.clone();
        sorted.sort_by(f64::total_cmp);
        let shift = sorted[((n as f64 * tau) as usize).min(n - 1)];
        r.iter_mut().for_each(|v| *v -= shift);
        let set = basis(&z, &r).ok_or("the regressors are collinear")?;
        b = rows(&set)?.solve(&set.iter().map(|&i| w[i]).collect::<Vec<_>>()).map_err(|e| e.to_string())?;
    }
    let mut set = basis(&z, &residuals(&b)).ok_or("the regressors are collinear")?;
    let mut steps = 0usize;
    loop {
        ctx.step()?;
        let inverse = rows(&set)?.inverse().map_err(|_| "the regressors are collinear")?;
        b = (0..k).map(|a| (0..k).map(|m| inverse[(a, m)] * w[set[m]]).sum()).collect();
        let r = residuals(&b);
        let mut inside = vec![false; n];
        set.iter().for_each(|&i| inside[i] = true);
        let mut g = vec![0.0; k];
        for i in (0..n).filter(|&i| !inside[i]) {
            let psi = if r[i] >= 0.0 { tau } else { tau - 1.0 };
            g.iter_mut().zip(&z).for_each(|(g, c)| *g += psi * c[i]);
        }
        // moving point m off the line upwards or downwards changes the objective at this rate
        let mut best: Option<(usize, f64, f64)> = None;
        for m in 0..k {
            let along: f64 = (0..k).map(|a| g[a] * inverse[(a, m)]).sum();
            for (sign, rate) in [(1.0, -along + (1.0 - tau)), (-1.0, along + tau)] {
                if rate < -1e-9 && best.is_none_or(|b| rate < b.2) {
                    best = Some((m, sign, rate));
                }
            }
        }
        let Some((m, sign, mut rate)) = best else { break };
        let direction: Vec<f64> = (0..k).map(|a| sign * inverse[(a, m)]).collect();
        let change = fitted(&z, &direction, n);
        let mut stops: Vec<(f64, usize)> =
            (0..n).filter(|&i| !inside[i] && change[i].abs() > 1e-11 && r[i] / change[i] > 0.0).map(|i| (r[i] / change[i], i)).collect();
        // each residual that changes sign adds its slope; the best step is where the rate turns up
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut entering = None;
        for (_, i) in stops {
            rate += change[i].abs();
            if rate >= 0.0 {
                entering = Some(i);
                break;
            }
        }
        let Some(i) = entering else { return Err("convergence not achieved".into()) };
        set[m] = i;
        steps += 1;
        if steps > 50 * (n + k) {
            return Err("convergence not achieved".into());
        }
    }
    // the same points with the outcome as it is
    let b = rows(&set)?.solve(&set.iter().map(|&i| y[i]).collect::<Vec<_>>()).map_err(|e| e.to_string())?;
    Ok(b.iter().zip(&scale).map(|(b, s)| b / s).collect())
}

/// Hall and Sheather's bandwidth.
fn bandwidth(n: f64, tau: f64) -> f64 {
    let q = special::norm_inv(tau);
    let f = special::norm_pdf(q);
    let h = n.powf(-1.0 / 3.0) * special::norm_inv(0.975).powf(2.0 / 3.0) * (1.5 * f * f / (2.0 * q * q + 1.0)).powf(1.0 / 3.0);
    // both sides must stay inside (0, 1)
    h.min(0.999 * tau).min(0.999 * (1.0 - tau))
}

/// `qreg y x, quantile(.5) vce(robust)` and `bsqreg y x, reps(#)`
pub fn qreg(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("quantile", 1), ("vce", 3), ("robust", 1), ("reps", 1), ("level", 3), ("nolog", 5)])?;
    let tau = match c.option("quantile", 1) {
        Some(t) => {
            let q: f64 = t.trim().trim_end_matches('%').parse().map_err(|_| "quantile(#) needs a number")?;
            if q >= 1.0 {
                q / 100.0
            } else {
                q
            }
        }
        None => 0.5,
    };
    if !(tau > 0.0 && tau < 1.0) {
        return Err("quantile() must be between 0 and 1".into());
    }
    let boot = c.name == "bsqreg";
    let robust = match c.option("vce", 3).map(str::trim) {
        None => c.has("robust", 1),
        Some(v) if script::matches_abbrev(v.split(',').next().unwrap_or(v), "robust", 1) => true,
        Some("iid") => false,
        Some(v) => return Err(format!("vce({v}) is not supported after qreg (iid, robust, bootstrap)")),
    };
    let (depvar, words) = split_words(&c.body)?;
    let d = design(ctx, c, &depvar, &words, true, &[])?;
    let (n, k) = (d.rows.len(), d.x.len());
    if n <= k {
        return Err("insufficient observations".into());
    }
    let b = solve(ctx, &d.x, &d.y, tau, None)?;
    let residuals: Vec<f64> = d.y.iter().zip(fitted(&d.x, &b, n)).map(|(y, h)| y - h).collect();
    let min_dev = objective(&residuals, tau);
    let center = solve(ctx, &[vec![1.0; n]], &d.y, tau, None)?[0];
    let raw_dev = objective(&d.y.iter().map(|y| y - center).collect::<Vec<_>>(), tau);
    let xtx = qr(&d.x.iter().map(Vec::as_slice).collect::<Vec<_>>()).xtx_inverse();
    let mut sparsity = f64::NAN;
    let mut h = f64::NAN;
    let mut reps = 0;
    let v = if boot {
        reps = match c.option("reps", 1) {
            Some(r) => r.trim().parse().ok().filter(|r| (2..=100_000).contains(r)).ok_or("reps() needs a whole number of at least 2")?,
            None => 20,
        };
        let mut draws: Vec<Vec<f64>> = Vec::with_capacity(reps);
        while draws.len() < reps {
            let take: Vec<usize> = (0..n).map(|_| ctx.s.rng.below(n as u64) as usize).collect();
            let x: Vec<Vec<f64>> = d.x.iter().map(|c| take.iter().map(|&i| c[i]).collect()).collect();
            let y: Vec<f64> = take.iter().map(|&i| d.y[i]).collect();
            // a resample may leave the coefficients unidentified: draw again
            if qr(&x.iter().map(Vec::as_slice).collect::<Vec<_>>()).keep.len() == k {
                draws.push(solve(ctx, &x, &y, tau, Some(&b))?);
            }
        }
        let means: Vec<f64> = (0..k).map(|j| draws.iter().map(|r| r[j]).sum::<f64>() / reps as f64).collect();
        (0..k).map(|a| (0..k).map(|m| draws.iter().map(|r| (r[a] - means[a]) * (r[m] - means[m])).sum::<f64>() / (reps - 1) as f64).collect()).collect()
    } else {
        h = bandwidth(n as f64, tau);
        let up = solve(ctx, &d.x, &d.y, tau + h, Some(&b))?;
        let down = solve(ctx, &d.x, &d.y, tau - h, Some(&b))?;
        let slope: Vec<f64> = up.iter().zip(&down).map(|(a, b)| (a - b) / (2.0 * h)).collect();
        let center: Vec<f64> = d.x.iter().map(|c| mean(c)).collect();
        sparsity = dot(&center, &slope);
        if robust {
            // the density at each observation from its own fitted quantiles
            let density: Vec<f64> = fitted(&d.x, &slope, n).iter().map(|s| if *s > 1e-12 * sparsity.abs() { 1.0 / s } else { 0.0 }).collect();
            let hessian: Vec<Vec<f64>> = (0..k).map(|a| (0..k).map(|m| (0..n).map(|i| d.x[a][i] * density[i] * d.x[m][i]).sum()).collect()).collect();
            let bread = Matrix::from_rows(&hessian).and_then(|m| m.inverse()).map_err(|_| "the variance matrix is singular")?.to_rows();
            scaled(sandwich(&bread, &d.x, &vec![1.0; n], None), tau * (1.0 - tau))
        } else {
            scaled(xtx, tau * (1.0 - tau) * sparsity * sparsity)
        }
    };
    let name = if tau == 0.5 { "Median regression".to_string() } else { format!("{} Quantile regression", num(tau)) };
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        ("Raw sum of deviations".into(), format!("{} (about {})", num(raw_dev), num(center))),
        ("Min sum of deviations".into(), num(min_dev)),
        ("Pseudo R2".into(), fixed(1.0 - min_dev / raw_dev, 4)),
    ];
    if boot {
        lines.push(("Replications".into(), reps.to_string()));
    }
    note_omitted(ctx, &d.omitted);
    let mut stats = limited::stat_list(&[
        ("N", n as f64),
        ("q", tau),
        ("q_v", center),
        ("sum_adev", min_dev),
        ("sum_rdev", raw_dev),
        ("df_m", (k - 1) as f64),
        ("rank", k as f64),
        ("sparsity", sparsity),
        ("bwidth", h),
        ("reps", reps as f64),
    ]);
    stats.retain(|s| !s.1.is_nan() && (s.0 != "reps" || boot));
    let vce = if boot {
        "Bootstrap"
    } else if robust {
        "Robust"
    } else {
        "Classical"
    };
    let est =
        Estimate { terms: d.terms, link: Link::Identity, stats, vce: vce.into(), ..Estimate::named(&c.name, &depvar, Vec::new(), b, v, Some((n - k) as f64)) };
    show_and_post(ctx, est, &d.rows, &name, &lines, c, None)
}
