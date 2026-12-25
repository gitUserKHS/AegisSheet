//! Commands that look at variables one by one or in pairs: `codebook`, `inspect`, `tab1`, `tab2`,
//! `spearman`, `ktau`.

use crate::data_cmds::{percentile, sorted_present, statistic};
use crate::dataset::{number_value, Column};
use crate::expr::t_tail;
use crate::matrix::Mat;
use crate::more_cmds::results;
use crate::run::{groups, Ctx};
use crate::script::Command;
use crate::stat_cmds::{correlation, ranks, tabulate};
use crate::table::{fixed, general, num, render};
use aegis_core::value::Value;
use aegis_stem::special;
use std::sync::Arc;

const MAX_PAIRED: usize = 20_000;

/// `codebook [varlist] [, compact]`
pub fn codebook(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("compact", 1), ("tabulate", 1), ("header", 1), ("notes", 1), ("problems", 1), ("detail", 1), ("mv", 1), ("all", 1)])?;
    let vars = ctx.varlist_or_all(&c.body)?;
    let rows = ctx.selection(c)?;
    let few: usize = c.option("tabulate", 1).filter(|t| !t.is_empty()).map_or(Ok(9), |t| t.parse().map_err(|_| "tabulate() needs a number"))?;
    let compact = c.has("compact", 1);
    let heading = ["Variable", "Obs", "Unique", "Mean", "Min", "Max", "Label"];
    let mut body = Vec::new();
    let mut table = vec![heading.iter().map(|h| Value::text(*h)).collect::<Vec<_>>()];
    let mut text = String::new();
    for v in vars {
        ctx.step()?;
        let used: Vec<usize> = rows.iter().copied().filter(|&i| !ctx.column(v).is_missing(i)).collect();
        let sets = groups(&ctx.s.data, &[v], &used);
        let var = &ctx.s.data.vars[v];
        let numbers = match &var.data {
            Column::Num(x) => Some(sorted_present(used.iter().map(|&i| x[i]))),
            Column::Str(_) => None,
        };
        let (mean, min, max) = match &numbers {
            Some(x) if !x.is_empty() => (statistic("mean", x)?, x[0], x[x.len() - 1]),
            _ => (f64::NAN, f64::NAN, f64::NAN),
        };
        let shown = |x: f64| if numbers.is_some() { num(x) } else { ".".into() };
        body.push(vec![var.name.clone(), used.len().to_string(), sets.len().to_string(), shown(mean), shown(min), shown(max), var.label.clone()]);
        let mut line = vec![Value::text(var.name.clone())];
        line.extend([used.len() as f64, sets.len() as f64, mean, min, max].map(number_value));
        line.push(Value::text(var.label.clone()));
        table.push(line);
        if compact {
            continue;
        }
        let label = if var.label.is_empty() { "(unlabeled)" } else { &var.label };
        text.push_str(&format!("\n{}\n{}    {label}\n{}\n", "-".repeat(78), var.name, "-".repeat(78)));
        let mut row = |name: &str, value: String| text.push_str(&format!("{name:>24}:  {value}\n"));
        let absent = rows.len() - used.len();
        match &numbers {
            Some(x) => {
                row("Type", format!("Numeric ({})", crate::data_cmds::storage_type(&var.data)));
                if !var.value_label.is_empty() {
                    row("Label", var.value_label.clone());
                }
                if !x.is_empty() {
                    let written = |i: usize| ctx.s.data.display(v, i);
                    row(
                        "Range",
                        format!(
                            "[{},{}]",
                            if var.is_date() { written(sets[0][0]) } else { num(min) },
                            if var.is_date() { written(sets[sets.len() - 1][0]) } else { num(max) }
                        ),
                    );
                    // the largest power of ten every value is a multiple of
                    let units =
                        (-6..=9).rev().map(|p| 10f64.powi(p)).find(|u| x.iter().all(|x| ((x / u) - (x / u).round()).abs() < 1e-7 * (x / u).abs().max(1.0)));
                    row("Units", units.map_or_else(|| "none".into(), |u| general(u, 12)));
                }
                row("Unique values", sets.len().to_string());
                row("Missing .", format!("{absent}/{}", rows.len()));
                if sets.len() <= few {
                    let list: Vec<String> = sets.iter().map(|s| format!("{:>10}  {}", s.len(), ctx.s.data.display(v, s[0]))).collect();
                    row("Tabulation", format!("{:>10}  Value\n{:27}{}", "Freq.", "", list.join(&format!("\n{:27}", ""))));
                } else {
                    row("Mean", num(mean));
                    row("Std. dev.", num(statistic("sd", x)?));
                    let points: Vec<String> = [10.0, 25.0, 50.0, 75.0, 90.0].iter().map(|p| format!("{p}%: {}", num(percentile(x, *p)))).collect();
                    row("Percentiles", points.join("   "));
                }
            }
            None => {
                row("Type", format!("String ({})", crate::data_cmds::storage_type(&var.data)));
                row("Unique values", sets.len().to_string());
                row("Missing \"\"", format!("{absent}/{}", rows.len()));
                if sets.len() <= few {
                    let list: Vec<String> = sets.iter().map(|s| format!("{:>10}  \"{}\"", s.len(), ctx.s.data.display(v, s[0]))).collect();
                    row("Tabulation", format!("{:>10}  Value\n{:27}{}", "Freq.", "", list.join(&format!("\n{:27}", ""))));
                } else {
                    let examples: Vec<String> =
                        (1..=4).map(|k| format!("\"{}\"", ctx.s.data.display(v, used[(used.len() * k / 5).min(used.len() - 1)]))).collect();
                    row("Examples", examples.join(", "));
                }
            }
        }
    }
    if compact {
        ctx.print(&render(&heading.map(String::from), &body));
    } else {
        ctx.print(&text);
    }
    ctx.table = Some(table);
    Ok(())
}

