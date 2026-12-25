//! Reductions along a dimension, statistics, sorting, searching and set operations.

use super::{arg, like, matrix, one, reals, scalar, Handled, Outputs};
use crate::interp::Interp;
use crate::value::{CellArray, Class, MValue, Matrix};
use crate::{strings, time};
use aegis_stem::stats;
use num_complex::Complex64;

/// The dimension a reduction works along: the given one, else the first non-singleton.
pub(super) fn dimension(m: &Matrix, args: &[MValue], at: usize) -> Result<usize, String> {
    match args.get(at) {
        Some(v) if !v.is_empty() && !v.is_char() => match v.to_count()? {
            0 => Err("dimension must be a positive integer".into()),
            d => Ok(d),
        },
        _ => Ok(if m.rows == 1 { 2 } else { 1 }),
    }
}

/// Whether `word` is among the arguments after the first.
pub(super) fn told(args: &[MValue], word: &str) -> bool {
    args.iter().skip(1).any(|a| a.is_char() && a.to_text().is_ok_and(|t| t.eq_ignore_ascii_case(word)))
}

// Reserve dimension zero for reductions over all elements in column-major order.
pub(super) fn reduction_dimension(m: &Matrix, args: &[MValue], at: usize) -> Result<usize, String> {
    if told(args, "all") {
        return Ok(0);
    }
    // sum(A, [1 2]): both dimensions
    if let Some(d) = args.get(at).filter(|v| !v.is_char() && v.numel() == 2) {
        let mut d = d.num()?.re.clone();
        d.sort_by(f64::total_cmp);
        return if d == [1.0, 2.0] { Ok(0) } else { Err("dimensions must be 1 and 2 here".into()) };
    }
    dimension(m, args, at)
}

