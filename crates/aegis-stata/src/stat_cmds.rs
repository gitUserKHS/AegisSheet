//! Descriptive statistics and tests: `summarize`, `tabulate`, `tabstat`, `correlate`, `pwcorr`,
//! `ttest`, `ci`, `dfuller`.

use crate::data_cmds::{percentile, sorted_present, statistic};
use crate::dataset::{number_value, Column};
use crate::expr::Val;
use crate::run::{groups, Ctx};
use crate::script::{self, Command};
use crate::table::{self, fixed, num, pad_left, render};
use aegis_core::value::Value;
use aegis_econ::engine::{adf_test, TrendSpec};
use aegis_stem::special;

fn texts(row: &[&str]) -> Vec<Value> {
    row.iter().map(|s| Value::text(s.to_string())).collect()
}

fn stats_row(label: &str, values: &[f64]) -> Vec<Value> {
    std::iter::once(Value::text(label)).chain(values.iter().map(|&x| number_value(x))).collect()
}

struct Moments {
    n: usize,
    sum: f64,
    mean: f64,
    var: f64,
    min: f64,
    max: f64,
}

fn moments(sorted: &[f64]) -> Moments {
    let n = sorted.len();
    let sum: f64 = sorted.iter().sum();
    let mean = if n == 0 { f64::NAN } else { sum / n as f64 };
    let var = if n < 2 { f64::NAN } else { sorted.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / (n - 1) as f64 };
    Moments { n, sum, mean, var, min: sorted.first().copied().unwrap_or(f64::NAN), max: sorted.last().copied().unwrap_or(f64::NAN) }
}

pub fn summarize(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("detail", 1), ("meanonly", 8), ("separator", 3), ("format", 6)])?;
    let vars = ctx.varlist_or_all(&c.body)?;
    let rows = ctx.selection(c)?;
    let detail = c.has("detail", 1);
    let mut result = vec![texts(&["variable", "obs", "mean", "sd", "min", "max"])];
    let mut body = Vec::new();
    for var in vars {
        let name = ctx.s.data.vars[var].name.clone();
        let sorted = match ctx.column(var) {
            Column::Num(x) => sorted_present(rows.iter().map(|&i| x[i])),
            Column::Str(_) => Vec::new(),
        };
        let m = moments(&sorted);
        ctx.s.r.clear();
        let mut put = |k: &str, v: f64| ctx.s.r.insert(k.to_string(), Val::Num(v));
        put("N", m.n as f64);
        put("sum_w", m.n as f64);
        put("sum", m.sum);
        put("mean", m.mean);
        put("Var", m.var);
        put("sd", m.var.sqrt());
        put("min", m.min);
        put("max", m.max);
        result.push(stats_row(&name, &[m.n as f64, m.mean, m.var.sqrt(), m.min, m.max]));
        body.push(if m.n == 0 {
            vec![name.clone(), "0".into()]
        } else {
            vec![name.clone(), m.n.to_string(), num(m.mean), num(m.var.sqrt()), num(m.min), num(m.max)]
        });
        if detail && m.n > 0 && !c.has("meanonly", 8) {
            let sk = statistic("skewness", &sorted)?;
            let ku = statistic("kurtosis", &sorted)?;
            put("skewness", sk);
            put("kurtosis", ku);
            let points = [1, 5, 10, 25, 50, 75, 90, 95, 99];
            for p in points {
                put(&format!("p{p}"), percentile(&sorted, f64::from(p)));
            }
            let title = if ctx.s.data.vars[var].label.is_empty() { name.clone() } else { ctx.s.data.vars[var].label.clone() };
            let mut text = format!("\n{title}\n{}\n      Percentiles\n", "-".repeat(61));
            let right = [
                ("Obs", m.n as f64),
                ("Sum", m.sum),
                ("", f64::NAN),
                ("Mean", m.mean),
                ("Std. dev.", m.var.sqrt()),
                ("", f64::NAN),
                ("Variance", m.var),
                ("Skewness", sk),
                ("Kurtosis", ku),
            ];
            for (p, (label, value)) in points.iter().zip(right) {
                let value = if label.is_empty() { String::new() } else { num(value) };
                text.push_str(&format!(
                    "{}%  {}        {:<12}{}\n",
                    pad_left(&p.to_string(), 3),
                    pad_left(&num(percentile(&sorted, f64::from(*p))), 10),
                    label,
                    pad_left(&value, 10)
                ));
                result.push(stats_row(&format!("{name} p{p}"), &[percentile(&sorted, f64::from(*p))]));
            }
            result.push(stats_row(&format!("{name} skewness"), &[sk]));
            result.push(stats_row(&format!("{name} kurtosis"), &[ku]));
            ctx.print(&text);
        }
    }
    if c.has("meanonly", 8) {
        return Ok(());
    }
    if !detail {
        ctx.print(&render(&["Variable".into(), "Obs".into(), "Mean".into(), "Std. dev.".into(), "Min".into(), "Max".into()], &body));
    }
    ctx.table = Some(result);
    Ok(())
}

