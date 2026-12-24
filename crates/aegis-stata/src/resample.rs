//! Commands that run another command many times: `bootstrap`, `jackknife`, `permute`, `simulate`
//! and `statsby`. The random numbers are this program's own, so replicates differ from Stata's
//! even with the same seed; the formulas are the same.

use crate::dataset::{number_value, Column, Dataset, Variable};
use crate::expr::Val;
use crate::matrix::Mat;
use crate::model;
use crate::more_cmds::{dataset_of, save_rows};
use crate::run::{groups, Ctx};
use crate::script::{self, Command};
use crate::table::{fixed, num, render};
use aegis_core::value::Value;
use aegis_stem::special;
use std::sync::Arc;

const MAX_REPS: usize = 100_000;

/// `[exp_list] [, options]: command`
struct Plan {
    /// (name, expression); an empty name is numbered by the command
    list: Vec<(String, String)>,
    options: Command,
    command: String,
}

fn plan(name: &str, text: &str) -> Result<Plan, String> {
    let mut parts = script::split_top(text, ':').into_iter();
    let head = parts.next().unwrap_or_default();
    let command = parts.collect::<Vec<_>>().join(":").trim().to_string();
    if command.is_empty() {
        return Err(format!("{name} needs a command after a colon: {name} ..., options: command"));
    }
    let options = script::command(name, &head)?;
    // `b = r(mean)` is one item however it is spaced
    let mut list = Vec::new();
    let mut words: Vec<String> = Vec::new();
    for w in script::words(&options.body) {
        match words.last_mut() {
            Some(last) if w.starts_with('=') || last.ends_with('=') => last.push_str(&w),
            _ => words.push(w),
        }
    }
    for w in words {
        let named = w.split_once('=').filter(|(n, _)| crate::dataset::valid_name(n).is_ok());
        let (name, exp) = named.map_or((String::new(), w.as_str()), |(n, e)| (n.to_string(), e));
        list.push((name, exp.strip_prefix('(').and_then(|e| e.strip_suffix(')')).unwrap_or(exp).to_string()));
    }
    Ok(Plan { list, options, command })
}

impl Plan {
    fn reps(&self, otherwise: usize) -> Result<usize, String> {
        match self.options.option("reps", 1) {
            Some(r) => r.trim().parse().ok().filter(|r| (1..=MAX_REPS).contains(r)).ok_or_else(|| format!("reps() must be between 1 and {MAX_REPS}")),
            None => Ok(otherwise),
        }
    }

    fn seed(&self, ctx: &mut Ctx) -> Result<(), String> {
        if let Some(s) = self.options.option("seed", 4) {
            ctx.s.rng = aegis_stem::rng::Rng::new(s.trim().parse().map_err(|_| "seed() needs a whole number")?);
        }
        Ok(())
    }

    /// Whether the list is all the coefficients of the model.
    fn coefficients(&self) -> bool {
        self.list.is_empty() || matches!(self.list.as_slice(), [(n, e)] if n.is_empty() && e == "_b")
    }

    /// The listed results after a run of the command: names and values.
    fn collect(&self, ctx: &mut Ctx, prefix: &str) -> Result<Vec<(String, f64)>, String> {
        let mut out = Vec::new();
        let default = [(String::new(), "_b".to_string())];
        let list = if self.list.is_empty() { &default[..] } else { &self.list };
        for (i, (name, exp)) in list.iter().enumerate() {
            if name.is_empty() && matches!(exp.as_str(), "_b" | "_se") {
                match &ctx.s.estimate {
                    Some(est) => {
                        for (k, t) in est.terms.iter().enumerate() {
                            let short = t.name.strip_prefix('_').unwrap_or(&t.name);
                            out.push((format!("{exp}_{short}"), if exp == "_b" { est.b[k] } else { est.v[k][k].max(0.0).sqrt() }));
                        }
                    }
                    // without a model, everything the command returned
                    None if self.list.is_empty() => out.extend(ctx.s.r.iter().filter_map(|(k, v)| v.num().ok().map(|x| (k.clone(), x)))),
                    None => return Err("the command leaves no coefficients".into()),
                }
                continue;
            }
            let value = ctx.evaluate(exp)?.num()?;
            out.push((if name.is_empty() { format!("{prefix}{}", i + 1) } else { name.clone() }, value));
        }
        if out.is_empty() {
            return Err("the command returned nothing to collect; list expressions such as b=r(mean)".into());
        }
        Ok(out)
    }

