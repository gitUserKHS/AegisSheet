//! More models: `mixed`, `sureg`, `prais`, `rreg`, `pca` and the prefix `stepwise`.

use super::limited::{aside, stat_list};
use super::*;
use crate::more_cmds;

// ---- mixed --------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Independent,
    Identity,
    Exchangeable,
    Unstructured,
}

struct Level {
    group: String,
    names: Vec<String>,
    shape: Shape,
    /// observations of each group, by its number
    parent: Vec<usize>,
}

impl Shape {
    fn parameters(self, q: usize) -> usize {
        match self {
            _ if q == 1 => 1,
            Shape::Independent => q,
            Shape::Identity => 1,
            Shape::Exchangeable => 2,
            Shape::Unstructured => q * (q + 1) / 2,
        }
    }

    /// The covariance of the random effects over the residual variance, as a lower triangle `L`
    /// with `L L'`. Diagonals are kept in logarithms so that every value is allowed.
    fn factor(self, q: usize, p: &[f64]) -> Option<Vec<Vec<f64>>> {
        let mut l = vec![vec![0.0; q]; q];
        match self {
            Shape::Exchangeable if q > 1 => {
                let v = (2.0 * p[0]).exp();
                // the correlation may not go below -1/(q-1)
                let low = -1.0 / (q - 1) as f64;
                let r = low + (1.0 - low) / (1.0 + (-p[1]).exp());
                let m = Matrix::from_rows(&(0..q).map(|i| (0..q).map(|j| if i == j { v } else { r * v }).collect()).collect::<Vec<Vec<f64>>>()).ok()?;
                l = m.cholesky().ok()?.to_rows();
            }
            Shape::Unstructured if q > 1 => {
                let mut at = 0;
                for i in 0..q {
                    for j in 0..=i {
                        l[i][j] = if i == j { p[at].exp() } else { p[at] };
                        at += 1;
                    }
                }
            }
            _ => (0..q).for_each(|i| l[i][i] = p[if p.len() == 1 { 0 } else { i }].exp()),
        }
        Some(l)
    }
}

/// The likelihood from cross products alone: each group's random effects are eliminated from the
/// innermost level outwards, so the observations are read only once.
struct MixedData {
    n: usize,
    /// regressors, without the outcome
    p: usize,
    levels: Vec<Level>,
    /// for each innermost group, `C'C` with `C = [Z_inner ... Z_outer X y]`
    products: Vec<Vec<f64>>,
    reml: bool,
    /// `ln |X'X|`, which Stata's restricted likelihood leaves out of nothing but reports
    width: usize,
}

struct MixedFit {
    ll: f64,
    b: Vec<f64>,
    /// `(X' V^-1 X)^-1` with `V` relative to the residual variance
    bread: Vec<Vec<f64>>,
    sigma2: f64,
}

/// Eliminates the first `q` columns of a symmetric matrix after adding the identity in the scale
/// of the random effects; returns what is left and `ln |I + L'SL|`.
fn eliminate(m: &[f64], width: usize, l: &[Vec<f64>]) -> Option<(Vec<f64>, f64)> {
    let q = l.len();
    let rest = width - q;
    // rows of the first block in the new scale: W = L' S
    let mut a = vec![0.0; q * width];
    for i in 0..q {
        for (r, row) in l.iter().enumerate().skip(i) {
            if row[i] != 0.0 {
                for c in 0..width {
                    a[i * width + c] += row[i] * m[r * width + c];
                }
            }
        }
    }
    // the leading block also takes L on the right, then the identity
    let mut s = vec![0.0; q * q];
    for i in 0..q {
        for j in 0..q {
            s[i * q + j] = (j..q).map(|r| a[i * width + r] * l[r][j]).sum::<f64>() + f64::from(u8::from(i == j));
        }
    }
    let mut ln_det = 0.0;
    // Cholesky of s, applied to the remaining columns
    for i in 0..q {
        for j in 0..=i {
            let mut v = s[i * q + j];
            for k in 0..j {
                v -= s[i * q + k] * s[j * q + k];
            }
            if i == j {
                if !(v > 0.0) {
                    return None;
                }
                s[i * q + i] = v.sqrt();
                ln_det += v.ln();
            } else {
                s[i * q + j] = v / s[j * q + j];
            }
        }
        for c in q..width {
            let mut v = a[i * width + c];
            for k in 0..i {
                v -= s[i * q + k] * a[k * width + c];
            }
            a[i * width + c] = v / s[i * q + i];
        }
    }
    let mut out = vec![0.0; rest * rest];
    for r in 0..rest {
        for c in 0..rest {
            let taken: f64 = (0..q).map(|i| a[i * width + q + r] * a[i * width + q + c]).sum();
            out[r * rest + c] = m[(q + r) * width + q + c] - taken;
        }
    }
    Some((out, ln_det))
}

impl MixedData {
    fn counts(&self) -> Vec<usize> {
        self.levels.iter().map(|l| l.shape.parameters(l.names.len())).collect()
    }

    fn fit(&self, theta: &[f64]) -> Option<MixedFit> {
        let mut at = theta.len();
        let mut width = self.width;
        let mut current: Vec<Vec<f64>> = Vec::new();
        let mut ln_det = 0.0;
        for (depth, level) in self.levels.iter().enumerate().rev() {
            let count = level.shape.parameters(level.names.len());
            at -= count;
            let l = level.shape.factor(level.names.len(), &theta[at..at + count])?;
            let blocks = if depth + 1 == self.levels.len() { &self.products } else { &current };
            let parents = level.parent.iter().max().map_or(0, |m| m + 1);
            let rest = width - l.len();
            let mut sums = vec![vec![0.0; rest * rest]; parents];
            for (block, &parent) in blocks.iter().zip(&level.parent) {
                let (left, d) = eliminate(block, width, &l)?;
                ln_det += d;
                sums[parent].iter_mut().zip(&left).for_each(|(a, b)| *a += b);
            }
            current = sums;
            width = rest;
        }
        // what is left is [X y]' V^-1 [X y]
        let m = current.first()?;
        let p = self.p;
        let xx: Vec<Vec<f64>> = (0..p).map(|i| m[i * width..i * width + p].to_vec()).collect();
        let xy: Vec<f64> = (0..p).map(|i| m[i * width + p]).collect();
        let yy = m[p * width + p];
        let (b, bread, ln_xx) = if p == 0 {
            (Vec::new(), Vec::new(), 0.0)
        } else {
            let scale: Vec<f64> = (0..p).map(|i| xx[i][i].sqrt()).collect();
            let unit = Matrix::from_rows(&(0..p).map(|i| (0..p).map(|j| xx[i][j] / (scale[i] * scale[j])).collect()).collect::<Vec<Vec<f64>>>()).ok()?;
            let chol = unit.cholesky().ok()?;
            let inverse = unit.inverse().ok()?;
            let ln: f64 = (0..p).map(|i| 2.0 * (chol[(i, i)].ln() + scale[i].ln())).sum();
            let bread: Vec<Vec<f64>> = (0..p).map(|i| (0..p).map(|j| inverse[(i, j)] / (scale[i] * scale[j])).collect()).collect();
            (bread.iter().map(|r| dot(r, &xy)).collect::<Vec<_>>(), bread, ln)
        };
        let rss = yy - dot(&b, &xy);
        let df = if self.reml { self.n - p } else { self.n } as f64;
        if !(rss > 0.0) {
            return None;
        }
        let sigma2 = rss / df;
        let mut ll = -0.5 * (df * ((2.0 * std::f64::consts::PI * sigma2).ln() + 1.0) + ln_det);
        if self.reml {
            ll -= 0.5 * ln_xx;
        }
        ll.is_finite().then_some(MixedFit { ll, b, bread, sigma2 })
    }

    /// The likelihood with the residual variance given, for the standard errors of the variances.
    fn at(&self, theta: &[f64], ln_sigma2: f64) -> f64 {
        let Some(f) = self.fit(theta) else { return f64::NAN };
        let df = if self.reml { self.n - self.p } else { self.n } as f64;
        f.ll + 0.5 * df * ((f.sigma2.ln() + 1.0) - ln_sigma2 - f.sigma2 / ln_sigma2.exp())
    }
}