pub fn tabulate(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[
        ("missing", 1),
        ("chi2", 3),
        ("row", 3),
        ("column", 3),
        ("cell", 4),
        ("nofreq", 4),
        ("sort", 4),
        ("summarize", 3),
        ("generate", 3),
        ("nolabel", 5),
    ])?;
    let vars = ctx.varlist(&c.body)?;
    let mut rows = ctx.selection(c)?;
    if !c.has("missing", 1) {
        rows.retain(|&i| vars.iter().all(|&v| !ctx.column(v).is_missing(i)));
    }
    let labels = !c.has("nolabel", 5);
    let name_of = |ctx: &Ctx, var: usize, row: usize| {
        if ctx.column(var).is_missing(row) {
            ".".to_string()
        } else if labels {
            ctx.s.data.display(var, row)
        } else {
            ctx.s.data.display_raw(var, row)
        }
    };
    if let Some(target) = c.option("summarize", 3) {
        if vars.len() != 1 {
            return Err("tabulate, summarize() takes one grouping variable".into());
        }
        let value = ctx.s.data.index_of(target)?;
        let x = ctx.s.data.vars[value].numbers()?.to_vec();
        let mut body = Vec::new();
        let mut result = vec![texts(&["group", "mean", "sd", "freq"])];
        for set in groups(&ctx.s.data, &vars, &rows).into_iter().map(Some).chain([None]) {
            let (label, members) = match set {
                Some(s) => (name_of(ctx, vars[0], s[0]), s),
                None => ("Total".to_string(), rows.clone()),
            };
            let m = moments(&sorted_present(members.iter().map(|&i| x[i])));
            if label == "Total" {
                body.push(Vec::new());
            }
            body.push(vec![label.clone(), num(m.mean), num(m.var.sqrt()), m.n.to_string()]);
            result.push(stats_row(&label, &[m.mean, m.var.sqrt(), m.n as f64]));
        }
        ctx.print(&render(&[ctx.s.data.vars[vars[0]].name.clone(), "Mean".into(), "Std. dev.".into(), "Freq.".into()], &body));
        ctx.table = Some(result);
        return Ok(());
    }
    match vars.len() {
        1 => one_way(ctx, c, vars[0], &rows, &name_of),
        2 => two_way(ctx, c, vars[0], vars[1], &rows, &name_of),
        _ => Err("tabulate takes one or two variables (use table or tabstat for more)".into()),
    }
}

