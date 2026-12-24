//! More of what follows an estimation: `hausman`, `newey`, `estat ovtest`, `estat classification`,
//! `lroc`, influence statistics for `predict`, `margins varlist`, `eststo` and `esttab`.

use super::*;
use crate::expr::chi2_tail;
use crate::more_cmds::{results, roc_area};

/// Values of the estimate's columns for the observations it was estimated on, with those rows.
fn sample_design(ctx: &mut Ctx, est: &Estimate) -> Result<(Vec<usize>, Vec<Vec<f64>>), String> {
    let mut cache = HashMap::new();
    estimate_columns(ctx, est, &mut cache)?;
    let rows: Vec<usize> = (0..ctx.s.data.n).filter(|&i| ctx.s.data.sample.get(i).copied().unwrap_or(false)).collect();
    if rows.is_empty() {
        return Err("the estimation sample is no longer in memory".into());
    }
    let mut x = vec![0.0; est.terms.len()];
    let mut columns = vec![Vec::with_capacity(rows.len()); est.terms.len()];
    for &i in &rows {
        design_row(est, &|f| observed(&cache, i, f), None, &mut x);
        columns.iter_mut().zip(&x).for_each(|(c, v)| c.push(*v));
    }
    Ok((rows, columns))
}

fn dependent(ctx: &mut Ctx, est: &Estimate, rows: &[usize]) -> Result<Vec<f64>, String> {
    evaluate_rows(ctx, &est.depvar, rows)?.iter().map(Val::num).collect()
}

fn pairs(values: &[(&str, f64)]) -> Vec<Vec<Value>> {
    values.iter().map(|(k, v)| vec![Value::text(*k), number_value(*v)]).collect()
}

// ---- hausman ------------------------------------------------------------------------------------

/// `hausman consistent [efficient]`, each the name of a stored estimate; `.` is the last one.
pub fn hausman(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("constant", 4), ("sigmamore", 6), ("sigmaless", 6)])?;
    let words = script::words(&c.body);
    if words.is_empty() || words.len() > 2 {
        return Err("hausman name_consistent name_efficient, for example: hausman fe re (use 'estimates store fe' after each model)".into());
    }
    let find = |name: &str| -> Result<Estimate, String> {
        if name == "." {
            return current(ctx);
        }
        Ok(ctx
            .s
            .stored
            .iter()
            .find(|s| s.0 == name)
            .ok_or_else(|| format!("estimation result {name} not found; keep it with 'estimates store {name}'"))?
            .1
            .clone())
    };
    let first = words[0].clone();
    let second = words.get(1).cloned().unwrap_or_else(|| ".".into());
    let (a, b) = (find(&first)?, find(&second)?);
    if a.vce != "Classical" || b.vce != "Classical" {
        return Err("hausman cannot be used with vce(robust) or vce(cluster): the efficient model must have its usual variance".into());
    }
    let with_constant = c.has("constant", 4);
    let common: Vec<(usize, usize)> =
        a.terms.iter().enumerate().filter(|(_, t)| with_constant || !t.factors.is_empty()).filter_map(|(i, t)| b.index_of(&t.name).map(|j| (i, j))).collect();
    if common.is_empty() {
        return Err("the two models have no coefficients in common".into());
    }
    let sigma = |e: &Estimate| e.stat("rmse").or_else(|| e.stat("sigma_e")).ok_or("sigmamore and sigmaless need linear models");
    let (mut scale_a, mut scale_b) = (1.0, 1.0);
    if c.has("sigmamore", 6) {
        scale_a = (sigma(&b)? / sigma(&a)?).powi(2);
    } else if c.has("sigmaless", 6) {
        scale_b = (sigma(&a)? / sigma(&b)?).powi(2);
    }
    let difference: Vec<f64> = common.iter().map(|&(i, j)| a.b[i] - b.b[j]).collect();
    let v: Vec<Vec<f64>> = common.iter().map(|&(i, j)| common.iter().map(|&(k, l)| scale_a * a.v[i][k] - scale_b * b.v[j][l]).collect()).collect();
    // scaled to comparable units first, so that small coefficients do not look like lost rank
    let unit: Vec<f64> = common.iter().map(|&(i, _)| a.v[i][i].max(f64::MIN_POSITIVE).sqrt()).collect();
    let k = common.len();
    let scaled_v: Vec<Vec<f64>> = (0..k).map(|i| (0..k).map(|j| v[i][j] / unit[i] / unit[j]).collect()).collect();
    let (values, vectors) = Matrix::from_rows(&scaled_v).and_then(|m| m.eig_symmetric()).map_err(|_| "the variance of the difference could not be computed")?;
    let largest = values.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    let mut chi2 = 0.0;
    let mut df = 0usize;
    for (m, &lambda) in values.iter().enumerate() {
        if lambda.abs() > 1e-10 * largest {
            let along: f64 = (0..k).map(|i| vectors.row(i)[m] * difference[i] / unit[i]).sum();
            chi2 += along * along / lambda;
            df += 1;
        }
    }
    let definite = values.iter().all(|&x| x > -1e-10 * largest);
    let p = if chi2 >= 0.0 { chi2_tail(chi2, df as f64) } else { f64::NAN };
    let mut body = Vec::new();
    let mut result =
        vec![vec![Value::text("variable"), Value::text(first.clone()), Value::text(second.clone()), Value::text("difference"), Value::text("std err")]];
    for (m, &(i, j)) in common.iter().enumerate() {
        let se = if v[m][m] >= 0.0 { v[m][m].sqrt() } else { f64::NAN };
        body.push(vec![a.terms[i].name.clone(), num(a.b[i]), num(b.b[j]), num(difference[m]), num(se)]);
        let mut row = vec![Value::text(a.terms[i].name.clone())];
        row.extend([a.b[i], b.b[j], difference[m], se].map(number_value));
        result.push(row);
    }
    ctx.print(&render(&["".into(), format!("(b) {first}"), format!("(B) {second}"), "(b-B)".into(), "Std. err.".into()], &body));
    ctx.print(&format!(
        "b = consistent under H0 and Ha; from {}\nB = inconsistent under Ha, efficient under H0; from {}\n\nTest of H0: Difference in coefficients not systematic\n\n    chi2({df}) = (b-B)'[(V_b-V_B)^(-1)](b-B) = {}\nProb > chi2 = {}",
        a.cmd,
        b.cmd,
        fixed(chi2, 2),
        fixed(p, 4)
    ));
    if chi2 < 0.0 {
        ctx.print("chi2 < 0: the models fitted on these data do not meet the assumptions of the Hausman test");
    } else if !definite {
        ctx.print("(V_b-V_B is not positive definite)");
    }
    let values = [("chi2", chi2), ("df", df as f64), ("p", p)];
    results(ctx, &values);
    result.extend(pairs(&values));
    ctx.table = Some(result);
    Ok(())
}