/// Climbs `f` by BFGS with numerical derivatives.
fn climb(ctx: &mut Ctx, f: &dyn Fn(&[f64]) -> f64, start: &[f64]) -> Result<Vec<f64>, String> {
    let k = start.len();
    let gradient = |x: &[f64]| -> Vec<f64> {
        (0..k)
            .map(|j| {
                let h = 1e-5 * x[j].abs().max(1.0);
                let mut up = x.to_vec();
                let mut down = x.to_vec();
                up[j] += h;
                down[j] -= h;
                (f(&up) - f(&down)) / (2.0 * h)
            })
            .collect()
    };
    let mut x = start.to_vec();
    let mut value = f(&x);
    let mut g = gradient(&x);
    let identity = || (0..k).map(|i| (0..k).map(|j| f64::from(u8::from(i == j))).collect::<Vec<f64>>()).collect::<Vec<_>>();
    let mut h = identity();
    let mut fresh = true;
    for _ in 0..500 {
        ctx.step()?;
        let mut step: Vec<f64> = h.iter().map(|r| dot(r, &g)).collect();
        let largest = step.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        if largest > 2.0 {
            step.iter_mut().for_each(|v| *v *= 2.0 / largest);
        }
        let rate = dot(&step, &g);
        if rate < 1e-13 * (1.0 + value.abs()) {
            break;
        }
        let mut size = 1.0;
        let mut next = None;
        for _ in 0..40 {
            let trial: Vec<f64> = x.iter().zip(&step).map(|(x, s)| x + size * s).collect();
            let v = f(&trial);
            if v.is_finite() && v > value + 1e-4 * size * rate {
                next = Some((trial, v));
                break;
            }
            size /= 2.0;
        }
        let Some((trial, v)) = next else {
            if fresh {
                break;
            }
            h = identity();
            fresh = true;
            continue;
        };
        let g2 = gradient(&trial);
        let s: Vec<f64> = trial.iter().zip(&x).map(|(a, b)| a - b).collect();
        // of minus f
        let y: Vec<f64> = g.iter().zip(&g2).map(|(a, b)| a - b).collect();
        let sy = dot(&s, &y);
        if sy > 1e-14 {
            let hy: Vec<f64> = h.iter().map(|r| dot(r, &y)).collect();
            let yhy = dot(&y, &hy);
            for a in 0..k {
                for b in 0..k {
                    h[a][b] += (1.0 + yhy / sy) * s[a] * s[b] / sy - (hy[a] * s[b] + s[a] * hy[b]) / sy;
                }
            }
            fresh = false;
        }
        (x, value, g) = (trial, v, g2);
    }
    Ok(x)
}

/// Minus the matrix of second derivatives, by differences.
fn curvature(f: &dyn Fn(&[f64]) -> f64, x: &[f64]) -> Vec<Vec<f64>> {
    let k = x.len();
    let h: Vec<f64> = x.iter().map(|v| 1e-3 * v.abs().max(1.0)).collect();
    let at = |moves: &[(usize, f64)]| {
        let mut p = x.to_vec();
        moves.iter().for_each(|(j, s)| p[*j] += s * h[*j]);
        f(&p)
    };
    let center = f(x);
    // fourth-order differences on the diagonal, second-order off it with one halving
    (0..k)
        .map(|a| {
            (0..k)
                .map(|b| {
                    if a == b {
                        let s = |m: f64| at(&[(a, m)]);
                        -(-s(2.0) + 16.0 * s(1.0) - 30.0 * center + 16.0 * s(-1.0) - s(-2.0)) / (12.0 * h[a] * h[a])
                    } else {
                        let cross = |m: f64| {
                            (at(&[(a, m), (b, m)]) - at(&[(a, m), (b, -m)]) - at(&[(a, -m), (b, m)]) + at(&[(a, -m), (b, -m)])) / (4.0 * m * m * h[a] * h[b])
                        };
                        -(4.0 * cross(1.0) - cross(2.0)) / 3.0
                    }
                })
                .collect()
        })
        .collect()
}

