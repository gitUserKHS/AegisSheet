//! Models fitted by maximum likelihood with one extra parameter or a choice of family:
//! `tobit`, `nbreg` and `glm`.

use super::*;

/// Log likelihood of one observation with its derivatives in the index `xb` and in one further
/// parameter: first (xb, a), second (xb xb, xb a, a a).
#[derive(Clone, Copy, Default)]
struct Point {
    ll: f64,
    g: [f64; 2],
    h: [f64; 3],
}

pub(super) struct Fit {
    /// coefficients, then the further parameter if the model has one
    pub b: Vec<f64>,
    pub cov: Vec<Vec<f64>>,
    pub ll: f64,
    /// derivatives per observation, one column per parameter
    pub scores: Vec<Vec<f64>>,
}

/// Log likelihood of one observation at the values of its indexes. Fills the first derivatives in
/// them and the second ones, row by row; both arrive as zeros.
type Likelihood<'a> = dyn Fn(usize, &[f64], &mut [f64], &mut [f64]) -> f64 + 'a;

/// Newton's method for `sum f(i, xb_i, a)`; the Hessian is exact.
fn maximize(ctx: &mut Ctx, x: &[Vec<f64>], offset: &[f64], start: Vec<f64>, extra: bool, f: &dyn Fn(usize, f64, f64) -> Point) -> Result<Fit, String> {
    let n = offset.len();
    let one = vec![1.0; n];
    let mut indexes: Vec<Vec<&[f64]>> = vec![x.iter().map(Vec::as_slice).collect()];
    if extra {
        indexes.push(vec![&one]);
    }
    maximize_indexes(ctx, n, &indexes, start, &|i, eta, g, h| {
        let p = f(i, eta[0] + offset[i], eta.get(1).copied().unwrap_or(0.0));
        g[0] = p.g[0];
        h[0] = p.h[0];
        if extra {
            g[1] = p.g[1];
            (h[1], h[2], h[3]) = (p.h[1], p.h[1], p.h[2]);
        }
        p.ll
    })
}

/// Newton's method for a likelihood of several indexes, each a linear combination of its own
/// columns. The parameters are the coefficients of the first index, then of the second and so on.
pub(super) fn maximize_indexes(ctx: &mut Ctx, n: usize, indexes: &[Vec<&[f64]>], start: Vec<f64>, f: &Likelihood) -> Result<Fit, String> {
    let m = indexes.len();
    let owner: Vec<usize> = indexes.iter().enumerate().flat_map(|(e, c)| std::iter::repeat_n(e, c.len())).collect();
    let x: Vec<&[f64]> = indexes.iter().flatten().copied().collect();
    let p = x.len();
    let scale: Vec<f64> = x.iter().map(|c| (dot(c, c) / n as f64).sqrt().max(1e-300)).collect();
    let z: Vec<Vec<f64>> = x.iter().zip(&scale).map(|(c, s)| c.iter().map(|v| v / s).collect()).collect();
    let mut b: Vec<f64> = start.iter().zip(&scale).map(|(v, s)| v * s).collect();
    struct Points {
        ll: f64,
        /// `m` numbers per observation, and `m * m`
        g: Vec<f64>,
        h: Vec<f64>,
    }
    let points = |b: &[f64]| -> Points {
        let mut eta = vec![0.0; n * m];
        for ((column, &e), &beta) in z.iter().zip(&owner).zip(b) {
            column.iter().enumerate().for_each(|(i, v)| eta[i * m + e] += beta * v);
        }
        let mut out = Points { ll: 0.0, g: vec![0.0; n * m], h: vec![0.0; n * m * m] };
        for i in 0..n {
            out.ll += f(i, &eta[i * m..(i + 1) * m], &mut out.g[i * m..(i + 1) * m], &mut out.h[i * m * m..(i + 1) * m * m]);
        }
        out
    };
    let gradient_of =
        |pts: &Points| -> Vec<f64> { z.iter().zip(&owner).map(|(c, &e)| c.iter().enumerate().map(|(i, v)| v * pts.g[i * m + e]).sum()).collect() };
    // minus the second derivatives
    let information = |pts: &Points| -> Vec<Vec<f64>> {
        let mut out = vec![vec![0.0; p]; p];
        for a in 0..p {
            for c in a..p {
                let place = owner[a] * m + owner[c];
                out[a][c] = -(0..n).map(|i| z[a][i] * pts.h[i * m * m + place] * z[c][i]).sum::<f64>();
                out[c][a] = out[a][c];
            }
        }
        out
    };
    let mut pts = points(&b);
    let mut ll = pts.ll;
    if !ll.is_finite() {
        return Err("initial values not feasible; convergence not achieved".into());
    }
    let mut converged = false;
    for _ in 0..200 {
        ctx.step()?;
        let g = gradient_of(&pts);
        let info = information(&pts);
        let size = info.iter().enumerate().map(|(i, r)| r[i].abs()).fold(0.0, f64::max).max(1e-300);
        let mut ridge = 0.0;
        let step = loop {
            let mut m = info.clone();
            m.iter_mut().enumerate().for_each(|(i, r)| r[i] += ridge);
            let solved = Matrix::from_rows(&m).ok().filter(|m| m.cholesky().is_ok()).and_then(|m| m.solve(&g).ok());
            if let Some(s) = solved.filter(|s| s.iter().all(|v| v.is_finite())) {
                break s;
            }
            ridge = if ridge == 0.0 { 1e-10 * size } else { ridge * 10.0 };
            if ridge > 1e6 * size {
                return Err("convergence not achieved".into());
            }
        };
        let decrement = dot(&step, &g);
        let mut length = 1.0;
        let mut moved = false;
        for _ in 0..50 {
            let trial: Vec<f64> = b.iter().zip(&step).map(|(b, s)| b + length * s).collect();
            let next = points(&trial);
            // close to the top, rounding of the terms outweighs what a step gains
            let slack = if decrement < 1e-5 { 1e-9 } else { 1e-13 };
            if next.ll.is_finite() && next.ll >= ll - slack * ll.abs() {
                b = trial;
                ll = next.ll;
                pts = next;
                moved = true;
                break;
            }
            length /= 2.0;
        }
        if ridge == 0.0 && (decrement < 1e-14 * (1.0 + ll.abs()) || (!moved && decrement < 1e-6)) {
            converged = true;
            break;
        }
        if !moved {
            break;
        }
    }
    if !converged || b.iter().any(|v| !v.is_finite()) {
        return Err("convergence not achieved".into());
    }
    let inverse = Matrix::from_rows(&information(&pts)).and_then(|m| m.inverse()).map_err(|_| "the variance matrix is singular")?;
    let cov = (0..p).map(|a| (0..p).map(|c| inverse[(a, c)] / (scale[a] * scale[c])).collect()).collect();
    let scores = x.iter().zip(&owner).map(|(c, &e)| c.iter().enumerate().map(|(i, v)| v * pts.g[i * m + e]).collect()).collect();
    Ok(Fit { b: b.iter().zip(&scale).map(|(v, s)| v / s).collect(), cov, ll, scores })
}

