//! Models of a categorical outcome: `ologit`, `oprobit` and `mlogit`, and their predictions.

use super::limited::{aside, covariance, extra_variables, maximize_indexes, stat_list, vce_name};
use super::*;

const MAX_OUTCOMES: usize = 50;

const OPTIONS: [(&str, usize); 6] = [("robust", 1), ("vce", 3), ("cluster", 2), ("level", 3), ("nolog", 5), ("noconstant", 4)];

/// The distinct outcomes in order, and which one each observation has.
fn outcomes(y: &[f64]) -> Result<(Vec<f64>, Vec<usize>), String> {
    let mut values = y.to_vec();
    values.sort_by(f64::total_cmp);
    values.dedup();
    if values.len() < 2 {
        return Err("outcome does not vary".into());
    }
    if values.len() > MAX_OUTCOMES {
        return Err(format!("too many outcomes: {} (limit {MAX_OUTCOMES})", values.len()));
    }
    let which = y.iter().map(|v| values.partition_point(|x| x < v)).collect();
    Ok((values, which))
}

fn shares(which: &[usize], outcomes: usize) -> Vec<f64> {
    let mut counts = vec![0.0; outcomes];
    which.iter().for_each(|&j| counts[j] += 1.0);
    counts
}

/// Tests that every slope is zero: a likelihood ratio, or a Wald test with a robust variance.
fn overall(vce: &Vce, ll: f64, ll_0: f64, v: &[Vec<f64>], b: &[f64], slopes: &[usize]) -> (&'static str, f64, f64) {
    let df = slopes.len() as f64;
    let (kind, chi2) = if *vce == Vce::Classical { ("LR", 2.0 * (ll - ll_0)) } else { ("Wald", quadratic(v, b, slopes).unwrap_or(f64::NAN)) };
    (kind, chi2, if slopes.is_empty() { f64::NAN } else { chi2_tail(chi2, df) })
}

/// Keeps the outcomes with the estimate: `e(k_cat)`, `e(cat_1)` ...
fn remember(stats: &mut Vec<(String, f64)>, values: &[f64]) {
    stats.push(("k_cat".into(), values.len() as f64));
    stats.extend(values.iter().enumerate().map(|(k, v)| (format!("cat_{}", k + 1), *v)));
}

fn remembered(est: &Estimate) -> Vec<f64> {
    (1..=est.stat("k_cat").unwrap_or(0.0) as usize).filter_map(|k| est.stat(&format!("cat_{k}"))).collect()
}

/// Distribution function, density and its slope.
fn curve(normal: bool, x: f64) -> (f64, f64, f64) {
    if normal {
        let f = special::norm_pdf(x);
        (special::norm_cdf(x), f, -x * f)
    } else {
        let p = 1.0 / (1.0 + (-x).exp());
        let f = p * (1.0 / (1.0 + x.exp()));
        (p, f, f * (1.0 - 2.0 * p))
    }
}

/// The probability of lying between two limits, exact in both tails.
fn between(normal: bool, low: f64, high: f64) -> f64 {
    if low > 0.0 {
        curve(normal, -low).0 - curve(normal, -high).0
    } else {
        curve(normal, high).0 - curve(normal, low).0
    }
}

