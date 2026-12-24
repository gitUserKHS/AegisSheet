//! Descriptive statistics and tests: `summarize`, `tabulate`, `tabstat`, `correlate`, `pwcorr`,
//! `ttest`, `oneway`, `ranksum`, `kwallis`, `signrank`, `ci`, `dfuller`.

use crate::data_cmds::{percentile, sorted_present, statistic};
use crate::dataset::{number_value, Column};
use crate::expr::{chi2_tail, t_tail, Val};
use crate::matrix::{self, Mat};
use crate::run::{groups, Ctx};
use crate::script::{self, Command};
use crate::table::{self, fixed, num, pad_left, render};
use aegis_core::value::Value;
use aegis_econ::engine::{adf_test, TrendSpec};
use aegis_stem::special;
use std::sync::Arc;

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
        ctx.clear_results();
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
        ("exact", 2),
        ("row", 3),
        ("column", 3),
        ("cell", 4),
        ("nofreq", 4),
        ("sort", 4),
        ("summarize", 3),
        ("generate", 3),
        ("nolabel", 5),
        ("matcell", 7),
        ("matrow", 6),
        ("matcol", 6),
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
    // the counts and the values as matrices
    if ["matcell", "matrow", "matcol"].iter().any(|o| c.option(o, o.len()).is_some()) {
        let down = groups(&ctx.s.data, &vars[..1], &rows);
        let across = if vars.len() > 1 { groups(&ctx.s.data, &vars[1..2], &rows) } else { vec![rows.clone()] };
        let labels = |v: usize, sets: &[Vec<usize>]| sets.iter().map(|s| ctx.s.data.display_raw(v, s[0]).replace([' ', '.'], "_")).collect::<Vec<String>>();
        let values = |v: usize, sets: &[Vec<usize>]| -> Result<Vec<f64>, String> {
            let x = ctx.s.data.vars[v].numbers()?;
            Ok(sets.iter().map(|s| x[s[0]]).collect())
        };
        let mut made = Vec::new();
        if let Some(name) = c.option("matcell", 7) {
            // both lists are in the order of the data
            let counts: Vec<Vec<f64>> =
                down.iter().map(|d| across.iter().map(|a| d.iter().filter(|i| a.binary_search(i).is_ok()).count() as f64).collect()).collect();
            let cols = if vars.len() > 1 { labels(vars[1], &across) } else { vec!["c1".to_string()] };
            made.push((name.to_string(), Mat::from_rows(&counts).named(labels(vars[0], &down), cols)));
        }
        if let Some(name) = c.option("matrow", 6) {
            let v = values(vars[0], &down)?;
            made.push((name.to_string(), Mat::from_rows(&v.iter().map(|x| vec![*x]).collect::<Vec<_>>()).named(labels(vars[0], &down), vec!["c1".into()])));
        }
        if let (Some(name), [_, second]) = (c.option("matcol", 6), vars.as_slice()) {
            made.push((name.to_string(), Mat::from_rows(&[values(*second, &across)?]).named(vec!["r1".into()], labels(*second, &across))));
        }
        for (name, m) in made {
            matrix::assign(ctx, &name, m)?;
        }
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
    ctx.clear_results();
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
    ctx.clear_results();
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
        let p = if df == 0 { f64::NAN } else { chi2_tail(chi, df as f64) };
        ctx.print(&format!("          Pearson chi2({df}) = {}   Pr = {}", fixed(chi, 4), fixed(p, 3)));
        ctx.s.r.insert("chi2".into(), Val::Num(chi));
        ctx.s.r.insert("p".into(), Val::Num(p));
        result.push(stats_row("Pearson chi2", &[chi]));
        result.push(stats_row("Pr", &[p]));
    }
    if c.has("exact", 2) {
        let (two, one) = crate::more_cmds::fisher(&counts)?;
        ctx.print(&format!("          Fisher's exact = {}", fixed(two, 3)));
        ctx.s.r.insert("p_exact".into(), Val::Num(two));
        result.push(stats_row("Fisher's exact", &[two]));
        if let Some(one) = one {
            ctx.print(&format!("  1-sided Fisher's exact = {}", fixed(one, 3)));
            ctx.s.r.insert("p1_exact".into(), Val::Num(one));
            result.push(stats_row("1-sided Fisher's exact", &[one]));
        }
    }
    ctx.table = Some(result);
    Ok(())
}

