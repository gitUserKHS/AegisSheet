//! Arrays with more than two dimensions. They are kept flat (`MValue::Nd`): the first dimension as
//! rows and all the others side by side as columns, which is how MATLAB sees `A(:, k)` too. The
//! functions for two dimensions refuse them, and the ones that make sense for any number of
//! dimensions are called from here with the flat array.

use crate::builtins::{self, Handled, Outputs};
use crate::index::{self, Index};
use crate::interp::{self, Interp};
use crate::ops;
use crate::strings::StrArray;
use crate::value::{CellArray, Class, MValue, Matrix, NdArray, StructArray, MAX_ELEMENTS};

/// A position that does not exist yet: `gather` gives an empty element for it.
pub const NONE: usize = usize::MAX;
const MAX_DIMS: usize = 16;

/// Drops ones at the end, down to two dimensions.
pub fn trim(mut dims: Vec<usize>) -> Vec<usize> {
    dims.resize(dims.len().max(2), 1);
    while dims.len() > 2 && dims.last() == Some(&1) {
        dims.pop();
    }
    dims
}

pub fn count(dims: &[usize]) -> Result<usize, String> {
    let text = || dims.iter().map(usize::to_string).collect::<Vec<_>>().join("x");
    if dims.len() > MAX_DIMS {
        return Err(format!("arrays have at most {MAX_DIMS} dimensions"));
    }
    if dims.iter().any(|d| *d > MAX_ELEMENTS) {
        return Err(format!("array of {} is too large (limit {MAX_ELEMENTS} elements)", text()));
    }
    dims.iter()
        .try_fold(1usize, |a, d| a.checked_mul(*d))
        .filter(|n| *n <= MAX_ELEMENTS)
        .ok_or_else(|| format!("array of {} is too large (limit {MAX_ELEMENTS} elements)", text()))
}

/// The array without its higher dimensions.
pub fn flat(v: &MValue) -> &MValue {
    match v {
        MValue::Nd(a) => &a.flat,
        other => other,
    }
}

fn into_flat(v: MValue) -> MValue {
    match v {
        MValue::Nd(a) => a.flat,
        other => other,
    }
}

fn with_shape(v: MValue, rows: usize, cols: usize) -> MValue {
    match v {
        MValue::Num(m) => MValue::Num(Matrix { rows, cols, ..m }),
        MValue::Str(s) => MValue::Str(StrArray { rows, cols, data: s.data }),
        MValue::Cell(c) => MValue::Cell(CellArray { rows, cols, data: c.data }),
        MValue::Structs(a) => StructArray { rows, cols, ..*a }.into_value(),
        other => other,
    }
}

/// The same elements in another size.
pub fn shaped(v: MValue, dims: Vec<usize>) -> Result<MValue, String> {
    let total = v.numel();
    if count(&dims)? != total {
        let text = dims.iter().map(usize::to_string).collect::<Vec<_>>().join("x");
        return Err(format!("cannot reshape {total} elements into {text}"));
    }
    let dims = trim(dims);
    let v = into_flat(v);
    if dims.len() == 2 {
        return Ok(with_shape(v, dims[0], dims[1]));
    }
    // a struct on its own stays one: 1x1x1 has been trimmed, so there are none or several here
    let flat = with_shape(v, dims[0], dims[1..].iter().product());
    Ok(MValue::Nd(Box::new(NdArray { dims, flat })))
}

/// The elements at `pos` (`NONE` for new ones) as an array of the given size.
pub fn gather(v: &MValue, pos: &[usize], dims: Vec<usize>) -> Result<MValue, String> {
    let n = count(&dims)?;
    debug_assert_eq!(n, pos.len());
    let (rows, cols) = (1, n);
    let picked = match flat(v) {
        MValue::Num(m) => {
            // there is no date where nothing has been stored
            let fill = if m.class == Class::Datetime { f64::NAN } else { 0.0 };
            let take = |from: &[f64], fill: f64| pos.iter().map(|&p| from.get(p).copied().unwrap_or(fill)).collect::<Vec<f64>>();
            MValue::Num(Matrix { rows, cols, re: take(&m.re, fill), im: m.im.as_ref().map(|im| take(im, 0.0)), class: m.class })
        }
        MValue::Str(s) => MValue::Str(StrArray { rows, cols, data: pos.iter().map(|&p| s.data.get(p).cloned().unwrap_or_default()).collect() }),
        MValue::Cell(c) => MValue::Cell(CellArray { rows, cols, data: pos.iter().map(|&p| c.data.get(p).cloned().unwrap_or_default()).collect() }),
        other => match StructArray::of(other) {
            Some(a) => {
                let empty = vec![MValue::empty(); a.keys.len()];
                let data = pos.iter().map(|&p| a.data.get(p).unwrap_or(&empty).clone()).collect();
                StructArray { rows, cols, keys: a.keys, data }.into_value()
            }
            None if pos == [0] => return Ok(other.clone()),
            None => return Err(format!("a {} is a single value and cannot be indexed like an array", other.class_name())),
        },
    };
    shaped(picked, dims)
}

