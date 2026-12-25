//! Statistics of windows and ranks, special matrices, number systems and other functions that came
//! after the rest.

use super::data::{self, median, percentile, slices, sorted, statistic, told, variance, without_nan};
use super::{arg, like, matrix, one, reals, scalar, text_arg, Handled, Outputs};
use crate::interp::Interp;
use crate::value::{check_size, CellArray, Class, MValue, Matrix};
use aegis_stem::{calculus, special};

/// A result of the same kind as `m`, so that the largest of some dates is a date.
fn kept(m: &Matrix, rows: usize, cols: usize, re: Vec<f64>) -> MValue {
    MValue::Num(Matrix { class: m.class, ..Matrix::new(rows, cols, re) })
}

/// The value after the option `word`.
fn value_after<'a>(args: &'a [MValue], word: &str) -> Option<&'a MValue> {
    args.windows(2).skip(1).find(|p| p[0].is_char() && p[0].to_text().is_ok_and(|t| t.eq_ignore_ascii_case(word))).map(|p| &p[1])
}

/// `movmean(x, k)`, `movmax(x, [before after])` and their relatives.
fn moving(name: &str, args: &[MValue]) -> Outputs {
    let m = matrix(args, 0)?;
    let window = matrix(args, 1)?;
    let (before, after) = match window.re[..] {
        [k] if k >= 1.0 && k.fract() == 0.0 => ((k / 2.0).floor() as usize, ((k - 1.0) / 2.0).floor() as usize),
        [b, a] if b >= 0.0 && a >= 0.0 && b.fract() == 0.0 && a.fract() == 0.0 => (b as usize, a as usize),
        _ => return Err(format!("{name}: the window is a whole number or [before after]")),
    };
    let skip = data::omit_nan(args);
    let ends = value_after(args, "endpoints");
    let constant = ends.filter(|e| !e.is_char()).map(MValue::to_scalar).transpose()?;
    let ends = match ends.filter(|e| e.is_char()) {
        Some(e) => e.to_text()?.to_ascii_lowercase(),
        None => "shrink".into(),
    };
    let dim = match args.get(2).filter(|v| !v.is_char()) {
        Some(_) => data::dimension(m, args, 2)?,
        None => data::dimension(m, args, args.len())?,
    };
    let f = |v: &[f64]| -> f64 {
        let v = if skip { without_nan(v) } else { v.to_vec() };
        let sum = || v.iter().sum::<f64>();
        match name {
            "movsum" => sum(),
            "movprod" => v.iter().product(),
            _ if v.is_empty() => f64::NAN,
            "movmean" => sum() / v.len() as f64,
            _ if v.iter().any(|x| x.is_nan()) => f64::NAN,
            "movmax" => v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            "movmin" => v.iter().copied().fold(f64::INFINITY, f64::min),
            "movmedian" => median(&v),
            "movmad" => {
                let mid = median(&v);
                median(&v.iter().map(|x| (x - mid).abs()).collect::<Vec<_>>())
            }
            "movstd" => variance(&v, false).sqrt(),
            _ => variance(&v, false),
        }
    };
    if (before + after + 1) as u64 * m.len() as u64 > 200_000_000 {
        return Err(format!("{name}: the window is too long for this much data"));
    }
    let discard = ends == "discard";
    let mut out = m.re.clone();
    let mut short: Vec<Vec<f64>> = Vec::new();
    for s in slices(m, dim).2 {
        let v: Vec<f64> = s.iter().map(|&i| m.re[i]).collect();
        let n = v.len();
        let mut kept = Vec::new();
        for i in 0..n {
            let (lo, hi) = (i.saturating_sub(before), (i + after).min(n - 1));
            let whole = i >= before && i + after < n;
            let y = match (whole, ends.as_str(), constant) {
                (false, _, Some(c)) => {
                    // the constant stands where there is no data
                    let missing = before + after + 1 - (hi + 1 - lo);
                    f(&v[lo..=hi].iter().copied().chain(std::iter::repeat_n(c, missing)).collect::<Vec<_>>())
                }
                (false, "fill", _) => f64::NAN,
                _ => f(&v[lo..=hi]),
            };
            out[s[i]] = y;
            if whole {
                kept.push(y);
            }
        }
        short.push(kept);
    }
    if !discard {
        return one(like(m, out));
    }
    let n = short.first().map_or(0, Vec::len);
    one(if dim == 2 { Matrix::from_row_major(short.len(), n, &short.concat()) } else { Matrix::new(n, short.len(), short.concat()) })
}

