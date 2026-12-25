//! Commands that change the shape of the data or its missing values: `expand`, `split`, `sample`,
//! `separate`, `stack`, `xpose`, `tsfill`, `fillin`, `mvencode`, `mvdecode`.

use crate::data_cmds::{evaluate_rows, sort_by};
use crate::dataset::{missing, missing_letter, valid_name, Column, Dataset, Variable, MAX_OBS, MAX_VARS};
use crate::expr::Val;
use crate::more_cmds::results;
use crate::run::{groups, key_of, numlist, Ctx};
use crate::script::{self, Command};
use crate::table::general;
use std::collections::HashSet;

const MAX_CELLS: usize = 5_000_000;

fn check_size(ctx: &Ctx, observations: usize) -> Result<(), String> {
    if observations > MAX_OBS || observations.saturating_mul(ctx.s.data.vars.len()) > MAX_CELLS {
        return Err("the data would become too large".into());
    }
    Ok(())
}

/// Replaces the data by observations made from others; `sources[i]` is where observation `i` comes from.
fn rebuild(ctx: &mut Ctx, sources: &[usize]) -> Result<(), String> {
    check_size(ctx, sources.len())?;
    ctx.s.data.take_rows(sources);
    Ok(())
}

/// `expand exp [if] [in] [, generate(new)]`: copies of observations, added at the end.
pub fn expand(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("generate", 3)])?;
    let expression = c.body.trim().trim_start_matches('=').trim();
    if expression.is_empty() {
        return Err("expand needs the number of copies: expand 2".into());
    }
    let flag = c.option("generate", 3).map(str::to_string);
    if let Some(name) = &flag {
        valid_name(name)?;
        if ctx.s.data.find(name).is_some() {
            return Err(format!("variable {name} already defined"));
        }
    }
    let rows = ctx.selection(c)?;
    let copies = evaluate_rows(ctx, expression, &rows)?;
    let n = ctx.s.data.n;
    let mut sources: Vec<usize> = (0..n).collect();
    let (mut absent, mut small) = (0, 0);
    for (&row, v) in rows.iter().zip(&copies) {
        let k = v.num()?;
        if k.is_nan() {
            absent += 1;
        } else if k < 1.0 {
            small += 1;
        } else {
            let k = (k.trunc() as usize).saturating_sub(1);
            check_size(ctx, sources.len().saturating_add(k))?;
            sources.extend(std::iter::repeat_n(row, k));
        }
    }
    for (count, why) in [(absent, "missing counts"), (small, "negative or zero counts")] {
        if count > 0 {
            ctx.print(&format!("({count} {why} ignored; observations not deleted)"));
        }
    }
    let total = sources.len();
    rebuild(ctx, &sources)?;
    if let Some(name) = flag {
        ctx.s.data.add(Variable::new(&name, Column::Num((0..total).map(|i| f64::from(u8::from(i >= n))).collect())))?;
    }
    ctx.print(&format!("({} observations created)", total - n));
    Ok(())
}