/// The covariance `vce()` asks for, and the number of clusters.
pub(super) fn covariance(ctx: &Ctx, vce: &Vce, fit: &Fit, rows: &[usize]) -> Result<(Vec<Vec<f64>>, Option<usize>), String> {
    let n = rows.len() as f64;
    let ones = vec![1.0; rows.len()];
    let (v, clusters) = match vce {
        Vce::Classical => (fit.cov.clone(), None),
        Vce::Cluster(var) => {
            let (ids, g) = cluster_ids(&ctx.s.data, *var, rows);
            if g < 2 {
                return Err("at least two clusters are needed".into());
            }
            (scaled(sandwich(&fit.cov, &fit.scores, &ones, Some((&ids, g))), g as f64 / (g - 1) as f64), Some(g))
        }
        _ => (scaled(sandwich(&fit.cov, &fit.scores, &ones, None), n / (n - 1.0)), None),
    };
    check_finite(&v)?;
    Ok((v, clusters))
}

/// `offset(var)` or `exposure(var)` as an expression to add to the index.
pub(super) fn offset_option(ctx: &Ctx, c: &Command) -> Result<Option<String>, String> {
    let name = |text: &str| -> Result<String, String> { Ok(ctx.s.data.vars[ctx.s.data.index_of(text.trim())?].name.clone()) };
    match (c.option("offset", 3), c.option("exposure", 1)) {
        (Some(_), Some(_)) => Err("only one of offset() and exposure() may be given".into()),
        (Some(v), None) => name(v).map(Some),
        (None, Some(v)) => name(v).map(|v| Some(format!("ln({v})"))),
        (None, None) => Ok(None),
    }
}

/// Values of an offset for the given observations; zeros without one.
pub(super) fn offset_values(ctx: &mut Ctx, offset: Option<&str>, rows: &[usize]) -> Result<Vec<f64>, String> {
    let Some(text) = offset else { return Ok(vec![0.0; rows.len()]) };
    evaluate_rows(ctx, text, rows)?.iter().map(Val::num).collect()
}

/// Variables that must be present besides the model: the cluster and the offset.
pub(super) fn extra_variables(ctx: &Ctx, c: &Command, vce: &Vce) -> Result<Vec<usize>, String> {
    let mut extra = Vec::new();
    if let Vce::Cluster(v) = vce {
        extra.push(*v);
    }
    for (name, min) in [("offset", 3), ("exposure", 1)] {
        if let Some(v) = c.option(name, min) {
            extra.push(ctx.s.data.index_of(v.trim())?);
        }
    }
    Ok(extra)
}

pub(super) fn aside(name: &str) -> Term {
    Term { name: name.into(), factors: vec![Factor::Outside] }
}

pub(super) fn vce_name(vce: &Vce) -> String {
    match vce {
        Vce::Classical => "Classical",
        Vce::Cluster(_) => "Cluster",
        _ => "Robust",
    }
    .into()
}