pub fn tabstat(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("statistics", 4), ("stats", 5), ("by", 2), ("columns", 3), ("format", 3), ("nototal", 7), ("save", 4)])?;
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
    let mut saved: Vec<(String, Mat)> = Vec::new();
    for (k, (group, members)) in sections.iter().enumerate() {
        let mut block = Vec::new();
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
            block.push(values);
        }
        let name = if by.is_none() || group == "Total" && k + 1 == sections.len() { "StatTotal".to_string() } else { format!("Stat{}", k + 1) };
        saved.push((name, Mat::from_rows(&block).named(stats.clone(), header[1..].to_vec())));
    }
    ctx.print(&render(&header, &body));
    if c.has("save", 4) {
        ctx.clear_results();
        for ((key, m), (group, _)) in saved.into_iter().zip(&sections) {
            if let Some(number) = key.strip_prefix("Stat").filter(|n| *n != "Total") {
                ctx.s.r.insert(format!("name{number}"), Val::Str(group.clone()));
            }
            ctx.s.r_mat.insert(key, Arc::new(m));
        }
    }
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
    let mut lower: Vec<Vec<f64>> = Vec::new();
    for (i, &a) in vars.iter().enumerate() {
        lower.push(Vec::new());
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
            lower[i].push(r);
        }
        body.push(line);
        result.push(values);
    }
    ctx.clear_results();
    ctx.s.r.insert("N".into(), Val::Num(rows.len() as f64));
    if vars.len() >= 2 {
        let r = correlation(ctx.s.data.vars[vars[0]].numbers()?, ctx.s.data.vars[vars[1]].numbers()?, &rows).0;
        ctx.s.r.insert("rho".into(), Val::Num(r));
        if covariance {
            for (key, v) in [("Var_1", lower[0][0]), ("cov_12", lower[1][0]), ("Var_2", lower[1][1])] {
                ctx.s.r.insert(key.into(), Val::Num(v));
            }
        }
    }
    let k = lower.len();
    let whole: Vec<Vec<f64>> = (0..k).map(|i| (0..k).map(|j| lower[i.max(j)][i.min(j)]).collect()).collect();
    ctx.s.r_mat.insert("C".into(), Arc::new(Mat::from_rows(&whole).named(names.clone(), names.clone())));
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
                2.0 * t_tail(t.abs(), (n - 2) as f64)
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

/// Standard error, degrees of freedom and title for the difference of two independent samples.
fn two_samples(a: &Sample, b: &Sample, c: &Command) -> (f64, f64, &'static str) {
    if c.has("unequal", 3) || c.has("welch", 1) {
        let (va, vb) = (a.sd * a.sd / a.n, b.sd * b.sd / b.n);
        let df = if c.has("welch", 1) {
            -2.0 + (va + vb).powi(2) / (va * va / (a.n + 1.0) + vb * vb / (b.n + 1.0))
        } else {
            (va + vb).powi(2) / (va * va / (a.n - 1.0) + vb * vb / (b.n - 1.0))
        };
        return ((va + vb).sqrt(), df, "Two-sample t test with unequal variances");
    }
    let pooled = ((a.n - 1.0) * a.sd * a.sd + (b.n - 1.0) * b.sd * b.sd) / (a.n + b.n - 2.0);
    ((pooled * (1.0 / a.n + 1.0 / b.n)).sqrt(), a.n + b.n - 2.0, "Two-sample t test with equal variances")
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
        (se, df, title) = two_samples(&a, &b, c);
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
            let unpaired = c.has("unpaired", 3);
            let pairs: Vec<usize> = rows.iter().copied().filter(|&i| unpaired || !x[i].is_nan() && !y[i].is_nan()).collect();
            let a = sample(left.trim(), pairs.iter().map(|&i| x[i]));
            let b = sample(right.trim(), pairs.iter().map(|&i| y[i]));
            if unpaired {
                if a.n < 2.0 || b.n < 2.0 {
                    return Err("each variable needs at least 2 observations".into());
                }
                diff = a.mean - b.mean;
                (se, df, title) = two_samples(&a, &b, c);
                let both = sample("Combined", pairs.iter().flat_map(|&i| [x[i], y[i]]));
                sample_lines(&[&a, &b, &both], level, &mut body, &mut result);
            } else {
                let d = sample("diff", pairs.iter().map(|&i| x[i] - y[i]));
                diff = d.mean;
                se = d.sd / d.n.sqrt();
                df = d.n - 1.0;
                title = "Paired t test";
                sample_lines(&[&a, &b, &d], level, &mut body, &mut result);
            }
            extra = (a.n, a.mean, a.sd, Some((b.n, b.mean, b.sd)));
        }
    } else {
        return Err("ttest var == #, ttest var1 == var2, or ttest var, by(group)".into());
    }
    if !(df > 0.0) {
        return Err("not enough observations".into());
    }
    let t = diff / se;
    let (lower, upper) = (t_tail(-t, df), t_tail(t, df));
    let two = 2.0 * t_tail(t.abs(), df);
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
    ctx.clear_results();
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