fn one_way(ctx: &mut Ctx, c: &Command, var: usize, rows: &[usize], name_of: &dyn Fn(&Ctx, usize, usize) -> String) -> Result<(), String> {
    let mut sets = groups(&ctx.s.data, &[var], rows);
    if sets.len() > 2000 {
        return Err("too many values to tabulate".into());
    }
    if let Some(prefix) = c.option("generate", 3) {
        let prefix = prefix.to_string();
        for (k, set) in sets.iter().enumerate().take(200) {
            let mut x = vec![f64::NAN; ctx.s.data.n];
            rows.iter().for_each(|&i| x[i] = 0.0);
            set.iter().for_each(|&i| x[i] = 1.0);
            let name = format!("{prefix}{}", k + 1);
            crate::dataset::valid_name(&name)?;
            let mut v = crate::dataset::Variable::new(&name, Column::Num(x));
            v.label = format!("{}=={}", ctx.s.data.vars[var].name, name_of(ctx, var, set[0]));
            ctx.s.data.add(v)?;
        }
    }
    if c.has("sort", 4) {
        sets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    }
    let total = rows.len();
    let mut body = Vec::new();
    let mut result = vec![texts(&[&ctx.s.data.vars[var].name, "freq", "percent", "cum"])];
    let mut cumulative = 0;
    for set in &sets {
        cumulative += set.len();
        let label = name_of(ctx, var, set[0]);
        let percent = 100.0 * set.len() as f64 / total as f64;
        let cum = 100.0 * cumulative as f64 / total as f64;
        body.push(vec![label.clone(), set.len().to_string(), fixed(percent, 2), fixed(cum, 2)]);
        result.push(stats_row(&label, &[set.len() as f64, percent, cum]));
    }
    body.push(Vec::new());
    body.push(vec!["Total".into(), total.to_string(), "100.00".into()]);
    result.push(stats_row("Total", &[total as f64, 100.0]));
    ctx.print(&render(&[ctx.s.data.vars[var].name.clone(), "Freq.".into(), "Percent".into(), "Cum.".into()], &body));
    ctx.s.r.clear();
    ctx.s.r.insert("N".into(), Val::Num(total as f64));
    ctx.s.r.insert("r".into(), Val::Num(sets.len() as f64));
    ctx.table = Some(result);
    Ok(())
}