pub(super) fn stat_list(stats: &[(&str, f64)]) -> Vec<(String, f64)> {
    stats.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

// ---- tobit --------------------------------------------------------------------------------------

/// `ln Phi(z)` and `phi(z) / Phi(z)`, also far in the tail.
fn log_cdf(z: f64) -> (f64, f64) {
    if z > -30.0 {
        let cdf = special::norm_cdf(z);
        return (cdf.ln(), special::norm_pdf(z) / cdf);
    }
    // 1/lambda = 1/(t + 1/(t + 2/(t + 3/(t + ...)))) with t = -z
    let t = -z;
    let ratio = (1..=20).rev().fold(t, |tail, j| t + f64::from(j) / tail);
    (-0.5 * z * z - 0.5 * (2.0 * std::f64::consts::PI).ln() - ratio.ln(), ratio)
}

/// `tobit y x, ll(#) ul(#)`: linear regression with a censored outcome.
pub fn tobit(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("ll", 2), ("ul", 2), ("robust", 1), ("vce", 3), ("cluster", 2), ("noconstant", 4), ("level", 3), ("nolog", 5)])?;
    if !c.has("ll", 2) && !c.has("ul", 2) {
        return Err("tobit needs the censoring limits: ll(#), ul(#) or both".into());
    }
    let (depvar, words) = split_words(&c.body)?;
    let vce = vce_option(ctx, c)?;
    let extra = extra_variables(ctx, c, &vce)?;
    let d = design(ctx, c, &depvar, &words, !c.has("noconstant", 4), &extra)?;
    let (n, k) = (d.rows.len(), d.x.len());
    if k == 0 || n <= k + 1 {
        return Err("insufficient observations".into());
    }
    let mut limit = |name: &str, end: f64| -> Result<f64, String> {
        match c.option(name, 2) {
            None => Ok(if name == "ll" { f64::NEG_INFINITY } else { f64::INFINITY }),
            Some("") => Ok(end),
            Some(text) => ctx.evaluate(text)?.num(),
        }
    };
    let lower = limit("ll", d.y.iter().copied().fold(f64::INFINITY, f64::min))?;
    let upper = limit("ul", d.y.iter().copied().fold(f64::NEG_INFINITY, f64::max))?;
    if !(lower < upper) {
        return Err("the lower limit must be below the upper limit".into());
    }
    let left = d.y.iter().filter(|y| **y <= lower).count();
    let right = d.y.iter().filter(|y| **y >= upper).count();
    if n - left - right <= 1 {
        return Err("insufficient observations: nearly all are censored".into());
    }
    let fit = censored(ctx, &d.x, &d.y, lower, upper)?;
    let (v, clusters) = covariance(ctx, &vce, &fit, &d.rows)?;
    let slopes: Vec<usize> = (0..k - usize::from(d.constant)).collect();
    let df_m = slopes.len();
    let df_r = (n - df_m) as f64;
    let ll_0 = if d.constant { censored(ctx, &[vec![1.0; n]], &d.y, lower, upper)?.ll } else { f64::NAN };
    let (test, value, prob, name) = if vce == Vce::Classical && d.constant {
        let chi2 = 2.0 * (fit.ll - ll_0);
        (format!("LR chi2({df_m})"), chi2, chi2_tail(chi2, df_m as f64), "chi2")
    } else {
        let f = quadratic(&v, &fit.b, &slopes).map_or(f64::NAN, |w| w / df_m.max(1) as f64);
        (format!("F({df_m}, {df_r:.0})"), f, f_tail(f, df_m as f64, df_r), "F")
    };
    let pseudo = 1.0 - fit.ll / ll_0;
    let shown = |x: f64| if x.is_finite() { num(x) } else { if x > 0.0 { "+inf" } else { "-inf" }.into() };
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        ("       Uncensored".into(), (n - left - right).to_string()),
        ("Limits: Lower".into(), shown(lower)),
        ("       Left-censored".into(), left.to_string()),
        ("        Upper".into(), shown(upper)),
        ("       Right-censored".into(), right.to_string()),
        (test, fixed(value, 2)),
        (format!("Prob > {name}"), fixed(prob, 4)),
        ("Log likelihood".into(), table::general(fit.ll, 12)),
        ("Pseudo R2".into(), fixed(pseudo, 4)),
    ];
    lines.extend(clusters.map(|g| ("Number of clusters".to_string(), g.to_string())));
    note_omitted(ctx, &d.omitted);
    let mut terms = d.terms;
    terms.push(aside(&format!("/var(e.{depvar})")));
    let mut stats = stat_list(&[
        ("N", n as f64),
        ("N_unc", (n - left - right) as f64),
        ("N_lc", left as f64),
        ("N_rc", right as f64),
        ("ll", fit.ll),
        ("ll_0", ll_0),
        (name, value),
        ("r2_p", pseudo),
        ("df_m", df_m as f64),
        ("rank", (k + 1) as f64),
        ("sigma", fit.b[k].sqrt()),
    ]);
    stats.extend(clusters.map(|g| ("N_clust".to_string(), g as f64)));
    stats.extend([("llopt", lower), ("ulopt", upper)].iter().filter(|x| x.1.is_finite()).map(|(k, v)| (k.to_string(), *v)));
    let est = Estimate { terms, link: Link::Identity, stats, vce: vce_name(&vce), ..Estimate::named("tobit", &depvar, Vec::new(), fit.b, v, Some(df_r)) };
    show_and_post(ctx, est, &d.rows, "Tobit regression", &lines, c, None)
}