/// `mixed y x || school: x, covariance(unstructured) || class:`
pub fn mixed(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let parts = split_bars(rest);
    let mut fixed_part = script::command("mixed", &parts[0])?;
    const GENERAL: [(&str, usize); 8] =
        [("reml", 4), ("mle", 3), ("ml", 2), ("level", 3), ("nolog", 5), ("noconstant", 4), ("variance", 3), ("stddeviations", 3)];
    const RANDOM: [(&str, usize); 2] = [("covariance", 3), ("noconstant", 4)];
    let mut general = fixed_part.clone();
    general.options.retain(|o| !script::matches_abbrev(&o.0, "noconstant", 4));
    let mut declared: Vec<(String, Vec<String>, bool, Shape)> = Vec::new();
    for part in &parts[1..] {
        let c = script::command("mixed", part)?;
        if c.condition.is_some() || c.range.is_some() {
            return Err("write if and in before the first ||".into());
        }
        let (group, vars) = c.body.split_once(':').ok_or("each random part needs a group and a colon: || school:")?;
        if vars.contains("R.") {
            return Err("crossed effects (R.variable) are not supported".into());
        }
        let shape = match c.option("covariance", 3).map(str::trim) {
            None => Shape::Independent,
            Some(s) if script::matches_abbrev(s, "independent", 2) => Shape::Independent,
            Some(s) if script::matches_abbrev(s, "identity", 2) => Shape::Identity,
            Some(s) if script::matches_abbrev(s, "exchangeable", 2) => Shape::Exchangeable,
            Some(s) if script::matches_abbrev(s, "unstructured", 2) => Shape::Unstructured,
            Some(s) => return Err(format!("covariance({s}) is not supported (independent, identity, exchangeable, unstructured)")),
        };
        declared.push((group.trim().to_string(), script::words(vars), !c.has("noconstant", 4), shape));
        for o in &c.options {
            let known = |list: &[(&str, usize)]| list.iter().any(|(n, m)| script::matches_abbrev(&o.0, n, *m));
            if !known(&RANDOM) {
                general.options.push(o.clone());
            }
        }
    }
    general.allow(&GENERAL)?;
    if declared.is_empty() {
        return Err("mixed needs a random part, for example: mixed y x || school:".into());
    }
    if declared.len() > 3 {
        return Err("mixed supports up to three levels of groups".into());
    }
    let reml = general.has("reml", 4);
    let constant = !fixed_part.has("noconstant", 4);
    fixed_part.options.clear();
    let (depvar, words) = split_words(&fixed_part.body)?;
    // the random slopes must be there in every observation as well
    let mut groups = Vec::new();
    let mut extra = Vec::new();
    for (group, vars, _, _) in &declared {
        let g = if group == "_all" { None } else { Some(ctx.s.data.index_of(group)?) };
        extra.extend(g);
        groups.push(g);
        for v in vars {
            let v = ctx.varlist(v)?;
            for i in v {
                ctx.s.data.vars[i].numbers()?;
                extra.push(i);
            }
        }
    }
    let d = design(ctx, &fixed_part, &depvar, &words, constant, &extra)?;
    let (n, p) = (d.rows.len(), d.x.len());
    if n <= p + 1 {
        return Err("insufficient observations".into());
    }
    // group numbers from the outside in; an inner group is one within its outer groups
    let mut numbers: Vec<Vec<usize>> = Vec::new();
    let mut sizes = Vec::new();
    let mut outer = vec![0usize; n];
    let mut parents: Vec<Vec<usize>> = Vec::new();
    for g in &groups {
        let own = match g {
            Some(g) => cluster_ids(&ctx.s.data, *g, &d.rows).0,
            None => vec![0; n],
        };
        let mut map: HashMap<(usize, usize), usize> = HashMap::new();
        let mut parent = Vec::new();
        let ids: Vec<usize> = (0..n)
            .map(|i| {
                let next = map.len();
                *map.entry((outer[i], own[i])).or_insert_with(|| {
                    parent.push(outer[i]);
                    next
                })
            })
            .collect();
        sizes.push(map.len());
        parents.push(parent);
        outer.clone_from(&ids);
        numbers.push(ids);
    }
    // the random columns of each level: slopes, then the intercept
    let mut z: Vec<Vec<Vec<f64>>> = Vec::new();
    let mut levels = Vec::new();
    for (((group, vars, intercept, shape), _), parent) in declared.iter().zip(&groups).zip(parents) {
        let mut names = Vec::new();
        let mut columns = Vec::new();
        for v in vars {
            for i in ctx.varlist(v)? {
                let x = ctx.s.data.vars[i].numbers()?;
                names.push(ctx.s.data.vars[i].name.clone());
                columns.push(d.rows.iter().map(|&r| x[r]).collect::<Vec<f64>>());
            }
        }
        if *intercept {
            names.push("_cons".into());
            columns.push(vec![1.0; n]);
        }
        if names.is_empty() {
            return Err(format!("the random part of {group} is empty"));
        }
        if names.len() > 10 {
            return Err("too many random effects in one level".into());
        }
        levels.push(Level { group: group.clone(), names, shape: *shape, parent });
        z.push(columns);
    }
    // work with an outcome and random slopes of unit size, so that starting values fit any data
    let y_size = (total_squares(&d.y, true) / n as f64).sqrt();
    if !(y_size > 0.0) {
        return Err("the outcome does not vary".into());
    }
    let z_size: Vec<Vec<f64>> = z.iter().map(|l| l.iter().map(|c| (dot(c, c) / n as f64).sqrt().max(1e-300)).collect()).collect();
    let mut columns: Vec<Vec<f64>> = Vec::new();
    for (l, s) in z.iter().zip(&z_size).rev() {
        columns.extend(l.iter().zip(s).map(|(c, s)| c.iter().map(|v| v / s).collect()));
    }
    columns.extend(d.x.iter().cloned());
    columns.push(d.y.iter().map(|v| v / y_size).collect());
    let width = columns.len();
    let inner = numbers.last().ok_or("no groups")?;
    let count = *sizes.last().unwrap_or(&0);
    if count.saturating_mul(width * width) > 40_000_000 {
        return Err("the model is too large".into());
    }
    let mut products = vec![vec![0.0; width * width]; count];
    for i in 0..n {
        let m = &mut products[inner[i]];
        for a in 0..width {
            let v = columns[a][i];
            if v != 0.0 {
                (0..width).for_each(|b| m[a * width + b] += v * columns[b][i]);
            }
        }
    }
    let shapes_scaled = levels.iter().any(|l| matches!(l.shape, Shape::Identity | Shape::Exchangeable) && l.names.len() > 1);
    if shapes_scaled && z_size.iter().flatten().any(|s| (s - 1.0).abs() > 1e-12) {
        // equal variances are not equal after rescaling: undo it for the products
        let back: Vec<f64> = z_size.iter().rev().flatten().copied().chain(std::iter::repeat_n(1.0, p + 1)).collect();
        for m in &mut products {
            for a in 0..width {
                (0..width).for_each(|b| m[a * width + b] *= back[a] * back[b]);
            }
        }
    }
    let unit = |level: usize, j: usize| if shapes_scaled { 1.0 } else { z_size[level][j] };
    let data = MixedData { n, p, levels, products, reml, width };
    let counts = data.counts();
    let total: usize = counts.iter().sum();
    let value = |t: &[f64]| data.fit(t).map_or(f64::NEG_INFINITY, |f| f.ll);
    // the best of a few starts, each climbed to the top
    let mut best: Option<(f64, Vec<f64>)> = None;
    for ratio in [-0.7f64, 0.5, -2.5] {
        let mut start = vec![0.0; total];
        let mut at = 0;
        for l in &data.levels {
            let q = l.names.len();
            let c = l.shape.parameters(q);
            match l.shape {
                Shape::Unstructured if q > 1 => {
                    let mut k = at;
                    for i in 0..q {
                        k += i;
                        start[k] = ratio;
                        k += 1;
                    }
                }
                Shape::Exchangeable if q > 1 => start[at] = ratio,
                _ => start[at..at + c].fill(ratio),
            }
            at += c;
        }
        let top = climb(ctx, &value, &start)?;
        let v = value(&top);
        if v.is_finite() && best.as_ref().is_none_or(|b| v > b.0 + 1e-9) {
            best = Some((v, top));
        }
    }
    let (_, theta) = best.ok_or("convergence not achieved")?;
    let fit = data.fit(&theta).ok_or("convergence not achieved")?;
    // variances of the parameters (theta, ln sigma^2)
    let mut point = theta.clone();
    point.push(fit.sigma2.ln());
    // a variance at zero has no curvature in its logarithm: it stays out
    let whole = |t: &[f64]| data.at(&t[..total], t[total]);
    let info = curvature(&whole, &point);
    let free: Vec<usize> = (0..=total).filter(|&j| info[j][j] > 1e-4).collect();
    let small = Matrix::from_rows(&free.iter().map(|&a| free.iter().map(|&b| info[a][b]).collect()).collect::<Vec<Vec<f64>>>()).and_then(|m| m.inverse()).ok();
    // each reported variance or covariance as a function of the parameters
    let report = |t: &[f64]| -> Vec<f64> {
        let s2 = t[total].exp() * y_size * y_size;
        let mut out = Vec::new();
        let mut at = 0;
        for (level, l) in data.levels.iter().enumerate() {
            let q = l.names.len();
            let c = l.shape.parameters(q);
            let Some(f) = l.shape.factor(q, &t[at..at + c]) else { return vec![f64::NAN] };
            at += c;
            let v = |a: usize, b: usize| s2 * dot(&f[a], &f[b]) / (unit(level, a) * unit(level, b));
            match l.shape {
                Shape::Identity => out.push(v(0, 0)),
                Shape::Exchangeable if q > 1 => out.extend([v(0, 0), v(1, 0)]),
                _ => out.extend((0..q).map(|a| v(a, a))),
            }
            if l.shape == Shape::Unstructured {
                for a in 0..q {
                    out.extend((a + 1..q).map(|b| v(b, a)));
                }
            }
        }
        out.push(s2);
        out
    };
    let values = report(&point);
    let jacobian: Vec<Vec<f64>> = (0..=total)
        .map(|j| {
            let h = 1e-5 * point[j].abs().max(1.0);
            let (mut up, mut down) = (point.clone(), point.clone());
            up[j] += h;
            down[j] -= h;
            report(&up).iter().zip(report(&down)).map(|(a, b)| (a - b) / (2.0 * h)).collect()
        })
        .collect();
    let r = values.len();
    let mut names: Vec<(String, bool)> = Vec::new();
    for l in &data.levels {
        let q = l.names.len();
        match l.shape {
            Shape::Identity => names.push((format!("{}:var({})", l.group, l.names.join(" ")), true)),
            Shape::Exchangeable if q > 1 => {
                names.push((format!("{}:var({})", l.group, l.names.join(" ")), true));
                names.push((format!("{}:cov({})", l.group, l.names.join(" ")), false));
            }
            _ => names.extend(l.names.iter().map(|x| (format!("{}:var({x})", l.group), true))),
        }
        if l.shape == Shape::Unstructured {
            for a in 0..q {
                names.extend((a + 1..q).map(|b| (format!("{}:cov({},{})", l.group, l.names[a], l.names[b]), false)));
            }
        }
    }
    names.push(("var(Residual)".into(), true));
    let mut v = vec![vec![0.0; p + r]; p + r];
    let s2 = fit.sigma2 * y_size * y_size;
    for a in 0..p {
        for b in 0..p {
            v[a][b] = s2 * fit.bread[a][b];
        }
    }
    if let Some(small) = &small {
        for a in 0..r {
            for b in 0..r {
                v[p + a][p + b] =
                    (0..free.len()).map(|i| (0..free.len()).map(|j| jacobian[free[i]][a] * small[(i, j)] * jacobian[free[j]][b]).sum::<f64>()).sum();
            }
        }
    }
    check_finite(&v)?;
    let mut b: Vec<f64> = fit.b.iter().map(|b| b * y_size).collect();
    let slopes: Vec<usize> = (0..p - usize::from(d.constant)).collect();
    let wald = quadratic(&v, &b, &slopes).unwrap_or(f64::NAN);
    b.extend(&values);
    let df = if reml { n - p } else { n } as f64;
    let ll = fit.ll - df * y_size.ln();
    // the same model without random effects
    let q = qr(&d.x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let ols: Vec<f64> = d.y.iter().zip(fitted(&d.x, &q.coefficients(&d.y), n)).map(|(y, h)| y - h).collect();
    let rss = dot(&ols, &ols);
    let mut ll_c = -0.5 * df * ((2.0 * std::f64::consts::PI * rss / df).ln() + 1.0);
    if reml {
        ll_c -= (0..q.r.len()).map(|i| q.r[i][i].abs().ln()).sum::<f64>();
    }
    let chi2_c = (2.0 * (ll - ll_c)).max(0.0);
    let mut lines = vec![("Number of obs".to_string(), n.to_string())];
    for (l, size) in data.levels.iter().zip(&sizes) {
        lines.push((format!("Groups: {}", l.group), size.to_string()));
    }
    lines.push((format!("Wald chi2({})", slopes.len()), fixed(wald, 2)));
    lines.push(("Prob > chi2".into(), fixed(if slopes.is_empty() { f64::NAN } else { chi2_tail(wald, slopes.len() as f64) }, 4)));
    lines.push((if reml { "Log restricted-likelihood" } else { "Log likelihood" }.into(), table::general(ll, 12)));
    note_omitted(ctx, &d.omitted);
    let mut terms = d.terms;
    terms.extend(names.iter().map(|(name, _)| aside(&format!("/{name}"))));
    let rank = (p + total + 1) as f64;
    let stats = stat_list(&[
        ("N", n as f64),
        ("ll", ll),
        ("ll_c", ll_c),
        ("chi2", wald),
        ("chi2_c", chi2_c),
        ("df_m", slopes.len() as f64),
        ("k_r", (total + 1) as f64),
        ("rank", rank),
        ("N_g", sizes[0] as f64),
        ("sigma_e", s2.sqrt()),
    ]);
    // a random intercept alone: its predicted values serve predict, u and predict, fitted
    let mut effects = HashMap::new();
    let mut group = None;
    if let ([l], [Some(g)]) = (data.levels.as_slice(), groups.as_slice()) {
        if l.names == ["_cons"] {
            let hat = fitted(&d.x, &b[..p], n);
            let ratio = values[0] / s2;
            let mut sums = vec![(0.0, 0.0); sizes[0]];
            for i in 0..n {
                let s = &mut sums[numbers[0][i]];
                *s = (s.0 + d.y[i] - hat[i], s.1 + 1.0);
            }
            for (i, &row) in d.rows.iter().enumerate() {
                let (sum, count) = sums[numbers[0][i]];
                effects.insert(key_of(&ctx.s.data, &[*g], row), ratio * sum / (1.0 + ratio * count));
            }
            group = Some(ctx.s.data.vars[*g].name.clone());
        }
    }
    let est = Estimate { terms, link: Link::Identity, stats, group, effects, ..Estimate::named("mixed", &depvar, Vec::new(), b, v, None) };
    show_and_post(ctx, est, &d.rows, if reml { "Mixed-effects REML regression" } else { "Mixed-effects ML regression" }, &lines, &general, None)?;
    let p_value = if chi2_c > 0.0 { chi2_tail(chi2_c, total as f64) * if total == 1 { 0.5 } else { 1.0 } } else { 1.0 };
    let kind = if total == 1 { "chibar2(01)".to_string() } else { format!("chi2({total})") };
    ctx.print(&format!("LR test vs. linear model: {kind} = {}   Prob > chi2 = {}", fixed(chi2_c, 2), fixed(p_value, 4)));
    Ok(())
}

/// Cuts `y x || school: x, cov(un) || class:` at the bars.
pub fn split_bars(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0i32;
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => depth -= 1,
            '|' if !quoted && depth == 0 && chars.peek() == Some(&'|') => {
                chars.next();
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out
}

// ---- seemingly unrelated regressions ------------------------------------------------------------

struct Equation {
    name: String,
    depvar: String,
    d: Design,
}

/// `sureg (y1 x1 x2) (y2 x1 x3) [, isure small dfk corr]`
pub fn sureg(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("isure", 1), ("small", 2), ("dfk", 3), ("corr", 4), ("level", 3), ("nolog", 5)])?;
    let mut written = Vec::new();
    for word in script::words(&c.body) {
        let inner = word.strip_prefix('(').and_then(|w| w.strip_suffix(')')).ok_or("sureg (y1 x1 x2) (y2 x1 x3)")?;
        let (head, options) = inner.split_once(',').unwrap_or((inner, ""));
        let (name, body) = match head.split_once(':') {
            Some((n, b)) => (Some(n.trim().to_string()), b),
            None => (None, head),
        };
        let (depvar, words) = split_words(body)?;
        let constant = !options.split_whitespace().any(|o| script::matches_abbrev(o, "noconstant", 4));
        written.push((name.unwrap_or_else(|| depvar.clone()), depvar, words, constant));
    }
    if written.len() < 2 {
        return Err("sureg needs at least two equations".into());
    }
    // the observations every equation can use
    let everything: Vec<usize> = {
        let mut keep: Option<HashSet<usize>> = None;
        for (_, depvar, words, constant) in &written {
            let rows: HashSet<usize> = design(ctx, c, depvar, words, *constant, &[])?.rows.into_iter().collect();
            keep = Some(match keep {
                Some(k) => k.intersection(&rows).copied().collect(),
                None => rows,
            });
        }
        let mut rows: Vec<usize> = keep.unwrap_or_default().into_iter().collect();
        rows.sort_unstable();
        rows
    };
    if everything.is_empty() {
        return Err("no observations".into());
    }
    let mark = more_cmds::temporary_name(ctx);
    let mut flag = vec![0.0; ctx.s.data.n];
    everything.iter().for_each(|&i| flag[i] = 1.0);
    ctx.s.data.add(Variable::new(&mark, Column::Num(flag)))?;
    let marked = Command { condition: Some(mark.clone()), range: None, ..c.clone() };
    let mut equations = Vec::new();
    let mut failed = None;
    for (name, depvar, words, constant) in written {
        match design(ctx, &marked, &depvar, &words, constant, &[]) {
            Ok(d) => equations.push(Equation { name, depvar, d }),
            Err(e) => failed = Some(e),
        }
    }
    ctx.s.data.vars.retain(|v| v.name != mark);
    if let Some(e) = failed {
        return Err(e);
    }
    let n = everything.len();
    let g = equations.len();
    let sizes: Vec<usize> = equations.iter().map(|e| e.d.x.len()).collect();
    if sizes.iter().any(|&k| k == 0 || n <= k) {
        return Err("insufficient observations".into());
    }
    let starts: Vec<usize> = sizes.iter().scan(0, |at, k| Some(std::mem::replace(at, *at + k))).collect();
    let total: usize = sizes.iter().sum();
    // cross products between any two regressors, and with every outcome
    let mut b: Vec<Vec<f64>> = equations.iter().map(|e| qr(&e.d.x.iter().map(Vec::as_slice).collect::<Vec<_>>()).coefficients(&e.d.y)).collect();
    let dfk = c.has("dfk", 3);
    let divisor = |i: usize, j: usize| if dfk { ((n - sizes[i]) as f64 * (n - sizes[j]) as f64).sqrt() } else { n as f64 };
    let residuals = |b: &[Vec<f64>]| -> Vec<Vec<f64>> {
        equations.iter().zip(b).map(|(e, b)| e.d.y.iter().zip(fitted(&e.d.x, b, n)).map(|(y, h)| y - h).collect()).collect()
    };
    let spread = |e: &[Vec<f64>]| -> Vec<Vec<f64>> { (0..g).map(|i| (0..g).map(|j| dot(&e[i], &e[j]) / divisor(i, j)).collect()).collect() };
    let first = spread(&residuals(&b));
    let mut sigma = first.clone();
    let mut v = vec![vec![0.0; total]; total];
    let scale: Vec<Vec<f64>> = equations.iter().map(|e| e.d.x.iter().map(|c| dot(c, c).sqrt()).collect()).collect();
    for round in 0..if c.has("isure", 1) { 500 } else { 1 } {
        ctx.step()?;
        let inverse = Matrix::from_rows(&sigma).and_then(|m| m.inverse()).map_err(|_| "the residuals of the equations are linearly dependent")?;
        let mut left = vec![vec![0.0; total]; total];
        let mut right = vec![0.0; total];
        for i in 0..g {
            for j in 0..g {
                for (a, xa) in equations[i].d.x.iter().enumerate() {
                    for (m, xm) in equations[j].d.x.iter().enumerate() {
                        left[starts[i] + a][starts[j] + m] = inverse[(i, j)] * dot(xa, xm) / (scale[i][a] * scale[j][m]);
                    }
                    right[starts[i] + a] += inverse[(i, j)] * dot(xa, &equations[j].d.y) / scale[i][a];
                }
            }
        }
        let m = Matrix::from_rows(&left).and_then(|m| m.inverse()).map_err(|_| "the equations are not identified")?;
        let flat: Vec<f64> = scale.concat();
        let solved: Vec<f64> = (0..total).map(|a| (0..total).map(|k| m[(a, k)] * right[k]).sum::<f64>() / flat[a]).collect();
        let next: Vec<Vec<f64>> = (0..g).map(|i| solved[starts[i]..starts[i] + sizes[i]].to_vec()).collect();
        let change = next.iter().flatten().zip(b.iter().flatten()).map(|(a, b)| (a - b).abs() / (1.0 + a.abs())).fold(0.0, f64::max);
        for a in 0..total {
            for k in 0..total {
                v[a][k] = m[(a, k)] / (flat[a] * flat[k]);
            }
        }
        b = next;
        if c.has("isure", 1) {
            sigma = spread(&residuals(&b));
            if change < 1e-10 && round > 0 {
                break;
            }
        }
    }
    check_finite(&v)?;
    let small = c.has("small", 2);
    let df_r = small.then_some((g * n - total) as f64);
    let e = residuals(&b);
    let flat: Vec<f64> = b.concat();
    let mut body = Vec::new();
    let mut stats = stat_list(&[("N", n as f64), ("k_eq", g as f64), ("rank", total as f64)]);
    for (i, eq) in equations.iter().enumerate() {
        note_omitted(ctx, &eq.d.omitted);
        let slopes: Vec<usize> = (0..sizes[i] - usize::from(eq.d.constant)).map(|j| starts[i] + j).collect();
        let rss = dot(&e[i], &e[i]);
        let rmse = (rss / divisor(i, i)).sqrt();
        let r2 = 1.0 - rss / total_squares(&eq.d.y, eq.d.constant);
        let wald = quadratic(&v, &flat, &slopes).unwrap_or(f64::NAN);
        let df = slopes.len() as f64;
        let (value, p) = match df_r {
            Some(r) => (wald / df, f_tail(wald / df, df, r)),
            None => (wald, chi2_tail(wald, df)),
        };
        body.push(vec![eq.name.clone(), n.to_string(), slopes.len().to_string(), num(rmse), fixed(r2, 4), fixed(value, 2), fixed(p, 4)]);
        for (key, x) in [("rmse", rmse), ("r2", r2), (if small { "F" } else { "chi2" }, value), ("p", p)] {
            stats.push((format!("{key}_{}", i + 1), x));
        }
    }
    ctx.print(if c.has("isure", 1) { "\nSeemingly unrelated regression, iterated" } else { "\nSeemingly unrelated regression" });
    let stat = if small { "F-stat" } else { "chi2" };
    ctx.print(&render(&["Equation", "Obs", "Params", "RMSE", "R-squared", stat, "P>stat"].map(String::from), &body));
    let terms: Vec<Term> =
        equations.iter().flat_map(|e| e.d.terms.iter().map(|t| Term { name: format!("{}:{}", e.name, t.name), factors: t.factors.clone() })).collect();
    let names = equations.iter().map(|e| e.depvar.clone()).collect::<Vec<_>>().join(" ");
    let est = Estimate { terms, link: Link::Identity, stats, ..Estimate::named("sureg", &names, Vec::new(), flat, v, df_r) };
    let level = level_of(c)?;
    let shown = Estimate { depvar: String::new(), ..est.clone() };
    let table = coefficient_table(ctx, &shown, level, None);
    if c.has("corr", 4) {
        // Breusch-Pagan test on the first-step residuals
        let r = |i: usize, j: usize| first[i][j] / (first[i][i] * first[j][j]).sqrt();
        let mut header = vec![String::new()];
        header.extend(equations.iter().map(|e| e.name.clone()));
        let lines: Vec<Vec<String>> = (0..g).map(|i| std::iter::once(equations[i].name.clone()).chain((0..=i).map(|j| fixed(r(i, j), 4))).collect()).collect();
        let lm = n as f64 * (0..g).map(|i| (0..i).map(|j| r(i, j).powi(2)).sum::<f64>()).sum::<f64>();
        let df = (g * (g - 1) / 2) as f64;
        ctx.print(&format!("\nCorrelation matrix of residuals:\n{}", render(&header, &lines)));
        ctx.print(&format!("Breusch-Pagan test of independence: chi2({df}) = {}, Pr = {}", fixed(lm, 3), fixed(chi2_tail(lm, df), 4)));
    }
    post(ctx, est, &everything, table);
    let labels: Vec<String> = equations.iter().map(|e| e.name.clone()).collect();
    ctx.s.e_mat.insert("Sigma".into(), Arc::new(Mat::from_rows(&sigma).named(labels.clone(), labels)));
    Ok(())
}

