//! Graphs become a new sheet holding the plotted numbers and native charts over them. A graph is a
//! list of layers (points, lines, fits, outlines of bars), so any of them can be drawn over others.

use crate::data_cmds::{sorted_present, statistic};
use crate::dataset::{number_value, Column, Dataset, Variable};
use crate::model::split_bars;
use crate::run::{groups, Ctx};
use crate::script::{self, matches_abbrev, Command};
use aegis_core::present::{Area, Chart, ChartKind, Mark};
use aegis_core::value::{CellCoord, Value};
use aegis_stem::special;

const MAX_POINTS: usize = 20_000;
const MAX_PANELS: usize = 24;

/// One plot of a graph: series over the same x values. A missing x ends the line.
struct Layer {
    x_name: String,
    y_title: String,
    x: Vec<f64>,
    series: Vec<(String, Vec<f64>)>,
    mark: Mark,
    color: Option<u32>,
}

impl Layer {
    fn new(x_name: &str, y_title: &str, x: Vec<f64>, series: Vec<(String, Vec<f64>)>, mark: Mark) -> Layer {
        Layer { x_name: x_name.into(), y_title: y_title.into(), x, series, mark, color: None }
    }

    /// A line through `points`, broken where x is missing.
    fn path(x_name: &str, y_title: &str, name: String, points: Vec<(f64, f64)>) -> Layer {
        let (x, y) = points.into_iter().unzip();
        Layer::new(x_name, y_title, x, vec![(name, y)], Mark::Line)
    }
}

/// What one chart shows: a table with its titles in the first row, and how to draw it.
struct Panel {
    kind: ChartKind,
    title: String,
    rows: Vec<Vec<Value>>,
    marks: Vec<Mark>,
    colors: Vec<Option<u32>>,
    x_title: String,
    y_title: String,
}

impl Panel {
    fn table(kind: ChartKind, title: String, rows: Vec<Vec<Value>>) -> Panel {
        Panel { kind, title, rows, marks: Vec::new(), colors: Vec::new(), x_title: String::new(), y_title: String::new() }
    }

    /// Layers over the same x values share their rows; the others follow each other.
    fn layers(title: String, layers: Vec<Layer>) -> Result<Panel, String> {
        let layers: Vec<Layer> = layers.into_iter().filter(|l| !l.x.is_empty()).collect();
        let first = layers.first().ok_or("no observations")?;
        let count: usize = layers.iter().map(|l| l.series.len()).sum();
        if count > 150 {
            return Err("too many plots in one graph".into());
        }
        let same = |a: &[f64], b: &[f64]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
        let mut blocks: Vec<(&[f64], usize)> = Vec::new();
        let mut rows: Vec<Vec<Value>> = vec![vec![Value::text(first.x_name.clone())]];
        let (mut marks, mut colors, mut column) = (Vec::new(), Vec::new(), 1);
        for l in &layers {
            let start = match blocks.iter().find(|b| same(b.0, &l.x)) {
                Some(b) => b.1,
                None => {
                    let start = rows.len();
                    blocks.push((&l.x, start));
                    rows.extend(l.x.iter().map(|&x| std::iter::once(number_value(x)).chain((0..count).map(|_| Value::Empty)).collect()));
                    start
                }
            };
            for (name, y) in &l.series {
                rows[0].push(Value::text(name.clone()));
                y.iter().enumerate().for_each(|(i, &y)| rows[start + i][column] = number_value(y));
                marks.push(l.mark);
                colors.push(l.color);
                column += 1;
            }
        }
        let kind = if marks.iter().all(|m| *m == Mark::Points) { ChartKind::Scatter } else { ChartKind::ScatterLine };
        if kind == ChartKind::Scatter {
            marks.clear();
        }
        if colors.iter().all(Option::is_none) {
            colors.clear();
        }
        let y_title = if layers.iter().all(|l| l.y_title == first.y_title) { first.y_title.clone() } else { String::new() };
        Ok(Panel { kind, title, rows, marks, colors, x_title: first.x_name.clone(), y_title })
    }
}

/// Puts the panels on a new graph sheet: their numbers side by side, and the charts after them.
fn emit(ctx: &mut Ctx, c: &Command, mut panels: Vec<Panel>) -> Result<(), String> {
    let wb = ctx.wb.ok_or("graphs need a workbook to go into (a formula cannot draw; on the command line add --book FILE)")?;
    if panels.is_empty() || panels.iter().any(|p| p.rows.len() < 2) {
        return Err("no observations".into());
    }
    let name = match c.option("name", 4) {
        Some(n) => script::unquote(n.split(',').next().unwrap_or(n)),
        None => "Graph1".to_string(),
    };
    let base = if name.starts_with("Graph") { "Graph1".to_string() } else { name };
    let sheet = ctx.changes.unused_sheet_name(wb, &base);
    let text = |full: &str, min: usize| c.option(full, min).map(|t| script::unquote(t.split(',').next().unwrap_or(t).trim()));
    let legend = Legend::of(c)?;
    for p in &mut panels {
        for (k, title) in &legend.names {
            match p.rows[0].get_mut(*k) {
                Some(cell) => *cell = Value::text(title.clone()),
                None => return Err(format!("legend(): there is no plot {k}")),
            }
        }
    }
    ctx.changes.new_sheets.push(sheet.clone());
    let width = |p: &Panel| p.rows.iter().map(Vec::len).max().unwrap_or(1) as u32;
    let total: u32 = panels.iter().map(|p| width(p) + 1).sum();
    let several = panels.len() > 1;
    let mut left = 0;
    for (k, p) in panels.iter().enumerate() {
        let cols = width(p);
        ctx.changes.write_rows(&sheet, CellCoord::new(0, left), &p.rows);
        let area = Area::new(CellCoord::new(0, left), CellCoord::new(p.rows.len() as u64 - 1, left + cols - 1));
        // two charts beside each other
        let anchor = CellCoord::new(1 + 12 * (k as u64 / 2), total + if k % 2 == 1 { 5 } else { 0 });
        let mut chart = Chart::new(p.kind, area, anchor);
        chart.title = match text("title", 2) {
            Some(t) if several => format!("{t}: {}", p.title),
            Some(t) => t,
            None => p.title.clone(),
        };
        (chart.width, chart.height) = if several { (480, 290) } else { (640, 400) };
        chart.legend = legend.shown.unwrap_or(cols > 2);
        chart.legend_pos = legend.place.clone();
        chart.labels = c.has("blabel", 4);
        // a pie has no axes
        if p.kind != ChartKind::Pie {
            chart.x_title = text("xtitle", 3).unwrap_or_else(|| p.x_title.clone());
            chart.y_title = text("ytitle", 3).unwrap_or_else(|| p.y_title.clone());
        }
        chart.marks = p.marks.clone();
        chart.colors = p.colors.clone();
        ctx.changes.charts.push((sheet.clone(), chart));
        left += cols + 1;
    }
    let ignored: Vec<&str> = c.options.iter().map(|o| o.0.as_str()).filter(|o| COSMETIC.iter().any(|(full, min)| matches_abbrev(o, full, *min))).collect();
    if !ignored.is_empty() {
        ctx.print(&format!("(options that do not change the chart: {})", ignored.join(", ")));
    }
    ctx.print(&format!("graph written to sheet {sheet}"));
    ctx.table = Some(panels.swap_remove(0).rows);
    Ok(())
}