/// Fits in Olsen's parameters `xb/sigma` and `1/sigma`, where the likelihood has a single peak,
/// and returns coefficients and the error variance.
fn censored(ctx: &mut Ctx, x: &[Vec<f64>], y: &[f64], lower: f64, upper: f64) -> Result<Fit, String> {
    let (n, k) = (y.len(), x.len());
    // work with an outcome of unit size
    let s = (total_squares(y, true) / n as f64).sqrt();
    let s = if s > 0.0 { s } else { return Err("the outcome does not vary".into()) };
    let u: Vec<f64> = y.iter().map(|v| v / s).collect();
    let (lo, hi) = (lower / s, upper / s);
    let q = qr(&x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let ols = q.coefficients(&u);
    let hat = fitted(x, &ols, n);
    let sigma = (u.iter().zip(&hat).map(|(a, b)| (a - b) * (a - b)).sum::<f64>() / n as f64).sqrt().max(1e-6);
    let mut start: Vec<f64> = ols.iter().map(|b| b / sigma).collect();
    start.push(1.0 / sigma);
    let point = |i: usize, xb: f64, theta: f64| -> Point {
        if theta <= 0.0 {
            return Point { ll: f64::NEG_INFINITY, ..Point::default() };
        }
        let y = u[i];
        let (z, dx, dt) = if y <= lo {
            (theta * lo - xb, -1.0, lo)
        } else if y >= hi {
            (xb - theta * hi, 1.0, -hi)
        } else {
            let e = theta * y - xb;
            return Point {
                ll: theta.ln() - 0.5 * (2.0 * std::f64::consts::PI).ln() - 0.5 * e * e,
                g: [e, 1.0 / theta - e * y],
                h: [-1.0, y, -1.0 / (theta * theta) - y * y],
            };
        };
        let (ll, lambda) = log_cdf(z);
        let slope = -lambda * (z + lambda);
        Point { ll, g: [lambda * dx, lambda * dt], h: [slope, slope * dx * dt, slope * dt * dt] }
    };
    let fit = maximize(ctx, x, &vec![0.0; n], start, true, &point)?;
    let theta = fit.b[k];
    // d(beta, sigma^2) / d(delta, theta), in the units of y
    let mut j = vec![vec![0.0; k + 1]; k + 1];
    for a in 0..k {
        j[a][a] = s / theta;
        j[a][k] = -s * fit.b[a] / (theta * theta);
    }
    j[k][k] = -2.0 * s * s / theta.powi(3);
    let mut b: Vec<f64> = fit.b[..k].iter().map(|v| s * v / theta).collect();
    b.push(s * s / (theta * theta));
    let p = k + 1;
    let half: Vec<Vec<f64>> = (0..p).map(|a| (0..p).map(|c| (0..p).map(|m| j[a][m] * fit.cov[m][c]).sum()).collect()).collect();
    let cov: Vec<Vec<f64>> = (0..p).map(|a| (0..p).map(|c| (0..p).map(|m| half[a][m] * j[c][m]).sum()).collect()).collect();
    // scores in the new parameters: multiplied by the inverse Jacobian
    let inverse = Matrix::from_rows(&j).and_then(|m| m.inverse()).map_err(|_| "the variance matrix is singular")?;
    let scores = (0..p).map(|c| (0..n).map(|i| (0..p).map(|m| fit.scores[m][i] * inverse[(m, c)]).sum()).collect()).collect();
    let uncensored = u.iter().filter(|v| **v > lo && **v < hi).count();
    Ok(Fit { b, cov, ll: fit.ll - uncensored as f64 * s.ln(), scores })
}

/// `predict, pr(a,b) e(a,b) ystar(a,b)` after tobit, from the prediction and the error variance.
pub(super) fn between(kind: &str, a: f64, b: f64, xb: f64, sigma: f64) -> f64 {
    let z = |x: f64| (x - xb) / sigma;
    let cdf = |x: f64| {
        if x == f64::NEG_INFINITY {
            0.0
        } else if x == f64::INFINITY {
            1.0
        } else {
            special::norm_cdf(z(x))
        }
    };
    let pdf = |x: f64| if x.is_infinite() { 0.0 } else { special::norm_pdf(z(x)) };
    let inside = cdf(b) - cdf(a);
    let mean = xb + sigma * (pdf(a) - pdf(b)) / inside;
    match kind {
        "pr" => inside,
        "e" => mean,
        _ => {
            let edge = |x: f64, share: f64| if x.is_infinite() { 0.0 } else { x * share };
            edge(a, cdf(a)) + edge(b, 1.0 - cdf(b)) + if inside > 0.0 { inside * mean } else { 0.0 }
        }
    }
}

// ---- negative binomial --------------------------------------------------------------------------

/// Digamma and trigamma for positive arguments.
fn polygamma(mut x: f64) -> (f64, f64) {
    let (mut d, mut t) = (0.0, 0.0);
    while x < 10.0 {
        d -= 1.0 / x;
        t += 1.0 / (x * x);
        x += 1.0;
    }
    let w = 1.0 / (x * x);
    d += x.ln() - 0.5 / x - w * (1.0 / 12.0 - w * (1.0 / 120.0 - w * (1.0 / 252.0 - w * (1.0 / 240.0 - w / 132.0))));
    t += 1.0 / x + 0.5 * w + w / x * (1.0 / 6.0 - w * (1.0 / 30.0 - w * (1.0 / 42.0 - w * (1.0 / 30.0 - w * 5.0 / 66.0))));
    (d, t)
}

/// `ln G(m+y) - ln G(m)` with its first two derivatives in `m`; exact sums for whole `y`.
fn rising(m: f64, y: f64) -> (f64, f64, f64) {
    if y.fract() == 0.0 && y < 1000.0 {
        return (0..y as u32).map(|j| m + f64::from(j)).fold((0.0, 0.0, 0.0), |(a, b, c), v| (a + v.ln(), b + 1.0 / v, c - 1.0 / (v * v)));
    }
    let ((d1, t1), (d0, t0)) = (polygamma(m + y), polygamma(m));
    (special::ln_gamma(m + y) - special::ln_gamma(m), d1 - d0, t1 - t0)
}

/// One count in `xb` and `ln alpha`, variance `mu (1 + alpha mu)`.
fn negative_binomial(y: f64, xb: f64, ln_alpha: f64) -> Point {
    let m = (-ln_alpha).exp();
    let mu = xb.min(700.0).exp();
    let (ln_rise, d_rise, dd_rise) = rising(m, y);
    // ln(m / (m + mu)) without cancellation
    let ln_p = -(mu / m).ln_1p();
    let ll = ln_rise - special::ln_gamma(y + 1.0) + m * ln_p + y * (xb - (m + mu).ln());
    let sum = m + mu;
    let first = (y - mu) * m / sum;
    let dm = d_rise + ln_p + (mu - y) / sum;
    let ddm = dd_rise + mu / (m * sum) - (mu - y) / (sum * sum);
    Point { ll, g: [first, -m * dm], h: [-mu * m * (m + y) / (sum * sum), -m * (y - mu) * mu / (sum * sum), m * m * ddm + m * dm] }
}

fn poisson_point(y: f64, xb: f64) -> Point {
    let mu = xb.min(700.0).exp();
    Point { ll: y * xb - mu - special::ln_gamma(y + 1.0), g: [y - mu, 0.0], h: [-mu, 0.0, 0.0] }
}

/// `nbreg y x [, irr exposure() offset()]`
pub fn nbreg(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[
        ("robust", 1),
        ("vce", 3),
        ("cluster", 2),
        ("noconstant", 4),
        ("level", 3),
        ("irr", 3),
        ("offset", 3),
        ("exposure", 1),
        ("dispersion", 1),
        ("nolrtest", 6),
        ("nolog", 5),
    ])?;
    if c.option("dispersion", 1).is_some_and(|d| !script::matches_abbrev(d.trim(), "mean", 1)) {
        return Err("only dispersion(mean) is supported".into());
    }
    let (depvar, words) = split_words(&c.body)?;
    let vce = vce_option(ctx, c)?;
    let extra = extra_variables(ctx, c, &vce)?;
    let d = design(ctx, c, &depvar, &words, !c.has("noconstant", 4), &extra)?;
    let (n, k) = (d.rows.len(), d.x.len());
    if k == 0 || n <= k + 1 {
        return Err("insufficient observations".into());
    }
    if d.y.iter().any(|&v| v < 0.0) {
        return Err("nbreg needs a dependent variable that is never negative".into());
    }
    if d.y.iter().all(|&v| v == d.y[0]) {
        return Err("outcome does not vary".into());
    }
    let offset = offset_option(ctx, c)?;
    let shift = offset_values(ctx, offset.as_deref(), &d.rows)?;
    if shift.iter().any(|v| !v.is_finite()) {
        return Err("exposure() must be greater than zero".into());
    }
    let y = &d.y;
    let both = |ctx: &mut Ctx, x: &[Vec<f64>]| -> Result<(Fit, Fit), String> {
        let mut start = vec![0.0; x.len()];
        if d.constant {
            start[x.len() - 1] = (y.iter().sum::<f64>() / shift.iter().map(|o| o.exp()).sum::<f64>()).ln();
        }
        let poisson = maximize(ctx, x, &shift, start, false, &|i, xb, _| poisson_point(y[i], xb))?;
        // the variance over the mean suggests where alpha is
        let mut hat = fitted(x, &poisson.b, n);
        hat.iter_mut().zip(&shift).for_each(|(h, o)| *h = (*h + o).exp());
        let excess: f64 = y.iter().zip(&hat).map(|(y, m)| (y - m) * (y - m) - y).sum();
        let alpha = (excess / hat.iter().map(|m| m * m).sum::<f64>()).clamp(1e-3, 1e3);
        let mut start = poisson.b.clone();
        start.push(alpha.ln());
        let fit = maximize(ctx, x, &shift, start, true, &|i, xb, a| negative_binomial(y[i], xb, a.clamp(-30.0, 30.0)))?;
        Ok((poisson, fit))
    };
    let failed = |e: String| {
        if e.contains("singular") || e.contains("convergence") {
            format!("{e}: the counts may not vary more than a Poisson model allows")
        } else {
            e
        }
    };
    let (poisson, fit) = both(ctx, &d.x).map_err(failed)?;
    let (v, clusters) = covariance(ctx, &vce, &fit, &d.rows)?;
    let slopes: Vec<usize> = (0..k - usize::from(d.constant)).collect();
    let df_m = slopes.len();
    let ll_0 = if d.constant { both(ctx, &[vec![1.0; n]]).map_err(failed)?.1.ll } else { f64::NAN };
    let (kind, chi2) =
        if vce == Vce::Classical && d.constant { ("LR", 2.0 * (fit.ll - ll_0)) } else { ("Wald", quadratic(&v, &fit.b, &slopes).unwrap_or(f64::NAN)) };
    let pseudo = 1.0 - fit.ll / ll_0;
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        (format!("{kind} chi2({df_m})"), fixed(chi2, 2)),
        ("Dispersion".into(), "mean".into()),
        ("Prob > chi2".into(), fixed(if df_m == 0 { f64::NAN } else { chi2_tail(chi2, df_m as f64) }, 4)),
        ("Log likelihood".into(), table::general(fit.ll, 12)),
        ("Pseudo R2".into(), fixed(pseudo, 4)),
    ];
    lines.extend(clusters.map(|g| ("Number of clusters".to_string(), g.to_string())));
    note_omitted(ctx, &d.omitted);
    let mut terms = d.terms;
    terms.push(aside("/lnalpha"));
    let alpha = fit.b[k].exp();
    let chibar = (2.0 * (fit.ll - poisson.ll)).max(0.0);
    let rank = (k + 1) as f64;
    let mut stats = stat_list(&[
        ("N", n as f64),
        ("ll", fit.ll),
        ("ll_0", ll_0),
        ("ll_c", poisson.ll),
        ("chi2", chi2),
        ("chi2_c", chibar),
        ("r2_p", pseudo),
        ("df_m", df_m as f64),
        ("rank", rank),
        ("alpha", alpha),
        ("aic", -2.0 * fit.ll + 2.0 * rank),
        ("bic", -2.0 * fit.ll + (n as f64).ln() * rank),
    ]);
    stats.extend(clusters.map(|g| ("N_clust".to_string(), g as f64)));
    let se = alpha * v[k][k].sqrt();
    let ln_alpha = (fit.b[k], v[k][k].sqrt());
    let est = Estimate { terms, link: Link::Log, stats, vce: vce_name(&vce), offset, ..Estimate::named("nbreg", &depvar, Vec::new(), fit.b, v, None) };
    let crit = est.critical(level_of(c)?);
    show_and_post(ctx, est, &d.rows, "Negative binomial regression", &lines, c, c.has("irr", 3).then_some("IRR"))?;
    ctx.print(&format!(
        "alpha = {}   Std. err. = {}   [{}, {}]",
        num(alpha),
        num(se),
        num((ln_alpha.0 - crit * ln_alpha.1).exp()),
        num((ln_alpha.0 + crit * ln_alpha.1).exp())
    ));
    if vce == Vce::Classical {
        let p = if chibar > 0.0 { 0.5 * chi2_tail(chibar, 1.0) } else { 1.0 };
        ctx.print(&format!("LR test of alpha=0: chibar2(01) = {}   Prob >= chibar2 = {}", fixed(chibar, 2), fixed(p, 3)));
    }
    Ok(())
}