/// The size as `n` subscripts see it: the last one runs over all the dimensions that are left.
pub fn seen_by(size: &[usize], n: usize) -> Vec<usize> {
    let mut dims = size[..n.min(size.len())].to_vec();
    if n > 0 && size.len() > n {
        dims[n - 1] = size[n - 1..].iter().product();
    }
    dims.resize(n, 1);
    dims
}

/// Positions in column-major order of the elements at `lists[k]` along each dimension.
fn walk(size: &[usize], lists: &[Vec<usize>]) -> Vec<usize> {
    // none at all, however long the other dimensions are
    if lists.iter().any(Vec::is_empty) {
        return Vec::new();
    }
    let mut pos = vec![0];
    let mut stride = 1;
    for (d, list) in size.iter().zip(lists) {
        let mut next = Vec::with_capacity(pos.len() * list.len());
        for &p in list {
            next.extend(pos.iter().map(|&b| if p == NONE || b == NONE { NONE } else { b + p * stride }));
        }
        pos = next;
        stride *= d;
    }
    pos
}

fn lists_of(size: &[usize], idx: &[Index]) -> Result<Vec<Vec<usize>>, String> {
    let lists: Vec<Vec<usize>> = idx.iter().zip(size).map(|(i, &d)| i.positions(d)).collect();
    count(&lists.iter().map(Vec::len).collect::<Vec<_>>())?;
    Ok(lists)
}

/// `v(i, j, k)`, and a list of positions in an array with more dimensions.
pub fn get(v: &MValue, idx: &[Index]) -> Result<MValue, String> {
    let size = seen_by(&v.size(), idx.len());
    let lists = lists_of(&size, idx)?;
    for (list, &d) in lists.iter().zip(&size) {
        if let Some(&p) = list.iter().find(|&&p| p >= d) {
            return Err(index::out_of_bounds(p, d));
        }
    }
    let pos = walk(&size, &lists);
    if let [one] = idx {
        let dims = match one {
            Index::List { rows, cols, mask: false, .. } => vec![*rows, *cols],
            _ => vec![pos.len(), 1],
        };
        return gather(v, &pos, dims);
    }
    gather(v, &pos, lists.iter().map(Vec::len).collect())
}

/// `target(i, j, k) = value`
pub fn set(target: &mut MValue, idx: &[Index], value: &MValue) -> Result<(), String> {
    let full = target.size();
    let n = idx.len();
    let mut size = seen_by(&full, n);
    // a `:` on an empty array takes its length from the values
    let mut lists: Vec<Vec<usize>> = Vec::with_capacity(n);
    let empty = target.is_empty();
    let given = value.size();
    let same_rank = trim(given.clone()).len() == n && idx.iter().zip(&given).all(|(i, &d)| !matches!(i, Index::List { pos, .. } if pos.len() != d));
    let mut long = given.iter().copied().filter(|&d| d != 1);
    for (k, i) in idx.iter().enumerate() {
        lists.push(match i {
            Index::All if empty && size[k] == 0 => {
                let length = if same_rank { given[k] } else { long.next().unwrap_or(1) };
                (0..length).collect()
            }
            other => other.positions(size[k]),
        });
    }
    let total = count(&lists.iter().map(Vec::len).collect::<Vec<_>>())?;
    let amount = value.numel();
    if amount != 1 && amount != total {
        let block = lists.iter().map(|l| l.len().to_string()).collect::<Vec<_>>().join("x");
        return Err(format!("cannot assign {amount} values to a {block} block"));
    }
    let grown: Vec<usize> = lists.iter().zip(&size).map(|(l, &d)| l.iter().max().map_or(d, |m| d.max(m + 1))).collect();
    if grown != size {
        if full.len() > n && grown[n - 1] != size[n - 1] {
            return Err("the array cannot grow here; give a subscript for every dimension".into());
        }
        index::adopt(target, value);
        let all: Vec<Vec<usize>> = grown.iter().zip(&size).map(|(&g, &d)| (0..g).map(|i| if i < d { i } else { NONE }).collect()).collect();
        count(&grown)?;
        let pos = walk(&size, &all);
        // subscripts that stop before the last dimension do not change the ones after it
        let mut dims = grown.clone();
        if full.len() > n {
            dims.truncate(n - 1);
            dims.extend(&full[n - 1..]);
        }
        *target = gather(target, &pos, dims)?;
        size = grown;
    }
    let pos = walk(&size, &lists);
    let linear = [Index::List { rows: 1, cols: pos.len(), pos, mask: false }];
    match target {
        MValue::Nd(a) => index::assign_value(&mut a.flat, &linear, flat(value)),
        other => index::assign_value(other, &linear, flat(value)),
    }
}

