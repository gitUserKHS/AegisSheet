//! Further linear models and tests of coefficients: `anova`, `cnsreg` with `constraint`,
//! `reghdfe`, `testparm` and `nlcom`.

use super::limited::{stat_list, vce_name};
use super::*;

// ---- analysis of variance -----------------------------------------------------------------------

/// One line of the table: the variables of the term, and whether each is continuous.
struct AnovaTerm {
    name: String,
    parts: Vec<(usize, bool)>,
}

/// `a b a#b c.x`, with `a##b` for all of `a b a#b`.
fn anova_terms(ctx: &Ctx, words: &[String]) -> Result<Vec<AnovaTerm>, String> {
    let mut out: Vec<AnovaTerm> = Vec::new();
    for word in words {
        if word.contains(['|', '/']) {
            return Err("nested terms and error terms are not supported by anova".into());
        }
        let full = word.contains("##");
        let mut parts = Vec::new();
        for piece in word.replace("##", "#").split('#') {
            let (continuous, name) = match piece.split_once('.') {
                Some(("c", name)) => (true, name),
                Some(("i", name)) => (false, name),
                Some(_) => return Err(format!("unknown operator in {piece}")),
                None => (false, piece),
            };
            for v in ctx.varlist(name)? {
                ctx.s.data.vars[v].numbers().map_err(|e| format!("{e} (use encode to make it numeric)"))?;
                parts.push((v, continuous));
            }
            if parts.len() > 6 {
                return Err("too many variables in one term".into());
            }
        }
        // every subset with ##, in the order a, b, a#b, c, a#c ...
        let whole = (1usize << parts.len()) - 1;
        for mask in if full { 1..=whole } else { whole..=whole } {
            let chosen: Vec<(usize, bool)> = (0..parts.len()).filter(|i| mask >> i & 1 == 1).map(|i| parts[i]).collect();
            if out.iter().any(|t| t.parts == chosen) {
                continue;
            }
            let many = chosen.len() > 1;
            let name = |p: &(usize, bool)| format!("{}{}", if p.1 && many { "c." } else { "" }, ctx.s.data.vars[p.0].name);
            out.push(AnovaTerm { name: chosen.iter().map(name).collect::<Vec<_>>().join("#"), parts: chosen });
        }
    }
    Ok(out)
}