/// `legend(off)`, `legend(order(1 "a" 2 "b"))`, `legend(label(1 "a") position(3))`
#[derive(Default)]
struct Legend {
    shown: Option<bool>,
    names: Vec<(usize, String)>,
    place: String,
}

impl Legend {
    fn of(c: &Command) -> Result<Legend, String> {
        let mut out = Legend::default();
        let Some(text) = c.option("legend", 3) else { return Ok(out) };
        for word in script::words(text) {
            let (name, argument) = word.split_once('(').map_or((word.as_str(), ""), |(n, a)| (n.trim(), a.strip_suffix(')').unwrap_or(a)));
            match name {
                "off" => out.shown = Some(false),
                "on" => out.shown = Some(true),
                "order" | "label" | "lab" => {
                    let mut number = None;
                    for w in script::words(argument) {
                        match (w.starts_with('"'), number) {
                            (true, Some(k)) => out.names.push((k, script::unquote(&w))),
                            _ => number = Some(w.parse::<usize>().ok().filter(|k| *k > 0).ok_or_else(|| format!("legend({word}) is not understood"))?),
                        }
                    }
                }
                "position" | "pos" => {
                    // the hours of a clock
                    out.place = match argument.trim() {
                        "12" | "11" | "10" => "t",
                        "1" => "tr",
                        "2" | "3" | "4" => "r",
                        "8" | "9" => "l",
                        _ => "",
                    }
                    .into();
                }
                _ => {}
            }
        }
        Ok(out)
    }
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
    ("kdensity", 4),
    ("sort", 4),
    ("by", 2),
    ("over", 4),
    ("ytitle", 3),
    ("xtitle", 3),
    ("legend", 3),
    ("discrete", 8),
    ("horizontal", 3),
    ("connect", 1),
    ("xline", 5),
    ("yline", 5),
    ("bwidth", 2),
    ("kernel", 3),
    ("n", 1),
    ("range", 3),
    ("level", 3),
    ("barwidth", 4),
    ("base", 4),
    ("mean", 4),
    ("noweight", 5),
    ("mcolor", 2),
    ("lcolor", 2),
    ("color", 5),
    ("fcolor", 2),
    ("stack", 5),
    ("asyvars", 5),
    ("blabel", 4),
];

/// Options about details the charts do not have: accepted, and named in the output.
const COSMETIC: &[(&str, usize)] = &[
    ("xlabel", 3),
    ("ylabel", 3),
    ("xmlabel", 4),
    ("ymlabel", 4),
    ("xtick", 3),
    ("ytick", 3),
    ("xmtick", 4),
    ("ymtick", 4),
    ("xscale", 3),
    ("yscale", 3),
    ("subtitle", 3),
    ("note", 2),
    ("caption", 3),
    ("scheme", 3),
    ("graphregion", 6),
    ("plotregion", 5),
    ("aspectratio", 5),
    ("xsize", 3),
    ("ysize", 3),
    ("msymbol", 2),
    ("msize", 4),
    ("mfcolor", 3),
    ("mlcolor", 4),
    ("mlwidth", 4),
    ("mlabel", 3),
    ("mlabsize", 6),
    ("mlabcolor", 5),
    ("mlabposition", 5),
    ("jitter", 6),
    ("lwidth", 2),
    ("lpattern", 2),
    ("lstyle", 2),
    ("fintensity", 2),
    ("cmissing", 2),
    ("yaxis", 5),
    ("xaxis", 5),
    ("nodraw", 6),
    ("gap", 3),
    ("bargap", 6),
    ("intensity", 3),
    ("plotlabel", 5),
];

fn allow(c: &Command) -> Result<(), String> {
    c.allow(&[GRAPH_OPTIONS, COSMETIC].concat())
}

/// A colour by its Stata name (`navy`, `red%50`, `gs8`) or as `"255 0 0"`.
fn color(text: &str) -> Option<u32> {
    let t = script::unquote(text).to_lowercase();
    let t = t.split(['%', '*']).next().unwrap_or("").trim();
    let parts: Vec<u32> = t.split_whitespace().filter_map(|p| p.parse().ok()).collect();
    if let [r, g, b] = parts.as_slice() {
        return (*r < 256 && *g < 256 && *b < 256).then_some((r << 16) | (g << 8) | b);
    }
    if let Some(level) = t.strip_prefix("gs").and_then(|l| l.parse::<u32>().ok()).filter(|l| *l <= 16) {
        return Some((level * 16).min(255) * 0x01_01_01);
    }
    const NAMES: [(&str, u32); 25] = [
        ("navy", 0x1A476F),
        ("maroon", 0x90353B),
        ("forest_green", 0x55752F),
        ("dkorange", 0xE37E00),
        ("teal", 0x6E8E84),
        ("cranberry", 0xC10534),
        ("lavender", 0x938DD2),
        ("khaki", 0xCAC27E),
        ("sienna", 0xA0522D),
        ("emidblue", 0x7B92A8),
        ("emerald", 0x2D6D66),
        ("brown", 0x9C8847),
        ("red", 0xFF0000),
        ("blue", 0x0000FF),
        ("green", 0x008000),
        ("lime", 0x00FF00),
        ("black", 0x000000),
        ("gray", 0x808080),
        ("orange", 0xFF7F00),
        ("purple", 0x800080),
        ("magenta", 0xFF00FF),
        ("cyan", 0x00FFFF),
        ("yellow", 0xFFFF00),
        ("pink", 0xFF0080),
        ("ltblue", 0xADD8E6),
    ];
    NAMES.iter().find(|n| n.0 == t).map(|n| n.1)
}

fn layer_color(c: &Command, mark: Mark) -> Option<u32> {
    let order = if mark == Mark::Points {
        [("mcolor", 2), ("color", 5), ("lcolor", 2), ("fcolor", 2)]
    } else {
        [("lcolor", 2), ("color", 5), ("fcolor", 2), ("mcolor", 2)]
    };
    order.iter().find_map(|(full, min)| c.option(full, *min).and_then(color))
}

fn number(c: &Command, name: &str, min_len: usize) -> Result<Option<f64>, String> {
    c.option(name, min_len).map(|s| s.trim().parse().map_err(|_| format!("{name}() needs a number"))).transpose()
}

/// The observations of each `by()` group with its heading; one group without a heading otherwise.
fn panels_of(ctx: &mut Ctx, c: &Command) -> Result<Vec<(String, Option<Vec<usize>>)>, String> {
    let Some(by) = c.option("by", 2) else { return Ok(vec![(String::new(), None)]) };
    let by = by.split(',').next().unwrap_or("").to_string();
    let vars = ctx.varlist(&by)?;
    if vars.is_empty() {
        return Err("by() needs a variable".into());
    }
    let rows: Vec<usize> = (0..ctx.s.data.n).filter(|&i| vars.iter().all(|&v| !ctx.column(v).is_missing(i))).collect();
    let sets = groups(&ctx.s.data, &vars, &rows);
    if sets.len() > MAX_PANELS {
        return Err(format!("by() makes {} graphs; at most {MAX_PANELS} are drawn", sets.len()));
    }
    let heading =
        |set: &[usize]| vars.iter().map(|&v| format!("{} = {}", ctx.s.data.vars[v].name, ctx.s.data.display(v, set[0]))).collect::<Vec<_>>().join(", ");
    Ok(sets.into_iter().map(|set| (heading(&set), Some(set))).collect())
}