/// `split strvar [, parse(strings) generate(stub) limit(#) destring notrim]`
pub fn split(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("parse", 1), ("generate", 3), ("limit", 1), ("destring", 8), ("notrim", 6), ("ignore", 6), ("force", 5), ("percent", 7)])?;
    let vars = ctx.varlist(&c.body)?;
    let [var] = vars.as_slice() else { return Err("split takes one string variable".into()) };
    let source = &ctx.s.data.vars[*var];
    let Column::Str(text) = &source.data else { return Err(format!("{} is not a string variable", source.name)) };
    let marks: Vec<String> = match c.option("parse", 1) {
        Some(p) if !p.is_empty() => {
            if p.contains('"') {
                script::words(p).iter().map(|w| script::unquote_keep(w)).filter(|w| !w.is_empty()).collect()
            } else {
                p.split_whitespace().map(String::from).collect()
            }
        }
        _ => vec![" ".into()],
    };
    let limit: usize = c.option("limit", 1).map_or(Ok(usize::MAX), |l| l.parse().map_err(|_| "limit() needs a whole number"))?;
    let trim = !c.has("notrim", 6);
    let mut parts: Vec<Vec<String>> = Vec::with_capacity(text.len());
    for s in text {
        let mut out = Vec::new();
        let mut rest: &str = if trim { s.trim() } else { s };
        // the separator that comes first ends a piece; the longest wins where several begin
        while let Some((at, len)) = marks.iter().filter_map(|m| rest.find(m.as_str()).map(|i| (i, m.len()))).min_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1))) {
            out.push(rest[..at].to_string());
            rest = &rest[at + len..];
            if marks.iter().all(|m| m == " ") {
                rest = rest.trim_start_matches(' ');
            }
        }
        out.push(rest.to_string());
        if trim {
            out.iter_mut().for_each(|p| *p = p.trim().to_string());
        }
        out.truncate(limit);
        parts.push(out);
    }
    let width = parts.iter().map(|p| p.iter().rposition(|s| !s.is_empty()).map_or(0, |i| i + 1)).max().unwrap_or(0);
    if width == 0 {
        return Err("no variables created: the string is empty everywhere".into());
    }
    if ctx.s.data.vars.len() + width > MAX_VARS || width.saturating_mul(ctx.s.data.n) > MAX_CELLS {
        return Err("too many pieces".into());
    }
    let stub = c.option("generate", 3).filter(|g| !g.is_empty()).unwrap_or(&source.name).to_string();
    let names: Vec<String> = (1..=width).map(|k| format!("{stub}{k}")).collect();
    for name in &names {
        valid_name(name)?;
        if ctx.s.data.find(name).is_some() {
            return Err(format!("variable {name} already defined"));
        }
    }
    for (k, name) in names.iter().enumerate() {
        ctx.s.data.add(Variable::new(name, Column::Str(parts.iter().map(|p| p.get(k).cloned().unwrap_or_default()).collect())))?;
    }
    results(ctx, &[("nvars", width as f64), ("k_new", width as f64)]);
    ctx.s.r.insert("varlist".into(), Val::Str(names.join(" ")));
    ctx.print(&format!("variables created as string:\n{}", names.join("  ")));
    if c.has("destring", 8) {
        let mut options = vec![("replace".to_string(), None)];
        options.extend(c.options.iter().filter(|o| matches!(o.0.as_str(), "ignore" | "force" | "percent")).cloned());
        crate::data_cmds::destring(ctx, &Command { name: "destring".into(), body: names.join(" "), options, ..Command::default() })?;
    }
    Ok(())
}

/// `sample # [if] [in] [, count by(groups)]`: a random part of the observations. Those outside
/// `if` and `in` all stay.
pub fn sample(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("count", 1), ("by", 2)])?;
    let size = ctx.evaluate(c.body.trim())?.num()?;
    let count = c.has("count", 1);
    if !(size >= 0.0) || (!count && size > 100.0) {
        return Err(if count { "sample needs a count of 0 or more" } else { "sample needs a percentage from 0 to 100 (or the option count)" }.into());
    }
    let rows = ctx.selection(c)?;
    let sets = match c.option("by", 2) {
        Some(list) => {
            let keys = ctx.varlist(list)?;
            groups(&ctx.s.data, &keys, &rows)
        }
        None => vec![rows],
    };
    let mut dropped = HashSet::new();
    for mut set in sets {
        let wanted = if count { size.trunc() } else { (size / 100.0 * set.len() as f64 + 0.5).floor() } as usize;
        if wanted < set.len() {
            ctx.s.rng.shuffle(&mut set);
            dropped.extend(set.drain(wanted..));
        }
    }
    let keep: Vec<usize> = (0..ctx.s.data.n).filter(|i| !dropped.contains(i)).collect();
    ctx.s.data.take_rows(&keep);
    ctx.print(&format!("({} observations deleted)", dropped.len()));
    Ok(())
}