/// `anova y a b a#b c.x [, sequential noconstant]`
pub fn anova(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("sequential", 3), ("partial", 3), ("noconstant", 4), ("level", 3)])?;
    let (depvar, words) = split_words(&c.body)?;
    if words.is_empty() {
        return Err("anova needs terms: anova y group".into());
    }
    let terms = anova_terms(ctx, &words)?;
    let sequential = c.has("sequential", 3);
    let constant = !c.has("noconstant", 4);
    // the same model in the notation of regress, which predictions and tests go by
    let notation: Vec<String> = terms
        .iter()
        .map(|t| t.parts.iter().map(|p| format!("{}.{}", if p.1 { "c" } else { "i" }, ctx.s.data.vars[p.0].name)).collect::<Vec<_>>().join("#"))
        .collect();
    let d = design(ctx, c, &depvar, &notation, constant, &[])?;
    let n = d.rows.len();
    let tss = total_squares(&d.y, constant);
    // deviation coding: with it, leaving out a term tests the term adjusted for all the others
    let mut blocks: Vec<Vec<Vec<f64>>> = Vec::new();
    for t in &terms {
        let mut columns = vec![vec![1.0; n]];
        for &(v, continuous) in &t.parts {
            let x: Vec<f64> = {
                let all = ctx.s.data.vars[v].numbers()?;
                d.rows.iter().map(|&i| all[i]).collect()
            };
            let factors: Vec<Vec<f64>> = if continuous {
                vec![x]
            } else {
                let mut levels = x.clone();
                levels.sort_by(f64::total_cmp);
                levels.dedup();
                let last = levels.pop().unwrap_or(0.0);
                // without the terms it is made of, an interaction has all its cells
                let rest: Vec<(usize, bool)> = t.parts.iter().copied().filter(|p| p.0 != v).collect();
                let whole = !rest.is_empty() && !terms.iter().any(|o| o.parts.len() == rest.len() && o.parts.iter().all(|p| rest.contains(p)));
                if whole {
                    levels.push(last);
                    levels.iter().map(|l| x.iter().map(|v| f64::from(u8::from(v == l))).collect()).collect()
                } else {
                    levels
                        .iter()
                        .map(|l| {
                            x.iter()
                                .map(|v| {
                                    if v == l {
                                        1.0
                                    } else if *v == last {
                                        -1.0
                                    } else {
                                        0.0
                                    }
                                })
                                .collect()
                        })
                        .collect()
                }
            };
            if columns.len().saturating_mul(factors.len()) > MAX_TERMS || columns.len().saturating_mul(factors.len()).saturating_mul(n) > MAX_CELLS {
                return Err("the model is too large".into());
            }
            columns = columns.iter().flat_map(|a| factors.iter().map(move |b| a.iter().zip(b).map(|(a, b)| a * b).collect())).collect();
        }
        blocks.push(columns);
    }
    let one = vec![1.0; n];
    // residual sum of squares and rank with only some of the terms
    let fit = |use_term: &dyn Fn(usize) -> bool| -> (f64, usize) {
        let mut columns: Vec<&[f64]> = Vec::new();
        if constant {
            columns.push(&one);
        }
        for (_, b) in blocks.iter().enumerate().filter(|(i, _)| use_term(*i)) {
            columns.extend(b.iter().map(Vec::as_slice));
        }
        let q = qr(&columns);
        let mut e = d.y.clone();
        for column in &q.q {
            let s = dot(column, &e);
            e.iter_mut().zip(column).for_each(|(a, b)| *a -= s * b);
        }
        (dot(&e, &e), q.keep.len())
    };
    let (rss, rank) = fit(&|_| true);
    if n <= rank {
        return Err("insufficient observations".into());
    }
    let df_r = (n - rank) as f64;
    let mse = rss / df_r;
    let base = usize::from(constant);
    let df_m = rank - base;
    let mss = tss - rss;
    let f = mss / df_m.max(1) as f64 / mse;
    let r2 = mss / tss;
    let r2_a = 1.0 - (1.0 - r2) * (n - base) as f64 / df_r;
    let mut lines: Vec<(String, f64, usize)> = Vec::new();
    for (i, t) in terms.iter().enumerate() {
        let (with, without) = if sequential { (fit(&|j| j <= i), fit(&|j| j < i)) } else { ((rss, rank), fit(&|j| j != i)) };
        lines.push((t.name.clone(), (without.0 - with.0).max(0.0), with.1 - without.1));
    }
    let shown = |name: &str, ss: f64, df: f64| -> Vec<String> {
        let f = ss / df / mse;
        vec![name.to_string(), num(ss), num(df), num(ss / df), fixed(f, 2), fixed(f_tail(f, df, df_r), 4)]
    };
    let mut body = vec![shown("Model", mss, df_m as f64), Vec::new()];
    body.extend(lines.iter().map(|(name, ss, df)| if *df == 0 { vec![name.clone(), "0".into(), "0".into()] } else { shown(name, *ss, *df as f64) }));
    body.push(Vec::new());
    body.push(vec!["Residual".into(), num(rss), num(df_r), num(mse)]);
    body.push(Vec::new());
    let df_t = (n - base) as f64;
    body.push(vec!["Total".into(), num(tss), num(df_t), num(tss / df_t)]);
    ctx.print(&format!(
        "\nNumber of obs = {n}    R-squared     = {}\nRoot MSE      = {}    Adj R-squared = {}\n",
        fixed(r2, 4),
        num(mse.sqrt()),
        fixed(r2_a, 4)
    ));
    let kind = if sequential { "Seq. SS" } else { "Partial SS" };
    ctx.print(&render(&["Source", kind, "df", "MS", "F", "Prob > F"].map(String::from), &body));
    let mut table = vec![["source", "ss", "df", "ms", "F", "p"].map(Value::text).to_vec()];
    for (name, ss, df) in std::iter::once(("Model".to_string(), mss, df_m)).chain(lines.iter().cloned()) {
        let f = ss / df as f64 / mse;
        table.push(std::iter::once(Value::text(name)).chain([ss, df as f64, ss / df as f64, f, f_tail(f, df as f64, df_r)].map(number_value)).collect());
    }
    for (name, ss, df) in [("Residual", rss, df_r), ("Total", tss, df_t)] {
        table.push(std::iter::once(Value::text(name)).chain([ss, df, ss / df].map(number_value)).collect());
    }
    // the coefficients of the same model
    let q = qr(&d.x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let xtx = q.xtx_inverse();
    let ll = -(n as f64) / 2.0 * ((2.0 * std::f64::consts::PI).ln() + (rss / n as f64).ln() + 1.0);
    let mut stats = stat_list(&[
        ("N", n as f64),
        ("df_m", df_m as f64),
        ("mss", mss),
        ("rss", rss),
        ("F", f),
        ("r2", r2),
        ("r2_a", r2_a),
        ("rmse", mse.sqrt()),
        ("ll", ll),
        ("rank", rank as f64),
    ]);
    for (i, (_, ss, df)) in lines.iter().enumerate() {
        stats.extend([(format!("ss_{}", i + 1), *ss), (format!("df_{}", i + 1), *df as f64), (format!("F_{}", i + 1), ss / *df as f64 / mse)]);
    }
    let est = Estimate {
        terms: d.terms,
        link: Link::Identity,
        stats,
        xtx_inv: Some(xtx.clone()),
        ..Estimate::named("anova", &depvar, Vec::new(), q.coefficients(&d.y), scaled(xtx, mse), Some(df_r))
    };
    post(ctx, est, &d.rows, table);
    for (i, t) in terms.iter().enumerate() {
        ctx.s.e.insert(format!("term_{}", i + 1), Val::Str(t.name.clone()));
    }
    Ok(())
}