// ---- generalized linear models ------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Family {
    Gaussian,
    Binomial,
    Poisson,
    NegativeBinomial(f64),
    Gamma,
    InverseGaussian,
}

impl Family {
    /// The variance as a function of the mean, and its derivative; `m` is the number of trials.
    fn variance(self, mu: f64, m: f64) -> (f64, f64) {
        match self {
            Family::Gaussian => (1.0, 0.0),
            Family::Binomial => (mu * (1.0 - mu / m), 1.0 - 2.0 * mu / m),
            Family::Poisson => (mu, 1.0),
            Family::NegativeBinomial(k) => (mu * (1.0 + k * mu), 1.0 + 2.0 * k * mu),
            Family::Gamma => (mu * mu, 2.0 * mu),
            Family::InverseGaussian => (mu.powi(3), 3.0 * mu * mu),
        }
    }

    fn allows(self, mu: f64, m: f64) -> bool {
        mu.is_finite()
            && match self {
                Family::Gaussian => true,
                Family::Binomial => mu > 0.0 && mu < m,
                _ => mu > 0.0,
            }
    }

    /// `predict, response`, `pearson` and `deviance`
    pub fn residual(self, kind: &str, y: f64, mu: f64, m: f64) -> f64 {
        match kind {
            "pearson" => (y - mu) / self.variance(mu, m).0.sqrt(),
            // a missing value stays missing: max() would make it zero
            "deviance" if !(y - mu).is_nan() => (y - mu).signum() * self.deviance(y, mu, m).max(0.0).sqrt(),
            _ => y - mu,
        }
    }