/// `ologit y x` and `oprobit y x`: an ordered outcome with cut points.
pub fn ordered(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[&OPTIONS[..5], &[("or", 2)]].concat())?;
    let normal = c.name == "oprobit";
    if normal && c.has("or", 2) {
        return Err("option or is not supported by oprobit".into());
    }
    let (depvar, words) = split_words(&c.body)?;
    let vce = vce_option(ctx, c)?;
    let extra = extra_variables(ctx, c, &vce)?;
    // the cut points take the place of the constant
    let mut d = design(ctx, c, &depvar, &words, true, &extra)?;
    d.x.pop();
    d.terms.pop();
    let (n, k) = (d.rows.len(), d.x.len());
    let (values, which) = outcomes(&d.y)?;
    let cuts = values.len() - 1;
    if n <= k + cuts {
        return Err("insufficient observations".into());
    }
    let counts = shares(&which, values.len());
    let ll_0: f64 = counts.iter().map(|c| c * (c / n as f64).ln()).sum();
    let mut start = vec![0.0; k];
    let mut below = 0.0;
    for count in &counts[..cuts] {
        below += count / n as f64;
        start.push(if normal { special::norm_inv(below) } else { (below / (1.0 - below)).ln() });
    }
    let one = vec![1.0; n];
    let mut indexes: Vec<Vec<&[f64]>> = vec![d.x.iter().map(Vec::as_slice).collect()];
    indexes.extend((0..cuts).map(|_| vec![one.as_slice()]));
    let m = indexes.len();
    let fit = maximize_indexes(ctx, n, &indexes, start, &|i, eta, g, h| {
        let j = which[i];
        let high = if j < cuts { eta[j + 1] - eta[0] } else { f64::INFINITY };
        let low = if j > 0 { eta[j] - eta[0] } else { f64::NEG_INFINITY };
        let p = between(normal, low, high);
        if !(p > 0.0) {
            return f64::NEG_INFINITY;
        }
        // densities and their slopes at the limits, relative to the probability
        let end = |x: f64| if x.is_finite() { curve(normal, x) } else { (0.0, 0.0, 0.0) };
        let ((_, fh, sh), (_, fl, sl)) = (end(high), end(low));
        let (gh, gl, a, b) = (fh / p, fl / p, sh / p, sl / p);
        g[0] = gl - gh;
        h[0] = a - b - (gh - gl) * (gh - gl);
        if j < cuts {
            let e = j + 1;
            g[e] = gh;
            h[e] = -a + (gh - gl) * gh;
            h[e * m] = h[e];
            h[e * m + e] = a - gh * gh;
        }
        if j > 0 {
            g[j] = -gl;
            h[j] = b - (gh - gl) * gl;
            h[j * m] = h[j];
            h[j * m + j] = -b - gl * gl;
        }
        if j > 0 && j < cuts {
            h[j * m + j + 1] = gh * gl;
            h[(j + 1) * m + j] = gh * gl;
        }
        p.ln()
    })?;
    let (v, clusters) = covariance(ctx, &vce, &fit, &d.rows)?;
    let slopes: Vec<usize> = (0..k).collect();
    let (kind, chi2, prob) = overall(&vce, fit.ll, ll_0, &v, &fit.b, &slopes);
    let pseudo = 1.0 - fit.ll / ll_0;
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        (format!("{kind} chi2({k})"), fixed(chi2, 2)),
        ("Prob > chi2".into(), fixed(prob, 4)),
        ("Log likelihood".into(), table::general(fit.ll, 12)),
        ("Pseudo R2".into(), fixed(pseudo, 4)),
    ];
    lines.extend(clusters.map(|g| ("Number of clusters".to_string(), g.to_string())));
    let params = (k + cuts) as f64;
    let mut stats = stat_list(&[
        ("N", n as f64),
        ("ll", fit.ll),
        ("ll_0", ll_0),
        ("chi2", chi2),
        ("p", prob),
        ("r2_p", pseudo),
        ("df_m", k as f64),
        ("rank", params),
        ("aic", -2.0 * fit.ll + 2.0 * params),
        ("bic", -2.0 * fit.ll + (n as f64).ln() * params),
    ]);
    stats.extend(clusters.map(|g| ("N_clust".to_string(), g as f64)));
    remember(&mut stats, &values);
    let mut terms = d.terms;
    terms.extend((1..=cuts).map(|j| aside(&format!("/cut{j}"))));
    note_omitted(ctx, &d.omitted);
    let est = Estimate { terms, stats, vce: vce_name(&vce), ..Estimate::named(&c.name, &depvar, Vec::new(), fit.b, v, None) };
    let title = if normal { "Ordered probit regression" } else { "Ordered logistic regression" };
    show_and_post(ctx, est, &d.rows, title, &lines, c, c.has("or", 2).then_some("Odds ratio"))
}