/// The `k` largest or smallest values of each slice, in order, and where they were.
fn first_k(args: &[MValue], largest: bool, nargout: usize) -> Outputs {
    let m = matrix(args, 0)?;
    let k = arg(args, 1)?.to_count()?;
    let dim = data::dimension(m, args, 2)?;
    if dim > 2 {
        return Err("the dimension must be 1 or 2".into());
    }
    let sl = slices(m, dim).2;
    let n = k.min(sl.first().map_or(0, Vec::len));
    let (mut values, mut places) = (Vec::new(), Vec::new());
    for s in &sl {
        let mut idx: Vec<usize> = (0..s.len()).collect();
        // missing values come last either way
        idx.sort_by(|&i, &j| {
            let (x, y) = (m.re[s[i]], m.re[s[j]]);
            let o = if largest { y.partial_cmp(&x) } else { x.partial_cmp(&y) };
            o.unwrap_or_else(|| x.is_nan().cmp(&y.is_nan()))
        });
        values.extend(idx[..n].iter().map(|&i| m.re[s[i]]));
        places.extend(idx[..n].iter().map(|&i| (i + 1) as f64));
    }
    let shape = |v: Vec<f64>| if dim == 2 { Matrix::from_row_major(sl.len(), n, &v) } else { Matrix::new(n, sl.len(), v) };
    let mut out = vec![MValue::Num(Matrix { class: m.class, ..shape(values) })];
    if nargout > 1 {
        out.push(shape(places).into());
    }
    Ok(out)
}

fn discretize(args: &[MValue]) -> Outputs {
    let m = matrix(args, 0)?;
    let edges = reals(args, 1)?;
    if edges.len() < 2 {
        return Err("discretize: give the edges of the bins, such as [0 10 20]".into());
    }
    if edges.windows(2).any(|w| !(w[1] > w[0])) {
        return Err("bin edges must increase".into());
    }
    let right = value_after(args, "includededge").map(MValue::to_text).transpose()?.is_some_and(|t| t.eq_ignore_ascii_case("right"));
    let bins = edges.len() - 1;
    let find = |x: f64| -> Option<usize> {
        if x.is_nan() || x < edges[0] || x > edges[bins] {
            return None;
        }
        let k = if right { edges.partition_point(|&e| e < x) } else { edges.partition_point(|&e| e <= x) };
        Some(k.clamp(1, bins) - 1)
    };
    // the bins may have values of their own instead of numbers
    let names = args.get(2).filter(|v| !v.is_text());
    if told(args, "categorical") {
        return Err("discretize: 'categorical' is not supported; give the names as a cell array".into());
    }
    match names {
        None => one(like(m, m.re.iter().map(|&x| find(x).map_or(f64::NAN, |k| (k + 1) as f64)).collect())),
        Some(v) if v.numel() != bins => Err(format!("discretize: {} values for {bins} bins", v.numel())),
        Some(MValue::Cell(c)) => {
            let data = m.re.iter().map(|&x| find(x).map_or_else(MValue::empty, |k| c.data[k].clone())).collect();
            Ok(vec![MValue::Cell(CellArray { rows: m.rows, cols: m.cols, data })])
        }
        Some(v) => {
            let v = v.num()?;
            one(like(m, m.re.iter().map(|&x| find(x).map_or(f64::NAN, |k| v.re[k])).collect()))
        }
    }
}