/// `separate var, by(group | expression) [generate(stub) sequential missing]`
pub fn separate(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("by", 2), ("generate", 1), ("sequential", 3), ("missing", 1), ("shortlabel", 5)])?;
    let vars = ctx.varlist(&c.body)?;
    let [var] = vars.as_slice() else { return Err("separate takes one variable, by(group)".into()) };
    let by = c.option("by", 2).filter(|b| !b.is_empty()).ok_or("separate needs by(group)")?.to_string();
    let rows = ctx.selection(c)?;
    // (suffix, label, members)
    let mut sets: Vec<(Option<u64>, String, Vec<usize>)> = Vec::new();
    match ctx.s.data.index_of(&by) {
        Ok(g) => {
            for members in groups(&ctx.s.data, &[g], &rows) {
                if ctx.column(g).is_missing(members[0]) && !c.has("missing", 1) {
                    continue;
                }
                let value = match ctx.column(g) {
                    Column::Num(x) if x[members[0]] >= 0.0 && x[members[0]].fract() == 0.0 && x[members[0]] < 1e9 => Some(x[members[0]] as u64),
                    _ => None,
                };
                sets.push((value, format!("{by} == {}", ctx.s.data.display(g, members[0])), members));
            }
        }
        Err(_) => {
            let mut sides = [Vec::new(), Vec::new()];
            for (&row, v) in rows.iter().zip(evaluate_rows(ctx, &by, &rows)?) {
                sides[usize::from(v.truthy()?)].push(row);
            }
            for (k, members) in sides.into_iter().enumerate().filter(|s| !s.1.is_empty()) {
                sets.push((Some(k as u64), if k == 0 { format!("!({by})") } else { by.clone() }, members));
            }
        }
    }
    if sets.is_empty() {
        return Err("no observations".into());
    }
    let numbered = c.has("sequential", 3) || sets.iter().any(|s| s.0.is_none());
    if ctx.s.data.vars.len() + sets.len() > MAX_VARS {
        return Err("too many groups".into());
    }
    let source = ctx.s.data.vars[*var].clone();
    let stub = c.option("generate", 1).filter(|g| !g.is_empty()).unwrap_or(&source.name).to_string();
    let mut names = Vec::new();
    for (k, set) in sets.iter().enumerate() {
        let name = format!("{stub}{}", if numbered { k as u64 + 1 } else { set.0.unwrap_or(0) });
        valid_name(&name)?;
        if ctx.s.data.find(&name).is_some() {
            return Err(format!("variable {name} already defined"));
        }
        names.push(name);
    }
    let n = ctx.s.data.n;
    for ((_, label, members), name) in sets.iter().zip(&names) {
        let data = match &source.data {
            Column::Num(x) => {
                let mut out = vec![f64::NAN; n];
                members.iter().for_each(|&i| out[i] = x[i]);
                Column::Num(out)
            }
            Column::Str(x) => {
                let mut out = vec![String::new(); n];
                members.iter().for_each(|&i| out[i].clone_from(&x[i]));
                Column::Str(out)
            }
        };
        let mut v = Variable::new(name, data);
        v.format.clone_from(&source.format);
        v.label = if c.has("shortlabel", 5) { label.clone() } else { format!("{}, {label}", source.name) };
        ctx.s.data.add(v)?;
    }
    results(ctx, &[]);
    ctx.s.r.insert("varlist".into(), Val::Str(names.join(" ")));
    ctx.print(&format!("variables created: {}", names.join(" ")));
    Ok(())
}