/// `v(:, :, k) = []`
pub fn delete(v: &mut MValue, idx: &[Index]) -> Result<(), String> {
    let size = seen_by(&v.size(), idx.len());
    let part = |(i, &d): (&Index, &usize)| matches!(i, Index::List { pos, .. } if !(0..d).all(|k| pos.contains(&k)));
    let partial: Vec<usize> = idx.iter().zip(&size).enumerate().filter(|(_, p)| part(*p)).map(|(k, _)| k).collect();
    let along = match partial[..] {
        [] => idx.iter().position(|i| matches!(i, Index::List { .. })).unwrap_or(0),
        [one] => one,
        _ => return Err("only whole rows, columns or pages can be deleted".into()),
    };
    let drop = idx[along].positions(size[along]);
    if let Some(&p) = drop.iter().find(|&&p| p >= size[along]) {
        return Err(index::out_of_bounds(p, size[along]));
    }
    let lists: Vec<Vec<usize>> = size.iter().enumerate().map(|(k, &d)| (0..d).filter(|i| k != along || !drop.contains(i)).collect()).collect();
    let pos = walk(&size, &lists);
    *v = gather(v, &pos, lists.iter().map(Vec::len).collect())?;
    Ok(())
}

/// Dimension `k` of the result is dimension `order[k]` of `v`.
fn permute(v: &MValue, order: &[usize]) -> Result<MValue, String> {
    let mut size = v.size();
    size.resize(order.len().max(size.len()), 1);
    let mut strides = vec![1; size.len()];
    for k in 1..size.len() {
        strides[k] = strides[k - 1] * size[k - 1];
    }
    let mut pos = Vec::with_capacity(v.numel());
    pos.push(0);
    for &d in order {
        let mut next = Vec::with_capacity(pos.len() * size[d]);
        for i in 0..size[d] {
            next.extend(pos.iter().map(|b| b + i * strides[d]));
        }
        pos = next;
    }
    gather(v, &pos, order.iter().map(|&d| size[d]).collect())
}

fn inverse(order: &[usize]) -> Vec<usize> {
    let mut back = vec![0; order.len()];
    for (k, &d) in order.iter().enumerate() {
        back[d] = k;
    }
    back
}

/// The first dimension that is not 1, counted from zero.
fn first_long(size: &[usize]) -> usize {
    size.iter().position(|&d| d != 1).unwrap_or(0)
}

/// Joins arrays along dimension `dim`, counted from zero.
pub fn cat(items: Vec<MValue>, dim: usize) -> Result<MValue, String> {
    if dim >= MAX_DIMS {
        return Err(format!("arrays have at most {MAX_DIMS} dimensions"));
    }
    if dim < 2 && items.iter().all(|v| !matches!(v, MValue::Nd(_))) {
        return interp::join(items, dim == 0);
    }
    let items: Vec<MValue> = if items.iter().all(|v| v.size() == [0, 0]) { items } else { items.into_iter().filter(|v| v.size() != [0, 0]).collect() };
    let rank = items.iter().map(|v| v.size().len()).max().unwrap_or(2).max(dim + 1);
    let sizes: Vec<Vec<usize>> = items
        .iter()
        .map(|v| {
            let mut s = v.size();
            s.resize(rank, 1);
            s
        })
        .collect();
    let Some(first) = sizes.first() else { return Ok(MValue::empty()) };
    if let Some(k) = sizes.iter().position(|s| (0..rank).any(|d| d != dim && s[d] != first[d])) {
        return Err(format!("the arrays differ in size ({} and {}) outside dimension {}", items[0].size_text(), items[k].size_text(), dim + 1));
    }
    // with the joined dimension last, the arrays only have to be put side by side
    let order: Vec<usize> = (0..rank).filter(|&d| d != dim).chain([dim]).collect();
    let others: usize = order[..rank - 1].iter().map(|&d| first[d]).product();
    let mut size: Vec<usize> = order.iter().map(|&d| first[d]).collect();
    size[rank - 1] = sizes.iter().map(|s| s[dim]).sum();
    let back = inverse(&order);
    if count(&size)? == 0 {
        return gather(&items[0], &[], back.iter().map(|&k| size[k]).collect());
    }
    let parts = items.iter().zip(&sizes).map(|(v, s)| shaped(permute(v, &order)?, vec![others, s[dim]])).collect::<Result<Vec<_>, _>>()?;
    permute(&shaped(interp::join(parts, false)?, size)?, &back)
}

/// The size two arrays have together when single ones are repeated.
fn common(a: &[usize], b: &[usize]) -> Result<Vec<usize>, String> {
    let at = |s: &[usize], k: usize| s.get(k).copied().unwrap_or(1);
    (0..a.len().max(b.len()))
        .map(|k| match (at(a, k), at(b, k)) {
            (x, y) if x == y || y == 1 => Ok(x),
            (1, y) => Ok(y),
            _ => {
                let text = |s: &[usize]| s.iter().map(usize::to_string).collect::<Vec<_>>().join("x");
                Err(format!("array sizes do not match ({} and {})", text(a), text(b)))
            }
        })
        .collect()
}