    fn deviance(self, y: f64, mu: f64, m: f64) -> f64 {
        let part = |a: f64, b: f64| if a > 0.0 { a * (a / b).ln() } else { 0.0 };
        match self {
            Family::Gaussian => (y - mu) * (y - mu),
            Family::Binomial => 2.0 * (part(y, mu) + part(m - y, m - mu)),
            Family::Poisson => 2.0 * (part(y, mu) - (y - mu)),
            Family::NegativeBinomial(k) => 2.0 * (part(y, mu) - (1.0 / k + y) * ((1.0 + k * y) / (1.0 + k * mu)).ln()),
            Family::Gamma => -2.0 * ((y / mu).ln() - (y - mu) / mu),
            Family::InverseGaussian => (y - mu) * (y - mu) / (mu * mu * y),
        }
    }

    /// Log likelihood as `glm` reports it: scale 1 except for the normal, which uses `phi`.
    fn log_likelihood(self, y: f64, mu: f64, m: f64, phi: f64) -> f64 {
        let two_pi = 2.0 * std::f64::consts::PI;
        let part = |a: f64, p: f64| if a > 0.0 { a * p.ln() } else { 0.0 };
        match self {
            Family::Gaussian => -0.5 * ((y - mu) * (y - mu) / phi + (two_pi * phi).ln()),
            Family::Binomial => {
                special::ln_gamma(m + 1.0) - special::ln_gamma(y + 1.0) - special::ln_gamma(m - y + 1.0) + part(y, mu / m) + part(m - y, 1.0 - mu / m)
            }
            Family::Poisson => part(y, mu) - mu - special::ln_gamma(y + 1.0),
            Family::NegativeBinomial(k) => negative_binomial(y, mu.ln(), k.ln()).ll,
            Family::Gamma => -y / mu - mu.ln(),
            Family::InverseGaussian => -0.5 * ((y - mu) * (y - mu) / (y * mu * mu) + 3.0 * y.ln() + two_pi.ln()),
        }
    }

    fn names(self) -> (&'static str, String) {
        match self {
            Family::Gaussian => ("Gaussian", "V(u) = 1".into()),
            Family::Binomial => ("Binomial", "V(u) = u*(1-u/m)".into()),
            Family::Poisson => ("Poisson", "V(u) = u".into()),
            Family::NegativeBinomial(k) => ("Neg. binomial", format!("V(u) = u+({})u^2", num(k))),
            Family::Gamma => ("Gamma", "V(u) = u^2".into()),
            Family::InverseGaussian => ("Inverse Gaussian", "V(u) = u^3".into()),
        }
    }
}

fn link_name(link: Link) -> String {
    match link {
        Link::Identity => "g(u) = u",
        Link::Logit => "g(u) = ln(u/(1-u))",
        Link::Probit => "g(u) = invnorm(u)",
        Link::Log => "g(u) = ln(u)",
        Link::Cloglog => "g(u) = ln(-ln(1-u))",
        Link::Loglog => "g(u) = -ln(-ln(u))",
        Link::Power(p) => return format!("g(u) = u^({})", num(p)),
        Link::None => "",
    }
    .into()
}

/// The link itself, for the starting values.
fn linked(link: Link, mu: f64) -> f64 {
    match link {
        Link::Logit => (mu / (1.0 - mu)).ln(),
        Link::Probit => special::norm_inv(mu),
        Link::Log => mu.ln(),
        Link::Cloglog => (-(-mu).ln_1p()).ln(),
        Link::Loglog => -(-mu.ln()).ln(),
        Link::Power(p) => mu.powf(p),
        Link::Identity | Link::None => mu,
    }
}

/// `family(binomial m)`: the family and, for grouped data, what holds the number of trials.
fn family_option(ctx: &Ctx, c: &Command) -> Result<(Family, Option<String>), String> {
    let text = c.option("family", 1).unwrap_or("gaussian");
    let words: Vec<&str> = text.split_whitespace().collect();
    let name = words.first().copied().unwrap_or("gaussian").to_ascii_lowercase();
    let is = |full: &str, min: usize| script::matches_abbrev(&name, full, min);
    let argument = words.get(1).copied();
    let family = if is("gaussian", 3) || is("normal", 3) {
        Family::Gaussian
    } else if is("binomial", 1) || name == "bernoulli" {
        let trials = match argument {
            Some(a) if a.parse::<f64>().is_ok() => Some(a.to_string()),
            Some(a) => Some(ctx.s.data.vars[ctx.s.data.index_of(a)?].name.clone()),
            None => None,
        };
        return Ok((Family::Binomial, trials));
    } else if is("poisson", 1) {
        Family::Poisson
    } else if is("nbinomial", 2) {
        let k: f64 = argument.map_or(Ok(1.0), |a| a.parse().map_err(|_| "family(nbinomial #) needs a number; use nbreg to estimate it".to_string()))?;
        if !(k > 0.0) {
            return Err("family(nbinomial #) needs a positive number".into());
        }
        Family::NegativeBinomial(k)
    } else if is("gamma", 3) {
        Family::Gamma
    } else if is("igaussian", 2) || name == "ivgaussian" {
        Family::InverseGaussian
    } else {
        return Err(format!("family({text}) is not supported (gaussian, binomial, poisson, nbinomial, gamma, igaussian)"));
    };
    if argument.is_some() && !matches!(family, Family::NegativeBinomial(_)) {
        return Err(format!("family({text}) is invalid"));
    }
    Ok((family, None))
}