/// The values of `variable` split by the groups of `by`: (label, values).
fn split_by(ctx: &mut Ctx, c: &Command, variable: &str, by: &str) -> Result<Vec<(String, Vec<f64>)>, String> {
    let rows = ctx.selection(c)?;
    let var = ctx.s.data.index_of(variable)?;
    let by = ctx.s.data.index_of(by.trim())?;
    let usable: Vec<usize> = rows.into_iter().filter(|&i| !ctx.column(by).is_missing(i) && !ctx.column(var).is_missing(i)).collect();
    let sets = groups(&ctx.s.data, &[by], &usable);
    let x = ctx.s.data.vars[var].numbers()?;
    Ok(sets.iter().map(|s| (ctx.s.data.display(by, s[0]), s.iter().map(|&i| x[i]).collect())).collect())
}

/// Average ranks of the values and the sum of t^3 - t over the ties.
fn ranks(x: &[f64]) -> (Vec<f64>, f64) {
    let mut order: Vec<usize> = (0..x.len()).collect();
    order.sort_by(|&a, &b| x[a].total_cmp(&x[b]));
    let mut out = vec![0.0; x.len()];
    let mut ties = 0.0;
    let mut i = 0;
    while i < order.len() {
        let mut j = i;
        while j + 1 < order.len() && x[order[j + 1]] == x[order[i]] {
            j += 1;
        }
        let t = (j - i + 1) as f64;
        ties += t * t * t - t;
        order[i..=j].iter().for_each(|&k| out[k] = (i + j) as f64 / 2.0 + 1.0);
        i = j + 1;
    }
    (out, ties)
}

/// `oneway y group [, tabulate]`: one-way analysis of variance.
pub fn oneway(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("tabulate", 1)])?;
    let words = script::words(&c.body);
    let [y, g] = words.as_slice() else { return Err("oneway response group".into()) };
    let sets = split_by(ctx, c, y, g)?;
    let n: usize = sets.iter().map(|s| s.1.len()).sum();
    if sets.len() < 2 || n <= sets.len() {
        return Err("oneway needs at least two groups and more observations than groups".into());
    }
    let all: Vec<f64> = sets.iter().flat_map(|s| s.1.iter().copied()).collect();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let grand = mean(&all);
    let ssb: f64 = sets.iter().map(|s| s.1.len() as f64 * (mean(&s.1) - grand).powi(2)).sum();
    let ssw: f64 = sets.iter().map(|s| s.1.iter().map(|v| (v - mean(&s.1)).powi(2)).sum::<f64>()).sum();
    let (dfb, dfw) = ((sets.len() - 1) as f64, (n - sets.len()) as f64);
    let f = (ssb / dfb) / (ssw / dfw);
    let p = crate::expr::f_tail(f, dfb, dfw);
    if c.has("tabulate", 1) {
        let body: Vec<Vec<String>> = sets
            .iter()
            .map(|(label, v)| {
                let m = moments(&sorted_present(v.iter().copied()));
                vec![label.clone(), num(m.mean), num(m.var.sqrt()), m.n.to_string()]
            })
            .collect();
        ctx.print(&render(&["Group", "Mean", "Std. dev.", "Freq."].map(String::from), &body));
    }
    let header = ["Source", "SS", "df", "MS", "F", "Prob > F"].map(String::from);
    let body = vec![
        vec!["Between groups".into(), num(ssb), num(dfb), num(ssb / dfb), fixed(f, 2), fixed(p, 4)],
        vec!["Within groups".into(), num(ssw), num(dfw), num(ssw / dfw), String::new(), String::new()],
        vec!["Total".into(), num(ssb + ssw), num(dfb + dfw), num((ssb + ssw) / (dfb + dfw)), String::new(), String::new()],
    ];
    ctx.print("\nAnalysis of variance");
    ctx.print(&render(&header, &body));
    // Bartlett's test needs a positive variance in every group
    let vars: Vec<(f64, f64)> = sets.iter().map(|s| (s.1.len() as f64 - 1.0, moments(&sorted_present(s.1.iter().copied())).var)).collect();
    if vars.iter().all(|(d, v)| *d >= 1.0 && *v > 0.0) {
        let pooled = ssw / dfw;
        let q = dfw * pooled.ln() - vars.iter().map(|(d, v)| d * v.ln()).sum::<f64>();
        let k = 1.0 + (vars.iter().map(|(d, _)| 1.0 / d).sum::<f64>() - 1.0 / dfw) / (3.0 * dfb);
        ctx.print(&format!("Bartlett's equal-variances test: chi2({}) = {}   Prob>chi2 = {}", num(dfb), fixed(q / k, 4), fixed(chi2_tail(q / k, dfb), 4)));
        ctx.clear_results();
        ctx.s.r.insert("chi2bart".into(), Val::Num(q / k));
        ctx.s.r.insert("df_bart".into(), Val::Num(dfb));
    } else {
        ctx.clear_results();
    }
    for (k, v) in [("N", n as f64), ("F", f), ("df_m", dfb), ("df_r", dfw), ("mss", ssb), ("rss", ssw), ("p", p)] {
        ctx.s.r.insert(k.into(), Val::Num(v));
    }
    ctx.table = Some(vec![
        texts(&["source", "ss", "df", "ms", "F", "p"]),
        stats_row("between", &[ssb, dfb, ssb / dfb, f, p]),
        stats_row("within", &[ssw, dfw, ssw / dfw]),
        stats_row("total", &[ssb + ssw, dfb + dfw, (ssb + ssw) / (dfb + dfw)]),
    ]);
    Ok(())
}

