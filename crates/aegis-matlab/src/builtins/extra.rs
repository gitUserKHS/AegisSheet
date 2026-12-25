//! Tables, regression with its statistics, linear and quadratic programming, equations, and the
//! cash-flow functions of the financial toolbox.

use super::data::{self, Key};
use super::{arg, like, matrix, one, reals, scalar, text_arg, Handled, Outputs};
use crate::index::{index_value, Index};
use crate::interp::Interp;
use crate::ops;
use crate::strings;
use crate::tables::{self, names_of, pick, the_table};
use crate::value::{CellArray, Class, MValue, Matrix, StructValue};
use aegis_stem::finance::{black_scholes, OptionKind};
use aegis_stem::lp::{simplex, LpOutcome, Rel};
use aegis_stem::{calculus, linalg, special};

// ---- groups ----------------------------------------------------------------------------------------

/// Group numbers (1, 2, ... in sorted order) and one representative row per group.
fn groups(columns: &[&MValue]) -> Result<(Vec<usize>, Vec<usize>), String> {
    let keys: Vec<Vec<Key>> = columns.iter().map(|c| data::keys_of(&strings::to_list(c))).collect::<Result<_, _>>()?;
    let n = keys.first().map_or(0, Vec::len);
    if keys.iter().any(|k| k.len() != n) {
        return Err("the grouping variables differ in length".into());
    }
    let compare = |&a: &usize, &b: &usize| keys.iter().map(|k| data::order(&k[a], &k[b])).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(compare);
    let mut number = vec![0; n];
    let mut first = Vec::new();
    for (at, &row) in order.iter().enumerate() {
        if at == 0 || compare(&order[at - 1], &row).is_ne() {
            first.push(row);
        }
        number[row] = first.len();
    }
    Ok((number, first))
}

fn findgroups(args: &[MValue], nargout: usize) -> Outputs {
    let columns: Vec<&MValue> = args.iter().collect();
    let (number, first) = groups(&columns)?;
    let shape = if arg(args, 0)?.dims().0 == 1 { Matrix::row } else { Matrix::column };
    // NaN and NaT belong to no group
    let missing = |i: usize| args.iter().any(|a| matches!(a, MValue::Num(m) if m.class != Class::Char && m.re[i].is_nan()));
    let mut out = vec![MValue::Num(shape((0..number.len()).map(|i| if missing(i) { f64::NAN } else { number[i] as f64 }).collect()))];
    let kept: Vec<usize> = first.into_iter().filter(|&i| !missing(i)).collect();
    for a in args.iter().take(nargout.saturating_sub(1)) {
        out.push(index_value(a, &[Index::List { pos: kept.clone(), rows: kept.len(), cols: 1, mask: false }])?);
    }
    Ok(out)
}

fn splitapply(it: &mut Interp, args: &[MValue], nargout: usize) -> Outputs {
    if args.len() < 3 {
        return Err("splitapply needs a function, the data and the group numbers".into());
    }
    let numbers = reals(args, args.len() - 1)?;
    let count = numbers.iter().filter(|g| !g.is_nan()).fold(0.0f64, |a, &b| a.max(b));
    if numbers.iter().any(|g| !g.is_nan() && (*g < 1.0 || g.fract() != 0.0)) || count > 1e6 {
        return Err("splitapply: group numbers must be positive whole numbers".into());
    }
    let data = &args[1..args.len() - 1];
    let mut columns: Vec<Vec<MValue>> = vec![Vec::new(); nargout.max(1)];
    let MValue::Func(f) = &args[0] else { return Err("splitapply needs a function handle".into()) };
    for g in 1..=count as usize {
        let rows: Vec<usize> = (0..numbers.len()).filter(|&i| numbers[i] == g as f64).collect();
        let part = |v: &MValue| {
            if v.dims().0 == 1 {
                index_value(v, &[Index::List { pos: rows.clone(), rows: 1, cols: rows.len(), mask: false }])
            } else {
                pick(v, &rows)
            }
        };
        let call = data.iter().map(part).collect::<Result<Vec<_>, _>>()?;
        for (k, v) in it.call_handle(f, call, nargout.max(1))?.into_iter().take(columns.len()).enumerate() {
            columns[k].push(v);
        }
    }
    columns.into_iter().map(|c| crate::interp::join(c, true)).collect()
}

/// `groupsummary(T, groupvars, methods, datavars)`
fn groupsummary(args: &[MValue]) -> Outputs {
    let t = the_table(args, 0)?;
    let by = names_of(arg(args, 1)?)?;
    let methods = args.get(2).map(names_of).transpose()?.unwrap_or_default();
    let column = |n: &String| t.get(n).ok_or_else(|| format!("groupsummary: the table has no variable '{n}'"));
    let keys: Vec<&MValue> = by.iter().map(column).collect::<Result<_, _>>()?;
    let numeric = |v: &MValue| matches!(v, MValue::Num(m) if matches!(m.class, Class::Double | Class::Logical));
    let data: Vec<String> = match args.get(3) {
        Some(v) => names_of(v)?,
        None => t.fields.iter().filter(|f| !by.contains(&f.0) && numeric(&f.1)).map(|f| f.0.clone()).collect(),
    };
    let (number, first) = groups(&keys)?;
    let mut out = StructValue::default();
    for (name, key) in by.iter().zip(&keys) {
        out.set(name, pick(key, &first)?);
    }
    let members: Vec<Vec<usize>> = (1..=first.len()).map(|g| (0..number.len()).filter(|&i| number[i] == g).collect()).collect();
    out.set("GroupCount", Matrix::column(members.iter().map(|m| m.len() as f64).collect()).into());
    for method in &methods {
        let f: fn(&[f64]) -> f64 = match method.as_str() {
            "sum" => |v| v.iter().sum(),
            "mean" => |v| v.iter().sum::<f64>() / v.len() as f64,
            "min" => |v| v.iter().copied().fold(f64::NAN, f64::min),
            "max" => |v| v.iter().copied().fold(f64::NAN, f64::max),
            "median" => |v| data::median(v),
            "std" => |v| data::variance(v, false).sqrt(),
            "var" => |v| data::variance(v, false),
            other => return Err(format!("groupsummary: the method '{other}' is not supported (sum, mean, min, max, median, std, var)")),
        };
        for name in &data {
            let m = column(name)?.num()?;
            // as in MATLAB, missing values are left out
            let value = |rows: &Vec<usize>| f(&rows.iter().map(|&i| m.re[i]).filter(|x| !x.is_nan()).collect::<Vec<_>>());
            out.set(&format!("{method}_{name}"), Matrix::column(members.iter().map(value).collect()).into());
        }
    }
    one(tables::value(out))
}

