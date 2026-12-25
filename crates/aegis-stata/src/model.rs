//! Estimation (`regress`, `ivregress`, `logit`, `probit`, `poisson`, `areg`, `xtreg`, `arima`)
//! and what comes after it (`predict`, `test`, `lincom`, `margins`, `estimates`, `estat`).
//!
//! Factor-variable notation is turned into columns that are products of [`Factor`]s, so that
//! predictions and marginal effects can be recomputed after changing one underlying variable.

use crate::data_cmds::evaluate_rows;
use crate::dataset::{number_value, Column, Dataset, Variable};
use crate::expr::{chi2_tail, f_tail, t_tail, Val};
use crate::matrix::Mat;
use crate::run::{key_of, numlist, Ctx};
use crate::script::{self, Command};
use crate::table::{self, fixed, num, pad_left, pad_right, render};
use aegis_core::value::Value;
use aegis_econ::engine::{arima_ml, diff};
use aegis_stem::linalg::Matrix;
use aegis_stem::special;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

mod after;
mod limited;
mod linear;
mod more;
mod ordered;
mod quantile;
pub use after::{ereturn_display, ereturn_post, eststo, esttab, hausman, lroc, newey, outreg2, show_and_post, OutregColumn};
pub use limited::{glm, nbreg, tobit};
pub use linear::{anova, cnsreg, constraint, nlcom, reghdfe, testparm};
pub use more::{mixed, pca, prais, rreg, split_bars, stepwise, sureg};
pub use ordered::{multinomial, ordered};
pub use quantile::qreg;

const MAX_TERMS: usize = 500;
const MAX_CELLS: usize = 5_000_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Factor {
    /// a variable, possibly lagged or differenced (`op` is `L`, `L2`, `D` ...)
    Cont { var: String, op: String },
    /// indicator of one level of a categorical variable
    Level { var: String, level: f64 },
    /// a parameter outside the regression, such as `/lnalpha`: it takes no part in predictions
    Outside,
}

#[derive(Clone, Debug)]
pub struct Term {
    pub name: String,
    /// the column is the product of these; none for the constant
    pub factors: Vec<Factor>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Link {
    Identity,
    Logit,
    Probit,
    Log,
    Cloglog,
    Loglog,
    /// `mu = xb^(1/p)`
    Power(f64),
    /// no prediction from a coefficient vector (ARIMA)
    None,
}

impl Link {
    fn value(self, xb: f64) -> f64 {
        match self {
            Link::Logit => 1.0 / (1.0 + (-xb).exp()),
            Link::Probit => special::norm_cdf(xb),
            Link::Log => xb.exp(),
            Link::Cloglog => -(-xb.exp()).exp_m1(),
            Link::Loglog => (-(-xb).exp()).exp(),
            Link::Power(p) => xb.powf(1.0 / p),
            Link::Identity | Link::None => xb,
        }
    }

    fn slope(self, xb: f64) -> f64 {
        match self {
            Link::Logit => {
                let p = self.value(xb);
                p * (1.0 - p)
            }
            Link::Probit => special::norm_pdf(xb),
            Link::Log => xb.exp(),
            Link::Cloglog => (xb - xb.exp()).exp(),
            Link::Loglog => (-xb - (-xb).exp()).exp(),
            Link::Power(p) => xb.powf(1.0 / p - 1.0) / p,
            Link::Identity | Link::None => 1.0,
        }
    }

    /// The second derivative of the mean.
    fn curve(self, xb: f64) -> f64 {
        let slope = self.slope(xb);
        match self {
            Link::Logit => slope * (1.0 - 2.0 * self.value(xb)),
            Link::Probit => -xb * slope,
            Link::Log => slope,
            Link::Cloglog => slope * (1.0 - xb.exp()),
            Link::Loglog => slope * ((-xb).exp() - 1.0),
            Link::Power(p) => slope * (1.0 / p - 1.0) / xb,
            Link::Identity | Link::None => 0.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Estimate {
    pub cmd: String,
    pub depvar: String,
    /// one per coefficient
    pub terms: Vec<Term>,
    pub b: Vec<f64>,
    pub v: Vec<Vec<f64>>,
    /// degrees of freedom for t statistics; `None` means z statistics
    pub df_r: Option<f64>,
    pub link: Link,
    pub stats: Vec<(String, f64)>,
    pub vce: String,
    /// `(X'X)^-1` of a linear regression, for `estat vif`
    pub xtx_inv: Option<Vec<Vec<f64>>>,
    /// absorbed or panel variable and its estimated effect per group
    pub group: Option<String>,
    pub effects: HashMap<String, f64>,
    /// an expression added to the index with coefficient 1: `exposure()` and `offset()`
    pub offset: Option<String>,
    /// what holds the number of trials of grouped binomial data
    pub trials: Option<String>,
    /// the distribution `glm` assumed, for its residuals
    pub family: Option<limited::Family>,
}

/// `c.x` and `x` name the same coefficient.
fn normal_name(name: &str) -> String {
    name.split('#').map(|p| p.strip_prefix("c.").unwrap_or(p)).collect::<Vec<_>>().join("#")
}

impl Estimate {
    pub fn index_of(&self, name: &str) -> Option<usize> {
        let wanted = normal_name(name.trim());
        self.terms.iter().position(|t| normal_name(&t.name) == wanted)
    }

    /// Every coefficient a name in `test` or `testparm` stands for: the one so called, else the
    /// same one in all equations, all of `[equation]`, or all levels of a factor.
    pub fn matching(&self, name: &str) -> Vec<usize> {
        let name = name.trim();
        if let Some(i) = self.index_of(name) {
            return vec![i];
        }
        let all = 0..self.terms.len();
        let bare = |i: usize| self.terms[i].name.split_once(':').map_or(self.terms[i].name.as_str(), |x| x.1);
        if let Some(equation) = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
            return all.filter(|&i| self.terms[i].name.split_once(':').is_some_and(|x| x.0 == equation) && bare(i) != "_cons").collect();
        }
        let wanted = normal_name(name);
        let same: Vec<usize> = all.clone().filter(|&i| normal_name(bare(i)) == wanted).collect();
        if !same.is_empty() {
            return same;
        }
        let parts: Vec<&str> = name.split('#').map(|p| p.rsplit_once('.').map_or(p, |x| x.1)).collect();
        all.filter(|&i| {
            let factors = &self.terms[i].factors;
            factors.len() == parts.len()
                && factors.iter().any(|f| matches!(f, Factor::Level { .. }))
                && factors.iter().zip(&parts).all(|(f, p)| matches!(f, Factor::Cont { var, .. } | Factor::Level { var, .. } if var == p))
        })
        .collect()
    }

    pub fn stat(&self, name: &str) -> Option<f64> {
        self.stats.iter().find(|s| s.0 == name).map(|s| s.1)
    }

    /// Results that belong to no regressors: names, values and their covariance.
    pub fn named(cmd: &str, depvar: &str, names: Vec<String>, b: Vec<f64>, v: Vec<Vec<f64>>, df_r: Option<f64>) -> Estimate {
        Estimate {
            cmd: cmd.into(),
            depvar: depvar.into(),
            terms: names.into_iter().map(|name| Term { name, factors: Vec::new() }).collect(),
            b,
            v,
            df_r,
            link: Link::None,
            stats: Vec::new(),
            vce: "Classical".into(),
            xtx_inv: None,
            group: None,
            effects: HashMap::new(),
            offset: None,
            trials: None,
            family: None,
        }
    }

    pub fn se(&self, i: usize) -> f64 {
        // a missing variance stays missing
        let v = self.v[i][i];
        if v < 0.0 {
            0.0
        } else {
            v.sqrt()
        }
    }

    fn p_value(&self, t: f64) -> f64 {
        match self.df_r {
            Some(df) => 2.0 * t_tail(t.abs(), df),
            None => 2.0 * special::norm_cdf(-t.abs()),
        }
    }

    fn critical(&self, level: f64) -> f64 {
        match self.df_r {
            Some(df) => special::t_inv(0.5 + level / 200.0, df),
            None => special::norm_inv(0.5 + level / 200.0),
        }
    }
}

// ---- panel declarations -------------------------------------------------------------------------

/// The number of periods in `delta(2)`, `delta((7*24))` or `delta(3 months)`.
fn delta_option(ctx: &mut Ctx, c: &Command, time: Option<&str>) -> Result<i64, String> {
    let Some(text) = c.option("delta", 5).map(str::trim) else { return Ok(1) };
    let (kind, own) = period_of(ctx, time.ok_or("delta() needs a time variable")?)?;
    let split = text.rfind([' ', ')']).map_or(text.find(|ch: char| ch.is_alphabetic()).unwrap_or(text.len()), |i| i + 1);
    let (number, unit) = if text[split..].trim().chars().all(char::is_alphabetic) { text.split_at(split) } else { (text, "") };
    let unit = unit.trim().to_lowercase();
    let size = match (unit.as_str(), kind) {
        ("", _) => 1.0,
        (u, 'c') => match u {
            "s" | "sec" | "secs" | "second" | "seconds" => 1e3,
            "m" | "min" | "mins" | "minute" | "minutes" => 6e4,
            "h" | "hour" | "hours" => 3.6e6,
            "day" | "days" => crate::dates::DAY_MS,
            "week" | "weeks" => 7.0 * crate::dates::DAY_MS,
            _ => return Err(format!("unknown unit in delta(): {u}")),
        },
        (u, _) if u.trim_end_matches('s') == own => 1.0,
        (u, _) => return Err(format!("delta() is counted in {own}s here, not in {u}")),
    };
    let (ex, slots) = ctx.compile(number.trim())?;
    let mut rng = ctx.s.rng.clone();
    let value = crate::expr::Env::new(&ctx.s.data, None, &mut rng, slots).eval(&ex)?.num()? * size;
    if !(1.0..=1e15).contains(&value) || value.fract() != 0.0 {
        return Err("delta() must be a positive whole number of periods".into());
    }
    Ok(value as i64)
}

/// The letter of the time format of a variable (`m` for `%tm`) and what one step of it is called.
fn period_of(ctx: &Ctx, time: &str) -> Result<(char, &'static str), String> {
    let v = &ctx.s.data.vars[ctx.s.data.index_of(time)?];
    let format = v.format.trim_start_matches(['%', '-']);
    let kind = if format.starts_with('d') { 'd' } else { format.strip_prefix('t').and_then(|f| f.chars().next()).unwrap_or(' ') };
    Ok(match kind {
        'd' => ('d', "day"),
        'w' => ('w', "week"),
        'm' => ('m', "month"),
        'q' => ('q', "quarter"),
        'h' => ('h', "half-year"),
        'y' => ('y', "year"),
        'c' | 'C' => ('c', "millisecond"),
        _ => (' ', "unit"),
    })
}

/// The lines `tsset` and `xtset` say about the time variable.
fn time_lines(ctx: &Ctx, time: &str) -> Result<String, String> {
    let index = ctx.time_index()?.ok_or("time variable not set")?;
    let Some((lo, hi)) = index.span() else { return Ok(format!("Time variable: {time}")) };
    let format = &ctx.s.data.vars[ctx.s.data.index_of(time)?].format;
    let shown = |t: i64| crate::dates::text(t as f64, format).unwrap_or_else(|| t.to_string());
    let gaps = match index.gaps(0..ctx.s.data.n) {
        0 => "",
        1 => ", but with a gap",
        _ => ", but with gaps",
    };
    let (n, unit) = (ctx.s.delta, period_of(ctx, time)?.1);
    Ok(format!("Time variable: {time}, {} to {}{gaps}\n        Delta: {n} {unit}{}", shown(lo), shown(hi), if n == 1 { "" } else { "s" }))
}

/// Observations put in their places in time.
pub(crate) struct Series {
    /// one value for each period; NaN where nothing was observed
    pub y: Vec<f64>,
    /// the observation of each period
    pub rows: Vec<Option<usize>>,
    /// stretches of missing periods between the first and the last value
    pub gaps: usize,
}

/// The values of an expression over the time variable, or in the order of the data without `tsset`.
pub(crate) fn series_in_time(ctx: &mut Ctx, c: &Command, expression: &str, command: &str) -> Result<Series, String> {
    const LONGEST: i64 = 200_000;
    let mut rows = ctx.selection(c)?;
    let mut places: Vec<usize> = (0..rows.len()).collect();
    if let Some(time) = ctx.s.time.clone() {
        let t = ctx.s.data.vars[ctx.s.data.index_of(&time)?].data.clone();
        let Column::Num(t) = t else { return Err("the time variable must be numeric".into()) };
        rows.retain(|&i| !t[i].is_nan());
        rows.sort_by(|&a, &b| t[a].total_cmp(&t[b]));
        if let Some(panel) = &ctx.s.panel {
            let panel = ctx.s.data.index_of(panel)?;
            if rows.iter().any(|&i| ctx.s.data.vars[panel].data.compare(rows[0], i).is_ne()) {
                return Err(format!("{command} works on one time series: restrict with if to one panel"));
            }
        }
        // also checks that times are whole numbers and none comes twice
        ctx.time_index()?;
        let first = rows.first().map_or(0.0, |&i| t[i]);
        let period = |i: usize| ((t[i] - first) / ctx.s.delta as f64) as i64;
        if rows.last().is_some_and(|&i| period(i) >= LONGEST) {
            return Err(format!("the observations are too far apart in {time}: say how many periods lie between them, e.g. tsset {time}, delta(#)"));
        }
        places = rows.iter().map(|&i| period(i) as usize).collect();
    }
    let values = evaluate_rows(ctx, expression, &rows)?;
    let mut out = Series { y: vec![f64::NAN; places.last().map_or(0, |p| p + 1)], rows: Vec::new(), gaps: 0 };
    out.rows = vec![None; out.y.len()];
    for ((&row, &place), v) in rows.iter().zip(&places).zip(values) {
        out.y[place] = v.num()?;
        out.rows[place] = Some(row);
    }
    let first = out.y.iter().position(|v| !v.is_nan()).unwrap_or(out.y.len());
    out.y.drain(..first);
    out.rows.drain(..first);
    while out.y.last().is_some_and(|v| v.is_nan()) {
        out.y.pop();
        out.rows.pop();
    }
    out.gaps = out.y.windows(2).filter(|w| w[0].is_nan() && !w[1].is_nan()).count();
    if out.gaps > 0 && !out.y.windows(2).any(|w| !w[0].is_nan() && !w[1].is_nan()) {
        return Err(no_neighbours(ctx)?);
    }
    Ok(out)
}

fn no_neighbours(ctx: &Ctx) -> Result<String, String> {
    let Some(time) = ctx.s.time.clone() else { return Err("no two observations in a row have a value".into()) };
    let mut text = format!("no two observations are {} {} apart in {time}, so there are no lags to use", ctx.s.delta, period_of(ctx, &time)?.1);
    if period_of(ctx, &time)?.0 == 'd' {
        text.push_str(&format!("; for monthly data: generate m = mofd({time}), format m %tm, tsset m"));
    }
    Ok(text)
}

/// Says that periods are missing: lags are counted in time, not from one observation to the next.
pub(crate) fn note_gaps(ctx: &mut Ctx, gaps: usize) {
    if gaps > 0 {
        ctx.print(&format!("(note: the series has {gaps} gap{}; lags are counted in time across missing periods)", if gaps == 1 { "" } else { "s" }));
    }
}

pub fn xtset(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("delta", 5)])?;
    let words: Vec<&str> = c.body.split_whitespace().collect();
    let (panel, time) = match words.as_slice() {
        [p] => (p, None),
        [p, t] => (p, Some(*t)),
        _ => return Err("xtset panelvar [timevar]".into()),
    };
    let panel = ctx.s.data.vars[ctx.s.data.index_of(panel)?].name.clone();
    let time = match time {
        Some(t) => Some(ctx.s.data.vars[ctx.s.data.index_of(t)?].name.clone()),
        None => None,
    };
    let delta = delta_option(ctx, c, time.as_deref())?;
    declare(ctx, Some(panel.clone()), time.clone(), delta)?;
    let lines = time.map_or(Ok(String::new()), |t| time_lines(ctx, &t).map(|l| format!("\n{l}")))?;
    ctx.print(&format!("Panel variable: {panel}{lines}"));
    Ok(())
}

/// Keeps the earlier declaration when the new one does not fit the data.
fn declare(ctx: &mut Ctx, panel: Option<String>, time: Option<String>, delta: i64) -> Result<(), String> {
    let new = (panel, time, delta);
    let old = (std::mem::replace(&mut ctx.s.panel, new.0), std::mem::replace(&mut ctx.s.time, new.1), std::mem::replace(&mut ctx.s.delta, new.2));
    ctx.time_index().map(|_| ()).inspect_err(|_| (ctx.s.panel, ctx.s.time, ctx.s.delta) = old)
}

pub fn tsset(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("delta", 5), ("daily", 5), ("monthly", 1), ("yearly", 1), ("quarterly", 1)])?;
    let words: Vec<&str> = c.body.split_whitespace().collect();
    if words.len() == 2 {
        let options = c.options.iter().filter(|o| o.0.starts_with("delta")).cloned().collect();
        return xtset(ctx, &Command { options, ..c.clone() });
    }
    let name = words.first().ok_or("tsset timevar")?;
    let time = ctx.s.data.vars[ctx.s.data.index_of(name)?].name.clone();
    let delta = delta_option(ctx, c, Some(&time))?;
    declare(ctx, None, Some(time.clone()), delta)?;
    let lines = time_lines(ctx, &time)?;
    ctx.print(&lines);
    Ok(())
}