/// `stack varlist, into(newvars) | group(#) [clear]`: blocks of variables one below the other.
pub fn stack(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("into", 1), ("group", 1), ("clear", 5)])?;
    // the same variable may come twice
    let vars = ctx.varlist(&c.body)?;
    let names: Vec<String> = match (c.option("into", 1), c.option("group", 1)) {
        (Some(into), None) => into.split_whitespace().map(String::from).collect(),
        (None, Some(g)) => {
            let g: usize = g.parse().ok().filter(|g| *g > 0).ok_or("group() needs a whole number")?;
            if vars.len() % g != 0 {
                return Err("the number of variables is not a multiple of group()".into());
            }
            vars[..vars.len() / g].iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect()
        }
        _ => return Err("stack needs into(new names) or group(#)".into()),
    };
    if names.is_empty() || vars.is_empty() || vars.len() % names.len() != 0 {
        return Err("the number of variables must be a multiple of the names in into()".into());
    }
    let rows = ctx.selection(c)?;
    let blocks = vars.len() / names.len();
    let n = rows.len().saturating_mul(blocks);
    if n > MAX_OBS || n.saturating_mul(names.len() + 1) > MAX_CELLS {
        return Err("the data would become too large".into());
    }
    let mut out = Dataset { n, value_labels: ctx.s.data.value_labels.clone(), ..Dataset::default() };
    out.add(Variable::new("_stack", Column::Num((0..n).map(|i| (i / rows.len().max(1) + 1) as f64).collect())))?;
    for (k, name) in names.iter().enumerate() {
        valid_name(name)?;
        let sources: Vec<&Variable> = (0..blocks).map(|b| &ctx.s.data.vars[vars[b * names.len() + k]]).collect();
        let data = if sources.iter().all(|v| v.data.is_string()) {
            let mut x = Vec::with_capacity(n);
            for v in &sources {
                if let Column::Str(s) = v.data.take(&rows) {
                    x.extend(s);
                }
            }
            Column::Str(x)
        } else {
            let mut x = Vec::with_capacity(n);
            for v in &sources {
                let values = v.numbers()?;
                x.extend(rows.iter().map(|&i| values[i]));
            }
            Column::Num(x)
        };
        let mut v = Variable::new(name, data);
        v.format.clone_from(&sources[0].format);
        v.value_label.clone_from(&sources[0].value_label);
        out.add(v)?;
    }
    replace_data(ctx, out);
    Ok(())
}

fn replace_data(ctx: &mut Ctx, data: Dataset) {
    ctx.s.data = data;
    ctx.s.panel = None;
    ctx.s.time = None;
}

/// `xpose, clear [varname]`: observations become variables. Text turns into missing values.
pub fn xpose(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("clear", 5), ("varname", 1), ("promote", 1), ("format", 6)])?;
    if !c.has("clear", 5) {
        return Err("xpose replaces the data: add the option clear".into());
    }
    let data = &ctx.s.data;
    if data.n > MAX_VARS {
        return Err(format!("too many observations to turn into variables (limit {MAX_VARS})"));
    }
    // a variable `_varname` from an earlier xpose names the new variables
    let named = data.find("_varname");
    let kept: Vec<&Variable> = data.vars.iter().enumerate().filter(|(i, _)| Some(*i) != named).map(|v| v.1).collect();
    let mut out = Dataset { n: kept.len(), ..Dataset::default() };
    for r in 0..data.n {
        let name = named.map(|i| data.display_raw(i, r)).filter(|n| valid_name(n).is_ok()).unwrap_or_else(|| format!("v{}", r + 1));
        let values = kept.iter().map(|v| if let Column::Num(x) = &v.data { x[r] } else { f64::NAN }).collect();
        out.add(Variable::new(&name, Column::Num(values)))?;
    }
    if c.has("varname", 1) {
        out.add(Variable::new("_varname", Column::Str(kept.iter().map(|v| v.name.clone()).collect())))?;
    }
    replace_data(ctx, out);
    Ok(())
}

/// Adds observations that have only the values of `keys`; the rest of them is missing.
fn append_keys(ctx: &mut Ctx, keys: &[usize], new: &[Vec<Val>]) -> Result<(), String> {
    let old = ctx.s.data.n;
    check_size(ctx, old.saturating_add(new.len()))?;
    ctx.s.data.extend(old + new.len());
    for (k, &key) in keys.iter().enumerate() {
        for (i, row) in new.iter().enumerate() {
            match (&mut ctx.s.data.vars[key].data, &row[k]) {
                (Column::Num(x), Val::Num(v)) => x[old + i] = *v,
                (Column::Str(x), Val::Str(v)) => x[old + i].clone_from(v),
                _ => return Err("type mismatch".into()),
            }
        }
    }
    Ok(())
}