// ---- constraints --------------------------------------------------------------------------------

/// `constraint [define] # exp = exp`, `constraint list`, `constraint drop # | _all`
pub fn constraint(ctx: &mut Ctx, text: &str) -> Result<(), String> {
    let mut words = text.split_whitespace();
    let first = words.next().unwrap_or("");
    let rest = text.trim_start().strip_prefix(first).unwrap_or("").trim();
    let define = |ctx: &mut Ctx, text: &str| -> Result<(), String> {
        let (number, equation) = text.split_once(char::is_whitespace).ok_or("constraint # expression = expression")?;
        let k: u32 = number.parse().map_err(|_| format!("{number} is not the number of a constraint"))?;
        if equation.trim().is_empty() {
            return Err("constraint # expression = expression".into());
        }
        ctx.s.constraints.insert(k, equation.trim().to_string());
        Ok(())
    };
    if script::matches_abbrev(first, "define", 3) {
        define(ctx, rest)
    } else if first.is_empty() || first == "dir" || script::matches_abbrev(first, "list", 1) {
        let text: Vec<String> = ctx.s.constraints.iter().map(|(k, v)| format!("{k:>6}:  {v}")).collect();
        ctx.print(&text.join("\n"));
        Ok(())
    } else if first == "drop" {
        if rest == "_all" {
            ctx.s.constraints.clear();
        } else {
            for k in numlist(rest)? {
                ctx.s.constraints.remove(&(k as u32));
            }
        }
        Ok(())
    } else {
        define(ctx, text.trim())
    }
}

