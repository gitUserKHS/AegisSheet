//! Commands people reach for after the basics: `levelsof`, `isid`, `misstable`, `centile`,
//! `winsor2`, `contract`, `cumul`, `xtsum`, `table`, `sdtest`, `prtest`, `swilk`, `sktest`,
//! `roctab`, `tempvar`.

use crate::data_cmds::{percentile, sorted_present, statistic};
use crate::dataset::{number_value, valid_name, Column, Dataset, Variable};
use crate::expr::{chi2_tail, f_tail, Val};
use crate::run::{groups, macro_number, numlist, Ctx};
use crate::script::{self, Command};
use crate::table::{fixed, format_number, general, num, render};
use aegis_core::value::Value;
use aegis_stem::special;

fn row_of(label: &str, values: &[f64]) -> Vec<Value> {
    std::iter::once(Value::text(label)).chain(values.iter().map(|&x| number_value(x))).collect()
}

fn heading(names: &[&str]) -> Vec<Value> {
    names.iter().map(|s| Value::text(s.to_string())).collect()
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

/// Replaces `r()`.
pub fn results(ctx: &mut Ctx, values: &[(&str, f64)]) {
    ctx.clear_results();
    for (name, value) in values {
        ctx.s.r.insert((*name).to_string(), Val::Num(*value));
    }
}

fn upper_normal(z: f64) -> f64 {
    special::norm_cdf(-z)
}

fn present(ctx: &Ctx, var: usize, rows: &[usize]) -> Result<Vec<f64>, String> {
    let x = ctx.s.data.vars[var].numbers()?;
    Ok(sorted_present(rows.iter().map(|&i| x[i])))
}

// ---- looking at the data ------------------------------------------------------------------------

pub fn levelsof(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("local", 1), ("clean", 1), ("separate", 1), ("missing", 1)])?;
    let var = ctx.s.data.index_of(c.body.trim())?;
    let mut rows = ctx.selection(c)?;
    if !c.has("missing", 1) {
        rows.retain(|&i| !ctx.column(var).is_missing(i));
    }
    let levels = groups(&ctx.s.data, &[var], &rows);
    let clean = c.has("clean", 1);
    let shown: Vec<String> = levels
        .iter()
        .map(|set| match ctx.column(var) {
            Column::Num(x) => macro_number(x[set[0]]),
            Column::Str(s) if clean => s[set[0]].clone(),
            Column::Str(s) => format!("`\"{}\"'", s[set[0]]),
        })
        .collect();
    let separator = c.option("separate", 1).map_or_else(|| " ".to_string(), script::unquote);
    let text = shown.join(&separator);
    if text.len() > 90_000 {
        return Err(format!("{} has too many distinct values for a list", ctx.s.data.vars[var].name));
    }
    ctx.print(&text);
    let mut result = vec![vec![Value::text(ctx.s.data.vars[var].name.clone())]];
    result.extend(levels.iter().map(|set| {
        vec![match ctx.column(var) {
            Column::Num(x) => number_value(x[set[0]]),
            Column::Str(s) => Value::text(s[set[0]].clone()),
        }]
    }));
    results(ctx, &[("r", levels.len() as f64), ("N", rows.len() as f64)]);
    ctx.s.r.insert("levels".into(), Val::Str(text.clone()));
    if let Some(name) = c.option("local", 1) {
        if name.is_empty() {
            return Err("levelsof: local(name)".into());
        }
        ctx.s.locals.insert(name.to_string(), text);
    }
    ctx.table = Some(result);
    Ok(())
}

/// `ds [varlist] [, not has(type numeric)]`: names of variables, also in `r(varlist)`
pub fn ds(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("not", 3), ("has", 3), ("varwidth", 8), ("alpha", 1)])?;
    let mut vars = ctx.varlist_or_all(&c.body)?;
    if let Some(what) = c.option("has", 3) {
        let ("type", kind) = what.trim().split_once(char::is_whitespace).unwrap_or((what, "")) else {
            return Err("ds: only has(type numeric|string) is supported".into());
        };
        let string = match kind.trim() {
            "string" => true,
            "numeric" => false,
            other => return Err(format!("ds: has(type {other}) is not supported (numeric, string)")),
        };
        vars.retain(|&v| (ctx.column(v).is_string() == string) != c.has("not", 3));
    } else if c.has("not", 3) {
        vars = (0..ctx.s.data.vars.len()).filter(|v| !vars.contains(v)).collect();
    }
    let mut names: Vec<String> = vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect();
    ctx.clear_results();
    ctx.s.r.insert("varlist".into(), Val::Str(names.join(" ")));
    if c.has("alpha", 1) {
        names.sort();
    }
    let wide = names.iter().map(|n| crate::table::width(n)).max().unwrap_or(0) + 2;
    let lines: Vec<String> =
        names.chunks((80 / wide).max(1)).map(|l| l.iter().map(|n| crate::table::pad_right(n, wide)).collect::<String>().trim_end().to_string()).collect();
    ctx.print(&lines.join("\n"));
    ctx.table = Some(names.into_iter().map(|n| vec![Value::text(n)]).collect());
    Ok(())
}

/// `unab name : varlist`: full names of abbreviated variables, in a macro
pub fn unab(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let (name, list) = c.body.split_once(':').ok_or("unab name : varlist")?;
    let names: Vec<String> = ctx.varlist(list)?.into_iter().map(|v| ctx.s.data.vars[v].name.clone()).collect();
    ctx.s.locals.insert(name.trim().to_string(), names.join(" "));
    Ok(())
}

pub fn isid(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("missok", 1), ("sort", 1)])?;
    let vars = ctx.varlist(&c.body)?;
    if vars.is_empty() {
        return Err("isid needs variables".into());
    }
    let rows = ctx.selection(c)?;
    if !c.has("missok", 1) {
        if let Some(&v) = vars.iter().find(|&&v| rows.iter().any(|&i| ctx.column(v).is_missing(i))) {
            return Err(format!("variable {} should never be missing", ctx.s.data.vars[v].name));
        }
    }
    let sets = groups(&ctx.s.data, &vars, &rows);
    if let Some(repeated) = sets.iter().find(|s| s.len() > 1) {
        let names: Vec<&str> = vars.iter().map(|&v| ctx.s.data.vars[v].name.as_str()).collect();
        let example: Vec<String> = vars.iter().map(|&v| ctx.s.data.display(v, repeated[0])).collect();
        return Err(format!(
            "{} {} not uniquely identify the observations ({} distinct values in {} observations; {} appears {} times)",
            names.join(" "),
            if names.len() == 1 { "does" } else { "do" },
            sets.len(),
            rows.len(),
            example.join(" "),
            repeated.len()
        ));
    }
    if c.has("sort", 1) {
        let keys: Vec<(usize, bool)> = vars.iter().map(|&v| (v, false)).collect();
        crate::data_cmds::sort_by(&mut ctx.s.data, &keys);
    }
    Ok(())
}