// ---- Newey-West ---------------------------------------------------------------------------------

/// `newey y x, lag(#)`: least squares with standard errors for correlated errors.
pub fn newey(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("lag", 3), ("noconstant", 4), ("level", 3), ("force", 5)])?;
    let lags: usize = c.option("lag", 3).and_then(|l| l.parse().ok()).ok_or("newey needs lag(#)")?;
    let (depvar, words) = split_words(&c.body)?;
    let time = ctx.time_index()?.ok_or("newey needs tsset timevar first")?;
    let d = design(ctx, c, &depvar, &words, !c.has("noconstant", 4), &[])?;
    let (n, k) = (d.rows.len(), d.x.len());
    if k == 0 || n <= k {
        return Err("insufficient observations".into());
    }
    if lags >= n {
        return Err("lag() must be smaller than the number of observations".into());
    }
    if lags > 0 {
        note_gaps(ctx, time.gaps(d.rows.iter().copied()));
    }
    let refs: Vec<&[f64]> = d.x.iter().map(Vec::as_slice).collect();
    let q = qr(&refs);
    let b = q.coefficients(&d.y);
    let hat = fitted(&d.x, &b, n);
    let resid: Vec<f64> = d.y.iter().zip(&hat).map(|(y, h)| y - h).collect();
    let bread = q.xtx_inverse();
    let position: HashMap<usize, usize> = d.rows.iter().enumerate().map(|(k, &i)| (i, k)).collect();
    let mut meat = vec![vec![0.0; k]; k];
    for i in 0..n {
        for lag in 0..=lags {
            let Some(&j) = time.lag(d.rows[i], lag as i64).and_then(|r| position.get(&r)) else { continue };
            let weight = 1.0 - lag as f64 / (lags + 1) as f64;
            for r in 0..k {
                for s in 0..k {
                    let once = d.x[r][i] * d.x[s][j];
                    let both = if lag == 0 { once } else { once + d.x[r][j] * d.x[s][i] };
                    meat[r][s] += weight * resid[i] * resid[j] * both;
                }
            }
        }
        ctx.step()?;
    }
    let factor = n as f64 / (n - k) as f64;
    let half: Vec<Vec<f64>> = (0..k).map(|a| (0..k).map(|b| dot(&bread[a], &meat.iter().map(|m| m[b]).collect::<Vec<_>>())).collect()).collect();
    let v: Vec<Vec<f64>> = (0..k).map(|a| (0..k).map(|b| factor * (0..k).map(|m| half[a][m] * bread[m][b]).sum::<f64>()).collect()).collect();
    check_finite(&v)?;
    let slopes: Vec<usize> = (0..k - usize::from(d.constant)).collect();
    let df_r = (n - k) as f64;
    let f = if slopes.is_empty() { f64::NAN } else { quadratic(&v, &b, &slopes).map_or(f64::NAN, |w| w / slopes.len() as f64) };
    let prob = crate::expr::f_tail(f, slopes.len() as f64, df_r);
    note_omitted(ctx, &d.omitted);
    summary_lines(
        ctx,
        "Regression with Newey-West standard errors",
        &[
            ("Number of obs".into(), n.to_string()),
            ("Maximum lag".into(), lags.to_string()),
            (format!("F({}, {df_r:.0})", slopes.len()), fixed(f, 2)),
            ("Prob > F".into(), if f.is_nan() { ".".into() } else { fixed(prob, 4) }),
        ],
    );
    let est = Estimate {
        cmd: "newey".into(),
        depvar,
        terms: d.terms,
        b,
        v,
        df_r: Some(df_r),
        link: Link::Identity,
        stats: vec![("N".into(), n as f64), ("df_m".into(), slopes.len() as f64), ("F".into(), f), ("lag".into(), lags as f64), ("rank".into(), k as f64)],
        vce: "Newey-West".into(),
        xtx_inv: None,
        group: None,
        effects: HashMap::new(),
        offset: None,
        trials: None,
        family: None,
    };
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &est, level, None);
    post(ctx, est, &d.rows, table);
    Ok(())
}