/// Output shape and the element indices of each slice along `dim`.
pub(super) fn slices(m: &Matrix, dim: usize) -> (usize, usize, Vec<Vec<usize>>) {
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

pub(super) fn reduce(m: &Matrix, dim: usize, f: impl Fn(&[f64]) -> f64) -> Result<Matrix, String> {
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
pub(super) fn omit_nan(args: &[MValue]) -> bool {
    told(args, "omitnan")
}

pub(super) fn sorted(v: &[f64]) -> Vec<f64> {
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
pub(super) fn percentile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 0 || p.is_nan() {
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

pub(super) fn without_nan(v: &[f64]) -> Vec<f64> {
    v.iter().copied().filter(|x| !x.is_nan()).collect()
}

pub(super) fn statistic(args: &[MValue], dim_at: usize, f: impl Fn(&[f64]) -> f64) -> Outputs {
    let m = matrix(args, 0)?;
    let dim = reduction_dimension(m, args, dim_at)?;
    let skip = omit_nan(args);
    one(reduce(m, dim, |v| if skip { f(&without_nan(v)) } else { f(v) })?)
}

/// Running value along `dim` (cumsum, cumprod, cummax, cummin); the last two pass over NaN anyway.
/// `nothing` stands before the first number when NaN is left out.
fn cumulative(args: &[MValue], nothing: f64, f: fn(f64, f64) -> f64) -> Outputs {
    let m = matrix(args, 0)?;
    if m.is_complex() {
        return Err("this function needs real input".into());
    }
    let dim = dimension(m, args, 1)?;
    let (skip, back) = (omit_nan(args), told(args, "reverse"));
    let mut out = m.re.clone();
    let (_, _, mut sl) = slices(m, dim);
    for s in &mut sl {
        if back {
            s.reverse();
        }
        let mut so_far: Option<f64> = None;
        for &i in s.iter() {
            let x = m.re[i];
            so_far = match so_far {
                Some(t) if skip && x.is_nan() => Some(t),
                None if skip && x.is_nan() => None,
                Some(t) => Some(f(t, x)),
                None => Some(x),
            };
            out[i] = so_far.unwrap_or(nothing);
        }
    }
    one(like(m, out))
}

fn extreme(it: &mut Interp, args: &[MValue], largest: bool, nargout: usize) -> Outputs {
    let a = matrix(args, 0)?;
    let keep_nan = told(args, "includenan");
    let better = move |x: f64, best: f64| {
        if keep_nan && (x.is_nan() || best.is_nan()) {
            return x.is_nan() && !best.is_nan();
        }
        !x.is_nan() && (best.is_nan() || if largest { x > best } else { x < best })
    };
    // max(a, b): element-wise
    if args.len() >= 2 && !args[1].is_empty() && !args[1].is_char() {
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
    let linear = told(args, "linear");
    let mut values = Vec::with_capacity(sl.len());
    let mut positions = Vec::with_capacity(sl.len());
    for s in sl {
        let mut at = 0;
        for (k, &i) in s.iter().enumerate() {
            if better(a.re[i], a.re[s[at]]) {
                at = k;
            }
        }
        values.push(s.get(at).map_or(f64::NAN, |&i| a.re[i]));
        positions.push((if linear { s[at] } else { at } + 1) as f64);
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
    /// a whole row of a matrix
    Row(Vec<f64>),
}

/// What a set function compares: elements, texts or, with `'rows'`, whole rows. Characters are
/// elements unless the other set is a list of texts.
fn members(v: &MValue, rows: bool, among_texts: bool) -> Result<Vec<Key>, String> {
    match v {
        MValue::Num(m) if rows => Ok((0..m.rows).map(|r| Key::Row((0..m.cols).map(|c| m.at(r, c)).collect())).collect()),
        _ if rows => Err(format!("'rows' needs a matrix, not a {}", v.class_name())),
        MValue::Num(m) if m.class == Class::Char && !among_texts => Ok(m.re.iter().map(|&x| Key::Num(x)).collect()),
        other => keys_of(other),
    }
}

/// NaN is a value of its own every time.
fn same(a: &Key, b: &Key) -> bool {
    let nan = |k: &Key| matches!(k, Key::Num(x) if x.is_nan()) || matches!(k, Key::Row(r) if r.iter().any(|x| x.is_nan()));
    !nan(a) && order(a, b) == std::cmp::Ordering::Equal
}

pub fn order(a: &Key, b: &Key) -> std::cmp::Ordering {
    let number = |x: &f64, y: &f64| x.partial_cmp(y).unwrap_or_else(|| x.is_nan().cmp(&y.is_nan()));
    match (a, b) {
        (Key::Num(x), Key::Num(y)) => number(x, y),
        (Key::Row(x), Key::Row(y)) => x.iter().zip(y).map(|(p, q)| number(p, q)).find(|o| o.is_ne()).unwrap_or_else(|| x.len().cmp(&y.len())),
        (Key::Row(_), _) => std::cmp::Ordering::Greater,
        (_, Key::Row(_)) => std::cmp::Ordering::Less,
        (Key::Text(x), Key::Text(y)) => x.cmp(y),
        (Key::Num(_), Key::Text(_)) => std::cmp::Ordering::Less,
        (Key::Text(_), Key::Num(_)) => std::cmp::Ordering::Greater,
    }
}

/// Values back as the same kind of array as `like`, as a column if `column`.
pub fn from_keys(keys: Vec<Key>, like: &MValue, column: bool) -> MValue {
    let n = keys.len();
    if let (Some(Key::Row(first)), MValue::Num(m)) = (keys.first(), like) {
        let cols = first.len();
        let data: Vec<f64> = keys.iter().flat_map(|k| if let Key::Row(r) = k { r.clone() } else { Vec::new() }).collect();
        return MValue::Num(Matrix { class: m.class, ..Matrix::from_row_major(n, cols, &data) });
    }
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
                    Key::Row(r) => Matrix::row(r).into(),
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
    let descending = told(args, "descend");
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

pub(super) fn sortrows(args: &[MValue], nargout: usize) -> Outputs {
    let v = arg(args, 0)?;
    let (rows, cols) = v.dims();
    let mut by: Vec<(usize, bool)> = match args.get(1) {
        Some(a) if !a.is_char() => {
            reals(args, 1)?.iter().map(|&c| (c.abs() as usize, c < 0.0)).collect::<Vec<_>>().into_iter().filter(|_| !a.is_empty()).collect()
        }
        _ => (1..=cols).map(|c| (c, false)).collect(),
    };
    if by.iter().any(|b| b.0 == 0 || b.0 > cols) {
        return Err("sortrows: column number out of range".into());
    }
    if by.is_empty() {
        by = (1..=cols).map(|c| (c, false)).collect();
    }
    if told(args, "descend") {
        by.iter_mut().for_each(|b| b.1 = true);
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
    let rows = told(args, "rows");
    let keys = members(v, rows, false)?;
    let last = told(args, "last");
    let mut idx: Vec<usize> = (0..keys.len()).collect();
    idx.sort_by(|&i, &j| order(&keys[i], &keys[j]));
    // groups of equal values, each remembered by its first occurrence
    let mut firsts: Vec<usize> = Vec::new();
    let mut group = vec![0usize; keys.len()];
    for (k, &i) in idx.iter().enumerate() {
        if k == 0 || !same(&keys[idx[k - 1]], &keys[i]) {
            firsts.push(i);
        } else if let Some(f) = firsts.last_mut().filter(|_| last) {
            *f = i;
        }
        group[i] = firsts.len() - 1;
    }
    let mut perm: Vec<usize> = (0..firsts.len()).collect();
    if told(args, "stable") {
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

fn set_operation(name: &str, args: &[MValue], nargout: usize) -> Outputs {
    let a = arg(args, 0)?;
    let b = arg(args, 1)?;
    let texts = [a, b].iter().any(|v| matches!(v, MValue::Cell(_)));
    let rows = told(args, "rows");
    let (ka, kb) = (members(a, rows, texts)?, members(b, rows, texts)?);
    if rows && a.dims().1 != b.dims().1 && !a.is_empty() && !b.is_empty() {
        return Err(format!("{name}: the matrices need the same number of columns"));
    }
    let sorted_order = |k: &[Key]| {
        let mut idx: Vec<usize> = (0..k.len()).collect();
        idx.sort_by(|&i, &j| order(&k[i], &k[j]));
        idx
    };
    let (sa, sb) = (sorted_order(&ka), sorted_order(&kb));
    // the first place of `k` in a list
    let place = |list: &[Key], sorted: &[usize], k: &Key| {
        let p = sorted.partition_point(|&i| order(&list[i], k).is_lt());
        sorted.get(p).copied().filter(|&i| same(&list[i], k))
    };
    // (from the second set, position), in the order the elements appear
    let mut found: Vec<(bool, usize)> = Vec::new();
    for (i, k) in ka.iter().enumerate() {
        let wanted = match name {
            "intersect" => place(&kb, &sb, k).is_some(),
            "union" => true,
            _ => place(&kb, &sb, k).is_none(),
        };
        if wanted && place(&ka, &sa, k).is_none_or(|p| p == i) {
            found.push((false, i));
        }
    }
    if matches!(name, "union" | "setxor") {
        for (i, k) in kb.iter().enumerate() {
            if place(&ka, &sa, k).is_none() && place(&kb, &sb, k).is_none_or(|p| p == i) {
                found.push((true, i));
            }
        }
    }
    let key = |f: &(bool, usize)| if f.0 { &kb[f.1] } else { &ka[f.1] };
    if !told(&args[1..], "stable") {
        found.sort_by(|x, y| order(key(x), key(y)));
    }
    let column = column_shaped(a) && column_shaped(b);
    let kind = if matches!(a, MValue::Cell(_)) || !matches!(b, MValue::Cell(_)) { a } else { b };
    let mut out = vec![from_keys(found.iter().map(|f| key(f).clone()).collect(), kind, column)];
    let places = |second: bool| -> MValue { Matrix::column(found.iter().filter(|f| f.0 == second).map(|f| (f.1 + 1) as f64).collect()).into() };
    if nargout > 1 {
        out.push(places(false));
    }
    if nargout > 2 && name != "setdiff" {
        out.push(match name {
            "intersect" => Matrix::column(found.iter().map(|f| place(&kb, &sb, key(f)).map_or(0.0, |i| (i + 1) as f64)).collect()).into(),
            _ => places(true),
        });
    }
    Ok(out)
}

fn ismember(args: &[MValue], nargout: usize) -> Outputs {
    let a = arg(args, 0)?;
    let b = arg(args, 1)?;
    let texts = matches!(b, MValue::Cell(_));
    let rows = told(&args[1..], "rows");
    let (ka, kb) = (members(a, rows, texts)?, members(b, rows, texts)?);
    let mut sorted: Vec<(usize, &Key)> = kb.iter().enumerate().collect();
    sorted.sort_by(|x, y| order(x.1, y.1).then(x.0.cmp(&y.0)));
    let found: Vec<Option<usize>> = ka
        .iter()
        .map(|k| {
            let p = sorted.partition_point(|x| order(x.1, k) == std::cmp::Ordering::Less);
            sorted.get(p).filter(|x| same(x.1, k)).map(|x| x.0)
        })
        .collect();
    let (r, c) = if rows {
        (ka.len(), 1)
    } else if a.is_char() && texts {
        (1, 1)
    } else {
        a.dims()
    };
    let mut out: Vec<MValue> = vec![Matrix::new(r, c, found.iter().map(|f| f64::from(u8::from(f.is_some()))).collect()).into_logical().into()];
    if nargout > 1 {
        out.push(Matrix::new(r, c, found.iter().map(|f| f.map_or(0.0, |i| (i + 1) as f64)).collect()).into());
    }
    Ok(out)
}

fn find(args: &[MValue], nargout: usize) -> Outputs {
    let m = matrix(args, 0)?;
    let limit = if args.len() > 1 { arg(args, 1)?.to_count()? } else { usize::MAX };
    let mut hits: Vec<usize> = (0..m.len()).filter(|&i| m.re[i] != 0.0 || m.im.as_ref().is_some_and(|v| v[i] != 0.0)).collect();
    if told(args, "last") {
        hits.drain(..hits.len().saturating_sub(limit));
    } else {
        hits.truncate(limit);
    }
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

/// Spearman's ranks: the mean rank for equal values.
fn ranks(v: &[f64]) -> Vec<f64> {
    let mut idx: Vec<usize> = (0..v.len()).collect();
    idx.sort_by(|&i, &j| v[i].total_cmp(&v[j]));
    let mut out = vec![0.0; v.len()];
    let mut i = 0;
    while i < idx.len() {
        let mut j = i;
        while j < idx.len() && v[idx[j]] == v[idx[i]] {
            j += 1;
        }
        for &k in &idx[i..j.max(i + 1)] {
            out[k] = (i + j.max(i + 1) + 1) as f64 / 2.0;
        }
        i = j.max(i + 1);
    }
    out
}

/// Kendall's tau-b.
fn kendall(x: &[f64], y: &[f64]) -> f64 {
    let (mut s, mut tx, mut ty) = (0.0, 0.0, 0.0);
    for i in 0..x.len() {
        for j in 0..i {
            let (a, b) = ((x[i] - x[j]).partial_cmp(&0.0), (y[i] - y[j]).partial_cmp(&0.0));
            let sign = |o: Option<std::cmp::Ordering>| o.map_or(f64::NAN, |o| f64::from(o as i8));
            s += sign(a) * sign(b);
            tx += sign(a).abs();
            ty += sign(b).abs();
        }
    }
    s / (tx * ty).sqrt()
}

fn columns_of(m: &Matrix) -> Vec<Vec<f64>> {
    if m.rows == 1 || m.cols == 1 {
        vec![m.re.clone()]
    } else {
        (0..m.cols).map(|c| m.re[c * m.rows..(c + 1) * m.rows].to_vec()).collect()
    }
}

/// `cov`, `corrcoef` and `corr`; the last one gives the columns of x against those of y.
fn correlation_matrix(name: &str, args: &[MValue]) -> Outputs {
    let a = matrix(args, 0)?;
    let mut columns = columns_of(a);
    let second = args.get(1).filter(|v| !v.is_char() && (v.numel() > 1 || a.is_scalar() && name != "cov"));
    let mut split = columns.len();
    if let Some(b) = second {
        let b = b.num()?;
        if name == "corr" {
            columns.extend(columns_of(b));
        } else {
            // cov(x, y) and corrcoef(x, y) take both as one variable each
            columns = vec![a.re.clone(), b.re.clone()];
            split = 1;
        }
    }
    // cov(x, 1): divided by n instead of n - 1
    let population = name == "cov" && args.iter().skip(1).any(|v| !v.is_char() && v.numel() == 1 && v.to_scalar() == Ok(1.0));
    let mut n = columns.first().map_or(0, Vec::len);
    if columns.iter().any(|c| c.len() != n) {
        return Err("all variables need the same number of observations".into());
    }
    let mut kind = "pearson".to_string();
    let mut complete = told(args, "omitrows") || told(args, "complete");
    for pair in args.windows(2).filter(|p| p[0].is_char()) {
        match pair[0].to_text()?.to_ascii_lowercase().as_str() {
            "type" => kind = pair[1].to_text()?.to_ascii_lowercase(),
            "rows" => complete = pair[1].to_text()?.eq_ignore_ascii_case("complete"),
            _ => {}
        }
    }
    if complete {
        let kept: Vec<usize> = (0..n).filter(|&r| !columns.iter().any(|c| c[r].is_nan())).collect();
        columns.iter_mut().for_each(|c| *c = kept.iter().map(|&r| c[r]).collect());
        n = kept.len();
    }
    if columns.len() > 500 || kind == "kendall" && n > 5000 {
        return Err("too many variables or observations (limit 500 variables, 5000 rows for kendall)".into());
    }
    if kind == "spearman" {
        columns.iter_mut().filter(|c| !c.iter().any(|x| x.is_nan())).for_each(|c| *c = ranks(c));
    }
    let across = name == "corr" && second.is_some();
    let k = columns.len();
    let (rows, cols) = if across { (0..split, split..k) } else { (0..k, 0..k) };
    let shape = (rows.len(), cols.len());
    let mut out = Vec::with_capacity(shape.0 * shape.1);
    for j in cols {
        for i in rows.clone() {
            let (x, y) = (&columns[i], &columns[j]);
            out.push(match name {
                "cov" if population => stats::covariance(x, y) * (n as f64 - 1.0) / n as f64,
                "cov" => stats::covariance(x, y),
                _ if i == j => 1.0,
                _ if kind == "kendall" => kendall(x, y),
                _ => stats::correlation(x, y),
            });
        }
    }
    one(Matrix::new(shape.0, shape.1, out))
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
        "var" | "std" if args.get(1).is_some_and(|w| !w.is_char() && w.numel() > 1) => (|| {
            // one weight for each observation
            let w = reals(args, 1)?;
            let m = matrix(args, 0)?;
            let dim = reduction_dimension(m, args, 2)?;
            let (r, c, sl) = slices(m, dim);
            let skip = omit_nan(args);
            let mut out = Vec::with_capacity(sl.len());
            for s in sl {
                if s.len() != w.len() || w.iter().any(|w| !(*w >= 0.0)) {
                    return Err(format!("{name}: one weight of at least 0 is needed for each value"));
                }
                let pairs: Vec<(f64, f64)> = s.iter().zip(&w).map(|(&i, &w)| (m.re[i], w)).filter(|p| !(skip && p.0.is_nan())).collect();
                let total: f64 = pairs.iter().map(|p| p.1).sum();
                let mean = pairs.iter().map(|p| p.0 * p.1).sum::<f64>() / total;
                let v = pairs.iter().map(|p| p.1 * (p.0 - mean) * (p.0 - mean)).sum::<f64>() / total;
                out.push(if name == "std" { v.sqrt() } else { v });
            }
            one(Matrix::new(r, c, out))
        })(),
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
            let mut p = p.clone();
            // quantile(x, 3): that many points at equal distances
            if name == "quantile" && p.is_scalar() && p.re[0] > 1.0 && p.re[0].fract() == 0.0 && p.re[0] <= 10_000.0 {
                let n = p.re[0];
                p = Matrix::row((1..=n as usize).map(|k| k as f64 / (n + 1.0)).collect());
            }
            let p = &p;
            let scale = if name == "quantile" { 100.0 } else { 1.0 };
            if args.len() > 2 {
                let dim = reduction_dimension(m, args, 2)?;
                let (r, c, sl) = slices(m, dim);
                let found: Vec<Vec<f64>> = sl
                    .iter()
                    .map(|s| {
                        let v = sorted(&without_nan(&s.iter().map(|&i| m.re[i]).collect::<Vec<_>>()));
                        p.re.iter().map(|&q| percentile(&v, q * scale)).collect()
                    })
                    .collect();
                return match dim {
                    0 => one(like(p, found.concat())),
                    1 => one(Matrix::new(p.len(), c, found.concat())),
                    2 => one(Matrix::from_row_major(r, p.len(), &found.concat())),
                    _ => Err(format!("{name} works along dimension 1 or 2")),
                };
            }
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
        "cumsum" => cumulative(args, 0.0, |a, b| a + b),
        "cumprod" => cumulative(args, 1.0, |a, b| a * b),
        "cummax" => cumulative(args, f64::NAN, f64::max),
        "cummin" => cumulative(args, f64::NAN, f64::min),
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
        "intersect" | "union" | "setdiff" | "setxor" => set_operation(name, args, nargout),
        "ismember" => ismember(args, nargout),
        "find" => find(args, nargout),
        "nnz" => matrix(args, 0).and_then(|m| one(Matrix::scalar(m.re.iter().filter(|x| **x != 0.0).count() as f64))),
        "numunique" => arg(args, 0).and_then(|v| members(v, false, false)).and_then(|mut k| {
            k.sort_by(order);
            k.dedup_by(|a, b| same(a, b));
            one(Matrix::scalar(k.len() as f64))
        }),
        "accumarray" => accumarray(it, args),
        "histcounts" => histcounts(args, nargout),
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
        "cov" | "corrcoef" | "corr" => correlation_matrix(name, args),
        "zscore" => (|| {
            let m = matrix(args, 0)?;
            let population = args.get(1).is_some_and(|a| !a.is_empty() && a.to_scalar() == Ok(1.0));
            scaled(m, reduction_dimension(m, args, 2)?, |v| (mean(v), variance(v, population).sqrt()))
        })(),
        "normalize" => normalize(args),
        _ => return None,
    })
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// `(x - centre) / width` for each slice; 0 where there is no width.
fn scaled(m: &Matrix, dim: usize, f: impl Fn(&[f64]) -> (f64, f64)) -> Outputs {
    let mut out = m.re.clone();
    for s in slices(m, dim).2 {
        let (centre, width) = f(&s.iter().map(|&i| m.re[i]).collect::<Vec<_>>());
        for &i in &s {
            out[i] = if width == 0.0 { 0.0 } else { (m.re[i] - centre) / width };
        }
    }
    one(like(m, out))
}

/// `normalize(x, dim, method, how)`; missing values stay missing and are left out of the rest.
fn normalize(args: &[MValue]) -> Outputs {
    let m = matrix(args, 0)?;
    let mut rest = &args[1..];
    let mut dim = dimension(m, args, args.len())?;
    if let Some(d) = rest.first().filter(|d| !d.is_char()) {
        dim = dimension(m, std::slice::from_ref(d), 0)?;
        rest = &rest[1..];
    }
    let method = rest.first().map_or(Ok("zscore".to_string()), MValue::to_text)?.to_ascii_lowercase();
    let word = rest.get(1).filter(|v| v.is_char()).map(MValue::to_text).transpose()?.map(|t| t.to_ascii_lowercase());
    let number = rest.get(1).filter(|v| !v.is_char()).map(MValue::num).transpose()?;
    let spread = |v: &[f64]| variance(v, false).sqrt();
    let deviation = |v: &[f64]| {
        let mid = median(v);
        median(&v.iter().map(|x| (x - mid).abs()).collect::<Vec<_>>())
    };
    let quartiles = |v: &[f64]| {
        let s = sorted(v);
        percentile(&s, 75.0) - percentile(&s, 25.0)
    };
    let given = |v: &[f64]| without_nan(v);
    match (method.as_str(), word.as_deref()) {
        ("zscore", None | Some("std")) if number.is_none() => scaled(m, dim, |v| (mean(&given(v)), spread(&given(v)))),
        ("zscore", Some("robust")) => scaled(m, dim, |v| (median(&given(v)), deviation(&given(v)))),
        ("medianiqr", None) if number.is_none() => scaled(m, dim, |v| (median(&given(v)), quartiles(&given(v)))),
        ("range", None) => {
            let (lo, hi) = match number {
                Some(r) if r.len() == 2 && r.re[0] < r.re[1] => (r.re[0], r.re[1]),
                Some(_) => return Err("normalize: the range must be two rising numbers".into()),
                None => (0.0, 1.0),
            };
            let out = scaled(m, dim, |v| {
                let s = sorted(&given(v));
                s.last().map_or((0.0, 0.0), |top| (s[0], top - s[0]))
            })?;
            let part = out[0].num()?.clone();
            one(like(m, part.re.iter().map(|x| lo + x * (hi - lo)).collect()))
        }
        ("norm", None) => {
            let p = number.map_or(2.0, |n| n.re.first().copied().unwrap_or(2.0));
            scaled(m, dim, |v| {
                let v = given(v);
                (
                    0.0,
                    if p.is_infinite() { v.iter().fold(0.0, |a: f64, x| a.max(x.abs())) } else { v.iter().map(|x| x.abs().powf(p)).sum::<f64>().powf(1.0 / p) },
                )
            })
        }
        ("center", how) => {
            let fixed = number.and_then(|n| n.re.first().copied());
            let middle = how == Some("median");
            if !matches!(how, None | Some("mean" | "median")) {
                return Err("normalize: 'center' takes 'mean', 'median' or a number".into());
            }
            scaled(m, dim, |v| (fixed.unwrap_or_else(|| if middle { median(&given(v)) } else { mean(&given(v)) }), 1.0))
        }
        ("scale", how) => {
            let fixed = number.and_then(|n| n.re.first().copied());
            let f: &dyn Fn(&[f64]) -> f64 = match how {
                None | Some("std") => &spread,
                Some("mad") => &deviation,
                Some("iqr") => &quartiles,
                Some("first") => &|v: &[f64]| v.first().copied().unwrap_or(f64::NAN),
                _ => return Err("normalize: 'scale' takes 'std', 'mad', 'iqr', 'first' or a number".into()),
            };
            scaled(m, dim, |v| (0.0, fixed.unwrap_or_else(|| f(&given(v)))))
        }
        _ => Err(format!("normalize: '{method}' with this argument is not supported")),
    }
}

fn accumarray(it: &mut Interp, args: &[MValue]) -> Outputs {
    let subs = matrix(args, 0)?;
    let vals = reals(args, 1)?;
    // one group number for each value, or a row and a column
    let two = subs.cols == 2 && subs.rows > 0;
    if subs.cols > 2 && subs.rows > 1 {
        return Err("accumarray supports one or two subscripts".into());
    }
    let n = if two { subs.rows } else { subs.len() };
    if vals.len() != n && vals.len() != 1 {
        return Err("accumarray: values and subscripts differ in length".into());
    }
    if subs.re.iter().any(|s| !(*s >= 1.0) || s.fract() != 0.0 || *s > 1e6) {
        return Err("accumarray subscripts must be positive whole numbers".into());
    }
    let top = |v: &[f64]| v.iter().fold(0.0f64, |a, &b| a.max(b)) as usize;
    let (mut rows, mut cols) = if two { (top(&subs.re[..n]), top(&subs.re[n..])) } else { (top(&subs.re), 1) };
    if let Some(size) = args.get(2).filter(|a| !a.is_empty()) {
        // [n 1] or [rows cols]
        let size = size.num()?;
        let wanted = (size.re[0] as usize, size.re.get(1).map_or(1, |c| *c as usize));
        if size.len() > 2 || wanted.0 < rows || wanted.1 < cols || (!two && wanted.1 != 1) {
            return Err("accumarray: the size must be [rows columns] and hold every group".into());
        }
        (rows, cols) = wanted;
    }
    let count = crate::value::check_size(rows, cols)?;
    let fill = args.get(4).filter(|a| !a.is_empty()).map(MValue::to_scalar).transpose()?.unwrap_or(0.0);
    let mut groups: Vec<Vec<f64>> = vec![Vec::new(); count];
    for i in 0..n {
        let at = subs.re[i] as usize - 1 + if two { (subs.re[n + i] as usize - 1) * rows } else { 0 };
        groups[at].push(vals[if vals.len() == 1 { 0 } else { i }]);
    }
    let f = args.get(3).filter(|a| !a.is_empty()).cloned();
    let mut out = Vec::with_capacity(count);
    for g in groups {
        out.push(match &f {
            _ if g.is_empty() => fill,
            None => g.iter().sum(),
            Some(f) => it.apply(f, vec![Matrix::column(g).into()])?.to_scalar().map_err(|e| format!("accumarray: {e}"))?,
        });
    }
    one(Matrix::new(rows, cols, out))
}

/// `histcounts(x, edges | bins, 'Normalization', kind, 'BinWidth', w, 'BinLimits', [lo hi])`
fn histcounts(args: &[MValue], nargout: usize) -> Outputs {
    let mut x: Vec<f64> = reals(args, 0)?.into_iter().filter(|v| v.is_finite()).collect();
    let (mut kind, mut width, mut limits) = ("count".to_string(), None, None);
    let positional = args.iter().skip(1).position(MValue::is_char).map_or(args.len(), |p| p + 1);
    for pair in args[positional..].chunks(2) {
        let value = pair.get(1).ok_or("histcounts: an option has no value")?;
        match pair[0].to_text()?.to_ascii_lowercase().as_str() {
            "normalization" => kind = value.to_text()?.to_ascii_lowercase(),
            "binwidth" => width = Some(value.to_scalar()?),
            "binlimits" => {
                let l = value.num()?;
                if l.len() != 2 || !(l.re[0] < l.re[1]) {
                    return Err("histcounts: the limits must be two rising numbers".into());
                }
                limits = Some((l.re[0], l.re[1]));
            }
            other => return Err(format!("histcounts: '{other}' is not an option")),
        }
    }
    if let Some((lo, hi)) = limits {
        x.retain(|v| (lo..=hi).contains(v));
    }
    let edges: Vec<f64> = if let Some(edges) = args[..positional].get(1).filter(|e| e.numel() > 1) {
        edges.num()?.re.clone()
    } else if let Some(w) = width {
        let range = limits.unwrap_or_else(|| (x.iter().copied().fold(f64::INFINITY, f64::min), x.iter().copied().fold(f64::NEG_INFINITY, f64::max)));
        let (lo, hi) = (if limits.is_some() { range.0 } else { (range.0 / w).floor() * w }, range.1);
        let bins = ((hi - lo) / w).ceil().max(1.0);
        if !(w > 0.0) || !(bins <= 65_536.0) {
            return Err("histcounts: the width must be positive and give at most 65536 bins".into());
        }
        (0..=bins as usize).map(|k| if limits.is_some() { (lo + w * k as f64).min(hi) } else { lo + w * k as f64 }).collect()
    } else {
        let bins = if positional > 1 { arg(args, 1)?.to_count()?.max(1) } else { default_bins(x.len()) };
        match limits {
            Some((lo, hi)) => (0..=bins).map(|k| lo + (hi - lo) * k as f64 / bins as f64).collect(),
            None => bin_edges(&x, bins),
        }
    };
    if edges.len() < 2 || edges.windows(2).any(|w| !(w[1] > w[0])) {
        return Err("bin edges must increase".into());
    }
    let mut counts = count_bins(&x, &edges);
    let n = x.len() as f64;
    let mut sum = 0.0;
    for (k, c) in counts.iter_mut().enumerate() {
        let w = edges[k + 1] - edges[k];
        sum += *c;
        *c = match kind.as_str() {
            "count" => *c,
            "probability" => *c / n,
            "percentage" => *c / n * 100.0,
            "countdensity" => *c / w,
            "pdf" => *c / n / w,
            "cumcount" => sum,
            "cdf" => sum / n,
            other => return Err(format!("histcounts: the normalization '{other}' is not supported")),
        };
    }
    let mut out: Vec<MValue> = vec![Matrix::row(counts).into()];
    if nargout > 1 {
        out.push(Matrix::row(edges).into());
    }
    Ok(out)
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