/// `mlogit y x [, baseoutcome(#) rrr]`: an equation for every outcome but the base.
pub fn multinomial(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[&OPTIONS[..], &[("baseoutcome", 1), ("rrr", 2)]].concat())?;
    let (depvar, words) = split_words(&c.body)?;
    let vce = vce_option(ctx, c)?;
    let extra = extra_variables(ctx, c, &vce)?;
    let d = design(ctx, c, &depvar, &words, !c.has("noconstant", 4), &extra)?;
    let (n, k) = (d.rows.len(), d.x.len());
    let (values, which) = outcomes(&d.y)?;
    let counts = shares(&which, values.len());
    let base = match c.option("baseoutcome", 1) {
        Some(b) => {
            let b = ctx.evaluate(b)?.num()?;
            values.iter().position(|v| *v == b).ok_or_else(|| format!("baseoutcome({}) is not an outcome of {depvar}", num(b)))?
        }
        // the most frequent one, the first of several
        None => (0..counts.len()).rev().max_by(|&a, &b| counts[a].total_cmp(&counts[b])).unwrap_or(0),
    };
    let others: Vec<usize> = (0..values.len()).filter(|&j| j != base).collect();
    let m = others.len();
    if k == 0 || n <= k * m {
        return Err("insufficient observations".into());
    }
    let columns: Vec<&[f64]> = d.x.iter().map(Vec::as_slice).collect();
    let indexes = vec![columns; m];
    let mut start = vec![0.0; k * m];
    if d.constant {
        others.iter().enumerate().for_each(|(e, &j)| start[e * k + k - 1] = (counts[j] / counts[base]).ln());
    }
    let place: Vec<Option<usize>> = (0..values.len()).map(|j| others.iter().position(|&o| o == j)).collect();
    let fit = maximize_indexes(ctx, n, &indexes, start, &|i, eta, g, h| {
        // relative to the largest index, so that nothing overflows
        let top = eta.iter().copied().fold(0.0, f64::max);
        let sum = (-top).exp() + eta.iter().map(|e| (e - top).exp()).sum::<f64>();
        for a in 0..m {
            let pa = (eta[a] - top).exp() / sum;
            g[a] = f64::from(u8::from(place[which[i]] == Some(a))) - pa;
            for b in 0..m {
                h[a * m + b] = pa * ((eta[b] - top).exp() / sum) - if a == b { pa } else { 0.0 };
            }
        }
        place[which[i]].map_or(0.0, |e| eta[e]) - top - sum.ln()
    })?;
    let (v, clusters) = covariance(ctx, &vce, &fit, &d.rows)?;
    let ll_0: f64 = if d.constant { counts.iter().map(|c| c * (c / n as f64).ln()).sum() } else { -(n as f64) * (values.len() as f64).ln() };
    let slopes: Vec<usize> = (0..k * m).filter(|p| !d.constant || p % k != k - 1).collect();
    let (kind, chi2, prob) = overall(&vce, fit.ll, ll_0, &v, &fit.b, &slopes);
    let pseudo = 1.0 - fit.ll / ll_0;
    let y = ctx.s.data.index_of(&depvar)?;
    let name_of = |j: usize| -> String {
        let label = ctx.s.data.label_of(&ctx.s.data.vars[y], values[j]).map(|l| l.trim().replace([' ', ':', '.', '[', ']'], "_"));
        label.filter(|l| !l.is_empty()).unwrap_or_else(|| table::general(values[j], 18))
    };
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        (format!("{kind} chi2({})", slopes.len()), fixed(chi2, 2)),
        ("Prob > chi2".into(), fixed(prob, 4)),
        ("Log likelihood".into(), table::general(fit.ll, 12)),
        ("Pseudo R2".into(), fixed(pseudo, 4)),
        ("Base outcome".into(), name_of(base)),
    ];
    lines.extend(clusters.map(|g| ("Number of clusters".to_string(), g.to_string())));
    let params = (k * m) as f64;
    let mut stats = stat_list(&[
        ("N", n as f64),
        ("ll", fit.ll),
        ("ll_0", ll_0),
        ("chi2", chi2),
        ("p", prob),
        ("r2_p", pseudo),
        ("df_m", slopes.len() as f64),
        ("rank", params),
        ("aic", -2.0 * fit.ll + 2.0 * params),
        ("bic", -2.0 * fit.ll + (n as f64).ln() * params),
        ("baseout", values[base]),
        ("k_out", values.len() as f64),
    ]);
    stats.extend(clusters.map(|g| ("N_clust".to_string(), g as f64)));
    remember(&mut stats, &values);
    let terms = others
        .iter()
        .flat_map(|&j| d.terms.iter().map(move |t| (j, t)))
        .map(|(j, t)| Term { name: format!("{}:{}", name_of(j), t.name), ..t.clone() })
        .collect();
    note_omitted(ctx, &d.omitted);
    let est = Estimate { terms, stats, vce: vce_name(&vce), ..Estimate::named("mlogit", &depvar, Vec::new(), fit.b, v, None) };
    show_and_post(ctx, est, &d.rows, "Multinomial logistic regression", &lines, c, c.has("rrr", 2).then_some("RRR"))
}