// ---- diagnostics --------------------------------------------------------------------------------

/// Ramsey's RESET test with powers of the fitted values.
pub fn ovtest(ctx: &mut Ctx, est: &Estimate) -> Result<(), String> {
    if est.cmd != "regress" {
        return Err("estat ovtest follows regress".into());
    }
    let (rows, mut columns) = sample_design(ctx, est)?;
    let y = dependent(ctx, est, &rows)?;
    let n = rows.len();
    let hat = fitted(&columns, &est.b, n);
    let rss: f64 = y.iter().zip(&hat).map(|(y, h)| (y - h) * (y - h)).sum();
    // rescaled to 0..1 so that the fourth power stays well conditioned
    let (low, high) = hat.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &h| (a.min(h), b.max(h)));
    if !(high > low) {
        return Err("the fitted values do not vary".into());
    }
    let unit: Vec<f64> = hat.iter().map(|h| (h - low) / (high - low)).collect();
    let before = columns.len();
    columns.extend((2..=4).map(|p| unit.iter().map(|u| u.powi(p)).collect::<Vec<f64>>()));
    let refs: Vec<&[f64]> = columns.iter().map(Vec::as_slice).collect();
    let q = qr(&refs);
    let added = q.keep.iter().filter(|&&j| j >= before).count();
    let df = n as f64 - q.keep.len() as f64;
    if added == 0 || df <= 0.0 {
        return Err("not enough observations for estat ovtest".into());
    }
    // residual sum of squares with the powers: what the orthonormal columns leave
    let mut left = y.clone();
    for column in &q.q {
        let along = dot(column, &left);
        left.iter_mut().zip(column).for_each(|(l, v)| *l -= along * v);
    }
    let f = (rss - dot(&left, &left)) / added as f64 / (dot(&left, &left) / df);
    let p = crate::expr::f_tail(f, added as f64, df);
    ctx.print(&format!(
        "\nRamsey RESET test for omitted variables\nOmitted: Powers of fitted values of {}\n\nH0: Model has no omitted variables\n\nF({added}, {df:.0}) = {}\n Prob > F = {}",
        est.depvar,
        fixed(f, 2),
        fixed(p, 4)
    ));
    let values = [("F", f), ("p", p), ("df", added as f64), ("df_r", df)];
    results(ctx, &values);
    ctx.table = Some(pairs(&values));
    Ok(())
}

/// Predicted probabilities of the observations with outcome 1 and with outcome 0.
fn predicted(ctx: &mut Ctx, est: &Estimate, what: &str) -> Result<(Vec<f64>, Vec<f64>), String> {
    if !matches!(est.link, Link::Logit | Link::Probit) {
        return Err(format!("{what} follows logit, logistic or probit"));
    }
    let (rows, columns) = sample_design(ctx, est)?;
    let y = dependent(ctx, est, &rows)?;
    let p: Vec<f64> = fitted(&columns, &est.b, rows.len()).into_iter().map(|xb| est.link.value(xb)).collect();
    let pick = |positive: bool| y.iter().zip(&p).filter(|(y, _)| (**y != 0.0) == positive).map(|(_, p)| *p).collect::<Vec<f64>>();
    Ok((pick(true), pick(false)))
}

pub fn classification(ctx: &mut Ctx, est: &Estimate, cutoff: Option<&str>) -> Result<(), String> {
    let cutoff = match cutoff {
        Some(t) => t.parse::<f64>().ok().filter(|v| (0.0..=1.0).contains(v)).ok_or("cutoff() must be between 0 and 1")?,
        None => 0.5,
    };
    let (yes, no) = predicted(ctx, est, "estat classification")?;
    let above = |v: &[f64]| v.iter().filter(|p| **p >= cutoff).count() as f64;
    let (tp, fp) = (above(&yes), above(&no));
    let (d, nd) = (yes.len() as f64, no.len() as f64);
    let (fun, tn) = (d - tp, nd - fp);
    let n = d + nd;
    let line = |name: &str, a: f64, b: f64| vec![name.to_string(), num(a), num(b), num(a + b)];
    ctx.print(&format!("\nLogistic-type model for {}: classified + if predicted Pr(D) >= {}", est.depvar, num(cutoff)));
    ctx.print(&render(
        &["Classified".into(), "D".into(), "~D".into(), "Total".into()],
        &[line("+", tp, fp), line("-", fun, tn), Vec::new(), line("Total", d, nd)],
    ));
    let values = [
        ("P_corr", 100.0 * (tp + tn) / n),
        ("P_p1", 100.0 * tp / d),
        ("P_n0", 100.0 * tn / nd),
        ("P_1p", 100.0 * tp / (tp + fp)),
        ("P_0n", 100.0 * tn / (tn + fun)),
    ];
    let names = [
        "Correctly classified",
        "Sensitivity  Pr( +| D)",
        "Specificity  Pr( -|~D)",
        "Positive predictive value  Pr( D| +)",
        "Negative predictive value  Pr(~D| -)",
    ];
    ctx.print(&names.iter().zip(&values).map(|(n, v)| format!("{} {}%", pad_right(n, 38), pad_left(&fixed(v.1, 2), 6))).collect::<Vec<_>>().join("\n"));
    results(ctx, &values);
    let mut table = vec![
        ["classified", "D", "~D", "Total"].map(Value::text).to_vec(),
        std::iter::once(Value::text("+")).chain([tp, fp, tp + fp].map(number_value)).collect(),
        std::iter::once(Value::text("-")).chain([fun, tn, fun + tn].map(number_value)).collect(),
    ];
    table.extend(names.iter().zip(&values).map(|(n, v)| vec![Value::text(*n), number_value(v.1)]));
    ctx.table = Some(table);
    Ok(())
}