// ---- autocorrelated errors ----------------------------------------------------------------------

/// `prais y x [, corc twostep rhotype()]`: regression with errors that follow an AR(1).
pub fn prais(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("corc", 4), ("twostep", 3), ("rhotype", 3), ("robust", 1), ("vce", 3), ("noconstant", 4), ("level", 3), ("nolog", 5), ("nodw", 4)])?;
    let vce = vce_option(ctx, c)?;
    if !matches!(vce, Vce::Classical | Vce::Hc1) {
        return Err("prais supports vce(robust) only".into());
    }
    let kind = c.option("rhotype", 3).unwrap_or("regress").trim().to_string();
    let known = ["regress", "freg", "tscorr", "dw", "theil", "nagar"];
    if !known.contains(&kind.as_str()) {
        return Err(format!("rhotype({kind}) is not supported ({})", known.join(", ")));
    }
    let (depvar, words) = split_words(&c.body)?;
    let time = ctx.time_index()?.ok_or("prais needs tsset timevar first")?;
    if ctx.s.panel.is_some() {
        return Err("prais works on one time series; tsset the time variable alone".into());
    }
    let d = design(ctx, c, &depvar, &words, !c.has("noconstant", 4), &[])?;
    // in time order; an observation whose predecessor is missing starts a new stretch
    let position: HashMap<usize, usize> = d.rows.iter().enumerate().map(|(k, &i)| (i, k)).collect();
    let before: Vec<Option<usize>> = d.rows.iter().map(|&i| time.lag(i, 1).and_then(|r| position.get(&r).copied())).collect();
    let (n, k) = (d.rows.len(), d.x.len());
    let gaps = before.iter().filter(|b| b.is_none()).count();
    if gaps > 1 {
        return Err("the time variable has gaps; prais needs consecutive observations".into());
    }
    let corc = c.has("corc", 4);
    if k == 0 || n <= k + usize::from(corc) {
        return Err("insufficient observations".into());
    }
    let ols = qr(&d.x.iter().map(Vec::as_slice).collect::<Vec<_>>()).coefficients(&d.y);
    let errors = |b: &[f64]| -> Vec<f64> { d.y.iter().zip(fitted(&d.x, b, n)).map(|(y, h)| y - h).collect() };
    let durbin = |e: &[f64]| -> f64 { before.iter().enumerate().filter_map(|(i, b)| b.map(|j| (e[i] - e[j]).powi(2))).sum::<f64>() / dot(e, e) };
    let rho_of = |e: &[f64]| -> f64 {
        let lagged = |f: &dyn Fn(f64, f64) -> f64| -> f64 { before.iter().enumerate().filter_map(|(i, b)| b.map(|j| f(e[i], e[j]))).sum() };
        let cross = lagged(&|a, b| a * b);
        let nf = n as f64;
        match kind.as_str() {
            "freg" => cross / lagged(&|a, _| a * a),
            "tscorr" => cross / dot(e, e),
            "dw" => 1.0 - durbin(e) / 2.0,
            "theil" => cross / dot(e, e) * (n - k) as f64 / nf,
            "nagar" => (nf * nf * (1.0 - durbin(e) / 2.0) + (k * k) as f64) / (nf * nf - (k * k) as f64),
            _ => cross / lagged(&|_, b| b * b),
        }
    };
    let dw_0 = durbin(&errors(&ols));
    // y - rho y[t-1]; the first observation is kept in its own scale, or left out (Cochrane-Orcutt)
    let transformed = |v: &[f64], rho: f64| -> Vec<f64> {
        before
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match b {
                Some(j) => Some(v[i] - rho * v[*j]),
                None if corc => None,
                None => Some(v[i] * (1.0 - rho * rho).sqrt()),
            })
            .collect()
    };
    let mut b = ols;
    let mut rho = 0.0;
    let mut rounds = 0;
    loop {
        ctx.step()?;
        let next = rho_of(&errors(&b));
        if !next.is_finite() || (next.abs() >= 1.0 && !corc) {
            return Err("convergence not achieved: the estimated autocorrelation is 1 or more".into());
        }
        let x: Vec<Vec<f64>> = d.x.iter().map(|c| transformed(c, next)).collect();
        let q = qr(&x.iter().map(Vec::as_slice).collect::<Vec<_>>());
        if q.keep.len() < k {
            return Err("the transformed regressors are collinear".into());
        }
        b = q.coefficients(&transformed(&d.y, next));
        let change = (next - rho).abs();
        rho = next;
        rounds += 1;
        if c.has("twostep", 3) || change < 1e-9 {
            break;
        }
        if rounds > 500 {
            return Err("convergence not achieved".into());
        }
    }
    let x: Vec<Vec<f64>> = d.x.iter().map(|c| transformed(c, rho)).collect();
    let y = transformed(&d.y, rho);
    let m = y.len();
    let q = qr(&x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let resid: Vec<f64> = y.iter().zip(fitted(&x, &b, m)).map(|(y, h)| y - h).collect();
    let rss = dot(&resid, &resid);
    let df_r = (m - k) as f64;
    let v = match vce {
        Vce::Classical => scaled(q.xtx_inverse(), rss / df_r),
        _ => scaled(sandwich(&q.xtx_inverse(), &x, &resid, None), m as f64 / df_r),
    };
    check_finite(&v)?;
    let tss = total_squares(&y, d.constant);
    let slopes: Vec<usize> = (0..k - usize::from(d.constant)).collect();
    let df_m = slopes.len();
    // the F statistic compares sums of squares, with the total taken about the mean
    let f = if vce == Vce::Classical {
        (tss - rss) / df_m.max(1) as f64 / (rss / df_r)
    } else {
        quadratic(&v, &b, &slopes).map_or(f64::NAN, |w| w / df_m.max(1) as f64)
    };
    let r2 = 1.0 - rss / tss;
    let r2_a = 1.0 - (1.0 - r2) * (m - usize::from(d.constant)) as f64 / df_r;
    let rmse = (rss / df_r).sqrt();
    // residuals after the transformation, in time order
    let dw = {
        let index: HashMap<usize, usize> = before.iter().enumerate().filter(|(_, b)| b.is_some() || !corc).enumerate().map(|(at, (i, _))| (i, at)).collect();
        let sum: f64 = index.iter().filter_map(|(i, at)| before[*i].and_then(|j| index.get(&j)).map(|j| (resid[*at] - resid[*j]).powi(2))).sum();
        sum / rss
    };
    note_omitted(ctx, &d.omitted);
    let lines = vec![
        ("Number of obs".to_string(), m.to_string()),
        (format!("F({df_m}, {df_r:.0})"), fixed(f, 2)),
        ("Prob > F".into(), fixed(f_tail(f, df_m as f64, df_r), 4)),
        ("R-squared".into(), fixed(r2, 4)),
        ("Adj R-squared".into(), fixed(r2_a, 4)),
        ("Root MSE".into(), num(rmse)),
        ("Iterations".into(), rounds.to_string()),
    ];
    let stats = stat_list(&[
        ("N", m as f64),
        ("df_m", df_m as f64),
        ("F", f),
        ("r2", r2),
        ("r2_a", r2_a),
        ("rmse", rmse),
        ("rss", rss),
        ("mss", tss - rss),
        ("rho", rho),
        ("dw", dw),
        ("dw_0", dw_0),
        ("rank", k as f64),
    ]);
    let rows: Vec<usize> = d.rows.iter().zip(&before).filter(|(_, b)| b.is_some() || !corc).map(|x| *x.0).collect();
    let est = Estimate {
        terms: d.terms,
        link: Link::Identity,
        stats,
        vce: limited::vce_name(&vce),
        ..Estimate::named("prais", &depvar, Vec::new(), b, v, Some(df_r))
    };
    show_and_post(ctx, est, &rows, if corc { "Cochrane-Orcutt AR(1) regression" } else { "Prais-Winsten AR(1) regression" }, &lines, c, None)?;
    ctx.print(&format!(
        "        rho | {}\nDurbin-Watson statistic (original)    = {}\nDurbin-Watson statistic (transformed) = {}",
        num(rho),
        fixed(dw_0, 6),
        fixed(dw, 6)
    ));
    Ok(())
}