/// `cnsreg y x, constraints(numlist)`: least squares under linear constraints.
pub fn cnsreg(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("constraints", 1), ("robust", 1), ("vce", 3), ("cluster", 2), ("noconstant", 4), ("level", 3)])?;
    let list = c.option("constraints", 1).filter(|l| !l.is_empty()).ok_or("cnsreg needs constraints(numlist); define them first: constraint 1 x1 = x2")?;
    let mut wanted = Vec::new();
    for k in numlist(list)? {
        wanted.push(ctx.s.constraints.get(&(k as u32)).cloned().ok_or_else(|| format!("constraint {k} not defined"))?);
    }
    let vce = vce_option(ctx, c)?;
    let (depvar, words) = split_words(&c.body)?;
    let extra = limited::extra_variables(ctx, c, &vce)?;
    let d = design(ctx, c, &depvar, &words, !c.has("noconstant", 4), &extra)?;
    let (n, k) = (d.rows.len(), d.x.len());
    if k == 0 {
        return Err("no regressors".into());
    }
    let names = Estimate { terms: d.terms.clone(), ..Estimate::named("cnsreg", &depvar, Vec::new(), vec![0.0; k], vec![vec![0.0; k]; k], None) };
    let mut rules: Vec<(Vec<f64>, f64)> = Vec::new();
    for text in &wanted {
        let sides: Vec<&str> = text.split('=').map(str::trim).filter(|s| !s.is_empty()).collect();
        let (a, ka) = linear_form(&names, sides.first().ok_or("an empty constraint")?)?;
        if sides.len() == 1 {
            rules.push((a.clone(), -ka));
        }
        for other in &sides[1..] {
            let (b, kb) = linear_form(&names, other)?;
            rules.push((a.iter().zip(&b).map(|(x, y)| x - y).collect(), kb - ka));
        }
    }
    let keep = qr(&rules.iter().map(|r| r.0.as_slice()).collect::<Vec<_>>()).keep;
    let used: Vec<&(Vec<f64>, f64)> = keep.iter().map(|&i| &rules[i]).collect();
    let free = k - used.len();
    if n <= free {
        return Err("insufficient observations".into());
    }
    let q = qr(&d.x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let (ols, xtx) = (q.coefficients(&d.y), q.xtx_inverse());
    // b = b_ols - A R' (R A R')^-1 (R b_ols - r), and the bread shrinks by the same projection
    let ar: Vec<Vec<f64>> = used.iter().map(|r| xtx.iter().map(|row| dot(row, &r.0)).collect()).collect();
    let middle: Vec<Vec<f64>> = used.iter().map(|r| ar.iter().map(|a| dot(a, &r.0)).collect()).collect();
    let singular = |_| "the constraints contradict each other or the data".to_string();
    let inverse = Matrix::from_rows(&middle).and_then(|m| m.inverse()).map_err(singular)?;
    let m = used.len();
    let gap: Vec<f64> = used.iter().map(|r| dot(&r.0, &ols) - r.1).collect();
    let b: Vec<f64> = (0..k).map(|j| ols[j] - (0..m).map(|s| ar[s][j] * (0..m).map(|t| inverse[(s, t)] * gap[t]).sum::<f64>()).sum::<f64>()).collect();
    if rules.iter().any(|r| (dot(&r.0, &b) - r.1).abs() > 1e-7 * (1.0 + r.1.abs())) {
        return Err("the constraints contradict each other".into());
    }
    let bread: Vec<Vec<f64>> = (0..k)
        .map(|a| (0..k).map(|j| xtx[a][j] - (0..m).map(|s| ar[s][a] * (0..m).map(|t| inverse[(s, t)] * ar[t][j]).sum::<f64>()).sum::<f64>()).collect())
        .collect();
    let resid: Vec<f64> = d.y.iter().zip(fitted(&d.x, &b, n)).map(|(y, h)| y - h).collect();
    let rss = dot(&resid, &resid);
    let (mut df_r, mut clusters) = ((n - free) as f64, None);
    let v = match vce {
        Vce::Classical => scaled(bread, rss / df_r),
        Vce::Cluster(var) => {
            let (ids, g) = cluster_ids(&ctx.s.data, var, &d.rows);
            if g < 2 {
                return Err("at least two clusters are needed".into());
            }
            let factor = g as f64 / (g - 1) as f64 * (n - 1) as f64 / df_r;
            (df_r, clusters) = ((g - 1) as f64, Some(g));
            scaled(sandwich(&bread, &d.x, &resid, Some((&ids, g))), factor)
        }
        _ => scaled(sandwich(&bread, &d.x, &resid, None), n as f64 / df_r),
    };
    let rmse = (rss / (n - free) as f64).sqrt();
    // the slopes that the constraints leave free are tested together
    let slopes: Vec<usize> = (0..k - usize::from(d.constant)).collect();
    let mut independent: Vec<usize> = Vec::new();
    for &j in &slopes {
        let mut next = independent.clone();
        next.push(j);
        let size = |a: usize| v[a][a].max(1e-300).sqrt();
        let block: Vec<Vec<f64>> = next.iter().map(|&a| next.iter().map(|&b| v[a][b] / (size(a) * size(b))).collect()).collect();
        let refs: Vec<&[f64]> = block.iter().map(Vec::as_slice).collect();
        if v[j][j] > 1e-14 * b[j] * b[j] && qr(&refs).keep.len() == next.len() {
            independent = next;
        }
    }
    let df_m = independent.len();
    let f = quadratic(&v, &b, &independent).map_or(f64::NAN, |w| w / df_m.max(1) as f64);
    let ll = -(n as f64) / 2.0 * ((2.0 * std::f64::consts::PI).ln() + (rss / n as f64).ln() + 1.0);
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        (format!("F({df_m}, {df_r:.0})"), fixed(f, 2)),
        ("Prob > F".into(), fixed(f_tail(f, df_m as f64, df_r), 4)),
        ("Root MSE".into(), num(rmse)),
    ];
    lines.extend(clusters.map(|g| ("Number of clusters".to_string(), g.to_string())));
    lines.extend(wanted.iter().enumerate().map(|(i, t)| (format!(" ( {})  {t}", i + 1), String::new())));
    let mut stats = stat_list(&[("N", n as f64), ("df_m", df_m as f64), ("F", f), ("rmse", rmse), ("rss", rss), ("ll", ll), ("rank", free as f64)]);
    stats.extend(clusters.map(|g| ("N_clust".to_string(), g as f64)));
    note_omitted(ctx, &d.omitted);
    let est = Estimate { terms: d.terms, link: Link::Identity, stats, vce: vce_name(&vce), ..Estimate::named("cnsreg", &depvar, Vec::new(), b, v, Some(df_r)) };
    show_and_post(ctx, est, &d.rows, "Constrained linear regression", &lines, c, None)
}

// ---- many fixed effects -------------------------------------------------------------------------

/// Group numbers of one absorbed variable (or combination `a#b`) and the group sizes.
struct Absorb {
    name: String,
    ids: Vec<usize>,
    sizes: Vec<f64>,
}