// ---- the design matrix --------------------------------------------------------------------------

#[derive(Clone)]
struct Part {
    factor: bool,
    base: Option<f64>,
    var: String,
    op: String,
}

struct Spec {
    parts: Vec<Part>,
    /// written with `##`, so the lower-order terms are present too
    full: bool,
}

/// One component of a term such as `i.group`, `c.x`, `ib2.g`, `L(1/3).x` or `x*`.
fn component(ctx: &Ctx, text: &str, interaction: bool) -> Result<Vec<Part>, String> {
    let mut factor = None;
    let mut base = None;
    let mut ops = vec![String::new()];
    let mut rest = text;
    // `L(1/2).x`: the dot inside the parentheses does not end the prefix
    loop {
        let dot = match rest.find(").") {
            Some(i) if rest[..i].contains('(') => Some(i + 1),
            _ => rest.find('.'),
        };
        let Some(dot) = dot else { break };
        let prefix = &rest[..dot];
        let lower = prefix.to_ascii_lowercase();
        if lower == "i" {
            factor = Some(true);
        } else if lower == "c" {
            factor = Some(false);
        } else if let Some(n) = lower.strip_prefix("ib") {
            factor = Some(true);
            base = Some(n.parse().map_err(|_| format!("bad base level in {text}"))?);
        } else if let Some(op) = prefix.chars().next().map(|c| c.to_ascii_uppercase()).filter(|c| matches!(c, 'L' | 'D' | 'F')) {
            let tail = &prefix[1..];
            ops = match tail.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
                Some(list) => {
                    let mut out = Vec::new();
                    for k in numlist(list)? {
                        if k < 0.0 || k.fract() != 0.0 || k > 100.0 {
                            return Err(format!("bad lag list in {text}"));
                        }
                        out.push(match k as u32 {
                            0 => String::new(),
                            1 => op.to_string(),
                            k => format!("{op}{k}"),
                        });
                    }
                    out
                }
                None if tail.is_empty() => vec![op.to_string()],
                None => {
                    let k: u32 = tail.parse().map_err(|_| format!("unknown operator in {text}"))?;
                    vec![format!("{op}{k}")]
                }
            };
        } else {
            return Err(format!("unknown operator in {text}"));
        }
        rest = &rest[dot + 1..];
    }
    let factor = factor.unwrap_or(interaction && ops == [String::new()]);
    let vars = ctx.varlist(rest)?;
    if vars.is_empty() {
        return Err(format!("variable missing in {text}"));
    }
    let mut out = Vec::new();
    for v in vars {
        ctx.s.data.vars[v].numbers().map_err(|e| format!("{e} (use encode to make it numeric)"))?;
        for op in &ops {
            out.push(Part { factor, base, var: ctx.s.data.vars[v].name.clone(), op: op.clone() });
        }
    }
    Ok(out)
}

fn parse_specs(ctx: &Ctx, words: &[String]) -> Result<Vec<Spec>, String> {
    let mut specs = Vec::new();
    for word in words {
        let segments: Vec<&str> = word.split("##").collect();
        if segments.len() > 4 {
            return Err("interactions of more than four terms are not supported".into());
        }
        // all subsets, in Stata's order: a, b, a#b, c, a#c ...
        let mut subsets: Vec<Vec<&str>> = Vec::new();
        for s in &segments {
            let mut new = vec![vec![*s]];
            new.extend(subsets.iter().map(|r| r.iter().copied().chain([*s]).collect::<Vec<_>>()));
            subsets.extend(new);
        }
        for subset in subsets {
            let names: Vec<&str> = subset.iter().flat_map(|s| s.split('#')).collect();
            let interaction = names.len() > 1 || segments.len() > 1;
            let mut products: Vec<Vec<Part>> = vec![Vec::new()];
            for name in &names {
                // a lone term of a `##` is categorical unless prefixed, like in the product
                let options = component(ctx, name, interaction)?;
                products = products.iter().flat_map(|p| options.iter().map(move |o| p.iter().cloned().chain([o.clone()]).collect())).collect();
                if products.len() > MAX_TERMS {
                    return Err("too many terms".into());
                }
            }
            let full = segments.len() > 1 && names.len() > 1;
            specs.extend(products.into_iter().map(|parts| Spec { parts, full }));
        }
        if specs.len() > MAX_TERMS {
            return Err("too many terms".into());
        }
    }
    Ok(specs)
}

/// Values of every `(variable, operator)` pair over all observations.
fn series(ctx: &mut Ctx, cache: &mut HashMap<(String, String), Vec<f64>>, var: &str, op: &str) -> Result<(), String> {
    let key = (var.to_string(), op.to_string());
    if cache.contains_key(&key) {
        return Ok(());
    }
    let values = if op.is_empty() {
        ctx.s.data.var(var)?.numbers()?.to_vec()
    } else {
        let all: Vec<usize> = (0..ctx.s.data.n).collect();
        let mut out = Vec::with_capacity(all.len());
        for v in evaluate_rows(ctx, &format!("{op}.{var}"), &all)? {
            out.push(v.num()?);
        }
        out
    };
    cache.insert(key, values);
    Ok(())
}

pub struct Design {
    pub rows: Vec<usize>,
    pub y: Vec<f64>,
    /// one column per kept term; the constant, if any, is last
    pub x: Vec<Vec<f64>>,
    pub terms: Vec<Term>,
    pub omitted: Vec<String>,
    pub constant: bool,
}

struct Prepared {
    cache: HashMap<(String, String), Vec<f64>>,
    rows: Vec<usize>,
}

/// The estimation sample: selected observations with nothing missing.
fn prepare(ctx: &mut Ctx, c: &Command, specs: &[&Spec], extra: &[usize]) -> Result<Prepared, String> {
    let mut cache = HashMap::new();
    for spec in specs {
        for p in &spec.parts {
            series(ctx, &mut cache, &p.var, &p.op)?;
        }
    }
    let mut rows = ctx.selection(c)?;
    rows.retain(|&i| cache.values().all(|v| !v[i].is_nan()) && extra.iter().all(|&e| !ctx.s.data.vars[e].data.is_missing(i)));
    if rows.is_empty() {
        return Err("no observations".into());
    }
    Ok(Prepared { cache, rows })
}

fn columns_of(data_cache: &HashMap<(String, String), Vec<f64>>, rows: &[usize], specs: &[Spec]) -> Result<Vec<(Term, Vec<f64>)>, String> {
    let mut levels: HashMap<(String, String), Vec<f64>> = HashMap::new();
    let mut out: Vec<(Term, Vec<f64>)> = Vec::new();
    let mut seen = HashSet::new();
    for spec in specs {
        // every combination of factor levels
        let mut combos: Vec<(Vec<(Factor, bool)>, String)> = vec![(Vec::new(), String::new())];
        for p in &spec.parts {
            let key = (p.var.clone(), p.op.clone());
            let prefix = if p.op.is_empty() { String::new() } else { format!("{}.", p.op) };
            let choices: Vec<(Factor, bool, String)> = if p.factor {
                let found = levels.entry(key.clone()).or_insert_with(|| {
                    let mut v: Vec<f64> = rows.iter().map(|&i| data_cache[&key][i]).collect();
                    v.sort_by(f64::total_cmp);
                    v.dedup();
                    v
                });
                if found.len() > MAX_TERMS {
                    return Err(format!("{} has too many levels to use as a factor", p.var));
                }
                let base = p.base.unwrap_or(found[0]);
                if !found.contains(&base) {
                    return Err(format!("{base} is not a level of {}", p.var));
                }
                found
                    .iter()
                    .map(|&l| (Factor::Level { var: p.var.clone(), level: l }, l == base, format!("{}.{prefix}{}", table::general(l, 18), p.var)))
                    .collect()
            } else {
                let c = if spec.parts.len() > 1 { "c." } else { "" };
                vec![(Factor::Cont { var: p.var.clone(), op: p.op.clone() }, false, format!("{c}{prefix}{}", p.var))]
            };
            combos = combos
                .iter()
                .flat_map(|(f, name)| {
                    choices.iter().map(move |(factor, base, label)| {
                        let mut f = f.clone();
                        f.push((factor.clone(), *base));
                        (f, if name.is_empty() { label.clone() } else { format!("{name}#{label}") })
                    })
                })
                .collect();
            if combos.len() > MAX_TERMS {
                return Err("too many terms".into());
            }
        }
        let factor_parts = spec.parts.iter().filter(|p| p.factor).count();
        for (factors, name) in combos {
            let bases = factors.iter().filter(|f| f.1).count();
            let skip = if spec.full || spec.parts.len() == 1 { bases > 0 } else { factor_parts == spec.parts.len() && bases == factor_parts };
            if skip || !seen.insert(name.clone()) {
                continue;
            }
            let factors: Vec<Factor> = factors.into_iter().map(|f| f.0).collect();
            let column = rows
                .iter()
                .map(|&i| {
                    factors
                        .iter()
                        .map(|f| match f {
                            Factor::Cont { var, op } => data_cache[&(var.clone(), op.clone())][i],
                            Factor::Level { var, level } => f64::from(u8::from(data_cache[&(var.clone(), String::new())][i] == *level)),
                            Factor::Outside => 0.0,
                        })
                        .product()
                })
                .collect();
            out.push((Term { name, factors }, column));
            if out.len() > MAX_TERMS || out.len().saturating_mul(rows.len()) > MAX_CELLS {
                return Err("the model is too large".into());
            }
        }
    }
    Ok(out)
}