fn two_way(ctx: &mut Ctx, c: &Command, a: usize, b: usize, rows: &[usize], name_of: &dyn Fn(&Ctx, usize, usize) -> String) -> Result<(), String> {
    let down = groups(&ctx.s.data, &[a], rows);
    let across = groups(&ctx.s.data, &[b], rows);
    if down.len() > 500 || across.len() > 50 {
        return Err("too many values for a two-way table".into());
    }
    let mut column_of = vec![0usize; ctx.s.data.n];
    for (k, set) in across.iter().enumerate() {
        set.iter().for_each(|&i| column_of[i] = k);
    }
    let counts: Vec<Vec<usize>> = down
        .iter()
        .map(|set| {
            let mut row = vec![0; across.len()];
            set.iter().for_each(|&i| row[column_of[i]] += 1);
            row
        })
        .collect();
    let column_total: Vec<usize> = (0..across.len()).map(|k| counts.iter().map(|r| r[k]).sum()).collect();
    let total = rows.len();
    let names: Vec<String> = across.iter().map(|s| name_of(ctx, b, s[0])).collect();
    let mut header = vec![ctx.s.data.vars[a].name.clone()];
    header.extend(names.iter().cloned());
    header.push("Total".into());
    let mut result = vec![header.iter().map(|s| Value::text(s.clone())).collect::<Vec<_>>()];
    let (with_row, with_column, with_cell, no_freq) = (c.has("row", 3), c.has("column", 3), c.has("cell", 4), c.has("nofreq", 4));
    let mut body = Vec::new();
    for (r, set) in down.iter().map(Some).chain([None]).enumerate() {
        let (label, line, line_total) = match set {
            Some(s) => (name_of(ctx, a, s[0]), counts[r].clone(), s.len()),
            None => ("Total".to_string(), column_total.clone(), total),
        };
        if set.is_none() {
            body.push(Vec::new());
        }
        if !no_freq {
            let mut cells = vec![label.clone()];
            cells.extend(line.iter().map(usize::to_string));
            cells.push(line_total.to_string());
            body.push(cells);
            let mut values = vec![Value::text(label.clone())];
            values.extend(line.iter().chain([&line_total]).map(|&n| Value::int(n as i64)));
            result.push(values);
        }
        let percentages: [(bool, &str, Box<dyn Fn(usize) -> usize + '_>); 3] = [
            (with_row, "row %", Box::new(|_| line_total)),
            (with_column, "column %", Box::new(|k| column_total.get(k).copied().unwrap_or(total))),
            (with_cell, "cell %", Box::new(|_| total)),
        ];
        for (wanted, what, base) in &percentages {
            if !*wanted {
                continue;
            }
            let values: Vec<f64> = line.iter().chain([&line_total]).enumerate().map(|(k, &n)| 100.0 * n as f64 / base(k).max(1) as f64).collect();
            let mut cells = vec![if no_freq { label.clone() } else { String::new() }];
            cells.extend(values.iter().map(|&v| fixed(v, 2)));
            body.push(cells);
            result.push(stats_row(&format!("{label} {what}"), &values));
        }
    }
    ctx.print(&render(&header, &body));
    ctx.s.r.clear();
    ctx.s.r.insert("N".into(), Val::Num(total as f64));
    ctx.s.r.insert("r".into(), Val::Num(down.len() as f64));
    ctx.s.r.insert("c".into(), Val::Num(across.len() as f64));
    if c.has("chi2", 3) {
        let mut chi = 0.0;
        for (r, set) in down.iter().enumerate() {
            for k in 0..across.len() {
                let expected = set.len() as f64 * column_total[k] as f64 / total as f64;
                chi += (counts[r][k] as f64 - expected).powi(2) / expected;
            }
        }
        let df = (down.len().saturating_sub(1)) * (across.len().saturating_sub(1));
        let p = if df == 0 { f64::NAN } else { 1.0 - special::chi2_cdf(chi, df as f64) };
        ctx.print(&format!("          Pearson chi2({df}) = {}   Pr = {}", fixed(chi, 4), fixed(p, 3)));
        ctx.s.r.insert("chi2".into(), Val::Num(chi));
        ctx.s.r.insert("p".into(), Val::Num(p));
        result.push(stats_row("Pearson chi2", &[chi]));
        result.push(stats_row("Pr", &[p]));
    }
    ctx.table = Some(result);
    Ok(())
}

pub fn tabstat(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("statistics", 4), ("stats", 5), ("by", 2), ("columns", 3), ("format", 3), ("nototal", 7)])?;
    let vars = ctx.numeric_list(&c.body)?;
    let rows = ctx.selection(c)?;
    let stats: Vec<String> = c.option("statistics", 4).or_else(|| c.option("stats", 5)).unwrap_or("mean").split_whitespace().map(String::from).collect();
    let format = c.option("format", 3).map(script::unquote);
    let by = match c.option("by", 2) {
        Some(list) => Some(ctx.s.data.index_of(list)?),
        None => None,
    };
    let mut sections: Vec<(String, Vec<usize>)> = Vec::new();
    if let Some(by) = by {
        let present: Vec<usize> = rows.iter().copied().filter(|&i| !ctx.column(by).is_missing(i)).collect();
        for set in groups(&ctx.s.data, &[by], &present) {
            sections.push((ctx.s.data.display(by, set[0]), set));
        }
    }
    if by.is_none() || !c.has("nototal", 7) {
        sections.push((if by.is_some() { "Total".into() } else { String::new() }, rows.clone()));
    }
    let mut header = vec![if by.is_some() { "group / stat".to_string() } else { "Stats".to_string() }];
    header.extend(vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()));
    let mut body = Vec::new();
    let mut result = vec![header.iter().map(|s| Value::text(s.clone())).collect::<Vec<_>>()];
    for (k, (group, members)) in sections.iter().enumerate() {
        if k > 0 {
            body.push(Vec::new());
        }
        for stat in &stats {
            let mut values = Vec::new();
            for &v in &vars {
                let x = ctx.s.data.vars[v].numbers()?;
                values.push(statistic(stat, &sorted_present(members.iter().map(|&i| x[i])))?);
            }
            let label = if group.is_empty() { stat.clone() } else { format!("{group} {stat}") };
            let mut line = vec![label.clone()];
            line.extend(values.iter().map(|&x| format.as_deref().map_or_else(|| num(x), |f| table::format_number(x, f))));
            body.push(line);
            result.push(stats_row(&label, &values));
        }
    }
    ctx.print(&render(&header, &body));
    ctx.table = Some(result);
    Ok(())
}

/// (correlation, observations) of two series over the rows where both exist.
fn correlation(x: &[f64], y: &[f64], rows: &[usize]) -> (f64, usize) {
    let pairs: Vec<(f64, f64)> = rows.iter().map(|&i| (x[i], y[i])).filter(|(a, b)| !a.is_nan() && !b.is_nan()).collect();
    let n = pairs.len();
    if n < 2 {
        return (f64::NAN, n);
    }
    let mx = pairs.iter().map(|p| p.0).sum::<f64>() / n as f64;
    let my = pairs.iter().map(|p| p.1).sum::<f64>() / n as f64;
    let sxy: f64 = pairs.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let sxx: f64 = pairs.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let syy: f64 = pairs.iter().map(|p| (p.1 - my).powi(2)).sum();
    (sxy / (sxx * syy).sqrt(), n)
}