// ---- regression --------------------------------------------------------------------------------------

struct Fit {
    n: usize,
    p: usize,
    b: Vec<f64>,
    se: Vec<f64>,
    fitted: Vec<f64>,
    residual: Vec<f64>,
    leverage: Vec<f64>,
    sse: f64,
    sst: f64,
}

/// Least squares of `y` on the columns of `x` (column-major) by QR.
fn least_squares(y: &[f64], x: &Matrix) -> Result<Fit, String> {
    let (n, p) = (x.rows, x.cols);
    if y.len() != n {
        return Err(format!("y has {} rows and X has {n}", y.len()));
    }
    if n < p || p == 0 {
        return Err(format!("{n} observations are too few for {p} coefficients"));
    }
    let a = ops::stem_matrix(x)?;
    let qr = a.qr();
    if !qr.is_full_rank() {
        return Err("the columns of X depend on each other; leave one of them out".into());
    }
    let b = qr.least_squares(y).map_err(|e| e.to_string())?;
    // the rows of X * inv(R) are those of Q, and inv(R) gives the variances of the coefficients
    let r = Matrix::from_row_major(p, p, &(0..p * p).map(|i| qr.r()[(i / p, i % p)]).collect::<Vec<_>>());
    let ri = ops::left_divide(&r, &ops::identity(p)?)?;
    let q = ops::multiply(x, &ri)?;
    let row_squares = |m: &Matrix, i: usize| (0..m.cols).map(|c| m.at(i, c) * m.at(i, c)).sum::<f64>();
    let fitted: Vec<f64> = (0..n).map(|i| (0..p).map(|c| x.at(i, c) * b[c]).sum()).collect();
    let residual: Vec<f64> = y.iter().zip(&fitted).map(|(a, b)| a - b).collect();
    let sse: f64 = residual.iter().map(|r| r * r).sum();
    let mean = y.iter().sum::<f64>() / n as f64;
    let sst = y.iter().map(|v| (v - mean) * (v - mean)).sum();
    let s = if n > p { (sse / (n - p) as f64).sqrt() } else { f64::NAN };
    let se = (0..p).map(|i| s * row_squares(&ri, i).sqrt()).collect();
    let leverage = (0..n).map(|i| row_squares(&q, i)).collect();
    Ok(Fit { n, p, b, se, fitted, residual, leverage, sse, sst })
}

/// The rows where every value is a number.
fn complete_rows(y: &Matrix, x: &Matrix) -> Vec<usize> {
    (0..x.rows.min(y.len())).filter(|&i| !y.re[i].is_nan() && (0..x.cols).all(|c| !x.at(i, c).is_nan())).collect()
}

fn keep_rows(m: &Matrix, rows: &[usize]) -> Matrix {
    Matrix::new(rows.len(), m.cols, (0..m.cols).flat_map(|c| rows.iter().map(move |&r| m.at(r, c))).collect())
}

fn intervals(centre: &[f64], half: impl Fn(usize) -> f64) -> MValue {
    let n = centre.len();
    let mut re: Vec<f64> = (0..n).map(|i| centre[i] - half(i)).collect();
    re.extend((0..n).map(|i| centre[i] + half(i)));
    Matrix::new(n, 2, re).into()
}