/// `inspect varlist`: signs, whole numbers and distinct values.
pub fn inspect(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[])?;
    let vars = ctx.numeric_list(&c.body)?;
    let rows = ctx.selection(c)?;
    let mut table = vec![["variable", "negative", "zero", "positive", "total", "missing", "integers", "nonintegers", "unique"].map(Value::text).to_vec()];
    for v in vars {
        let x: Vec<f64> = {
            let all = ctx.s.data.vars[v].numbers()?;
            sorted_present(rows.iter().map(|&i| all[i]))
        };
        let name = ctx.s.data.vars[v].name.clone();
        let count = |f: &dyn Fn(f64) -> bool| x.iter().filter(|v| f(**v)).count();
        let (negative, zero) = (count(&|v| v < 0.0), count(&|v| v == 0.0));
        let positive = x.len() - negative - zero;
        let (low, high) = (count(&|v| v < 0.0 && v.fract() == 0.0), count(&|v| v > 0.0 && v.fract() == 0.0));
        let absent = rows.len() - x.len();
        let mut distinct = x.clone();
        distinct.dedup();
        let line =
            |label: &str, total: usize, integers: usize| vec![label.to_string(), total.to_string(), integers.to_string(), (total - integers).to_string()];
        let body = vec![
            line("Negative", negative, low),
            line("Zero", zero, zero),
            line("Positive", positive, high),
            Vec::new(),
            line("Total", x.len(), low + zero + high),
            vec!["Missing".into(), absent.to_string()],
        ];
        ctx.print(&format!("\n{name}:  Number of observations = {}", rows.len()));
        ctx.print(&render(&["", "Total", "Integers", "Nonintegers"].map(String::from), &body));
        ctx.print(&format!("({} unique values)", distinct.len()));
        let whole = low + zero + high;
        let mut line = vec![Value::text(name)];
        line.extend([negative, zero, positive, x.len(), absent, whole, x.len() - whole, distinct.len()].map(|k| Value::int(k as i64)));
        table.push(line);
        results(
            ctx,
            &[
                ("N", x.len() as f64),
                ("N_neg", negative as f64),
                ("N_0", zero as f64),
                ("N_pos", positive as f64),
                ("N_negint", low as f64),
                ("N_posint", high as f64),
                ("N_unique", distinct.len() as f64),
                ("N_undoc", 0.0),
            ],
        );
    }
    ctx.table = Some(table);
    Ok(())
}