// ---- robust regression --------------------------------------------------------------------------

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let m = s.len() / 2;
    if s.len().is_multiple_of(2) {
        (s[m - 1] + s[m]) / 2.0
    } else {
        s[m]
    }
}

/// `rreg y x [, tune(7) genwt(w)]`: Huber weights, then Tukey's biweight.
pub fn rreg(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("tune", 1), ("genwt", 1), ("level", 3), ("nolog", 5), ("tolerance", 3), ("iterate", 2)])?;
    let tune: f64 = c.option("tune", 1).map_or(Ok(7.0), |t| t.parse().map_err(|_| "tune() needs a number"))?;
    let tolerance: f64 = c.option("tolerance", 3).map_or(Ok(0.01), |t| t.parse().map_err(|_| "tolerance() needs a number"))?;
    let (depvar, words) = split_words(&c.body)?;
    let d = design(ctx, c, &depvar, &words, true, &[])?;
    let (n, k) = (d.rows.len(), d.x.len());
    if n <= k {
        return Err("insufficient observations".into());
    }
    let weighted = |w: &[f64]| -> Result<Vec<f64>, String> {
        let root: Vec<f64> = w.iter().map(|w| w.sqrt()).collect();
        let x: Vec<Vec<f64>> = d.x.iter().map(|c| c.iter().zip(&root).map(|(v, r)| v * r).collect()).collect();
        let q = qr(&x.iter().map(Vec::as_slice).collect::<Vec<_>>());
        if q.keep.len() < k {
            return Err("too few observations keep a weight".into());
        }
        Ok(q.coefficients(&d.y.iter().zip(&root).map(|(v, r)| v * r).collect::<Vec<_>>()))
    };
    let errors = |b: &[f64]| -> Vec<f64> { d.y.iter().zip(fitted(&d.x, b, n)).map(|(y, h)| y - h).collect() };
    // gross outliers, by Cook's distance, take no part
    let q = qr(&d.x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let xtx = q.xtx_inverse();
    let mut b = q.coefficients(&d.y);
    let e = errors(&b);
    let s2 = dot(&e, &e) / (n - k) as f64;
    let mut inside = vec![1.0; n];
    for i in 0..n {
        let h: f64 = (0..k).map(|a| d.x[a][i] * (0..k).map(|m| xtx[a][m] * d.x[m][i]).sum::<f64>()).sum();
        let cook = e[i] * e[i] * h / (s2 * k as f64 * (1.0 - h).powi(2));
        if cook > 1.0 {
            inside[i] = 0.0;
        }
    }
    let used = inside.iter().filter(|v| **v > 0.0).count();
    if used < n {
        b = weighted(&inside)?;
    }
    // distances in units of the median deviation, among those that take part; the two divisors are
    // the ones that reproduce Stata's published iteration logs
    let scale = |e: &[f64], divisor: f64| -> f64 {
        let part: Vec<f64> = e.iter().zip(&inside).filter(|x| *x.1 > 0.0).map(|x| *x.0).collect();
        let center = median(&part);
        median(&part.iter().map(|v| (v - center).abs()).collect::<Vec<_>>()) / divisor
    };
    let huber = |u: f64| if u.abs() <= 1.345 { 1.0 } else { 1.345 / u.abs() };
    let cut = 4.685 * tune / 7.0;
    let biweight = |u: f64| if u.abs() < cut { (1.0 - (u / cut).powi(2)).powi(2) } else { 0.0 };
    let mut w = inside.clone();
    let mut e = e;
    for (stage, limit) in [(0, 0.05), (1, tolerance)] {
        for round in 0..1000 {
            ctx.step()?;
            e = errors(&b);
            let s = scale(&e, if stage == 0 { 0.6725 } else { 0.6745 });
            if !(s > 0.0) {
                return Err("the scale of the residuals is zero: the model fits more than half of the data exactly".into());
            }
            let next: Vec<f64> = e.iter().zip(&inside).map(|(e, i)| i * if stage == 0 { huber(e / s) } else { biweight(e / s) }).collect();
            let change = next.iter().zip(&w).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
            w = next;
            b = weighted(&w)?;
            if change <= limit {
                break;
            }
            if round == 999 {
                return Err("convergence not achieved".into());
            }
        }
    }
    // pseudovalues of Street, Carroll and Ruppert give the variance by ordinary regression; the
    // residuals are those the last weights came from
    let s = scale(&e, 0.6725);
    let part: Vec<usize> = (0..n).filter(|&i| inside[i] > 0.0).collect();
    let nf = part.len() as f64;
    let psi = |u: f64| u * biweight(u);
    let slope = |u: f64| if u.abs() < cut { (1.0 - (u / cut).powi(2)) * (1.0 - 5.0 * (u / cut).powi(2)) } else { 0.0 };
    let m = part.iter().map(|&i| slope(e[i] / s)).sum::<f64>() / nf;
    let lambda = 1.0 + k as f64 / nf * (1.0 - m) / m;
    let hat = fitted(&d.x, &b, n);
    let y: Vec<f64> = part.iter().map(|&i| hat[i] + lambda * s / m * psi(e[i] / s)).collect();
    let x: Vec<Vec<f64>> = d.x.iter().map(|c| part.iter().map(|&i| c[i]).collect()).collect();
    let q = qr(&x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let resid: Vec<f64> = y.iter().zip(fitted(&x, &q.coefficients(&y), y.len())).map(|(y, h)| y - h).collect();
    let rss = dot(&resid, &resid);
    let df_r = nf - k as f64;
    let v = scaled(q.xtx_inverse(), rss / df_r);
    check_finite(&v)?;
    let slopes: Vec<usize> = (0..k - 1).collect();
    let f = quadratic(&v, &b, &slopes).map_or(f64::NAN, |w| w / slopes.len().max(1) as f64);
    if let Some(name) = c.option("genwt", 1) {
        crate::dataset::valid_name(name)?;
        let mut out = vec![f64::NAN; ctx.s.data.n];
        d.rows.iter().zip(&w).for_each(|(&i, w)| out[i] = *w);
        ctx.s.data.add(Variable::new(name, Column::Num(out)))?;
    }
    note_omitted(ctx, &d.omitted);
    if used < n {
        ctx.print(&format!("({} observations with Cook's distance above 1 were left out)", n - used));
    }
    let lines = vec![
        ("Number of obs".to_string(), num(nf)),
        (format!("F({}, {df_r:.0})", slopes.len()), fixed(f, 2)),
        ("Prob > F".into(), fixed(f_tail(f, slopes.len() as f64, df_r), 4)),
    ];
    let tss = total_squares(&y, true);
    let stats = stat_list(&[
        ("N", nf),
        ("df_m", slopes.len() as f64),
        ("F", f),
        ("r2", 1.0 - rss / tss),
        ("rmse", (rss / df_r).sqrt()),
        ("rss", rss),
        ("rank", k as f64),
    ]);
    let rows: Vec<usize> = part.iter().map(|&i| d.rows[i]).collect();
    let est = Estimate { terms: d.terms, link: Link::Identity, stats, ..Estimate::named("rreg", &depvar, Vec::new(), b, v, Some(df_r)) };
    show_and_post(ctx, est, &rows, "Robust regression", &lines, c, None)
}

// ---- principal components -----------------------------------------------------------------------

/// `pca x1 x2 x3 [, components(#) mineigen(#) covariance]`
pub fn pca(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("components", 4), ("factors", 3), ("mineigen", 3), ("covariance", 3), ("correlation", 3), ("means", 3)])?;
    let vars = ctx.varlist(&c.body)?;
    let k = vars.len();
    if k < 2 {
        return Err("pca needs at least two variables".into());
    }
    let mut rows = ctx.selection(c)?;
    let columns: Vec<Vec<f64>> = vars.iter().map(|&v| ctx.s.data.vars[v].numbers().map(<[f64]>::to_vec)).collect::<Result<_, _>>()?;
    rows.retain(|&i| columns.iter().all(|c| !c[i].is_nan()));
    let n = rows.len();
    if n < 2 {
        return Err("insufficient observations".into());
    }
    let x: Vec<Vec<f64>> = columns.iter().map(|c| rows.iter().map(|&i| c[i]).collect()).collect();
    let means: Vec<f64> = x.iter().map(|c| mean(c)).collect();
    let sds: Vec<f64> = x.iter().map(|c| (total_squares(c, true) / (n - 1) as f64).sqrt()).collect();
    if let Some(j) = sds.iter().position(|s| *s == 0.0) {
        return Err(format!("{} does not vary", ctx.s.data.vars[vars[j]].name));
    }
    let use_covariance = c.has("covariance", 3);
    let unit: Vec<f64> = if use_covariance { vec![1.0; k] } else { sds };
    let m: Vec<Vec<f64>> = (0..k)
        .map(|a| (0..k).map(|b| (0..n).map(|i| (x[a][i] - means[a]) * (x[b][i] - means[b])).sum::<f64>() / ((n - 1) as f64 * unit[a] * unit[b])).collect())
        .collect();
    let (values, vectors) = Matrix::from_rows(&m).and_then(|m| m.eig_symmetric()).map_err(|_| "the components could not be computed")?;
    let mut order: Vec<usize> = (0..k).collect();
    order.sort_by(|&a, &b| values[b].total_cmp(&values[a]));
    let values: Vec<f64> = order.iter().map(|&j| values[j].max(0.0)).collect();
    // each component points to the side where its loadings add up to more than zero
    let loadings: Vec<Vec<f64>> = order
        .iter()
        .map(|&j| {
            let v: Vec<f64> = (0..k).map(|i| vectors[(i, j)]).collect();
            let sign = if v.iter().sum::<f64>() < 0.0 { -1.0 } else { 1.0 };
            v.iter().map(|x| sign * x).collect()
        })
        .collect();
    let rank = values.iter().filter(|v| **v > 1e-10 * values[0]).count();
    let mut keep = rank;
    if let Some(t) = c.option("components", 4).or_else(|| c.option("factors", 3)) {
        keep = keep.min(t.trim().parse().map_err(|_| "components() needs a number")?);
    }
    if let Some(t) = c.option("mineigen", 3) {
        let least: f64 = t.trim().parse().map_err(|_| "mineigen() needs a number")?;
        keep = keep.min(values.iter().filter(|v| **v >= least).count());
    }
    if keep == 0 {
        return Err("no component is kept".into());
    }
    let trace: f64 = values.iter().sum();
    let mut running = 0.0;
    let mut body = Vec::new();
    let mut table = vec![["Component", "Eigenvalue", "Difference", "Proportion", "Cumulative"].map(Value::text).to_vec()];
    for (j, v) in values.iter().enumerate() {
        running += v / trace;
        let gap = values.get(j + 1).map_or(f64::NAN, |next| v - next);
        body.push(vec![format!("Comp{}", j + 1), num(*v), if gap.is_nan() { ".".into() } else { num(gap) }, fixed(v / trace, 4), fixed(running, 4)]);
        table.push(std::iter::once(Value::text(format!("Comp{}", j + 1))).chain([*v, gap, v / trace, running].map(number_value)).collect());
    }
    let explained: f64 = values[..keep].iter().sum::<f64>() / trace;
    summary_lines(
        ctx,
        if use_covariance { "Principal components/covariance" } else { "Principal components/correlation" },
        &[
            ("Number of obs".into(), n.to_string()),
            ("Number of comp.".into(), keep.to_string()),
            ("Trace".into(), num(trace)),
            ("Rho".into(), fixed(explained, 4)),
        ],
    );
    ctx.print(&render(&["Component", "Eigenvalue", "Difference", "Proportion", "Cumulative"].map(String::from), &body));
    let names: Vec<String> = vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect();
    let components: Vec<String> = (1..=keep).map(|j| format!("Comp{j}")).collect();
    let mut header = vec!["Variable".to_string()];
    header.extend(components.iter().cloned());
    header.push("Unexplained".into());
    let mut body = Vec::new();
    table.push(Vec::new());
    table.push(header.iter().map(|h| Value::text(h.clone())).collect());
    for i in 0..k {
        let left = (m[i][i] - (0..keep).map(|j| values[j] * loadings[j][i].powi(2)).sum::<f64>()).max(0.0);
        let left = if left < 1e-12 * m[i][i] { 0.0 } else { left };
        let mut line = vec![names[i].clone()];
        line.extend((0..keep).map(|j| fixed(loadings[j][i], 4)));
        line.push(num(left));
        body.push(line);
        table.push(std::iter::once(Value::text(names[i].clone())).chain((0..keep).map(|j| number_value(loadings[j][i]))).chain([number_value(left)]).collect());
    }
    ctx.print("\nPrincipal components (eigenvectors)");
    ctx.print(&render(&header, &body));
    let stats = stat_list(&[("N", n as f64), ("f", keep as f64), ("trace", trace), ("rho", explained)]);
    let est = Estimate { stats, ..Estimate::named("pca", "", Vec::new(), Vec::new(), Vec::new(), None) };
    post(ctx, est, &rows, table);
    let kept: Vec<Vec<f64>> = (0..k).map(|i| (0..keep).map(|j| loadings[j][i]).collect()).collect();
    let one = |name: &str| vec![name.to_string()];
    for (key, m) in [
        ("L", Mat::from_rows(&kept).named(names.clone(), components)),
        ("Ev", Mat::from_rows(&[values]).named(one("Eigenvalues"), (1..=k).map(|j| format!("Comp{j}")).collect())),
        ("means", Mat::from_rows(&[means]).named(one("mean"), names.clone())),
        ("sds", Mat::from_rows(&[unit]).named(one("sd"), names)),
    ] {
        ctx.s.e_mat.insert(key.into(), Arc::new(m));
    }
    Ok(())
}