/// `[b, bint, r, rint, stats] = regress(y, X, alpha)`; X needs its own column of ones.
fn regress(args: &[MValue], nargout: usize) -> Outputs {
    let (y, x) = (matrix(args, 0)?, matrix(args, 1)?);
    if y.len() != x.rows || y.is_complex() || x.is_complex() {
        return Err(format!("regress: y has {} rows and X has {}", y.len(), x.rows));
    }
    let alpha = if args.len() > 2 && !args[2].is_empty() { scalar(args, 2)? } else { 0.05 };
    if !(alpha > 0.0 && alpha < 1.0) {
        return Err("regress: alpha must lie between 0 and 1".into());
    }
    let rows = complete_rows(y, x);
    let kept: Vec<f64> = rows.iter().map(|&i| y.re[i]).collect();
    let f = least_squares(&kept, &keep_rows(x, &rows)).map_err(|e| format!("regress: {e}"))?;
    let mut out = vec![Matrix::column(f.b.clone()).into()];
    if nargout < 2 {
        return Ok(out);
    }
    let nu = (f.n - f.p) as f64;
    let t = special::t_inv(1.0 - alpha / 2.0, nu);
    out.push(intervals(&f.b, |i| t * f.se[i]));
    let mut residual = vec![f64::NAN; y.len()];
    rows.iter().zip(&f.residual).for_each(|(&i, r)| residual[i] = *r);
    out.push(Matrix::column(residual).into());
    if nargout > 3 {
        // each residual against a fit without that observation (Belsley, Kuh and Welsch)
        let s2 = f.sse / nu;
        let t = special::t_inv(1.0 - alpha / 2.0, nu - 1.0);
        let half = |i: usize| {
            let free = 1.0 - f.leverage[i];
            if free <= f64::EPSILON.sqrt() {
                return f64::INFINITY;
            }
            let without = ((nu * s2 / (nu - 1.0)) - f.residual[i] * f.residual[i] / ((nu - 1.0) * free)).max(0.0);
            t * (free * without).sqrt()
        };
        let mut both = Matrix::new(y.len(), 2, vec![f64::NAN; y.len() * 2]);
        for (k, &i) in rows.iter().enumerate() {
            both.re[i] = f.residual[k] - half(k);
            both.re[y.len() + i] = f.residual[k] + half(k);
        }
        out.push(both.into());
        let model = (f.p - 1) as f64;
        let mean = kept.iter().sum::<f64>() / f.n as f64;
        let explained: f64 = f.fitted.iter().map(|v| (v - mean) * (v - mean)).sum();
        let ratio = explained / model / s2;
        out.push(Matrix::row(vec![1.0 - f.sse / f.sst, ratio, 1.0 - special::f_cdf(ratio, model, nu), s2]).into());
    }
    Ok(out)
}

/// `fitlm(X, y)`, `fitlm(T)` (the last column is the response) and `fitlm(T, 'y ~ a + b')`.
fn fitlm(args: &[MValue]) -> Outputs {
    let mut names = Vec::new();
    let (y, x, intercept) = if let MValue::Struct(t) = arg(args, 0)? {
        let numbers = |n: &str| -> Result<Vec<f64>, String> {
            let v = t.get(n).ok_or_else(|| format!("fitlm: the table has no variable '{n}'"))?;
            match v {
                MValue::Num(m) if m.cols == 1 && matches!(m.class, Class::Double | Class::Logical) => Ok(m.re.clone()),
                other => Err(format!("fitlm: '{n}' is a {}; only number columns can be used", other.class_name())),
            }
        };
        let (response, terms) = match args.get(1) {
            Some(f) if f.is_text() => {
                let text = f.to_text()?;
                let (left, right) = text.split_once('~').ok_or("fitlm: write the model as 'y ~ x1 + x2'")?;
                (left.trim().to_string(), right.split('+').map(|s| s.trim().to_string()).filter(|s| s != "1").collect::<Vec<_>>())
            }
            _ => {
                let mut all: Vec<String> = t.fields.iter().map(|f| f.0.clone()).collect();
                (all.pop().ok_or("fitlm: the table is empty")?, all)
            }
        };
        let y = numbers(&response)?;
        let mut re = vec![1.0; y.len()];
        for n in &terms {
            re.extend(numbers(n)?);
        }
        names.extend(terms);
        (y.clone(), Matrix::new(y.len(), names.len() + 1, re), true)
    } else {
        let x = matrix(args, 0)?;
        let y = reals(args, 1)?;
        let intercept = !(2..args.len().saturating_sub(1))
            .any(|i| args[i].is_text() && args[i].to_text().is_ok_and(|t| t.eq_ignore_ascii_case("intercept")) && args[i + 1].num().is_ok_and(|m| !m.truthy()));
        let x = if x.rows == 1 && y.len() > 1 { x.transpose(false) } else { x.clone() };
        names = (1..=x.cols).map(|i| format!("x{i}")).collect();
        let mut re = if intercept { vec![1.0; x.rows] } else { Vec::new() };
        re.extend(&x.re);
        (y, Matrix::new(x.rows, x.cols + usize::from(intercept), re), intercept)
    };
    if y.len() != x.rows {
        return Err(format!("fitlm: y has {} rows and X has {}", y.len(), x.rows));
    }
    if intercept {
        names.insert(0, "(Intercept)".into());
    }
    let rows = complete_rows(&Matrix::column(y.clone()), &x);
    let kept: Vec<f64> = rows.iter().map(|&i| y[i]).collect();
    let f = least_squares(&kept, &keep_rows(&x, &rows)).map_err(|e| format!("fitlm: {e}"))?;
    let nu = (f.n - f.p) as f64;
    let sst = if intercept { f.sst } else { kept.iter().map(|v| v * v).sum() };
    let model = (f.p - usize::from(intercept)) as f64;
    let ratio = (sst - f.sse) / model / (f.sse / nu);
    let t: Vec<f64> = f.b.iter().zip(&f.se).map(|(b, s)| b / s).collect();
    let column = |v: Vec<f64>| MValue::Num(Matrix::column(v));
    let make = |fields: Vec<(&str, MValue)>| {
        let mut s = StructValue::default();
        fields.into_iter().for_each(|(n, v)| s.set(n, v));
        MValue::Struct(Box::new(s))
    };
    let n = f.b.len();
    let list = MValue::Cell(CellArray { rows: n, cols: 1, data: names.iter().map(|s| MValue::string(s)).collect() });
    let p_values = t.iter().map(|v| 2.0 * special::t_cdf(-v.abs(), nu)).collect();
    let r2 = 1.0 - f.sse / sst;
    one(make(vec![
        ("CoefficientNames", list.clone()),
        (
            "Coefficients",
            make(vec![("Name", list), ("Estimate", column(f.b.clone())), ("SE", column(f.se.clone())), ("tStat", column(t)), ("pValue", column(p_values))]),
        ),
        ("NumObservations", MValue::scalar(f.n as f64)),
        ("DFE", MValue::scalar(nu)),
        ("RMSE", MValue::scalar((f.sse / nu).sqrt())),
        ("SSE", MValue::scalar(f.sse)),
        ("SST", MValue::scalar(sst)),
        ("Rsquared", make(vec![("Ordinary", MValue::scalar(r2)), ("Adjusted", MValue::scalar(1.0 - (1.0 - r2) * (f.n - usize::from(intercept)) as f64 / nu))])),
        ("Fstat", MValue::scalar(ratio)),
        ("pValue", MValue::scalar(1.0 - special::f_cdf(ratio, model, nu))),
        ("Fitted", column(f.fitted)),
        ("Residuals", column(f.residual)),
    ]))
}