fn absorbed_sets(ctx: &Ctx, vars: &[(String, Vec<usize>)], rows: &[usize]) -> Vec<Absorb> {
    vars.iter()
        .map(|(name, v)| {
            let mut map = HashMap::new();
            let mut sizes = Vec::new();
            let ids = rows
                .iter()
                .map(|&i| {
                    let next = map.len();
                    let id = *map.entry(key_of(&ctx.s.data, v, i)).or_insert(next);
                    if id == sizes.len() {
                        sizes.push(0.0);
                    }
                    sizes[id] += 1.0;
                    id
                })
                .collect();
            Absorb { name: name.clone(), ids, sizes }
        })
        .collect()
}

/// Takes the means of one set of groups out of `v`.
fn sweep(v: &mut [f64], set: &Absorb, sums: &mut Vec<f64>) {
    sums.clear();
    sums.resize(set.sizes.len(), 0.0);
    v.iter().zip(&set.ids).for_each(|(x, &g)| sums[g] += x);
    sums.iter_mut().zip(&set.sizes).for_each(|(s, n)| *s /= n);
    v.iter_mut().zip(&set.ids).for_each(|(x, &g)| *x -= sums[g]);
}

/// Removes every set of effects, with conjugate gradients over symmetric sweeps.
fn absorb(ctx: &mut Ctx, v: &mut [f64], sets: &[Absorb]) -> Result<(), String> {
    let mut sums = Vec::new();
    if let [one] = sets {
        sweep(v, one, &mut sums);
        sweep(v, one, &mut sums);
        return Ok(());
    }
    // the part of x the sweeps take away
    let mut taken = |x: &[f64]| -> Vec<f64> {
        let mut out = x.to_vec();
        sets.iter().chain(sets.iter().rev().skip(1)).for_each(|s| sweep(&mut out, s, &mut sums));
        out.iter_mut().zip(x).for_each(|(o, x)| *o = x - *o);
        out
    };
    let size = dot(v, v);
    let mut r: Vec<f64> = taken(v);
    let mut u = r.clone();
    let mut ssr = dot(&r, &r);
    for _ in 0..20_000 {
        if !(ssr > 1e-26 * size) {
            return Ok(());
        }
        ctx.step()?;
        let w = taken(&u);
        let alpha = ssr / dot(&u, &w);
        v.iter_mut().zip(&u).for_each(|(v, u)| *v -= alpha * u);
        r.iter_mut().zip(&w).for_each(|(r, w)| *r -= alpha * w);
        let next = dot(&r, &r);
        let beta = next / ssr;
        ssr = next;
        u.iter_mut().zip(&r).for_each(|(u, r)| *u = r + beta * *u);
    }
    Err("the fixed effects could not be absorbed (convergence not achieved)".into())
}