/// `tab1 varlist` (a table of each variable) and `tab2 varlist` (a table of each pair).
pub fn tables(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let vars = ctx.varlist(&c.body)?;
    let names: Vec<String> = vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect();
    let bodies: Vec<String> = if c.name == "tab1" {
        names.clone()
    } else {
        names.iter().enumerate().flat_map(|(i, a)| names[i + 1..].iter().map(move |b| format!("{a} {b}"))).collect()
    };
    if bodies.is_empty() {
        return Err(format!("{} needs {}", c.name, if c.name == "tab1" { "variables" } else { "at least two variables" }));
    }
    let mut table = Vec::new();
    for body in bodies {
        ctx.print(&format!("\n-> tabulation of {}", body.replace(' ', " by ")));
        tabulate(ctx, &Command { name: "tabulate".into(), body, ..c.clone() })?;
        table.extend(ctx.table.take().unwrap_or_default());
    }
    ctx.table = Some(table);
    Ok(())
}

/// Observations where all of `vars` are present, and their values.
fn complete(ctx: &mut Ctx, c: &Command, vars: &[usize]) -> Result<(Vec<usize>, Vec<Vec<f64>>), String> {
    let mut rows = ctx.selection(c)?;
    rows.retain(|&i| vars.iter().all(|&v| !ctx.column(v).is_missing(i)));
    if rows.len() < 2 {
        return Err("no observations".into());
    }
    let mut columns = Vec::new();
    for &v in vars {
        let x = ctx.s.data.vars[v].numbers()?;
        columns.push(rows.iter().map(|&i| x[i]).collect());
    }
    Ok((rows, columns))
}

/// Prints one lower triangle per statistic and stores the last pair and the matrices.
fn show_pairs(ctx: &mut Ctx, names: &[String], wanted: &[(&str, &str, &[Vec<f64>])]) {
    let mut table = Vec::new();
    for (title, matrix, values) in wanted {
        let mut header = vec![title.to_string()];
        header.extend(names.iter().cloned());
        let body: Vec<Vec<String>> =
            (0..names.len()).map(|i| std::iter::once(names[i].clone()).chain((0..=i).map(|j| fixed(values[i][j], 4))).collect()).collect();
        ctx.print(&render(&header, &body));
        table.push(header.iter().map(|h| Value::text(h.clone())).collect());
        table.extend(
            (0..names.len()).map(|i| std::iter::once(Value::text(names[i].clone())).chain((0..=i).map(|j| number_value(values[i][j]))).collect::<Vec<_>>()),
        );
        ctx.s.r_mat.insert(matrix.to_string(), Arc::new(Mat::from_rows(values).named(names.to_vec(), names.to_vec())));
    }
    ctx.table = Some(table);
}