// ---- programming --------------------------------------------------------------------------------------

/// Constraints `a x <= b`, `e x = d` and bounds, as every solver here takes them.
struct Region {
    n: usize,
    a: Vec<Vec<f64>>,
    b: Vec<f64>,
    e: Vec<Vec<f64>>,
    d: Vec<f64>,
}

fn region(args: &[MValue], from: usize, n: usize, what: &str) -> Result<Region, String> {
    let given = |i: usize| args.get(i).filter(|v| !v.is_empty());
    let system = |i: usize| -> Result<(Vec<Vec<f64>>, Vec<f64>), String> {
        let Some(m) = given(i) else { return Ok((Vec::new(), Vec::new())) };
        let m = m.num()?;
        let b = reals(args, i + 1)?;
        if m.cols != n || m.rows != b.len() || m.is_complex() {
            return Err(format!("{what}: a constraint matrix is {}x{} for {n} variables and {} limits", m.rows, m.cols, b.len()));
        }
        Ok(((0..m.rows).map(|r| (0..n).map(|c| m.at(r, c)).collect()).collect(), b))
    };
    let (mut a, mut b) = system(from)?;
    let (e, d) = system(from + 2)?;
    for (at, sign) in [(from + 4, -1.0), (from + 5, 1.0)] {
        if given(at).is_none() {
            continue;
        }
        let limits = reals(args, at)?;
        if limits.len() != n {
            return Err(format!("{what}: {} bounds for {n} variables", limits.len()));
        }
        for (k, v) in limits.into_iter().enumerate().filter(|l| l.1.is_finite()) {
            let mut row = vec![0.0; n];
            row[k] = sign;
            a.push(row);
            b.push(sign * v);
        }
    }
    if a.iter().chain(&e).flatten().chain(&b).chain(&d).any(|v| !v.is_finite()) {
        return Err(format!("{what}: the constraints must be finite numbers"));
    }
    if n > 500 || a.len() + e.len() > 2000 {
        return Err(format!("{what}: at most 500 variables and 2000 constraints are supported"));
    }
    Ok(Region { n, a, b, e, d })
}

enum Best {
    At(Vec<f64>),
    Infeasible,
    Unbounded,
}

