//! Graphs become a new sheet holding the plotted numbers and a native chart over them.

use crate::data_cmds::{sorted_present, statistic};
use crate::dataset::{number_value, Column};
use crate::run::{groups, Ctx};
use crate::script::{self, Command};
use aegis_core::present::{Area, Chart, ChartKind};
use aegis_core::value::{CellCoord, Value};

const MAX_POINTS: usize = 20_000;

/// Puts `rows` (first row = headers) on a new graph sheet with a chart over them.
fn emit(ctx: &mut Ctx, c: &Command, kind: ChartKind, rows: Vec<Vec<Value>>, default_title: String) -> Result<(), String> {
    let wb = ctx.wb.ok_or("graphs need an open workbook")?;
    if rows.len() < 2 {
        return Err("no observations".into());
    }
    let name = match c.option("name", 4) {
        Some(n) => script::unquote(n.split(',').next().unwrap_or(n)),
        None => "Graph1".to_string(),
    };
    let base = if name.starts_with("Graph") { "Graph1".to_string() } else { name };
    let sheet = ctx.changes.unused_sheet_name(wb, &base);
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1) as u32;
    ctx.changes.new_sheets.push(sheet.clone());
    ctx.changes.write_rows(&sheet, CellCoord::new(0, 0), &rows);
    let area = Area::new(CellCoord::new(0, 0), CellCoord::new(rows.len() as u64 - 1, cols - 1));
    let mut chart = Chart::new(kind, area, CellCoord::new(1, cols + 1));
    chart.title = c.option("title", 2).map(|t| script::unquote(t.split(',').next().unwrap_or(t))).unwrap_or(default_title);
    chart.width = 640;
    chart.height = 400;
    chart.legend = cols > 2;
    ctx.changes.charts.push((sheet.clone(), chart));
    ctx.print(&format!("graph written to sheet {sheet}"));
    ctx.table = Some(rows);
    Ok(())
}

const GRAPH_OPTIONS: &[(&str, usize)] = &[
    ("title", 2),
    ("name", 4),
    ("bin", 3),
    ("width", 5),
    ("start", 5),
    ("frequency", 4),
    ("freq", 4),
    ("percent", 4),
    ("density", 3),
    ("fraction", 4),
    ("normal", 4),
    ("sort", 4),
    ("by", 2),
    ("over", 4),
    ("ytitle", 3),
    ("xtitle", 3),
    ("legend", 3),
    ("discrete", 8),
    ("horizontal", 3),
    ("connect", 1),
];

pub fn histogram(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(GRAPH_OPTIONS)?;
    let var = ctx.s.data.index_of(c.body.trim())?;
    let rows = ctx.selection(c)?;
    let x = ctx.s.data.vars[var].numbers()?;
    let values = sorted_present(rows.iter().map(|&i| x[i]));
    let n = values.len();
    if n == 0 {
        return Err("no observations".into());
    }
    let (min, max) = (values[0], values[n - 1]);
    let number = |name: &str, min_len: usize| -> Result<Option<f64>, String> {
        c.option(name, min_len).map(|s| s.parse().map_err(|_| format!("{name}() needs a number"))).transpose()
    };
    let name = ctx.s.data.vars[var].name.clone();
    let bins: Vec<(String, f64, f64)> = if c.has("discrete", 8) {
        let mut distinct = values.clone();
        distinct.dedup();
        if distinct.len() > 1000 {
            return Err("too many distinct values for a discrete histogram".into());
        }
        distinct.iter().map(|&v| (crate::table::num(v), v, v)).collect()
    } else {
        let start = number("start", 5)?.unwrap_or(min);
        let width = number("width", 5)?;
        // Stata's default number of bins: min(sqrt(N), 10 ln(N) / ln(10))
        let k = match (number("bin", 3)?, width) {
            (Some(k), _) => k.round(),
            (None, Some(w)) if w > 0.0 => ((max - start) / w).floor() + 1.0,
            _ => (n as f64).sqrt().min(10.0 * (n as f64).log10()).round(),
        };
        if !(1.0..=1000.0).contains(&k) {
            return Err("the number of bins must be between 1 and 1000".into());
        }
        let width = width.unwrap_or_else(|| if max > start { (max - start) / k } else { 1.0 });
        (0..k as usize)
            .map(|i| {
                let lo = start + width * i as f64;
                let hi = if i + 1 == k as usize { max.max(lo + width) } else { lo + width };
                (crate::table::num(lo + width / 2.0), lo, hi)
            })
            .collect()
    };
    let discrete = c.has("discrete", 8);
    let mut counts = vec![0usize; bins.len()];
    for &v in &values {
        let k = if discrete {
            bins.iter().position(|b| b.1 == v)
        } else {
            bins.iter().position(|b| v >= b.1 && v < b.2).or_else(|| (v == max && v >= bins[0].1).then(|| bins.len() - 1))
        };
        if let Some(k) = k {
            counts[k] += 1;
        }
    }
    let (heading, scale): (&str, Box<dyn Fn(usize, f64) -> f64>) = if c.has("frequency", 4) || c.has("freq", 4) {
        ("Frequency", Box::new(|count, _| count as f64))
    } else if c.has("percent", 4) {
        ("Percent", Box::new(move |count, _| 100.0 * count as f64 / n as f64))
    } else if c.has("fraction", 4) || discrete {
        ("Fraction", Box::new(move |count, _| count as f64 / n as f64))
    } else {
        ("Density", Box::new(move |count, width| count as f64 / (n as f64 * width.max(1e-300))))
    };
    let mut table = vec![vec![Value::text(name.clone()), Value::text(heading)]];
    for (b, &count) in bins.iter().zip(&counts) {
        table.push(vec![Value::text(b.0.clone()), number_value(scale(count, b.2 - b.1))]);
    }
    emit(ctx, c, ChartKind::Column, table, format!("Histogram of {name}"))
}