/// `v` repeated along its single dimensions up to `size`, flat.
fn expanded(v: &MValue, size: &[usize]) -> Result<MValue, String> {
    let mut own = v.size();
    own.resize(size.len(), 1);
    if own == size {
        return Ok(flat(v).clone());
    }
    let lists: Vec<Vec<usize>> = size.iter().zip(&own).map(|(&n, &d)| if d == 1 { vec![0; n] } else { (0..n).collect() }).collect();
    count(size)?;
    let pos = walk(&own, &lists);
    Ok(with_shape(into_flat(gather(v, &pos, vec![1, pos.len()])?), size[0], size[1..].iter().product()))
}

/// Calls `f` with flat arrays of one common size and gives its results that size.
fn together(args: &[MValue], f: impl FnOnce(Vec<MValue>) -> Outputs) -> Outputs {
    let single = |v: &MValue| v.numel() == 1 || v.is_text();
    let mut size = vec![1, 1];
    for a in args.iter().filter(|a| !single(a)) {
        size = common(&size, &a.size())?;
    }
    let plain = args.iter().map(|a| if single(a) { Ok(flat(a).clone()) } else { expanded(a, &size) }).collect::<Result<Vec<_>, _>>()?;
    let total = count(&size)?;
    f(plain)?.into_iter().map(|v| if v.numel() == total { shaped(v, size.clone()) } else { Ok(v) }).collect()
}

/// Operators where one side has more than two dimensions.
pub fn binary(op: &str, a: &MValue, b: &MValue) -> Result<MValue, String> {
    let op = match op {
        "*" | "/" | "\\" | "^" if a.numel() != 1 && b.numel() != 1 => {
            return Err(format!("'{op}' is for matrices with two dimensions; use '.{op}' for element by element, or pagemtimes for page by page"))
        }
        "*" => ".*",
        "/" => "./",
        "\\" => ".\\",
        "^" => ".^",
        other => other,
    };
    let mut out = together(&[a.clone(), b.clone()], |v| ops::binary(op, &v[0], &v[1]).map(|r| vec![r]))?;
    out.pop().ok_or_else(|| "internal: no result".into())
}

// ---- built-in functions ----------------------------------------------------------------------------

/// Functions of single elements.
pub fn by_element(name: &str) -> bool {
    matches!(
        name,
        "sin"
            | "cos"
            | "tan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "asin"
            | "acos"
            | "atan"
            | "asinh"
            | "acosh"
            | "atanh"
            | "sind"
            | "cosd"
            | "tand"
            | "asind"
            | "acosd"
            | "atand"
            | "deg2rad"
            | "rad2deg"
            | "atan2"
            | "hypot"
            | "exp"
            | "expm1"
            | "log"
            | "log2"
            | "log10"
            | "log1p"
            | "sqrt"
            | "realsqrt"
            | "cbrt"
            | "nthroot"
            | "pow2"
            | "nextpow2"
            | "abs"
            | "angle"
            | "arg"
            | "real"
            | "imag"
            | "conj"
            | "complex"
            | "sign"
            | "floor"
            | "ceil"
            | "fix"
            | "round"
            | "mod"
            | "rem"
            | "idivide"
            | "gcd"
            | "lcm"
            | "factorial"
            | "isprime"
            | "gamma"
            | "gammaln"
            | "erf"
            | "erfc"
            | "normcdf"
            | "normpdf"
            | "norminv"
            | "bitand"
            | "bitor"
            | "bitxor"
            | "bitshift"
            | "isnan"
            | "isinf"
            | "isfinite"
            | "not"
            | "uminus"
            | "uplus"
            | "xor"
            | "and"
            | "or"
            | "eq"
            | "ne"
            | "lt"
            | "le"
            | "gt"
            | "ge"
            | "double"
            | "single"
            | "logical"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "string"
            | "ismissing"
            | "num2cell"
            | "cellfun"
            | "arrayfun"
            | "upper"
            | "lower"
            | "strtrim"
            | "strlength"
            | "str2double"
    )
}

/// Functions of the elements as one list or of the kind of array, where the size does not matter.
fn by_list(name: &str) -> bool {
    matches!(
        name,
        "class"
            | "isa"
            | "isnumeric"
            | "isfloat"
            | "isreal"
            | "ischar"
            | "iscell"
            | "isstruct"
            | "islogical"
            | "isbool"
            | "isstring"
            | "iscellstr"
            | "isdatetime"
            | "isduration"
            | "nnz"
            | "find"
            | "fieldnames"
            | "isfield"
            | "numunique"
            | "histcounts"
    )
}