/// `predict p1 p2 p3 [, pr]`, `predict p, outcome(#)` and `predict xb, xb` after these models.
pub fn predict(ctx: &mut Ctx, c: &Command, est: &Estimate) -> Result<(), String> {
    c.allow(&[("pr", 1), ("xb", 2), ("outcome", 1)])?;
    let mut names: Vec<String> = c.body.split_whitespace().map(String::from).collect();
    if names.len() > 1 && ["byte", "int", "long", "float", "double"].contains(&names[0].as_str()) {
        names.remove(0);
    }
    let values = remembered(est);
    let multinomial = est.cmd == "mlogit";
    if c.has("xb", 2) && names.len() != 1 {
        return Err("predict, xb takes one new variable".into());
    }
    // `p*` stands for as many names as there are outcomes
    if let [one] = names.as_slice() {
        if let Some(stub) = one.strip_suffix('*') {
            names = (1..=values.len()).map(|k| format!("{stub}{k}")).collect();
        }
    }
    for name in &names {
        crate::dataset::valid_name(name)?;
        if ctx.s.data.find(name).is_some() {
            return Err(format!("variable {name} already defined"));
        }
    }
    let which: Vec<usize> = match (c.option("outcome", 1), names.len()) {
        (Some(o), 1) => {
            let o = o.trim();
            let at = match o.strip_prefix('#') {
                Some(k) => k.parse::<usize>().ok().filter(|k| (1..=values.len()).contains(k)).map(|k| k - 1),
                None => {
                    let y = ctx.s.data.index_of(&est.depvar)?;
                    let labelled = values.iter().position(|v| ctx.s.data.label_of(&ctx.s.data.vars[y], *v) == Some(crate::script::unquote(o).as_str()));
                    labelled.or_else(|| o.parse::<f64>().ok().and_then(|o| values.iter().position(|v| *v == o)))
                }
            };
            vec![at.ok_or_else(|| format!("outcome {o} not found"))?]
        }
        (None, 1) => vec![0],
        (None, k) if k == values.len() => (0..k).collect(),
        _ => return Err(format!("predict needs one new variable, or {} for all outcomes", values.len())),
    };
    let mut cache = HashMap::new();
    estimate_columns(ctx, est, &mut cache)?;
    let rows = ctx.selection(c)?;
    let base = est.stat("baseout").and_then(|b| values.iter().position(|v| *v == b));
    let mut out = vec![vec![f64::NAN; ctx.s.data.n]; names.len()];
    let mut x = vec![0.0; est.terms.len()];
    let slopes = est.terms.iter().filter(|t| !t.name.starts_with('/')).count();
    for i in rows {
        design_row(est, &|f| observed(&cache, i, f), None, &mut x);
        if x.iter().any(|v| v.is_nan()) {
            continue;
        }
        if multinomial {
            let k = est.terms.len() / (values.len() - 1);
            let mut eta = vec![0.0; values.len()];
            for (e, j) in (0..values.len()).filter(|j| Some(*j) != base).enumerate() {
                eta[j] = dot(&x[e * k..(e + 1) * k], &est.b[e * k..(e + 1) * k]);
            }
            let top = eta.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let sum: f64 = eta.iter().map(|e| (e - top).exp()).sum();
            for (column, &j) in out.iter_mut().zip(&which) {
                column[i] = if c.has("xb", 2) { eta[j] } else { (eta[j] - top).exp() / sum };
            }
        } else {
            let xb = dot(&x[..slopes], &est.b[..slopes]);
            let cut = |j: usize| est.b[slopes + j] - xb;
            for (column, &j) in out.iter_mut().zip(&which) {
                let low = if j > 0 { cut(j - 1) } else { f64::NEG_INFINITY };
                let high = if j < values.len() - 1 { cut(j) } else { f64::INFINITY };
                column[i] = if c.has("xb", 2) { xb } else { between(est.cmd == "oprobit", low, high) };
            }
        }
    }
    for ((name, column), &j) in names.iter().zip(out).zip(&which) {
        let mut v = Variable::new(name, Column::Num(column));
        v.label = if c.has("xb", 2) { "Linear prediction".into() } else { format!("Pr({}=={})", est.depvar, table::general(values[j], 18)) };
        ctx.s.data.add(v)?;
    }
    ctx.print(if c.has("xb", 2) { "(option xb; linear prediction)" } else { "(option pr assumed; predicted probability)" });
    Ok(())
}