fn link_option(c: &Command, family: Family) -> Result<Link, String> {
    let Some(text) = c.option("link", 1) else {
        return Ok(match family {
            Family::Gaussian => Link::Identity,
            Family::Binomial => Link::Logit,
            Family::Poisson | Family::NegativeBinomial(_) => Link::Log,
            Family::Gamma => Link::Power(-1.0),
            Family::InverseGaussian => Link::Power(-2.0),
        });
    };
    let words: Vec<&str> = text.split_whitespace().collect();
    let name = words.first().copied().unwrap_or("").to_ascii_lowercase();
    let is = |full: &str, min: usize| script::matches_abbrev(&name, full, min);
    let link = if is("identity", 1) {
        Link::Identity
    } else if name == "log" {
        Link::Log
    } else if is("logit", 4) {
        Link::Logit
    } else if is("probit", 1) && name != "pow" && !is("power", 3) {
        Link::Probit
    } else if is("cloglog", 1) {
        Link::Cloglog
    } else if is("loglog", 4) {
        Link::Loglog
    } else if is("reciprocal", 3) {
        Link::Power(-1.0)
    } else if is("power", 3) {
        let p: f64 = words.get(1).and_then(|p| p.parse().ok()).ok_or("link(power #) needs a number")?;
        match p {
            0.0 => Link::Log,
            1.0 => Link::Identity,
            p => Link::Power(p),
        }
    } else {
        return Err(format!("link({text}) is not supported (identity, log, logit, probit, cloglog, loglog, power #, reciprocal)"));
    };
    if matches!(link, Link::Logit | Link::Probit | Link::Cloglog | Link::Loglog) && family != Family::Binomial {
        return Err(format!("link({text}) needs family(binomial)"));
    }
    Ok(link)
}