pub fn scatter(ctx: &mut Ctx, c: &Command, line: bool) -> Result<(), String> {
    c.allow(GRAPH_OPTIONS)?;
    let mut vars = ctx.varlist(&c.body)?;
    if vars.len() < 2 {
        return Err("give at least a y and an x variable".into());
    }
    let x = vars.pop().unwrap_or(0);
    for &v in vars.iter().chain([&x]) {
        ctx.s.data.vars[v].numbers()?;
    }
    let mut rows = ctx.selection(c)?;
    rows.retain(|&i| !ctx.column(x).is_missing(i) && vars.iter().any(|&v| !ctx.column(v).is_missing(i)));
    if line || c.has("sort", 4) || c.option("connect", 1).is_some() {
        rows.sort_by(|&a, &b| ctx.s.data.vars[x].data.compare(a, b));
    }
    if rows.len() > MAX_POINTS {
        let step = rows.len().div_ceil(MAX_POINTS);
        ctx.print(&format!("(plotting every {step}th of {} points)", rows.len()));
        rows = rows.into_iter().step_by(step).collect();
    }
    let name = |v: usize| ctx.s.data.vars[v].name.clone();
    let mut table = vec![std::iter::once(x).chain(vars.iter().copied()).map(|v| Value::text(name(v))).collect::<Vec<_>>()];
    for &i in &rows {
        table.push(
            std::iter::once(x)
                .chain(vars.iter().copied())
                .map(|v| match ctx.column(v) {
                    Column::Num(values) => number_value(values[i]),
                    Column::Str(_) => Value::Empty,
                })
                .collect(),
        );
    }
    let title = format!("{} by {}", vars.iter().map(|&v| name(v)).collect::<Vec<_>>().join(", "), name(x));
    emit(ctx, c, if line { ChartKind::ScatterLine } else { ChartKind::Scatter }, table, title)
}

pub fn twoway(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let body = c.body.trim();
    let body = body.strip_prefix('(').and_then(|b| b.strip_suffix(')')).unwrap_or(body);
    let (kind, rest) = body.split_once(char::is_whitespace).ok_or("twoway scatter|line|histogram ...")?;
    let command = Command { body: rest.trim().to_string(), ..c.clone() };
    match kind {
        "scatter" | "sc" => scatter(ctx, &command, false),
        "line" | "connected" => scatter(ctx, &command, true),
        "histogram" | "hist" => histogram(ctx, &command),
        other => Err(format!("twoway {other} is not supported (scatter, line, histogram)")),
    }
}

/// `graph bar|hbar|pie (stat) varlist, over(group)`
pub fn graph(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    c.allow(GRAPH_OPTIONS)?;
    let words = script::words(&c.body);
    let (kind, rest) = words.split_first().ok_or("graph bar|hbar|pie")?;
    let chart = match kind.as_str() {
        "bar" => ChartKind::Column,
        "hbar" => ChartKind::Bar,
        "pie" => ChartKind::Pie,
        other => return Err(format!("graph {other} is not supported (bar, hbar, pie)")),
    };
    let mut stat = "mean".to_string();
    let mut names = Vec::new();
    for word in rest {
        match word.strip_prefix('(').and_then(|w| w.strip_suffix(')')) {
            Some(s) => stat = s.trim().to_string(),
            None => names.push(word.clone()),
        }
    }
    let vars = ctx.numeric_list(&names.join(" "))?;
    if vars.is_empty() {
        return Err("graph needs variables".into());
    }
    let over = match c.option("over", 4) {
        Some(o) => Some(ctx.s.data.index_of(o.split(',').next().unwrap_or(o).trim())?),
        None => None,
    };
    let mut rows = ctx.selection(c)?;
    if let Some(o) = over {
        rows.retain(|&i| !ctx.column(o).is_missing(i));
    }
    let sets = match over {
        Some(o) => groups(&ctx.s.data, &[o], &rows),
        None => vec![rows],
    };
    if sets.len() > 500 {
        return Err("too many groups to plot".into());
    }
    let heading = over.map_or_else(|| "group".to_string(), |o| ctx.s.data.vars[o].name.clone());
    let mut table = vec![std::iter::once(Value::text(heading))
        .chain(vars.iter().map(|&v| Value::text(format!("({stat}) {}", ctx.s.data.vars[v].name))))
        .collect::<Vec<_>>()];
    for set in sets {
        let label = match over {
            Some(o) if !set.is_empty() => ctx.s.data.display(o, set[0]),
            _ => "all".into(),
        };
        let mut row = vec![Value::text(label)];
        for &v in &vars {
            let x = ctx.s.data.vars[v].numbers()?;
            row.push(number_value(statistic(&stat, &sorted_present(set.iter().map(|&i| x[i])))?));
        }
        table.push(row);
    }
    let title = format!("{stat} of {}", names.join(", "));
    emit(ctx, c, chart, table, title)
}