/// Which values lie far from the rest, for each slice.
fn outliers(args: &[MValue]) -> Result<Matrix, String> {
    let m = matrix(args, 0)?;
    let method = args.iter().skip(1).filter(|a| a.is_char()).map(MValue::to_text).next().transpose()?.map_or("median".to_string(), |t| t.to_ascii_lowercase());
    let factor = value_after(args, "thresholdfactor").map(MValue::to_scalar).transpose()?;
    let method = if method == "thresholdfactor" { "median".to_string() } else { method };
    let mut out = vec![0.0; m.len()];
    for s in slices(m, data::dimension(m, args, args.len())?).2 {
        let v = without_nan(&s.iter().map(|&i| m.re[i]).collect::<Vec<_>>());
        if v.is_empty() {
            continue;
        }
        let (lo, hi) = match method.as_str() {
            "mean" => {
                let (mean, sd) = (v.iter().sum::<f64>() / v.len() as f64, variance(&v, false).sqrt());
                (mean - factor.unwrap_or(3.0) * sd, mean + factor.unwrap_or(3.0) * sd)
            }
            "quartiles" => {
                let o = sorted(&v);
                let (a, b) = (percentile(&o, 25.0), percentile(&o, 75.0));
                (a - factor.unwrap_or(1.5) * (b - a), b + factor.unwrap_or(1.5) * (b - a))
            }
            _ => {
                let mid = median(&v);
                // the median distance, scaled to a standard deviation
                let scale = 1.482_602_218_505_602 * median(&v.iter().map(|x| (x - mid).abs()).collect::<Vec<_>>());
                (mid - factor.unwrap_or(3.0) * scale, mid + factor.unwrap_or(3.0) * scale)
            }
        };
        for &i in &s {
            out[i] = f64::from(u8::from(m.re[i] < lo || m.re[i] > hi));
        }
    }
    Ok(like(m, out).into_logical())
}

/// The integral of `f(x1, x2, ...)`; every limit after the first pair may be a function of the ones before.
fn nested(it: &mut Interp, f: &MValue, limits: &[MValue], at: &[f64], tol: f64) -> Result<f64, String> {
    let level = at.len();
    if level * 2 == limits.len() {
        return it.apply(f, at.iter().map(|&x| MValue::scalar(x)).collect())?.to_scalar();
    }
    let mut limit = |v: &MValue| match v {
        MValue::Func(_) => it.apply(v, at.iter().map(|&x| MValue::scalar(x)).collect())?.to_scalar(),
        other => other.to_scalar(),
    };
    let (a, b) = (limit(&limits[level * 2])?, limit(&limits[level * 2 + 1])?);
    let mut failure = None;
    let result = calculus::integrate(
        |x| {
            if failure.is_some() {
                return f64::NAN;
            }
            let mut point = at.to_vec();
            point.push(x);
            nested(it, f, limits, &point, tol / 10.0).unwrap_or_else(|e| {
                failure = Some(e);
                f64::NAN
            })
        },
        a,
        b,
        tol,
    );
    match failure {
        Some(e) => Err(e),
        None => Ok(result?.value),
    }
}

/// Whole numbers in bases 2 to 36.
fn in_base(mut v: u64, base: u64, width: usize) -> String {
    let mut out = Vec::new();
    while v > 0 || out.is_empty() {
        out.push(char::from_digit((v % base) as u32, base as u32).unwrap_or('0').to_ascii_uppercase());
        v /= base;
    }
    while out.len() < width {
        out.push('0');
    }
    out.iter().rev().collect()
}