pub fn misstable(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("all", 3)])?;
    let words = script::words(&c.body);
    let (what, list) = words.split_first().ok_or("misstable summarize [varlist]")?;
    if !script::matches_abbrev(what, "summarize", 3) {
        return Err(format!("misstable {what} is not supported (summarize)"));
    }
    let vars = ctx.varlist_or_all(&list.join(" "))?;
    let rows = ctx.selection(c)?;
    let mut body = Vec::new();
    let mut result = vec![heading(&["variable", "missing", "present", "distinct", "min", "max"])];
    let mut missing_total = 0;
    for v in vars {
        let missing = rows.iter().filter(|&&i| ctx.column(v).is_missing(i)).count();
        if missing == 0 && !c.has("all", 3) {
            continue;
        }
        missing_total += missing;
        let used: Vec<usize> = rows.iter().copied().filter(|&i| !ctx.column(v).is_missing(i)).collect();
        let distinct = groups(&ctx.s.data, &[v], &used).len();
        let name = ctx.s.data.vars[v].name.clone();
        let (low, high) = match ctx.column(v) {
            Column::Num(_) => {
                let x = present(ctx, v, &rows)?;
                (x.first().copied().unwrap_or(f64::NAN), x.last().copied().unwrap_or(f64::NAN))
            }
            Column::Str(_) => (f64::NAN, f64::NAN),
        };
        body.push(vec![name.clone(), missing.to_string(), used.len().to_string(), distinct.to_string(), num(low), num(high)]);
        result.push(row_of(&name, &[missing as f64, used.len() as f64, distinct as f64, low, high]));
    }
    if body.is_empty() {
        ctx.print("(variables nonmissing or string)");
    } else {
        ctx.print(&render(&strings(&["Variable", "Obs=.", "Obs<.", "Unique", "Min", "Max"]), &body));
    }
    results(ctx, &[("N", rows.len() as f64), ("N_miss", missing_total as f64), ("K_miss", body.len() as f64)]);
    ctx.table = Some(result);
    Ok(())
}

pub fn centile(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("centile", 1)])?;
    let points = numlist(c.option("centile", 1).unwrap_or("50"))?;
    if points.is_empty() || points.iter().any(|p| !(0.0..=100.0).contains(p)) {
        return Err("centile() must be between 0 and 100".into());
    }
    let vars = ctx.numeric_list(&c.body)?;
    let rows = ctx.selection(c)?;
    let mut body = Vec::new();
    let mut result = vec![heading(&["variable", "obs", "percentile", "centile"])];
    ctx.clear_results();
    for v in vars {
        let x = present(ctx, v, &rows)?;
        let name = ctx.s.data.vars[v].name.clone();
        for (k, &p) in points.iter().enumerate() {
            // interpolates between the neighbours of rank (n+1)p/100
            let rank = (x.len() + 1) as f64 * p / 100.0;
            let at = rank.floor();
            let value = match (at as usize, x.len()) {
                (_, 0) => f64::NAN,
                (0, _) => x[0],
                (i, n) if i >= n => x[n - 1],
                (i, _) => x[i - 1] + (rank - at) * (x[i] - x[i - 1]),
            };
            body.push(vec![name.clone(), x.len().to_string(), num(p), num(value)]);
            result.push(row_of(&name, &[x.len() as f64, p, value]));
            ctx.s.r.insert(format!("c_{}", k + 1), Val::Num(value));
        }
        ctx.s.r.insert("N".into(), Val::Num(x.len() as f64));
    }
    ctx.s.r.insert("n_cent".into(), Val::Num(points.len() as f64));
    ctx.print(&render(&strings(&["Variable", "Obs", "Percentile", "Centile"]), &body));
    ctx.table = Some(result);
    Ok(())
}

pub fn xtsum(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("i", 1)])?;
    let panel = match c.option("i", 1) {
        Some(p) => ctx.s.data.index_of(p)?,
        None => ctx.s.data.index_of(ctx.s.panel.as_deref().ok_or("xtsum needs xtset panelvar first")?)?,
    };
    let vars = ctx.numeric_list(&c.body)?;
    let rows = ctx.selection(c)?;
    let mut body: Vec<Vec<String>> = Vec::new();
    let mut result = vec![heading(&["variable", "part", "mean", "sd", "min", "max", "observations"])];
    for v in vars {
        let name = ctx.s.data.vars[v].name.clone();
        let used: Vec<usize> = rows.iter().copied().filter(|&i| !ctx.column(v).is_missing(i) && !ctx.column(panel).is_missing(i)).collect();
        if used.is_empty() {
            return Err(format!("no observations of {name}"));
        }
        let sets = groups(&ctx.s.data, &[panel], &used);
        let x = ctx.s.data.vars[v].numbers()?;
        let all = sorted_present(used.iter().map(|&i| x[i]));
        let mean = statistic("mean", &all)?;
        let means: Vec<f64> = sets.iter().map(|s| s.iter().map(|&i| x[i]).sum::<f64>() / s.len() as f64).collect();
        let within = sorted_present(sets.iter().zip(&means).flat_map(|(s, m)| s.iter().map(move |&i| x[i] - m + mean)));
        let between = sorted_present(means.iter().copied());
        let mut parts = Vec::new();
        for (part, values, size) in
            [("overall", &all, all.len() as f64), ("between", &between, sets.len() as f64), ("within", &within, all.len() as f64 / sets.len() as f64)]
        {
            let (sd, low, high) = (statistic("sd", values)?, values[0], values[values.len() - 1]);
            parts.push((part, sd, low, high, size));
        }
        if !body.is_empty() {
            body.push(Vec::new());
        }
        let letters = ["N", "n", if sets.iter().all(|s| s.len() == sets[0].len()) { "T" } else { "T-bar" }];
        for (k, (part, sd, low, high, size)) in parts.iter().enumerate() {
            body.push(vec![
                if k == 0 { name.clone() } else { String::new() },
                (*part).into(),
                if k == 0 { num(mean) } else { String::new() },
                num(*sd),
                num(*low),
                num(*high),
                format!("{} = {}", letters[k], num(*size)),
            ]);
            let mut line = vec![Value::text(name.clone()), Value::text(*part)];
            line.extend([if k == 0 { mean } else { f64::NAN }, *sd, *low, *high, *size].map(number_value));
            result.push(line);
        }
        results(
            ctx,
            &[
                ("N", all.len() as f64),
                ("n", sets.len() as f64),
                ("mean", mean),
                ("sd", parts[0].1),
                ("sd_b", parts[1].1),
                ("sd_w", parts[2].1),
                ("Tbar", parts[2].4),
            ],
        );
    }
    ctx.print(&render(&strings(&["Variable", "", "Mean", "Std. dev.", "Min", "Max", "Observations"]), &body));
    ctx.table = Some(result);
    Ok(())
}