/// `predict pc1 pc2 [, score]` after `pca`
pub fn scores(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("score", 2)])?;
    let get = |name: &str| ctx.s.e_mat.get(name).cloned().ok_or("the results of pca are no longer in memory; run it again");
    let (l, means, sds) = (get("L")?, get("means")?, get("sds")?);
    let columns: Vec<Vec<f64>> = l.row_names.iter().map(|n| ctx.s.data.var(n)?.numbers().map(<[f64]>::to_vec)).collect::<Result<_, _>>()?;
    let mut names: Vec<String> = c.body.split_whitespace().map(String::from).collect();
    if let [stub] = names.as_slice() {
        if let Some(stub) = stub.strip_suffix('*') {
            names = (1..=l.cols).map(|j| format!("{stub}{j}")).collect();
        }
    }
    if names.is_empty() || names.len() > l.cols {
        return Err(format!("predict needs one to {} new variables", l.cols));
    }
    let rows = ctx.selection(c)?;
    for (j, name) in names.iter().enumerate() {
        crate::dataset::valid_name(name)?;
        let mut out = vec![f64::NAN; ctx.s.data.n];
        for &i in &rows {
            out[i] = columns.iter().enumerate().map(|(v, c)| (c[i] - means.at(0, v)) / sds.at(0, v) * l.at(v, j)).sum();
        }
        ctx.s.data.add(Variable::new(name, Column::Num(out)))?;
    }
    Ok(())
}