pub fn correlate(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("covariance", 1), ("means", 1)])?;
    let vars = ctx.numeric_list(&c.body)?;
    if vars.len() > 100 {
        return Err("too many variables".into());
    }
    let mut rows = ctx.selection(c)?;
    rows.retain(|&i| vars.iter().all(|&v| !ctx.column(v).is_missing(i)));
    if rows.len() < 2 {
        return Err("no observations".into());
    }
    let covariance = c.has("covariance", 1);
    let names: Vec<String> = vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect();
    let mut result = vec![std::iter::once(Value::text("")).chain(names.iter().map(|n| Value::text(n.clone()))).collect::<Vec<_>>()];
    let mut body = Vec::new();
    for (i, &a) in vars.iter().enumerate() {
        let x = ctx.s.data.vars[a].numbers()?;
        let mut line = vec![names[i].clone()];
        let mut values = vec![Value::text(names[i].clone())];
        for &b in &vars[..=i] {
            let y = ctx.s.data.vars[b].numbers()?;
            let mut r = correlation(x, y, &rows).0;
            if covariance {
                let (mx, my) = (moments(&sorted_present(rows.iter().map(|&i| x[i]))), moments(&sorted_present(rows.iter().map(|&i| y[i]))));
                r = rows.iter().map(|&i| (x[i] - mx.mean) * (y[i] - my.mean)).sum::<f64>() / (rows.len() - 1) as f64;
            }
            line.push(if covariance { num(r) } else { fixed(r, 4) });
            values.push(number_value(r));
        }
        body.push(line);
        result.push(values);
    }
    ctx.s.r.clear();
    ctx.s.r.insert("N".into(), Val::Num(rows.len() as f64));
    if vars.len() >= 2 {
        let r = correlation(ctx.s.data.vars[vars[0]].numbers()?, ctx.s.data.vars[vars[1]].numbers()?, &rows).0;
        ctx.s.r.insert("rho".into(), Val::Num(r));
    }
    ctx.print(&format!("(obs={})\n", rows.len()));
    let mut header = vec![String::new()];
    header.extend(names);
    ctx.print(&render(&header, &body));
    ctx.table = Some(result);
    Ok(())
}

pub fn pwcorr(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("obs", 1), ("sig", 3), ("star", 4), ("bonferroni", 1)])?;
    let vars = ctx.numeric_list(&c.body)?;
    if vars.len() > 100 {
        return Err("too many variables".into());
    }
    let rows = ctx.selection(c)?;
    let star: Option<f64> = c.option("star", 4).and_then(|s| s.parse().ok());
    let names: Vec<String> = vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect();
    let mut result = vec![std::iter::once(Value::text("")).chain(names.iter().map(|n| Value::text(n.clone()))).collect::<Vec<_>>()];
    let mut body = Vec::new();
    let tests = (vars.len() * vars.len().saturating_sub(1) / 2).max(1) as f64;
    for (i, &a) in vars.iter().enumerate() {
        let mut line = vec![names[i].clone()];
        let mut values = vec![Value::text(names[i].clone())];
        let mut sig = vec![String::new()];
        let mut sig_values = vec![Value::text(format!("{} p", names[i]))];
        let mut obs = vec![String::new()];
        let mut obs_values = vec![Value::text(format!("{} obs", names[i]))];
        for (j, &b) in vars[..=i].iter().enumerate() {
            let (r, n) = correlation(ctx.s.data.vars[a].numbers()?, ctx.s.data.vars[b].numbers()?, &rows);
            let mut p = if i == j || n < 3 {
                f64::NAN
            } else {
                let t = r * ((n - 2) as f64 / (1.0 - r * r).max(1e-300)).sqrt();
                2.0 * (1.0 - special::t_cdf(t.abs(), (n - 2) as f64))
            };
            if c.has("bonferroni", 1) {
                p = (p * tests).min(1.0);
            }
            let mark = if star.is_some_and(|s| p <= s) { "*" } else { "" };
            line.push(format!("{}{mark}", fixed(r, 4)));
            values.push(number_value(r));
            sig.push(if i == j { String::new() } else { fixed(p, 4) });
            sig_values.push(number_value(p));
            obs.push(n.to_string());
            obs_values.push(Value::int(n as i64));
        }
        body.push(line);
        result.push(values);
        if c.has("sig", 3) {
            body.push(sig);
            result.push(sig_values);
        }
        if c.has("obs", 1) {
            body.push(obs);
            result.push(obs_values);
        }
    }
    let mut header = vec![String::new()];
    header.extend(names);
    ctx.print(&render(&header, &body));
    ctx.table = Some(result);
    Ok(())
}

