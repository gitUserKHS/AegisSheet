//! Reductions along a dimension, statistics, sorting, searching and set operations.

use super::{arg, like, matrix, one, reals, scalar, Handled, Outputs};
use crate::interp::Interp;
use crate::value::{CellArray, Class, MValue, Matrix};
use crate::{strings, time};
use aegis_stem::stats;
use num_complex::Complex64;

/// The dimension a reduction works along: the given one, else the first non-singleton.
fn dimension(m: &Matrix, args: &[MValue], at: usize) -> Result<usize, String> {
    match args.get(at) {
        Some(v) if !v.is_empty() && !v.is_char() => match v.to_count()? {
            0 => Err("dimension must be a positive integer".into()),
            d => Ok(d),
        },
        _ => Ok(if m.rows == 1 { 2 } else { 1 }),
    }
}

// Reserve dimension zero for reductions over all elements in column-major order.
fn reduction_dimension(m: &Matrix, args: &[MValue], at: usize) -> Result<usize, String> {
    if let Some(v) = args.get(at).filter(|v| v.is_char()) {
        match v.to_text()?.to_ascii_lowercase().as_str() {
            "all" => return Ok(0),
            "omitnan" | "includenan" => {}
            _ => return Err("unsupported reduction option".into()),
        }
    }
    dimension(m, args, at)
}

/// Output shape and the element indices of each slice along `dim`.
fn slices(m: &Matrix, dim: usize) -> (usize, usize, Vec<Vec<usize>>) {
    match dim {
        0 => (1, 1, vec![(0..m.len()).collect()]),
        1 => {
            // sum([]) is 0, not an empty row
            if m.rows == 0 && m.cols == 0 {
                return (1, 1, vec![Vec::new()]);
            }
            (1, m.cols, (0..m.cols).map(|c| (0..m.rows).map(|r| c * m.rows + r).collect()).collect())
        }
        2 => (m.rows, 1, (0..m.rows).map(|r| (0..m.cols).map(|c| c * m.rows + r).collect()).collect()),
        _ => (m.rows, m.cols, (0..m.len()).map(|i| vec![i]).collect()),
    }
}

fn reduce(m: &Matrix, dim: usize, f: impl Fn(&[f64]) -> f64) -> Result<Matrix, String> {
    if m.is_complex() {
        return Err("this function needs real input".into());
    }
    let (r, c, sl) = slices(m, dim);
    let out = sl.iter().map(|s| f(&s.iter().map(|&i| m.re[i]).collect::<Vec<_>>())).collect();
    Ok(Matrix::new(r, c, out))
}

fn reduce_complex(m: &Matrix, dim: usize, f: impl Fn(&[Complex64]) -> Complex64) -> Matrix {
    let (r, c, sl) = slices(m, dim);
    let out = sl.iter().map(|s| f(&s.iter().map(|&i| m.z(i)).collect::<Vec<_>>())).collect();
    Matrix::from_complex(r, c, out)
}

/// `'omitnan'` anywhere after the first argument.
fn omit_nan(args: &[MValue]) -> bool {
    args.iter().skip(1).any(|a| a.is_char() && a.to_text().is_ok_and(|t| t.eq_ignore_ascii_case("omitnan")))
}

fn sorted(v: &[f64]) -> Vec<f64> {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s
}

pub fn median(v: &[f64]) -> f64 {
    if v.is_empty() || v.iter().any(|x| x.is_nan()) {
        return f64::NAN;
    }
    stats::percentile_sorted(&sorted(v), 0.5)
}

pub fn variance(v: &[f64], population: bool) -> f64 {
    let n = v.len();
    if n == 0 {
        return f64::NAN;
    }
    if n == 1 {
        return 0.0;
    }
    let mean = v.iter().sum::<f64>() / n as f64;
    v.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / if population { n as f64 } else { (n - 1) as f64 }
}

fn mode(v: &[f64]) -> f64 {
    let s = sorted(v);
    let mut best = (f64::NAN, 0usize);
    let mut i = 0;
    while i < s.len() {
        let mut j = i;
        while j < s.len() && s[j] == s[i] {
            j += 1;
        }
        if j - i > best.1 {
            best = (s[i], j - i);
        }
        i = j.max(i + 1);
    }
    best.0
}