/// `spearman [varlist] [, stats(rho obs p) pw star(#) bonferroni]`: rank correlations.
pub fn spearman(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("stats", 2), ("pw", 2), ("star", 3), ("bonferroni", 1), ("matrix", 6), ("print", 1)])?;
    let vars = ctx.numeric_list(&c.body)?;
    if !(2..=100).contains(&vars.len()) {
        return Err("spearman needs from 2 to 100 variables".into());
    }
    let names: Vec<String> = vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect();
    let k = vars.len();
    let tests = if c.has("bonferroni", 1) { (k * (k - 1) / 2) as f64 } else { 1.0 };
    let (mut rho, mut p, mut obs) = (vec![vec![1.0; k]; k], vec![vec![f64::NAN; k]; k], vec![vec![0.0; k]; k]);
    let listwise = if c.has("pw", 2) { None } else { Some(complete(ctx, c, &vars)?.1) };
    for i in 0..k {
        for j in 0..=i {
            let pair = match &listwise {
                Some(columns) => vec![columns[i].clone(), columns[j].clone()],
                None => complete(ctx, c, &[vars[i], vars[j]])?.1,
            };
            let n = pair[0].len();
            let r = correlation(&ranks(&pair[0]).0, &ranks(&pair[1]).0, &(0..n).collect::<Vec<_>>()).0;
            let t = r * ((n as f64 - 2.0) / (1.0 - r * r).max(1e-300)).sqrt();
            let tail = if i == j || n < 3 { f64::NAN } else { (2.0 * t_tail(t.abs(), n as f64 - 2.0) * tests).min(1.0) };
            for (a, b) in [(i, j), (j, i)] {
                (rho[a][b], p[a][b], obs[a][b]) = (if i == j { 1.0 } else { r }, tail, n as f64);
            }
        }
    }
    let (n, last_rho, last_p) = (obs[1][0], rho[1][0], p[1][0]);
    results(ctx, &[("N", n), ("rho", last_rho), ("p", last_p)]);
    if k == 2 {
        ctx.print(&format!(
            "\nNumber of observations = {n}\n        Spearman's rho = {}\n\nTest of H0: {} and {} are independent\n    Prob > |t| = {}",
            fixed(last_rho, 4),
            names[0],
            names[1],
            fixed(last_p, 4)
        ));
        ctx.table = Some([("obs", n), ("rho", last_rho), ("p", last_p)].iter().map(|(k, v)| vec![Value::text(*k), number_value(*v)]).collect());
        return Ok(());
    }
    let stats = c.option("stats", 2).unwrap_or("rho").to_string();
    let mut wanted: Vec<(&str, &str, &[Vec<f64>])> = Vec::new();
    for word in stats.split_whitespace() {
        wanted.push(match word {
            "rho" => ("rho", "Rho", &rho),
            "p" => ("p", "P", &p),
            "obs" => ("obs", "Nobs", &obs),
            other => return Err(format!("stats({other}) is not supported (rho, p, obs)")),
        });
    }
    show_pairs(ctx, &names, &wanted);
    Ok(())
}

struct Kendall {
    a: f64,
    b: f64,
    score: f64,
    se: f64,
    p: f64,
}

/// Kendall's score with its variance corrected for ties, and the test with a continuity correction.
fn kendall(ctx: &mut Ctx, x: &[f64], y: &[f64]) -> Result<Kendall, String> {
    let n = x.len();
    let mut score = 0i64;
    for i in 1..n {
        if i % 256 == 0 {
            ctx.step()?;
        }
        score += (0..i).map(|j| i64::from(((x[i] > x[j]) as i8 - (x[i] < x[j]) as i8) * ((y[i] > y[j]) as i8 - (y[i] < y[j]) as i8))).sum::<i64>();
    }
    let score = score as f64;
    let m = n as f64;
    let ties = |v: &[f64]| -> [f64; 3] {
        let sorted = sorted_present(v.iter().copied());
        let mut out = [0.0; 3];
        let mut i = 0;
        while i < sorted.len() {
            let t = sorted[i..].partition_point(|v| *v == sorted[i]);
            let f = t as f64;
            out[0] += f * (f - 1.0);
            out[1] += f * (f - 1.0) * (f - 2.0);
            out[2] += f * (f - 1.0) * (2.0 * f + 5.0);
            i += t.max(1);
        }
        out
    };
    let (u, v) = (ties(x), ties(y));
    let pairs = m * (m - 1.0);
    let mut variance = (pairs * (2.0 * m + 5.0) - u[2] - v[2]) / 18.0 + u[0] * v[0] / (2.0 * pairs);
    if n > 2 {
        variance += u[1] * v[1] / (9.0 * pairs * (m - 2.0));
    }
    let se = variance.sqrt();
    let z = if score == 0.0 { 0.0 } else { (score.abs() - 1.0) / se };
    Ok(Kendall { a: 2.0 * score / pairs, b: 2.0 * score / ((pairs - u[0]) * (pairs - v[0])).sqrt(), score, se, p: 2.0 * special::norm_cdf(-z) })
}