// ---- tests of means -----------------------------------------------------------------------------

struct Sample {
    label: String,
    n: f64,
    mean: f64,
    sd: f64,
}

fn sample(label: &str, values: impl Iterator<Item = f64>) -> Sample {
    let m = moments(&sorted_present(values));
    Sample { label: label.to_string(), n: m.n as f64, mean: m.mean, sd: m.var.sqrt() }
}

fn sample_lines(samples: &[&Sample], level: f64, body: &mut Vec<Vec<String>>, result: &mut Vec<Vec<Value>>) {
    for s in samples {
        let se = s.sd / s.n.sqrt();
        let crit = special::t_inv(0.5 + level / 200.0, s.n - 1.0);
        let values = [s.n, s.mean, se, s.sd, s.mean - crit * se, s.mean + crit * se];
        let mut line = vec![s.label.clone(), format!("{:.0}", s.n)];
        line.extend(values[1..].iter().map(|&v| num(v)));
        body.push(line);
        result.push(stats_row(&s.label, &values));
    }
}

fn level_of(c: &Command) -> Result<f64, String> {
    match c.option("level", 1) {
        Some(l) => l.parse().ok().filter(|l| *l > 0.0 && *l < 100.0).ok_or_else(|| "level() must be between 0 and 100".into()),
        None => Ok(95.0),
    }
}