    fn save(&self, ctx: &mut Ctx, names: &[String], rows: &[Vec<f64>]) -> Result<(), String> {
        let Some(text) = self.options.option("saving", 3) else { return Ok(()) };
        let (file, options) = text.split_once(',').unwrap_or((text, ""));
        let rows = rows.iter().map(|r| r.iter().map(|&x| Val::Num(x)).collect()).collect::<Vec<_>>();
        save_rows(ctx, names, &rows, &script::unquote(file), options.contains("replace"))
    }
}

const COMMON: [(&str, usize); 9] =
    [("reps", 1), ("seed", 4), ("nodots", 5), ("dots", 4), ("saving", 3), ("level", 3), ("noisily", 3), ("nowarn", 5), ("noheader", 5)];

pub fn prefix(ctx: &mut Ctx, name: &str, text: &str) -> Result<(), String> {
    let mut p = plan(name, text)?;
    let mut allowed = COMMON.to_vec();
    match name {
        "bootstrap" => allowed.extend([("cluster", 2), ("idcluster", 4), ("strata", 3), ("size", 2)]),
        "jackknife" => allowed.extend([("cluster", 2), ("eclass", 1), ("rclass", 1)]),
        "permute" => allowed.extend([("left", 2), ("right", 2), ("strata", 3)]),
        "statsby" => allowed.extend([("by", 2), ("clear", 5), ("total", 5)]),
        _ => {}
    }
    p.options.allow(&allowed)?;
    p.seed(ctx)?;
    match name {
        "bootstrap" => bootstrap(ctx, &p),
        "jackknife" => jackknife(ctx, &p),
        "permute" => permute(ctx, &mut p),
        "statsby" => statsby(ctx, &p),
        _ => simulate(ctx, &p),
    }
}

/// `vce(bootstrap, reps(200))` of a model.
pub fn variance_option(ctx: &mut Ctx, c: &Command, text: &str) -> Result<(), String> {
    let (kind, options) = text.split_once(',').unwrap_or((text, ""));
    let name = if kind.trim().starts_with("boot") { "bootstrap" } else { "jackknife" };
    let command = Command { options: c.options.iter().filter(|o| !o.0.starts_with("vce")).cloned().collect(), ..c.clone() };
    prefix(ctx, name, &format!(", {options}: {}", command.text()))
}

/// Runs the command once without output.
fn run_quietly(ctx: &mut Ctx, command: &str) -> Result<(), String> {
    ctx.step()?;
    ctx.quiet += 1;
    let result = ctx.execute(command);
    ctx.quiet -= 1;
    result
}