/// `ktau [varlist] [, stats(taua taub score se obs p) pw]`: Kendall's rank correlations.
pub fn ktau(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("stats", 2), ("pw", 2), ("star", 3), ("bonferroni", 1), ("print", 1)])?;
    let vars = ctx.numeric_list(&c.body)?;
    if !(2..=30).contains(&vars.len()) {
        return Err("ktau needs from 2 to 30 variables".into());
    }
    let names: Vec<String> = vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect();
    let k = vars.len();
    let tests = if c.has("bonferroni", 1) { (k * (k - 1) / 2) as f64 } else { 1.0 };
    let listwise = if c.has("pw", 2) { None } else { Some(complete(ctx, c, &vars)?.1) };
    // tau-a, tau-b, score, se, p, observations
    let mut all = vec![vec![vec![f64::NAN; k]; k]; 6];
    for i in 0..k {
        for j in 0..=i {
            let pair = match &listwise {
                Some(columns) => vec![columns[i].clone(), columns[j].clone()],
                None => complete(ctx, c, &[vars[i], vars[j]])?.1,
            };
            if pair[0].len() > MAX_PAIRED {
                return Err(format!("ktau compares every pair of observations and takes at most {MAX_PAIRED} of them; spearman has no such limit"));
            }
            let r = kendall(ctx, &pair[0], &pair[1])?;
            let values = [r.a, r.b, r.score, r.se, if i == j { f64::NAN } else { (r.p * tests).min(1.0) }, pair[0].len() as f64];
            for (m, v) in all.iter_mut().zip(values) {
                m[i][j] = v;
                m[j][i] = v;
            }
        }
    }
    let at = |s: usize| all[s][1][0];
    results(ctx, &[("N", at(5)), ("tau_a", at(0)), ("tau_b", at(1)), ("score", at(2)), ("se_score", at(3)), ("p", at(4))]);
    if k == 2 {
        let lines = [
            ("Number of observations", num(at(5))),
            ("Kendall's tau-a", fixed(at(0), 4)),
            ("Kendall's tau-b", fixed(at(1), 4)),
            ("Kendall's score", num(at(2))),
            ("SE of score", fixed(at(3), 3)),
        ];
        let mut text = String::from("\n");
        lines.iter().for_each(|(k, v)| text.push_str(&format!("{k:>24} = {v:>10}\n")));
        text.push_str(&format!("\nTest of H0: {} and {} are independent\n    Prob > |z| = {}  (continuity corrected)", names[0], names[1], fixed(at(4), 4)));
        ctx.print(&text);
        let rows = [("obs", at(5)), ("tau-a", at(0)), ("tau-b", at(1)), ("score", at(2)), ("se", at(3)), ("p", at(4))];
        ctx.table = Some(rows.iter().map(|(k, v)| vec![Value::text(*k), number_value(*v)]).collect());
        return Ok(());
    }
    let stats = c.option("stats", 2).unwrap_or("taub").to_string();
    let mut wanted: Vec<(&str, &str, &[Vec<f64>])> = Vec::new();
    for word in stats.split_whitespace() {
        wanted.push(match word {
            "taua" => ("tau-a", "Tau_a", &all[0]),
            "taub" => ("tau-b", "Tau_b", &all[1]),
            "score" => ("score", "Score", &all[2]),
            "se" => ("se", "Se_Score", &all[3]),
            "p" => ("p", "P", &all[4]),
            "obs" => ("obs", "Nobs", &all[5]),
            other => return Err(format!("stats({other}) is not supported (taua, taub, score, se, p, obs)")),
        });
    }
    show_pairs(ctx, &names, &wanted);
    Ok(())
}