/// Where a function that works along one dimension takes it, and whether it leaves one value.
fn along(name: &str) -> Option<(usize, bool)> {
    Some(match name {
        "sum" | "prod" | "mean" | "average" | "median" | "mode" | "any" | "all" | "range" | "rms" | "nansum" | "nanmean" => (1, true),
        "var" | "std" | "max" | "min" | "skewness" | "kurtosis" => (2, true),
        "cumsum" | "cumprod" | "cummax" | "cummin" | "sort" => (1, false),
        "diff" | "normalize" | "zscore" => (2, false),
        _ => return None,
    })
}

/// The dimensions a function of `along` is told to work along, counted from zero.
fn told(args: &[MValue], at: usize) -> Result<Option<Vec<usize>>, String> {
    let Some(v) = args.get(at).filter(|v| !v.is_empty() && !v.is_text()) else { return Ok(None) };
    let list = v
        .num()?
        .re
        .iter()
        .map(|&d| if d >= 1.0 && d.fract() == 0.0 && d <= MAX_DIMS as f64 { Ok(d as usize - 1) } else { Err(format!("{d} is not a dimension")) })
        .collect::<Result<Vec<_>, _>>()?;
    if (1..list.len()).any(|k| list[..k].contains(&list[k])) {
        return Err("a dimension is named twice".into());
    }
    Ok(Some(list))
}

fn reduce(it: &mut Interp, name: &str, args: &[MValue], nargout: usize, at: usize, single: bool) -> Outputs {
    let v = &args[0];
    let mut size = v.size();
    let dims = told(args, at)?.unwrap_or_else(|| vec![first_long(&size)]);
    if dims.len() > 1 && !single {
        return Err(format!("{name} works along one dimension"));
    }
    size.resize(size.len().max(dims.iter().max().map_or(0, |m| m + 1)), 1);
    let order: Vec<usize> = dims.iter().copied().chain((0..size.len()).filter(|d| !dims.contains(d))).collect();
    let length: usize = dims.iter().map(|&d| size[d]).product();
    let rest: usize = order[dims.len()..].iter().map(|&d| size[d]).product();
    let columns = shaped(permute(v, &order)?, vec![length, rest])?;
    let mut call = vec![columns];
    // everything before the dimension, the dimension as 1, and the options after it
    let mut options: Vec<MValue> = args[1..].to_vec();
    let place = at - 1;
    let before = options.iter().take(place).position(MValue::is_text).unwrap_or(options.len().min(place));
    let after = options.split_off(before);
    call.extend(options);
    let blank = if name == "diff" { MValue::scalar(1.0) } else { MValue::empty() };
    call.resize(at, blank);
    call.push(MValue::scalar(1.0));
    call.extend(after.into_iter().skip_while(|a| !a.is_text()));
    let back = inverse(&order);
    builtins::call(it, name, &call, nargout)
        .unwrap_or_else(|| Err(format!("undefined function '{name}'")))?
        .into_iter()
        .map(|out| {
            let height = out.numel().checked_div(rest).unwrap_or(if single { 1 } else { length });
            let mut shape = vec![height];
            shape.resize(dims.len(), 1);
            shape.extend(order[dims.len()..].iter().map(|&d| size[d]));
            permute(&shaped(out, shape)?, &back)
        })
        .collect()
}

/// `zeros(2, 3, 4)`, `zeros([2 3 4])`: the size, and whatever is not part of it (`'like', x`)
pub fn sizes(args: &[MValue]) -> Result<Vec<usize>, String> {
    let end = args.iter().position(MValue::is_text).unwrap_or(args.len());
    if let Some(word) = args.get(end) {
        // the class of the result does not matter here: every number is a double
        let word = word.to_text()?;
        let known = matches!(word.as_str(), "like" | "double" | "single" | "logical") || word.starts_with("int") || word.starts_with("uint");
        if !known || args.len() > end + if word == "like" { 2 } else { 1 } {
            return Err(format!("'{word}' is not a size or an option here"));
        }
    }
    let one = |x: f64| -> Result<usize, String> {
        if x.fract() == 0.0 && x <= MAX_ELEMENTS as f64 {
            Ok(x.max(0.0) as usize)
        } else {
            Err(format!("expected a whole number up to {MAX_ELEMENTS}, got {x}"))
        }
    };
    let dims = match &args[..end] {
        [] => vec![1, 1],
        [v] => {
            let m = v.num()?;
            match m.re[..] {
                [n] => vec![one(n)?; 2],
                [] => vec![0, 0],
                _ => m.re.iter().map(|&x| one(x)).collect::<Result<_, _>>()?,
            }
        }
        several => several.iter().map(|a| a.to_scalar().and_then(one)).collect::<Result<_, _>>()?,
    };
    Ok(trim(dims))
}