// ---- stepwise -----------------------------------------------------------------------------------

/// `stepwise, pr(.2) [pe(.1) forward]: regress y x1 (x2 x3)`; terms in parentheses go together.
pub fn stepwise(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let parts = script::split_top(rest, ':');
    let [head, model @ ..] = parts.as_slice() else { return Err("stepwise, pr(#): command".into()) };
    if model.is_empty() {
        return Err("stepwise needs a command after a colon: stepwise, pr(.2): regress y x1 x2".into());
    }
    let options = script::command("stepwise", head)?;
    options.allow(&[("pr", 2), ("pe", 2), ("forward", 7), ("lockterm1", 4), ("hierarchical", 4)])?;
    let limit = |name: &str| -> Result<Option<f64>, String> {
        options.option(name, 2).map(|t| t.trim().parse().ok().filter(|p| *p > 0.0 && *p < 1.0).ok_or(format!("{name}() must be between 0 and 1"))).transpose()
    };
    let (pr, pe) = (limit("pr")?, limit("pe")?);
    let forward = options.has("forward", 7) || pr.is_none();
    if pr.is_none() && pe.is_none() {
        return Err("stepwise needs pr(#) or pe(#)".into());
    }
    if let (Some(r), Some(e)) = (pr, pe) {
        if e >= r {
            return Err("pr() must be larger than pe()".into());
        }
    }
    let text = model.join(":").trim().to_string();
    let (name, body) = text.split_once(char::is_whitespace).ok_or("stepwise needs a model")?;
    let c = script::command(name, body)?;
    let (depvar, words) = split_words(&c.body)?;
    let terms: Vec<String> = words.iter().map(|w| w.strip_prefix('(').and_then(|w| w.strip_suffix(')')).unwrap_or(w).trim().to_string()).collect();
    // names such as x* stand for one term each
    let mut single: Vec<String> = Vec::new();
    for (w, t) in words.iter().zip(terms) {
        if w.starts_with('(') || t.contains(['.', '#']) {
            single.push(t);
        } else {
            single.extend(ctx.varlist(&t)?.into_iter().map(|v| ctx.s.data.vars[v].name.clone()));
        }
    }
    let terms = single;
    if terms.is_empty() || terms.len() > 200 {
        return Err("stepwise needs between 1 and 200 terms".into());
    }
    let run = |ctx: &mut Ctx, chosen: &[usize], mark: &str, quiet: bool| -> Result<Estimate, String> {
        let list: Vec<&str> = chosen.iter().map(|&i| terms[i].as_str()).collect();
        let condition = match &c.condition {
            _ if mark.is_empty() => c.condition.clone(),
            Some(cond) => Some(format!("({cond}) & {mark}")),
            None => Some(mark.to_string()),
        };
        let command = Command { body: format!("{depvar} {}", list.join(" ")), condition, ..c.clone() };
        ctx.quiet += u32::from(quiet);
        let result = ctx.execute(&command.text());
        ctx.quiet -= u32::from(quiet);
        result?;
        current(ctx)
    };
    let all: Vec<usize> = (0..terms.len()).collect();
    // every model is fitted on the observations of the full one
    let full = run(ctx, &all, "", true)?;
    let mark = more_cmds::temporary_name(ctx);
    let sample: Vec<f64> = (0..ctx.s.data.n).map(|i| f64::from(u8::from(ctx.s.data.sample.get(i).copied().unwrap_or(false)))).collect();
    ctx.s.data.add(Variable::new(&mark, Column::Num(sample)))?;
    // the coefficients of a term: those that vanish when it does
    let p_of = |est: &Estimate, term: usize| -> f64 {
        let names: Vec<&str> = terms[term].split_whitespace().collect();
        let belongs = |t: &Term| {
            names.iter().any(|n| {
                t.name == *n
                    || t.factors.first().is_some_and(|f| t.factors.len() == 1 && matches!(f, Factor::Level { var, .. } if n.strip_prefix("i.") == Some(var)))
            })
        };
        let which: Vec<usize> = (0..est.terms.len()).filter(|&i| belongs(&est.terms[i])).collect();
        if which.is_empty() {
            return 1.0;
        }
        let Some(w) = quadratic(&est.v, &est.b, &which) else { return 1.0 };
        let q = which.len() as f64;
        est.df_r.map_or_else(|| chi2_tail(w, q), |df| f_tail(w / q, q, df))
    };
    let locked = options.has("lockterm1", 4);
    let mut notes = Vec::new();
    let result = (|| -> Result<Vec<usize>, String> {
        let mut chosen: Vec<usize> = if !forward {
            all.clone()
        } else if locked {
            vec![0]
        } else {
            Vec::new()
        };
        let mut est = if forward { run(ctx, &chosen, &mark, true)? } else { full };
        notes.push(if forward { "begin with empty model" } else { "begin with full model" }.to_string());
        for _ in 0..10 * terms.len() + 10 {
            let mut changed = false;
            if let Some(limit) = pr {
                let worst = chosen.iter().filter(|&&t| !(locked && t == 0)).map(|&t| (p_of(&est, t), t)).max_by(|a, b| a.0.total_cmp(&b.0));
                if let Some((p, t)) = worst.filter(|w| w.0 >= limit) {
                    notes.push(format!("p = {} >= {}  removing {}", fixed(p, 4), fixed(limit, 4), terms[t]));
                    chosen.retain(|c| *c != t);
                    est = run(ctx, &chosen, &mark, true)?;
                    changed = true;
                }
            }
            if let (Some(limit), false) = (pe, changed) {
                let mut best: Option<(f64, usize)> = None;
                for t in all.iter().filter(|t| !chosen.contains(t)) {
                    let mut trial = chosen.clone();
                    trial.push(*t);
                    let p = p_of(&run(ctx, &trial, &mark, true)?, *t);
                    if best.is_none_or(|b| p < b.0) {
                        best = Some((p, *t));
                    }
                }
                if let Some((p, t)) = best.filter(|b| b.0 < limit) {
                    notes.push(format!("p = {} <  {}  adding   {}", fixed(p, 4), fixed(limit, 4), terms[t]));
                    chosen.push(t);
                    est = run(ctx, &chosen, &mark, true)?;
                    changed = true;
                }
            }
            if !changed {
                return Ok(chosen);
            }
        }
        Err("convergence not achieved: stepwise keeps adding and removing the same terms".into())
    })();
    ctx.print(&notes.join("\n"));
    let result = result.and_then(|chosen| run(ctx, &chosen, &mark, false));
    let at = ctx.s.data.find(&mark);
    if let Some(at) = at {
        ctx.s.data.vars.remove(at);
    }
    result.map(|_| ())
}