/// `ranksum y, by(group)`: the Wilcoxon rank-sum (Mann-Whitney) test.
pub fn ranksum(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("by", 2)])?;
    let by = c.option("by", 2).ok_or("ranksum variable, by(group)")?.to_string();
    let sets = split_by(ctx, c, c.body.trim(), &by)?;
    let [a, b] = sets.as_slice() else { return Err(format!("{by} has {} groups; ranksum needs exactly 2", sets.len())) };
    let all: Vec<f64> = a.1.iter().chain(&b.1).copied().collect();
    let (rank, ties) = ranks(&all);
    let (n1, n2) = (a.1.len() as f64, b.1.len() as f64);
    let n = n1 + n2;
    let sum1: f64 = rank[..a.1.len()].iter().sum();
    let sum2: f64 = rank[a.1.len()..].iter().sum();
    let expected = n1 * (n + 1.0) / 2.0;
    let var = n1 * n2 / 12.0 * (n + 1.0 - ties / (n * (n - 1.0)));
    let z = (sum1 - expected) / var.sqrt();
    let p = 2.0 * special::norm_cdf(-z.abs());
    let row = |label: &str, n: f64, sum: f64, e: f64| vec![label.to_string(), num(n), num(sum), num(e)];
    let body = vec![row(&a.0, n1, sum1, expected), row(&b.0, n2, sum2, n2 * (n + 1.0) / 2.0), row("Combined", n, n * (n + 1.0) / 2.0, n * (n + 1.0) / 2.0)];
    ctx.print("\nTwo-sample Wilcoxon rank-sum (Mann-Whitney) test");
    ctx.print(&render(&["Group", "Obs", "Rank sum", "Expected"].map(String::from), &body));
    ctx.print(&format!("    Adjusted variance = {}\n    z = {}\n    Prob > |z| = {}", num(var), fixed(z, 3), fixed(p, 4)));
    ctx.clear_results();
    for (k, v) in [("z", z), ("p", p), ("N_1", n1), ("N_2", n2), ("sum_obs", sum1), ("sum_exp", expected), ("Var_a", var)] {
        ctx.s.r.insert(k.into(), Val::Num(v));
    }
    ctx.table = Some(vec![
        texts(&["group", "obs", "rank sum", "expected"]),
        stats_row(&a.0, &[n1, sum1, expected]),
        stats_row(&b.0, &[n2, sum2, n2 * (n + 1.0) / 2.0]),
        stats_row("z", &[z]),
        stats_row("p", &[p]),
    ]);
    Ok(())
}