fn constant_term() -> Term {
    Term { name: "_cons".into(), factors: Vec::new() }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Orthogonalizes the columns in order; collinear ones are left out.
struct Qr {
    keep: Vec<usize>,
    q: Vec<Vec<f64>>,
    /// upper triangular, by column
    r: Vec<Vec<f64>>,
}

fn qr(columns: &[&[f64]]) -> Qr {
    let mut out = Qr { keep: Vec::new(), q: Vec::new(), r: Vec::new() };
    for (j, column) in columns.iter().enumerate() {
        let mut v = column.to_vec();
        let before = dot(&v, &v).sqrt();
        let mut coefficients = vec![0.0; out.q.len()];
        // twice is enough to stay orthogonal
        for _ in 0..2 {
            for (i, q) in out.q.iter().enumerate() {
                let s = dot(q, &v);
                coefficients[i] += s;
                v.iter_mut().zip(q).for_each(|(a, b)| *a -= s * b);
            }
        }
        let after = dot(&v, &v).sqrt();
        if !(after > 1e-9 * before) {
            continue;
        }
        v.iter_mut().for_each(|a| *a /= after);
        coefficients.push(after);
        out.keep.push(j);
        out.q.push(v);
        out.r.push(coefficients);
    }
    out
}

impl Qr {
    /// Solves `R b = z`.
    fn back(&self, z: &[f64]) -> Vec<f64> {
        let k = self.r.len();
        let mut b = z.to_vec();
        for i in (0..k).rev() {
            for j in i + 1..k {
                b[i] -= self.r[j][i] * b[j];
            }
            b[i] /= self.r[i][i];
        }
        b
    }

    fn coefficients(&self, y: &[f64]) -> Vec<f64> {
        let z: Vec<f64> = self.q.iter().map(|q| dot(q, y)).collect();
        self.back(&z)
    }

    /// `(X'X)^-1 = R^-1 R^-T`
    fn xtx_inverse(&self) -> Vec<Vec<f64>> {
        let k = self.r.len();
        let inverse: Vec<Vec<f64>> = (0..k)
            .map(|j| {
                let mut e = vec![0.0; k];
                e[j] = 1.0;
                self.back(&e)
            })
            .collect();
        (0..k).map(|a| (0..k).map(|b| (0..k).map(|j| inverse[j][a] * inverse[j][b]).sum()).collect()).collect()
    }
}

/// Builds `y` and `X`; the dependent variable may carry a time-series operator.
fn design(ctx: &mut Ctx, c: &Command, depvar: &str, words: &[String], constant: bool, extra: &[usize]) -> Result<Design, String> {
    let dependent = Spec { parts: component(ctx, depvar, false)?, full: false };
    if dependent.parts.len() != 1 || dependent.parts[0].factor {
        return Err(format!("{depvar} cannot be a dependent variable"));
    }
    let specs = parse_specs(ctx, words)?;
    let mut all: Vec<&Spec> = specs.iter().collect();
    all.push(&dependent);
    let prepared = prepare(ctx, c, &all, extra)?;
    let key = (dependent.parts[0].var.clone(), dependent.parts[0].op.clone());
    let y: Vec<f64> = prepared.rows.iter().map(|&i| prepared.cache[&key][i]).collect();
    let columns = columns_of(&prepared.cache, &prepared.rows, &specs)?;
    Ok(keep_independent(prepared.rows, y, columns, constant))
}

fn keep_independent(rows: Vec<usize>, y: Vec<f64>, columns: Vec<(Term, Vec<f64>)>, constant: bool) -> Design {
    let one = vec![1.0; rows.len()];
    let mut refs: Vec<&[f64]> = Vec::new();
    if constant {
        refs.push(&one);
    }
    refs.extend(columns.iter().map(|c| c.1.as_slice()));
    let keep: HashSet<usize> = qr(&refs).keep.into_iter().collect();
    let mut x = Vec::new();
    let mut terms = Vec::new();
    let mut omitted = Vec::new();
    for (j, (term, column)) in columns.into_iter().enumerate() {
        if keep.contains(&(j + usize::from(constant))) {
            terms.push(term);
            x.push(column);
        } else {
            omitted.push(term.name);
        }
    }
    if constant {
        terms.push(constant_term());
        x.push(one);
    }
    Design { rows, y, x, terms, omitted, constant }
}

fn note_omitted(ctx: &mut Ctx, omitted: &[String]) {
    for name in omitted.iter().take(20) {
        ctx.print(&format!("note: {name} omitted because of collinearity."));
    }
}

// ---- variance estimators ------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
enum Vce {
    Classical,
    Hc1,
    Hc2,
    Hc3,
    Cluster(usize),
}

fn vce_option(ctx: &Ctx, c: &Command) -> Result<Vce, String> {
    if let Some(v) = c.option("cluster", 2) {
        return Ok(Vce::Cluster(ctx.s.data.index_of(v)?));
    }
    if let Some(text) = c.option("vce", 3) {
        let words: Vec<&str> = text.split_whitespace().collect();
        return match words.as_slice() {
            [w] if script::matches_abbrev(w, "robust", 1) => Ok(Vce::Hc1),
            ["hc2"] => Ok(Vce::Hc2),
            ["hc3"] => Ok(Vce::Hc3),
            ["ols"] | ["oim"] | ["conventional"] => Ok(Vce::Classical),
            [w, v] if script::matches_abbrev(w, "cluster", 2) => Ok(Vce::Cluster(ctx.s.data.index_of(v)?)),
            _ => Err(format!("vce({text}) is not supported")),
        };
    }
    Ok(if c.has("robust", 1) { Vce::Hc1 } else { Vce::Classical })
}

/// Cluster numbers 0.. for the estimation sample.
fn cluster_ids(data: &Dataset, var: usize, rows: &[usize]) -> (Vec<usize>, usize) {
    let mut map = HashMap::new();
    let ids = rows
        .iter()
        .map(|&i| {
            let next = map.len();
            *map.entry(key_of(data, &[var], i)).or_insert(next)
        })
        .collect();
    (ids, map.len())
}

/// `bread * (sum of s s') * bread` where `s` is the score of an observation or cluster.
fn sandwich(bread: &[Vec<f64>], x: &[Vec<f64>], u: &[f64], clusters: Option<(&[usize], usize)>) -> Vec<Vec<f64>> {
    let k = x.len();
    let mut meat = vec![vec![0.0; k]; k];
    let mut add = |s: &[f64]| {
        for a in 0..k {
            for b in 0..k {
                meat[a][b] += s[a] * s[b];
            }
        }
    };
    match clusters {
        Some((ids, g)) => {
            let mut sums = vec![vec![0.0; k]; g];
            for (i, &id) in ids.iter().enumerate() {
                for j in 0..k {
                    sums[id][j] += u[i] * x[j][i];
                }
            }
            sums.iter().for_each(|s| add(s));
        }
        None => {
            let mut s = vec![0.0; k];
            for i in 0..u.len() {
                for j in 0..k {
                    s[j] = u[i] * x[j][i];
                }
                add(&s);
            }
        }
    }
    let half: Vec<Vec<f64>> = (0..k).map(|a| (0..k).map(|b| (0..k).map(|m| bread[a][m] * meat[m][b]).sum()).collect()).collect();
    (0..k).map(|a| (0..k).map(|b| (0..k).map(|m| half[a][m] * bread[m][b]).sum()).collect()).collect()
}

fn scaled(mut m: Vec<Vec<f64>>, factor: f64) -> Vec<Vec<f64>> {
    m.iter_mut().for_each(|r| r.iter_mut().for_each(|v| *v *= factor));
    m
}

fn fitted(x: &[Vec<f64>], b: &[f64], n: usize) -> Vec<f64> {
    let mut out = vec![0.0; n];
    for (column, &beta) in x.iter().zip(b) {
        out.iter_mut().zip(column).for_each(|(o, v)| *o += beta * v);
    }
    out
}

/// `b' V^-1 b` for the coefficients `which`; `None` if their covariance is singular.
fn quadratic(v: &[Vec<f64>], b: &[f64], which: &[usize]) -> Option<f64> {
    if which.is_empty() {
        return Some(0.0);
    }
    let rows: Vec<Vec<f64>> = which.iter().map(|&i| which.iter().map(|&j| v[i][j]).collect()).collect();
    let values: Vec<f64> = which.iter().map(|&i| b[i]).collect();
    let solved = Matrix::from_rows(&rows).ok()?.solve(&values).ok()?;
    let q = dot(&values, &solved);
    q.is_finite().then_some(q)
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

fn total_squares(y: &[f64], centered: bool) -> f64 {
    let m = if centered { mean(y) } else { 0.0 };
    y.iter().map(|v| (v - m) * (v - m)).sum()
}

// ---- results ------------------------------------------------------------------------------------

fn level_of(c: &Command) -> Result<f64, String> {
    match c.option("level", 3) {
        Some(l) => l.parse().ok().filter(|l| *l > 0.0 && *l < 100.0).ok_or_else(|| "level() must be between 0 and 100".into()),
        None => Ok(95.0),
    }
}

/// Prints the coefficient table and returns it as sheet rows.
fn coefficient_table(ctx: &mut Ctx, est: &Estimate, level: f64, ratio: Option<&str>) -> Vec<Vec<Value>> {
    let stat = if est.df_r.is_some() { "t" } else { "z" };
    let title = ratio.unwrap_or("Coefficient");
    let crit = est.critical(level);
    let name_width = est.terms.iter().map(|t| table::width(&t.name)).chain([table::width(&est.depvar), 12]).max().unwrap_or(12);
    let above = match est.vce.as_str() {
        "Classical" => "",
        "Bootstrap" => "Bootstrap",
        "Jackknife" => "Jackknife",
        _ => "Robust",
    };
    let mut out = format!("{}\n", "-".repeat(name_width + 67));
    if !above.is_empty() {
        out.push_str(&format!("{} |             {above}\n", " ".repeat(name_width)));
    }
    out.push_str(&format!(
        "{} | {}  Std. err.      {stat}    P>|{stat}|     [{level}% conf. interval]\n{}+{}\n",
        pad_left(&est.depvar, name_width),
        pad_left(title, 11),
        "-".repeat(name_width + 1),
        "-".repeat(65)
    ));
    let mut rows = vec![["variable", title, "std err", stat, "p", "lower", "upper"].iter().map(|s| Value::text(s.to_string())).collect::<Vec<_>>()];
    for (i, term) in est.terms.iter().enumerate() {
        let (b, se) = (est.b[i], est.se(i));
        let t = b / se;
        let p = est.p_value(t);
        let (mut shown, mut shown_se, mut lo, mut hi) = (b, se, b - crit * se, b + crit * se);
        let apart = term.name.starts_with('/');
        if apart && term.name.contains("var(") {
            // a variance is never negative: its interval is symmetric in logarithms
            (lo, hi) = (b * (-crit * se / b).exp(), b * (crit * se / b).exp());
        } else if ratio.is_some() && !apart {
            (shown, shown_se, lo, hi) = (b.exp(), b.exp() * se, lo.exp(), hi.exp());
        }
        if apart && !est.terms[..i].iter().any(|t| t.name.starts_with('/')) {
            out.push_str(&format!("{}+{}\n", "-".repeat(name_width + 1), "-".repeat(65)));
        }
        // equations are set apart by a line with their name
        let (equation, short) = term.name.split_once(':').unwrap_or(("", &term.name));
        if !equation.is_empty() && !est.terms[..i].iter().any(|t| t.name.split_once(':').is_some_and(|x| x.0 == equation)) {
            if i > 0 {
                out.push_str(&format!("{}+{}\n", "-".repeat(name_width + 1), "-".repeat(65)));
            }
            out.push_str(&format!("{} |\n", pad_right(equation, name_width)));
        }
        out.push_str(&format!(
            "{} | {}  {}  {}   {}    {}   {}\n",
            pad_left(short, name_width),
            pad_left(&num(shown), 11),
            pad_left(&num(shown_se), 9),
            pad_left(&if apart { String::new() } else { fixed(t, 2) }, 7),
            pad_left(&if apart { String::new() } else { fixed(p, 3) }, 5),
            pad_left(&num(lo), 9),
            pad_left(&num(hi), 9)
        ));
        let mut row = vec![Value::text(term.name.clone())];
        row.extend([shown, shown_se, t, p, lo, hi].map(number_value));
        rows.push(row);
    }
    out.push_str(&"-".repeat(name_width + 67));
    ctx.print(&out);
    // the same numbers as r(table), with a column for each coefficient
    let column = |k: usize| -> Vec<f64> { rows[1..].iter().map(|r| r[k].as_f64().unwrap_or(f64::NAN)).collect() };
    let mut m: Vec<Vec<f64>> = (1..=6).map(column).collect();
    m.extend([est.df_r.unwrap_or(f64::NAN), crit, f64::from(u8::from(ratio.is_some()))].map(|x| vec![x; est.terms.len()]));
    let labels = ["b", "se", stat, "pvalue", "ll", "ul", "df", "crit", "eform"].map(String::from).to_vec();
    ctx.s.r_mat.insert("table".into(), Arc::new(Mat::from_rows(&m).named(labels, est.terms.iter().map(|t| t.name.clone()).collect())));
    rows
}

/// Header lines, two columns of "name = value".
fn summary_lines(ctx: &mut Ctx, title: &str, lines: &[(String, String)]) {
    let mut out = format!("\n{title}\n");
    for (name, value) in lines {
        out.push_str(&format!("{} = {}\n", pad_right(name, 22), pad_left(value, 10)));
    }
    ctx.print(&out);
}

/// Fills `e()` from an estimate.
fn publish(ctx: &mut Ctx, est: &Estimate) {
    ctx.s.e.clear();
    ctx.s.e_mat.clear();
    for (name, value) in &est.stats {
        ctx.s.e.insert(name.clone(), Val::Num(*value));
    }
    if let Some(df) = est.df_r {
        ctx.s.e.insert("df_r".into(), Val::Num(df));
    }
    ctx.s.e.insert("cmd".into(), Val::Str(est.cmd.clone()));
    ctx.s.e.insert("depvar".into(), Val::Str(est.depvar.clone()));
}

/// Stores the results as the current estimate: `e()`, `_b[]`, `e(sample)`.
fn post(ctx: &mut Ctx, est: Estimate, rows: &[usize], mut table: Vec<Vec<Value>>) {
    publish(ctx, &est);
    for (name, value) in &est.stats {
        if matches!(
            name.as_str(),
            "N" | "r2"
                | "r2_a"
                | "rmse"
                | "F"
                | "ll"
                | "chi2"
                | "r2_p"
                | "N_clust"
                | "N_g"
                | "r2_w"
                | "r2_b"
                | "r2_o"
                | "sigma_u"
                | "sigma_e"
                | "rho"
                | "aic"
                | "bic"
        ) {
            table.push(vec![Value::text(name.clone()), number_value(*value)]);
        }
    }
    let mut sample = vec![false; ctx.s.data.n];
    rows.iter().for_each(|&i| sample[i] = true);
    ctx.s.data.sample = sample;
    ctx.s.estimate = Some(est);
    ctx.table = Some(table);
}

fn check_finite(v: &[Vec<f64>]) -> Result<(), String> {
    if v.iter().flatten().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err("the variance matrix could not be computed (check the number of observations)".into())
    }
}

// ---- linear regression --------------------------------------------------------------------------

fn split_words(body: &str) -> Result<(String, Vec<String>), String> {
    let mut words = script::words(body).into_iter();
    let depvar = words.next().ok_or("a dependent variable is needed")?;
    Ok((depvar, words.collect()))
}

pub fn regress(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("robust", 1), ("vce", 3), ("cluster", 2), ("noconstant", 4), ("level", 3), ("beta", 4)])?;
    let (depvar, words) = split_words(&c.body)?;
    let vce = vce_option(ctx, c)?;
    let extra: Vec<usize> = match vce {
        Vce::Cluster(v) => vec![v],
        _ => Vec::new(),
    };
    let d = design(ctx, c, &depvar, &words, !c.has("noconstant", 4), &extra)?;
    let (n, k) = (d.rows.len(), d.x.len());
    if k == 0 {
        return Err("no regressors".into());
    }
    if n <= k {
        return Err("insufficient observations".into());
    }
    let refs: Vec<&[f64]> = d.x.iter().map(Vec::as_slice).collect();
    let q = qr(&refs);
    let b = q.coefficients(&d.y);
    let hat = fitted(&d.x, &b, n);
    let resid: Vec<f64> = d.y.iter().zip(&hat).map(|(y, h)| y - h).collect();
    let rss = dot(&resid, &resid);
    let tss = total_squares(&d.y, d.constant);
    let mss = tss - rss;
    let df_resid = (n - k) as f64;
    let xtx = q.xtx_inverse();
    let mut df_r = df_resid;
    let mut clusters = None;
    let v = match vce {
        Vce::Classical => scaled(xtx.clone(), rss / df_resid),
        Vce::Hc1 => scaled(sandwich(&xtx, &d.x, &resid, None), n as f64 / df_resid),
        Vce::Hc2 | Vce::Hc3 => {
            let power = if vce == Vce::Hc2 { 0.5 } else { 1.0 };
            let u: Vec<f64> = (0..n)
                .map(|i| {
                    let h: f64 = (0..k).map(|a| d.x[a][i] * (0..k).map(|m| xtx[a][m] * d.x[m][i]).sum::<f64>()).sum();
                    resid[i] / (1.0 - h).max(1e-12).powf(power)
                })
                .collect();
            sandwich(&xtx, &d.x, &u, None)
        }
        Vce::Cluster(var) => {
            let (ids, g) = cluster_ids(&ctx.s.data, var, &d.rows);
            if g < 2 {
                return Err("at least two clusters are needed".into());
            }
            clusters = Some((var, g));
            df_r = (g - 1) as f64;
            scaled(sandwich(&xtx, &d.x, &resid, Some((&ids, g))), g as f64 / (g - 1) as f64 * (n - 1) as f64 / df_resid)
        }
    };
    check_finite(&v)?;
    let slopes: Vec<usize> = (0..k - usize::from(d.constant)).collect();
    let df_m = slopes.len();
    let f = if df_m == 0 { Some(0.0) } else { quadratic(&v, &b, &slopes).map(|w| w / df_m as f64) };
    let f = f.unwrap_or(f64::NAN);
    let prob_f = if df_m == 0 || !f.is_finite() { f64::NAN } else { f_tail(f, df_m as f64, df_r) };
    let r2 = if tss > 0.0 { 1.0 - rss / tss } else { f64::NAN };
    let r2_a = 1.0 - (1.0 - r2) * (n - usize::from(d.constant)) as f64 / df_resid;
    let rmse = (rss / df_resid).sqrt();
    let ll = -(n as f64) / 2.0 * ((2.0 * std::f64::consts::PI).ln() + (rss / n as f64).ln() + 1.0);
    note_omitted(ctx, &d.omitted);
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        (format!("F({df_m}, {df_r:.0})"), fixed(f, 2)),
        ("Prob > F".into(), fixed(prob_f, 4)),
        ("R-squared".into(), fixed(r2, 4)),
        ("Adj R-squared".into(), fixed(r2_a, 4)),
        ("Root MSE".into(), num(rmse)),
    ];
    if let Some((_, g)) = clusters {
        lines.push(("Number of clusters".into(), g.to_string()));
    }
    let title = if vce == Vce::Classical {
        let body = vec![
            vec!["Model".to_string(), num(mss), df_m.to_string(), num(mss / df_m.max(1) as f64)],
            vec!["Residual".to_string(), num(rss), format!("{df_resid:.0}"), num(rss / df_resid)],
            Vec::new(),
            vec!["Total".to_string(), num(tss), (n - usize::from(d.constant)).to_string(), num(tss / (n - usize::from(d.constant)) as f64)],
        ];
        ctx.print(&render(&["Source".into(), "SS".into(), "df".into(), "MS".into()], &body));
        "Linear regression (OLS)"
    } else {
        "Linear regression"
    };
    summary_lines(ctx, title, &lines);
    let mut stats = vec![
        ("N", n as f64),
        ("df_m", df_m as f64),
        ("F", f),
        ("r2", r2),
        ("r2_a", r2_a),
        ("rmse", rmse),
        ("mss", mss),
        ("rss", rss),
        ("ll", ll),
        ("rank", k as f64),
    ];
    if let Some((_, g)) = clusters {
        stats.push(("N_clust", g as f64));
    }
    let est = Estimate {
        cmd: "regress".into(),
        depvar,
        terms: d.terms,
        b,
        v,
        df_r: Some(df_r),
        link: Link::Identity,
        stats: stats.into_iter().map(|(a, b)| (a.to_string(), b)).collect(),
        vce: match vce {
            Vce::Classical => "Classical",
            Vce::Hc1 => "HC1",
            Vce::Hc2 => "HC2",
            Vce::Hc3 => "HC3",
            Vce::Cluster(_) => "Cluster",
        }
        .into(),
        xtx_inv: Some(xtx),
        group: None,
        effects: HashMap::new(),
        offset: None,
        trials: None,
        family: None,
    };
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &est, level, None);
    if c.has("beta", 4) {
        let sd = |v: &[f64]| (total_squares(v, true) / (v.len() - 1).max(1) as f64).sqrt();
        let sy = sd(&d.y);
        let mut text = String::from("Standardized (beta) coefficients:\n");
        for i in 0..df_m {
            text.push_str(&format!("{}  {}\n", pad_left(&est.terms[i].name, 12), num(est.b[i] * sd(&d.x[i]) / sy)));
        }
        ctx.print(&text);
    }
    post(ctx, est, &d.rows, table);
    Ok(())
}