/// MATLAB's percentile: sample k of n sits at 100*(k-0.5)/n, linear in between.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return f64::NAN;
    }
    let pos = p / 100.0 * n as f64 - 0.5;
    if pos <= 0.0 {
        return sorted[0];
    }
    if pos >= (n - 1) as f64 {
        return sorted[n - 1];
    }
    let k = pos.floor() as usize;
    sorted[k] + (pos - k as f64) * (sorted[k + 1] - sorted[k])
}

fn without_nan(v: &[f64]) -> Vec<f64> {
    v.iter().copied().filter(|x| !x.is_nan()).collect()
}

fn statistic(args: &[MValue], dim_at: usize, f: impl Fn(&[f64]) -> f64) -> Outputs {
    let m = matrix(args, 0)?;
    let dim = reduction_dimension(m, args, dim_at)?;
    let skip = omit_nan(args);
    one(reduce(m, dim, |v| if skip { f(&without_nan(v)) } else { f(v) })?)
}

/// Running value along `dim` (cumsum, cumprod).
fn cumulative(args: &[MValue], f: fn(f64, f64) -> f64) -> Outputs {
    let m = matrix(args, 0)?;
    if m.is_complex() {
        return Err("this function needs real input".into());
    }
    let dim = dimension(m, args, 1)?;
    let mut out = m.re.clone();
    let (_, _, sl) = slices(m, dim);
    for s in sl {
        for w in 1..s.len() {
            out[s[w]] = f(out[s[w - 1]], out[s[w]]);
        }
    }
    one(like(m, out))
}

fn extreme(it: &mut Interp, args: &[MValue], largest: bool, nargout: usize) -> Outputs {
    let a = matrix(args, 0)?;
    let better = move |x: f64, best: f64| !x.is_nan() && (best.is_nan() || if largest { x > best } else { x < best });
    // max(a, b): element-wise
    if args.len() >= 2 && !args[1].is_empty() {
        let b = matrix(args, 1)?;
        let mut out = Vec::new();
        let (r, c) = crate::ops::broadcast(a, b, |i, j| {
            let (x, y) = (a.re[i], b.re[j]);
            out.push(if better(y, x) { y } else { x });
        })?;
        return one(Matrix::new(r, c, out));
    }
    it.step()?;
    let dim = reduction_dimension(a, args, 2)?;
    if a.is_empty() {
        return Ok(vec![MValue::empty(), MValue::empty()]);
    }
    let (r, c, sl) = slices(a, dim);
    let mut values = Vec::with_capacity(sl.len());
    let mut positions = Vec::with_capacity(sl.len());
    for s in sl {
        let mut best = f64::NAN;
        let mut at = 0;
        for (k, &i) in s.iter().enumerate() {
            if better(a.re[i], best) {
                best = a.re[i];
                at = k;
            }
        }
        values.push(best);
        positions.push((at + 1) as f64);
    }
    let mut out: Vec<MValue> = vec![Matrix::new(r, c, values).into()];
    if nargout > 1 {
        out.push(Matrix::new(r, c, positions).into());
    }
    Ok(out)
}