/// `glm y x, family() link()`
pub fn glm(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[
        ("family", 1),
        ("link", 1),
        ("robust", 1),
        ("vce", 3),
        ("cluster", 2),
        ("noconstant", 4),
        ("level", 3),
        ("eform", 2),
        ("offset", 3),
        ("exposure", 1),
        ("scale", 3),
        ("irls", 4),
        ("nolog", 5),
    ])?;
    let (depvar, words) = split_words(&c.body)?;
    let (family, trials) = family_option(ctx, c)?;
    let link = link_option(c, family)?;
    let vce = vce_option(ctx, c)?;
    let mut extra = extra_variables(ctx, c, &vce)?;
    if let Some(v) = trials.as_deref().and_then(|t| ctx.s.data.find(t)) {
        extra.push(v);
    }
    let mut d = design(ctx, c, &depvar, &words, !c.has("noconstant", 4), &extra)?;
    let (n, k) = (d.rows.len(), d.x.len());
    if k == 0 || n <= k {
        return Err("insufficient observations".into());
    }
    let m = match &trials {
        Some(t) => offset_values(ctx, Some(t), &d.rows)?,
        None => vec![1.0; n],
    };
    match family {
        Family::Binomial if trials.is_none() => {
            // proportions are allowed; any other value counts as a success
            if d.y.iter().any(|v| !(0.0..=1.0).contains(v)) {
                d.y.iter_mut().for_each(|v| *v = f64::from(u8::from(*v != 0.0)));
            }
        }
        Family::Binomial if d.y.iter().zip(&m).any(|(y, m)| *y < 0.0 || y > m) => return Err(format!("{depvar} must lie between 0 and the number of trials")),
        Family::Poisson | Family::NegativeBinomial(_) if d.y.iter().any(|v| *v < 0.0) => return Err(format!("{depvar} must not be negative")),
        Family::Gamma | Family::InverseGaussian if d.y.iter().any(|v| *v <= 0.0) => return Err(format!("{depvar} must be greater than zero")),
        _ => {}
    }
    let offset = offset_option(ctx, c)?;
    let shift = offset_values(ctx, offset.as_deref(), &d.rows)?;
    if shift.iter().any(|v| !v.is_finite()) {
        return Err("exposure() must be greater than zero".into());
    }
    let ybar = mean(&d.y);
    let means = |xb: &[f64]| -> Vec<f64> { xb.iter().zip(&m).map(|(v, m)| m * link.value(*v)).collect() };
    let allowed = |mu: &[f64]| mu.iter().zip(&m).all(|(mu, m)| family.allows(*mu, *m));
    let deviance = |mu: &[f64]| -> f64 { d.y.iter().zip(mu).zip(&m).map(|((y, mu), m)| family.deviance(*y, *mu, *m)).sum() };
    let index = |b: &[f64]| -> Vec<f64> { fitted(&d.x, b, n).iter().zip(&shift).map(|(v, o)| v + o).collect() };
    // Fisher scoring, that is weighted least squares again and again
    let start = |i: usize| if family == Family::Binomial { (d.y[i] + 0.5) / (m[i] + 1.0) } else { (d.y[i] + ybar) / 2.0 };
    let mut xb: Vec<f64> = (0..n).map(|i| linked(link, start(i))).collect();
    let mut mu = means(&xb);
    if !allowed(&mu) {
        return Err("initial values not feasible; try another link".into());
    }
    let mut dev = f64::INFINITY;
    let mut b: Vec<f64> = Vec::new();
    let mut converged = false;
    for _ in 0..300 {
        ctx.step()?;
        let mut root = vec![0.0; n];
        let mut target = vec![0.0; n];
        for i in 0..n {
            let slope = m[i] * link.slope(xb[i]);
            root[i] = (slope * slope / family.variance(mu[i], m[i]).0).sqrt();
            target[i] = root[i] * (xb[i] - shift[i] + (d.y[i] - mu[i]) / slope);
        }
        if root.iter().chain(&target).any(|v| !v.is_finite()) {
            break;
        }
        let columns: Vec<Vec<f64>> = d.x.iter().map(|c| c.iter().zip(&root).map(|(v, w)| v * w).collect()).collect();
        let q = qr(&columns.iter().map(Vec::as_slice).collect::<Vec<_>>());
        if q.keep.len() < k {
            break;
        }
        let mut next = q.coefficients(&target);
        let mut found = None;
        for _ in 0..40 {
            let trial = index(&next);
            let trial_mu = means(&trial);
            if allowed(&trial_mu) {
                let value = deviance(&trial_mu);
                if value.is_finite() && (b.is_empty() || value <= dev * (1.0 + 1e-9) + 1e-12) {
                    found = Some((trial, trial_mu, value));
                    break;
                }
            }
            if b.is_empty() {
                break;
            }
            next.iter_mut().zip(&b).for_each(|(a, b)| *a = (*a + b) / 2.0);
        }
        let Some((trial, trial_mu, value)) = found else { break };
        let change = (value - dev).abs();
        let moved = if b.is_empty() { f64::INFINITY } else { next.iter().zip(&b).map(|(a, b)| (a - b).abs() / (1e-8 + a.abs())).fold(0.0, f64::max) };
        (xb, mu, dev, b) = (trial, trial_mu, value, next);
        if change <= 1e-12 * (dev.abs() + 1e-6) && moved < 1e-9 {
            converged = true;
            break;
        }
    }
    if !converged {
        return Err("convergence not achieved".into());
    }
    if family == Family::Binomial && d.y.iter().zip(&mu).all(|(y, mu)| (y - mu).abs() < 1e-6) {
        return Err("the outcome is perfectly predicted; estimates do not exist".into());
    }
    // observed information, or the expected one with irls
    let expected = c.has("irls", 4);
    let mut weight = vec![0.0; n];
    let mut score = vec![0.0; n];
    for i in 0..n {
        let (v, dv) = family.variance(mu[i], m[i]);
        let (slope, curve) = (m[i] * link.slope(xb[i]), m[i] * link.curve(xb[i]));
        score[i] = (d.y[i] - mu[i]) * slope / v;
        weight[i] = slope * slope / v - if expected { 0.0 } else { (d.y[i] - mu[i]) * (curve / v - slope * slope * dv / (v * v)) };
    }
    let information: Vec<Vec<f64>> = (0..k).map(|a| (0..k).map(|c| (0..n).map(|i| d.x[a][i] * weight[i] * d.x[c][i]).sum()).collect()).collect();
    let inverse = crate::matrix::Mat::from_rows(&information).invsym()?;
    let bread: Vec<Vec<f64>> = (0..k).map(|a| (0..k).map(|c| inverse.at(a, c)).collect()).collect();
    if (0..k).any(|a| !(bread[a][a] > 0.0)) {
        return Err("the variance matrix is singular".into());
    }
    let df = (n - k) as f64;
    let pearson: f64 = (0..n).map(|i| (d.y[i] - mu[i]).powi(2) / family.variance(mu[i], m[i]).0).sum();
    let discrete = matches!(family, Family::Binomial | Family::Poisson | Family::NegativeBinomial(_));
    let phi = match c.option("scale", 3).map(str::trim) {
        None if discrete => 1.0,
        None | Some("x2") => pearson / df,
        Some("dev") => dev / df,
        Some(t) => t.parse().ok().filter(|v| *v > 0.0).ok_or("scale() takes x2, dev or a positive number")?,
    };
    // the scale cancels in robust variances
    let factor = if vce == Vce::Classical { phi } else { 1.0 };
    let fit = Fit { b, cov: scaled(bread, factor), ll: 0.0, scores: d.x.iter().map(|c| c.iter().zip(&score).map(|(x, s)| x * s).collect()).collect() };
    let (v, clusters) = covariance(ctx, &vce, &fit, &d.rows)?;
    let ll: f64 = (0..n).map(|i| family.log_likelihood(d.y[i], mu[i], m[i], dev / n as f64)).sum();
    let aic = (-2.0 * ll + 2.0 * k as f64) / n as f64;
    let bic = dev - df * (n as f64).ln();
    let (family_name, variance) = family.names();
    let slopes: Vec<usize> = (0..k - usize::from(d.constant)).collect();
    let chi2 = quadratic(&v, &fit.b, &slopes).unwrap_or(f64::NAN);
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        ("Residual df".into(), num(df)),
        ("Scale parameter".into(), num(phi)),
        ("Deviance".into(), table::general(dev, 10)),
        ("(1/df) Deviance".into(), num(dev / df)),
        ("Pearson".into(), table::general(pearson, 10)),
        ("(1/df) Pearson".into(), num(pearson / df)),
        ("Variance function".into(), format!("{variance}  [{family_name}]")),
        ("Link function".into(), link_name(link)),
        ("Log likelihood".into(), table::general(ll, 12)),
        ("AIC".into(), num(aic)),
        ("BIC".into(), num(bic)),
    ];
    lines.extend(clusters.map(|g| ("Number of clusters".to_string(), g.to_string())));
    note_omitted(ctx, &d.omitted);
    let mut stats = stat_list(&[
        ("N", n as f64),
        ("k", k as f64),
        ("df", df),
        ("df_m", slopes.len() as f64),
        ("rank", k as f64),
        ("phi", phi),
        ("deviance", dev),
        ("deviance_p", pearson),
        ("dispers", dev / df),
        ("dispers_p", pearson / df),
        ("ll", ll),
        ("aic", aic),
        ("bic", bic),
        ("chi2", chi2),
    ]);
    stats.extend(clusters.map(|g| ("N_clust".to_string(), g as f64)));
    let est = Estimate {
        terms: d.terms,
        link,
        stats,
        vce: vce_name(&vce),
        offset,
        trials,
        family: Some(family),
        ..Estimate::named("glm", &depvar, Vec::new(), fit.b, v, None)
    };
    let ratio = c.has("eform", 2).then_some(match (family, link) {
        (Family::Binomial, Link::Logit) => "Odds ratio",
        (_, Link::Log) if family != Family::Binomial => "IRR",
        _ => "exp(b)",
    });
    show_and_post(ctx, est, &d.rows, "Generalized linear models", &lines, c, ratio)
}