pub fn lroc(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("nograph", 5)])?;
    let est = current(ctx)?;
    let (yes, no) = predicted(ctx, &est, "lroc")?;
    if yes.is_empty() || no.is_empty() {
        return Err("the outcome does not vary".into());
    }
    let (area, _) = roc_area(&yes, &no);
    let n = (yes.len() + no.len()) as f64;
    let name = if est.link == Link::Logit { "Logistic" } else { "Probit" };
    ctx.print(&format!("\n{name} model for {}\n\nNumber of observations = {n:.0}\nArea under ROC curve   = {}", est.depvar, fixed(area, 4)));
    let values = [("N", n), ("area", area)];
    results(ctx, &values);
    ctx.table = Some(pairs(&values));
    Ok(())
}

/// Influence statistics of a linear regression (`predict r, rstudent` and its relatives).
pub const INFLUENCE: &[(&str, usize)] =
    &[("rstandard", 4), ("rstudent", 4), ("leverage", 1), ("hat", 3), ("cooksd", 1), ("dfits", 2), ("stdr", 4), ("stdf", 4)];

/// One influence statistic from the leverage `h`, the residual `e` and the model.
pub fn influence(est: &Estimate, kind: &str, h: f64, e: f64) -> Result<f64, String> {
    let (Some(s), Some(n), k) = (est.stat("rmse"), est.stat("N"), est.b.len() as f64) else {
        return Err(format!("predict, {kind} follows regress"));
    };
    let left = 1.0 - h;
    let student = || {
        let s_without = (((n - k) * s * s - e * e / left) / (n - k - 1.0)).sqrt();
        e / (s_without * left.sqrt())
    };
    Ok(match kind {
        "leverage" | "hat" => h,
        "rstandard" => e / (s * left.sqrt()),
        "rstudent" => student(),
        "cooksd" => (e / s).powi(2) / left * h / left / k,
        "dfits" => student() * (h / left).sqrt(),
        "stdr" => s * left.sqrt(),
        _ => s * (1.0 + h).sqrt(),
    })
}

// ---- tables of models ---------------------------------------------------------------------------

/// `eststo name: command`, `eststo name`, `eststo clear`.
pub fn eststo(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let (name, command) = match rest.split_once(':') {
        Some((name, command)) => (name.trim(), Some(command.trim())),
        None => (rest.trim(), None),
    };
    if command.is_none() && name == "clear" {
        let mine = std::mem::take(&mut ctx.s.eststo);
        ctx.s.stored.retain(|s| !mine.contains(&s.0));
        return Ok(());
    }
    let name =
        if name.is_empty() { (1..).map(|k| format!("est{k}")).find(|n| !ctx.s.stored.iter().any(|s| &s.0 == n)).unwrap_or_default() } else { name.to_string() };
    if let Some(command) = command {
        ctx.execute(command)?;
    }
    let table = ctx.table.take();
    estimates(ctx, &script::command("estimates", &format!("store {name}"))?)?;
    ctx.table = table;
    ctx.s.eststo.retain(|n| *n != name);
    ctx.s.eststo.push(name.clone());
    ctx.print(&format!("({name} stored)"));
    Ok(())
}