/// Sets of groups that observations link together: one effect in each is redundant.
fn mobility_groups(a: &Absorb, b: &Absorb) -> usize {
    let split = a.sizes.len();
    let mut parent: Vec<usize> = (0..split + b.sizes.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut count = parent.len();
    for (&x, &y) in a.ids.iter().zip(&b.ids) {
        let (p, q) = (root(&mut parent, x), root(&mut parent, split + y));
        if p != q {
            parent[p] = q;
            count -= 1;
        }
    }
    count
}

/// `reghdfe y x, absorb(a b c) [vce(robust | cluster v)]`: least squares with several sets of
/// fixed effects. Groups of one observation say nothing about the slopes and are left out.
pub fn reghdfe(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("absorb", 1), ("robust", 1), ("vce", 3), ("cluster", 2), ("level", 3), ("keepsingletons", 5), ("noconstant", 4), ("nolog", 5)])?;
    let mut vars: Vec<(String, Vec<usize>)> = Vec::new();
    for word in c.option("absorb", 1).filter(|a| !a.is_empty()).ok_or("reghdfe needs absorb(variables)")?.split_whitespace() {
        if word.contains("c.") || word.contains('=') {
            return Err(format!("absorb({word}): only sets of groups can be absorbed"));
        }
        let mut list = Vec::new();
        for piece in word.replace("##", "#").split('#') {
            list.extend(ctx.varlist(piece.strip_prefix("i.").unwrap_or(piece))?);
        }
        if word.contains('#') {
            vars.push((word.to_string(), list));
        } else {
            vars.extend(list.into_iter().map(|v| (ctx.s.data.vars[v].name.clone(), vec![v])));
        }
    }
    let vce = vce_option(ctx, c)?;
    let (depvar, words) = split_words(&c.body)?;
    let mut extra: Vec<usize> = vars.iter().flat_map(|v| v.1.iter().copied()).collect();
    if let Vce::Cluster(v) = vce {
        extra.push(v);
    }
    let mut d = design(ctx, c, &depvar, &words, true, &extra)?;
    let mut sets = absorbed_sets(ctx, &vars, &d.rows);
    let mut singletons = 0;
    while !c.has("keepsingletons", 5) {
        let keep: Vec<bool> = (0..d.rows.len()).map(|i| sets.iter().all(|s| s.sizes[s.ids[i]] > 1.0)).collect();
        let lost = keep.iter().filter(|k| !**k).count();
        if lost == 0 {
            break;
        }
        singletons += lost;
        let chosen = |v: &[f64]| -> Vec<f64> { v.iter().zip(&keep).filter(|x| *x.1).map(|x| *x.0).collect() };
        d.y = chosen(&d.y);
        d.x = d.x.iter().map(|x| chosen(x)).collect();
        d.rows = d.rows.iter().zip(&keep).filter(|x| *x.1).map(|x| *x.0).collect();
        sets = absorbed_sets(ctx, &vars, &d.rows);
    }
    let n = d.rows.len();
    if n == 0 {
        return Err("no observations left without the groups of one".into());
    }
    d.x.pop();
    d.terms.pop();
    let mut y = d.y.clone();
    absorb(ctx, &mut y, &sets)?;
    let mut x = d.x.clone();
    for column in &mut x {
        absorb(ctx, column, &sets)?;
    }
    // what the effects explain entirely has no slope of its own
    let spread: Vec<usize> = (0..x.len()).filter(|&j| dot(&x[j], &x[j]) > 1e-16 * total_squares(&d.x[j], true).max(1e-300)).collect();
    let used: Vec<usize> = qr(&spread.iter().map(|&j| x[j].as_slice()).collect::<Vec<_>>()).keep.into_iter().map(|i| spread[i]).collect();
    let mut omitted = d.omitted.clone();
    omitted.extend((0..x.len()).filter(|j| !used.contains(j)).map(|j| d.terms[j].name.clone()));
    let k = used.len();
    if k == 0 {
        return Err("no regressors are left beside the fixed effects".into());
    }
    // with the means added back, a constant fits in and the effects average to zero
    let constant = !c.has("noconstant", 4);
    let mut xs: Vec<Vec<f64>> = used
        .iter()
        .map(|&j| {
            let m = if constant { mean(&d.x[j]) } else { 0.0 };
            x[j].iter().map(|v| v + m).collect()
        })
        .collect();
    let mut terms: Vec<Term> = used.iter().map(|&j| d.terms[j].clone()).collect();
    let within_tss = dot(&y, &y);
    if constant {
        xs.push(vec![1.0; n]);
        terms.push(constant_term());
        let m = mean(&d.y);
        y.iter_mut().for_each(|v| *v += m);
    }
    // effects that repeat others: one per linked set of groups with an earlier absorbed variable
    let mut redundant = Vec::new();
    let mut nested = Vec::new();
    for (i, s) in sets.iter().enumerate() {
        let within = match vce {
            Vce::Cluster(v) => {
                let (ids, _) = cluster_ids(&ctx.s.data, v, &d.rows);
                let mut of = vec![usize::MAX; s.sizes.len()];
                s.ids.iter().zip(&ids).all(|(&g, &c)| {
                    let first = of[g] == usize::MAX;
                    if first {
                        of[g] = c;
                    }
                    of[g] == c
                })
            }
            _ => false,
        };
        nested.push(within);
        redundant.push(if within { s.sizes.len() } else { sets[..i].iter().map(|o| mobility_groups(o, s)).max().unwrap_or(0).min(s.sizes.len()) });
    }
    let df_a: usize = sets.iter().zip(&redundant).map(|(s, r)| s.sizes.len() - r).sum();
    let any_nested = usize::from(nested.contains(&true));
    // all effects count for the fit, nested in the clusters or not
    let mut all_effects = 0;
    for (i, s) in sets.iter().enumerate() {
        all_effects += s.sizes.len() - sets[..i].iter().map(|o| mobility_groups(o, s)).max().unwrap_or(0).min(s.sizes.len());
    }
    if n <= k + all_effects {
        return Err("insufficient observations".into());
    }
    let q = qr(&xs.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let b = q.coefficients(&y);
    let resid: Vec<f64> = y.iter().zip(fitted(&xs, &b, n)).map(|(y, h)| y - h).collect();
    let rss = dot(&resid, &resid);
    let bread = q.xtx_inverse();
    let full_df = (n - k - all_effects) as f64;
    let mut df_r = full_df;
    let mut clusters = None;
    let v = match vce {
        Vce::Classical => scaled(bread, rss / df_r),
        Vce::Cluster(var) => {
            let (ids, g) = cluster_ids(&ctx.s.data, var, &d.rows);
            if g < 2 {
                return Err("at least two clusters are needed".into());
            }
            clusters = Some(g);
            df_r = df_r.min((g - 1) as f64);
            let factor = g as f64 / (g - 1) as f64 * (n - 1) as f64 / (n - k - df_a - any_nested) as f64;
            scaled(sandwich(&bread, &xs, &resid, Some((&ids, g))), factor)
        }
        _ => scaled(sandwich(&bread, &xs, &resid, None), n as f64 / df_r),
    };
    let slopes: Vec<usize> = (0..k).collect();
    let f = quadratic(&v, &b, &slopes).map_or(f64::NAN, |w| w / k as f64);
    let tss = total_squares(&d.y, true);
    let r2 = 1.0 - rss / tss;
    let r2_a = 1.0 - (1.0 - r2) * (n - 1) as f64 / full_df;
    let within = 1.0 - rss / within_tss;
    let rmse = (rss / full_df).sqrt();
    if singletons > 0 {
        ctx.print(&format!("(dropped {singletons} singleton observations)"));
    }
    note_omitted(ctx, &omitted);
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        (format!("F({k}, {df_r:.0})"), fixed(f, 2)),
        ("Prob > F".into(), fixed(f_tail(f, k as f64, df_r), 4)),
        ("R-squared".into(), fixed(r2, 4)),
        ("Adj R-squared".into(), fixed(r2_a, 4)),
        ("Within R-sq.".into(), fixed(within, 4)),
        ("Root MSE".into(), num(rmse)),
    ];
    lines.extend(clusters.map(|g| ("Number of clusters".to_string(), g.to_string())));
    let mut stats = stat_list(&[
        ("N", n as f64),
        ("df_m", k as f64),
        ("df_a", df_a as f64),
        ("F", f),
        ("r2", r2),
        ("r2_a", r2_a),
        ("r2_within", within),
        ("rmse", rmse),
        ("rss", rss),
        ("tss", tss),
        ("num_singletons", singletons as f64),
        ("rank", b.len() as f64),
    ]);
    stats.extend(clusters.map(|g| ("N_clust".to_string(), g as f64)));
    // predictions would lack the effects, so none are offered
    let est = Estimate { terms, stats, vce: vce_name(&vce), ..Estimate::named("reghdfe", &depvar, Vec::new(), b, v, Some(df_r)) };
    show_and_post(ctx, est, &d.rows, "HDFE Linear regression", &lines, c, None)?;
    let body: Vec<Vec<String>> = sets
        .iter()
        .zip(&redundant)
        .zip(&nested)
        .map(|((s, r), nested)| {
            vec![s.name.clone(), s.sizes.len().to_string(), r.to_string(), format!("{}{}", s.sizes.len() - r, if *nested { " *" } else { "" })]
        })
        .collect();
    ctx.print("\nAbsorbed degrees of freedom:");
    ctx.print(&render(&["Absorbed FE", "Categories", "Redundant", "Num. Coefs"].map(String::from), &body));
    if any_nested == 1 {
        ctx.print("* = nested within the clusters, so its effects cost no degrees of freedom");
    }
    Ok(())
}