/// The observations a replicate draws from: those the model used, or all.
fn sample_rows(ctx: &Ctx) -> Vec<usize> {
    let sample = &ctx.s.data.sample;
    let used: Vec<usize> = (0..ctx.s.data.n).filter(|&i| sample.get(i).copied().unwrap_or(false)).collect();
    if used.is_empty() || ctx.s.estimate.is_none() {
        (0..ctx.s.data.n).collect()
    } else {
        used
    }
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

/// What the observed run gives, before the data are changed.
struct Observed {
    names: Vec<String>,
    values: Vec<f64>,
    estimate: Option<model::Estimate>,
}

fn observe(ctx: &mut Ctx, p: &Plan, prefix: &str) -> Result<Observed, String> {
    ctx.ensure_data()?;
    ctx.s.estimate = None;
    ctx.s.data.sample.clear();
    if p.options.has("noisily", 3) {
        ctx.execute(&p.command)?;
    } else {
        run_quietly(ctx, &p.command)?;
    }
    let (names, values) = p.collect(ctx, prefix)?.into_iter().unzip();
    Ok(Observed { names, values, estimate: ctx.s.estimate.clone() })
}

/// Runs the command on a changed dataset; `None` when it fails there.
fn replicate(ctx: &mut Ctx, p: &Plan, data: Dataset, prefix: &str, k: usize) -> Result<Option<Vec<f64>>, String> {
    ctx.s.data = data;
    ctx.s.source = None;
    let result = run_quietly(ctx, &p.command).and_then(|()| p.collect(ctx, prefix));
    ctx.step()?;
    Ok(result.ok().map(|v| v.into_iter().map(|x| x.1).collect::<Vec<_>>()).filter(|v| v.len() == k && v.iter().all(|x| !x.is_nan())))
}

/// Posts the coefficients with a covariance from replicates.
fn finish(ctx: &mut Ctx, p: &Plan, seen: Observed, v: Vec<Vec<f64>>, df: Option<f64>, title: &str, stats: &[(&str, f64)]) -> Result<(), String> {
    let vce = if title.starts_with("Boot") { "Bootstrap" } else { "Jackknife" };
    let est = match seen.estimate {
        Some(est) if p.coefficients() => {
            let mut est = model::Estimate { v, df_r: df, vce: vce.into(), xtx_inv: None, ..est };
            est.stats.retain(|s| !matches!(s.0.as_str(), "F" | "chi2" | "N_clust"));
            est
        }
        _ => model::Estimate { vce: vce.into(), ..model::Estimate::named(&vce.to_lowercase(), "", seen.names, seen.values, v, df) },
    };
    let mut est = est;
    for (k, x) in stats {
        est.stats.retain(|s| s.0 != *k);
        est.stats.push((k.to_string(), *x));
    }
    let rows = sample_rows(ctx);
    let lines: Vec<(String, String)> = stats
        .iter()
        .map(|(k, x)| {
            let name = match *k {
                "N" => "Number of obs",
                "N_reps" => "Replications",
                "N_clust" => "Number of clusters",
                "N_misreps" => "Failed replications",
                other => other,
            };
            (name.to_string(), num(*x))
        })
        .collect();
    model::show_and_post(ctx, est, &rows, title, &lines, &p.options, None)
}

fn covariance(rows: &[Vec<f64>], factor: f64) -> Vec<Vec<f64>> {
    let k = rows[0].len();
    let means: Vec<f64> = (0..k).map(|j| rows.iter().map(|r| r[j]).sum::<f64>() / rows.len() as f64).collect();
    (0..k).map(|a| (0..k).map(|b| factor * rows.iter().map(|r| (r[a] - means[a]) * (r[b] - means[b])).sum::<f64>()).collect()).collect()
}

fn bootstrap(ctx: &mut Ctx, p: &Plan) -> Result<(), String> {
    let reps = p.reps(50)?;
    let seen = observe(ctx, p, "_bs_")?;
    let used = sample_rows(ctx);
    let list = |ctx: &Ctx, name: &str, min: usize| p.options.option(name, min).map(|t| ctx.varlist(t)).transpose();
    let strata = match list(ctx, "strata", 3)? {
        Some(vars) => groups(&ctx.s.data, &vars, &used),
        None => vec![used.clone()],
    };
    let cluster = list(ctx, "cluster", 2)?;
    // what is drawn: observations, or whole clusters, within each stratum
    let units: Vec<Vec<Vec<usize>>> = strata
        .into_iter()
        .map(|rows| match &cluster {
            Some(vars) => groups(&ctx.s.data, vars, &rows),
            None => rows.into_iter().map(|i| vec![i]).collect(),
        })
        .collect();
    let drawn: usize = match p.options.option("size", 2) {
        Some(s) => s.trim().parse().ok().filter(|n| *n > 0).ok_or("size() needs a whole number")?,
        None => usize::MAX,
    };
    let base = ctx.s.data.clone();
    let source = ctx.s.source.clone();
    let mut rows: Vec<Vec<f64>> = Vec::with_capacity(reps);
    let mut failed = 0;
    let mut outcome = Ok(());
    for _ in 0..reps {
        let mut take = Vec::with_capacity(used.len());
        let mut ids = Vec::new();
        let mut next = 0.0;
        for units in &units {
            for _ in 0..units.len().min(drawn) {
                let unit = &units[ctx.s.rng.below(units.len() as u64) as usize];
                next += 1.0;
                take.extend_from_slice(unit);
                ids.resize(take.len(), next);
            }
        }
        let mut data = base.clone();
        data.take_rows(&take);
        if let Some(id) = p.options.option("idcluster", 4) {
            data.vars.retain(|v| v.name != id);
            if let Err(e) = data.add(Variable::new(id, Column::Num(ids))) {
                outcome = Err(e);
                break;
            }
        }
        match replicate(ctx, p, data, "_bs_", seen.values.len()) {
            Ok(Some(v)) => rows.push(v),
            Ok(None) => failed += 1,
            Err(e) => {
                outcome = Err(e);
                break;
            }
        }
    }
    ctx.s.data = base;
    ctx.s.source = source;
    outcome?;
    if rows.len() < 2 {
        return Err("insufficient observations to compute bootstrap standard errors: the command failed on nearly every resample".into());
    }
    let n = rows.len() as f64;
    let v = covariance(&rows, 1.0 / (n - 1.0));
    p.save(ctx, &seen.names, &rows)?;
    let names = match &seen.estimate {
        Some(e) if p.coefficients() => e.terms.iter().map(|t| t.name.clone()).collect(),
        _ => seen.names.clone(),
    };
    let intervals = intervals(&seen.values, &rows, &v, p.options.option("level", 3).and_then(|l| l.parse().ok()).unwrap_or(95.0));
    let mut stats = vec![("N", used.len() as f64), ("N_reps", n)];
    if cluster.is_some() {
        stats.push(("N_clust", units.iter().map(Vec::len).sum::<usize>() as f64));
    }
    if failed > 0 {
        stats.push(("N_misreps", failed as f64));
    }
    finish(ctx, p, seen, v, None, "Bootstrap results", &stats)?;
    for (key, m) in intervals {
        let rows = if m.len() == 2 { vec!["ll".into(), "ul".into()] } else { vec!["r1".into()] };
        ctx.s.e_mat.insert(key.into(), Arc::new(Mat::from_rows(&m).named(rows, names.clone())));
    }
    Ok(())
}

/// Bias and the normal, percentile and bias-corrected limits of each statistic.
fn intervals(seen: &[f64], rows: &[Vec<f64>], v: &[Vec<f64>], level: f64) -> Vec<(&'static str, Vec<Vec<f64>>)> {
    let z = special::norm_inv(0.5 + level / 200.0);
    let tail = (1.0 - level / 100.0) / 2.0;
    let n = rows.len() as f64;
    let mut out = [vec![Vec::new()], vec![Vec::new(), Vec::new()], vec![Vec::new(), Vec::new()], vec![Vec::new(), Vec::new()]];
    for (j, &t) in seen.iter().enumerate() {
        let mut x: Vec<f64> = rows.iter().map(|r| r[j]).collect();
        x.sort_by(f64::total_cmp);
        let at = |p: f64| crate::data_cmds::percentile(&x, 100.0 * p);
        let se = v[j][j].max(0.0).sqrt();
        out[0][0].push(mean(&x) - t);
        out[1][0].push(t - z * se);
        out[1][1].push(t + z * se);
        out[2][0].push(at(tail));
        out[2][1].push(at(1.0 - tail));
        let below = x.iter().filter(|x| **x <= t).count() as f64;
        let z0 = special::norm_inv((below / n).clamp(0.5 / n, 1.0 - 0.5 / n));
        out[3][0].push(at(special::norm_cdf(2.0 * z0 - z)));
        out[3][1].push(at(special::norm_cdf(2.0 * z0 + z)));
    }
    let [bias, normal, percentile, corrected] = out;
    vec![("bias", bias), ("ci_normal", normal), ("ci_percentile", percentile), ("ci_bc", corrected)]
}

/// `estat bootstrap [, all percentile normal bc]`
pub fn estat(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("all", 3), ("percentile", 1), ("normal", 1), ("bc", 2)])?;
    let est = ctx.s.estimate.clone().filter(|e| e.vce == "Bootstrap").ok_or("estat bootstrap follows bootstrap")?;
    let get = |name: &str| ctx.s.e_mat.get(name).cloned().ok_or("the bootstrap results are no longer in memory");
    let bias = get("bias")?;
    let all = c.has("all", 3);
    let mut kinds = Vec::new();
    for (name, min, key, mark) in [("normal", 1, "ci_normal", "(N)"), ("percentile", 1, "ci_percentile", "(P)"), ("bc", 2, "ci_bc", "(BC)")] {
        if all || c.has(name, min) || (key == "ci_bc" && c.options.is_empty()) {
            kinds.push((get(key)?, mark));
        }
    }
    let mut body = Vec::new();
    let mut table = vec![["", "observed", "bias", "std err", "lower", "upper", "kind"].iter().map(|s| Value::text(s.to_string())).collect::<Vec<_>>()];
    for (k, t) in est.terms.iter().enumerate() {
        for (i, (m, mark)) in kinds.iter().enumerate() {
            let numbers = [est.b[k], bias.at(0, k), est.v[k][k].max(0.0).sqrt(), m.at(0, k), m.at(1, k)];
            let mut line = vec![if i == 0 { t.name.clone() } else { String::new() }];
            line.extend(numbers.iter().enumerate().map(|(j, x)| if i > 0 && j < 3 { String::new() } else { num(*x) }));
            line.push(mark.to_string());
            body.push(line);
            table.push(std::iter::once(Value::text(t.name.clone())).chain(numbers.map(number_value)).chain([Value::text(*mark)]).collect());
        }
    }
    let header = ["", "Observed", "Bias", "Std. err.", "lower", "upper", ""].map(String::from);
    ctx.print(&render(&header, &body));
    ctx.print("(N) normal, (P) percentile, (BC) bias-corrected confidence interval");
    ctx.table = Some(table);
    Ok(())
}