/// Sorted distinct values of a numeric array or a cell array of text.
pub fn keys_of(v: &MValue) -> Result<Vec<Key>, String> {
    match v {
        MValue::Num(m) if m.class == Class::Char => Ok(vec![Key::Text(m.text())]),
        MValue::Num(m) => Ok(m.re.iter().map(|&x| Key::Num(x)).collect()),
        MValue::Cell(c) => c.data.iter().map(|x| x.to_text().map(Key::Text)).collect(),
        other => Err(format!("cannot compare a {}", other.class_name())),
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Key {
    Num(f64),
    Text(String),
}

pub fn order(a: &Key, b: &Key) -> std::cmp::Ordering {
    match (a, b) {
        (Key::Num(x), Key::Num(y)) => x.partial_cmp(y).unwrap_or_else(|| x.is_nan().cmp(&y.is_nan())),
        (Key::Text(x), Key::Text(y)) => x.cmp(y),
        (Key::Num(_), Key::Text(_)) => std::cmp::Ordering::Less,
        (Key::Text(_), Key::Num(_)) => std::cmp::Ordering::Greater,
    }
}

/// Values back as the same kind of array as `like`, as a column if `column`.
pub fn from_keys(keys: Vec<Key>, like: &MValue, column: bool) -> MValue {
    let n = keys.len();
    let (r, c) = if column { (n, usize::from(n > 0)) } else { (usize::from(n > 0), n) };
    match like {
        MValue::Cell(_) => MValue::Cell(CellArray {
            rows: r,
            cols: c,
            data: keys
                .into_iter()
                .map(|k| match k {
                    Key::Text(t) => MValue::string(&t),
                    Key::Num(x) => MValue::scalar(x),
                })
                .collect(),
        }),
        _ => {
            let values = keys.into_iter().map(|k| if let Key::Num(x) = k { x } else { f64::NAN }).collect();
            let class = like.num().map_or(Class::Double, |m| m.class);
            MValue::Num(Matrix { rows: r, cols: c, re: values, im: None, class })
        }
    }
}

fn column_shaped(v: &MValue) -> bool {
    let (r, c) = v.dims();
    c == 1 && r > 1 || r > 1 && c > 1
}

fn sort(args: &[MValue], nargout: usize) -> Outputs {
    let v = arg(args, 0)?;
    let descending = args.iter().skip(1).any(|a| a.is_char() && a.to_text().is_ok_and(|t| t.eq_ignore_ascii_case("descend")));
    if let MValue::Cell(_) = v {
        let keys = keys_of(v)?;
        let mut idx: Vec<usize> = (0..keys.len()).collect();
        idx.sort_by(|&i, &j| if descending { order(&keys[j], &keys[i]) } else { order(&keys[i], &keys[j]) });
        let (r, c) = v.dims();
        let MValue::Cell(a) = v else { return Err("internal: expected a cell".into()) };
        let data = idx.iter().map(|&i| a.data[i].clone()).collect();
        let mut out = vec![MValue::Cell(CellArray { rows: r, cols: c, data })];
        if nargout > 1 {
            out.push(Matrix::new(r, c, idx.iter().map(|&i| (i + 1) as f64).collect()).into());
        }
        return Ok(out);
    }
    let m = v.num()?;
    let dim = dimension(m, args, 1)?;
    let mut values = m.re.clone();
    let mut positions = vec![0.0; m.len()];
    let (_, _, sl) = slices(m, dim);
    for s in sl {
        if m.is_empty() {
            break;
        }
        let mut idx: Vec<usize> = (0..s.len()).collect();
        // NaN sorts as larger than everything
        let cmp = |x: f64, y: f64| x.partial_cmp(&y).unwrap_or_else(|| x.is_nan().cmp(&y.is_nan()));
        idx.sort_by(|&i, &j| {
            let (x, y) = (m.re[s[i]], m.re[s[j]]);
            if descending {
                cmp(y, x)
            } else {
                cmp(x, y)
            }
        });
        for (k, &i) in idx.iter().enumerate() {
            values[s[k]] = m.re[s[i]];
            positions[s[k]] = (i + 1) as f64;
        }
    }
    let mut out: Vec<MValue> = vec![Matrix { rows: m.rows, cols: m.cols, re: values, im: None, class: m.class }.into()];
    if nargout > 1 {
        out.push(like(m, positions).into());
    }
    Ok(out)
}

fn sortrows(args: &[MValue], nargout: usize) -> Outputs {
    let v = arg(args, 0)?;
    let (rows, cols) = v.dims();
    let mut by: Vec<(usize, bool)> = match args.get(1) {
        Some(a) => reals(args, 1)?.iter().map(|&c| (c.abs() as usize, c < 0.0)).collect::<Vec<_>>().into_iter().filter(|_| !a.is_empty()).collect(),
        None => (1..=cols).map(|c| (c, false)).collect(),
    };
    if by.iter().any(|b| b.0 == 0 || b.0 > cols) {
        return Err("sortrows: column number out of range".into());
    }
    if by.is_empty() {
        by = (1..=cols).map(|c| (c, false)).collect();
    }
    let cell_key = |x: &MValue| match x {
        MValue::Num(m) if m.class != Class::Char && m.is_scalar() => Key::Num(m.re[0]),
        other => other.to_text().map_or(Key::Num(f64::NAN), Key::Text),
    };
    let key = |r: usize, c: usize| match v {
        MValue::Cell(a) => cell_key(&a.data[c * rows + r]),
        MValue::Num(m) => Key::Num(m.re[c * rows + r]),
        _ => Key::Num(0.0),
    };
    let mut idx: Vec<usize> = (0..rows).collect();
    idx.sort_by(|&i, &j| {
        for &(c, desc) in &by {
            let o = order(&key(i, c - 1), &key(j, c - 1));
            let o = if desc { o.reverse() } else { o };
            if o != std::cmp::Ordering::Equal {
                return o;
            }
        }
        std::cmp::Ordering::Equal
    });
    let rows_index = crate::index::Index::List { pos: idx.clone(), rows, cols: 1, mask: false };
    let sorted = crate::index::index_value(v, &[rows_index, crate::index::Index::All])?;
    let mut out = vec![sorted];
    if nargout > 1 {
        out.push(Matrix::column(idx.iter().map(|&i| (i + 1) as f64).collect()).into());
    }
    Ok(out)
}

fn unique(args: &[MValue], nargout: usize) -> Outputs {
    let v = arg(args, 0)?;
    let keys = keys_of(v)?;
    let stable = args.iter().skip(1).any(|a| a.is_char() && a.to_text().is_ok_and(|t| t.eq_ignore_ascii_case("stable")));
    let mut idx: Vec<usize> = (0..keys.len()).collect();
    idx.sort_by(|&i, &j| order(&keys[i], &keys[j]));
    // groups of equal values, each remembered by its first occurrence
    let mut firsts: Vec<usize> = Vec::new();
    let mut group = vec![0usize; keys.len()];
    for (k, &i) in idx.iter().enumerate() {
        if k == 0 || order(&keys[idx[k - 1]], &keys[i]) != std::cmp::Ordering::Equal {
            firsts.push(i);
        }
        group[i] = firsts.len() - 1;
    }
    let mut perm: Vec<usize> = (0..firsts.len()).collect();
    if stable {
        perm.sort_by_key(|&g| firsts[g]);
    }
    let mut rank = vec![0usize; firsts.len()];
    for (new, &old) in perm.iter().enumerate() {
        rank[old] = new;
    }
    let values: Vec<Key> = perm.iter().map(|&g| keys[firsts[g]].clone()).collect();
    let column = column_shaped(v);
    let mut out = vec![from_keys(values, v, column)];
    if nargout > 1 {
        out.push(Matrix::column(perm.iter().map(|&g| (firsts[g] + 1) as f64).collect()).into());
    }
    if nargout > 2 {
        out.push(Matrix::column(group.iter().map(|&g| (rank[g] + 1) as f64).collect()).into());
    }
    Ok(out)
}

fn set_operation(name: &str, args: &[MValue]) -> Outputs {
    let a = arg(args, 0)?;
    let b = arg(args, 1)?;
    let ka = keys_of(a)?;
    let mut kb = keys_of(b)?;
    kb.sort_by(order);
    let contains = |k: &Key| kb.binary_search_by(|x| order(x, k)).is_ok();
    let mut out: Vec<Key> = match name {
        "intersect" => ka.iter().filter(|k| contains(k)).cloned().collect(),
        "setdiff" => ka.iter().filter(|k| !contains(k)).cloned().collect(),
        "union" => ka.iter().chain(kb.iter()).cloned().collect(),
        _ => {
            let mut sa = ka.clone();
            sa.sort_by(order);
            ka.iter().filter(|k| !contains(k)).chain(kb.iter().filter(|k| sa.binary_search_by(|x| order(x, k)).is_err())).cloned().collect()
        }
    };
    out.sort_by(order);
    out.dedup_by(|a, b| order(a, b) == std::cmp::Ordering::Equal);
    let column = column_shaped(a) && column_shaped(b);
    let kind = if matches!(a, MValue::Cell(_)) { a } else { b };
    Ok(vec![from_keys(out, if matches!(kind, MValue::Cell(_)) { kind } else { a }, column)])
}

fn ismember(args: &[MValue], nargout: usize) -> Outputs {
    let a = arg(args, 0)?;
    let b = arg(args, 1)?;
    let ka = keys_of(a)?;
    let kb = keys_of(b)?;
    let mut sorted: Vec<(usize, &Key)> = kb.iter().enumerate().collect();
    sorted.sort_by(|x, y| order(x.1, y.1).then(x.0.cmp(&y.0)));
    let found: Vec<Option<usize>> = ka
        .iter()
        .map(|k| {
            let p = sorted.partition_point(|x| order(x.1, k) == std::cmp::Ordering::Less);
            sorted.get(p).filter(|x| order(x.1, k) == std::cmp::Ordering::Equal && !matches!(k, Key::Num(v) if v.is_nan())).map(|x| x.0)
        })
        .collect();
    let (r, c) = if a.is_char() { (1, 1) } else { a.dims() };
    let mut out: Vec<MValue> = vec![Matrix::new(r, c, found.iter().map(|f| f64::from(u8::from(f.is_some()))).collect()).into_logical().into()];
    if nargout > 1 {
        out.push(Matrix::new(r, c, found.iter().map(|f| f.map_or(0.0, |i| (i + 1) as f64)).collect()).into());
    }
    Ok(out)
}

fn find(args: &[MValue], nargout: usize) -> Outputs {
    let m = matrix(args, 0)?;
    let limit = if args.len() > 1 { arg(args, 1)?.to_count()? } else { usize::MAX };
    let hits: Vec<usize> = (0..m.len()).filter(|&i| m.re[i] != 0.0 || m.im.as_ref().is_some_and(|v| v[i] != 0.0)).take(limit).collect();
    let n = hits.len();
    let shape = |v: Vec<f64>| -> MValue {
        if m.rows == 1 && m.cols != 1 {
            Matrix::new(1, n, v).into()
        } else if n == 0 {
            Matrix::new(0, 0, v).into()
        } else {
            Matrix::new(n, 1, v).into()
        }
    };
    if nargout <= 1 {
        return Ok(vec![shape(hits.iter().map(|&i| (i + 1) as f64).collect())]);
    }
    let rows = m.rows.max(1);
    let mut out = vec![shape(hits.iter().map(|&i| (i % rows + 1) as f64).collect()), shape(hits.iter().map(|&i| (i / rows + 1) as f64).collect())];
    if nargout > 2 {
        out.push(shape(hits.iter().map(|&i| m.re[i]).collect()));
    }
    Ok(out)
}

fn correlation_matrix(args: &[MValue], correlation: bool) -> Outputs {
    let a = matrix(args, 0)?;
    let mut columns: Vec<Vec<f64>> =
        if a.rows == 1 || a.cols == 1 { vec![a.re.clone()] } else { (0..a.cols).map(|c| a.re[c * a.rows..(c + 1) * a.rows].to_vec()).collect() };
    if args.len() > 1 && !args[1].is_char() && args[1].numel() > 1 {
        columns = vec![a.re.clone(), reals(args, 1)?];
    }
    let n = columns.first().map_or(0, Vec::len);
    if columns.iter().any(|c| c.len() != n) {
        return Err("all variables need the same number of observations".into());
    }
    let k = columns.len();
    if k > 500 {
        return Err("too many variables (limit 500)".into());
    }
    let mut out = vec![0.0; k * k];
    for i in 0..k {
        for j in 0..k {
            out[j * k + i] = if correlation {
                if i == j {
                    1.0
                } else {
                    stats::correlation(&columns[i], &columns[j])
                }
            } else {
                stats::covariance(&columns[i], &columns[j])
            };
        }
    }
    one(Matrix::new(k, k, out))
}

/// Same shape and contents (numeric classes are not compared, as in MATLAB). `budget` ends the
/// comparison of maps that hold each other.
fn equal(a: &MValue, b: &MValue, nan_equal: bool, budget: &mut (usize, usize)) -> bool {
    if budget.0 == 0 || budget.1 == 0 {
        return false;
    }
    budget.0 -= 1;
    budget.1 -= 1;
    let result = equal_inside(a, b, nan_equal, budget);
    budget.1 += 1;
    result
}

fn equal_inside(a: &MValue, b: &MValue, nan_equal: bool, budget: &mut (usize, usize)) -> bool {
    if matches!(a, MValue::Str(_)) || matches!(b, MValue::Str(_)) {
        // a string equals the same text in single quotes, and an array of them a cell array of text
        return match (strings::to_list(a), strings::to_list(b)) {
            (MValue::Cell(x), MValue::Cell(y)) => {
                (x.rows, x.cols) == (y.rows, y.cols) && x.data.iter().zip(&y.data).all(|(p, q)| p.is_text() && q.is_text() && p.to_text() == q.to_text())
            }
            (MValue::Cell(x), y) | (y, MValue::Cell(x)) => x.data.len() == 1 && y.is_text() && x.data[0].to_text() == y.to_text(),
            _ => false,
        };
    }
    if a.size() != b.size() {
        return false;
    }
    match (a, b) {
        (MValue::Num(x), MValue::Num(y)) if x.class != y.class && (time::is_time(x.class) || time::is_time(y.class)) => false,
        (MValue::Num(x), MValue::Num(y)) => (0..x.len()).all(|i| {
            let (p, q) = (x.z(i), y.z(i));
            p == q || (nan_equal && p.re.is_nan() && q.re.is_nan())
        }),
        (MValue::Cell(x), MValue::Cell(y)) => x.data.iter().zip(&y.data).all(|(p, q)| equal(p, q, nan_equal, budget)),
        (MValue::Nd(x), MValue::Nd(y)) => equal(&x.flat, &y.flat, nan_equal, budget),
        (MValue::Map(x), MValue::Map(y)) => crate::map::equal(x, y, &mut |p, q| equal(p, q, nan_equal, budget)),
        (MValue::Structs(x), MValue::Structs(y)) => match (**y).clone().aligned(&x.keys) {
            Ok(y) => x.data.iter().flatten().zip(y.data.iter().flatten()).all(|(p, q)| equal(p, q, nan_equal, budget)),
            Err(_) => false,
        },
        (MValue::Struct(x), MValue::Struct(y)) => {
            x.fields.len() == y.fields.len() && x.fields.iter().all(|f| y.get(&f.0).is_some_and(|v| equal(&f.1, v, nan_equal, budget)))
        }
        (MValue::Func(x), MValue::Func(y)) => x.describe() == y.describe(),
        _ => false,
    }
}

pub fn call(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    Some(match name {
        "isequal" | "isequaln" => (|| {
            let first = arg(args, 0)?;
            arg(args, 1)?;
            one(Matrix::boolean(args[1..].iter().all(|other| equal(first, other, name == "isequaln", &mut (20_000_000, 200)))))
        })(),
        "sum" | "prod" | "mean" | "average" => (|| {
            let m = matrix(args, 0)?;
            let dim = reduction_dimension(m, args, 1)?;
            let skip = omit_nan(args);
            let name = if name == "average" { "mean" } else { name };
            one(reduce_complex(m, dim, |v| {
                let kept: Vec<Complex64> = v.iter().copied().filter(|z| !skip || !(z.re.is_nan() || z.im.is_nan())).collect();
                match name {
                    "sum" => kept.iter().sum(),
                    "prod" => kept.iter().product(),
                    _ if kept.is_empty() => Complex64::new(f64::NAN, 0.0),
                    _ => kept.iter().sum::<Complex64>() / kept.len() as f64,
                }
            }))
        })(),
        "nansum" => matrix(args, 0).and_then(|m| one(reduce(m, reduction_dimension(m, args, 1)?, |v| without_nan(v).iter().sum())?)),
        "nanmean" => matrix(args, 0).and_then(|m| {
            one(reduce(m, reduction_dimension(m, args, 1)?, |v| {
                let k = without_nan(v);
                k.iter().sum::<f64>() / k.len() as f64
            })?)
        }),
        "median" => statistic(args, 1, median),
        "mode" => statistic(args, 1, mode),
        "var" | "std" => (|| {
            let population = args.len() > 1 && !args[1].is_empty() && !args[1].is_char() && scalar(args, 1)? == 1.0;
            let root = name == "std";
            statistic(args, 2, |v| {
                let x = variance(v, population);
                if root {
                    x.sqrt()
                } else {
                    x
                }
            })
        })(),
        "range" => statistic(args, 1, |v| {
            let s = sorted(v);
            s.last().map_or(f64::NAN, |max| max - s[0])
        }),
        "skewness" | "kurtosis" => statistic(args, 2, |v| {
            let n = v.len() as f64;
            let mean = v.iter().sum::<f64>() / n;
            let moment = |p: i32| v.iter().map(|x| (x - mean).powi(p)).sum::<f64>() / n;
            let order = if name == "skewness" { 3 } else { 4 };
            moment(order) / moment(2).powf(f64::from(order) / 2.0)
        }),
        "rms" => statistic(args, 1, |v| (v.iter().map(|x| x * x).sum::<f64>() / v.len() as f64).sqrt()),
        "prctile" | "quantile" => (|| {
            let x = reals(args, 0)?;
            let m = matrix(args, 0)?;
            let p = matrix(args, 1)?;
            let scale = if name == "quantile" { 100.0 } else { 1.0 };
            if m.rows > 1 && m.cols > 1 {
                // one column of results per data column
                let mut out = Vec::new();
                for c in 0..m.cols {
                    let s = sorted(&without_nan(&x[c * m.rows..(c + 1) * m.rows]));
                    out.extend(p.re.iter().map(|&q| percentile(&s, q * scale)));
                }
                return one(Matrix::new(p.len(), m.cols, out));
            }
            let s = sorted(&without_nan(&x));
            one(like(p, p.re.iter().map(|&q| percentile(&s, q * scale)).collect()))
        })(),
        "cumsum" => cumulative(args, |a, b| a + b),
        "cumprod" => cumulative(args, |a, b| a * b),
        "cummax" => cumulative(args, f64::max),
        "cummin" => cumulative(args, f64::min),
        "diff" => (|| {
            let m = matrix(args, 0)?;
            if m.is_complex() {
                return Err("diff needs real input".into());
            }
            let times = if args.len() > 1 { arg(args, 1)?.to_count()? } else { 1 };
            let mut cur = m.clone();
            for _ in 0..times.min(1000) {
                let dim = if args.len() > 2 {
                    dimension(&cur, args, 2)?
                } else if cur.rows == 1 {
                    2
                } else {
                    1
                };
                cur = if dim == 2 {
                    let cols = cur.cols.saturating_sub(1);
                    let mut out = Vec::with_capacity(cur.rows * cols);
                    for c in 0..cols {
                        for r in 0..cur.rows {
                            out.push(cur.at(r, c + 1) - cur.at(r, c));
                        }
                    }
                    Matrix::new(cur.rows, cols, out)
                } else {
                    let rows = cur.rows.saturating_sub(1);
                    let mut out = Vec::with_capacity(rows * cur.cols);
                    for c in 0..cur.cols {
                        for r in 0..rows {
                            out.push(cur.at(r + 1, c) - cur.at(r, c));
                        }
                    }
                    Matrix::new(rows, cur.cols, out)
                };
            }
            one(cur)
        })(),
        "max" => extreme(it, args, true, nargout),
        "min" => extreme(it, args, false, nargout),
        "any" | "all" => (|| {
            let m = matrix(args, 0)?;
            let dim = if m.is_vector() && args.len() < 2 {
                if m.rows == 1 {
                    2
                } else {
                    1
                }
            } else {
                reduction_dimension(m, args, 1)?
            };
            let want_all = name == "all";
            let r = reduce(m, dim, |v| {
                let hit = if want_all { v.iter().all(|x| *x != 0.0) } else { v.iter().any(|x| *x != 0.0 && !x.is_nan()) };
                f64::from(u8::from(hit))
            })?;
            one(r.into_logical())
        })(),
        "sort" => sort(args, nargout),
        "sortrows" => sortrows(args, nargout),
        "unique" => unique(args, nargout),
        "intersect" | "union" | "setdiff" | "setxor" => set_operation(name, args),
        "ismember" => ismember(args, nargout),
        "find" => find(args, nargout),
        "nnz" => matrix(args, 0).and_then(|m| one(Matrix::scalar(m.re.iter().filter(|x| **x != 0.0).count() as f64))),
        "numunique" => arg(args, 0).and_then(keys_of).and_then(|mut k| {
            k.sort_by(order);
            k.dedup();
            one(Matrix::scalar(k.len() as f64))
        }),
        "accumarray" => (|| {
            let subs = reals(args, 0)?;
            let vals = reals(args, 1)?;
            if matrix(args, 0)?.cols > 1 && matrix(args, 0)?.rows > 1 {
                return Err("accumarray supports a vector of group numbers".into());
            }
            if vals.len() != subs.len() && vals.len() != 1 {
                return Err("accumarray: values and subscripts differ in length".into());
            }
            let mut n = subs.iter().fold(0.0f64, |a, &b| a.max(b));
            // accumarray(subs, vals, [rows 1])
            if let Some(size) = args.get(2).filter(|a| !a.is_empty()) {
                let wanted = size.num()?.re[0];
                if wanted < n || size.num()?.re.iter().skip(1).any(|c| *c != 1.0) {
                    return Err("accumarray: the size must be [n 1] and hold every group".into());
                }
                n = wanted;
            }
            if subs.iter().any(|s| *s < 1.0 || s.fract() != 0.0) || n > 1e6 {
                return Err("accumarray subscripts must be positive whole numbers".into());
            }
            let value = |i: usize| vals[if vals.len() == 1 { 0 } else { i }];
            let fill = args.get(4).filter(|a| !a.is_empty()).map(MValue::to_scalar).transpose()?.unwrap_or(0.0);
            let mut groups: Vec<Vec<f64>> = vec![Vec::new(); n as usize];
            for (i, &s) in subs.iter().enumerate() {
                groups[s as usize - 1].push(value(i));
            }
            let f = args.get(3).filter(|a| !a.is_empty()).cloned();
            let mut out = Vec::with_capacity(groups.len());
            for g in groups {
                out.push(match &f {
                    _ if g.is_empty() => fill,
                    None => g.iter().sum(),
                    Some(f) => it.apply(f, vec![Matrix::column(g).into()])?.to_scalar().map_err(|e| format!("accumarray: {e}"))?,
                });
            }
            one(Matrix::column(out))
        })(),
        "histcounts" => (|| {
            let x: Vec<f64> = reals(args, 0)?.into_iter().filter(|v| v.is_finite()).collect();
            let edges: Vec<f64> = if args.len() > 1 && matrix(args, 1)?.len() > 1 {
                reals(args, 1)?
            } else {
                let bins = if args.len() > 1 { arg(args, 1)?.to_count()?.max(1) } else { default_bins(x.len()) };
                bin_edges(&x, bins)
            };
            if edges.len() < 2 || edges.windows(2).any(|w| w[1] <= w[0]) {
                return Err("bin edges must increase".into());
            }
            let counts = count_bins(&x, &edges);
            let mut out: Vec<MValue> = vec![Matrix::row(counts).into()];
            if nargout > 1 {
                out.push(Matrix::row(edges).into());
            }
            Ok(out)
        })(),
        "histc" => (|| {
            // edges(k) <= x < edges(k+1); the last bin counts x == edges(end)
            let x = reals(args, 0)?;
            let edges = reals(args, 1)?;
            if edges.windows(2).any(|w| w[1] < w[0] || w[1].is_nan()) {
                return Err("bin edges must increase".into());
            }
            let mut n = vec![0.0; edges.len()];
            for v in x {
                let k = edges.partition_point(|e| *e <= v);
                if k > 0 && (k < edges.len() || v == edges[k - 1]) {
                    n[k - 1] += 1.0;
                }
            }
            one(if matrix(args, 0)?.cols == 1 { Matrix::column(n) } else { Matrix::row(n) })
        })(),
        "cov" => correlation_matrix(args, false),
        "corrcoef" | "corr" => correlation_matrix(args, true),
        "normalize" | "zscore" => (|| {
            let m = matrix(args, 0)?;
            let (_, _, sl) = slices(m, dimension(m, args, 2)?);
            let mut out = m.re.clone();
            for s in sl {
                let v: Vec<f64> = s.iter().map(|&i| m.re[i]).collect();
                let mean = v.iter().sum::<f64>() / v.len() as f64;
                let sd = variance(&v, false).sqrt();
                for &i in &s {
                    out[i] = if sd > 0.0 { (m.re[i] - mean) / sd } else { 0.0 };
                }
            }
            one(like(m, out))
        })(),
        "movmean" => (|| {
            let x = reals(args, 0)?;
            let k = arg(args, 1)?.to_count()?.max(1);
            let m = matrix(args, 0)?;
            let n = x.len();
            let out = (0..n)
                .map(|i| {
                    let lo = i.saturating_sub(k / 2);
                    let hi = (i + (k - 1) / 2).min(n - 1);
                    x[lo..=hi].iter().sum::<f64>() / (hi - lo + 1) as f64
                })
                .collect();
            one(like(m, out))
        })(),
        _ => return None,
    })
}

pub fn default_bins(n: usize) -> usize {
    ((n as f64).sqrt().ceil() as usize).clamp(1, 100)
}

pub fn bin_edges(x: &[f64], bins: usize) -> Vec<f64> {
    let mut lo = x.iter().copied().fold(f64::INFINITY, f64::min);
    let mut hi = x.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if !lo.is_finite() {
        (lo, hi) = (0.0, 1.0);
    }
    if hi <= lo {
        (lo, hi) = (lo - 0.5, lo + 0.5);
    }
    let bins = bins.min(10_000);
    (0..=bins).map(|i| if i == bins { hi } else { lo + (hi - lo) * i as f64 / bins as f64 }).collect()
}

pub fn count_bins(x: &[f64], edges: &[f64]) -> Vec<f64> {
    let bins = edges.len() - 1;
    let mut counts = vec![0.0; bins];
    for &v in x {
        if v < edges[0] || v > edges[bins] {
            continue;
        }
        let i = edges.partition_point(|&e| e <= v).saturating_sub(1).min(bins - 1);
        counts[i] += 1.0;
    }
    counts
}