/// `estat icc` after `mixed`: the share of the variance that members of a group have in common,
/// with standard errors by the delta method and limits on the logit scale.
pub(super) fn icc(ctx: &mut Ctx, est: &Estimate) -> Result<(), String> {
    if est.cmd != "mixed" {
        return Err("estat icc follows mixed".into());
    }
    let place = |suffix: &str| est.terms.iter().enumerate().filter(|(_, t)| t.name.ends_with(suffix)).map(|(i, _)| i).collect::<Vec<usize>>();
    let (levels, residual) = (place(":var(_cons)"), place("/var(Residual)"));
    let [residual] = residual.as_slice() else { return Err("estat icc needs the variances of mixed".into()) };
    if levels.is_empty() {
        return Err("estat icc needs a random intercept".into());
    }
    if est.terms.iter().any(|t| t.name.contains(":var(") && !t.name.ends_with(":var(_cons)")) {
        ctx.print("Note: conditional on zero values of random-effects covariates");
    }
    let parts: Vec<usize> = levels.iter().copied().chain([*residual]).collect();
    let total: f64 = parts.iter().map(|&i| est.b[i]).sum();
    let crit = special::norm_inv(0.975);
    let mut body = Vec::new();
    let mut result = vec![["level", "ICC", "std_err", "lower", "upper"].map(Value::text).to_vec()];
    ctx.clear_results();
    // the innermost level first, sharing everything above it
    for k in (0..levels.len()).rev() {
        let shared: f64 = levels[..=k].iter().map(|&i| est.b[i]).sum();
        let rho = shared / total;
        let slope: Vec<f64> = (0..parts.len()).map(|j| if j <= k { (1.0 - rho) / total } else { -rho / total }).collect();
        let variance: f64 = parts.iter().zip(&slope).map(|(&a, da)| parts.iter().zip(&slope).map(|(&b, db)| da * est.v[a][b] * db).sum::<f64>()).sum();
        let se = variance.max(0.0).sqrt();
        let (at, spread) = ((rho / (1.0 - rho)).ln(), crit * se / (rho * (1.0 - rho)));
        let back = |x: f64| 1.0 / (1.0 + (-x).exp());
        let (lower, upper) = if rho > 0.0 && se > 0.0 { (back(at - spread), back(at + spread)) } else { (f64::NAN, f64::NAN) };
        let named = |i: usize| est.terms[i].name.trim_start_matches('/').split(':').next().unwrap_or("").to_string();
        let name = (0..=k).rev().map(|j| named(levels[j])).collect::<Vec<_>>().join("|");
        body.push(vec![name.clone(), table::num(rho), table::num(se), table::num(lower), table::num(upper)]);
        result.push(vec![Value::text(name), number_value(rho), number_value(se), number_value(lower), number_value(upper)]);
        // numbered from the innermost level outwards
        let number = levels.len() - k + 1;
        ctx.s.r.insert(format!("icc{number}"), Val::Num(rho));
        ctx.s.r.insert(format!("se{number}"), Val::Num(se));
    }
    ctx.print("Intraclass correlation");
    let head = ["Level", "ICC", "Std. err.", "[95% conf.", "interval]"].map(String::from);
    ctx.print(&render(&head, &body));
    ctx.table = Some(result);
    Ok(())
}