// ---- tests of coefficients ----------------------------------------------------------------------

/// `testparm varlist [, equal]`: the coefficients of these variables are zero (or equal).
pub fn testparm(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("equal", 1)])?;
    let est = current(ctx)?;
    let mut found: Vec<usize> = Vec::new();
    for word in script::words(&c.body) {
        let (prefix, list) = match word.rfind('.') {
            Some(i) if !word.contains('#') => word.split_at(i + 1),
            _ => ("", word.as_str()),
        };
        let names: Vec<String> = if list.contains(['*', '?', '-']) && !word.contains('#') {
            ctx.varlist(list)?.into_iter().map(|v| format!("{prefix}{}", ctx.s.data.vars[v].name)).collect()
        } else {
            vec![word.clone()]
        };
        for name in names {
            for i in est.matching(&name) {
                if !found.contains(&i) {
                    found.push(i);
                }
            }
        }
    }
    if found.is_empty() {
        return Err("no such variables; the specified varlist does not identify any testable coefficients".into());
    }
    let unit = |i: usize| (0..est.b.len()).map(|j| f64::from(u8::from(i == j))).collect::<Vec<f64>>();
    let constraints = if c.has("equal", 1) {
        if found.len() < 2 {
            return Err("equal needs at least two coefficients".into());
        }
        found[1..]
            .iter()
            .map(|&i| {
                (unit(i).iter().zip(unit(found[0])).map(|(a, b)| a - b).collect(), 0.0, format!("- {} + {} = 0", est.terms[found[0]].name, est.terms[i].name))
            })
            .collect()
    } else {
        found.iter().map(|&i| (unit(i), 0.0, format!("{} = 0", est.terms[i].name))).collect()
    };
    test_constraints(ctx, &est, constraints)
}