fn jackknife(ctx: &mut Ctx, p: &Plan) -> Result<(), String> {
    let seen = observe(ctx, p, "_jk_")?;
    let used = sample_rows(ctx);
    let units: Vec<Vec<usize>> = match p.options.option("cluster", 2) {
        Some(t) => groups(&ctx.s.data, &ctx.varlist(t)?, &used),
        None => used.iter().map(|&i| vec![i]).collect(),
    };
    if units.len() < 2 {
        return Err("insufficient observations".into());
    }
    let base = ctx.s.data.clone();
    let source = ctx.s.source.clone();
    let mut rows = Vec::with_capacity(units.len());
    let mut failed = 0;
    let mut outcome = Ok(());
    for unit in &units {
        let left_out: std::collections::HashSet<usize> = unit.iter().copied().collect();
        let mut data = base.clone();
        data.take_rows(&used.iter().copied().filter(|i| !left_out.contains(i)).collect::<Vec<_>>());
        match replicate(ctx, p, data, "_jk_", seen.values.len()) {
            Ok(Some(v)) => rows.push(v),
            Ok(None) => failed += 1,
            Err(e) => {
                outcome = Err(e);
                break;
            }
        }
    }
    ctx.s.data = base;
    ctx.s.source = source;
    outcome?;
    if rows.len() < 2 {
        return Err("insufficient observations to compute jackknife standard errors".into());
    }
    let n = rows.len() as f64;
    let v = covariance(&rows, (n - 1.0) / n);
    p.save(ctx, &seen.names, &rows)?;
    let mut stats = vec![("N", used.len() as f64), ("N_reps", n)];
    if failed > 0 {
        stats.push(("N_misreps", failed as f64));
    }
    finish(ctx, p, seen, v, Some(n - 1.0), "Jackknife results", &stats)
}