/// Piecewise cubic interpolation that keeps the shape (Fritsch and Carlson): the slopes at the points.
pub(super) fn pchip_slopes(x: &[f64], y: &[f64]) -> Vec<f64> {
    let n = x.len();
    let h: Vec<f64> = x.windows(2).map(|w| w[1] - w[0]).collect();
    let d: Vec<f64> = (0..n - 1).map(|i| (y[i + 1] - y[i]) / h[i]).collect();
    if n == 2 {
        return vec![d[0]; 2];
    }
    let mut out = vec![0.0; n];
    for k in 1..n - 1 {
        if d[k - 1] * d[k] > 0.0 {
            let (a, b) = (2.0 * h[k] + h[k - 1], h[k] + 2.0 * h[k - 1]);
            out[k] = (a + b) / (a / d[k - 1] + b / d[k]);
        }
    }
    let end = |h0: f64, h1: f64, d0: f64, d1: f64| {
        let s = ((2.0 * h0 + h1) * d0 - h0 * d1) / (h0 + h1);
        if s * d0 <= 0.0 {
            0.0
        } else if d0 * d1 <= 0.0 && s.abs() > 3.0 * d0.abs() {
            3.0 * d0
        } else {
            s
        }
    };
    out[0] = end(h[0], h[1], d[0], d[1]);
    out[n - 1] = end(h[n - 2], h[n - 3], d[n - 2], d[n - 3]);
    out
}

fn square_from(n: usize, f: impl Fn(usize, usize) -> f64) -> Outputs {
    check_size(n, n)?;
    one(Matrix::new(n, n, (0..n * n).map(|i| f(i % n, i / n)).collect()))
}

/// A text function of one text or of each text of a cell array.
fn each_text(v: &MValue, f: &dyn Fn(&str) -> String) -> Outputs {
    match v {
        MValue::Cell(c) => {
            let data = c.data.iter().map(|x| x.to_text().map(|t| MValue::string(&f(&t)))).collect::<Result<_, _>>()?;
            Ok(vec![MValue::Cell(CellArray { rows: c.rows, cols: c.cols, data })])
        }
        other => one(Matrix::string(&f(&other.to_text()?))),
    }
}