fn within(rows: Vec<usize>, set: &Option<Vec<usize>>) -> Vec<usize> {
    match set {
        // both lists are in the order of the data
        Some(set) => rows.into_iter().filter(|i| set.binary_search(i).is_ok()).collect(),
        None => rows,
    }
}

/// The label of a variable, or its name.
fn title_of(ctx: &Ctx, v: usize) -> String {
    let var = &ctx.s.data.vars[v];
    if var.label.is_empty() {
        var.name.clone()
    } else {
        var.label.clone()
    }
}

struct Bins {
    /// (label, from, to, height)
    bars: Vec<(String, f64, f64, f64)>,
    heading: &'static str,
    values: Vec<f64>,
    /// what turns a density into the height of these bars
    scale: f64,
}

fn bins_of(ctx: &Ctx, c: &Command, var: usize, rows: &[usize]) -> Result<Bins, String> {
    let x = ctx.s.data.vars[var].numbers()?;
    let values = sorted_present(rows.iter().map(|&i| x[i]));
    let n = values.len();
    if n == 0 {
        return Err("no observations".into());
    }
    let (min, max) = (values[0], values[n - 1]);
    let bins: Vec<(String, f64, f64)> = if c.has("discrete", 8) {
        let mut distinct = values.clone();
        distinct.dedup();
        if distinct.len() > 1000 {
            return Err("too many distinct values for a discrete histogram".into());
        }
        distinct.iter().map(|&v| (crate::table::num(v), v, v)).collect()
    } else {
        let start = number(c, "start", 5)?.unwrap_or(min);
        let width = number(c, "width", 5)?;
        // Stata's default number of bins: min(sqrt(N), 10 ln(N) / ln(10))
        let k = match (number(c, "bin", 3)?, width) {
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
    let (heading, scale_of): (&'static str, Box<dyn Fn(usize, f64) -> f64>) = if c.has("frequency", 4) || c.has("freq", 4) {
        ("Frequency", Box::new(|count, _| count as f64))
    } else if c.has("percent", 4) {
        ("Percent", Box::new(move |count, _| 100.0 * count as f64 / n as f64))
    } else if c.has("fraction", 4) || discrete {
        ("Fraction", Box::new(move |count, _| count as f64 / n as f64))
    } else {
        ("Density", Box::new(move |count, width| count as f64 / (n as f64 * width.max(1e-300))))
    };
    let width = bins.first().map_or(1.0, |b| b.2 - b.1);
    let step = if discrete { bins.windows(2).map(|w| w[1].1 - w[0].1).fold(f64::INFINITY, f64::min).min(1e300) } else { width };
    let scale = match heading {
        "Frequency" => n as f64 * step,
        "Percent" => 100.0 * step,
        "Fraction" => step,
        _ => 1.0,
    };
    let bars = bins
        .iter()
        .zip(&counts)
        // the bar of a discrete value is as wide as the values are apart
        .map(|(b, &count)| {
            let (lo, hi) = if discrete { (b.1 - step.min(1e9) / 2.0, b.1 + step.min(1e9) / 2.0) } else { (b.1, b.2) };
            (b.0.clone(), lo, hi, scale_of(count, b.2 - b.1))
        })
        .collect();
    Ok(Bins { bars, heading, values, scale })
}

/// The normal density with the mean and standard deviation of `values`, on `n` points.
fn normal_curve(values: &[f64], scale: f64, n: usize) -> Result<Vec<(f64, f64)>, String> {
    let (m, sd) = (statistic("mean", values)?, statistic("sd", values)?);
    if sd.is_nan() || sd <= 0.0 {
        return Err("a normal curve needs values that differ".into());
    }
    let (lo, hi) = (values[0].min(m - 3.0 * sd), values[values.len() - 1].max(m + 3.0 * sd));
    Ok(grid(lo, hi, n).into_iter().map(|x| (x, scale * (-0.5 * ((x - m) / sd).powi(2)).exp() / (sd * (2.0 * std::f64::consts::PI).sqrt()))).collect())
}

fn grid(lo: f64, hi: f64, n: usize) -> Vec<f64> {
    let n = n.max(2);
    (0..n).map(|i| lo + (hi - lo) * i as f64 / (n - 1) as f64).collect()
}

fn outline(bars: impl Iterator<Item = (f64, f64, f64)>, base: f64) -> Vec<(f64, f64)> {
    bars.flat_map(|(lo, hi, y)| [(lo, base), (lo, y), (hi, y), (hi, base), (f64::NAN, f64::NAN)]).collect()
}

pub fn histogram(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    allow(c)?;
    let var = ctx.s.data.index_of(c.body.trim())?;
    let all = ctx.selection(c)?;
    let name = ctx.s.data.vars[var].name.clone();
    let mut panels = Vec::new();
    for (heading, set) in panels_of(ctx, c)? {
        let rows = within(all.clone(), &set);
        let b = match bins_of(ctx, c, var, &rows) {
            Err(e) if set.is_some() && e == "no observations" => continue,
            other => other?,
        };
        let title = if heading.is_empty() { format!("Histogram of {name}") } else { heading };
        let (normal, smooth) = (c.has("normal", 4), c.has("kdensity", 4));
        let mut panel = if normal || smooth {
            let bars = outline(b.bars.iter().map(|b| (b.1, b.2, b.3)), 0.0);
            let mut layers = vec![Layer::path(&name, b.heading, b.heading.into(), bars)];
            if normal {
                layers.push(Layer::path(&name, b.heading, "Normal density".into(), normal_curve(&b.values, b.scale, 200)?));
            }
            if smooth {
                let curve = kernel_density(&b.values, c, 200)?.0;
                layers.push(Layer::path(&name, b.heading, "Kernel density".into(), curve.into_iter().map(|(x, y)| (x, y * b.scale)).collect()));
            }
            Panel::layers(title, layers)?
        } else {
            let mut table = vec![vec![Value::text(name.clone()), Value::text(b.heading)]];
            table.extend(b.bars.iter().map(|b| vec![Value::text(b.0.clone()), number_value(b.3)]));
            let mut panel = Panel::table(ChartKind::Column, title, table);
            panel.colors = layer_color(c, Mark::Line).map_or_else(Vec::new, |c| vec![Some(c)]);
            panel
        };
        (panel.x_title, panel.y_title) = (title_of(ctx, var), b.heading.into());
        panels.push(panel);
    }
    emit(ctx, c, panels)
}

/// The Epanechnikov (or another) kernel estimate at `n` points, and its bandwidth.
fn kernel_density(sorted: &[f64], c: &Command, n: usize) -> Result<(Vec<(f64, f64)>, f64), String> {
    let count = sorted.len() as f64;
    if sorted.len() < 2 {
        return Err("no observations".into());
    }
    let h = match number(c, "bwidth", 2)? {
        Some(h) if h > 0.0 => h,
        Some(_) => return Err("bwidth() must be positive".into()),
        None => {
            let (sd, iqr) = (statistic("sd", sorted)?, statistic("iqr", sorted)? / 1.349);
            0.9 * if iqr > 0.0 { sd.min(iqr) } else { sd } * count.powf(-0.2)
        }
    };
    if h <= 0.0 || !h.is_finite() {
        return Err("the values do not differ".into());
    }
    let kernel = c.option("kernel", 3).unwrap_or("epanechnikov").trim().to_lowercase();
    let weight: fn(f64) -> f64 = match kernel.as_str() {
        k if matches_abbrev(k, "epanechnikov", 2) => |z| if z.abs() < 5f64.sqrt() { 0.75 * (1.0 - z * z / 5.0) / 5f64.sqrt() } else { 0.0 },
        "epan2" => |z| if z.abs() < 1.0 { 0.75 * (1.0 - z * z) } else { 0.0 },
        k if matches_abbrev(k, "biweight", 2) => |z| if z.abs() < 1.0 { 0.9375 * (1.0 - z * z).powi(2) } else { 0.0 },
        k if matches_abbrev(k, "gaussian", 3) => |z| (-0.5 * z * z).exp() / (2.0 * std::f64::consts::PI).sqrt(),
        k if matches_abbrev(k, "rectangle", 3) => |z| if z.abs() < 1.0 { 0.5 } else { 0.0 },
        k if matches_abbrev(k, "triangle", 3) => |z| (1.0 - z.abs()).max(0.0),
        other => return Err(format!("kernel({other}) is not supported (epanechnikov, epan2, biweight, gaussian, rectangle, triangle)")),
    };
    let n = number(c, "n", 1)?.map_or(n, |n| n.clamp(2.0, 5000.0) as usize);
    let points = grid(sorted[0] - h, sorted[sorted.len() - 1] + h, n);
    Ok((points.into_iter().map(|x| (x, sorted.iter().map(|v| weight((x - v) / h)).sum::<f64>() / (count * h))).collect(), h))
}

/// `kdensity x, generate(points density) nograph`
pub fn kdensity(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let mut graph = c.clone();
    graph.options.retain(|o| !matches_abbrev(&o.0, "generate", 3) && !matches_abbrev(&o.0, "nograph", 5));
    allow(&graph)?;
    let var = ctx.s.data.index_of(c.body.trim())?;
    let rows = ctx.selection(c)?;
    let x = ctx.s.data.vars[var].numbers()?;
    let values = sorted_present(rows.iter().map(|&i| x[i]));
    let (curve, h) = kernel_density(&values, c, values.len().min(50))?;
    let name = ctx.s.data.vars[var].name.clone();
    if let Some(list) = c.option("generate", 3) {
        let names = script::words(list);
        let [at, density] = names.as_slice() else { return Err("generate() needs two new variables: points and density".into()) };
        for n in [at, density] {
            crate::dataset::valid_name(n)?;
            if ctx.s.data.find(n).is_some() {
                return Err(format!("variable {n} already defined"));
            }
        }
        if ctx.s.data.n < curve.len() {
            ctx.s.data.extend(curve.len());
        }
        let column = |f: fn(&(f64, f64)) -> f64, n: usize| Column::Num((0..n).map(|i| curve.get(i).map_or(f64::NAN, f)).collect());
        let total = ctx.s.data.n;
        ctx.s.data.add(Variable::new(at, column(|p| p.0, total)))?;
        ctx.s.data.add(Variable::new(density, column(|p| p.1, total)))?;
    }
    ctx.clear_results();
    for (key, v) in [("bwidth", h), ("n", curve.len() as f64), ("scale", 1.0)] {
        ctx.s.r.insert(key.into(), crate::expr::Val::Num(v));
    }
    if c.has("nograph", 5) {
        return Ok(());
    }
    let mut layers = vec![Layer::path(&name, "Density", "Kernel density estimate".into(), curve)];
    if c.has("normal", 4) {
        layers.push(Layer::path(&name, "Density", "Normal density".into(), normal_curve(&values, 1.0, 200)?));
    }
    let mut panel = Panel::layers("Kernel density estimate".into(), layers)?;
    panel.x_title = title_of(ctx, var);
    ctx.print(&format!("(bandwidth = {:.4})", h));
    emit(ctx, &graph, vec![panel])
}

/// `lowess y x`: running-line least squares with tricube weights.
fn smooth(points: &[(f64, f64)], bandwidth: f64, mean: bool, weighted: bool) -> Vec<(f64, f64)> {
    let n = points.len();
    let k = ((n as f64 * bandwidth - 0.5) / 2.0).floor().max(0.0) as usize;
    (0..n)
        .map(|i| {
            let (lo, hi) = (i.saturating_sub(k), (i + k).min(n - 1));
            let x0 = points[i].0;
            let reach = 1.0001 * (points[hi].0 - x0).max(x0 - points[lo].0);
            let near = &points[lo..=hi];
            let w: Vec<f64> = near.iter().map(|p| if weighted && reach > 0.0 { (1.0 - ((p.0 - x0).abs() / reach).powi(3)).powi(3) } else { 1.0 }).collect();
            let sum: f64 = w.iter().sum();
            let mx = near.iter().zip(&w).map(|(p, w)| w * p.0).sum::<f64>() / sum;
            let my = near.iter().zip(&w).map(|(p, w)| w * p.1).sum::<f64>() / sum;
            let sxx: f64 = near.iter().zip(&w).map(|(p, w)| w * (p.0 - mx).powi(2)).sum();
            let sxy: f64 = near.iter().zip(&w).map(|(p, w)| w * (p.0 - mx) * (p.1 - my)).sum();
            (x0, if mean || sxx <= 1e-300 { my } else { my + sxy / sxx * (x0 - mx) })
        })
        .collect()
}

/// `lowess y x, generate(smoothed)`
pub fn lowess(ctx: &mut Ctx, c: &Command) -> Result<(), String> {
    let mut graph = c.clone();
    graph.options.retain(|o| !matches_abbrev(&o.0, "generate", 3) && !matches_abbrev(&o.0, "nograph", 5));
    allow(&graph)?;
    if let Some(name) = c.option("generate", 3) {
        let name = name.trim().to_string();
        crate::dataset::valid_name(&name)?;
        if ctx.s.data.find(&name).is_some() {
            return Err(format!("variable {name} already defined"));
        }
        let rows = ctx.selection(c)?;
        let (pairs, order) = pairs_of(ctx, &c.body, &rows)?;
        let fitted = smooth(&pairs, bandwidth(c)?, c.has("mean", 4), !c.has("noweight", 5));
        let mut out = vec![f64::NAN; ctx.s.data.n];
        order.iter().zip(&fitted).for_each(|(&i, p)| out[i] = p.1);
        ctx.s.data.add(Variable::new(&name, Column::Num(out)))?;
    }
    if c.has("nograph", 5) {
        return Ok(());
    }
    let plot = |name: &str| Command { name: name.into(), ..graph.clone() };
    draw(ctx, &graph, vec![plot("scatter"), plot("lowess")])
}

fn bandwidth(c: &Command) -> Result<f64, String> {
    match number(c, "bwidth", 2)? {
        Some(b) if b > 0.0 && b <= 1.0 => Ok(b),
        Some(_) => Err("bwidth() must be above 0 and at most 1".into()),
        None => Ok(0.8),
    }
}

/// The (x, y) pairs of `y x` sorted by x, and the observations they are from.
fn pairs_of(ctx: &Ctx, body: &str, rows: &[usize]) -> Result<(Vec<(f64, f64)>, Vec<usize>), String> {
    let vars = ctx.numeric_list(body)?;
    let [y, x] = vars.as_slice() else { return Err("give a y and an x variable".into()) };
    let (y, x) = (ctx.s.data.vars[*y].numbers()?, ctx.s.data.vars[*x].numbers()?);
    let mut order: Vec<usize> = rows.iter().copied().filter(|&i| !x[i].is_nan() && !y[i].is_nan()).collect();
    order.sort_by(|&a, &b| x[a].total_cmp(&x[b]));
    if order.is_empty() {
        return Err("no observations".into());
    }
    Ok((order.iter().map(|&i| (x[i], y[i])).collect(), order))
}

/// Least squares on powers of x: the curve, and the half width of its interval at `level` percent.
fn fit(points: &[(f64, f64)], degree: usize, at: &[f64], level: f64) -> Result<Vec<(f64, f64)>, String> {
    let (n, k) = (points.len(), degree + 1);
    let mean = points.iter().map(|p| p.0).sum::<f64>() / n as f64;
    let spread = points.iter().map(|p| (p.0 - mean).abs()).fold(0.0, f64::max).max(1e-300);
    let powers = |x: f64| (0..k).map(|d| ((x - mean) / spread).powi(d as i32)).collect::<Vec<f64>>();
    let mut a = vec![vec![0.0; 2 * k + 1]; k];
    for &(x, y) in points {
        let p = powers(x);
        for r in 0..k {
            (0..k).for_each(|c| a[r][c] += p[r] * p[c]);
            a[r][2 * k] += p[r] * y;
        }
    }
    (0..k).for_each(|r| a[r][k + r] = 1.0);
    for c in 0..k {
        let pivot = (c..k).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs())).unwrap_or(c);
        a.swap(c, pivot);
        if a[c][c].abs() < 1e-10 * n as f64 {
            return Err("too few different x values for a fit".into());
        }
        let row: Vec<f64> = a[c].iter().map(|v| v / a[c][c]).collect();
        for (_, other) in a.iter_mut().enumerate().filter(|(r, _)| *r != c) {
            let f = other[c];
            other.iter_mut().zip(&row).for_each(|(v, p)| *v -= f * p);
        }
        a[c] = row;
    }
    let value = |x: f64| powers(x).iter().zip(&a).map(|(p, r)| p * r[2 * k]).sum::<f64>();
    let rss: f64 = points.iter().map(|p| (p.1 - value(p.0)).powi(2)).sum();
    let df = n as f64 - k as f64;
    let (variance, t) = if df > 0.0 { (rss / df, special::t_inv(0.5 + level / 200.0, df)) } else { (f64::NAN, f64::NAN) };
    Ok(at
        .iter()
        .map(|&x| {
            let p = powers(x);
            let q: f64 = (0..k).map(|r| (0..k).map(|c| p[r] * a[r][k + c] * p[c]).sum::<f64>()).sum();
            (value(x), t * (variance * q).sqrt())
        })
        .collect())
}