// ---- instrumental variables ---------------------------------------------------------------------

pub fn ivregress(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("robust", 1), ("vce", 3), ("noconstant", 4), ("level", 3), ("small", 5), ("first", 5)])?;
    let rest = c.body.strip_prefix("2sls ").ok_or("only ivregress 2sls is supported")?;
    let mut depvar = None;
    let mut exogenous = Vec::new();
    let mut endogenous = Vec::new();
    let mut instruments = Vec::new();
    for word in script::words(rest) {
        match word.strip_prefix('(').and_then(|w| w.strip_suffix(')')).filter(|w| w.contains('=')) {
            Some(group) => {
                let (a, b) = group.split_once('=').unwrap_or((group, ""));
                endogenous.extend(script::words(a));
                instruments.extend(script::words(b));
            }
            None if depvar.is_none() => depvar = Some(word),
            None => exogenous.push(word),
        }
    }
    let depvar = depvar.ok_or("ivregress needs a dependent variable")?;
    if endogenous.is_empty() {
        return Err("give the endogenous variables and instruments as (x = z1 z2)".into());
    }
    let vce = vce_option(ctx, c)?;
    let constant = !c.has("noconstant", 4);
    let extra: Vec<usize> = match vce {
        Vce::Cluster(v) => vec![v],
        _ => Vec::new(),
    };
    let dependent = Spec { parts: component(ctx, &depvar, false)?, full: false };
    let endo = parse_specs(ctx, &endogenous)?;
    let exo = parse_specs(ctx, &exogenous)?;
    let inst = parse_specs(ctx, &instruments)?;
    let all: Vec<&Spec> = endo.iter().chain(&exo).chain(&inst).chain([&dependent]).collect();
    let prepared = prepare(ctx, c, &all, &extra)?;
    let rows = prepared.rows.clone();
    let n = rows.len();
    let key = (dependent.parts[0].var.clone(), dependent.parts[0].op.clone());
    let y: Vec<f64> = rows.iter().map(|&i| prepared.cache[&key][i]).collect();
    // endogenous regressors first, then the exogenous ones
    let endo_columns = columns_of(&prepared.cache, &rows, &endo)?;
    let endo_count = endo_columns.len();
    let exo_columns = columns_of(&prepared.cache, &rows, &exo)?;
    let inst_columns = columns_of(&prepared.cache, &rows, &inst)?;
    let instrument_names: Vec<String> = exo_columns.iter().chain(&inst_columns).map(|c| c.0.name.clone()).collect();
    let mut z: Vec<(Term, Vec<f64>)> = exo_columns.clone();
    z.extend(inst_columns);
    let z = keep_independent(rows.clone(), y.clone(), z, constant);
    let d = keep_independent(rows.clone(), y, endo_columns.into_iter().chain(exo_columns).collect(), constant);
    let k = d.x.len();
    if z.x.len() < k {
        return Err("the equation is not identified: add instruments".into());
    }
    if n <= k {
        return Err("insufficient observations".into());
    }
    // first stage: project every regressor on the instruments
    let zq = qr(&z.x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let x_hat: Vec<Vec<f64>> = d.x.iter().map(|column| fitted(&z.x, &zq.coefficients(column), n)).collect();
    let q = qr(&x_hat.iter().map(Vec::as_slice).collect::<Vec<_>>());
    if q.keep.len() < k {
        return Err("the instruments do not identify all coefficients".into());
    }
    let b = q.coefficients(&d.y);
    let hat = fitted(&d.x, &b, n);
    let resid: Vec<f64> = d.y.iter().zip(&hat).map(|(y, h)| y - h).collect();
    let rss = dot(&resid, &resid);
    let small = c.has("small", 5);
    let divisor = if small { (n - k) as f64 } else { n as f64 };
    let bread = q.xtx_inverse();
    let mut df_r = small.then_some((n - k) as f64);
    let v = match vce {
        Vce::Classical => scaled(bread.clone(), rss / divisor),
        Vce::Cluster(var) => {
            let (ids, g) = cluster_ids(&ctx.s.data, var, &d.rows);
            if g < 2 {
                return Err("at least two clusters are needed".into());
            }
            if small {
                df_r = Some((g - 1) as f64);
            }
            let factor = if small { g as f64 / (g - 1) as f64 * (n - 1) as f64 / (n - k) as f64 } else { 1.0 };
            scaled(sandwich(&bread, &x_hat, &resid, Some((&ids, g))), factor)
        }
        _ => scaled(sandwich(&bread, &x_hat, &resid, None), if small { n as f64 / (n - k) as f64 } else { 1.0 }),
    };
    check_finite(&v)?;
    let slopes: Vec<usize> = (0..k - usize::from(constant)).collect();
    let wald = quadratic(&v, &b, &slopes).unwrap_or(f64::NAN);
    let tss = total_squares(&d.y, constant);
    let r2 = 1.0 - rss / tss;
    let rmse = (rss / divisor).sqrt();
    note_omitted(ctx, &d.omitted);
    summary_lines(
        ctx,
        "Instrumental variables (2SLS) regression",
        &[
            ("Number of obs".into(), n.to_string()),
            (format!("Wald chi2({})", slopes.len()), fixed(wald, 2)),
            ("Prob > chi2".into(), fixed(chi2_tail(wald, slopes.len() as f64), 4)),
            ("R-squared".into(), fixed(r2, 4)),
            ("Root MSE".into(), num(rmse)),
        ],
    );
    let instrumented: Vec<String> = d.terms.iter().take(endo_count).map(|t| t.name.clone()).collect();
    let est = Estimate {
        cmd: "ivregress".into(),
        depvar,
        terms: d.terms,
        b,
        v,
        df_r,
        link: Link::Identity,
        stats: [("N", n as f64), ("chi2", wald), ("r2", r2), ("rmse", rmse), ("rss", rss), ("rank", k as f64)].map(|(a, b)| (a.to_string(), b)).to_vec(),
        vce: if vce == Vce::Classical { "Classical".into() } else { "Robust".into() },
        xtx_inv: None,
        group: None,
        effects: HashMap::new(),
        offset: None,
        trials: None,
        family: None,
    };
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &est, level, None);
    ctx.print(&format!("Instrumented: {}\nInstruments:  {}", instrumented.join(" "), instrument_names.join(" ")));
    post(ctx, est, &d.rows, table);
    Ok(())
}

// ---- binary and count outcomes ------------------------------------------------------------------

struct Ml {
    b: Vec<f64>,
    /// inverse of the negative Hessian
    cov: Vec<Vec<f64>>,
    ll: f64,
    /// d log-likelihood / d xb, per observation
    score: Vec<f64>,
}

/// Log-likelihood, score and weight (minus the second derivative) of one observation.
fn likelihood(link: Link, y: f64, xb: f64) -> (f64, f64, f64) {
    match link {
        Link::Logit => {
            let p = 1.0 / (1.0 + (-xb).exp());
            // ln p and ln(1-p) without overflow
            let ln_p = -softplus(-xb);
            let ln_q = -softplus(xb);
            (y * ln_p + (1.0 - y) * ln_q, y - p, p * (1.0 - p))
        }
        Link::Probit => {
            let q = if y > 0.5 { 1.0 } else { -1.0 };
            let cdf = special::norm_cdf(q * xb).max(1e-300);
            let lambda = q * special::norm_pdf(xb) / cdf;
            (cdf.ln(), lambda, lambda * (lambda + xb))
        }
        _ => {
            let mu = xb.min(700.0).exp();
            (y * xb - mu - special::ln_gamma(y + 1.0), y - mu, mu)
        }
    }
}

fn softplus(v: f64) -> f64 {
    if v > 0.0 {
        v + (-v).exp().ln_1p()
    } else {
        v.exp().ln_1p()
    }
}

fn newton(ctx: &mut Ctx, x: &[Vec<f64>], y: &[f64], link: Link, offset: &[f64]) -> Result<Ml, String> {
    let (n, k) = (y.len(), x.len());
    // work with columns of unit size
    let scale: Vec<f64> = x.iter().map(|c| (dot(c, c) / n as f64).sqrt().max(1e-300)).collect();
    let z: Vec<Vec<f64>> = x.iter().zip(&scale).map(|(c, s)| c.iter().map(|v| v / s).collect()).collect();
    let index = |b: &[f64]| -> Vec<f64> { fitted(&z, b, n).iter().zip(offset).map(|(v, o)| v + o).collect() };
    let total = |b: &[f64]| -> f64 {
        let xb = index(b);
        y.iter().zip(&xb).map(|(&y, &v)| likelihood(link, y, v).0).sum()
    };
    let mut b = vec![0.0; k];
    let mut ll = total(&b);
    for _ in 0..100 {
        ctx.step()?;
        let xb = index(&b);
        let parts: Vec<(f64, f64, f64)> = y.iter().zip(&xb).map(|(&y, &v)| likelihood(link, y, v)).collect();
        let gradient: Vec<f64> = z.iter().map(|c| c.iter().zip(&parts).map(|(v, p)| v * p.1).sum()).collect();
        let hessian: Vec<Vec<f64>> = (0..k).map(|a| (0..k).map(|m| (0..n).map(|i| z[a][i] * parts[i].2 * z[m][i]).sum()).collect()).collect();
        let step = Matrix::from_rows(&hessian)
            .and_then(|h| h.solve(&gradient))
            .map_err(|_| "the model cannot be estimated: the outcome may be perfectly predicted")?;
        let decrement = dot(&step, &gradient);
        let mut size = 1.0;
        let mut accepted = false;
        for _ in 0..40 {
            let trial: Vec<f64> = b.iter().zip(&step).map(|(b, s)| b + size * s).collect();
            let value = total(&trial);
            if value.is_finite() && value >= ll - 1e-12 * ll.abs() {
                b = trial;
                ll = value;
                accepted = true;
                break;
            }
            size /= 2.0;
        }
        if !accepted || decrement.abs() < 1e-10 {
            break;
        }
    }
    let xb = index(&b);
    let parts: Vec<(f64, f64, f64)> = y.iter().zip(&xb).map(|(&y, &v)| likelihood(link, y, v)).collect();
    if link != Link::Log && y.iter().zip(&xb).all(|(&y, &v)| (y - link.value(v)).abs() < 1e-4) {
        return Err("the outcome is perfectly predicted; estimates do not exist".into());
    }
    let gradient: f64 = z.iter().map(|c| c.iter().zip(&parts).map(|(v, p)| v * p.1).sum::<f64>().abs()).fold(0.0, f64::max);
    if !(gradient < 1e-3 * (n as f64).max(1.0)) || b.iter().any(|v| !v.is_finite() || v.abs() > 1e8) {
        return Err("convergence not achieved".into());
    }
    let hessian: Vec<Vec<f64>> = (0..k).map(|a| (0..k).map(|m| (0..n).map(|i| z[a][i] * parts[i].2 * z[m][i]).sum()).collect()).collect();
    let inverse = Matrix::from_rows(&hessian).and_then(|h| h.inverse()).map_err(|_| "the variance matrix is singular")?;
    let cov = (0..k).map(|a| (0..k).map(|m| inverse[(a, m)] / (scale[a] * scale[m])).collect()).collect();
    Ok(Ml { b: b.iter().zip(&scale).map(|(b, s)| b / s).collect(), cov, ll, score: parts.iter().map(|p| p.1).collect() })
}

pub fn maximum_likelihood(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[
        ("robust", 1),
        ("vce", 3),
        ("cluster", 2),
        ("noconstant", 4),
        ("level", 3),
        ("or", 2),
        ("irr", 3),
        ("offset", 3),
        ("exposure", 1),
        ("nolog", 5),
    ])?;
    let (depvar, words) = split_words(&c.body)?;
    let vce = vce_option(ctx, c)?;
    let extra = limited::extra_variables(ctx, c, &vce)?;
    let constant = !c.has("noconstant", 4);
    let mut d = design(ctx, c, &depvar, &words, constant, &extra)?;
    let link = match c.name.as_str() {
        "probit" => Link::Probit,
        "poisson" => Link::Log,
        _ => Link::Logit,
    };
    let (n, k) = (d.rows.len(), d.x.len());
    if k == 0 || n <= k {
        return Err("insufficient observations".into());
    }
    if link == Link::Log {
        if d.y.iter().any(|&v| v < 0.0) {
            return Err("poisson needs a dependent variable that is never negative".into());
        }
        if d.y.iter().all(|&v| v == 0.0) {
            return Err("outcome does not vary".into());
        }
    } else {
        d.y.iter_mut().for_each(|v| *v = f64::from(u8::from(*v != 0.0)));
        if d.y.iter().all(|&v| v == d.y[0]) {
            return Err("outcome does not vary".into());
        }
    }
    if link != Link::Log && c.has("exposure", 1) {
        return Err("option exposure not allowed".into());
    }
    let offset = limited::offset_option(ctx, c)?;
    let shift = limited::offset_values(ctx, offset.as_deref(), &d.rows)?;
    if shift.iter().any(|v| !v.is_finite()) {
        return Err("exposure() must be greater than zero".into());
    }
    let fit = newton(ctx, &d.x, &d.y, link, &shift)?;
    let mut clusters = None;
    let v = match vce {
        Vce::Classical => fit.cov.clone(),
        Vce::Cluster(var) => {
            let (ids, g) = cluster_ids(&ctx.s.data, var, &d.rows);
            if g < 2 {
                return Err("at least two clusters are needed".into());
            }
            clusters = Some(g);
            scaled(sandwich(&fit.cov, &d.x, &fit.score, Some((&ids, g))), g as f64 / (g - 1) as f64)
        }
        _ => scaled(sandwich(&fit.cov, &d.x, &fit.score, None), n as f64 / (n - 1) as f64),
    };
    check_finite(&v)?;
    // log-likelihood of the constant-only model
    let ybar = mean(&d.y);
    let ll_0: f64 = if offset.is_some() {
        // with an offset it has no closed form
        let one = if constant { vec![vec![1.0; n]] } else { Vec::new() };
        if constant {
            newton(ctx, &one, &d.y, link, &shift)?.ll
        } else {
            d.y.iter().zip(&shift).map(|(&y, &o)| likelihood(link, y, o).0).sum()
        }
    } else if link == Link::Log {
        d.y.iter().map(|&y| if constant { y * ybar.ln() - ybar } else { -1.0 } - special::ln_gamma(y + 1.0)).sum()
    } else {
        let p: f64 = if constant { ybar } else { 0.5 };
        d.y.iter().map(|&y| if y > 0.0 { p.ln() } else { (1.0 - p).ln() }).sum()
    };
    let slopes: Vec<usize> = (0..k - usize::from(constant)).collect();
    let chi2 = if vce == Vce::Classical { 2.0 * (fit.ll - ll_0) } else { quadratic(&v, &fit.b, &slopes).unwrap_or(f64::NAN) };
    let pseudo = 1.0 - fit.ll / ll_0;
    let df_m = slopes.len();
    let prob = if df_m == 0 { f64::NAN } else { chi2_tail(chi2, df_m as f64) };
    note_omitted(ctx, &d.omitted);
    let title = match c.name.as_str() {
        "probit" => "Probit regression",
        "poisson" => "Poisson regression",
        _ => "Logistic regression",
    };
    let kind = if vce == Vce::Classical { "LR" } else { "Wald" };
    let mut lines = vec![
        ("Number of obs".to_string(), n.to_string()),
        (format!("{kind} chi2({df_m})"), fixed(chi2, 2)),
        ("Prob > chi2".into(), fixed(prob, 4)),
        ("Log likelihood".into(), table::general(fit.ll, 12)),
        ("Pseudo R2".into(), fixed(pseudo, 4)),
    ];
    if let Some(g) = clusters {
        lines.push(("Number of clusters".into(), g.to_string()));
    }
    summary_lines(ctx, title, &lines);
    let ratio = match c.name.as_str() {
        "logistic" => Some("Odds ratio"),
        "logit" if c.has("or", 2) => Some("Odds ratio"),
        "poisson" if c.has("irr", 3) => Some("IRR"),
        _ => None,
    };
    let aic = -2.0 * fit.ll + 2.0 * k as f64;
    let bic = -2.0 * fit.ll + (n as f64).ln() * k as f64;
    let mut stats = vec![
        ("N", n as f64),
        ("ll", fit.ll),
        ("ll_0", ll_0),
        ("chi2", chi2),
        ("r2_p", pseudo),
        ("df_m", df_m as f64),
        ("rank", k as f64),
        ("aic", aic),
        ("bic", bic),
    ];
    if let Some(g) = clusters {
        stats.push(("N_clust", g as f64));
    }
    let est = Estimate {
        cmd: c.name.clone(),
        depvar,
        terms: d.terms,
        b: fit.b,
        v,
        df_r: None,
        link,
        stats: stats.into_iter().map(|(a, b)| (a.to_string(), b)).collect(),
        vce: if vce == Vce::Classical { "Classical".into() } else { "Robust".into() },
        xtx_inv: None,
        group: None,
        effects: HashMap::new(),
        offset,
        trials: None,
        family: None,
    };
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &est, level, ratio);
    post(ctx, est, &d.rows, table);
    Ok(())
}