pub fn ttest(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("by", 2), ("unequal", 3), ("welch", 1), ("unpaired", 3), ("level", 1)])?;
    let level = level_of(c)?;
    let rows = ctx.selection(c)?;
    let header: Vec<String> = ["Group", "Obs", "Mean", "Std. err.", "Std. dev.", "[Conf.", "interval]"].map(String::from).to_vec();
    let mut body = Vec::new();
    let mut result = vec![texts(&["group", "obs", "mean", "se", "sd", "lower", "upper"])];
    let (diff, se, df, title, extra);
    if let Some(group) = c.option("by", 2) {
        let var = ctx.s.data.index_of(c.body.trim())?;
        let by = ctx.s.data.index_of(group)?;
        let usable: Vec<usize> = rows.iter().copied().filter(|&i| !ctx.column(by).is_missing(i) && !ctx.column(var).is_missing(i)).collect();
        let sets = groups(&ctx.s.data, &[by], &usable);
        if sets.len() != 2 {
            return Err(format!("{group} has {} groups; ttest needs exactly 2", sets.len()));
        }
        let x = ctx.s.data.vars[var].numbers()?;
        let a = sample(&ctx.s.data.display(by, sets[0][0]), sets[0].iter().map(|&i| x[i]));
        let b = sample(&ctx.s.data.display(by, sets[1][0]), sets[1].iter().map(|&i| x[i]));
        if a.n < 2.0 || b.n < 2.0 {
            return Err("each group needs at least 2 observations".into());
        }
        diff = a.mean - b.mean;
        if c.has("unequal", 3) || c.has("welch", 1) {
            let (va, vb) = (a.sd * a.sd / a.n, b.sd * b.sd / b.n);
            se = (va + vb).sqrt();
            df = if c.has("welch", 1) {
                -2.0 + (va + vb).powi(2) / (va * va / (a.n + 1.0) + vb * vb / (b.n + 1.0))
            } else {
                (va + vb).powi(2) / (va * va / (a.n - 1.0) + vb * vb / (b.n - 1.0))
            };
            title = "Two-sample t test with unequal variances";
        } else {
            let pooled = ((a.n - 1.0) * a.sd * a.sd + (b.n - 1.0) * b.sd * b.sd) / (a.n + b.n - 2.0);
            se = (pooled * (1.0 / a.n + 1.0 / b.n)).sqrt();
            df = a.n + b.n - 2.0;
            title = "Two-sample t test with equal variances";
        }
        let both = sample("Combined", usable.iter().map(|&i| x[i]));
        sample_lines(&[&a, &b, &both], level, &mut body, &mut result);
        extra = (a.n, a.mean, a.sd, Some((b.n, b.mean, b.sd)));
    } else if let Some((left, right)) = c.body.split_once("==").or_else(|| c.body.split_once('=')) {
        let var = ctx.s.data.index_of(left.trim())?;
        let x = ctx.s.data.vars[var].numbers()?;
        if let Ok(value) = right.trim().parse::<f64>() {
            // one sample against a number
            let a = sample(left.trim(), rows.iter().map(|&i| x[i]));
            diff = a.mean - value;
            se = a.sd / a.n.sqrt();
            df = a.n - 1.0;
            title = "One-sample t test";
            sample_lines(&[&a], level, &mut body, &mut result);
            extra = (a.n, a.mean, a.sd, None);
        } else {
            let other = ctx.s.data.index_of(right.trim())?;
            let y = ctx.s.data.vars[other].numbers()?;
            if c.has("unpaired", 3) {
                return Err("ttest, unpaired is not supported: reshape to one variable and use by()".into());
            }
            let pairs: Vec<usize> = rows.iter().copied().filter(|&i| !x[i].is_nan() && !y[i].is_nan()).collect();
            let a = sample(left.trim(), pairs.iter().map(|&i| x[i]));
            let b = sample(right.trim(), pairs.iter().map(|&i| y[i]));
            let d = sample("diff", pairs.iter().map(|&i| x[i] - y[i]));
            diff = d.mean;
            se = d.sd / d.n.sqrt();
            df = d.n - 1.0;
            title = "Paired t test";
            sample_lines(&[&a, &b, &d], level, &mut body, &mut result);
            extra = (a.n, a.mean, a.sd, Some((b.n, b.mean, b.sd)));
        }
    } else {
        return Err("ttest var == #, ttest var1 == var2, or ttest var, by(group)".into());
    }
    if !(df > 0.0) {
        return Err("not enough observations".into());
    }
    let t = diff / se;
    let lower = special::t_cdf(t, df);
    let upper = 1.0 - lower;
    let two = 2.0 * (1.0 - special::t_cdf(t.abs(), df));
    ctx.print(&format!("\n{title}"));
    ctx.print(&render(&header, &body));
    ctx.print(&format!(
        "    diff = {}   Std. err. = {}\n    t = {}   degrees of freedom = {}\n    Ha: diff < 0        Ha: diff != 0        Ha: diff > 0\n    Pr(T < t) = {}   Pr(|T| > |t|) = {}   Pr(T > t) = {}",
        num(diff),
        num(se),
        fixed(t, 4),
        num(df),
        fixed(lower, 4),
        fixed(two, 4),
        fixed(upper, 4),
    ));
    for (name, value) in [("diff", diff), ("se", se), ("t", t), ("df_t", df), ("p_two_sided", two), ("p_lower", lower), ("p_upper", upper)] {
        result.push(stats_row(name, &[value]));
    }
    ctx.s.r.clear();
    let mut put = |k: &str, v: f64| ctx.s.r.insert(k.to_string(), Val::Num(v));
    put("t", t);
    put("df_t", df);
    put("se", se);
    put("p", two);
    put("p_l", lower);
    put("p_u", upper);
    put("N_1", extra.0);
    put("mu_1", extra.1);
    put("sd_1", extra.2);
    if let Some((n, m, s)) = extra.3 {
        put("N_2", n);
        put("mu_2", m);
        put("sd_2", s);
    }
    ctx.table = Some(result);
    Ok(())
}