/// `tsfill [, full]`: an observation for every period between the first and the last.
pub fn tsfill(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("full", 1)])?;
    let time = ctx.s.time.clone().ok_or("time variable not set: use tsset first")?;
    // also checks that times are whole numbers and none comes twice
    ctx.time_index()?;
    let t = ctx.s.data.index_of(&time)?;
    let panel = ctx.s.panel.clone().map(|p| ctx.s.data.index_of(&p)).transpose()?;
    if c.has("full", 1) && panel.is_none() {
        return Err("full needs panel data: use xtset panelvar timevar".into());
    }
    let x = ctx.s.data.vars[t].numbers()?.to_vec();
    let rows: Vec<usize> = (0..ctx.s.data.n).filter(|&i| !x[i].is_nan() && panel.is_none_or(|p| !ctx.column(p).is_missing(i))).collect();
    let sets = match panel {
        Some(p) => groups(&ctx.s.data, &[p], &rows),
        None => vec![rows.clone()],
    };
    let step = ctx.s.delta as f64;
    let ends = |set: &[usize]| set.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &i| (lo.min(x[i]), hi.max(x[i])));
    let whole = ends(&rows);
    let mut new = Vec::new();
    for set in &sets {
        let (first, last) = if c.has("full", 1) { whole } else { ends(set) };
        let periods = ((last - first) / step).floor();
        if !(periods >= 0.0) {
            continue;
        }
        check_size(ctx, ctx.s.data.n.saturating_add(new.len()).saturating_add(periods as usize))?;
        let have: HashSet<u64> = set.iter().map(|&i| (x[i] + 0.0).to_bits()).collect();
        let mut k = 0.0;
        while k <= periods {
            let at = first + k * step;
            if !have.contains(&(at + 0.0).to_bits()) {
                let mut row = vec![Val::Num(at)];
                if let Some(p) = panel {
                    row.push(value_at(&ctx.s.data, p, set[0]));
                }
                new.push(row);
            }
            k += 1.0;
        }
    }
    let keys: Vec<usize> = std::iter::once(t).chain(panel).collect();
    append_keys(ctx, &keys, &new)?;
    let order: Vec<(usize, bool)> = panel.into_iter().chain([t]).map(|v| (v, false)).collect();
    sort_by(&mut ctx.s.data, &order);
    Ok(())
}

fn value_at(data: &Dataset, var: usize, row: usize) -> Val {
    match &data.vars[var].data {
        Column::Num(x) => Val::Num(x[row]),
        Column::Str(x) => Val::Str(x[row].clone()),
    }
}

/// `fillin varlist`: every combination of the values; `_fillin` marks the new observations.
pub fn fillin(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[])?;
    let keys = ctx.varlist(&c.body)?;
    if keys.is_empty() {
        return Err("fillin needs variables".into());
    }
    if ctx.s.data.find("_fillin").is_some() {
        return Err("variable _fillin already defined".into());
    }
    let n = ctx.s.data.n;
    let all: Vec<usize> = (0..n).collect();
    let levels: Vec<Vec<usize>> = keys.iter().map(|&k| groups(&ctx.s.data, &[k], &all).iter().map(|g| g[0]).collect()).collect();
    let total = levels.iter().fold(1usize, |t, l| t.saturating_mul(l.len()));
    check_size(ctx, total)?;
    let have: HashSet<String> = all.iter().map(|&i| key_of(&ctx.s.data, &keys, i)).collect();
    let mut new = Vec::new();
    for k in 0..total {
        // the last variable changes fastest
        let mut rest = k;
        let mut places = vec![0; keys.len()];
        for (p, l) in places.iter_mut().zip(&levels).rev() {
            *p = l[rest % l.len()];
            rest /= l.len();
        }
        let key: String = keys.iter().zip(&places).map(|(&v, &row)| key_of(&ctx.s.data, &[v], row)).collect();
        if !have.contains(&key) {
            new.push(keys.iter().zip(&places).map(|(&v, &row)| value_at(&ctx.s.data, v, row)).collect::<Vec<_>>());
        }
    }
    append_keys(ctx, &keys, &new)?;
    let added = ctx.s.data.n;
    ctx.s.data.add(Variable::new("_fillin", Column::Num((0..added).map(|i| f64::from(u8::from(i >= n))).collect())))?;
    let order: Vec<(usize, bool)> = keys.iter().map(|&v| (v, false)).collect();
    sort_by(&mut ctx.s.data, &order);
    ctx.print(&format!("({} observations created)", new.len()));
    Ok(())
}

// ---- missing values -----------------------------------------------------------------------------