// ---- absorbed and panel effects -----------------------------------------------------------------

struct Within {
    ids: Vec<usize>,
    groups: usize,
    sizes: Vec<f64>,
    y_means: Vec<f64>,
    x_means: Vec<Vec<f64>>,
}

fn group_means(values: &[f64], ids: &[usize], sizes: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; sizes.len()];
    ids.iter().zip(values).for_each(|(&g, v)| out[g] += v);
    out.iter_mut().zip(sizes).for_each(|(s, n)| *s /= n);
    out
}

fn within(data: &Dataset, group: usize, d: &Design) -> Within {
    let (ids, groups) = cluster_ids(data, group, &d.rows);
    let mut sizes = vec![0.0; groups];
    ids.iter().for_each(|&g| sizes[g] += 1.0);
    let y_means = group_means(&d.y, &ids, &sizes);
    let x_means = d.x.iter().map(|c| group_means(c, &ids, &sizes)).collect();
    Within { ids, groups, sizes, y_means, x_means }
}

/// `v - theta * group mean + shift`
fn transform(v: &[f64], means: &[f64], ids: &[usize], theta: &[f64], shift: f64) -> Vec<f64> {
    v.iter().zip(ids).map(|(x, &g)| x - theta[g] * means[g] + shift).collect()
}

struct Absorbed {
    est: Estimate,
    rows: Vec<usize>,
    omitted: Vec<String>,
    n: usize,
    groups: usize,
    within_r2: f64,
    between_r2: f64,
    overall_r2: f64,
    rss: f64,
    total_rss_pooled: f64,
    y: Vec<f64>,
    effects: Vec<f64>,
    xb: Vec<f64>,
}

fn squared_correlation(a: &[f64], b: &[f64]) -> f64 {
    let (ma, mb) = (mean(a), mean(b));
    let sab: f64 = a.iter().zip(b).map(|(x, y)| (x - ma) * (y - mb)).sum();
    let saa = total_squares(a, true);
    let sbb = total_squares(b, true);
    if saa > 0.0 && sbb > 0.0 {
        sab * sab / (saa * sbb)
    } else {
        0.0
    }
}

/// Least squares after removing group means; `areg` counts the absorbed dummies in its small
/// sample corrections, `xtreg, fe` does not.
fn fixed_effects(ctx: &mut Ctx, c: &Command, group: usize, areg: bool) -> Result<Absorbed, String> {
    let (depvar, words) = split_words(&c.body)?;
    let mut vce = vce_option(ctx, c)?;
    if !areg && matches!(vce, Vce::Hc1 | Vce::Hc2 | Vce::Hc3) {
        // xtreg's robust errors are clustered on the panel
        vce = Vce::Cluster(group);
    }
    let mut extra = vec![group];
    if let Vce::Cluster(v) = vce {
        extra.push(v);
    }
    let d = design(ctx, c, &depvar, &words, true, &extra)?;
    let n = d.rows.len();
    let w = within(&ctx.s.data, group, &d);
    let one = vec![1.0; w.groups];
    let k_all = d.x.len() - 1;
    // demeaned columns, with the grand mean added back so that the constant stays meaningful
    let grand: Vec<f64> = d.x.iter().take(k_all).map(|c| mean(c)).collect();
    let mut columns = Vec::new();
    for j in 0..k_all {
        columns.push(transform(&d.x[j], &w.x_means[j], &w.ids, &one, 0.0));
    }
    // variables constant within every group vanish
    let spread: Vec<bool> = (0..k_all).map(|j| dot(&columns[j], &columns[j]) > 1e-18 * dot(&d.x[j], &d.x[j]).max(1e-300)).collect();
    let candidates: Vec<usize> = (0..k_all).filter(|&j| spread[j]).collect();
    let independent = qr(&candidates.iter().map(|&j| columns[j].as_slice()).collect::<Vec<_>>()).keep;
    let used: Vec<usize> = independent.into_iter().map(|i| candidates[i]).collect();
    let mut omitted = d.omitted.clone();
    omitted.extend((0..k_all).filter(|j| !used.contains(j)).map(|j| d.terms[j].name.clone()));
    let mut x: Vec<Vec<f64>> = used.iter().map(|&j| columns[j].iter().map(|v| v + grand[j]).collect()).collect();
    x.push(vec![1.0; n]);
    let ybar = mean(&d.y);
    let y: Vec<f64> = transform(&d.y, &w.y_means, &w.ids, &one, ybar);
    let k = x.len();
    let slopes_count = k - 1;
    let absorbed_df = n as i64 - w.groups as i64 - slopes_count as i64;
    if absorbed_df <= 0 {
        return Err("insufficient observations".into());
    }
    let q = qr(&x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let b = q.coefficients(&y);
    let hat = fitted(&x, &b, n);
    let resid: Vec<f64> = y.iter().zip(&hat).map(|(y, h)| y - h).collect();
    let rss = dot(&resid, &resid);
    let bread = q.xtx_inverse();
    let mut df_r = absorbed_df as f64;
    let mut clusters = None;
    let total_k = if areg { k + w.groups - 1 } else { k };
    let v = match vce {
        Vce::Classical => scaled(bread.clone(), rss / absorbed_df as f64),
        Vce::Cluster(var) => {
            let (ids, g) = cluster_ids(&ctx.s.data, var, &d.rows);
            if g < 2 {
                return Err("at least two clusters are needed".into());
            }
            clusters = Some(g);
            df_r = (g - 1) as f64;
            let factor = g as f64 / (g - 1) as f64 * (n - 1) as f64 / (n.saturating_sub(total_k)).max(1) as f64;
            scaled(sandwich(&bread, &x, &resid, Some((&ids, g))), factor)
        }
        _ => scaled(sandwich(&bread, &x, &resid, None), n as f64 / absorbed_df as f64),
    };
    check_finite(&v)?;
    // effects of the original regressors
    let mut xb = vec![b[k - 1]; n];
    for (i, &j) in used.iter().enumerate() {
        xb.iter_mut().zip(&d.x[j]).for_each(|(o, v)| *o += b[i] * v);
    }
    let effects: Vec<f64> =
        (0..w.groups).map(|g| w.y_means[g] - b[k - 1] - used.iter().enumerate().map(|(i, &j)| b[i] * w.x_means[j][g]).sum::<f64>()).collect();
    let within_tss = total_squares(&y, true);
    let between_xb = group_means(&xb, &w.ids, &w.sizes);
    // pooled regression without effects, for the F test that all effects are zero
    let mut pooled: Vec<Vec<f64>> = used.iter().map(|&j| d.x[j].clone()).collect();
    pooled.push(vec![1.0; n]);
    let pq = qr(&pooled.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let pooled_hat = fitted(&pooled, &pq.coefficients(&d.y), n);
    let pooled_rss: f64 = d.y.iter().zip(&pooled_hat).map(|(y, h)| (y - h) * (y - h)).sum();
    let mut keys = HashMap::new();
    for (&row, &g) in d.rows.iter().zip(&w.ids) {
        keys.insert(key_of(&ctx.s.data, &[group], row), effects[g]);
    }
    let mut terms: Vec<Term> = used.iter().map(|&j| d.terms[j].clone()).collect();
    terms.push(constant_term());
    let mut stats = vec![("N".to_string(), n as f64), ("N_g".to_string(), w.groups as f64), ("rss".to_string(), rss), ("rank".to_string(), k as f64)];
    if let Some(g) = clusters {
        stats.push(("N_clust".into(), g as f64));
    }
    let est = Estimate {
        cmd: if areg { "areg".into() } else { "xtreg".into() },
        depvar,
        terms,
        b,
        v,
        df_r: Some(df_r),
        link: Link::Identity,
        stats,
        vce: if vce == Vce::Classical { "Classical".into() } else { "Robust".into() },
        xtx_inv: None,
        group: Some(ctx.s.data.vars[group].name.clone()),
        effects: keys,
        offset: None,
        trials: None,
        family: None,
    };
    Ok(Absorbed {
        est,
        rows: d.rows.clone(),
        omitted,
        n,
        groups: w.groups,
        within_r2: 1.0 - rss / within_tss,
        between_r2: squared_correlation(&between_xb, &w.y_means),
        overall_r2: squared_correlation(&xb, &d.y),
        rss,
        total_rss_pooled: pooled_rss,
        y: d.y,
        effects: w.ids.iter().map(|&g| effects[g]).collect(),
        xb,
    })
}

pub fn areg(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("absorb", 6), ("robust", 1), ("vce", 3), ("cluster", 2), ("level", 3)])?;
    let group = ctx.s.data.index_of(c.option("absorb", 6).ok_or("areg needs absorb(variable)")?)?;
    let mut r = fixed_effects(ctx, c, group, true)?;
    let tss = total_squares(&r.y, true);
    let r2 = 1.0 - r.rss / tss;
    let df = (r.n - r.groups - (r.est.b.len() - 1)) as f64;
    let r2_a = 1.0 - (1.0 - r2) * (r.n - 1) as f64 / df;
    let slopes: Vec<usize> = (0..r.est.b.len() - 1).collect();
    let f = quadratic(&r.est.v, &r.est.b, &slopes).map_or(f64::NAN, |w| w / slopes.len().max(1) as f64);
    for (k, v) in [("r2", r2), ("r2_a", r2_a), ("F", f), ("rmse", (r.rss / df).sqrt())] {
        r.est.stats.push((k.into(), v));
    }
    note_omitted(ctx, &r.omitted);
    summary_lines(
        ctx,
        "Linear regression, absorbing indicators",
        &[
            ("Number of obs".into(), r.n.to_string()),
            ("Absorbed categories".into(), r.groups.to_string()),
            (format!("F({}, {:.0})", slopes.len(), r.est.df_r.unwrap_or(0.0)), fixed(f, 2)),
            ("R-squared".into(), fixed(r2, 4)),
            ("Adj R-squared".into(), fixed(r2_a, 4)),
            ("Root MSE".into(), num((r.rss / df).sqrt())),
        ],
    );
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &r.est, level, None);
    post(ctx, r.est, &r.rows, table);
    Ok(())
}

pub fn xtreg(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("fe", 2), ("re", 2), ("robust", 1), ("vce", 3), ("cluster", 2), ("level", 3), ("theta", 5)])?;
    let panel = ctx.s.panel.clone().ok_or("declare the panel first: xtset panelvar")?;
    let group = ctx.s.data.index_of(&panel)?;
    if c.has("fe", 2) {
        let mut r = fixed_effects(ctx, c, group, false)?;
        let k = r.est.b.len() - 1;
        let df = (r.n - r.groups - k) as f64;
        let sigma_e = (r.rss / df).sqrt();
        let mut keys: Vec<&String> = r.est.effects.keys().collect();
        keys.sort();
        let values: Vec<f64> = keys.iter().map(|k| r.est.effects[*k]).collect();
        let sigma_u = if r.groups > 1 { (total_squares(&values, true) / (r.groups - 1) as f64).sqrt() } else { 0.0 };
        let rho = sigma_u * sigma_u / (sigma_u * sigma_u + sigma_e * sigma_e);
        let corr = {
            let (a, b) = (&r.effects, &r.xb);
            let (ma, mb) = (mean(a), mean(b));
            let s: f64 = a.iter().zip(b).map(|(x, y)| (x - ma) * (y - mb)).sum();
            s / (total_squares(a, true) * total_squares(b, true)).sqrt()
        };
        let f_u = if r.groups > 1 { ((r.total_rss_pooled - r.rss) / (r.groups - 1) as f64) / (r.rss / df) } else { f64::NAN };
        let slopes: Vec<usize> = (0..k).collect();
        let f = quadratic(&r.est.v, &r.est.b, &slopes).map_or(f64::NAN, |w| w / k.max(1) as f64);
        for (name, v) in [
            ("r2_w", r.within_r2),
            ("r2_b", r.between_r2),
            ("r2_o", r.overall_r2),
            ("sigma_u", sigma_u),
            ("sigma_e", sigma_e),
            ("rho", rho),
            ("F", f),
            ("r2", r.within_r2),
            ("F_f", f_u),
            ("corr", corr),
        ] {
            r.est.stats.push((name.into(), v));
        }
        note_omitted(ctx, &r.omitted);
        summary_lines(
            ctx,
            &format!("Fixed-effects (within) regression    Group variable: {panel}"),
            &[
                ("Number of obs".into(), r.n.to_string()),
                ("Number of groups".into(), r.groups.to_string()),
                ("R-squared: Within".into(), fixed(r.within_r2, 4)),
                ("R-squared: Between".into(), fixed(r.between_r2, 4)),
                ("R-squared: Overall".into(), fixed(r.overall_r2, 4)),
                (format!("F({k},{:.0})", r.est.df_r.unwrap_or(0.0)), fixed(f, 2)),
                ("corr(u_i, Xb)".into(), fixed(corr, 4)),
            ],
        );
        let level = level_of(c)?;
        let table = coefficient_table(ctx, &r.est, level, None);
        ctx.print(&format!(
            "    sigma_u | {}\n    sigma_e | {}\n        rho | {}   (fraction of variance due to u_i)\nF test that all u_i=0: F({}, {df:.0}) = {}   Prob > F = {}",
            num(sigma_u),
            num(sigma_e),
            num(rho),
            r.groups.saturating_sub(1),
            fixed(f_u, 2),
            fixed(f_tail(f_u, (r.groups.max(2) - 1) as f64, df), 4)
        ));
        post(ctx, r.est, &r.rows, table);
        return Ok(());
    }
    random_effects(ctx, c, group, &panel)
}