/// `permute x stat=r(...), reps(#): command`
fn permute(ctx: &mut Ctx, p: &mut Plan) -> Result<(), String> {
    ctx.ensure_data()?;
    if p.list.is_empty() {
        return Err("permute variable expressions, reps(#): command".into());
    }
    let (_, var) = p.list.remove(0);
    let var = ctx.s.data.index_of(&var)?;
    let reps = p.reps(100)?;
    let seen = observe(ctx, p, "_pm_")?;
    let used = sample_rows(ctx);
    let strata = match p.options.option("strata", 3) {
        Some(t) => groups(&ctx.s.data, &ctx.varlist(t)?, &used),
        None => vec![used],
    };
    let base = ctx.s.data.clone();
    let source = ctx.s.source.clone();
    let mut rows = Vec::with_capacity(reps);
    let mut outcome = Ok(());
    for _ in 0..reps {
        let mut order: Vec<usize> = (0..base.n).collect();
        for set in &strata {
            let mut mixed = set.clone();
            ctx.s.rng.shuffle(&mut mixed);
            set.iter().zip(mixed).for_each(|(&to, from)| order[to] = from);
        }
        let mut data = base.clone();
        data.vars[var].data = base.vars[var].data.take(&order);
        match replicate(ctx, p, data, "_pm_", seen.values.len()) {
            Ok(Some(v)) => rows.push(v),
            Ok(None) => {}
            Err(e) => {
                outcome = Err(e);
                break;
            }
        }
    }
    ctx.s.data = base;
    ctx.s.source = source;
    outcome?;
    if rows.is_empty() {
        return Err("the command failed on every permutation".into());
    }
    p.save(ctx, &seen.names, &rows)?;
    let n = rows.len() as f64;
    let (left, right) = (p.options.has("left", 2), p.options.has("right", 2));
    let mut body = Vec::new();
    let mut result = vec![["", "T(obs)", "c", "n", "p=c/n", "SE(p)"].iter().map(|s| Value::text(s.to_string())).collect::<Vec<_>>()];
    let mut found = [Vec::new(), Vec::new(), Vec::new()];
    for (j, name) in seen.names.iter().enumerate() {
        let t = seen.values[j];
        // rounding must not hide a tie with the observed value
        let slack = 1e-10 * t.abs().max(1e-300);
        let c = rows
            .iter()
            .filter(|r| match (left, right) {
                (true, _) => r[j] <= t + slack,
                (_, true) => r[j] >= t - slack,
                _ => r[j].abs() >= t.abs() - slack,
            })
            .count() as f64;
        let share = c / n;
        let se = (share * (1.0 - share) / n).sqrt();
        body.push(vec![name.clone(), num(t), num(c), num(n), fixed(share, 4), fixed(se, 4)]);
        result.push(std::iter::once(Value::text(name.clone())).chain([t, c, n, share, se].map(number_value)).collect());
        found[0].push(t);
        found[1].push(c);
        found[2].push(share);
    }
    ctx.print(&format!("\nMonte Carlo permutation results      Number of obs = {}\nPermutations = {}", ctx.s.data.n, rows.len()));
    ctx.print(&render(&["T".into(), "T(obs)".into(), "c".into(), "n".into(), "p=c/n".into(), "SE(p)".into()], &body));
    let sides = if left {
        "T <= T(obs)"
    } else if right {
        "T >= T(obs)"
    } else {
        "|T| >= |T(obs)|"
    };
    ctx.print(&format!("Note: c = #{{{sides}}}"));
    ctx.clear_results();
    for (key, values) in ["b", "c", "p"].into_iter().zip(found) {
        ctx.s.r_mat.insert(key.into(), Arc::new(Mat::from_rows(&[values]).named(vec!["r1".into()], seen.names.clone())));
    }
    ctx.s.r.insert("N".into(), Val::Num(ctx.s.data.n as f64));
    ctx.table = Some(result);
    Ok(())
}