/// `table (rows) (columns), statistic(mean x)`; the older `contents(mean x)` works as well.
pub fn table(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("statistic", 4), ("contents", 1), ("nototals", 7), ("nformat", 7), ("format", 1), ("row", 3), ("column", 3)])?;
    let mut sides: Vec<Vec<usize>> = Vec::new();
    for word in script::words(&c.body) {
        let list = word.strip_prefix('(').and_then(|w| w.strip_suffix(')')).unwrap_or(&word).to_string();
        if list.trim() == "result" || list.trim().is_empty() {
            continue;
        }
        sides.push(ctx.varlist(&list)?);
    }
    if sides.is_empty() || sides.len() > 2 {
        return Err("table (row variables) [(column variables)], statistic(mean x)".into());
    }
    let mut wanted: Vec<(String, Option<usize>)> = Vec::new();
    for (name, argument) in &c.options {
        let words: Vec<&str> = argument.as_deref().unwrap_or("").split_whitespace().collect();
        if script::matches_abbrev(name, "statistic", 4) {
            let (stat, vars) = words.split_first().ok_or("statistic(mean varname)")?;
            if vars.is_empty() {
                wanted.push(((*stat).to_string(), None));
            }
            for v in ctx.varlist(&vars.join(" "))? {
                wanted.push(((*stat).to_string(), Some(v)));
            }
        } else if script::matches_abbrev(name, "contents", 1) && !script::matches_abbrev(name, "column", 3) {
            let mut k = 0;
            while k < words.len() {
                if matches!(words[k], "freq" | "frequency") {
                    wanted.push(("frequency".into(), None));
                    k += 1;
                } else {
                    let v = words.get(k + 1).ok_or("contents(mean varname)")?;
                    wanted.push((words[k].to_string(), Some(ctx.s.data.index_of(v)?)));
                    k += 2;
                }
            }
        }
    }
    if wanted.is_empty() {
        wanted.push(("frequency".into(), None));
    }
    let count = |stat: &str| script::matches_abbrev(stat, "frequency", 4);
    for (stat, var) in &wanted {
        match var {
            None if count(stat) || stat == "percent" => {}
            None => return Err(format!("statistic({stat}) needs a variable")),
            Some(v) => {
                ctx.s.data.vars[*v].numbers()?;
                statistic(stat, &[1.0, 2.0])?;
            }
        }
    }
    let mut rows = ctx.selection(c)?;
    rows.retain(|&i| sides.iter().flatten().all(|&v| !ctx.column(v).is_missing(i)));
    if rows.is_empty() {
        return Err("no observations".into());
    }
    let totals = !c.has("nototals", 7);
    // (label, member rows)
    let parts = |vars: &[usize]| -> Vec<(String, Vec<usize>)> {
        let mut out: Vec<(String, Vec<usize>)> = groups(&ctx.s.data, vars, &rows)
            .into_iter()
            .map(|set| (vars.iter().map(|&v| ctx.s.data.display(v, set[0])).collect::<Vec<_>>().join(" / "), set))
            .collect();
        if totals {
            out.push(("Total".into(), rows.clone()));
        }
        out
    };
    let down = parts(&sides[0]);
    let across = sides.get(1).map_or_else(|| vec![(String::new(), rows.clone())], |v| parts(v));
    if down.len() > 5000 || across.len() > 200 {
        return Err("too many values for a table".into());
    }
    let labels: Vec<String> = wanted
        .iter()
        .map(|(stat, var)| match var {
            Some(v) => format!("{stat} {}", ctx.s.data.vars[*v].name),
            None if stat == "percent" => "percent".into(),
            None => "frequency".into(),
        })
        .collect();
    let mut column_of = vec![u32::MAX; ctx.s.data.n];
    for (k, (_, set)) in across.iter().enumerate().rev() {
        // the total column comes last, so the groups overwrite it
        set.iter().for_each(|&i| column_of[i] = k as u32);
    }
    let is_total = |k: usize| totals && sides.len() == 2 && k + 1 == across.len() || sides.len() == 1;
    let mut cells = vec![vec![vec![f64::NAN; across.len()]; wanted.len()]; down.len()];
    for (r, (_, set)) in down.iter().enumerate() {
        for k in 0..across.len() {
            let members: Vec<usize> = if is_total(k) { set.clone() } else { set.iter().copied().filter(|&i| column_of[i] == k as u32).collect() };
            for (s, (stat, var)) in wanted.iter().enumerate() {
                cells[r][s][k] = match var {
                    None if count(stat) => members.len() as f64,
                    None => 100.0 * members.len() as f64 / rows.len() as f64,
                    Some(_) if members.is_empty() => f64::NAN,
                    Some(v) => statistic(stat, &present(ctx, *v, &members)?)?,
                };
            }
        }
    }
    let format = c.option("nformat", 7).or_else(|| c.option("format", 1)).and_then(|f| f.split_whitespace().next()).map(script::unquote);
    let show = |stat: &str, x: f64| match &format {
        Some(f) if !count(stat) => format_number(x, f),
        _ if stat == "percent" => fixed(x, 2),
        _ => num(x),
    };
    let side_name = |vars: &[usize]| vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect::<Vec<_>>().join(" / ");
    let mut header = vec![side_name(&sides[0])];
    let one_side = sides.len() == 1;
    if one_side {
        header.extend(labels.iter().cloned());
    } else {
        if wanted.len() > 1 {
            header.push("statistic".into());
        }
        header.extend(across.iter().map(|a| a.0.clone()));
    }
    let mut body = Vec::new();
    let mut result = vec![header.iter().map(|h| Value::text(h.clone())).collect::<Vec<_>>()];
    for (r, (label, _)) in down.iter().enumerate() {
        if totals && r + 1 == down.len() {
            body.push(Vec::new());
        }
        if one_side {
            let values: Vec<f64> = cells[r].iter().map(|s| s[0]).collect();
            body.push(std::iter::once(label.clone()).chain(values.iter().zip(&wanted).map(|(&x, w)| show(&w.0, x))).collect());
            result.push(row_of(label, &values));
            continue;
        }
        for (s, (stat, _)) in wanted.iter().enumerate() {
            let mut line = vec![if s == 0 { label.clone() } else { String::new() }];
            let mut values = vec![Value::text(label.clone())];
            if wanted.len() > 1 {
                line.push(labels[s].clone());
                values.push(Value::text(labels[s].clone()));
            }
            line.extend(cells[r][s].iter().map(|&x| show(stat, x)));
            values.extend(cells[r][s].iter().map(|&x| number_value(x)));
            body.push(line);
            result.push(values);
        }
    }
    let text = render(&header, &body);
    if one_side || wanted.len() > 1 {
        ctx.print(&text);
    } else {
        let title = format!("{} by {}: {}", side_name(&sides[0]), side_name(&sides[1]), labels[0]);
        ctx.print(&format!("{title}\n{text}"));
    }
    results(ctx, &[("N", rows.len() as f64)]);
    ctx.table = Some(result);
    Ok(())
}

// ---- changing the data --------------------------------------------------------------------------

/// `winsor2 varlist, cuts(1 99) suffix(_w) | replace [trim] [by(varlist)]`
pub fn winsor2(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("cuts", 3), ("suffix", 3), ("replace", 3), ("trim", 4), ("by", 2), ("label", 5)])?;
    let vars = ctx.numeric_list(&c.body)?;
    if c.body.trim().is_empty() {
        return Err("winsor2 needs variables".into());
    }
    let trim = c.has("trim", 4);
    let cuts = numlist(c.option("cuts", 3).unwrap_or("1 99"))?;
    let [low, high] = cuts.as_slice() else { return Err("cuts() needs two percentiles, such as cuts(1 99)".into()) };
    let (low, high) = (low.min(*high), low.max(*high));
    if !(0.0..=100.0).contains(&low) || !(0.0..=100.0).contains(&high) {
        return Err("cuts() must be between 0 and 100".into());
    }
    if c.has("replace", 3) && c.has("suffix", 3) {
        return Err("suffix() cannot be combined with replace".into());
    }
    let suffix = c.option("suffix", 3).filter(|s| !s.is_empty()).unwrap_or(if trim { "_tr" } else { "_w" }).to_string();
    let rows = ctx.selection(c)?;
    let by = match c.option("by", 2) {
        Some(list) => ctx.varlist(list)?,
        None => Vec::new(),
    };
    let sets = if by.is_empty() { vec![rows] } else { groups(&ctx.s.data, &by, &rows) };
    let mut made = Vec::new();
    let mut changed_text = Vec::new();
    for v in vars {
        let x = ctx.s.data.vars[v].numbers()?;
        let mut out = if c.has("replace", 3) { x.to_vec() } else { vec![f64::NAN; x.len()] };
        let mut changed = 0;
        for set in &sets {
            let sorted = sorted_present(set.iter().map(|&i| x[i]));
            let bound = |p: f64, whole: f64| if p == whole { f64::NAN } else { percentile(&sorted, p) };
            let (lo, hi) = (bound(low, 0.0), bound(high, 100.0));
            for &i in set {
                let value = x[i];
                out[i] = if value < lo {
                    if trim {
                        f64::NAN
                    } else {
                        lo
                    }
                } else if value > hi {
                    if trim {
                        f64::NAN
                    } else {
                        hi
                    }
                } else {
                    value
                };
                changed += usize::from(out[i].to_bits() != value.to_bits() && !value.is_nan());
            }
        }
        changed_text.push(format!("{}: {changed} values {}", ctx.s.data.vars[v].name, if trim { "trimmed" } else { "winsorized" }));
        made.push((v, out));
    }
    // all names are checked before anything changes
    if !c.has("replace", 3) {
        for (v, _) in &made {
            let name = format!("{}{suffix}", ctx.s.data.vars[*v].name);
            valid_name(&name)?;
            if ctx.s.data.find(&name).is_some() {
                return Err(format!("variable {name} already defined"));
            }
        }
    }
    for (v, out) in made {
        if c.has("replace", 3) {
            ctx.s.data.vars[v].data = Column::Num(out);
        } else {
            let old = &ctx.s.data.vars[v];
            let mut new = Variable::new(&format!("{}{suffix}", old.name), Column::Num(out));
            new.format = old.format.clone();
            new.label = old.label.clone();
            ctx.s.data.add(new)?;
        }
    }
    ctx.print(&changed_text.join("\n"));
    Ok(())
}