/// Swamy-Arora random effects by quasi-demeaning.
fn random_effects(ctx: &mut Ctx, c: &Command, group: usize, panel: &str) -> Result<(), String> {
    let (depvar, words) = split_words(&c.body)?;
    let mut vce = vce_option(ctx, c)?;
    if matches!(vce, Vce::Hc1 | Vce::Hc2 | Vce::Hc3) {
        vce = Vce::Cluster(group);
    }
    let mut extra = vec![group];
    if let Vce::Cluster(v) = vce {
        extra.push(v);
    }
    let d = design(ctx, c, &depvar, &words, true, &extra)?;
    let n = d.rows.len();
    let k = d.x.len();
    let w = within(&ctx.s.data, group, &d);
    if w.groups <= k {
        return Err("random effects need more groups than parameters".into());
    }
    // within regression for sigma_e
    let one = vec![1.0; w.groups];
    let demeaned: Vec<Vec<f64>> = (0..k - 1).map(|j| transform(&d.x[j], &w.x_means[j], &w.ids, &one, 0.0)).collect();
    let y_within = transform(&d.y, &w.y_means, &w.ids, &one, 0.0);
    let wq = qr(&demeaned.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let used: Vec<&Vec<f64>> = wq.keep.iter().map(|&j| &demeaned[j]).collect();
    let wb = wq.coefficients(&y_within);
    let rss_w: f64 = (0..n).map(|i| (y_within[i] - used.iter().zip(&wb).map(|(c, b)| c[i] * b).sum::<f64>()).powi(2)).sum();
    let df_w = n as i64 - w.groups as i64 - used.len() as i64;
    if df_w <= 0 {
        return Err("insufficient observations within groups".into());
    }
    let sigma_e2 = rss_w / df_w as f64;
    // between regression for sigma_u
    let bq = qr(&w.x_means.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let between: Vec<Vec<f64>> = bq.keep.iter().map(|&j| w.x_means[j].clone()).collect();
    let bb = bq.coefficients(&w.y_means);
    let bhat = fitted(&between, &bb, w.groups);
    let rss_b: f64 = w.y_means.iter().zip(&bhat).map(|(y, h)| (y - h) * (y - h)).sum();
    let harmonic = w.groups as f64 / w.sizes.iter().map(|t| 1.0 / t).sum::<f64>();
    let sigma_u2 = (rss_b / (w.groups - between.len()).max(1) as f64 - sigma_e2 / harmonic).max(0.0);
    let theta: Vec<f64> = w.sizes.iter().map(|&t| 1.0 - (sigma_e2 / (t * sigma_u2 + sigma_e2)).sqrt()).collect();
    let x: Vec<Vec<f64>> = (0..k).map(|j| transform(&d.x[j], &w.x_means[j], &w.ids, &theta, 0.0)).collect();
    let y = transform(&d.y, &w.y_means, &w.ids, &theta, 0.0);
    let q = qr(&x.iter().map(Vec::as_slice).collect::<Vec<_>>());
    if q.keep.len() < k {
        return Err("the regressors are collinear".into());
    }
    let b = q.coefficients(&y);
    let hat = fitted(&x, &b, n);
    let resid: Vec<f64> = y.iter().zip(&hat).map(|(y, h)| y - h).collect();
    let bread = q.xtx_inverse();
    let mut clusters = None;
    let v = match vce {
        Vce::Cluster(var) => {
            let (ids, g) = cluster_ids(&ctx.s.data, var, &d.rows);
            if g < 2 {
                return Err("at least two clusters are needed".into());
            }
            clusters = Some(g);
            scaled(sandwich(&bread, &x, &resid, Some((&ids, g))), g as f64 / (g - 1) as f64 * (n - 1) as f64 / (n - k) as f64)
        }
        _ => scaled(bread.clone(), dot(&resid, &resid) / (n - k) as f64),
    };
    check_finite(&v)?;
    let slopes: Vec<usize> = (0..k - 1).collect();
    let wald = quadratic(&v, &b, &slopes).unwrap_or(f64::NAN);
    let xb = fitted(&d.x, &b, n);
    let within_xb: Vec<f64> = (0..n).map(|i| (0..k - 1).map(|j| demeaned[j][i] * b[j]).sum()).collect();
    let r2_w = squared_correlation(&within_xb, &y_within);
    let r2_b = squared_correlation(&group_means(&xb, &w.ids, &w.sizes), &w.y_means);
    let r2_o = squared_correlation(&xb, &d.y);
    let (sigma_u, sigma_e) = (sigma_u2.sqrt(), sigma_e2.sqrt());
    let rho = sigma_u2 / (sigma_u2 + sigma_e2);
    note_omitted(ctx, &d.omitted);
    summary_lines(
        ctx,
        &format!("Random-effects GLS regression    Group variable: {panel}"),
        &[
            ("Number of obs".into(), n.to_string()),
            ("Number of groups".into(), w.groups.to_string()),
            ("R-squared: Within".into(), fixed(r2_w, 4)),
            ("R-squared: Between".into(), fixed(r2_b, 4)),
            ("R-squared: Overall".into(), fixed(r2_o, 4)),
            (format!("Wald chi2({})", slopes.len()), fixed(wald, 2)),
            ("Prob > chi2".into(), fixed(chi2_tail(wald, slopes.len() as f64), 4)),
        ],
    );
    let mut stats = vec![
        ("N", n as f64),
        ("N_g", w.groups as f64),
        ("chi2", wald),
        ("r2_w", r2_w),
        ("r2_b", r2_b),
        ("r2_o", r2_o),
        ("sigma_u", sigma_u),
        ("sigma_e", sigma_e),
        ("rho", rho),
        ("rmse", (dot(&resid, &resid) / (n - k) as f64).sqrt()),
        ("rank", k as f64),
    ];
    if let Some(g) = clusters {
        stats.push(("N_clust", g as f64));
    }
    let est = Estimate {
        cmd: "xtreg".into(),
        depvar,
        terms: d.terms,
        b,
        v,
        df_r: None,
        link: Link::Identity,
        stats: stats.into_iter().map(|(a, b)| (a.to_string(), b)).collect(),
        vce: if vce == Vce::Classical { "Classical".into() } else { "Robust".into() },
        xtx_inv: None,
        group: None,
        effects: HashMap::new(),
        offset: None,
        trials: None,
        family: None,
    };
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &est, level, None);
    ctx.print(&format!("    sigma_u | {}\n    sigma_e | {}\n        rho | {}", num(sigma_u), num(sigma_e), num(rho)));
    if c.has("theta", 5) {
        let (lo, hi) = theta.iter().fold((f64::MAX, f64::MIN), |(a, b), &t| (a.min(t), b.max(t)));
        ctx.print(&format!("theta: min = {}, max = {}", num(lo), num(hi)));
    }
    post(ctx, est, &d.rows, table);
    Ok(())
}

// ---- ARIMA --------------------------------------------------------------------------------------

pub fn arima(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("arima", 5), ("ar", 2), ("ma", 2), ("noconstant", 4), ("level", 3), ("vce", 3)])?;
    let information = match c.option("vce", 3).map(str::trim) {
        None | Some("opg") => false,
        Some("oim") => true,
        Some(other) => return Err(format!("arima supports vce(opg) and vce(oim), not vce({other})")),
    };
    let (depvar, words) = split_words(&c.body)?;
    if !words.is_empty() {
        return Err("arima with regressors is not supported".into());
    }
    let order = |text: &str| -> Result<usize, String> {
        let lags = numlist(text)?;
        let max = lags.iter().fold(0.0f64, |a, &b| a.max(b));
        if lags.len() != max as usize || lags.iter().enumerate().any(|(i, &l)| l != (i + 1) as f64) || max > 20.0 {
            return Err("give consecutive lags starting at 1, e.g. ar(1/2)".into());
        }
        Ok(max as usize)
    };
    let (p, d, q) = match c.option("arima", 5) {
        Some(text) => {
            let v: Vec<usize> = text.split(',').map(|s| s.trim().parse().map_err(|_| "arima(p,d,q) needs whole numbers")).collect::<Result<_, _>>()?;
            let [p, d, q] = v.as_slice() else { return Err("arima(p,d,q) needs three numbers".into()) };
            (*p, *d, *q)
        }
        None => (c.option("ar", 2).map_or(Ok(0), order)?, 0, c.option("ma", 2).map_or(Ok(0), order)?),
    };
    if p > 20 || q > 20 || d > 3 {
        return Err("the model order is too large".into());
    }
    let series = series_in_time(ctx, c, &depvar, "arima")?;
    let constant = !c.has("noconstant", 4);
    let fit = arima_ml(&series.y, p, d, q, constant)?;
    // the periods whose difference is known
    let known = diff(&series.y, d, 1)?;
    let used: Vec<usize> = known.iter().enumerate().filter(|(_, v)| !v.is_nan()).filter_map(|(i, _)| series.rows[i + d]).collect();
    note_gaps(ctx, series.gaps);
    let named = |name: String| Term { name, factors: vec![Factor::Outside] };
    let mut terms = Vec::new();
    if constant {
        terms.push(Term { name: "_cons".into(), factors: Vec::new() });
    }
    terms.extend((1..=p).map(|i| named(format!("ar.L{i}"))));
    terms.extend((1..=q).map(|i| named(format!("ma.L{i}"))));
    terms.push(named("/sigma".into()));
    let k = fit.b.len();
    let sigma = fit.b[k - 1];
    let v = if information { fit.oim } else { fit.opg };
    let (aic, bic) = (2.0 * k as f64 - 2.0 * fit.loglik, k as f64 * (fit.n as f64).ln() - 2.0 * fit.loglik);
    // all AR and MA terms together
    let first = usize::from(constant);
    let arma: Vec<usize> = (first..first + p + q).collect();
    let chi2 = Matrix::from_rows(&arma.iter().map(|&i| arma.iter().map(|&j| v[i][j]).collect()).collect::<Vec<Vec<f64>>>())
        .and_then(|m| m.inverse())
        .ok()
        .filter(|_| !arma.is_empty())
        .map(|m| arma.iter().enumerate().map(|(a, &i)| arma.iter().enumerate().map(|(b, &j)| fit.b[i] * m[(a, b)] * fit.b[j]).sum::<f64>()).sum::<f64>())
        .unwrap_or(f64::NAN);
    let mut lines = vec![("Number of obs".to_string(), fit.n.to_string())];
    if !arma.is_empty() {
        lines.push((format!("Wald chi2({})", arma.len()), fixed(chi2, 2)));
        lines.push(("Prob > chi2".into(), fixed(chi2_tail(chi2, arma.len() as f64), 4)));
    }
    lines.extend([
        ("Log likelihood".into(), table::general(fit.loglik, 12)),
        ("AIC".into(), table::general(aic, 12)),
        ("BIC".into(), table::general(bic, 12)),
        ("Std. err.".into(), if information { "OIM" } else { "OPG" }.into()),
    ]);
    summary_lines(ctx, &format!("ARIMA({p},{d},{q}) regression, full maximum likelihood"), &lines);
    let est = Estimate {
        cmd: "arima".into(),
        depvar,
        terms,
        b: fit.b,
        v,
        df_r: None,
        link: Link::None,
        stats: [
            ("N", fit.n as f64),
            ("ll", fit.loglik),
            ("sigma", sigma),
            ("aic", aic),
            ("bic", bic),
            ("rank", k as f64),
            ("chi2", chi2),
            ("df_m", arma.len() as f64),
        ]
        .map(|(a, b)| (a.to_string(), b))
        .to_vec(),
        vce: "Classical".into(),
        xtx_inv: None,
        group: None,
        effects: HashMap::new(),
        offset: None,
        trials: None,
        family: None,
    };
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &est, level, None);
    post(ctx, est, &used, table);
    Ok(())
}

// ---- after estimation ---------------------------------------------------------------------------

fn current(ctx: &Ctx) -> Result<Estimate, String> {
    ctx.s.estimate.clone().ok_or_else(|| "no estimation results: run a model such as regress first".into())
}

/// Columns of the estimate's terms over all observations (NaN where something is missing).
fn estimate_columns(ctx: &mut Ctx, est: &Estimate, cache: &mut HashMap<(String, String), Vec<f64>>) -> Result<(), String> {
    for term in &est.terms {
        for f in &term.factors {
            match f {
                Factor::Cont { var, op } => series(ctx, cache, var, op)?,
                Factor::Level { var, .. } => series(ctx, cache, var, "")?,
                Factor::Outside => {}
            }
        }
    }
    Ok(())
}

/// The value of one factor in an observation (NaN when the variable is missing).
fn observed(cache: &HashMap<(String, String), Vec<f64>>, row: usize, f: &Factor) -> f64 {
    match f {
        Factor::Outside => 0.0,
        Factor::Cont { var, op } => cache[&(var.clone(), op.clone())][row],
        Factor::Level { var, level } => {
            let v = cache[&(var.clone(), String::new())][row];
            if v.is_nan() {
                f64::NAN
            } else {
                f64::from(u8::from(v == *level))
            }
        }
    }
}

/// One row of the design, with `change` replacing the value of one variable.
fn design_row(est: &Estimate, base: &dyn Fn(&Factor) -> f64, change: Option<(&str, f64)>, out: &mut [f64]) {
    for (o, term) in out.iter_mut().zip(&est.terms) {
        *o = term
            .factors
            .iter()
            .map(|f| match (f, change) {
                (Factor::Cont { var, op }, Some((v, x))) if var == v && op.is_empty() => x,
                (Factor::Level { var, level }, Some((v, x))) if var == v => f64::from(u8::from(x == *level)),
                _ => base(f),
            })
            .product();
    }
}

pub fn predict(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let mut allowed = vec![
        ("xb", 2),
        ("residuals", 1),
        ("pr", 2),
        ("stdp", 4),
        ("n", 1),
        ("e", 1),
        ("u", 1),
        ("ue", 2),
        ("xbu", 3),
        ("mu", 2),
        ("ystar", 2),
        ("reffects", 3),
        ("fitted", 3),
    ];
    allowed.push(("equation", 2));
    allowed.push(("nooffset", 5));
    allowed.push(("score", 2));
    allowed.extend([("response", 3), ("pearson", 1), ("deviance", 1)]);
    allowed.extend(after::INFLUENCE);
    let est = current(ctx)?;
    if matches!(est.cmd.as_str(), "ologit" | "oprobit" | "mlogit") {
        return ordered::predict(ctx, c, &est);
    }
    c.allow(&allowed)?;
    if est.cmd == "pca" {
        return more::scores(ctx, c);
    }
    if est.link == Link::None {
        return Err(format!(
            "predict is not supported after {} (see the ECON.ARIMA function for forecasts)",
            if est.cmd.is_empty() { "these results" } else { &est.cmd }
        ));
    }
    let est = one_equation(est, c.option("equation", 2))?;
    let words: Vec<&str> = c.body.split_whitespace().collect();
    let name = words.last().ok_or("predict newvar")?.to_string();
    crate::dataset::valid_name(&name)?;
    if ctx.s.data.find(&name).is_some() {
        return Err(format!("variable {name} already defined"));
    }
    let mut cache = HashMap::new();
    estimate_columns(ctx, &est, &mut cache)?;
    let mut kind =
        c.options.iter().map(|o| o.0.as_str()).find(|o| !script::matches_abbrev(o, "equation", 2) && !script::matches_abbrev(o, "nooffset", 5)).unwrap_or("");
    // other names of the same predictions
    if script::matches_abbrev(kind, "reffects", 3) {
        kind = "u";
    } else if script::matches_abbrev(kind, "fitted", 3) {
        kind = "xbu";
    } else if kind == "mu" {
        kind = "n";
    } else if let Some(full) = ["response", "pearson", "deviance"].into_iter().find(|f| est.family.is_some() && !kind.is_empty() && f.starts_with(kind)) {
        kind = full;
    }
    let glm = est.family.filter(|_| matches!(kind, "response" | "pearson" | "deviance"));
    // pr(a,b), e(a,b) and ystar(a,b) after tobit
    let range = match (c.options.iter().find(|o| o.0 == kind).and_then(|o| o.1.as_deref()), est.stat("sigma")) {
        (Some(text), Some(sigma)) if est.cmd == "tobit" => {
            let (a, b) = text.split_once(',').ok_or_else(|| format!("{kind}(a,b) needs two limits; a period means no limit"))?;
            let mut end = |t: &str, otherwise: f64| -> Result<f64, String> {
                if t.trim() == "." {
                    Ok(otherwise)
                } else {
                    ctx.evaluate(t)?.num()
                }
            };
            Some((end(a, f64::NEG_INFINITY)?, end(b, f64::INFINITY)?, sigma))
        }
        (Some(_), _) => return Err(format!("option {kind} takes no argument here")),
        _ => None,
    };
    let residuals = !kind.is_empty() && "residuals".starts_with(kind);
    let influence = after::INFLUENCE.iter().find(|(full, min)| script::matches_abbrev(kind, full, *min)).map(|f| f.0);
    let xtx = match (&est.xtx_inv, influence) {
        (Some(xtx), Some(_)) if est.cmd == "regress" => xtx.clone(),
        (_, Some(name)) => return Err(format!("predict, {name} follows regress")),
        _ => Vec::new(),
    };
    let y = if residuals || glm.is_some() || influence.is_some() || kind == "e" || kind == "ue" {
        let all: Vec<usize> = (0..ctx.s.data.n).collect();
        let mut out = Vec::new();
        for v in evaluate_rows(ctx, &est.depvar, &all)? {
            out.push(v.num()?);
        }
        out
    } else {
        Vec::new()
    };
    let effects: Option<Vec<f64>> = match &est.group {
        Some(g) => {
            let g = ctx.s.data.index_of(g)?;
            Some((0..ctx.s.data.n).map(|i| est.effects.get(&key_of(&ctx.s.data, &[g], i)).copied().unwrap_or(f64::NAN)).collect())
        }
        None => None,
    };
    let rows = ctx.selection(c)?;
    let everybody: Vec<usize> = (0..ctx.s.data.n).collect();
    let shift = limited::offset_values(ctx, est.offset.as_deref().filter(|_| !c.has("nooffset", 5)), &everybody)?;
    let trials = match est.trials.clone() {
        Some(t) => limited::offset_values(ctx, Some(&t), &everybody)?,
        None => vec![1.0; ctx.s.data.n],
    };
    let mut out = vec![f64::NAN; ctx.s.data.n];
    let mut x = vec![0.0; est.terms.len()];
    for i in rows {
        design_row(&est, &|f| observed(&cache, i, f), None, &mut x);
        let xb = dot(&x, &est.b) + shift[i];
        if let Some((a, b, sigma)) = range {
            out[i] = limited::between(kind, a, b, xb, sigma);
            continue;
        }
        if let Some(name) = influence {
            // all but the standard error of a forecast belong to the estimation sample
            if !xb.is_nan() && (name == "stdf" || ctx.s.data.sample.get(i).copied().unwrap_or(false)) {
                let h: f64 = (0..x.len()).map(|a| x[a] * dot(&xtx[a], &x)).sum();
                out[i] = after::influence(&est, name, h, y[i] - xb)?;
            }
            continue;
        }
        if let Some(family) = glm {
            out[i] = family.residual(kind, y[i], trials[i] * est.link.value(xb), trials[i]);
            continue;
        }
        let effect = || effects.as_ref().map(|e| e[i]).ok_or_else(|| "this model has no fixed effects".to_string());
        out[i] = match kind {
            "xb" => xb,
            "stdp" => {
                let var: f64 = (0..x.len()).map(|a| x[a] * dot(&est.v[a], &x)).sum();
                if xb.is_nan() {
                    f64::NAN
                } else {
                    var.max(0.0).sqrt()
                }
            }
            "u" => effect()?,
            "xbu" => xb + effect()?,
            "ue" => y[i] - xb,
            "e" => y[i] - xb - effect()?,
            _ if residuals => match &effects {
                // areg residuals exclude the absorbed effect
                Some(e) if est.cmd == "areg" => y[i] - xb - e[i],
                _ => y[i] - trials[i] * est.link.value(xb),
            },
            "pr" => est.link.value(xb),
            "n" => trials[i] * est.link.value(xb),
            "" => {
                if est.link == Link::Identity {
                    xb
                } else {
                    trials[i] * est.link.value(xb)
                }
            }
            other => return Err(format!("predict option {other} is not supported")),
        };
    }
    let missing = out.iter().filter(|v| v.is_nan()).count();
    ctx.s.data.add(Variable::new(&name, Column::Num(out)))?;
    if missing > 0 {
        ctx.print(&format!("({missing} missing values generated)"));
    }
    Ok(())
}