/// Minimises `c x` over the region; the simplex method wants x >= 0, so x is written as p - q.
fn linear(c: &[f64], g: &Region) -> Result<Best, String> {
    let twice = |r: &[f64]| r.iter().copied().chain(r.iter().map(|v| -v)).collect::<Vec<f64>>();
    let rows: Vec<Vec<f64>> = g.a.iter().chain(&g.e).map(|r| twice(r)).collect();
    let rel: Vec<Rel> = g.a.iter().map(|_| Rel::Le).chain(g.e.iter().map(|_| Rel::Eq)).collect();
    let limits: Vec<f64> = g.b.iter().chain(&g.d).copied().collect();
    Ok(match simplex(&twice(c), &rows, &rel, &limits, false)? {
        LpOutcome::Optimal { x, .. } => Best::At((0..g.n).map(|i| x[i] - x[g.n + i]).collect()),
        LpOutcome::Infeasible => Best::Infeasible,
        LpOutcome::Unbounded => Best::Unbounded,
    })
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Minimises `x'Hx/2 + f x` for positive definite `H` from a feasible `x`, by the active-set method.
fn active_set(it: &mut Interp, h: &[Vec<f64>], f: &[f64], g: &Region, mut x: Vec<f64>) -> Result<Vec<f64>, String> {
    let n = g.n;
    // equality rows that repeat others would make the system below singular
    let mut fixed: Vec<Vec<f64>> = Vec::new();
    let mut basis: Vec<Vec<f64>> = Vec::new();
    for row in &g.e {
        let mut v = row.clone();
        for _ in 0..2 {
            for q in &basis {
                let d = dot(q, &v);
                v.iter_mut().zip(q).for_each(|(a, b)| *a -= d * b);
            }
        }
        let norm = dot(&v, &v).sqrt();
        if norm > 1e-10 * dot(row, row).sqrt().max(1.0) {
            basis.push(v.iter().map(|a| a / norm).collect());
            fixed.push(row.clone());
        }
    }
    let mut working: Vec<usize> = Vec::new();
    for _ in 0..50 * (n + g.a.len() + 10) {
        it.step()?;
        let size = n + fixed.len() + working.len();
        let rows: Vec<&Vec<f64>> = fixed.iter().chain(working.iter().map(|&i| &g.a[i])).collect();
        let mut k = vec![0.0; size * size];
        for i in 0..n {
            k[i * size..i * size + n].copy_from_slice(&h[i]);
            for (j, r) in rows.iter().enumerate() {
                k[i * size + n + j] = r[i];
                k[(n + j) * size + i] = r[i];
            }
        }
        let gradient: Vec<f64> = (0..n).map(|i| dot(&h[i], &x) + f[i]).collect();
        let mut right: Vec<f64> = gradient.iter().map(|v| -v).collect();
        right.resize(size, 0.0);
        let solved = linalg::Matrix::from_vec(size, size, k).and_then(|m| m.solve(&right)).map_err(|e| e.to_string())?;
        let (step, multipliers) = solved.split_at(n);
        if dot(step, step).sqrt() <= 1e-11 * dot(&x, &x).sqrt().max(1.0) {
            // the constraint that holds the solution back the most is dropped
            let worst = (0..working.len()).min_by(|&i, &j| multipliers[fixed.len() + i].total_cmp(&multipliers[fixed.len() + j]));
            match worst.filter(|&i| multipliers[fixed.len() + i] < -1e-9) {
                Some(i) => {
                    working.remove(i);
                }
                None => return Ok(x),
            }
            continue;
        }
        let mut length = 1.0;
        let mut blocking = None;
        for (i, row) in g.a.iter().enumerate().filter(|(i, _)| !working.contains(i)) {
            let towards = dot(row, step);
            if towards > 1e-12 {
                let room = ((g.b[i] - dot(row, &x)) / towards).max(0.0);
                if room < length {
                    length = room;
                    blocking = Some(i);
                }
            }
        }
        x.iter_mut().zip(step).for_each(|(a, s)| *a += length * s);
        working.extend(blocking);
    }
    Err("quadprog did not reach a solution".into())
}

/// The quadratic programme for positive semidefinite `H`.
fn quadratic(it: &mut Interp, h: &Matrix, f: &[f64], g: &Region) -> Result<Best, String> {
    let n = g.n;
    let mut rows: Vec<Vec<f64>> = (0..n).map(|i| (0..n).map(|j| (h.at(i, j) + h.at(j, i)) / 2.0).collect()).collect();
    let largest = rows.iter().flatten().fold(0.0f64, |a, v| a.max(v.abs()));
    let scale = if largest > 0.0 { largest } else { 1.0 };
    let symmetric = linalg::Matrix::from_rows(&rows).map_err(|e| e.to_string())?;
    let (values, _) = symmetric.eig_symmetric().map_err(|e| e.to_string())?;
    let least = values.iter().copied().fold(f64::INFINITY, f64::min);
    if least < -1e-10 * scale {
        return Err("quadprog: the problem is not convex (H has a negative eigenvalue)".into());
    }
    let mut x = match linear(&vec![0.0; n], g)? {
        Best::At(x) => x,
        other => return Ok(other),
    };
    if least > 1e-10 * scale {
        return active_set(it, &rows, f, g, x).map(Best::At);
    }
    // a flat direction: solve with a small pull towards the last point until that stops moving
    let pull = 1e-6 * scale;
    (0..n).for_each(|i| rows[i][i] += pull);
    for _ in 0..200 {
        let moved: Vec<f64> = f.iter().zip(&x).map(|(f, x)| f - pull * x).collect();
        let next = active_set(it, &rows, &moved, g, x.clone())?;
        let change = next.iter().zip(&x).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
        let size = next.iter().fold(1.0f64, |a, v| a.max(v.abs()));
        x = next;
        if change <= 1e-10 * size {
            return Ok(Best::At(x));
        }
        if size > 1e9 {
            return Ok(Best::Unbounded);
        }
    }
    Ok(Best::Unbounded)
}

/// `[x, fval, exitflag]`, or an error when nobody asked for the exit flag.
fn solution(best: Best, value: impl Fn(&[f64]) -> f64, nargout: usize, what: &str) -> Outputs {
    let flag = match best {
        Best::At(x) => {
            let v = value(&x);
            return Ok(vec![Matrix::column(x).into(), MValue::scalar(v), MValue::scalar(1.0)]);
        }
        Best::Infeasible if nargout < 3 => return Err(format!("{what}: no point satisfies the constraints")),
        Best::Unbounded if nargout < 3 => return Err(format!("{what}: the objective has no lower limit in the constraints")),
        Best::Infeasible => -2.0,
        Best::Unbounded => -3.0,
    };
    Ok(vec![MValue::empty(), MValue::empty(), MValue::scalar(flag)])
}

fn fsolve(it: &mut Interp, args: &[MValue], nargout: usize) -> Outputs {
    let f = arg(args, 0)?.clone();
    let shape = matrix(args, 1)?.clone();
    let mut failure: Option<String> = None;
    let mut call = |x: &[f64], out: &mut [f64]| {
        out.fill(f64::NAN);
        if failure.is_some() {
            return;
        }
        match it.apply(&f, vec![Matrix::new(shape.rows, shape.cols, x.to_vec()).into()]).and_then(MValue::into_num) {
            Ok(m) if m.len() == out.len() && !m.is_complex() => out.copy_from_slice(&m.re),
            Ok(m) => failure = Some(format!("fsolve needs as many equations as unknowns ({} and {})", m.len(), out.len())),
            Err(e) => failure = Some(e),
        }
    };
    let found = calculus::newton_system(&mut call, &shape.re);
    let mut value = vec![0.0; shape.len()];
    if let Ok(x) = &found {
        call(x, &mut value);
    }
    if let Some(e) = failure {
        return Err(e);
    }
    match found {
        Ok(x) => Ok(vec![Matrix::new(shape.rows, shape.cols, x).into(), like(&shape, value).into(), MValue::scalar(1.0)]),
        Err(_) if nargout > 2 => Ok(vec![MValue::Num(shape), MValue::empty(), MValue::scalar(-2.0)]),
        Err(e) => Err(format!("fsolve: {e}")),
    }
}

// ---- cash flows ----------------------------------------------------------------------------------------

/// The rate at which `value` is zero: the root nearest to 10%.
fn rate(value: impl Fn(f64) -> f64) -> f64 {
    let grid: Vec<f64> = (1..=400).map(|k| -0.99 + 0.01 * f64::from(k)).chain((1..=200).map(|k| 3.01 + f64::from(k) * 0.5)).collect();
    let mut best = f64::NAN;
    for w in grid.windows(2) {
        let (a, b) = (value(w[0]), value(w[1]));
        if a == 0.0 || (a < 0.0) != (b < 0.0) {
            let root = if a == 0.0 { w[0] } else { calculus::brent(&value, w[0], w[1], 1e-15).unwrap_or(f64::NAN) };
            if best.is_nan() || (root - 0.1).abs() < (best - 0.1).abs() {
                best = root;
            }
        }
    }
    best
}

/// One result for each column of a matrix of cash flows.
fn by_column(m: &Matrix, f: impl Fn(&[f64]) -> f64) -> Matrix {
    if m.rows == 1 || m.cols == 1 {
        return Matrix::scalar(f(&m.re));
    }
    Matrix::row((0..m.cols).map(|c| f(&m.re[c * m.rows..(c + 1) * m.rows])).collect())
}

fn present(flows: &[f64], r: f64) -> f64 {
    flows.iter().rev().fold(0.0, |sum, c| sum / (1.0 + r) + c)
}

/// The level payment that repays `pv` and leaves `fv`.
fn payment(r: f64, n: f64, pv: f64, fv: f64, due: f64) -> f64 {
    if r == 0.0 {
        return (pv + fv) / n;
    }
    let growth = (1.0 + r).powf(n);
    (pv * growth + fv) * r / ((growth - 1.0) * (1.0 + r * due))
}

/// Calls `f` for every element of the arguments, which are of one size or single values.
fn over(args: &[MValue], defaults: &[f64], needed: usize, f: impl Fn(&[f64]) -> Result<f64, String>) -> Outputs {
    if args.len() < needed {
        return Err("not enough input arguments".into());
    }
    let ms: Vec<Matrix> = (0..needed + defaults.len())
        .map(|i| match args.get(i).filter(|a| !a.is_empty()) {
            Some(a) => a.num().cloned(),
            None if i < needed => Err("not enough input arguments".into()),
            None => Ok(Matrix::scalar(defaults[i - needed])),
        })
        .collect::<Result<_, String>>()?;
    let shape = ms.iter().find(|m| !m.is_scalar()).unwrap_or(&ms[0]);
    if ms.iter().any(|m| !m.is_scalar() && (m.rows, m.cols) != (shape.rows, shape.cols)) {
        return Err("the arguments must have one size or be single values".into());
    }
    let at = |i: usize| ms.iter().map(|m| m.re[if m.is_scalar() { 0 } else { i }]).collect::<Vec<f64>>();
    one(like(shape, (0..shape.len()).map(|i| f(&at(i))).collect::<Result<_, _>>()?))
}

// ---- gaps and grids --------------------------------------------------------------------------------------

/// Fills the NaN of one column.
fn fill(v: &mut [f64], method: &str, constant: f64) -> Result<(), String> {
    let known: Vec<usize> = (0..v.len()).filter(|&i| !v[i].is_nan()).collect();
    let old = v.to_vec();
    for i in (0..v.len()).filter(|&i| old[i].is_nan()) {
        let next = known.partition_point(|&k| k < i);
        let (before, after) = (next.checked_sub(1).map(|k| known[k]), known.get(next).copied());
        v[i] = match method {
            "constant" => constant,
            "previous" => before.map_or(f64::NAN, |k| old[k]),
            "next" => after.map_or(f64::NAN, |k| old[k]),
            "nearest" => match (before, after) {
                (Some(a), Some(b)) => old[if i - a < b - i { a } else { b }],
                (Some(k), None) | (None, Some(k)) => old[k],
                _ => f64::NAN,
            },
            "linear" => {
                // beyond the ends the nearest two values are continued
                let (a, b) = match (before, after) {
                    (Some(a), Some(b)) => (a, b),
                    _ if known.len() < 2 => {
                        v[i] = known.first().map_or(f64::NAN, |&k| old[k]);
                        continue;
                    }
                    (None, _) => (known[0], known[1]),
                    (_, None) => (known[known.len() - 2], known[known.len() - 1]),
                };
                old[a] + (old[b] - old[a]) * (i as f64 - a as f64) / (b as f64 - a as f64)
            }
            other => return Err(format!("fillmissing: the method '{other}' is not supported")),
        };
    }
    Ok(())
}

fn interp2(args: &[MValue]) -> Outputs {
    let full = args.len() >= 5;
    let z = matrix(args, if full { 2 } else { 0 })?;
    let axis = |i: usize, along_columns: bool, n: usize| -> Result<Vec<f64>, String> {
        if !full {
            return Ok((1..=n).map(|k| k as f64).collect());
        }
        let m = matrix(args, i)?;
        // a grid from meshgrid repeats the axis
        let v: Vec<f64> = if m.rows == 1 || m.cols == 1 {
            m.re.clone()
        } else if along_columns {
            (0..m.cols).map(|c| m.at(0, c)).collect()
        } else {
            (0..m.rows).map(|r| m.at(r, 0)).collect()
        };
        if v.len() != n || v.windows(2).any(|w| !(w[1] > w[0])) {
            return Err("interp2: the grid must increase and fit the matrix".into());
        }
        Ok(v)
    };
    let (x, y) = (axis(0, true, z.cols)?, axis(1, false, z.rows)?);
    let from = if full { 3 } else { 1 };
    let (xq, yq) = (matrix(args, from)?, matrix(args, from + 1)?);
    if args.get(from + 2).is_some_and(|m| m.to_text().map_or(true, |t| t != "linear")) {
        return Err("interp2: only 'linear' is supported".into());
    }
    let place = |axis: &[f64], v: f64| -> Option<(usize, f64)> {
        let last = axis.len().checked_sub(2)?;
        if !(v >= axis[0] && v <= axis[last + 1]) {
            return None;
        }
        let k = axis.partition_point(|a| *a <= v).saturating_sub(1).min(last);
        Some((k, (v - axis[k]) / (axis[k + 1] - axis[k])))
    };
    let mut out = Vec::new();
    let (rows, cols) = ops::broadcast(xq, yq, |i, j| {
        out.push(match (place(&x, xq.re[i]), place(&y, yq.re[j])) {
            (Some((c, u)), Some((r, v))) => {
                (1.0 - v) * ((1.0 - u) * z.at(r, c) + u * z.at(r, c + 1)) + v * ((1.0 - u) * z.at(r + 1, c) + u * z.at(r + 1, c + 1))
            }
            _ => f64::NAN,
        });
    })?;
    one(Matrix::new(rows, cols, out))
}

pub fn call(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    Some(match name {
        // ---- groups ----
        "findgroups" => findgroups(args, nargout),
        "splitapply" => splitapply(it, args, nargout),
        "groupsummary" => groupsummary(args),

        // ---- regression and programming ----
        "regress" => regress(args, nargout),
        "fitlm" => fitlm(args),
        "linprog" => (|| {
            let f = reals(args, 0)?;
            let g = region(args, 1, f.len(), name)?;
            solution(linear(&f, &g)?, |x| dot(&f, x), nargout, name)
        })(),
        "quadprog" | "lsqnonneg" => (|| {
            let (h, f, g, d) = if name == "quadprog" {
                let h = matrix(args, 0)?.clone();
                let f = if args.len() > 1 && !args[1].is_empty() { reals(args, 1)? } else { vec![0.0; h.rows] };
                let g = region(args, 2, h.rows, name)?;
                (h, f, g, Vec::new())
            } else {
                // |C x - d|^2 with x >= 0
                let c = matrix(args, 0)?;
                let d = reals(args, 1)?;
                if d.len() != c.rows {
                    return Err(format!("lsqnonneg: d has {} rows and C has {}", d.len(), c.rows));
                }
                let t = c.transpose(false);
                let f = ops::multiply(&t, &Matrix::column(d.clone()))?.re.iter().map(|v| -v).collect();
                let zero = MValue::Num(Matrix::filled(c.cols, 1, 0.0)?);
                let mut bounds = vec![MValue::empty(); 4];
                bounds.push(zero);
                (ops::multiply(&t, c)?, f, region(&bounds, 0, c.cols, name)?, d)
            };
            if h.rows != h.cols || f.len() != h.rows || h.is_complex() || h.re.iter().chain(&f).any(|v| !v.is_finite()) {
                return Err(format!("{name}: H must be a finite square matrix with as many rows as f"));
            }
            let best = quadratic(it, &h, &f, &g)?;
            let constant = dot(&d, &d);
            let half = |x: &[f64]| (0..x.len()).map(|i| x[i] * (0..x.len()).map(|j| h.at(i, j) * x[j]).sum::<f64>()).sum::<f64>() / 2.0 + dot(&f, x);
            solution(best, |x| if name == "quadprog" { half(x) } else { (2.0 * half(x) + constant).max(0.0) }, nargout, name)
        })(),
        "fsolve" => fsolve(it, args, nargout),
        // the solvers here always work to about 1e-10, so the options are only kept, not needed
        "optimset" | "optimoptions" => (|| {
            let mut s = StructValue::default();
            let from = args.len() % 2;
            for pair in args[from..].chunks(2) {
                s.set(&pair[0].to_text()?, pair[1].clone());
            }
            one(MValue::Struct(Box::new(s)))
        })(),

        // ---- cash flows and prices ----
        "irr" => matrix(args, 0).and_then(|m| one(by_column(m, |c| rate(|r| present(c, r))))),
        "pvvar" => scalar(args, 1).and_then(|r| one(by_column(matrix(args, 0)?, |c| present(c, r)))),
        "fvvar" => scalar(args, 1).and_then(|r| one(by_column(matrix(args, 0)?, |c| present(c, r) * (1.0 + r).powi(c.len() as i32 - 1)))),
        "xirr" => (|| {
            let flows = reals(args, 0)?;
            let days = crate::time::day_numbers(arg(args, 1)?)?;
            if flows.len() != days.len() || flows.is_empty() {
                return Err("xirr needs one date for each cash flow".into());
            }
            one(Matrix::scalar(rate(|r| flows.iter().zip(&days).map(|(c, d)| c / (1.0 + r).powf((d - days[0]) / 365.0)).sum())))
        })(),
        "pvfix" => over(args, &[0.0, 0.0], 3, |a| {
            let (r, n, p, extra, due) = (a[0], a[1], a[2], a[3], a[4]);
            let v = (1.0 + r).powf(-n);
            Ok(if r == 0.0 { p * n } else { p * (1.0 - v) / r * (1.0 + r * due) } + extra * v)
        }),
        "fvfix" => over(args, &[0.0, 0.0], 3, |a| {
            let (r, n, p, pv, due) = (a[0], a[1], a[2], a[3], a[4]);
            let v = (1.0 + r).powf(n);
            Ok(if r == 0.0 { p * n } else { p * (v - 1.0) / r * (1.0 + r * due) } + pv * v)
        }),
        "payper" => over(args, &[0.0, 0.0], 3, |a| Ok(payment(a[0], a[1], a[2], a[3], a[4]))),
        "amortize" => (|| {
            // [Principal, Interest, Balance, Payment]
            let (r, n, pv) = (scalar(args, 0)?, arg(args, 1)?.to_count()?, scalar(args, 2)?);
            let (fv, due) = (args.get(3).map_or(Ok(0.0), MValue::to_scalar)?, args.get(4).map_or(Ok(0.0), MValue::to_scalar)?);
            crate::value::check_size(1, n)?;
            let p = payment(r, n as f64, pv, fv, due);
            let (mut principal, mut interest, mut balance) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
            let mut left = pv;
            for k in 0..n {
                let i = if due != 0.0 && k == 0 { 0.0 } else { left * r };
                left -= p - i;
                interest.push(i);
                principal.push(p - i);
                balance.push(left);
            }
            Ok(vec![Matrix::row(principal).into(), Matrix::row(interest).into(), Matrix::row(balance).into(), MValue::scalar(p)])
        })(),
        "blsprice" => {
            let price = |kind: OptionKind| over(args, &[0.0], 5, move |a| black_scholes(kind, a[0], a[1], a[3], a[2], a[4], a[5]).map(|g| g.price));
            price(OptionKind::Call).and_then(|mut call| {
                call.extend(price(OptionKind::Put)?);
                Ok(call)
            })
        }

        // ---- random numbers, gaps, grids ----
        "normrnd" | "unifrnd" => (|| {
            let (a, b) = (scalar(args, 0)?, scalar(args, 1)?);
            let normal = name == "normrnd";
            super::generate(&args[2..], |_, _| if normal { a + b * it.rng.normal() } else { a + (b - a) * it.rng.uniform() })
        })(),
        "bsxfun" => arg(args, 2).and_then(|_| it.apply(&args[0], args[1..].to_vec())).map(|v| vec![v]),
        "fillmissing" => (|| {
            let m = matrix(args, 0)?;
            let method = text_arg(args, 1)?;
            let constant = if method == "constant" { scalar(args, 2)? } else { 0.0 };
            let dim = super::data::dimension(m, args, if method == "constant" { 3 } else { 2 })?;
            let mut out = m.re.clone();
            for s in super::data::slices(m, dim).2 {
                let mut v: Vec<f64> = s.iter().map(|&i| m.re[i]).collect();
                fill(&mut v, &method, constant)?;
                s.iter().zip(v).for_each(|(&i, x)| out[i] = x);
            }
            one(Matrix { class: m.class, ..like(m, out) })
        })(),
        "ismissing" if args.len() > 1 => (|| {
            // the codes that stand for a missing value
            let (v, codes) = (arg(args, 0)?, super::data::keys_of(&args[1])?);
            let keys = super::data::keys_of(v)?;
            // characters are one text here
            let (r, c) = if v.is_char() { (1, 1) } else { v.dims() };
            one(Matrix::new(r, c, keys.iter().map(|k| f64::from(u8::from(codes.contains(k)))).collect()).into_logical())
        })(),
        "ismissing" => arg(args, 0).and_then(|v| match v {
            MValue::Num(m) if m.class != Class::Char => one(like(m, m.re.iter().map(|x| f64::from(u8::from(x.is_nan()))).collect()).into_logical()),
            MValue::Cell(c) => {
                one(Matrix::new(c.rows, c.cols, c.data.iter().map(|x| f64::from(u8::from(x.is_char() && x.is_empty()))).collect()).into_logical())
            }
            other => {
                let (r, c) = other.dims();
                one(Matrix::filled(r, c, 0.0)?.into_logical())
            }
        }),
        "rmmissing" => arg(args, 0).and_then(|v| {
            let (rows, cols) = v.dims();
            let missing = |r: usize, c: usize| match v {
                MValue::Num(m) => m.class != Class::Char && m.at(r, c).is_nan(),
                MValue::Cell(a) => a.data[c * rows + r].is_char() && a.data[c * rows + r].is_empty(),
                _ => false,
            };
            let list = |pos: Vec<usize>| Index::List { rows: 1, cols: pos.len(), pos, mask: false };
            let by_column = match args.get(1).filter(|d| !d.is_empty()) {
                Some(d) if rows > 1 => d.to_count()? == 2,
                _ => rows == 1,
            };
            let idx = if by_column && rows > 1 {
                [Index::All, list((0..cols).filter(|&c| !(0..rows).any(|r| missing(r, c))).collect())]
            } else if by_column {
                [Index::All, list((0..cols).filter(|&c| !missing(0, c)).collect())]
            } else {
                [list((0..rows).filter(|&r| !(0..cols).any(|c| missing(r, c))).collect()), Index::All]
            };
            index_value(v, &idx).map(|v| vec![v])
        }),
        "interp2" => interp2(args),
        _ => return None,
    })
}