/// `winsor x, gen(new) p(0.01) | h(5) [highonly | lowonly]`: the `h` smallest and largest values
/// become the next ones.
pub fn winsor(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("generate", 1), ("p", 1), ("h", 1), ("highonly", 5), ("lowonly", 4)])?;
    let v = ctx.s.data.index_of(c.body.trim())?;
    let name = c.option("generate", 1).filter(|n| !n.is_empty()).ok_or("winsor needs generate(newvar)")?.to_string();
    valid_name(&name)?;
    let rows = ctx.selection(c)?;
    let sorted = present(ctx, v, &rows)?;
    let n = sorted.len();
    // `h` alone, not the start of highonly
    let count = c.options.iter().find(|o| o.0 == "h").and_then(|o| o.1.as_deref());
    let h = match (count, c.option("p", 1)) {
        (Some(h), None) => h.parse::<usize>().map_err(|_| "h() must be a whole number")?,
        (None, Some(p)) => {
            let p = p.parse::<f64>().ok().filter(|p| (0.0..0.5).contains(p)).ok_or("p() must be at least 0 and less than 0.5")?;
            (p * n as f64 + 1e-9).floor() as usize
        }
        _ => return Err("winsor needs either p() or h()".into()),
    };
    if 2 * h >= n {
        return Err("too many values would be replaced".into());
    }
    let low = if c.has("highonly", 5) { f64::NEG_INFINITY } else { sorted[h] };
    let high = if c.has("lowonly", 4) { f64::INFINITY } else { sorted[n - 1 - h] };
    let x = ctx.s.data.vars[v].numbers()?;
    let mut out = vec![f64::NAN; x.len()];
    for &i in &rows {
        out[i] = if x[i].is_nan() { f64::NAN } else { x[i].max(low).min(high) };
    }
    let mut new = Variable::new(&name, Column::Num(out));
    new.format = ctx.s.data.vars[v].format.clone();
    ctx.s.data.add(new)?;
    Ok(())
}

pub fn contract(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("freq", 1), ("percent", 1), ("nomiss", 6)])?;
    let vars = ctx.varlist(&c.body)?;
    if vars.is_empty() {
        return Err("contract needs variables".into());
    }
    let mut rows = ctx.selection(c)?;
    if c.has("nomiss", 6) {
        rows.retain(|&i| vars.iter().all(|&v| !ctx.column(v).is_missing(i)));
    }
    if rows.is_empty() {
        return Err("no observations".into());
    }
    let sets = groups(&ctx.s.data, &vars, &rows);
    let firsts: Vec<usize> = sets.iter().map(|s| s[0]).collect();
    let mut out = Dataset { n: sets.len(), value_labels: ctx.s.data.value_labels.clone(), ..Dataset::default() };
    for &v in &vars {
        let mut new = ctx.s.data.vars[v].clone();
        new.data = new.data.take(&firsts);
        new.column = None;
        out.add(new)?;
    }
    let name = c.option("freq", 1).filter(|n| !n.is_empty()).unwrap_or("_freq");
    valid_name(name)?;
    out.add(Variable::new(name, Column::Num(sets.iter().map(|s| s.len() as f64).collect())))?;
    if let Some(name) = c.option("percent", 1) {
        valid_name(name)?;
        out.add(Variable::new(name, Column::Num(sets.iter().map(|s| 100.0 * s.len() as f64 / rows.len() as f64).collect())))?;
    }
    ctx.s.data = out;
    ctx.s.panel = None;
    ctx.s.time = None;
    Ok(())
}

pub fn cumul(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("generate", 1), ("equal", 2), ("freq", 1), ("by", 2)])?;
    let v = ctx.s.data.index_of(c.body.trim())?;
    let name = c.option("generate", 1).filter(|n| !n.is_empty()).ok_or("cumul needs generate(newvar)")?.to_string();
    valid_name(&name)?;
    let x = ctx.s.data.vars[v].numbers()?.to_vec();
    let mut rows = ctx.selection(c)?;
    rows.retain(|&i| !x[i].is_nan());
    let by = match c.option("by", 2) {
        Some(list) => ctx.varlist(list)?,
        None => Vec::new(),
    };
    let sets = if by.is_empty() { vec![rows] } else { groups(&ctx.s.data, &by, &rows) };
    let mut out = vec![f64::NAN; x.len()];
    for mut set in sets {
        set.sort_by(|&a, &b| x[a].total_cmp(&x[b]));
        let size = if c.has("freq", 1) { 1.0 } else { set.len() as f64 };
        for (k, &i) in set.iter().enumerate() {
            out[i] = (k + 1) as f64 / size;
        }
        if c.has("equal", 2) {
            for k in (0..set.len().saturating_sub(1)).rev() {
                if x[set[k]] == x[set[k + 1]] {
                    out[set[k]] = out[set[k + 1]];
                }
            }
        }
    }
    ctx.s.data.add(Variable::new(&name, Column::Num(out)))?;
    Ok(())
}

/// `tempvar a b`, `tempname a b`, `tempfile a b`: local macros holding names nothing else uses;
/// what carries them is dropped when the program or do-file ends.
pub fn temporary(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    for name in script::words(&c.body) {
        valid_name(&name)?;
        let mut made = temporary_name(ctx);
        if c.name == "tempfile" {
            made.push_str(TEMPORARY_FILE);
        }
        ctx.s.locals.insert(name, made);
    }
    Ok(())
}

const TEMPORARY: &str = "__0";
const TEMPORARY_FILE: &str = ".tmp";

pub fn temporary_name(ctx: &mut Ctx) -> String {
    ctx.s.temporary += 1;
    format!("{TEMPORARY}{:06}", ctx.s.temporary)
}

/// The number in a temporary name.
fn temporary_number(name: &str) -> Option<u32> {
    let rest = name.strip_suffix(TEMPORARY_FILE).unwrap_or(name).strip_prefix(TEMPORARY)?;
    (rest.len() >= 6 && rest.bytes().all(|b| b.is_ascii_digit())).then(|| rest.parse().ok()).flatten()
}