/// The expression inside one pair of parentheses that spans the whole text.
fn wrapped(text: &str) -> Option<&str> {
    let inner = text.strip_prefix('(')?.strip_suffix(')')?;
    let mut depth = 0;
    for ch in inner.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
    }
    Some(inner)
}

/// `nlcom [name:] exp` or `nlcom (name: exp) (name: exp) [, post df(#)]`: functions of the
/// coefficients with standard errors by the delta method.
pub fn nlcom(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("post", 4), ("level", 3), ("df", 2)])?;
    let est = current(ctx)?;
    let body = c.body.trim().to_string();
    if body.is_empty() {
        return Err("nlcom needs an expression: nlcom _b[x1]/_b[x2]".into());
    }
    let words = script::words(&body);
    let pieces: Vec<String> = match words.iter().map(|w| wrapped(w).map(String::from)).collect::<Option<Vec<_>>>() {
        Some(p) => p,
        None => vec![body],
    };
    let mut expressions: Vec<(String, String)> = Vec::new();
    for (i, piece) in pieces.iter().enumerate() {
        let named = piece.split_once(':').filter(|(name, _)| crate::dataset::valid_name(name.trim()).is_ok());
        expressions.push(match named {
            Some((name, e)) => (name.trim().to_string(), e.trim().to_string()),
            None => (format!("_nl_{}", i + 1), piece.trim().to_string()),
        });
    }
    let k = est.b.len();
    let texts: Vec<String> = expressions.iter().map(|e| e.1.clone()).collect();
    let mut at = |b: &[f64]| -> Result<Vec<f64>, String> {
        if let Some(e) = &mut ctx.s.estimate {
            e.b.copy_from_slice(b);
        }
        let values: Result<Vec<f64>, String> = texts.iter().map(|t| ctx.evaluate(t)?.num()).collect();
        if let Some(e) = &mut ctx.s.estimate {
            e.b.copy_from_slice(&est.b);
        }
        values
    };
    let center = at(&est.b)?;
    if center.iter().any(|v| v.is_nan()) {
        return Err("the expression is missing at the estimates".into());
    }
    let mut gradient = vec![vec![0.0; k]; texts.len()];
    for j in 0..k {
        // two steps, so that the error is of fourth order
        let h = 1e-3 * est.b[j].abs().max(1e-2 * est.se(j)).max(1e-10);
        let mut difference = |s: f64| -> Result<Vec<f64>, String> {
            let mut b = est.b.clone();
            b[j] = est.b[j] + s;
            let up = at(&b)?;
            b[j] = est.b[j] - s;
            Ok(up.iter().zip(at(&b)?).map(|(u, d)| (u - d) / (2.0 * s)).collect())
        };
        let (wide, narrow) = (difference(h)?, difference(h / 2.0)?);
        for (g, (w, n)) in gradient.iter_mut().zip(wide.iter().zip(&narrow)) {
            g[j] = (4.0 * n - w) / 3.0;
        }
    }
    let v: Vec<Vec<f64>> = gradient.iter().map(|a| gradient.iter().map(|b| (0..k).map(|i| a[i] * dot(&est.v[i], b)).sum()).collect()).collect();
    check_finite(&v)?;
    let df = c.option("df", 2).map(|d| d.parse::<f64>().map_err(|_| "df() needs a number")).transpose()?;
    let names: Vec<String> = expressions.iter().map(|e| e.0.clone()).collect();
    let mut result = Estimate::named("nlcom", &est.depvar, names.clone(), center.clone(), v.clone(), df);
    result.vce.clone_from(&est.vce);
    let lines: Vec<String> = expressions.iter().map(|(n, e)| format!("{:>12}:  {e}", n)).collect();
    ctx.print(&format!("\n{}\n", lines.join("\n")));
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &result, level, None);
    ctx.s.r.clear();
    if let Some(n) = est.stat("N") {
        ctx.s.r.insert("N".into(), Val::Num(n));
    }
    if let Some(d) = df {
        ctx.s.r.insert("df_r".into(), Val::Num(d));
    }
    ctx.s.r_mat.insert("b".into(), Arc::new(Mat::from_rows(&[center]).named(vec!["y1".into()], names.clone())));
    ctx.s.r_mat.insert("V".into(), Arc::new(Mat::from_rows(&v).named(names.clone(), names)));
    if c.has("post", 4) {
        result.stats = est.stats.iter().filter(|s| s.0 == "N").cloned().collect();
        let rows: Vec<usize> = (0..ctx.s.data.n).filter(|&i| ctx.s.data.sample.get(i).copied().unwrap_or(false)).collect();
        post(ctx, result, &rows, table);
    } else {
        ctx.table = Some(table);
    }
    Ok(())
}