/// `simulate b=r(mean), reps(1000): program`: the data become one row per run.
fn simulate(ctx: &mut Ctx, p: &Plan) -> Result<(), String> {
    let reps = p.reps(100)?;
    let mut names = Vec::new();
    let mut rows: Vec<Vec<f64>> = Vec::with_capacity(reps);
    for _ in 0..reps {
        ctx.s.estimate = None;
        run_quietly(ctx, &p.command)?;
        let found = p.collect(ctx, "_sim_")?;
        if names.is_empty() {
            names = found.iter().map(|f| f.0.clone()).collect();
        }
        if found.len() != names.len() {
            return Err("the command returned a different number of results from run to run".into());
        }
        rows.push(found.into_iter().map(|f| f.1).collect());
    }
    p.save(ctx, &names, &rows)?;
    replace_data(ctx, &names, &rows.iter().map(|r| r.iter().map(|&x| Val::Num(x)).collect()).collect::<Vec<_>>())?;
    ctx.print(&format!("({reps} replications of: {})", p.command));
    Ok(())
}

fn replace_data(ctx: &mut Ctx, names: &[String], rows: &[Vec<Val>]) -> Result<(), String> {
    let names: Vec<String> = names.iter().enumerate().map(|(k, n)| crate::dataset::clean_name(n, k)).collect();
    ctx.s.data = dataset_of(&names, rows)?;
    ctx.s.source = None;
    ctx.s.panel = None;
    ctx.s.time = None;
    ctx.table = None;
    Ok(())
}