pub fn is_temporary_file(name: &str) -> bool {
    name.ends_with(TEMPORARY_FILE) && temporary_number(name).is_some()
}

/// Drops the temporary variables, scalars, matrices and files made after number `first`.
pub fn drop_temporary_since(ctx: &mut Ctx, first: u32) {
    if ctx.s.temporary == first {
        return;
    }
    let keep = |name: &str| temporary_number(name).is_none_or(|n| n <= first);
    let data = &mut ctx.s.data;
    data.vars.retain(|v| keep(&v.name));
    if data.vars.is_empty() {
        data.n = 0;
    }
    ctx.s.scalars.retain(|k, _| keep(k));
    ctx.s.matrices.retain(|k, _| keep(k));
    ctx.s.files.retain(|k, _| keep(k));
    ctx.s.posts.retain(|k, _| keep(k));
}

// ---- collecting results row by row --------------------------------------------------------------

/// An open `postfile`: where its rows will be saved, and the rows so far.
pub struct Posting {
    file: String,
    replace: bool,
    names: Vec<String>,
    rows: Vec<Vec<Val>>,
}

/// `postfile handle vars using file`, `post handle (exp) (exp)`, `postclose handle`
pub fn postfile(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("replace", 7), ("every", 5)])?;
    let words = script::words(&c.body);
    let (handle, names) = words.split_first().ok_or("postfile handle variables using file")?;
    // storage types such as double and str20 may stand before the names
    let is_type =
        |w: &str| matches!(w, "byte" | "int" | "long" | "float" | "double") || w.strip_prefix("str").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
    let names: Vec<String> = names.iter().filter(|w| !is_type(w)).cloned().collect();
    names.iter().try_for_each(|n| valid_name(n))?;
    let file = c.using.clone().ok_or("postfile needs using filename")?;
    if names.is_empty() {
        return Err("postfile needs variables".into());
    }
    if ctx.s.posts.contains_key(handle) {
        return Err(format!("post {handle} already exists"));
    }
    ctx.s.posts.insert(handle.clone(), Posting { file, replace: c.has("replace", 7), names, rows: Vec::new() });
    Ok(())
}

pub fn post(ctx: &mut Ctx, text: &str) -> Result<(), String> {
    let words = script::words(text);
    let (handle, values) = words.split_first().ok_or("post handle (expression) ...")?;
    let row = values.iter().map(|w| ctx.evaluate(w.strip_prefix('(').and_then(|w| w.strip_suffix(')')).unwrap_or(w))).collect::<Result<Vec<_>, _>>()?;
    let posting = ctx.s.posts.get_mut(handle).ok_or_else(|| format!("post {handle} not found"))?;
    if row.len() != posting.names.len() {
        return Err(format!("post {handle} needs {} values", posting.names.len()));
    }
    if posting.rows.len() >= 1_000_000 {
        return Err("too many rows were posted".into());
    }
    posting.rows.push(row);
    Ok(())
}

pub fn postclose(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let handle = c.body.trim();
    let p = ctx.s.posts.remove(handle).ok_or_else(|| format!("post {handle} not found"))?;
    save_rows(ctx, &p.names, &p.rows, &p.file, p.replace)
}

/// Writes rows of values as a dataset to a file, sheet or `tempfile`.
pub fn save_rows(ctx: &mut Ctx, names: &[String], rows: &[Vec<Val>], file: &str, replace: bool) -> Result<(), String> {
    let made = dataset_of(names, rows)?;
    // saving works on the data in memory
    let kept = std::mem::replace(&mut ctx.s.data, made);
    let source = ctx.s.source.take();
    let options = if replace { vec![("replace".into(), None)] } else { Vec::new() };
    let command = Command { name: "save".into(), body: file.into(), options, ..Command::default() };
    let result = crate::data_cmds::save(ctx, &command);
    ctx.s.data = kept;
    ctx.s.source = source;
    result
}

/// Rows of values as a dataset.
pub fn dataset_of(names: &[String], rows: &[Vec<Val>]) -> Result<Dataset, String> {
    let mut data = Dataset { n: rows.len(), ..Dataset::default() };
    for (k, name) in names.iter().enumerate() {
        let column = if rows.iter().any(|r| matches!(r[k], Val::Str(_))) {
            Column::Str(rows.iter().map(|r| if let Val::Str(s) = &r[k] { s.clone() } else { String::new() }).collect())
        } else {
            Column::Num(rows.iter().map(|r| r[k].num().unwrap_or(f64::NAN)).collect())
        };
        data.add(Variable::new(name, column))?;
    }
    Ok(data)
}

// ---- tests --------------------------------------------------------------------------------------

struct Group {
    label: String,
    n: f64,
    mean: f64,
    sd: f64,
}

fn group_of(label: String, values: &[f64]) -> Result<Group, String> {
    Ok(Group { label, n: values.len() as f64, mean: statistic("mean", values)?, sd: statistic("sd", values)? })
}

enum Sides {
    One(Group, f64),
    Two(Group, Group),
}

/// `var == #`, `var1 == var2` or `var, by(group)`.
fn sides(ctx: &mut Ctx, c: &Command) -> Result<Sides, String> {
    let rows = ctx.selection(c)?;
    if let Some(by) = c.option("by", 2) {
        let var = ctx.s.data.index_of(c.body.trim())?;
        let by = ctx.s.data.index_of(by)?;
        let used: Vec<usize> = rows.into_iter().filter(|&i| !ctx.column(by).is_missing(i) && !ctx.column(var).is_missing(i)).collect();
        let sets = groups(&ctx.s.data, &[by], &used);
        if sets.len() != 2 {
            return Err(format!("{} has {} groups; {} needs exactly 2", ctx.s.data.vars[by].name, sets.len(), c.name));
        }
        let one = group_of(ctx.s.data.display(by, sets[0][0]), &present(ctx, var, &sets[0])?)?;
        let two = group_of(ctx.s.data.display(by, sets[1][0]), &present(ctx, var, &sets[1])?)?;
        return Ok(Sides::Two(one, two));
    }
    let (left, right) =
        c.body.split_once("==").or_else(|| c.body.split_once('=')).ok_or_else(|| format!("{0} var == #, {0} var1 == var2, or {0} var, by(group)", c.name))?;
    let a = ctx.s.data.index_of(left.trim())?;
    let one = group_of(left.trim().to_string(), &present(ctx, a, &rows)?)?;
    if let Ok(value) = right.trim().parse::<f64>() {
        return Ok(Sides::One(one, value));
    }
    let b = ctx.s.data.index_of(right.trim())?;
    let two = group_of(right.trim().to_string(), &present(ctx, b, &rows)?)?;
    Ok(Sides::Two(one, two))
}