/// `esttab [names] [, b(fmt) se t p star(* 0.10 ** 0.05) r2 ar2 scalars(...)]`: models side by side.
pub fn esttab(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    const IGNORED: [&str; 12] = ["replace", "nogaps", "nogap", "compress", "nonumbers", "nomtitles", "label", "plain", "nonotes", "noobs", "nostar", "wide"];
    if let Some((name, _)) = c.options.iter().find(|(name, _)| {
        !IGNORED.contains(&name.as_str())
            && !matches!(name.as_str(), "b" | "se" | "t" | "p" | "star" | "r2" | "ar2" | "scalars" | "stats" | "mtitles" | "title" | "keep" | "drop")
    }) {
        return Err(format!("option {name} is not supported by esttab"));
    }
    if c.using.is_some() {
        return Err("esttab does not write files; run it without using and copy the result, or use STATA.RUN to place it in the sheet".into());
    }
    let option = |name: &str| c.options.iter().find(|o| o.0 == name).map(|o| o.1.as_deref().unwrap_or(""));
    let mut models: Vec<(String, Estimate)> = Vec::new();
    for name in script::words(&c.body) {
        let found: Vec<_> = ctx.s.stored.iter().filter(|s| s.0 == name || name == "*" || name == "_all").cloned().collect();
        if found.is_empty() {
            return Err(format!("estimation result {name} not found"));
        }
        models.extend(found);
    }
    if models.is_empty() {
        // those of eststo, or else the model fitted last; estimates store alone does not count
        models = ctx.s.stored.iter().filter(|s| ctx.s.eststo.contains(&s.0)).cloned().collect();
        if models.is_empty() {
            models.push((String::new(), current(ctx)?));
        }
    }
    // a number of decimals or a display format
    let decimals = |text: Option<&str>, otherwise: usize| -> Box<dyn Fn(f64) -> String> {
        let text = text.unwrap_or("").trim().to_string();
        match text.parse::<usize>() {
            Ok(d) => Box::new(move |x| fixed(x, d)),
            Err(_) if text.starts_with('%') => Box::new(move |x| table::format_number(x, &text).trim().to_string()),
            Err(_) => Box::new(move |x| fixed(x, otherwise)),
        }
    };
    let show_b = decimals(option("b"), 3);
    let (kind, show_under) = if let Some(f) = option("se") {
        ("se", decimals(Some(f), 3))
    } else if let Some(f) = option("p") {
        ("p", decimals(Some(f), 3))
    } else {
        ("t", decimals(option("t"), 2))
    };
    let mut stars: Vec<(String, f64)> = vec![("*".into(), 0.05), ("**".into(), 0.01), ("***".into(), 0.001)];
    if let Some(text) = option("star").filter(|t| !t.is_empty()) {
        let words: Vec<&str> = text.split_whitespace().collect();
        if !words.len().is_multiple_of(2) {
            return Err("star(* 0.10 ** 0.05 *** 0.01)".into());
        }
        stars.clear();
        for pair in words.chunks(2) {
            stars.push((pair[0].to_string(), pair[1].parse().map_err(|_| format!("star(): {} is not a number", pair[1]))?));
        }
        stars.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    let mark = |p: f64| {
        if option("nostar").is_some() {
            return String::new();
        }
        stars.iter().rev().find(|s| p < s.1).map_or(String::new(), |s| s.0.clone())
    };
    let mut names: Vec<String> = Vec::new();
    for t in models.iter().flat_map(|m| &m.1.terms) {
        if !names.contains(&t.name) {
            names.push(t.name.clone());
        }
    }
    names.sort_by_key(|n| n == "_cons");
    if let Some(list) = option("keep") {
        names.retain(|n| list.split_whitespace().any(|w| w == n));
    }
    if let Some(list) = option("drop") {
        names.retain(|n| !list.split_whitespace().any(|w| w == n));
    }
    let titles: Vec<String> = match option("mtitles").filter(|t| !t.is_empty()) {
        Some(t) => script::words(t).iter().map(|w| script::unquote(w)).collect(),
        None => models.iter().map(|m| m.1.depvar.clone()).collect(),
    };
    let mut lines: Vec<Vec<String>> = vec![std::iter::once(String::new()).chain((1..=models.len()).map(|k| format!("({k})"))).collect()];
    lines.push(std::iter::once(String::new()).chain((0..models.len()).map(|k| titles.get(k).cloned().unwrap_or_default())).collect());
    lines.push(Vec::new());
    for name in &names {
        let mut top = vec![name.clone()];
        let mut under = vec![String::new()];
        for (_, m) in &models {
            let Some(i) = m.index_of(name) else {
                top.push(String::new());
                under.push(String::new());
                continue;
            };
            let (b, se) = (m.b[i], m.se(i));
            let p = m.p_value(b / se);
            top.push(format!("{}{}", show_b(b), mark(p)));
            let value = match kind {
                "se" => se,
                "p" => p,
                _ => b / se,
            };
            under.push(format!("({})", show_under(value)));
        }
        lines.push(top);
        lines.push(under);
    }
    lines.push(Vec::new());
    let mut stats: Vec<(String, String, usize)> = Vec::new();
    if option("noobs").is_none() {
        stats.push(("N".into(), "N".into(), 0));
    }
    if option("r2").is_some() {
        stats.push(("R-sq".into(), "r2".into(), 3));
    }
    if option("ar2").is_some() {
        stats.push(("adj. R-sq".into(), "r2_a".into(), 3));
    }
    for name in option("scalars").or_else(|| option("stats")).unwrap_or("").split_whitespace() {
        if !stats.iter().any(|s| s.1 == name) {
            stats.push((name.into(), name.into(), if name.starts_with('N') { 0 } else { 3 }));
        }
    }
    for (label, stat, digits) in &stats {
        lines.push(std::iter::once(label.clone()).chain(models.iter().map(|m| m.1.stat(stat).map_or(String::new(), |v| fixed(v, *digits)))).collect());
    }
    let result =
        lines.iter().filter(|l| !l.is_empty()).map(|l| l.iter().map(|t| if t.is_empty() { Value::Empty } else { Value::text(t.clone()) }).collect()).collect();
    if let Some(title) = option("title") {
        ctx.print(&script::unquote(title));
    }
    ctx.print(&render(&[], &lines));
    let under = match kind {
        "se" => "Standard errors",
        "p" => "p-values",
        _ => "t statistics",
    };
    let legend: Vec<String> = stars.iter().map(|s| format!("{} p<{}", s.0, s.1)).collect();
    ctx.print(&format!("{under} in parentheses{}", if option("nostar").is_some() { String::new() } else { format!("\n{}", legend.join(", ")) }));
    ctx.table = Some(result);
    Ok(())
}

// ---- results made by programs -------------------------------------------------------------------

/// The regressor a coefficient name stands for, so that `predict` works after `ereturn post`.
fn term_named(ctx: &Ctx, name: &str) -> Option<Term> {
    if name == "_cons" {
        return Some(constant_term());
    }
    let mut factors = Vec::new();
    for part in name.split('#') {
        let (prefix, var) = part.rsplit_once('.').unwrap_or(("", part));
        ctx.s.data.find(var)?;
        let var = var.to_string();
        match prefix {
            "" | "c" => factors.push(Factor::Cont { var, op: String::new() }),
            op if op.starts_with(['L', 'D', 'F']) => factors.push(Factor::Cont { var, op: op.into() }),
            level => factors.push(Factor::Level { var, level: level.trim_end_matches(['b', 'n', 'o']).parse().ok()? }),
        }
    }
    Some(Term { name: name.into(), factors })
}

/// `ereturn post b V [, obs(#) dof(#) depname(name) esample(var)]`
pub fn ereturn_post(ctx: &mut Ctx, text: &str) -> Result<(), String> {
    let c = script::command("ereturn post", text)?;
    c.allow(&[("obs", 1), ("dof", 1), ("depname", 3), ("esample", 1), ("properties", 4)])?;
    let words = script::words(&c.body);
    let find = |name: &String| crate::matrix::find(ctx.s, name).ok_or_else(|| format!("matrix {name} not found"));
    let b = find(words.first().ok_or("ereturn post b V")?)?;
    let k = b.cols;
    if b.rows != 1 {
        return Err("conformability error: b must be a row vector".into());
    }
    let v = match words.get(1) {
        Some(name) => {
            let v = find(name)?;
            if (v.rows, v.cols) != (k, k) {
                return Err("conformability error: V must be square with the columns of b".into());
            }
            (0..k).map(|i| (0..k).map(|j| v.at(i, j)).collect()).collect()
        }
        None => vec![vec![0.0; k]; k],
    };
    let number = |ctx: &mut Ctx, name: &str| c.option(name, 1).map(|t| ctx.evaluate(t).and_then(|v| v.num())).transpose();
    let (obs, dof) = (number(ctx, "obs")?, number(ctx, "dof")?);
    let sample = match c.option("esample", 1) {
        Some(var) => {
            let i = ctx.s.data.index_of(var)?;
            let x = ctx.s.data.vars[i].numbers()?.to_vec();
            ctx.s.data.vars.remove(i);
            (0..x.len()).filter(|&i| x[i] == 1.0).collect()
        }
        None => Vec::new(),
    };
    let mut est = Estimate::named("", c.option("depname", 3).unwrap_or(""), b.col_names.clone(), b.v.clone(), v, dof);
    let terms: Option<Vec<Term>> = b.col_names.iter().map(|n| term_named(ctx, n)).collect();
    if let Some(terms) = terms {
        est.terms = terms;
        est.link = Link::Identity;
    }
    est.stats.extend(obs.map(|n| ("N".to_string(), n)));
    // posting takes the matrices away, as in Stata
    for name in &words {
        ctx.s.matrices.remove(name);
    }
    post(ctx, est, &sample, Vec::new());
    Ok(())
}

/// `ereturn display`: the table of the posted coefficients.
pub fn ereturn_display(ctx: &mut Ctx, text: &str) -> Result<(), String> {
    let c = script::command("ereturn display", text.strip_prefix(',').map_or(text.to_string(), |t| format!(", {t}")).as_str())?;
    c.allow(&[("level", 3), ("eform", 5)])?;
    let est = current(ctx)?;
    let level = level_of(&c)?;
    let ratio = c.option("eform", 5).map(|t| if t.is_empty() { "exp(b)".to_string() } else { script::unquote(t) });
    let table = coefficient_table(ctx, &est, level, ratio.as_deref());
    ctx.table = Some(table);
    Ok(())
}

/// Prints a model with its header lines and makes it the current one.
pub fn show_and_post(
    ctx: &mut Ctx,
    est: Estimate,
    rows: &[usize],
    title: &str,
    lines: &[(String, String)],
    c: &Command,
    ratio: Option<&str>,
) -> Result<(), String> {
    check_finite(&est.v)?;
    let level = level_of(c)?;
    summary_lines(ctx, title, lines);
    let table = coefficient_table(ctx, &est, level, ratio);
    post(ctx, est, rows, table);
    Ok(())
}

// ---- tables for papers --------------------------------------------------------------------------

/// `outreg2 [names] using file [, replace append ...]`: the models side by side on a sheet, or in a
/// `.csv`, `.tsv`/`.txt`, `.tex` or `.doc` file.
pub fn outreg2(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    const PLAIN: [&str; 14] = ["replace", "append", "se", "tstat", "pvalue", "label", "word", "excel", "tex", "text", "noaster", "nocons", "nor2", "noobs"];
    const VALUED: [&str; 11] = ["ctitle", "title", "bdec", "sdec", "tdec", "dec", "rdec", "keep", "drop", "addstat", "addtext"];
    if let Some((name, _)) = c.options.iter().find(|(n, a)| if a.is_some() { !VALUED.contains(&n.as_str()) } else { !PLAIN.contains(&n.as_str()) }) {
        return Err(format!("option {name} is not supported by outreg2"));
    }
    let file = c.using.clone().ok_or("outreg2 needs using: outreg2 using Table1, replace")?;
    let option = |name: &str| c.options.iter().find(|o| o.0 == name).map(|o| o.1.as_deref().unwrap_or(""));
    let mut models: Vec<Estimate> = Vec::new();
    for name in script::words(c.body.trim().trim_start_matches('[').trim_end_matches(']')) {
        let found: Vec<Estimate> = ctx.s.stored.iter().filter(|s| s.0 == name || name == "*").map(|s| s.1.clone()).collect();
        if found.is_empty() {
            return Err(format!("estimation result {name} not found"));
        }
        models.extend(found);
    }
    if models.is_empty() {
        models.push(current(ctx)?);
    }
    let digits = |name: &str, otherwise: usize| -> Result<usize, String> {
        let text = option(name).or(if name == "rdec" { None } else { option("dec") });
        text.map_or(Ok(otherwise), |t| t.trim().parse().map_err(|_| format!("{name}() needs a number")))
    };
    let (bdec, sdec, tdec, rdec) = (digits("bdec", 3)?, digits("sdec", 3)?, digits("tdec", 2)?, digits("rdec", 3)?);
    let titles: Vec<String> = option("ctitle").map_or_else(Vec::new, |t| t.split(',').map(script::unquote).collect());
    let mut extra: Vec<(String, String)> = Vec::new();
    for (name, plain) in [("addstat", false), ("addtext", true)] {
        let parts: Vec<String> = option(name).map_or_else(Vec::new, |t| script::split_top(t, ',').iter().map(|p| script::unquote(p)).collect());
        for pair in parts.chunks(2) {
            let [label, value] = pair else { return Err(format!("{name}(name, value, ...)")) };
            let value = if plain { value.clone() } else { fixed(ctx.evaluate(value)?.num()?, rdec) };
            extra.push((label.clone(), value));
        }
    }
    let base = ctx.s.outreg.iter().position(|t| t.0 == file);
    let mut table = match base {
        Some(i) if option("append").is_some() => ctx.s.outreg.remove(i).1,
        other => {
            if other.is_none() && option("append").is_some() {
                ctx.print("(there is no earlier table of this name in this session; a new one is started)");
            }
            if let Some(i) = other {
                ctx.s.outreg.remove(i);
            }
            Vec::new()
        }
    };
    for (k, est) in models.iter().enumerate() {
        let mut column: Vec<(String, String, String)> = Vec::new();
        for (i, t) in est.terms.iter().enumerate() {
            if (t.name == "_cons" && option("nocons").is_some())
                || option("keep").is_some_and(|l| !l.split_whitespace().any(|w| w == t.name))
                || option("drop").is_some_and(|l| l.split_whitespace().any(|w| w == t.name))
            {
                continue;
            }
            let (b, se) = (est.b[i], est.se(i));
            let p = est.p_value(b / se);
            let mark = match p {
                _ if option("noaster").is_some() => "",
                p if p < 0.01 => "***",
                p if p < 0.05 => "**",
                p if p < 0.1 => "*",
                _ => "",
            };
            let under = if option("tstat").is_some() {
                fixed(b / se, tdec)
            } else if option("pvalue").is_some() {
                fixed(p, sdec)
            } else {
                fixed(se, sdec)
            };
            let label = match ctx.s.data.find(&t.name).map(|v| ctx.s.data.vars[v].label.clone()) {
                Some(l) if option("label").is_some() && !l.is_empty() => l,
                _ if t.name == "_cons" => "Constant".into(),
                _ => t.name.clone(),
            };
            column.push((label, format!("{}{mark}", fixed(b, bdec)), format!("({under})")));
        }
        let mut stats = Vec::new();
        if option("noobs").is_none() {
            stats.push(("Observations".to_string(), est.stat("N").map_or(String::new(), |n| fixed(n, 0))));
        }
        if option("nor2").is_none() {
            if let Some(r2) = est.stat("r2").or_else(|| est.stat("r2_p")) {
                stats.push(("R-squared".into(), fixed(r2, rdec)));
            }
        }
        if let Some(g) = est.stat("N_g") {
            stats.push(("Number of groups".into(), fixed(g, 0)));
        }
        stats.extend(extra.iter().cloned());
        let title = titles.get(k).filter(|t| !t.is_empty()).cloned().unwrap_or_else(|| est.depvar.clone());
        table.push(OutregColumn { title, terms: column, stats });
    }
    let rows =
        outreg_rows(&table, option("title").map(script::unquote), note(option("tstat").is_some(), option("pvalue").is_some(), option("noaster").is_some()));
    write_table(ctx, &file, &rows, option("replace").is_some() || option("append").is_some())?;
    ctx.s.outreg.push((file, table));
    ctx.table = Some(rows.iter().map(|r| r.iter().map(|t| if t.is_empty() { Value::Empty } else { Value::text(t.clone()) }).collect()).collect());
    Ok(())
}

fn note(t: bool, p: bool, plain: bool) -> Vec<String> {
    let what = if t {
        "t-statistics in parentheses"
    } else if p {
        "p-values in parentheses"
    } else {
        "Standard errors in parentheses"
    };
    std::iter::once(what.to_string()).chain((!plain).then(|| "*** p<0.01, ** p<0.05, * p<0.1".to_string())).collect()
}

/// One model of a table: (label, coefficient, what stands under it), and the lines below.
#[derive(Clone, Debug)]
pub struct OutregColumn {
    title: String,
    terms: Vec<(String, String, String)>,
    stats: Vec<(String, String)>,
}

fn outreg_rows(table: &[OutregColumn], title: Option<String>, notes: Vec<String>) -> Vec<Vec<String>> {
    let mut names: Vec<&String> = Vec::new();
    let mut lines: Vec<&String> = Vec::new();
    for c in table {
        for t in c.terms.iter().filter(|t| t.0 != "Constant").chain(c.terms.iter().filter(|t| t.0 == "Constant")) {
            if !names.contains(&&t.0) {
                names.push(&t.0);
            }
        }
        for s in &c.stats {
            if !lines.contains(&&s.0) {
                lines.push(&s.0);
            }
        }
    }
    names.sort_by_key(|n| *n == "Constant");
    let width = table.len() + 1;
    let row = |first: &str, f: &dyn Fn(&OutregColumn) -> String| std::iter::once(first.to_string()).chain(table.iter().map(f)).collect::<Vec<_>>();
    let mut out = Vec::new();
    if let Some(t) = title {
        out.push(std::iter::once(t).chain(std::iter::repeat_n(String::new(), width - 1)).collect());
    }
    out.push(std::iter::once(String::new()).chain((1..width).map(|k| format!("({k})"))).collect());
    out.push(row("VARIABLES", &|c| c.title.clone()));
    out.push(vec![String::new(); width]);
    for name in names {
        let of =
            |c: &OutregColumn, second: bool| c.terms.iter().find(|t| &t.0 == name).map_or(String::new(), |t| if second { t.2.clone() } else { t.1.clone() });
        out.push(row(name, &|c| of(c, false)));
        out.push(row("", &|c| of(c, true)));
    }
    out.push(vec![String::new(); width]);
    for line in lines {
        out.push(row(line, &|c| c.stats.iter().find(|s| &s.0 == line).map_or(String::new(), |s| s.1.clone())));
    }
    for n in notes {
        out.push(std::iter::once(n).chain(std::iter::repeat_n(String::new(), width - 1)).collect());
    }
    out
}

/// Writes rows of text to a sheet, or to a file by its extension.
fn write_table(ctx: &mut Ctx, name: &str, rows: &[Vec<String>], replace: bool) -> Result<(), String> {
    let lower = name.to_ascii_lowercase();
    let kind = lower.rsplit_once('.').map_or("", |x| x.1);
    let text = match kind {
        "csv" | "tsv" | "txt" | "xls" | "out" => {
            let separator = if kind == "csv" { "," } else { "\t" };
            let field = |t: &String| if kind == "csv" { aegis_io::csv::escape_field(t, true) } else { t.clone() };
            rows.iter().map(|r| r.iter().map(field).collect::<Vec<_>>().join(separator) + "\n").collect::<String>()
        }
        "tex" => {
            let clean = |t: &String| t.replace('_', "\\_").replace('%', "\\%").replace('&', "\\&").replace('<', "$<$");
            let body: String = rows.iter().map(|r| r.iter().map(clean).collect::<Vec<_>>().join(" & ") + " \\\\\n").collect();
            format!("\\begin{{tabular}}{{l{}}} \\hline\n{body}\\hline\n\\end{{tabular}}\n", "c".repeat(rows.first().map_or(1, Vec::len) - 1))
        }
        "doc" | "html" | "htm" => {
            let clean = |t: &String| t.replace('&', "&amp;").replace('<', "&lt;");
            let body: String = rows.iter().map(|r| format!("<tr>{}</tr>\n", r.iter().map(|t| format!("<td>{}</td>", clean(t))).collect::<String>())).collect();
            format!("<html><head><meta charset=\"utf-8\"></head><body><table>\n{body}</table></body></html>\n")
        }
        "docx" | "xlsx" | "rtf" => return Err(format!("outreg2 does not write .{kind}; use a sheet name, .csv, .tex, .doc or .txt")),
        _ => {
            let table: Vec<Vec<Value>> =
                rows.iter().map(|r| r.iter().map(|t| if t.is_empty() { Value::Empty } else { Value::text(t.clone()) }).collect()).collect();
            return crate::data_cmds::write_table_sheet(ctx, name, &table, replace);
        }
    };
    crate::data_cmds::write_file(ctx, name, text.as_bytes(), replace)
}