/// `statsby b=_b[x], by(g) clear: regress y x`: the data become one row per group.
fn statsby(ctx: &mut Ctx, p: &Plan) -> Result<(), String> {
    ctx.ensure_data()?;
    let by = ctx.varlist(p.options.option("by", 2).ok_or("statsby needs by(varlist)")?)?;
    if !p.options.has("clear", 5) && !p.options.has("saving", 3) {
        return Err("statsby replaces the data: add the option clear".into());
    }
    let all: Vec<usize> = (0..ctx.s.data.n).filter(|&i| by.iter().all(|&v| !ctx.column(v).is_missing(i))).collect();
    let sets = groups(&ctx.s.data, &by, &all);
    let base = ctx.s.data.clone();
    let source = ctx.s.source.clone();
    let mut names: Vec<String> = Vec::new();
    let mut found: Vec<Option<Vec<f64>>> = Vec::new();
    let mut last = String::new();
    let mut outcome = Ok(());
    for set in &sets {
        let mut data = base.clone();
        data.take_rows(set);
        ctx.s.data = data;
        ctx.s.source = None;
        ctx.s.estimate = None;
        let result = run_quietly(ctx, &p.command).and_then(|()| p.collect(ctx, "_stat_"));
        if let Err(e) = ctx.step() {
            outcome = Err(e);
            break;
        }
        found.push(match result {
            Ok(v) => {
                if names.is_empty() {
                    names = v.iter().map(|x| x.0.clone()).collect();
                }
                Some(names.iter().map(|n| v.iter().find(|x| &x.0 == n).map_or(f64::NAN, |x| x.1)).collect())
            }
            Err(e) => {
                last = e;
                None
            }
        });
    }
    ctx.s.data = base;
    ctx.s.source = source;
    outcome?;
    if names.is_empty() {
        return Err(if last.is_empty() { "no observations".into() } else { last });
    }
    let first = |set: &[usize], v: usize| match ctx.column(v) {
        Column::Num(x) => Val::Num(x[set[0]]),
        Column::Str(s) => Val::Str(s[set[0]].clone()),
    };
    let rows: Vec<Vec<Val>> = sets
        .iter()
        .zip(found)
        .map(|(set, stats)| {
            let stats = stats.unwrap_or_else(|| vec![f64::NAN; names.len()]);
            by.iter().map(|&v| first(set, v)).chain(stats.into_iter().map(Val::Num)).collect()
        })
        .collect();
    let columns: Vec<String> = by.iter().map(|&v| ctx.s.data.vars[v].name.clone()).chain(names).collect();
    if let Some(text) = p.options.option("saving", 3) {
        let (file, options) = text.split_once(',').unwrap_or((text, ""));
        save_rows(ctx, &columns, &rows, &script::unquote(file), options.contains("replace"))?;
    }
    if p.options.has("clear", 5) {
        // the groups keep their labels and formats
        let kept: Vec<Variable> = by.iter().map(|&v| ctx.s.data.vars[v].clone()).collect();
        let labels = ctx.s.data.value_labels.clone();
        replace_data(ctx, &columns, &rows)?;
        ctx.s.data.value_labels = labels;
        for (new, old) in ctx.s.data.vars.iter_mut().zip(kept) {
            *new = Variable { name: new.name.clone(), data: new.data.clone(), column: None, ..old };
        }
    }
    ctx.print(&format!("({} groups)", rows.len()));
    Ok(())
}