pub fn sdtest(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("by", 2)])?;
    let found = sides(ctx, c)?;
    let line = |g: &Group| (vec![g.label.clone(), num(g.n), num(g.mean), num(g.sd / g.n.sqrt()), num(g.sd)], row_of(&g.label, &[g.n, g.mean, g.sd]));
    let mut body = Vec::new();
    let mut result = vec![heading(&["group", "obs", "mean", "sd"])];
    let (title, what, stat, lower, upper, degrees) = match &found {
        Sides::One(g, sd0) => {
            if g.n < 2.0 || !(*sd0 > 0.0) {
                return Err("sdtest needs at least 2 observations and a positive standard deviation".into());
            }
            let df = g.n - 1.0;
            let stat = df * g.sd * g.sd / (sd0 * sd0);
            let (b, r) = line(g);
            body.push(b);
            result.push(r);
            ("One-sample test of variance", "chi2", stat, 1.0 - chi2_tail(stat, df), chi2_tail(stat, df), vec![("df", df)])
        }
        Sides::Two(g, h) => {
            if g.n < 2.0 || h.n < 2.0 {
                return Err("each group needs at least 2 observations".into());
            }
            for g in [g, h] {
                let (b, r) = line(g);
                body.push(b);
                result.push(r);
            }
            let f = (g.sd * g.sd) / (h.sd * h.sd);
            let (d1, d2) = (g.n - 1.0, h.n - 1.0);
            ("Variance ratio test", "f", f, f_tail(1.0 / f, d2, d1), f_tail(f, d1, d2), vec![("df_1", d1), ("df_2", d2)])
        }
    };
    let two = (2.0 * lower.min(upper)).min(1.0);
    ctx.print(&format!("\n{title}"));
    ctx.print(&render(&strings(&["Group", "Obs", "Mean", "Std. err.", "Std. dev."]), &body));
    let shown: Vec<String> = degrees.iter().map(|d| num(d.1)).collect();
    ctx.print(&format!(
        "    {what} = {}   degrees of freedom = {}\n    Pr(lower) = {}   2*Pr(smaller tail) = {}   Pr(upper) = {}",
        fixed(stat, 4),
        shown.join(", "),
        fixed(lower, 4),
        fixed(two, 4),
        fixed(upper, 4)
    ));
    let mut values = vec![(if what == "f" { "F" } else { "chi2" }, stat), ("p", two), ("p_l", lower), ("p_u", upper)];
    values.extend(degrees);
    for (name, value) in &values {
        result.push(row_of(name, &[*value]));
    }
    results(ctx, &values);
    ctx.table = Some(result);
    Ok(())
}

pub fn prtest(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("by", 2), ("level", 1)])?;
    let level = match c.option("level", 1) {
        Some(l) => l.parse::<f64>().ok().filter(|l| *l > 0.0 && *l < 100.0).ok_or("level() must be between 0 and 100")?,
        None => 95.0,
    };
    let used = c.body.split(['=', ' ']).filter_map(|w| ctx.s.data.find(w)).collect::<Vec<_>>();
    let rows = ctx.selection(c)?;
    for v in used {
        if present(ctx, v, &rows)?.iter().any(|&x| x != 0.0 && x != 1.0) {
            return Err(format!("{} must hold only 0 and 1", ctx.s.data.vars[v].name));
        }
    }
    let crit = special::norm_inv(0.5 + level / 200.0);
    let mut body = Vec::new();
    let mut result = vec![heading(&["group", "obs", "mean", "se", "lower", "upper"])];
    let mut line = |label: &str, n: f64, p: f64, se: f64| {
        let values = [n, p, se, p - crit * se, p + crit * se];
        body.push(std::iter::once(label.to_string()).chain(values[usize::from(n.is_nan())..].iter().map(|&v| num(v))).collect::<Vec<_>>());
        if n.is_nan() {
            if let Some(last) = body.last_mut() {
                last.insert(1, String::new());
            }
        }
        result.push(row_of(label, &values));
    };
    let (z, title) = match sides(ctx, c)? {
        Sides::One(g, p0) => {
            if !(p0 > 0.0 && p0 < 1.0) || g.n < 1.0 {
                return Err("the proportion must be between 0 and 1".into());
            }
            line(&g.label, g.n, g.mean, (g.mean * (1.0 - g.mean) / g.n).sqrt());
            ((g.mean - p0) / (p0 * (1.0 - p0) / g.n).sqrt(), "One-sample test of proportion")
        }
        Sides::Two(g, h) => {
            let se = |g: &Group| (g.mean * (1.0 - g.mean) / g.n).sqrt();
            line(&g.label, g.n, g.mean, se(&g));
            line(&h.label, h.n, h.mean, se(&h));
            let diff = g.mean - h.mean;
            line("diff", f64::NAN, diff, (se(&g).powi(2) + se(&h).powi(2)).sqrt());
            let pooled = (g.n * g.mean + h.n * h.mean) / (g.n + h.n);
            (diff / (pooled * (1.0 - pooled) * (1.0 / g.n + 1.0 / h.n)).sqrt(), "Two-sample test of proportions")
        }
    };
    let (lower, upper) = (special::norm_cdf(z), upper_normal(z));
    let two = 2.0 * upper_normal(z.abs());
    ctx.print(&format!("\n{title}"));
    ctx.print(&render(&strings(&["Group", "Obs", "Mean", "Std. err.", "[Conf.", "interval]"]), &body));
    ctx.print(&format!("    z = {}\n    Pr(Z < z) = {}   Pr(|Z| > |z|) = {}   Pr(Z > z) = {}", fixed(z, 4), fixed(lower, 4), fixed(two, 4), fixed(upper, 4)));
    let values = [("z", z), ("p", two), ("p_l", lower), ("p_u", upper)];
    for (name, value) in &values {
        result.push(row_of(name, &[*value]));
    }
    results(ctx, &values);
    ctx.table = Some(result);
    Ok(())
}

/// Shapiro-Wilk W with Royston's 1992 weights: (W, V, z, p).
pub fn shapiro_wilk(x: &[f64]) -> Option<(f64, f64, f64, f64)> {
    let n = x.len();
    let (first, last) = (*x.first()?, *x.last()?);
    if !(3..=5000).contains(&n) || first == last {
        return None;
    }
    let size = n as f64;
    let half = n / 2;
    let mut a = vec![0.0; half];
    if n == 3 {
        a[0] = std::f64::consts::FRAC_1_SQRT_2;
    } else {
        // expected normal order statistics, smallest first
        let m: Vec<f64> = (0..half).map(|i| special::norm_inv((i as f64 + 1.0 - 0.375) / (size + 0.25))).collect();
        let squares = 2.0 * m.iter().map(|v| v * v).sum::<f64>();
        let root = squares.sqrt();
        let u = 1.0 / size.sqrt();
        let poly = |c: &[f64]| c.iter().rev().fold(0.0, |acc, k| acc * u + k);
        let a1 = poly(&[0.0, 0.221157, -0.147981, -2.071190, 4.434685, -2.706056]) - m[0] / root;
        let (from, scale) = if n > 5 {
            let a2 = poly(&[0.0, 0.042981, -0.293762, -1.752461, 5.682633, -3.582633]) - m[1] / root;
            a[1] = a2;
            (2, ((squares - 2.0 * m[0] * m[0] - 2.0 * m[1] * m[1]) / (1.0 - 2.0 * a1 * a1 - 2.0 * a2 * a2)).sqrt())
        } else {
            (1, ((squares - 2.0 * m[0] * m[0]) / (1.0 - 2.0 * a1 * a1)).sqrt())
        };
        a[0] = a1;
        for i in from..half {
            a[i] = -m[i] / scale;
        }
    }
    let mean = x.iter().sum::<f64>() / size;
    let ss: f64 = x.iter().map(|v| (v - mean) * (v - mean)).sum();
    let b: f64 = a.iter().enumerate().map(|(i, w)| w * (x[n - 1 - i] - x[i])).sum();
    let w = (b * b / ss).min(1.0);
    let left = 1.0 - w;
    if n == 3 {
        let p = (6.0 / std::f64::consts::PI * (w.sqrt().asin() - 0.75f64.sqrt().asin())).clamp(0.0, 1.0);
        return Some((w, f64::NAN, -special::norm_inv(p), p));
    }
    let l = size.ln();
    // the transformed statistic, its mean and spread, and 1-W at the mean
    let (y, mu, sigma, middle) = if n <= 11 {
        let g = -2.273 + 0.459 * size;
        let mu = 0.5440 + size * (-0.39978 + size * (0.025054 - size * 0.0006714));
        let sigma = (1.3822 + size * (-0.77857 + size * (0.062767 - size * 0.0020322))).exp();
        (-(g - left.ln()).ln(), mu, sigma, (g - (-mu).exp()).exp())
    } else {
        let mu = -1.5861 + l * (-0.31082 + l * (-0.083751 + l * 0.0038915));
        (left.ln(), mu, (-0.4803 + l * (-0.082676 + l * 0.0030302)).exp(), mu.exp())
    };
    let z = (y - mu) / sigma;
    Some((w, left / middle, z, upper_normal(z)))
}