pub fn call(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    Some(match name {
        // ---- statistics ----
        "movmean" | "movsum" | "movmax" | "movmin" | "movmedian" | "movstd" | "movvar" | "movprod" | "movmad" => moving(name, args),
        "iqr" => statistic(args, 1, |v| {
            let s = sorted(&without_nan(v));
            percentile(&s, 75.0) - percentile(&s, 25.0)
        }),
        "geomean" => statistic(args, 1, |v| (v.iter().map(|x| x.ln()).sum::<f64>() / v.len() as f64).exp()),
        "harmmean" => statistic(args, 1, |v| v.len() as f64 / v.iter().map(|x| 1.0 / x).sum::<f64>()),
        "mad" => {
            let middle = args.get(1).is_some_and(|a| !a.is_empty() && a.to_scalar() == Ok(1.0));
            statistic(args, 2, |v| {
                let v = without_nan(v);
                let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
                let centre = if middle { median(&v) } else { mean(&v) };
                let far: Vec<f64> = v.iter().map(|x| (x - centre).abs()).collect();
                if middle {
                    median(&far)
                } else {
                    mean(&far)
                }
            })
        }
        "trimmean" => (|| {
            let percent = scalar(args, 1)?;
            if !(0.0..100.0).contains(&percent) {
                return Err("trimmean: the percentage must be from 0 to below 100".into());
            }
            statistic(args, 2, |v| {
                let s = sorted(&without_nan(v));
                // half a value is not cut off
                let k = (s.len() as f64 * percent / 200.0 - 0.5).ceil().max(0.0) as usize;
                let inner = &s[k.min(s.len())..s.len().saturating_sub(k).max(k.min(s.len()))];
                inner.iter().sum::<f64>() / inner.len() as f64
            })
        })(),
        "bounds" => (|| {
            let low = data::call(it, "min", &with_empty(args), 1).unwrap_or_else(|| Err("internal: min".into()))?;
            let high = data::call(it, "max", &with_empty(args), 1).unwrap_or_else(|| Err("internal: max".into()))?;
            let class = matrix(args, 0)?.class;
            Ok(low
                .into_iter()
                .take(1)
                .chain(high.into_iter().take(1))
                .map(|v| if let MValue::Num(m) = v { MValue::Num(Matrix { class, ..m }) } else { v })
                .collect())
        })(),
        "maxk" | "mink" => first_k(args, name == "maxk", nargout),
        "topkrows" => (|| {
            let k = arg(args, 1)?.to_count()?;
            let m = matrix(args, 0)?;
            let by = args.get(2).filter(|a| !a.is_char()).cloned().unwrap_or_else(|| Matrix::row((1..=m.cols).map(|c| c as f64).collect()).into());
            let order = if told(args, "ascend") { "ascend" } else { "descend" };
            let sorted = data::sortrows(&[args[0].clone(), by, MValue::string(order)], 2)?;
            let (all, place) = (sorted[0].num()?, sorted[1].num()?);
            let n = k.min(all.rows);
            let rows: Vec<f64> = (0..all.cols).flat_map(|c| all.re[c * all.rows..c * all.rows + n].to_vec()).collect();
            Ok(vec![kept(m, n, all.cols, rows), Matrix::column(place.re[..n].to_vec()).into()])
        })(),
        "vecnorm" => (|| {
            let m = matrix(args, 0)?;
            let p = match args.get(1) {
                Some(v) if v.is_char() => f64::INFINITY,
                Some(v) if !v.is_empty() => v.to_scalar()?,
                _ => 2.0,
            };
            let dim = data::dimension(m, args, 2)?;
            one(data::reduce(m, dim, |v| {
                if p.is_infinite() {
                    v.iter().fold(0.0, |a: f64, x| a.max(x.abs()))
                } else {
                    v.iter().map(|x| x.abs().powf(p)).sum::<f64>().powf(1.0 / p)
                }
            })?)
        })(),
        "rescale" => (|| {
            let m = matrix(args, 0)?;
            let (lo, hi) = if args.len() > 1 { (scalar(args, 1)?, scalar(args, 2)?) } else { (0.0, 1.0) };
            let s = sorted(&without_nan(&m.re));
            let (min, max) = (s.first().copied().unwrap_or(0.0), s.last().copied().unwrap_or(0.0));
            one(like(m, m.re.iter().map(|&x| if max > min { lo + (x - min) / (max - min) * (hi - lo) } else { lo }).collect()))
        })(),
        "discretize" => discretize(args),
        "isoutlier" => outliers(args).and_then(one),
        "rmoutliers" => (|| {
            let m = matrix(args, 0)?;
            let far = outliers(args)?;
            if m.rows > 1 && m.cols > 1 {
                // a row goes as soon as one of its values is far off
                let rows: Vec<usize> = (0..m.rows).filter(|&r| !(0..m.cols).any(|c| far.at(r, c) != 0.0)).collect();
                let re = (0..m.cols).flat_map(|c| rows.iter().map(move |&r| (r, c))).map(|(r, c)| m.at(r, c)).collect();
                return one(Matrix::new(rows.len(), m.cols, re));
            }
            let v: Vec<f64> = m.re.iter().zip(&far.re).filter(|p| *p.1 == 0.0).map(|p| *p.0).collect();
            one(if m.rows == 1 { Matrix::row(v) } else { Matrix::column(v) })
        })(),
        "standardizeMissing" => (|| {
            let codes = arg(args, 1)?;
            match arg(args, 0)? {
                MValue::Cell(c) => {
                    let gone = data::keys_of(codes)?;
                    let data =
                        c.data.iter().map(|x| if x.to_text().is_ok_and(|t| gone.contains(&data::Key::Text(t))) { MValue::string("") } else { x.clone() });
                    Ok(vec![MValue::Cell(CellArray { rows: c.rows, cols: c.cols, data: data.collect() })])
                }
                v => {
                    let (m, codes) = (v.num()?, codes.num()?);
                    one(like(m, m.re.iter().map(|x| if codes.re.contains(x) { f64::NAN } else { *x }).collect()))
                }
            }
        })(),
        "issorted" => (|| {
            let v = arg(args, 0)?;
            let rows = told(args, "rows");
            let keys: Vec<data::Key> = match v {
                MValue::Num(m) if rows => (0..m.rows).map(|r| data::Key::Row((0..m.cols).map(|c| m.at(r, c)).collect())).collect(),
                MValue::Num(m) if m.rows > 1 && m.cols > 1 => {
                    // each column by itself
                    let flags: Vec<f64> = (0..m.cols)
                        .map(|c| {
                            let mut column = args.to_vec();
                            column[0] = Matrix::column(m.re[c * m.rows..(c + 1) * m.rows].to_vec()).into();
                            call(it, name, &column, 1).unwrap_or_else(|| Err("internal: issorted".into()))?[0].to_scalar()
                        })
                        .collect::<Result<_, String>>()?;
                    return one(Matrix::boolean(flags.iter().all(|f| *f != 0.0)));
                }
                MValue::Num(m) => m.re.iter().map(|&x| data::Key::Num(x)).collect(),
                other => data::keys_of(other)?,
            };
            let steps: Vec<std::cmp::Ordering> = keys.windows(2).map(|w| data::order(&w[0], &w[1])).collect();
            let rises = steps.iter().all(|o| o.is_le());
            let falls = steps.iter().all(|o| o.is_ge());
            let strict = steps.iter().all(|o| o.is_ne());
            let word = args.iter().skip(1).filter_map(|a| a.to_text().ok()).map(|t| t.to_ascii_lowercase()).find(|t| t != "rows").unwrap_or_default();
            one(Matrix::boolean(match word.as_str() {
                "descend" => falls,
                "strictascend" => rises && strict,
                "strictdescend" => falls && strict,
                "monotonic" => rises || falls,
                "strictmonotonic" => (rises || falls) && strict,
                _ => rises,
            }))
        })(),

        // ---- numbers ----
        "beta" | "betaln" => (|| {
            let (a, b) = (matrix(args, 0)?, matrix(args, 1)?);
            let mut out = Vec::new();
            let (r, c) = crate::ops::broadcast(a, b, |i, j| {
                let v = special::ln_gamma(a.re[i]) + special::ln_gamma(b.re[j]) - special::ln_gamma(a.re[i] + b.re[j]);
                out.push(if name == "beta" { v.exp() } else { v });
            })?;
            one(Matrix::new(r, c, out))
        })(),
        "gammainc" => (|| {
            let (x, a) = (matrix(args, 0)?, matrix(args, 1)?);
            let upper = told(args, "upper");
            let mut out = Vec::new();
            let (r, c) = crate::ops::broadcast(x, a, |i, j| {
                let (x, a) = (x.re[i], a.re[j]);
                out.push(if !(x >= 0.0 && a > 0.0) {
                    f64::NAN
                } else if upper {
                    special::gamma_q(a, x)
                } else {
                    special::gamma_p(a, x)
                });
            })?;
            one(Matrix::new(r, c, out))
        })(),
        "betainc" => (|| {
            let (a, b) = (scalar(args, 1)?, scalar(args, 2)?);
            let upper = told(args, "upper");
            let x = matrix(args, 0)?;
            if x.re.iter().any(|x| !(0.0..=1.0).contains(x)) || !(a > 0.0 && b > 0.0) {
                return Err("betainc needs x from 0 to 1 and positive parameters".into());
            }
            one(like(x, x.re.iter().map(|&x| if upper { special::beta_inc(b, a, 1.0 - x) } else { special::beta_inc(a, b, x) }).collect()))
        })(),
        "factor" => (|| {
            let n = scalar(args, 0)?;
            if !(0.0..=1e15).contains(&n) || n.fract() != 0.0 {
                return Err("factor needs a whole number from 0 to 1e15".into());
            }
            let mut n = n as u64;
            let mut out = Vec::new();
            let mut d = 2u64;
            while d * d <= n {
                while n.is_multiple_of(d) {
                    out.push(d as f64);
                    n /= d;
                }
                d += if d == 2 { 1 } else { 2 };
            }
            if n > 1 || out.is_empty() {
                out.push(n as f64);
            }
            one(Matrix::row(out))
        })(),
        "missing" => one(Matrix::scalar(f64::NAN)),
        "nonzeros" => reals(args, 0).and_then(|v| one(Matrix::column(v.into_iter().filter(|x| *x != 0.0).collect()))),
        "integral2" | "dblquad" | "integral3" | "triplequad" => (|| {
            let f = arg(args, 0)?.clone();
            let n = if matches!(name, "integral2" | "dblquad") { 4 } else { 6 };
            if args.len() <= n {
                return Err(format!("{name} needs a function and {n} limits"));
            }
            one(Matrix::scalar(nested(it, &f, &args[1..=n], &[], if n == 4 { 1e-9 } else { 1e-7 })?))
        })(),

        // ---- matrices ----
        "toeplitz" => (|| {
            let c = reals(args, 0)?;
            let r = if args.len() > 1 { reals(args, 1)? } else { c.clone() };
            check_size(c.len(), r.len())?;
            let re = (0..r.len()).flat_map(|j| (0..c.len()).map(move |i| (i, j))).map(|(i, j)| if i >= j { c[i - j] } else { r[j - i] }).collect();
            one(Matrix::new(c.len(), r.len(), re))
        })(),
        "hankel" => (|| {
            let c = reals(args, 0)?;
            let r = if args.len() > 1 { reals(args, 1)? } else { vec![0.0; c.len()] };
            check_size(c.len(), r.len())?;
            let re = (0..r.len()).flat_map(|j| (0..c.len()).map(move |i| i + j)).map(|k| if k < c.len() { c[k] } else { r[k + 1 - c.len()] }).collect();
            one(Matrix::new(c.len(), r.len(), re))
        })(),
        "vander" => reals(args, 0).and_then(|v| square_from(v.len(), |r, c| v[r].powi((v.len() - 1 - c) as i32))),
        "hilb" => arg(args, 0).and_then(MValue::to_count).and_then(|n| square_from(n, |r, c| 1.0 / (r + c + 1) as f64)),
        "invhilb" => (|| {
            let n = arg(args, 0)?.to_count()?;
            if n > 15 {
                return Err("invhilb is exact up to 15".into());
            }
            let choose = |n: usize, k: usize| (0..k).fold(1.0, |a, i| a * (n - i) as f64 / (i + 1) as f64).round();
            square_from(n, |r, c| {
                let (i, j) = (r + 1, c + 1);
                let sign = if (i + j) % 2 == 0 { 1.0 } else { -1.0 };
                sign * (i + j - 1) as f64 * choose(n + i - 1, n - j) * choose(n + j - 1, n - i) * choose(i + j - 2, i - 1).powi(2)
            })
        })(),
        "compan" => reals(args, 0).and_then(|p| {
            if p.len() < 2 || p[0] == 0.0 {
                return Err("compan needs a polynomial with a non-zero leading coefficient".into());
            }
            square_from(p.len() - 1, |r, c| if r == 0 { -p[c + 1] / p[0] } else { f64::from(u8::from(r == c + 1)) })
        }),
        "blkdiag" => (|| {
            let blocks: Vec<&Matrix> = args.iter().map(MValue::num).collect::<Result<_, _>>()?;
            let (rows, cols) = blocks.iter().fold((0, 0), |a, b| (a.0 + b.rows, a.1 + b.cols));
            let mut out = Matrix::filled(rows, cols, 0.0)?;
            let (mut r0, mut c0) = (0, 0);
            for b in blocks {
                for c in 0..b.cols {
                    out.re[(c0 + c) * rows + r0..(c0 + c) * rows + r0 + b.rows].copy_from_slice(&b.re[c * b.rows..(c + 1) * b.rows]);
                }
                r0 += b.rows;
                c0 += b.cols;
            }
            one(out)
        })(),
        "issymmetric" => (|| {
            let m = matrix(args, 0)?;
            let sign = if told(args, "skew") { -1.0 } else { 1.0 };
            one(Matrix::boolean(m.rows == m.cols && (0..m.rows).all(|r| (0..m.cols).all(|c| m.at(r, c) == sign * m.at(c, r)))))
        })(),

        // ---- text ----
        "strtok" => (|| {
            let marks: Vec<char> = match args.get(1) {
                Some(m) => super::text::unescape(&m.to_text()?).chars().collect(),
                None => vec![' ', '\t', '\n', '\r', '\u{b}', '\u{c}', '\0'],
            };
            let cut = |s: &str| {
                let t = s.trim_start_matches(&marks[..]);
                let end = t.find(&marks[..]).unwrap_or(t.len());
                (t[..end].to_string(), t[end..].to_string())
            };
            let v = arg(args, 0)?;
            let mut out = each_text(v, &|s| cut(s).0)?;
            out.extend(each_text(v, &|s| cut(s).1)?);
            Ok(out)
        })(),
        "strjust" => (|| {
            let side = args.get(1).map_or(Ok("right".to_string()), MValue::to_text)?;
            if !matches!(side.as_str(), "right" | "left" | "center") {
                return Err(format!("strjust: '{side}' is not left, center or right"));
            }
            each_text(arg(args, 0)?, &|s| {
                let inner = s.trim_matches(' ');
                let room = s.chars().count() - inner.chars().count();
                let left = match side.as_str() {
                    "right" => room,
                    "left" => 0,
                    _ => room / 2,
                };
                format!("{}{inner}{}", " ".repeat(left), " ".repeat(room - left))
            })
        })(),
        "dec2base" => (|| {
            let (v, base) = (matrix(args, 0)?, scalar(args, 1)?);
            let width = args.get(2).map_or(Ok(0), MValue::to_count)?.min(1000);
            if !(2.0..=36.0).contains(&base) || base.fract() != 0.0 || v.re.iter().any(|x| !(0.0..=9_007_199_254_740_992.0).contains(x) || x.fract() != 0.0) {
                return Err("dec2base needs whole numbers of at least 0 and a base from 2 to 36".into());
            }
            // one row of characters for each number, all of the same width
            let wide = v.re.iter().map(|&x| in_base(x as u64, base as u64, width).len()).max().unwrap_or(0);
            let rows: Vec<f64> = v.re.iter().flat_map(|&x| in_base(x as u64, base as u64, wide).into_bytes()).map(f64::from).collect();
            one(Matrix { class: Class::Char, ..Matrix::from_row_major(v.len(), wide, &rows) })
        })(),
        "base2dec" => (|| {
            let (s, base) = (text_arg(args, 0)?, scalar(args, 1)?);
            if !(2.0..=36.0).contains(&base) || base.fract() != 0.0 {
                return Err("base2dec needs a base from 2 to 36".into());
            }
            let v = u64::from_str_radix(s.trim(), base as u32).map_err(|_| format!("base2dec: '{s}' is not a number in base {base}"))?;
            one(Matrix::scalar(v as f64))
        })(),
        "validatestring" => (|| {
            let given = text_arg(args, 0)?;
            let MValue::Cell(list) = arg(args, 1)? else { return Err("validatestring needs a cell array of the valid texts".into()) };
            let valid: Vec<String> = list.data.iter().map(MValue::to_text).collect::<Result<_, _>>()?;
            let low = given.to_lowercase();
            let hits: Vec<&String> = valid.iter().filter(|v| v.to_lowercase().starts_with(&low)).collect();
            // the whole word counts even when another one begins with it; otherwise the shortest of a family
            let exact = hits.iter().find(|v| v.to_lowercase() == low).copied();
            let shortest = hits.iter().min_by_key(|v| v.len()).copied().filter(|s| hits.iter().all(|h| h.to_lowercase().starts_with(&s.to_lowercase())));
            match exact.or(shortest).filter(|_| !given.is_empty()) {
                Some(v) => one(Matrix::string(v)),
                None => Err(format!("expected one of these texts: {}; got '{given}'", valid.join(", "))),
            }
        })(),
        _ => return None,
    })
}

/// `bounds(x, dim, options)` as `min(x, [], dim, options)`.
fn with_empty(args: &[MValue]) -> Vec<MValue> {
    let mut out = args.to_vec();
    out.insert(1.min(out.len()), MValue::empty());
    out
}