/// The part of a model with several equations that belongs to one of them: `equation(name)` or
/// `equation(#2)`, else the first.
fn one_equation(est: Estimate, wanted: Option<&str>) -> Result<Estimate, String> {
    let names: Vec<&str> = est.terms.iter().filter_map(|t| t.name.split_once(':').filter(|x| !x.0.starts_with('/')).map(|x| x.0)).collect();
    let mut unique: Vec<&str> = Vec::new();
    names.iter().for_each(|n| {
        if !unique.contains(n) {
            unique.push(n)
        }
    });
    if unique.is_empty() {
        return if wanted.is_some() { Err("this model has one equation".into()) } else { Ok(est) };
    }
    let at = match wanted.map(str::trim) {
        None => 0,
        Some(w) => match w.strip_prefix('#') {
            Some(k) => k.parse::<usize>().ok().filter(|k| (1..=unique.len()).contains(k)).ok_or_else(|| format!("equation {w} not found"))? - 1,
            None => unique.iter().position(|n| *n == w).ok_or_else(|| format!("equation {w} not found"))?,
        },
    };
    let keep: Vec<usize> = (0..est.terms.len()).filter(|&i| est.terms[i].name.split_once(':').is_some_and(|x| x.0 == unique[at])).collect();
    let depvar = est.depvar.split_whitespace().nth(at).unwrap_or("").to_string();
    Ok(Estimate {
        depvar,
        terms: keep.iter().map(|&i| est.terms[i].clone()).collect(),
        b: keep.iter().map(|&i| est.b[i]).collect(),
        v: keep.iter().map(|&i| keep.iter().map(|&j| est.v[i][j]).collect()).collect(),
        ..est
    })
}

/// A linear combination of coefficients plus a number: `2*x1 - x2 + 3`.
fn linear_form(est: &Estimate, text: &str) -> Result<(Vec<f64>, f64), String> {
    let mut weights = vec![0.0; est.b.len()];
    let mut constant = 0.0;
    let mut terms: Vec<(f64, String)> = Vec::new();
    let mut sign = 1.0;
    let mut current = String::new();
    for ch in text.chars().filter(|c| !c.is_whitespace()) {
        let exponent = current.ends_with(['e', 'E']) && current[..current.len() - 1].parse::<f64>().is_ok();
        if (ch == '+' || ch == '-') && !exponent {
            if !current.is_empty() {
                terms.push((sign, std::mem::take(&mut current)));
                sign = 1.0;
            }
            if ch == '-' {
                sign = -sign;
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        terms.push((sign, current));
    }
    if terms.is_empty() {
        return Err("an expression of coefficients is needed".into());
    }
    for (sign, term) in terms {
        let mut factor = sign;
        let mut name = None;
        for part in term.trim_matches(['(', ')']).split('*') {
            let part = part.strip_prefix("_b[").and_then(|p| p.strip_suffix(']')).unwrap_or(part);
            // [equation]name, also [equation]_b[name]
            let whole = part.strip_prefix('[').and_then(|p| p.split_once(']')).map(|(eq, name)| {
                let name = name.strip_prefix("_b[").and_then(|n| n.strip_suffix(']')).unwrap_or(name);
                format!("{eq}:{name}")
            });
            let part = whole.as_deref().unwrap_or(part);
            if let Ok(v) = part.parse::<f64>() {
                factor *= v;
            } else if let Some((a, b)) = part.split_once('/').and_then(|(a, b)| b.parse::<f64>().ok().map(|b| (a, b))) {
                factor /= b;
                name = Some(a.to_string());
            } else if name.replace(part.to_string()).is_some() {
                return Err(format!("{term} is not linear in the coefficients"));
            }
        }
        match name {
            Some(n) => {
                let i = est.index_of(&n).ok_or_else(|| format!("coefficient {n} not found"))?;
                weights[i] += factor;
            }
            None => constant += factor,
        }
    }
    Ok((weights, constant))
}

pub fn test(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[])?;
    let est = current(ctx)?;
    let body = c.body.trim();
    // each constraint: weights' b = value
    let mut constraints: Vec<(Vec<f64>, f64, String)> = Vec::new();
    let groups: Vec<String> = if body.starts_with('(') {
        script::words(body).iter().map(|g| g.strip_prefix('(').and_then(|g| g.strip_suffix(')')).unwrap_or(g).to_string()).collect()
    } else if body.contains('=') {
        vec![body.to_string()]
    } else {
        body.split_whitespace().map(String::from).collect()
    };
    for group in groups {
        let sides: Vec<&str> = group.split('=').map(str::trim).filter(|s| !s.is_empty()).collect();
        match sides.as_slice() {
            [one] => {
                // a name: this coefficient (or every level of a factor) is zero
                let matches = est.matching(one);
                if matches.is_empty() {
                    let (w, k) = linear_form(&est, one)?;
                    constraints.push((w, -k, format!("{one} = 0")));
                }
                for i in matches {
                    let mut w = vec![0.0; est.b.len()];
                    w[i] = 1.0;
                    constraints.push((w, 0.0, format!("{} = 0", est.terms[i].name)));
                }
            }
            [first, rest @ ..] => {
                let (a, ka) = linear_form(&est, first)?;
                for other in rest {
                    let (b, kb) = linear_form(&est, other)?;
                    let w: Vec<f64> = a.iter().zip(&b).map(|(x, y)| x - y).collect();
                    constraints.push((w, kb - ka, format!("{first} = {other}")));
                }
            }
            [] => return Err("test needs coefficients".into()),
        }
    }
    if constraints.is_empty() {
        return Err("test needs coefficients".into());
    }
    test_constraints(ctx, &est, constraints)
}

/// The Wald test of `weights' b = value` for all of the constraints together.
fn test_constraints(ctx: &mut Ctx, est: &Estimate, constraints: Vec<(Vec<f64>, f64, String)>) -> Result<(), String> {
    // drop constraints that repeat others
    let vectors: Vec<&[f64]> = constraints.iter().map(|c| c.0.as_slice()).collect();
    let keep: HashSet<usize> = qr(&vectors).keep.into_iter().collect();
    let mut out = String::new();
    for (i, (_, _, text)) in constraints.iter().enumerate() {
        out.push_str(&format!("\n ( {})  {text}{}", i + 1, if keep.contains(&i) { "" } else { "   (dropped: redundant)" }));
    }
    let used: Vec<&(Vec<f64>, f64, String)> = constraints.iter().enumerate().filter(|(i, _)| keep.contains(i)).map(|x| x.1).collect();
    let q = used.len();
    let difference: Vec<f64> = used.iter().map(|(w, value, _)| dot(w, &est.b) - value).collect();
    let middle: Vec<Vec<f64>> = used.iter().map(|a| used.iter().map(|b| (0..est.b.len()).map(|i| a.0[i] * dot(&est.v[i], &b.0)).sum()).collect()).collect();
    let solved = Matrix::from_rows(&middle).and_then(|m| m.solve(&difference)).map_err(|_| "the constraints cannot be tested (singular variance)")?;
    let wald = dot(&difference, &solved);
    ctx.clear_results();
    let (stat, p, name) = match est.df_r {
        Some(df) => {
            let f = wald / q as f64;
            let p = f_tail(f, q as f64, df);
            out.push_str(&format!("\n\n       F({q}, {df:.0}) = {}\n            Prob > F = {}", fixed(f, 2), fixed(p, 4)));
            ctx.s.r.insert("F".into(), Val::Num(f));
            ctx.s.r.insert("df_r".into(), Val::Num(df));
            (f, p, "F")
        }
        None => {
            let p = chi2_tail(wald, q as f64);
            out.push_str(&format!("\n\n           chi2({q}) = {}\n         Prob > chi2 = {}", fixed(wald, 2), fixed(p, 4)));
            ctx.s.r.insert("chi2".into(), Val::Num(wald));
            (wald, p, "chi2")
        }
    };
    ctx.s.r.insert("p".into(), Val::Num(p));
    ctx.s.r.insert("df".into(), Val::Num(q as f64));
    ctx.print(&out);
    ctx.table =
        Some(vec![vec![Value::text(name), number_value(stat)], vec![Value::text("df"), number_value(q as f64)], vec![Value::text("p"), number_value(p)]]);
    Ok(())
}

pub fn lincom(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("level", 3), ("or", 2)])?;
    let est = current(ctx)?;
    let (w, k) = linear_form(&est, &c.body)?;
    let value = dot(&w, &est.b) + k;
    let se = (0..est.b.len()).map(|i| w[i] * dot(&est.v[i], &w)).sum::<f64>().max(0.0).sqrt();
    let single = Estimate { terms: vec![Term { name: "(1)".into(), factors: Vec::new() }], b: vec![value], v: vec![vec![se * se]], ..est.clone() };
    ctx.print(&format!("\n ( 1)  {}", c.body));
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &single, level, c.has("or", 2).then_some("Odds ratio"));
    ctx.clear_results();
    ctx.s.r.insert("estimate".into(), Val::Num(value));
    ctx.s.r.insert("se".into(), Val::Num(se));
    ctx.s.r.insert("p".into(), Val::Num(est.p_value(value / se)));
    ctx.table = Some(table);
    Ok(())
}