pub fn swilk(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[])?;
    let vars = ctx.numeric_list(&c.body)?;
    let rows = ctx.selection(c)?;
    let mut body = Vec::new();
    let mut result = vec![heading(&["variable", "obs", "W", "V", "z", "p"])];
    for v in vars {
        let x = present(ctx, v, &rows)?;
        let name = ctx.s.data.vars[v].name.clone();
        let (w, big_v, z, p) = shapiro_wilk(&x).ok_or_else(|| format!("{name}: swilk needs 3 to 5000 observations that are not all equal"))?;
        body.push(vec![name.clone(), x.len().to_string(), fixed(w, 5), fixed(big_v, 3), fixed(z, 3), fixed(p, 5)]);
        result.push(row_of(&name, &[x.len() as f64, w, big_v, z, p]));
        results(ctx, &[("N", x.len() as f64), ("W", w), ("V", big_v), ("z", z), ("p", p)]);
    }
    ctx.print("\nShapiro-Wilk W test for normal data");
    ctx.print(&render(&strings(&["Variable", "Obs", "W", "V", "z", "Prob>z"]), &body));
    ctx.table = Some(result);
    Ok(())
}

/// D'Agostino's skewness and kurtosis tests with Royston's adjustment of the joint test:
/// (P(skewness), P(kurtosis), chi2, P(chi2)).
pub fn skewness_kurtosis(n: f64, skewness: f64, kurtosis: f64, adjust: bool) -> (f64, f64, f64, f64) {
    let y = skewness * ((n + 1.0) * (n + 3.0) / (6.0 * (n - 2.0))).sqrt();
    let b2 = 3.0 * (n * n + 27.0 * n - 70.0) * (n + 1.0) * (n + 3.0) / ((n - 2.0) * (n + 5.0) * (n + 7.0) * (n + 9.0));
    let w2 = -1.0 + (2.0 * (b2 - 1.0)).sqrt();
    let alpha = (2.0 / (w2 - 1.0)).sqrt();
    let z1 = 1.0 / w2.sqrt().ln().sqrt() * (y / alpha + ((y / alpha).powi(2) + 1.0).sqrt()).ln();
    let mean = 3.0 * (n - 1.0) / (n + 1.0);
    let var = 24.0 * n * (n - 2.0) * (n - 3.0) / ((n + 1.0).powi(2) * (n + 3.0) * (n + 5.0));
    let x = (kurtosis - mean) / var.sqrt();
    let root = 6.0 * (n * n - 5.0 * n + 2.0) / ((n + 7.0) * (n + 9.0)) * (6.0 * (n + 3.0) * (n + 5.0) / (n * (n - 2.0) * (n - 3.0))).sqrt();
    let a = 6.0 + 8.0 / root * (2.0 / root + (1.0 + 4.0 / (root * root)).sqrt());
    let z2 = (1.0 - 2.0 / (9.0 * a) - ((1.0 - 2.0 / a) / (1.0 + x * (2.0 / (a - 4.0)).sqrt())).cbrt()) / (2.0 / (9.0 * a)).sqrt();
    let k2 = z1 * z1 + z2 * z2;
    let (p1, p2) = (2.0 * upper_normal(z1.abs()), 2.0 * upper_normal(z2.abs()));
    if !adjust {
        return (p1, p2, k2, (-k2 / 2.0).exp());
    }
    let l = n.ln();
    let zc = -special::norm_inv((-0.5 * k2).exp());
    let cut = 0.55 * n.powf(0.2) - 0.21;
    let a1 = (-5.0 + 3.46 * l) * (-1.37 * l).exp();
    let b1 = 1.0 + (0.854 - 0.148 * l) * (-0.55 * l).exp();
    let step = 2.13 / (1.0 - 2.37 * l);
    let z = if zc < -1.0 {
        zc
    } else if zc < cut {
        a1 + b1 * zc
    } else {
        a1 - step * cut + (b1 + step) * zc
    };
    let p = upper_normal(z);
    (p1, p2, -2.0 * p.ln(), p)
}

pub fn sktest(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("noadjust", 3)])?;
    let vars = ctx.numeric_list(&c.body)?;
    let rows = ctx.selection(c)?;
    let mut body = Vec::new();
    let mut result = vec![heading(&["variable", "obs", "Pr(skewness)", "Pr(kurtosis)", "chi2", "p"])];
    for v in vars {
        let x = present(ctx, v, &rows)?;
        let name = ctx.s.data.vars[v].name.clone();
        if x.len() < 8 || x[0] == x[x.len() - 1] {
            return Err(format!("{name}: sktest needs at least 8 observations that are not all equal"));
        }
        let (ps, pk, chi2, p) = skewness_kurtosis(x.len() as f64, statistic("skewness", &x)?, statistic("kurtosis", &x)?, !c.has("noadjust", 3));
        body.push(vec![name.clone(), x.len().to_string(), fixed(ps, 4), fixed(pk, 4), fixed(chi2, 2), fixed(p, 4)]);
        result.push(row_of(&name, &[x.len() as f64, ps, pk, chi2, p]));
        results(ctx, &[("N", x.len() as f64), ("p_skew", ps), ("p_kurt", pk), ("chi2", chi2), ("p_chi2", p)]);
    }
    let title = if c.has("noadjust", 3) { "chi2(2)" } else { "Adj chi2(2)" };
    ctx.print("\nSkewness and kurtosis tests for normality");
    ctx.print(&render(&strings(&["Variable", "Obs", "Pr(skewness)", "Pr(kurtosis)", title, "Prob>chi2"]), &body));
    ctx.table = Some(result);
    Ok(())
}

/// Area under the ROC curve and DeLong's standard error of it.
pub fn roc_area(positive: &[f64], negative: &[f64]) -> (f64, f64) {
    let share = |sorted: &[f64], x: f64| {
        // values below x count one, ties one half
        let below = sorted.partition_point(|v| *v < x);
        let up_to = sorted.partition_point(|v| *v <= x);
        (below as f64 + (up_to - below) as f64 / 2.0) / sorted.len() as f64
    };
    let (mut p, mut n) = (positive.to_vec(), negative.to_vec());
    p.sort_by(f64::total_cmp);
    n.sort_by(f64::total_cmp);
    let v10: Vec<f64> = p.iter().map(|&x| share(&n, x)).collect();
    let v01: Vec<f64> = n.iter().map(|&x| 1.0 - share(&p, x)).collect();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let var = |v: &[f64]| {
        let m = mean(v);
        v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (v.len() as f64 - 1.0)
    };
    (mean(&v10), (var(&v10) / p.len() as f64 + var(&v01) / n.len() as f64).sqrt())
}