/// How many arguments of a function that builds an array come before its size.
fn builds(name: &str) -> Option<usize> {
    match name {
        "zeros" | "ones" | "rand" | "randn" | "NaN" | "nan" | "NA" | "Inf" | "inf" | "true" | "false" | "cell" | "strings" | "NaT" => Some(0),
        "randi" => Some(1),
        "normrnd" | "unifrnd" => Some(2),
        _ => None,
    }
}

fn reshape(args: &[MValue]) -> Outputs {
    let v = builtins::arg(args, 0)?;
    let total = v.numel();
    let mut open = None;
    let mut dims = Vec::new();
    if args.len() == 2 {
        dims = sizes(&args[1..])?;
        if args[1].numel() < 2 {
            return Err("reshape needs at least two sizes".into());
        }
    } else {
        for (k, a) in args[1..].iter().enumerate() {
            if a.is_empty() {
                if open.replace(k).is_some() {
                    return Err("reshape can work out only one size".into());
                }
                dims.push(1);
            } else {
                dims.push(a.to_count()?);
            }
        }
    }
    if dims.len() < 2 {
        return Err("reshape needs at least two sizes".into());
    }
    if let Some(k) = open {
        let known = count(&dims)?;
        if known == 0 || !total.is_multiple_of(known) {
            return Err(format!("cannot reshape {total} elements into rows of {known}"));
        }
        dims[k] = total / known;
    }
    Ok(vec![shaped(v.clone(), dims)?])
}

/// `[X, Y, Z] = meshgrid(x, y, z)` and `ndgrid` with any number of vectors
fn grids(name: &str, args: &[MValue], nargout: usize) -> Outputs {
    builtins::arg(args, 0)?;
    let mut axes: Vec<Vec<f64>> = (0..args.len()).map(|i| builtins::reals(args, i)).collect::<Result<_, _>>()?;
    if let [one] = &axes[..] {
        axes = vec![one.clone(); nargout.max(2)];
    }
    if name == "meshgrid" {
        if axes.len() > 3 {
            return Err("meshgrid takes up to three vectors; ndgrid takes more".into());
        }
        axes.swap(0, 1);
    }
    let size: Vec<usize> = axes.iter().map(Vec::len).collect();
    count(&size)?;
    let mut out = Vec::with_capacity(axes.len());
    for (k, axis) in axes.iter().enumerate() {
        let inner: usize = size[..k].iter().product();
        let outer: usize = size[k + 1..].iter().product();
        let re: Vec<f64> = (0..outer).flat_map(|_| axis.iter().flat_map(move |&x| std::iter::repeat_n(x, inner))).collect();
        out.push(shaped(Matrix::new(1, re.len(), re).into(), size.clone())?);
    }
    if name == "meshgrid" {
        out.swap(0, 1);
    }
    Ok(out)
}

fn page_multiply(a: &MValue, b: &MValue) -> Outputs {
    let (sa, sb) = (a.size(), b.size());
    let pages = common(&sa[2..], &sb[2..])?;
    let widen = |v: &MValue, s: &[usize]| {
        let mut size = s[..2].to_vec();
        size.extend(&pages);
        expanded(v, &size)
    };
    let (fa, fb) = (widen(a, &sa)?, widen(b, &sb)?);
    let total = count(&pages)?;
    let page = |v: &MValue, s: &[usize], k: usize| {
        let n = s[0] * s[1];
        gather(v, &(k * n..(k + 1) * n).collect::<Vec<_>>(), s[..2].to_vec())
    };
    let mut parts = Vec::with_capacity(total);
    for k in 0..total {
        parts.push(ops::binary("*", &page(&fa, &sa, k)?, &page(&fb, &sb, k)?)?);
    }
    let mut size = parts.first().map_or(vec![sa[0], sb[1]], MValue::size);
    size.extend(&pages);
    Ok(vec![shaped(interp::join(parts, false)?, size)?])
}

/// What a dimension argument says, counted from zero.
fn dimension(v: &MValue) -> Result<usize, String> {
    match v.to_count()? {
        d if (1..=MAX_DIMS).contains(&d) => Ok(d - 1),
        d => Err(format!("{d} is not a dimension")),
    }
}