pub fn ci(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("level", 1)])?;
    ctx.ensure_data()?;
    let level = level_of(c)?;
    let mut words = c.body.split_whitespace().peekable();
    if words.peek() == Some(&"means") {
        words.next();
    }
    if matches!(words.peek(), Some(&"proportions" | &"variances")) {
        return Err("only ci means is supported".into());
    }
    let list: Vec<&str> = words.collect();
    let vars = ctx.numeric_list(&list.join(" "))?;
    let rows = ctx.selection(c)?;
    let mut body = Vec::new();
    let mut result = vec![texts(&["variable", "obs", "mean", "se", "lower", "upper"])];
    for v in vars {
        let x = ctx.s.data.vars[v].numbers()?;
        let s = sample(&ctx.s.data.vars[v].name, rows.iter().map(|&i| x[i]));
        let se = s.sd / s.n.sqrt();
        let crit = special::t_inv(0.5 + level / 200.0, s.n - 1.0);
        let values = [s.n, s.mean, se, s.mean - crit * se, s.mean + crit * se];
        let mut line = vec![s.label.clone(), format!("{:.0}", s.n)];
        line.extend(values[1..].iter().map(|&v| num(v)));
        body.push(line);
        result.push(stats_row(&s.label, &values));
        ctx.s.r.clear();
        for (k, value) in [("N", values[0]), ("mean", values[1]), ("se", values[2]), ("lb", values[3]), ("ub", values[4])] {
            ctx.s.r.insert(k.into(), Val::Num(value));
        }
    }
    ctx.print(&render(&["Variable".into(), "Obs".into(), "Mean".into(), "Std. err.".into(), format!("[{level}% conf."), "interval]".into()], &body));
    ctx.table = Some(result);
    Ok(())
}

pub fn dfuller(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("lags", 3), ("trend", 5), ("noconstant", 4), ("drift", 5), ("regress", 3)])?;
    let name = c.body.trim();
    // time-series operators are allowed: dfuller D.y
    ctx.compile(name)?;
    let mut rows = ctx.selection(c)?;
    if let Some(time) = &ctx.s.time {
        let t = ctx.s.data.index_of(time)?;
        rows.sort_by(|&a, &b| ctx.s.data.vars[t].data.compare(a, b));
        if let Some(panel) = &ctx.s.panel {
            let p = ctx.s.data.index_of(panel)?;
            if rows.iter().any(|&i| ctx.s.data.vars[p].data.compare(rows[0], i).is_ne()) {
                return Err("dfuller works on one time series: restrict with if to one panel".into());
            }
        }
    }
    let values = crate::data_cmds::evaluate_rows(ctx, name, &rows)?;
    let mut y = Vec::with_capacity(values.len());
    for v in values {
        let x = v.num()?;
        if !x.is_nan() {
            y.push(x);
        }
    }
    let lags: usize = c.option("lags", 3).map_or(Ok(0), |s| s.parse().map_err(|_| "lags() needs a number"))?;
    let trend = if c.has("trend", 5) {
        TrendSpec::ConstantTrend
    } else if c.has("noconstant", 4) {
        TrendSpec::None
    } else {
        TrendSpec::Constant
    };
    let r = adf_test(&y, Some(lags), trend)?;
    let title = if lags == 0 { "Dickey-Fuller test for unit root" } else { "Augmented Dickey-Fuller test for unit root" };
    ctx.print(&format!(
        "\n{title}        Number of obs = {}\nVariable: {name}                            Lags = {lags}\n\n               Test      -------- Critical value --------\n          statistic         1%         5%        10%\n  Z(t)    {}  {}  {}  {}\n\nMacKinnon approximate p-value for Z(t) = {}",
        r.n_obs,
        pad_left(&fixed(r.stat, 3), 9),
        pad_left(&fixed(r.crit_1, 3), 9),
        pad_left(&fixed(r.crit_5, 3), 9),
        pad_left(&fixed(r.crit_10, 3), 9),
        fixed(r.p_value, 4),
    ));
    ctx.s.r.clear();
    for (k, v) in [("Zt", r.stat), ("p", r.p_value), ("N", r.n_obs as f64), ("lags", lags as f64), ("cv_1", r.crit_1), ("cv_5", r.crit_5), ("cv_10", r.crit_10)]
    {
        ctx.s.r.insert(k.into(), Val::Num(v));
    }
    ctx.table = Some(
        [("Z(t)", r.stat), ("p-value", r.p_value), ("1% critical", r.crit_1), ("5% critical", r.crit_5), ("10% critical", r.crit_10), ("obs", r.n_obs as f64)]
            .iter()
            .map(|(k, v)| stats_row(k, &[*v]))
            .collect(),
    );
    Ok(())
}