/// `kwallis y, by(group)`: the Kruskal-Wallis rank test.
pub fn kwallis(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("by", 2)])?;
    let by = c.option("by", 2).ok_or("kwallis variable, by(group)")?.to_string();
    let sets = split_by(ctx, c, c.body.trim(), &by)?;
    if sets.len() < 2 {
        return Err("kwallis needs at least two groups".into());
    }
    let all: Vec<f64> = sets.iter().flat_map(|s| s.1.iter().copied()).collect();
    let n = all.len() as f64;
    let (rank, ties) = ranks(&all);
    let mut start = 0;
    let mut h = 0.0;
    let mut body = Vec::new();
    let mut result = vec![texts(&["group", "obs", "rank sum"])];
    for (label, v) in &sets {
        let sum: f64 = rank[start..start + v.len()].iter().sum();
        start += v.len();
        h += sum * sum / v.len() as f64;
        body.push(vec![label.clone(), v.len().to_string(), num(sum)]);
        result.push(stats_row(label, &[v.len() as f64, sum]));
    }
    let h = 12.0 / (n * (n + 1.0)) * h - 3.0 * (n + 1.0);
    let adjusted = h / (1.0 - ties / (n * n * n - n));
    let df = (sets.len() - 1) as f64;
    ctx.print("\nKruskal-Wallis equality-of-populations rank test");
    ctx.print(&render(&["Group", "Obs", "Rank sum"].map(String::from), &body));
    ctx.print(&format!("    chi2({}) = {}   Prob = {}", num(df), fixed(h, 3), fixed(chi2_tail(h, df), 4)));
    ctx.print(&format!("    chi2({}) with ties = {}   Prob = {}", num(df), fixed(adjusted, 3), fixed(chi2_tail(adjusted, df), 4)));
    ctx.clear_results();
    for (k, v) in [("chi2", h), ("chi2_adj", adjusted), ("df", df), ("p", chi2_tail(h, df)), ("p_adj", chi2_tail(adjusted, df))] {
        ctx.s.r.insert(k.into(), Val::Num(v));
        result.push(stats_row(k, &[v]));
    }
    ctx.table = Some(result);
    Ok(())
}

/// `signrank x = y` (or a number): the Wilcoxon matched-pairs signed-rank test.
pub fn signrank(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[])?;
    let (left, right) = c.body.split_once('=').ok_or("signrank variable = expression")?;
    let rows = ctx.selection(c)?;
    let difference = format!("({}) - ({})", left.trim(), right.trim_start_matches('=').trim());
    let values = crate::data_cmds::evaluate_rows(ctx, &difference, &rows)?;
    let d: Vec<f64> = values.iter().map(Val::num).collect::<Result<Vec<f64>, _>>()?.into_iter().filter(|v| !v.is_nan()).collect();
    if d.is_empty() {
        return Err("no observations".into());
    }
    let n = d.len() as f64;
    let zeros = d.iter().filter(|v| **v == 0.0).count() as f64;
    let (rank, ties) = ranks(&d.iter().map(|v| v.abs()).collect::<Vec<_>>());
    let sum = |sign: f64| d.iter().zip(&rank).filter(|(v, _)| **v * sign > 0.0).map(|(_, r)| r).sum::<f64>();
    let (positive, negative) = (sum(1.0), sum(-1.0));
    let expected = (n * (n + 1.0) / 2.0 - zeros * (zeros + 1.0) / 2.0) / 2.0;
    // the ties among the zeros are part of the adjustment for zeros
    let zero_ties = zeros * zeros * zeros - zeros;
    let var = (n * (n + 1.0) * (2.0 * n + 1.0) - zeros * (zeros + 1.0) * (2.0 * zeros + 1.0)) / 24.0 - (ties - zero_ties) / 48.0;
    let z = (positive - expected) / var.sqrt();
    let p = 2.0 * special::norm_cdf(-z.abs());
    let count = |sign: f64| d.iter().filter(|v| **v * sign > 0.0).count() as f64;
    let zero_sum = zeros * (zeros + 1.0) / 2.0;
    let rows = [("Positive", count(1.0), positive, expected), ("Negative", count(-1.0), negative, expected), ("Zero", zeros, zero_sum, zero_sum)];
    let body: Vec<Vec<String>> = rows.iter().map(|r| vec![r.0.to_string(), num(r.1), num(r.2), num(r.3)]).collect();
    ctx.print("\nWilcoxon signed-rank test");
    ctx.print(&render(&["Sign", "Obs", "Sum ranks", "Expected"].map(String::from), &body));
    ctx.print(&format!("    Adjusted variance = {}\n    z = {}\n    Prob > |z| = {}", num(var), fixed(z, 3), fixed(p, 4)));
    ctx.clear_results();
    for (k, v) in [("z", z), ("p", p), ("N", n), ("sum_pos", positive), ("sum_neg", negative), ("Var_a", var)] {
        ctx.s.r.insert(k.into(), Val::Num(v));
    }
    let mut result = vec![texts(&["sign", "obs", "sum ranks", "expected"])];
    result.extend(rows.iter().map(|r| stats_row(r.0, &[r.1, r.2, r.3])));
    result.push(stats_row("z", &[z]));
    result.push(stats_row("p", &[p]));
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
        ctx.clear_results();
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
    ctx.clear_results();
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