pub fn margins(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(&[("dydx", 4), ("atmeans", 6), ("level", 3), ("post", 4)])?;
    let est = current(ctx)?;
    if est.link == Link::None {
        return Err(format!("margins is not supported after {}", if est.cmd.is_empty() { "these results" } else { &est.cmd }));
    }
    let est = one_equation(est, None)?;
    let mut cache = HashMap::new();
    estimate_columns(ctx, &est, &mut cache)?;
    let rows: Vec<usize> = ctx.selection(c)?.into_iter().filter(|&i| ctx.s.data.sample.get(i).copied().unwrap_or(false)).collect();
    if rows.is_empty() {
        return Err("the estimation sample is no longer in memory".into());
    }
    // variables of the model, in order, and whether they enter as factors
    let mut variables: Vec<(String, Option<Vec<f64>>)> = Vec::new();
    for term in &est.terms {
        for f in &term.factors {
            let (var, level) = match f {
                Factor::Cont { var, op } if op.is_empty() => (var, None),
                Factor::Cont { .. } | Factor::Outside => continue,
                Factor::Level { var, level } => (var, Some(*level)),
            };
            match variables.iter_mut().find(|v| &v.0 == var) {
                Some(v) => {
                    if let (Some(levels), Some(l)) = (&mut v.1, level) {
                        if !levels.contains(&l) {
                            levels.push(l);
                        }
                    }
                }
                None => variables.push((var.clone(), level.map(|l| vec![l]))),
            }
        }
    }
    let atmeans = c.has("atmeans", 6);
    // with atmeans there is a single row holding the mean of every factor
    let mut means: Vec<(Factor, f64)> = Vec::new();
    if atmeans {
        for f in est.terms.iter().flat_map(|t| &t.factors) {
            if !means.iter().any(|m| &m.0 == f) {
                means.push((f.clone(), rows.iter().map(|&i| observed(&cache, i, f)).sum::<f64>() / rows.len() as f64));
            }
        }
    }
    let sample_rows = rows;
    let rows: Vec<usize> = if atmeans { vec![0] } else { sample_rows.clone() };
    let mut shift = limited::offset_values(ctx, est.offset.as_deref(), &sample_rows)?;
    if atmeans {
        shift = vec![mean(&shift)];
    }
    let base = |i: usize, f: &Factor| -> f64 {
        if atmeans {
            means.iter().find(|m| &m.0 == f).map_or(f64::NAN, |m| m.1)
        } else {
            observed(&cache, i, f)
        }
    };
    let k = est.b.len();
    let n = rows.len() as f64;
    let mut x = vec![0.0; k];
    let wanted: Vec<String> = match c.option("dydx", 4) {
        Some("*") | Some("_all") => variables.iter().map(|v| v.0.clone()).collect(),
        Some(list) => {
            let mut out = Vec::new();
            for word in list.split_whitespace() {
                let name = word.strip_prefix("i.").or_else(|| word.strip_prefix("c.")).unwrap_or(word);
                let var = ctx.s.data.vars[ctx.s.data.index_of(name)?].name.clone();
                if !variables.iter().any(|v| v.0 == var) {
                    return Err(format!("{var} is not a regressor of the model"));
                }
                out.push(var);
            }
            out
        }
        None => Vec::new(),
    };
    // (name, effect, gradient)
    let mut effects: Vec<(String, f64, Vec<f64>)> = Vec::new();
    // the mean of g(xb) and its gradient with `change` applied to each row
    let average = |change: &dyn Fn(usize) -> Option<(String, f64)>, x: &mut Vec<f64>| -> (f64, Vec<f64>) {
        let mut total = 0.0;
        let mut gradient = vec![0.0; k];
        for (&i, offset) in rows.iter().zip(&shift) {
            let changed = change(i);
            design_row(&est, &|f| base(i, f), changed.as_ref().map(|c| (c.0.as_str(), c.1)), x);
            let xb = dot(x, &est.b) + offset;
            total += est.link.value(xb);
            let slope = est.link.slope(xb);
            gradient.iter_mut().zip(x.iter()).for_each(|(g, v)| *g += slope * v);
        }
        (total / n, gradient.into_iter().map(|g| g / n).collect())
    };
    let by_level = !c.body.trim().is_empty();
    if by_level {
        if c.has("dydx", 4) {
            return Err("margins takes either a variable list or dydx(), not both".into());
        }
        // the average prediction with everybody moved to one level at a time
        for word in c.body.split_whitespace() {
            let var = ctx.s.data.vars[ctx.s.data.index_of(word.strip_prefix("i.").unwrap_or(word))?].name.clone();
            if !variables.iter().any(|v| v.0 == var && v.1.is_some()) {
                return Err(format!("{var} is not a factor variable of the model; write i.{var} in it, or use margins, dydx({var})"));
            }
            let mut levels: Vec<f64> = sample_rows.iter().map(|&i| cache[&(var.clone(), String::new())][i]).collect();
            levels.sort_by(f64::total_cmp);
            levels.dedup();
            for l in levels {
                let (value, gradient) = average(&|_| Some((var.clone(), l)), &mut x);
                effects.push((format!("{}.{var}", table::general(l, 18)), value, gradient));
            }
        }
    } else if wanted.is_empty() {
        if c.has("dydx", 4) {
            return Err("dydx() needs variables".into());
        }
        let (value, gradient) = average(&|_| None, &mut x);
        effects.push(("_cons".into(), value, gradient));
    }
    for var in &wanted {
        let levels = variables.iter().find(|v| &v.0 == var).and_then(|v| v.1.clone());
        match levels {
            Some(_) => {
                let all: Vec<f64> = {
                    let mut v: Vec<f64> = sample_rows.iter().map(|&i| cache[&(var.clone(), String::new())][i]).collect();
                    v.sort_by(f64::total_cmp);
                    v.dedup();
                    v
                };
                // the base level is the one without a term of its own
                let own_term = |l: f64| est.terms.iter().any(|t| t.factors.len() == 1 && t.factors[0] == Factor::Level { var: var.clone(), level: l });
                let reference = all.iter().copied().find(|&l| !own_term(l)).or_else(|| all.first().copied()).ok_or("no levels")?;
                let (value0, gradient0) = average(&|_| Some((var.clone(), reference)), &mut x);
                for l in all.into_iter().filter(|&l| l != reference) {
                    let (value, gradient) = average(&|_| Some((var.clone(), l)), &mut x);
                    effects.push((format!("{}.{var}", table::general(l, 18)), value - value0, gradient.iter().zip(&gradient0).map(|(a, b)| a - b).collect()));
                }
            }
            None => {
                let own = Factor::Cont { var: var.clone(), op: String::new() };
                let spread = sample_rows.iter().map(|&i| observed(&cache, i, &own).abs()).fold(0.0f64, f64::max);
                let h = 1e-5 * spread.max(1.0);
                let (up, g_up) = average(&|i| Some((var.clone(), base(i, &own) + h)), &mut x);
                let (down, g_down) = average(&|i| Some((var.clone(), base(i, &own) - h)), &mut x);
                effects.push((var.clone(), (up - down) / (2.0 * h), g_up.iter().zip(&g_down).map(|(a, b)| (a - b) / (2.0 * h)).collect()));
            }
        }
    }
    let result = Estimate {
        terms: effects.iter().map(|e| Term { name: e.0.clone(), factors: Vec::new() }).collect(),
        b: effects.iter().map(|e| e.1).collect(),
        v: effects.iter().map(|a| effects.iter().map(|b| (0..k).map(|i| a.2[i] * dot(&est.v[i], &b.2)).sum()).collect()).collect(),
        depvar: if wanted.is_empty() { "Margin".into() } else { "dy/dx".into() },
        ..est.clone()
    };
    let what = if wanted.is_empty() {
        "Predictive margins"
    } else if atmeans {
        "Marginal effects at the means"
    } else {
        "Average marginal effects"
    };
    ctx.print(&format!("\n{what}    Number of obs = {}\n", ctx.s.data.sample.iter().filter(|s| **s).count()));
    let level = level_of(c)?;
    let table = coefficient_table(ctx, &result, level, None);
    ctx.s.r.clear();
    for e in &effects {
        ctx.s.r.insert(format!("b_{}", e.0), Val::Num(e.1));
    }
    ctx.s.r.insert("N".into(), Val::Num(sample_rows.len() as f64));
    let names: Vec<String> = effects.iter().map(|e| e.0.clone()).collect();
    ctx.s.r_mat.insert("b".into(), Arc::new(Mat::from_rows(std::slice::from_ref(&result.b)).named(vec!["r1".into()], names.clone())));
    ctx.s.r_mat.insert("V".into(), Arc::new(Mat::from_rows(&result.v).named(names.clone(), names)));
    if c.has("post", 4) {
        // from here on test and lincom compare the margins
        let mut kept = Estimate::named("margins", &est.depvar, Vec::new(), result.b, result.v, est.df_r);
        kept.terms = result.terms;
        kept.stats = vec![("N".into(), sample_rows.len() as f64)];
        kept.vce.clone_from(&est.vce);
        post(ctx, kept, &sample_rows, table);
    } else {
        ctx.table = Some(table);
    }
    Ok(())
}

pub fn estimates(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let words = script::words(&c.body);
    match words.first().map(String::as_str) {
        Some("store" | "sto") => {
            let name = words.get(1).ok_or("estimates store name")?.clone();
            crate::dataset::valid_name(&name)?;
            let est = current(ctx)?;
            ctx.s.stored.retain(|s| s.0 != name);
            if ctx.s.stored.len() >= 300 {
                return Err("too many stored estimates".into());
            }
            ctx.s.stored.push((name, est));
            Ok(())
        }
        Some("restore") => {
            let name = words.get(1).ok_or("estimates restore name")?;
            let est = ctx.s.stored.iter().find(|s| &s.0 == name).ok_or_else(|| format!("estimation result {name} not found"))?.1.clone();
            publish(ctx, &est);
            ctx.s.estimate = Some(est);
            Ok(())
        }
        Some("clear") => {
            ctx.s.stored.clear();
            ctx.s.eststo.clear();
            Ok(())
        }
        Some("dir") => {
            let text: Vec<String> = ctx.s.stored.iter().map(|s| format!("{}  {} {}", s.0, s.1.cmd, s.1.depvar)).collect();
            ctx.print(&text.join("\n"));
            Ok(())
        }
        Some("table" | "tab") => estimates_table(ctx, c, &words[1..]),
        _ => Err("estimates store|restore|table|dir|clear".into()),
    }
}

fn estimates_table(ctx: &mut Ctx, c: &Command, names: &[String]) -> Result<(), String> {
    c.allow(&[("b", 1), ("se", 2), ("star", 4), ("stats", 5), ("p", 1), ("t", 1)])?;
    let mut models: Vec<(String, Estimate)> = Vec::new();
    if names.is_empty() {
        models.push(("active".into(), current(ctx)?));
    }
    for name in names {
        let found = ctx.s.stored.iter().find(|s| &s.0 == name).ok_or_else(|| format!("estimation result {name} not found"))?;
        models.push((name.clone(), found.1.clone()));
    }
    let format = c.option("b", 1).filter(|f| !f.is_empty()).map(String::from);
    let show = |x: f64| format.as_deref().map_or_else(|| num(x), |f| table::format_number(x, f));
    let mut rows: Vec<String> = Vec::new();
    for (_, m) in &models {
        for t in &m.terms {
            if !rows.contains(&t.name) {
                rows.push(t.name.clone());
            }
        }
    }
    // the constant goes last
    rows.sort_by_key(|r| r == "_cons");
    let mut header = vec!["Variable".to_string()];
    header.extend(models.iter().map(|m| m.0.clone()));
    let mut body = Vec::new();
    let mut result = vec![header.iter().map(|s| Value::text(s.clone())).collect::<Vec<_>>()];
    let stars = c.has("star", 4);
    for name in &rows {
        let mut line = vec![name.clone()];
        let mut values = vec![Value::text(name.clone())];
        let mut extra: Vec<Vec<String>> = vec![vec![String::new()]; 3];
        let mut extra_values: Vec<Vec<Value>> = ["se", "t", "p"].iter().map(|s| vec![Value::text(format!("{name} {s}"))]).collect();
        for (_, m) in &models {
            match m.index_of(name) {
                Some(i) => {
                    let (b, se) = (m.b[i], m.se(i));
                    let p = m.p_value(b / se);
                    let mark = if !stars {
                        ""
                    } else if p < 0.001 {
                        "***"
                    } else if p < 0.01 {
                        "**"
                    } else if p < 0.05 {
                        "*"
                    } else {
                        ""
                    };
                    line.push(format!("{}{mark}", show(b)));
                    values.push(if stars { Value::text(format!("{}{mark}", show(b))) } else { number_value(b) });
                    for (k, v) in [se, b / se, p].into_iter().enumerate() {
                        extra[k].push(show(v));
                        extra_values[k].push(number_value(v));
                    }
                }
                None => {
                    line.push(String::new());
                    values.push(Value::Empty);
                    for k in 0..3 {
                        extra[k].push(String::new());
                        extra_values[k].push(Value::Empty);
                    }
                }
            }
        }
        body.push(line);
        result.push(values);
        for (k, option) in ["se", "t", "p"].iter().enumerate() {
            if c.has(option, option.len()) {
                body.push(extra[k].clone());
                result.push(extra_values[k].clone());
            }
        }
    }
    if let Some(list) = c.option("stats", 5) {
        body.push(Vec::new());
        for stat in list.split_whitespace() {
            let mut line = vec![stat.to_string()];
            let mut values = vec![Value::text(stat)];
            for (_, m) in &models {
                let v = m.stat(stat).unwrap_or(f64::NAN);
                line.push(show(v));
                values.push(number_value(v));
            }
            body.push(line);
            result.push(values);
        }
    }
    ctx.print(&render(&header, &body));
    if stars {
        ctx.print("legend: * p<0.05; ** p<0.01; *** p<0.001");
    }
    ctx.table = Some(result);
    Ok(())
}

pub fn estat(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let est = current(ctx)?;
    if script::matches_abbrev(c.body.trim(), "bootstrap", 4) {
        return crate::resample::estat(ctx, c);
    }
    if script::matches_abbrev(c.body.trim(), "classification", 4) {
        c.allow(&[("cutoff", 3)])?;
        return after::classification(ctx, &est, c.option("cutoff", 3));
    }
    c.allow(&[])?;
    match c.body.trim() {
        "ic" => {
            let ll = est.stat("ll").ok_or("this model has no log likelihood")?;
            let n = est.stat("N").unwrap_or(f64::NAN);
            let df = est.stat("rank").unwrap_or(est.b.len() as f64);
            let (aic, bic) = (-2.0 * ll + 2.0 * df, -2.0 * ll + n.ln() * df);
            ctx.print(&render(
                &["Model".into(), "N".into(), "ll(model)".into(), "df".into(), "AIC".into(), "BIC".into()],
                &[vec![".".into(), num(n), table::general(ll, 12), num(df), table::general(aic, 12), table::general(bic, 12)]],
            ));
            ctx.table =
                Some([("N", n), ("ll", ll), ("df", df), ("AIC", aic), ("BIC", bic)].iter().map(|(k, v)| vec![Value::text(*k), number_value(*v)]).collect());
            Ok(())
        }
        "vif" => {
            let xtx = est.xtx_inv.as_ref().ok_or("estat vif follows regress")?;
            let mut cache = HashMap::new();
            estimate_columns(ctx, &est, &mut cache)?;
            let rows: Vec<usize> = (0..ctx.s.data.n).filter(|&i| ctx.s.data.sample.get(i).copied().unwrap_or(false)).collect();
            if !est.terms.iter().any(|t| t.factors.is_empty()) {
                return Err("estat vif needs a model with a constant".into());
            }
            let mut x = vec![0.0; est.terms.len()];
            let mut columns = vec![Vec::with_capacity(rows.len()); est.terms.len()];
            for &i in &rows {
                design_row(&est, &|f| observed(&cache, i, f), None, &mut x);
                columns.iter_mut().zip(&x).for_each(|(c, v)| c.push(*v));
            }
            let mut vifs: Vec<(String, f64)> = (0..est.terms.len())
                .filter(|&j| !est.terms[j].factors.is_empty())
                .map(|j| (est.terms[j].name.clone(), xtx[j][j] * total_squares(&columns[j], true)))
                .collect();
            vifs.sort_by(|a, b| b.1.total_cmp(&a.1));
            let average = vifs.iter().map(|v| v.1).sum::<f64>() / vifs.len().max(1) as f64;
            let mut body: Vec<Vec<String>> = vifs.iter().map(|(n, v)| vec![n.clone(), fixed(*v, 2), fixed(1.0 / v, 6)]).collect();
            body.push(Vec::new());
            body.push(vec!["Mean VIF".into(), fixed(average, 2)]);
            ctx.print(&render(&["Variable".into(), "VIF".into(), "1/VIF".into()], &body));
            let mut result = vec![vec![Value::text("variable"), Value::text("VIF")]];
            result.extend(vifs.iter().map(|(n, v)| vec![Value::text(n.clone()), number_value(*v)]));
            result.push(vec![Value::text("Mean VIF"), number_value(average)]);
            ctx.clear_results();
            for (k, (name, v)) in vifs.iter().enumerate() {
                ctx.s.r.insert(format!("vif_{}", k + 1), Val::Num(*v));
                ctx.s.r.insert(format!("name_{}", k + 1), Val::Str(name.clone()));
            }
            ctx.table = Some(result);
            Ok(())
        }
        "icc" => more::icc(ctx, &est),
        "ovtest" => after::ovtest(ctx, &est),
        "hettest" => {
            if est.cmd != "regress" {
                return Err("estat hettest follows regress".into());
            }
            let mut cache = HashMap::new();
            estimate_columns(ctx, &est, &mut cache)?;
            let rows: Vec<usize> = (0..ctx.s.data.n).filter(|&i| ctx.s.data.sample.get(i).copied().unwrap_or(false)).collect();
            let y: Vec<f64> = {
                let mut out = Vec::new();
                for v in evaluate_rows(ctx, &est.depvar, &rows)? {
                    out.push(v.num()?);
                }
                out
            };
            let mut x = vec![0.0; est.terms.len()];
            let hat: Vec<f64> = rows
                .iter()
                .map(|&i| {
                    design_row(&est, &|f| observed(&cache, i, f), None, &mut x);
                    dot(&x, &est.b)
                })
                .collect();
            let squared: Vec<f64> = y.iter().zip(&hat).map(|(y, h)| (y - h) * (y - h)).collect();
            let scale = mean(&squared);
            let g: Vec<f64> = squared.iter().map(|s| s / scale).collect();
            // explained sum of squares of g on the fitted values, halved
            let chi2 = squared_correlation(&hat, &g) * total_squares(&g, true) / 2.0;
            let p = chi2_tail(chi2, 1.0);
            ctx.print(&format!(
                "\nBreusch-Pagan/Cook-Weisberg test for heteroskedasticity\nAssumption: Normal error terms\nVariable: Fitted values of {}\n\nH0: Constant variance\n\n    chi2(1) = {}\nProb > chi2 = {}",
                est.depvar,
                fixed(chi2, 2),
                fixed(p, 4)
            ));
            ctx.clear_results();
            ctx.s.r.insert("chi2".into(), Val::Num(chi2));
            ctx.s.r.insert("p".into(), Val::Num(p));
            ctx.table = Some(vec![vec![Value::text("chi2"), number_value(chi2)], vec![Value::text("p"), number_value(p)]]);
            Ok(())
        }
        "vce" => {
            let mut header = vec!["e(V)".to_string()];
            header.extend(est.terms.iter().map(|t| t.name.clone()));
            let body: Vec<Vec<String>> =
                est.terms.iter().enumerate().map(|(i, t)| std::iter::once(t.name.clone()).chain((0..=i).map(|j| num(est.v[i][j]))).collect()).collect();
            ctx.print(&render(&header, &body));
            Ok(())
        }
        other => Err(format!("estat {other} is not supported (ic, vif, hettest, ovtest, classification, vce)")),
    }
}