/// Functions for any number of dimensions; `None` leaves the call to the ones for two.
pub fn call(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    let deep = args.iter().any(|a| matches!(a, MValue::Nd(_)));
    if let Some(from) = builds(name).filter(|f| args.len() > *f) {
        // sizes that cannot be read are reported by the function itself
        if let Ok(dims) = sizes(&args[from..]).map(|d| if deep { Vec::new() } else { d }) {
            if dims.len() > 2 {
                return Some((|| {
                    count(&dims)?;
                    let mut call = args[..from].to_vec();
                    call.extend([MValue::scalar(dims[0] as f64), MValue::scalar(dims[1..].iter().product::<usize>() as f64)]);
                    call.extend(args[from..].iter().skip_while(|a| !a.is_text()).cloned());
                    let made = builtins::call(it, name, &call, nargout).unwrap_or_else(|| Err(format!("undefined function '{name}'")))?;
                    made.into_iter().map(|v| shaped(v, dims.clone())).collect()
                })());
            }
        }
    }
    let first = args.first();
    Some(match name {
        "size" => (|| {
            let size = builtins::arg(args, 0)?.size();
            let at = |d: usize| MValue::scalar(size.get(d).copied().unwrap_or(1) as f64);
            if args.len() > 1 {
                let dims = args[1..].iter().map(|a| Ok(a.num()?.re.clone())).collect::<Result<Vec<_>, String>>()?.concat();
                let which = dims.iter().map(|&d| dimension(&MValue::scalar(d))).collect::<Result<Vec<_>, _>>()?;
                if nargout > 1 {
                    return Ok(which.into_iter().map(at).collect());
                }
                return Ok(vec![Matrix::row(which.iter().map(|&d| size.get(d).copied().unwrap_or(1) as f64).collect()).into()]);
            }
            if nargout < 2 {
                return Ok(vec![Matrix::row(size.iter().map(|&d| d as f64).collect()).into()]);
            }
            // the last output takes all the dimensions that are left
            Ok(seen_by(&size, nargout).into_iter().map(|d| MValue::scalar(d as f64)).collect())
        })(),
        "ndims" => builtins::arg(args, 0).map(|v| vec![MValue::scalar(v.size().len() as f64)]),
        "length" => builtins::arg(args, 0).map(|v| {
            let size = v.size();
            vec![MValue::scalar(if size.contains(&0) { 0 } else { size.into_iter().max().unwrap_or(0) } as f64)]
        }),
        "reshape" => reshape(args),
        "cat" => (|| {
            let dim = dimension(builtins::arg(args, 0)?)?;
            Ok(vec![cat(args[1..].to_vec(), dim)?])
        })(),
        "horzcat" | "vertcat" if deep => cat(args.to_vec(), usize::from(name == "horzcat")).map(|v| vec![v]),
        "squeeze" => builtins::arg(args, 0).and_then(|v| {
            let size = v.size();
            if size.len() == 2 {
                return Ok(vec![v.clone()]);
            }
            Ok(vec![shaped(v.clone(), size.into_iter().filter(|d| *d != 1).collect())?])
        }),
        "permute" | "ipermute" => (|| {
            let v = builtins::arg(args, 0)?;
            let order = told(args, 1)?.ok_or("permute needs the new order of the dimensions")?;
            if order.len() < v.size().len() || order.iter().any(|&d| d >= order.len()) {
                return Err(format!("{name}: the order must name each of the {} dimensions once", v.size().len()));
            }
            Ok(vec![permute(v, &if name == "permute" { order } else { inverse(&order) })?])
        })(),
        "repmat" => (|| {
            let v = builtins::arg(args, 0)?;
            let times = sizes(&args[1..])?;
            let mut size = v.size();
            let rank = size.len().max(times.len());
            size.resize(rank, 1);
            let grown: Vec<usize> = (0..rank).map(|k| size[k].saturating_mul(times.get(k).copied().unwrap_or(1))).collect();
            count(&grown)?;
            let lists: Vec<Vec<usize>> = grown.iter().zip(&size).map(|(&n, &d)| (0..n).map(|i| i % d).collect()).collect();
            Ok(vec![gather(v, &walk(&size, &lists), grown)?])
        })(),
        "flip" | "fliplr" | "flipud" | "circshift" => (|| {
            let v = builtins::arg(args, 0)?;
            let size = v.size();
            let mut lists: Vec<Vec<usize>> = size.iter().map(|&d| (0..d).collect()).collect();
            if name == "circshift" {
                let by = builtins::reals(args, 1)?;
                let start = match args.get(2) {
                    Some(d) => dimension(d)?,
                    None if by.len() == 1 => first_long(&size),
                    None => 0,
                };
                for (k, list) in by.iter().zip(lists.iter_mut().skip(start)) {
                    let n = list.len() as i64;
                    list.iter_mut().for_each(|i| *i = (*i as i64 - *k as i64).rem_euclid(n.max(1)) as usize);
                }
            } else {
                let dim = match (name, args.get(1)) {
                    ("fliplr", _) => 1,
                    ("flipud", _) => 0,
                    (_, Some(d)) => dimension(d)?,
                    _ => first_long(&size),
                };
                if let Some(list) = lists.get_mut(dim) {
                    list.reverse();
                }
            }
            Ok(vec![gather(v, &walk(&size, &lists), size.clone())?])
        })(),
        "meshgrid" | "ndgrid" if args.len() > 2 || nargout > 2 => grids(name, args, nargout),
        "pagemtimes" => (|| page_multiply(builtins::arg(args, 0)?, builtins::arg(args, 1)?))(),
        "pagetranspose" | "pagectranspose" => builtins::arg(args, 0).and_then(|v| {
            let mut order: Vec<usize> = (0..v.size().len()).collect();
            order.swap(0, 1);
            let turned = permute(v, &order)?;
            if name == "pagetranspose" {
                return Ok(vec![turned]);
            }
            builtins::call(it, "conj", &[turned], 1).unwrap_or_else(|| Err("conj".into()))
        }),
        "sub2ind" if args.len() > 3 => (|| {
            let size = builtins::reals(args, 0)?;
            let first = builtins::matrix(args, 1)?;
            let mut out = vec![1.0; first.len()];
            let mut stride = 1.0;
            for (k, a) in args[1..].iter().enumerate() {
                let subs = a.num()?;
                let limit = size.get(k).copied().unwrap_or(1.0);
                if subs.len() != out.len() {
                    return Err("sub2ind: subscripts differ in length".into());
                }
                if subs.re.iter().any(|&s| s < 1.0 || s > limit) {
                    return Err("sub2ind: subscript out of range".into());
                }
                out.iter_mut().zip(&subs.re).for_each(|(o, s)| *o += (s - 1.0) * stride);
                stride *= limit;
            }
            builtins::one(builtins::like(first, out))
        })(),
        "ind2sub" if nargout > 2 => (|| {
            let size: Vec<usize> = builtins::reals(args, 0)?.iter().map(|d| d.max(0.0) as usize).collect();
            let m = builtins::matrix(args, 1)?;
            let dims = seen_by(&size, nargout);
            let mut left: Vec<f64> = m.re.iter().map(|i| i - 1.0).collect();
            let mut out = Vec::with_capacity(nargout);
            for (k, &d) in dims.iter().enumerate() {
                let d = d.max(1) as f64;
                let last = k + 1 == nargout;
                out.push(MValue::Num(builtins::like(m, left.iter().map(|i| if last { i + 1.0 } else { i % d + 1.0 }).collect())));
                left.iter_mut().for_each(|i| *i = (*i / d).floor());
            }
            Ok(out)
        })(),
        "isvector" | "isrow" | "iscolumn" | "ismatrix" | "issquare" if deep => Ok(vec![MValue::boolean(false)]),
        "isequal" | "isequaln" if deep => (|| {
            builtins::arg(args, 1)?;
            if args.iter().any(|a| a.size() != args[0].size()) {
                return Ok(vec![MValue::boolean(false)]);
            }
            let plain: Vec<MValue> = args.iter().map(|a| flat(a).clone()).collect();
            builtins::call(it, name, &plain, nargout).unwrap_or_else(|| Err("isequal".into()))
        })(),
        "unique" | "union" | "intersect" | "setdiff" | "setxor" | "histogram" | "hist" if deep => {
            // the elements as one column
            let plain: Result<Vec<MValue>, String> =
                args.iter().map(|a| if matches!(a, MValue::Nd(_)) { shaped(a.clone(), vec![a.numel(), 1]) } else { Ok(a.clone()) }).collect();
            return match plain {
                Ok(p) => builtins::call(it, name, &p, nargout),
                Err(e) => Some(Err(e)),
            };
        }
        "ismember" if deep => (|| {
            let plain: Vec<MValue> = args.iter().map(|a| flat(a).clone()).collect();
            let out = builtins::call(it, name, &plain, nargout).unwrap_or_else(|| Err("ismember".into()))?;
            out.into_iter().map(|v| shaped(v, args[0].size())).collect()
        })(),
        "max" | "min" if args.get(1).is_some_and(|b| !b.is_empty() && !b.is_text()) => {
            if !deep {
                return None;
            }
            together(args, |plain| builtins::call(it, name, &plain, nargout).unwrap_or_else(|| Err(name.into())))
        }
        _ => {
            if let (Some((at, single)), Some(v)) = (along(name), first) {
                // max(A, [], 'all'): one list
                if deep && args.iter().skip(1).any(|a| a.is_text() && a.to_text().is_ok_and(|t| t.eq_ignore_ascii_case("all"))) {
                    let plain: Vec<MValue> = args.iter().map(|a| flat(a).clone()).collect();
                    return builtins::call(it, name, &plain, nargout);
                }
                let several = single && !v.is_empty() && args.get(at).is_some_and(|a| a.numel() > 1 && !a.is_text());
                if args.iter().skip(1).any(|a| matches!(a, MValue::Nd(_))) {
                    return Some(Err(format!("{name}: only the first argument may have more than two dimensions")));
                }
                if deep || several {
                    return Some(reduce(it, name, args, nargout, at, single));
                }
                return None;
            }
            if !deep {
                return None;
            }
            if by_element(name) {
                together(args, |plain| builtins::call(it, name, &plain, nargout).unwrap_or_else(|| Err(name.into())))
            } else if by_list(name) {
                let plain: Vec<MValue> = args.iter().map(|a| flat(a).clone()).collect();
                return builtins::call(it, name, &plain, nargout);
            } else {
                return None;
            }
        }
    })
}