/// `.`, `.a` ... `.z` as a stored value.
fn missing_code(text: &str) -> Option<f64> {
    let rest = text.strip_prefix('.')?;
    match rest.as_bytes() {
        [] => Some(missing(0)),
        [l @ b'a'..=b'z'] => Some(missing(l - b'a' + 1)),
        _ => None,
    }
}

/// `mvencode varlist, mv(# | .=# \ .a=# \ else=#) [override]`: missing values become numbers.
pub fn mvencode(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("mv", 2), ("override", 1)])?;
    let vars = ctx.varlist(&c.body)?;
    if vars.is_empty() {
        return Err("mvencode needs variables".into());
    }
    let rules = c.option("mv", 2).filter(|m| !m.is_empty()).ok_or("mvencode needs mv(#)")?;
    // (missing value or None for all others, number)
    let mut wanted: Vec<(Option<u8>, f64)> = Vec::new();
    for rule in rules.split('\\') {
        let number = |s: &str| s.trim().parse::<f64>().ok().filter(|x| x.is_finite()).ok_or_else(|| format!("mv({rules}) is not understood"));
        match rule.split_once('=') {
            Some((code, value)) if code.trim() == "else" => wanted.push((None, number(value)?)),
            Some((code, value)) => {
                let code = missing_code(code.trim()).ok_or_else(|| format!("mv({rules}) is not understood"))?;
                wanted.push((Some(missing_letter(code)), number(value)?));
            }
            None => wanted.push((None, number(rule)?)),
        }
    }
    let rows = ctx.selection(c)?;
    let numeric: Vec<usize> = vars.into_iter().filter(|&v| !ctx.column(v).is_string()).collect();
    for &v in &numeric {
        let x = ctx.s.data.vars[v].numbers()?;
        if let Some(rule) = wanted.iter().find(|r| rows.iter().any(|&i| x[i] == r.1)).filter(|_| !c.has("override", 1)) {
            return Err(format!("{}: the value {} already occurs; choose another or add override", ctx.s.data.vars[v].name, general(rule.1, 12)));
        }
    }
    for v in numeric {
        let mut changed = 0;
        let name = ctx.s.data.vars[v].name.clone();
        if let Column::Num(x) = &mut ctx.s.data.vars[v].data {
            for &i in rows.iter() {
                if x[i].is_nan() {
                    let letter = missing_letter(x[i]);
                    if let Some(rule) = wanted.iter().find(|r| r.0 == Some(letter)).or_else(|| wanted.iter().find(|r| r.0.is_none())) {
                        x[i] = rule.1;
                        changed += 1;
                    }
                }
            }
        }
        ctx.print(&format!("{name}: {changed} missing values recoded"));
    }
    Ok(())
}

/// `mvdecode varlist, mv(numlist | numlist=.a \ numlist=.b)`: numbers become missing values.
pub fn mvdecode(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("mv", 2)])?;
    let vars = ctx.varlist(&c.body)?;
    if vars.is_empty() {
        return Err("mvdecode needs variables".into());
    }
    let rules = c.option("mv", 2).filter(|m| !m.is_empty()).ok_or("mvdecode needs mv(numbers)")?;
    let mut wanted: Vec<(Vec<f64>, f64)> = Vec::new();
    for rule in rules.split('\\') {
        let (numbers, code) = match rule.split_once('=') {
            Some((n, code)) => (n, missing_code(code.trim()).ok_or_else(|| format!("mv({rules}) is not understood"))?),
            None => (rule, missing(0)),
        };
        wanted.push((numlist(numbers)?, code));
    }
    let rows = ctx.selection(c)?;
    for v in vars {
        let mut changed = 0;
        let name = ctx.s.data.vars[v].name.clone();
        let Column::Num(x) = &mut ctx.s.data.vars[v].data else {
            ctx.print(&format!("{name}: string variable ignored"));
            continue;
        };
        for &i in &rows {
            if let Some(rule) = wanted.iter().find(|r| r.0.contains(&x[i])) {
                x[i] = rule.1;
                changed += 1;
            }
        }
        if changed > 0 {
            ctx.print(&format!("{name}: {changed} missing values generated"));
        }
    }
    Ok(())
}