pub fn roctab(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("summary", 3), ("detail", 3), ("level", 1), ("nograph", 7)])?;
    let words = script::words(&c.body);
    let [reference, rating] = words.as_slice() else { return Err("roctab reference_variable rating_variable".into()) };
    let (d, r) = (ctx.s.data.index_of(reference)?, ctx.s.data.index_of(rating)?);
    let mut rows = ctx.selection(c)?;
    rows.retain(|&i| !ctx.column(d).is_missing(i) && !ctx.column(r).is_missing(i));
    let (truth, score) = (ctx.s.data.vars[d].numbers()?, ctx.s.data.vars[r].numbers()?);
    if rows.iter().any(|&i| truth[i] != 0.0 && truth[i] != 1.0) {
        return Err(format!("{reference} must hold only 0 and 1"));
    }
    let pick = |want: f64| rows.iter().filter(|&&i| truth[i] == want).map(|&i| score[i]).collect::<Vec<f64>>();
    let (positive, negative) = (pick(1.0), pick(0.0));
    if positive.len() < 2 || negative.len() < 2 {
        return Err(format!("{reference} needs at least two observations of 0 and of 1"));
    }
    if c.has("detail", 3) {
        let mut cuts = sorted_present(rows.iter().map(|&i| score[i]));
        cuts.dedup();
        if cuts.len() > 500 {
            return Err("too many cutpoints for a detailed report".into());
        }
        let mut body = Vec::new();
        for &cut in &cuts {
            let sensitivity = positive.iter().filter(|x| **x >= cut).count() as f64 / positive.len() as f64;
            let specificity = negative.iter().filter(|x| **x < cut).count() as f64 / negative.len() as f64;
            let right = (sensitivity * positive.len() as f64 + specificity * negative.len() as f64) / rows.len() as f64;
            body.push(vec![format!(">= {}", general(cut, 9)), fixed(100.0 * sensitivity, 2), fixed(100.0 * specificity, 2), fixed(100.0 * right, 2)]);
        }
        ctx.print(&render(&strings(&["Cutpoint", "Sensitivity %", "Specificity %", "Classified %"]), &body));
    }
    let (area, se) = roc_area(&positive, &negative);
    let crit = special::norm_inv(0.975);
    let (low, high) = ((area - crit * se).max(0.0), (area + crit * se).min(1.0));
    ctx.print(&render(
        &strings(&["Obs", "ROC area", "Std. err.", "[95% conf.", "interval]"]),
        &[vec![rows.len().to_string(), fixed(area, 4), fixed(se, 4), fixed(low, 5), fixed(high, 5)]],
    ));
    let values = [("N", rows.len() as f64), ("area", area), ("se", se), ("lb", low), ("ub", high)];
    results(ctx, &values);
    ctx.table = Some(values.iter().map(|(k, v)| row_of(k, &[*v])).collect());
    Ok(())
}

/// Fisher's exact test of a table of counts: (two-sided p, one-sided p for a 2 by 2 table).
pub fn fisher(counts: &[Vec<usize>]) -> Result<(f64, Option<f64>), String> {
    let columns = counts.first().map_or(0, Vec::len);
    let row_sums: Vec<usize> = counts.iter().map(|r| r.iter().sum()).collect();
    let column_sums: Vec<usize> = (0..columns).map(|k| counts.iter().map(|r| r[k]).sum()).collect();
    let n: usize = row_sums.iter().sum();
    let ln_factorial = |k: usize| special::ln_gamma(k as f64 + 1.0);
    let fixed_part = row_sums.iter().chain(&column_sums).map(|&k| ln_factorial(k)).sum::<f64>() - ln_factorial(n);
    let ln_p = |cells: f64| fixed_part - cells;
    let observed = ln_p(counts.iter().flatten().map(|&k| ln_factorial(k)).sum());
    if counts.len() < 2 || columns < 2 {
        return Err("exact needs at least two rows and two columns".into());
    }
    if counts.len() == 2 && columns == 2 {
        let (r, k) = (row_sums[0], column_sums[0]);
        let low = (r + k).saturating_sub(n);
        let (mut two, mut lower, mut upper) = (0.0, 0.0, 0.0);
        for a in low..=r.min(k) {
            let l = ln_p([a, r - a, k - a, n + a - r - k].iter().map(|&v| ln_factorial(v)).sum());
            let p = l.exp();
            if l <= observed + 1e-7 {
                two += p;
            }
            if a <= counts[0][0] {
                lower += p;
            }
            if a >= counts[0][0] {
                upper += p;
            }
        }
        return Ok((two.min(1.0), Some(lower.min(upper).min(1.0))));
    }
    // every table with these margins, one cell at a time
    struct Walk<'a> {
        rows: usize,
        columns: &'a [usize],
        limit: f64,
        fixed: f64,
        total: f64,
        visited: u64,
        ln_factorials: Vec<f64>,
    }
    impl Walk<'_> {
        fn cell(&mut self, r: usize, k: usize, left: usize, rows_left: &mut [usize], cells: f64) -> Result<(), String> {
            self.visited += 1;
            if self.visited > 30_000_000 {
                return Err("the table is too large for an exact test; use chi2".into());
            }
            if k + 1 == self.columns.len() {
                // the last column is what is left of every row
                let all = cells + rows_left.iter().map(|&v| self.ln_factorials[v]).sum::<f64>();
                let l = self.fixed - all;
                if l <= self.limit {
                    self.total += l.exp();
                }
                return Ok(());
            }
            if r + 1 == self.rows {
                if left > rows_left[r] {
                    return Ok(());
                }
                rows_left[r] -= left;
                let next = self.columns[k + 1];
                let done = self.cell(0, k + 1, next, rows_left, cells + self.ln_factorials[left]);
                rows_left[r] += left;
                return done;
            }
            for v in 0..=left.min(rows_left[r]) {
                rows_left[r] -= v;
                let done = self.cell(r + 1, k, left - v, rows_left, cells + self.ln_factorials[v]);
                rows_left[r] += v;
                done?;
            }
            Ok(())
        }
    }
    let ln_factorials = (0..=n).map(ln_factorial).collect();
    let mut walk = Walk { rows: counts.len(), columns: &column_sums, limit: observed + 1e-7, fixed: fixed_part, total: 0.0, visited: 0, ln_factorials };
    let mut rows_left = row_sums.clone();
    walk.cell(0, 0, column_sums[0], &mut rows_left, 0.0)?;
    Ok((walk.total.min(1.0), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tolerance: f64) {
        assert!((a - b).abs() <= tolerance * b.abs().max(1e-300), "{a} is not {b}");
    }

    #[test]
    fn skewness_and_kurtosis_test_of_the_manual() {
        // Stata's manual, sktest mpg on auto.dta: 0.0015, 0.0804, 10.95, 0.0042
        let (ps, pk, chi2, p) = skewness_kurtosis(74.0, 0.948_717_6, 3.975_005, true);
        assert_eq!((fixed(ps, 4).as_str(), fixed(pk, 4).as_str(), fixed(chi2, 2).as_str(), fixed(p, 4).as_str()), ("0.0015", "0.0804", "10.95", "0.0042"));
    }

    #[test]
    fn fisher_tables() {
        let (two, one) = fisher(&[vec![8, 2], vec![1, 5]]).unwrap();
        close(two, 0.034_965_034_965_034_96, 1e-9);
        close(one.unwrap(), 0.024_475_524_475_524_48, 1e-9);
        let (p, one) = fisher(&[vec![3, 0, 2], vec![1, 4, 1], vec![0, 2, 5]]).unwrap();
        // scipy by simulation: 0.035
        assert!(one.is_none() && (p - 0.035).abs() < 0.005, "{p}");
        assert!(fisher(&[vec![1, 2]]).is_err());
    }
}