const PLOTS: &[(&str, usize)] = &[
    ("scatter", 2),
    ("line", 1),
    ("connected", 3),
    ("area", 4),
    ("bar", 3),
    ("spike", 5),
    ("dropline", 4),
    ("dot", 3),
    ("rarea", 5),
    ("rbar", 4),
    ("rcap", 4),
    ("rspike", 6),
    ("rline", 5),
    ("rconnected", 4),
    ("rscatter", 3),
    ("lfit", 4),
    ("qfit", 4),
    ("lfitci", 6),
    ("qfitci", 6),
    ("lowess", 3),
    ("kdensity", 4),
    ("histogram", 4),
    ("function", 4),
    ("tsline", 6),
    ("scatteri", 8),
];

fn plot_name(word: &str) -> Option<&'static str> {
    PLOTS.iter().find(|(full, min)| matches_abbrev(word, full, *min)).map(|p| p.0)
}

/// The layers of one plot over the observations of a panel.
fn layers_of(ctx: &mut Ctx, c: &Command, common: &Command, set: &Option<Vec<usize>>) -> Result<Vec<Layer>, String> {
    let kind =
        plot_name(&c.name).ok_or_else(|| format!("twoway {} is not supported ({})", c.name, PLOTS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")))?;
    if kind == "function" {
        return function(ctx, c);
    }
    if kind == "scatteri" {
        let numbers: Vec<f64> = script::words(&c.body).iter().filter_map(|w| w.trim_matches(['(', ')']).parse().ok()).collect();
        if numbers.is_empty() || !numbers.len().is_multiple_of(2) {
            return Err("scatteri needs pairs of numbers: y x y x ...".into());
        }
        let (x, y) = numbers.chunks(2).map(|p| (p[1], p[0])).unzip();
        return Ok(vec![Layer::new("x", "y", x, vec![("y".into(), y)], Mark::Points)]);
    }
    let mut rows = ctx.selection(c)?;
    if common.condition.is_some() || common.range.is_some() {
        let also = ctx.selection(common)?;
        rows.retain(|i| also.binary_search(i).is_ok());
    }
    let mut rows = within(rows, set);
    let level = number(c, "level", 3)?.unwrap_or(95.0);
    let name = |ctx: &Ctx, v: usize| ctx.s.data.vars[v].name.clone();
    Ok(match kind {
        "scatter" | "line" | "connected" | "area" | "dot" | "tsline" => {
            let mut vars = ctx.varlist(&c.body)?;
            if kind == "tsline" {
                let time = ctx.s.time.clone().ok_or("time variable not set: use tsset")?;
                vars.push(ctx.s.data.index_of(&time)?);
            }
            if vars.len() < 2 {
                return Err("give at least a y and an x variable".into());
            }
            let x = vars.pop().unwrap_or(0);
            for &v in vars.iter().chain([&x]) {
                ctx.s.data.vars[v].numbers()?;
            }
            rows.retain(|&i| !ctx.column(x).is_missing(i) && vars.iter().any(|&v| !ctx.column(v).is_missing(i)));
            let joined = c.option("connect", 1).is_some_and(|c| !c.trim().starts_with(['i', '.']));
            let mark = match kind {
                "scatter" | "dot" if !joined => Mark::Points,
                "scatter" | "dot" | "connected" => Mark::Both,
                _ => Mark::Line,
            };
            if mark != Mark::Points || c.has("sort", 4) {
                rows.sort_by(|&a, &b| ctx.s.data.vars[x].data.compare(a, b));
            }
            if rows.len() > MAX_POINTS {
                let step = rows.len().div_ceil(MAX_POINTS);
                ctx.print(&format!("(plotting every {step}th of {} points)", rows.len()));
                rows = rows.into_iter().step_by(step).collect();
            }
            let pick = |v: usize| ctx.s.data.vars[v].numbers().map(|all| rows.iter().map(|&i| all[i]).collect::<Vec<f64>>());
            let y_title = if vars.len() == 1 { title_of(ctx, vars[0]) } else { String::new() };
            let series = vars.iter().map(|&v| Ok((name(ctx, v), pick(v)?))).collect::<Result<Vec<_>, String>>()?;
            vec![Layer::new(&name(ctx, x), &y_title, pick(x)?, series, mark)]
        }
        "bar" | "spike" | "dropline" => {
            let (pairs, _) = pairs_of(ctx, &c.body, &rows)?;
            let vars = ctx.varlist(&c.body)?;
            let (x_name, y_name) = (name(ctx, vars[1]), name(ctx, vars[0]));
            let base = number(c, "base", 4)?.unwrap_or(0.0);
            let half = number(c, "barwidth", 4)?.unwrap_or(1.0) / 2.0;
            let points = if kind == "bar" {
                outline(pairs.iter().map(|p| (p.0 - half, p.0 + half, p.1)), base)
            } else {
                pairs.iter().flat_map(|p| [(p.0, base), *p, (f64::NAN, f64::NAN)]).collect()
            };
            let y_title = title_of(ctx, vars[0]);
            let mut out = vec![Layer::path(&x_name, &y_title, y_name.clone(), points)];
            if kind == "dropline" {
                let (x, y) = pairs.into_iter().unzip();
                out.push(Layer::new(&x_name, &y_title, x, vec![(y_name, y)], Mark::Points));
            }
            out
        }
        "rarea" | "rbar" | "rcap" | "rspike" | "rline" | "rconnected" | "rscatter" => {
            let vars = ctx.numeric_list(&c.body)?;
            let [y1, y2, x] = vars.as_slice() else { return Err(format!("{kind} needs y1 y2 x")) };
            let all = |v: usize| ctx.s.data.vars[v].numbers();
            let (a, b, at) = (all(*y1)?, all(*y2)?, all(*x)?);
            rows.retain(|&i| !(a[i].is_nan() || b[i].is_nan() || at[i].is_nan()));
            rows.sort_by(|&i, &j| at[i].total_cmp(&at[j]));
            let (x_name, y_names) = (name(ctx, *x), (name(ctx, *y1), name(ctx, *y2)));
            let title = format!("{}/{}", title_of(ctx, *y1), title_of(ctx, *y2));
            let both = || vec![(y_names.0.clone(), rows.iter().map(|&i| a[i]).collect()), (y_names.1.clone(), rows.iter().map(|&i| b[i]).collect())];
            let place = || rows.iter().map(|&i| at[i]).collect::<Vec<f64>>();
            let gap = (f64::NAN, f64::NAN);
            match kind {
                "rarea" | "rline" => vec![Layer::new(&x_name, &title, place(), both(), Mark::Line)],
                "rconnected" => vec![Layer::new(&x_name, &title, place(), both(), Mark::Both)],
                "rscatter" => vec![Layer::new(&x_name, &title, place(), both(), Mark::Points)],
                _ => {
                    let span = place().last().zip(place().first()).map_or(0.0, |(hi, lo)| hi - lo);
                    let half = match kind {
                        "rbar" => number(c, "barwidth", 4)?.unwrap_or(1.0) / 2.0,
                        "rcap" => span / 100.0,
                        _ => 0.0,
                    };
                    let shape = |&i: &usize| -> Vec<(f64, f64)> {
                        let (x, lo, hi) = (at[i], a[i], b[i]);
                        match kind {
                            "rspike" => vec![(x, lo), (x, hi), gap],
                            "rcap" => vec![(x - half, lo), (x + half, lo), (x, lo), (x, hi), (x - half, hi), (x + half, hi), gap],
                            _ => vec![(x - half, lo), (x - half, hi), (x + half, hi), (x + half, lo), (x - half, lo), gap],
                        }
                    };
                    vec![Layer::path(&x_name, &title, format!("{}/{}", y_names.0, y_names.1), rows.iter().flat_map(shape).collect())]
                }
            }
        }
        "lfit" | "qfit" | "lfitci" | "qfitci" => {
            let (pairs, _) = pairs_of(ctx, &c.body, &rows)?;
            let vars = ctx.varlist(&c.body)?;
            let straight = kind.starts_with('l');
            let (lo, hi) = range_of(c)?.unwrap_or((pairs[0].0, pairs[pairs.len() - 1].0));
            let n = number(c, "n", 1)?.map_or(if kind == "lfit" { 2 } else { 100 }, |n| n.clamp(2.0, 5000.0) as usize);
            let at = grid(lo, hi, n);
            let fitted = fit(&pairs, if straight { 1 } else { 2 }, &at, level)?;
            let (x_name, y_title) = (name(ctx, vars[1]), title_of(ctx, vars[0]));
            let line = |f: &dyn Fn(&(f64, f64)) -> f64| fitted.iter().map(f).collect::<Vec<f64>>();
            let mut out = Vec::new();
            if kind.ends_with("ci") {
                let bounds = vec![(format!("{level}% CI, lower"), line(&|p| p.0 - p.1)), (format!("{level}% CI, upper"), line(&|p| p.0 + p.1))];
                let mut l = Layer::new(&x_name, &y_title, at.clone(), bounds, Mark::Line);
                l.color = Some(0xA0A0A0);
                out.push(l);
            }
            out.push(Layer::new(&x_name, &y_title, at.clone(), vec![("Fitted values".into(), line(&|p| p.0))], Mark::Line));
            out
        }
        "lowess" => {
            let (pairs, _) = pairs_of(ctx, &c.body, &rows)?;
            let vars = ctx.varlist(&c.body)?;
            let points = smooth(&pairs, bandwidth(c)?, c.has("mean", 4), !c.has("noweight", 5));
            vec![Layer::path(&name(ctx, vars[1]), &title_of(ctx, vars[0]), format!("lowess {}", c.body.trim()), points)]
        }
        "kdensity" => {
            let var = ctx.s.data.index_of(c.body.trim())?;
            let x = ctx.s.data.vars[var].numbers()?;
            let values = sorted_present(rows.iter().map(|&i| x[i]));
            let n = name(ctx, var);
            vec![Layer::path(&n, "Density", format!("kdensity {n}"), kernel_density(&values, c, 300)?.0)]
        }
        _ => {
            let var = ctx.s.data.index_of(c.body.trim())?;
            let b = bins_of(ctx, c, var, &rows)?;
            vec![Layer::path(&name(ctx, var), b.heading, b.heading.into(), outline(b.bars.iter().map(|b| (b.1, b.2, b.3)), 0.0))]
        }
    })
}

/// `range(0 10)`, or the range of a variable is not taken.
fn range_of(c: &Command) -> Result<Option<(f64, f64)>, String> {
    let Some(text) = c.option("range", 3) else { return Ok(None) };
    let parts: Vec<f64> = text.split_whitespace().filter_map(|p| p.parse().ok()).collect();
    match parts.as_slice() {
        [lo, hi] if lo < hi => Ok(Some((*lo, *hi))),
        _ => Err("range() needs two numbers: range(0 10)".into()),
    }
}

/// `function y = sin(x), range(0 10) n(300)`
fn function(ctx: &mut Ctx, c: &Command) -> Result<Vec<Layer>, String> {
    let text = match c.body.split_once('=') {
        Some((left, right)) if left.trim() == "y" => right.trim(),
        _ => c.body.trim(),
    };
    let (lo, hi) = range_of(c)?.unwrap_or((0.0, 1.0));
    let n = number(c, "n", 1)?.map_or(300, |n| n.clamp(2.0, 20_000.0) as usize);
    let x = grid(lo, hi, n);
    let mut points = Dataset { n, ..Dataset::default() };
    points.add(Variable::new("x", Column::Num(x.clone())))?;
    let data = std::mem::replace(&mut ctx.s.data, points);
    let time = ctx.s.time.take();
    let result = crate::data_cmds::generate(ctx, &Command { name: "generate".into(), body: format!("double __y = {text}"), ..Command::default() });
    let points = std::mem::replace(&mut ctx.s.data, data);
    ctx.s.time = time;
    result?;
    let y = points.var("__y")?.numbers()?.to_vec();
    Ok(vec![Layer::new("x", "y", x, vec![(format!("y = {text}"), y)], Mark::Line)])
}

/// Draws the plots over each other, once for every `by()` group.
fn draw(ctx: &mut Ctx, common: &Command, plots: Vec<Command>) -> Result<(), String> {
    allow(common)?;
    let mut panels = Vec::new();
    let lines =
        |name: &str| -> Result<Vec<f64>, String> { common.option(name, 5).map_or(Ok(Vec::new()), |t| crate::run::numlist(t.split(',').next().unwrap_or(t))) };
    let (across, up) = (lines("yline")?, lines("xline")?);
    let groups = panels_of(ctx, common)?;
    for (heading, set) in groups {
        let mut layers = Vec::new();
        let mut empty = false;
        for p in &plots {
            allow(p)?;
            match layers_of(ctx, p, common, &set) {
                Ok(mut new) => {
                    if let Some(color) = new.last().and_then(|l| layer_color(p, l.mark)) {
                        new.iter_mut().for_each(|l| l.color = Some(color));
                    }
                    layers.append(&mut new);
                }
                // a group may lack what one plot needs
                Err(e) if set.is_some() && e == "no observations" => empty = true,
                Err(e) => return Err(e),
            }
        }
        if layers.iter().all(|l| l.x.is_empty()) {
            if set.is_none() || !empty && plots.is_empty() {
                return Err("no observations".into());
            }
            continue;
        }
        let bounds =
            |values: &mut dyn Iterator<Item = f64>| values.filter(|v| !v.is_nan()).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
        let (x0, x1) = bounds(&mut layers.iter().flat_map(|l| l.x.iter().copied()));
        let (y0, y1) = bounds(&mut layers.iter().flat_map(|l| l.series.iter().flat_map(|s| s.1.iter().copied())));
        let (x_name, y_title) = (layers[0].x_name.clone(), layers[0].y_title.clone());
        for (at, level) in across.iter().map(|v| (*v, true)).chain(up.iter().map(|v| (*v, false))) {
            let (name, points) = if level { ("y", vec![(x0, at), (x1, at)]) } else { ("x", vec![(at, y0), (at, y1)]) };
            let mut l = Layer::path(&x_name, &y_title, format!("{name} = {}", crate::table::num(at)), points);
            l.color = Some(0x808080);
            layers.push(l);
        }
        let title = if !heading.is_empty() {
            heading
        } else if let [one] = plots.as_slice() {
            match plot_name(&one.name) {
                Some("scatter" | "line" | "connected" | "area") => {
                    let ys: Vec<&str> = layers[0].series.iter().map(|s| s.0.as_str()).collect();
                    format!("{} by {}", ys.join(", "), layers[0].x_name)
                }
                _ => String::new(),
            }
        } else {
            String::new()
        };
        let x_title = ctx.s.data.find(&layers[0].x_name).map(|v| title_of(ctx, v));
        let mut panel = Panel::layers(title, layers)?;
        panel.x_title = x_title.unwrap_or(panel.x_title);
        panels.push(panel);
    }
    emit(ctx, common, panels)
}

/// `twoway (plot) (plot) ..., options`, `twoway plot || plot ||, options` and a plot by itself
/// (`scatter y x || lfit y x`).
pub fn twoway(ctx: &mut Ctx, first: &str, rest: &str) -> Result<(), String> {
    let mut common = Command { name: "twoway".into(), ..Command::default() };
    let mut plots = Vec::new();
    for (k, part) in split_bars(rest).into_iter().enumerate() {
        let part = if k == 0 && first != "twoway" { format!("{first} {part}") } else { part };
        let mut part = part.trim();
        let mut bracketed = false;
        while part.starts_with('(') {
            let end = closing(part).ok_or("twoway: missing )")?;
            plots.push(plot(&part[1..end])?);
            part = part[end + 1..].trim_start();
            bracketed = true;
        }
        if part.is_empty() {
            continue;
        }
        if bracketed || part.starts_with(',') {
            // what holds for the whole graph
            let c = script::command("twoway", part)?;
            if !c.body.is_empty() {
                return Err(format!("twoway: {} is not understood", c.body));
            }
            common.options.extend(c.options);
            common.condition = common.condition.or(c.condition);
            common.range = common.range.or(c.range);
        } else {
            let p = plot(part)?;
            common.options.extend(p.options.iter().cloned());
            plots.push(p);
        }
    }
    if plots.is_empty() {
        return Err("twoway needs a plot: twoway (scatter y x) (lfit y x)".into());
    }
    // a plain histogram has bars of its own
    if let [one] = plots.as_slice() {
        if plot_name(&one.name) == Some("histogram") && common.option("xline", 5).or(common.option("yline", 5)).is_none() {
            let both = Command { options: [one.options.clone(), common.options].concat(), ..one.clone() };
            if common.condition.is_none() && common.range.is_none() {
                return histogram(ctx, &both);
            }
            common.options = both.options;
        }
    }
    draw(ctx, &common, plots)
}

fn plot(text: &str) -> Result<Command, String> {
    let text = text.trim();
    let end = text.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(text.len());
    script::command(&text[..end], &text[end..])
}

/// Where the bracket that opens `text` is closed.
fn closing(text: &str) -> Option<usize> {
    let (mut depth, mut quoted) = (0, false);
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// `graph box y1 y2, over(group)`: outlines from the quartiles, whiskers to the adjacent values.
fn boxes(ctx: &mut Ctx, c: &Command, names: &str) -> Result<(), String> {
    let vars = ctx.numeric_list(names)?;
    let over = c.option("over", 4).map(|o| ctx.s.data.index_of(o.split(',').next().unwrap_or(o).trim())).transpose()?;
    let mut all = ctx.selection(c)?;
    if let Some(o) = over {
        all.retain(|&i| !ctx.column(o).is_missing(i));
    }
    let mut panels = Vec::new();
    for (heading, set) in panels_of(ctx, c)? {
        let rows = within(all.clone(), &set);
        let sets = match over {
            Some(o) => groups(&ctx.s.data, &[o], &rows),
            None => vec![rows],
        };
        let (mut layers, mut outside) = (Vec::new(), Vec::new());
        let gap = (f64::NAN, f64::NAN);
        for set in sets.iter().filter(|s| !s.is_empty()) {
            for &v in &vars {
                let x = ctx.s.data.vars[v].numbers()?;
                let values = sorted_present(set.iter().map(|&i| x[i]));
                if values.is_empty() {
                    continue;
                }
                let q = |p: &str| statistic(p, &values);
                let (q1, m, q3) = (q("p25")?, q("p50")?, q("p75")?);
                let (low, high) = (q1 - 1.5 * (q3 - q1), q3 + 1.5 * (q3 - q1));
                let lo = values.iter().copied().find(|v| *v >= low).unwrap_or(q1).min(q1);
                let hi = values.iter().copied().rfind(|v| *v <= high).unwrap_or(q3).max(q3);
                let at = layers.len() as f64 + 1.0;
                let (l, r) = (at - 0.3, at + 0.3);
                let mut path = vec![(l, q1), (l, q3), (r, q3), (r, q1), (l, q1), gap, (l, m), (r, m), gap];
                path.extend([(at, q3), (at, hi), (at - 0.12, hi), (at + 0.12, hi), gap, (at, q1), (at, lo), (at - 0.12, lo), (at + 0.12, lo)]);
                let name = &ctx.s.data.vars[v].name;
                let label = match over {
                    Some(o) if vars.len() > 1 => format!("{} {name}", ctx.s.data.display(o, set[0])),
                    Some(o) => ctx.s.data.display(o, set[0]),
                    None => name.clone(),
                };
                // a title that reads as a number would be taken for data
                let label =
                    if label.trim().parse::<f64>().is_ok() { over.map_or(label.clone(), |o| format!("{} = {label}", ctx.s.data.vars[o].name)) } else { label };
                layers.push(Layer::path("box", "", label, path));
                outside.extend(values.iter().filter(|v| **v < lo || **v > hi).map(|v| (at, *v)));
            }
        }
        if layers.is_empty() {
            continue;
        }
        if !outside.is_empty() {
            let (x, y) = outside.into_iter().unzip();
            layers.push(Layer::new("box", "", x, vec![("outside values".into(), y)], Mark::Points));
        }
        let mut panel = Panel::layers(heading, layers)?;
        panel.x_title = over.map_or_else(String::new, |o| title_of(ctx, o));
        panel.y_title = if let [v] = vars.as_slice() { title_of(ctx, *v) } else { String::new() };
        panels.push(panel);
    }
    emit(ctx, c, panels)
}

/// `graph bar|hbar|dot|pie (stat) varlist, over(group) over(group)`, `graph box`, `graph twoway`
pub fn graph(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let rest = rest.trim();
    let end = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
    let (kind, tail) = rest.split_at(end);
    if matches_abbrev(kind, "twoway", 2) {
        return twoway(ctx, "twoway", tail);
    }
    let c = &script::command("graph", tail)?;
    allow(c)?;
    let mut chart = match kind {
        "" => return Err("graph bar|hbar|box|pie|twoway".into()),
        "bar" => ChartKind::Column,
        "hbar" | "dot" => ChartKind::Bar,
        "pie" => ChartKind::Pie,
        "box" | "hbox" => return boxes(ctx, c, &c.body),
        other => return Err(format!("graph {other} is not supported (bar, hbar, dot, box, pie, twoway)")),
    };
    if c.has("stack", 5) {
        if chart != ChartKind::Column {
            return Err("stack is only for graph bar".into());
        }
        chart = ChartKind::StackedColumn;
    }
    // (stat) holds for the variables after it
    let mut stat = "mean".to_string();
    let mut wanted: Vec<(String, usize)> = Vec::new();
    for word in script::words(&c.body) {
        match word.strip_prefix('(').and_then(|w| w.strip_suffix(')')) {
            Some(s) => stat = s.trim().to_string(),
            None => wanted.extend(ctx.numeric_list(&word)?.into_iter().map(|v| (stat.clone(), v))),
        }
    }
    if wanted.is_empty() {
        return Err("graph needs variables".into());
    }
    let named: Vec<&str> = c.options.iter().filter(|o| matches_abbrev(&o.0, "over", 4)).filter_map(|o| o.1.as_deref()).collect();
    let over: Vec<usize> = named.iter().map(|o| ctx.s.data.index_of(o.split(',').next().unwrap_or(o).trim())).collect::<Result<_, _>>()?;
    if over.len() > 2 {
        return Err("at most two over() groups are drawn".into());
    }
    let mut all = ctx.selection(c)?;
    all.retain(|&i| over.iter().all(|&o| !ctx.column(o).is_missing(i)));
    let mut panels = Vec::new();
    for (heading, set) in panels_of(ctx, c)? {
        let rows = within(all.clone(), &set);
        // the last over() makes the groups along the axis; with one variable, the first the bars in each
        let sets = match over.last() {
            Some(&o) => groups(&ctx.s.data, &[o], &rows),
            None => vec![rows.clone()],
        };
        if sets.len() > 500 {
            return Err("too many groups to plot".into());
        }
        let inner = match over.as_slice() {
            [first, _] => {
                let mut distinct: Vec<usize> = groups(&ctx.s.data, &[*first], &rows).iter().filter_map(|g| g.first().copied()).collect();
                distinct.sort_by(|&a, &b| ctx.column(*first).compare(a, b));
                distinct.into_iter().map(|i| Some((*first, i))).collect()
            }
            _ => vec![None],
        };
        let label = |v: usize, i: usize| ctx.s.data.display(v, i);
        let mut titles = vec![Value::text(over.last().map_or_else(|| "group".to_string(), |&o| ctx.s.data.vars[o].name.clone()))];
        for (stat, v) in &wanted {
            let name = format!("({stat}) {}", ctx.s.data.vars[*v].name);
            titles.extend(inner.iter().map(|g| match g {
                Some((o, i)) if wanted.len() == 1 => Value::text(format!("{} {}", ctx.s.data.vars[*o].name, label(*o, *i))),
                Some((o, i)) => Value::text(format!("{name}, {}", label(*o, *i))),
                None => Value::text(name.clone()),
            }));
        }
        let mut table = vec![titles];
        for set in sets {
            let mut row = vec![Value::text(over.last().zip(set.first()).map_or_else(|| "all".to_string(), |(&o, &i)| label(o, i)))];
            for (stat, v) in &wanted {
                let x = ctx.s.data.vars[*v].numbers()?;
                for g in &inner {
                    let member = |i: &&usize| g.is_none_or(|(o, first)| ctx.column(o).compare(**i, first).is_eq());
                    let values = sorted_present(set.iter().filter(member).map(|&i| x[i]));
                    // a group nobody is in has no bar
                    row.push(if values.is_empty() { Value::Empty } else { number_value(statistic(stat, &values)?) });
                }
            }
            table.push(row);
        }
        let same = wanted.iter().all(|w| w.0 == wanted[0].0);
        let names: Vec<&str> = wanted.iter().map(|w| ctx.s.data.vars[w.1].name.as_str()).collect();
        let title = if !heading.is_empty() {
            heading
        } else if same {
            format!("{} of {}", wanted[0].0, names.join(", "))
        } else {
            wanted.iter().zip(&names).map(|(w, n)| format!("{} of {n}", w.0)).collect::<Vec<_>>().join(", ")
        };
        let mut panel = Panel::table(chart, title, table);
        panel.x_title = over.last().map_or_else(String::new, |&o| title_of(ctx, o));
        panel.colors = layer_color(c, Mark::Line).filter(|_| chart != ChartKind::Pie).map_or_else(Vec::new, |c| vec![Some(c)]);
        panels.push(panel);
    }
    emit(ctx, c, panels)
}
