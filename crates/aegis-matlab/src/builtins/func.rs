//! Cell arrays, structs, higher-order functions and the numerical solvers that take a function.

use super::{arg, matrix, one, reals, scalar, text_arg, Handled, Outputs};
use crate::interp::{join, Interp};
use crate::value::{check_size, CellArray, Func, MValue, Matrix, StructValue};
use aegis_stem::{calculus, ode, optimize};

fn is_function(v: &MValue) -> bool {
    matches!(v, MValue::Func(_))
}

/// `cellfun` / `arrayfun`
fn map(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Outputs {
    let mut f = arg(args, 0)?.clone();
    if f.is_char() {
        f = MValue::Func(Func::Named(f.to_text()?));
    }
    let mut data_end = args.len();
    let mut uniform = true;
    let mut error_handler = None;
    let mut i = 1;
    while i < args.len() {
        if args[i].is_char() && i + 1 < args.len() {
            let key = args[i].to_text()?.to_ascii_lowercase();
            if key == "uniformoutput" || key == "errorhandler" {
                data_end = data_end.min(i);
                if key == "uniformoutput" {
                    uniform = args[i + 1].num()?.truthy();
                } else {
                    error_handler = Some(args[i + 1].clone());
                }
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    let data = &args[1..data_end];
    let first = data.first().ok_or("not enough input arguments")?;
    let (rows, cols) = first.dims();
    let n = rows * cols;
    if data.iter().any(|d| d.numel() != n) {
        return Err(format!("{name}: all inputs must have the same number of elements"));
    }
    // cellfun('isempty', c) and friends work on the cell contents
    let outputs = nargout.max(1);
    let mut results: Vec<Vec<MValue>> = vec![Vec::with_capacity(n); outputs];
    for k in 0..n {
        let mut call_args = Vec::with_capacity(data.len());
        for d in data {
            call_args.push(match d {
                MValue::Cell(c) if name == "cellfun" => c.data[k].clone(),
                _ if name == "cellfun" => return Err("cellfun needs cell arrays".into()),
                other => crate::index::index_value(other, &[crate::index::Index::List { pos: vec![k], rows: 1, cols: 1, mask: false }])?,
            });
        }
        let MValue::Func(handle) = &f else { return Err(format!("{name} needs a function handle")) };
        let returned = match it.call_handle(handle, call_args.clone(), nargout) {
            Ok(v) => v,
            Err(e) => match &error_handler {
                Some(MValue::Func(h)) => {
                    let mut info = StructValue::default();
                    info.set("message", MValue::string(&e));
                    info.set("index", MValue::scalar((k + 1) as f64));
                    let mut all = vec![MValue::Struct(Box::new(info))];
                    all.extend(call_args);
                    it.call_handle(h, all, nargout)?
                }
                _ => return Err(e),
            },
        };
        if returned.len() < nargout {
            return Err(format!("{name}: the function did not return enough values"));
        }
        for (o, v) in returned.into_iter().take(outputs).enumerate() {
            results[o].push(v);
        }
    }
    // functions called for their effect return nothing
    if results[0].is_empty() && n > 0 && nargout == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(outputs);
    for values in results {
        if values.len() != n {
            return Err(format!("{name}: the function did not return a value for every element"));
        }
        if !uniform {
            out.push(MValue::Cell(CellArray { rows, cols, data: values }));
            continue;
        }
        let mut re = Vec::with_capacity(n);
        let mut im = Vec::with_capacity(n);
        let mut logical = n > 0;
        for v in &values {
            let m = v.num().map_err(|_| format!("{name}: non-scalar or non-numeric result; add 'UniformOutput', false"))?;
            if m.len() != 1 {
                return Err(format!("{name}: the function must return scalars, or add 'UniformOutput', false"));
            }
            logical &= m.class == crate::value::Class::Logical;
            re.push(m.re[0]);
            im.push(m.im.as_ref().map_or(0.0, |v| v[0]));
        }
        let complex = im.iter().any(|v| *v != 0.0);
        let mut m = Matrix::new(rows, cols, re);
        if complex {
            m.im = Some(im);
        }
        out.push(MValue::Num(if logical { m.into_logical() } else { m }));
    }
    Ok(out)
}

fn scalar_function<'f, 'a>(it: &'f mut Interp<'a>, f: &'f MValue, failure: &'f mut Option<String>) -> impl FnMut(f64) -> f64 + use<'f, 'a> {
    move |x| {
        if failure.is_some() {
            return f64::NAN;
        }
        match it.apply(f, vec![MValue::scalar(x)]).and_then(|v| v.to_scalar()) {
            Ok(y) => y,
            Err(e) => {
                *failure = Some(e);
                f64::NAN
            }
        }
    }
}

fn function_arg(args: &[MValue]) -> Result<MValue, String> {
    let f = arg(args, 0)?;
    if is_function(f) {
        Ok(f.clone())
    } else {
        Ok(MValue::Func(Func::Named(f.to_text()?)))
    }
}

fn integral(it: &mut Interp, args: &[MValue]) -> Outputs {
    let f = function_arg(args)?;
    let a = scalar(args, 1)?;
    let b = scalar(args, 2)?;
    let mut failure = None;
    let result = calculus::integrate(scalar_function(it, &f, &mut failure), a, b, 1e-10);
    if let Some(e) = failure {
        return Err(e);
    }
    one(Matrix::scalar(result?.value))
}

fn fzero(it: &mut Interp, args: &[MValue], nargout: usize) -> Outputs {
    let f = function_arg(args)?;
    let x0 = reals(args, 1)?;
    let mut failure = None;
    let root = match x0.len() {
        1 => calculus::find_root(scalar_function(it, &f, &mut failure), x0[0]),
        2 => calculus::brent(scalar_function(it, &f, &mut failure), x0[0], x0[1], 1e-14),
        _ => Err("fzero needs a starting point or a bracket [a b]".into()),
    };
    if let Some(e) = failure {
        return Err(e);
    }
    let root = root?;
    let mut out = vec![MValue::scalar(root)];
    if nargout > 1 {
        out.push(it.apply(&f, vec![MValue::scalar(root)])?);
    }
    if nargout > 2 {
        out.push(MValue::scalar(1.0));
    }
    Ok(out)
}

fn fminsearch(it: &mut Interp, args: &[MValue], nargout: usize, bounded: bool) -> Outputs {
    let f = function_arg(args)?;
    let shape = if bounded { Matrix::scalar(0.0) } else { matrix(args, 1)?.clone() };
    let mut problem = if bounded {
        let a = scalar(args, 1)?;
        let b = scalar(args, 2)?;
        if !(a.is_finite() && b.is_finite() && a < b) {
            return Err("fminbnd needs finite bounds a < b".into());
        }
        let mut p = optimize::Problem::new(vec![a + (b - a) * 0.381_966]);
        p.bounds = vec![(a, b)];
        p
    } else {
        optimize::Problem::new(reals(args, 1)?)
    };
    problem.max_evals = 20_000;
    problem.tol = 1e-12;
    let mut failure: Option<String> = None;
    let evaluate = |x: &[f64]| {
        if failure.is_some() {
            return f64::INFINITY;
        }
        let point = Matrix::new(shape.rows, shape.cols, x.to_vec());
        match it.apply(&f, vec![point.into()]).and_then(|v| v.to_scalar()) {
            Ok(y) => y,
            Err(e) => {
                failure = Some(e);
                f64::INFINITY
            }
        }
    };
    let result = optimize::optimize(evaluate, &problem, optimize::Algorithm::NelderMead);
    if let Some(e) = failure {
        return Err(e);
    }
    let mut r = result?;
    // a one-dimensional minimum is polished with a parabolic step
    if r.x.len() == 1 {
        let (lo, hi) = problem.bounds[0];
        for h in [1e-4, 1e-6] {
            let x = r.x[0];
            let step = h * x.abs().max(1.0);
            let at = |it: &mut Interp, v: f64| it.apply(&f, vec![Matrix::new(shape.rows, shape.cols, vec![v]).into()]).and_then(|v| v.to_scalar());
            let (m, c, p) = (at(it, x - step)?, at(it, x)?, at(it, x + step)?);
            let curvature = m - 2.0 * c + p;
            if curvature > 0.0 {
                let next = (x - step * (p - m) / (2.0 * curvature)).clamp(lo, hi);
                let value = at(it, next)?;
                if value <= c {
                    r.x[0] = next;
                    r.value = value;
                }
            }
        }
    }
    let mut out = vec![MValue::Num(Matrix::new(shape.rows, shape.cols, r.x))];
    if nargout > 1 {
        out.push(MValue::scalar(r.value));
    }
    if nargout > 2 {
        out.push(MValue::scalar(f64::from(u8::from(r.converged))));
    }
    Ok(out)
}

fn ode_solver(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Outputs {
    let f = function_arg(args)?;
    let span = reals(args, 1)?;
    let y0 = reals(args, 2)?;
    if span.len() < 2 || span.iter().any(|v| !v.is_finite()) {
        return Err(format!("{name}: tspan needs at least a start and an end"));
    }
    let n = y0.len();
    if n == 0 || n > 200 {
        return Err(format!("{name}: between 1 and 200 state variables are supported"));
    }
    if span.len() > 100_000 {
        return Err(format!("{name}: too many output times"));
    }
    let options = |dt: f64| ode::Options {
        method: if name == "ode15s" || name == "ode23s" { ode::Method::Implicit } else { ode::Method::Rk45 },
        dt,
        rtol: 1e-8,
        atol: 1e-10,
        max_steps: 200_000,
        max_rows: 100_000,
    };
    let mut failure: Option<String> = None;
    let mut times = vec![span[0]];
    let mut states = vec![y0.clone()];
    let mut state = y0.clone();
    // two numbers give a dense output grid, more give exactly those times
    let intervals: Vec<(f64, f64, f64)> = if span.len() == 2 {
        let length = (span[1] - span[0]).abs();
        vec![(span[0], span[1], if length > 0.0 { length / 100.0 } else { 1.0 })]
    } else {
        span.windows(2).map(|w| (w[0], w[1], (w[1] - w[0]).abs().max(f64::MIN_POSITIVE))).collect()
    };
    for (t0, t1, dt) in intervals {
        let derivative = |t: f64, y: &[f64], dy: &mut [f64]| {
            if failure.is_none() {
                let result = it.step().and_then(|()| it.apply(&f, vec![MValue::scalar(t), Matrix::column(y.to_vec()).into()]));
                match result.and_then(|v| v.into_num()) {
                    Ok(m) if m.len() == dy.len() && !m.is_complex() => {
                        dy.copy_from_slice(&m.re);
                        return;
                    }
                    Ok(m) => failure = Some(format!("{name}: the function must return {} real values, got {}", dy.len(), m.len())),
                    Err(e) => failure = Some(e),
                }
            }
            dy.iter_mut().for_each(|v| *v = f64::NAN);
        };
        let solved = ode::solve(derivative, t0, &state, t1, &options(dt));
        if let Some(e) = failure {
            return Err(e);
        }
        let solution = solved.map_err(|e| format!("{name}: {e}"))?;
        times.extend(solution.t.iter().skip(1));
        states.extend(solution.y.iter().skip(1).cloned());
        state = states.last().cloned().unwrap_or(state);
    }
    let rows = times.len();
    check_size(rows, n)?;
    let mut flat = Vec::with_capacity(rows * n);
    for c in 0..n {
        flat.extend(states.iter().map(|s| s[c]));
    }
    let t = MValue::Num(Matrix::column(times));
    let y = MValue::Num(Matrix::new(rows, n, flat));
    if nargout >= 2 {
        Ok(vec![t, y])
    } else {
        let mut s = StructValue::default();
        s.set("x", t);
        s.set("y", y);
        Ok(vec![MValue::Struct(Box::new(s))])
    }
}

fn structure(args: &[MValue]) -> Outputs {
    if !args.len().is_multiple_of(2) {
        return Err("struct needs name/value pairs".into());
    }
    let mut s = StructValue::default();
    for pair in args.chunks(2) {
        let name = pair[0].to_text()?;
        let value = match &pair[1] {
            // a one-element cell stands for its content
            MValue::Cell(c) if c.data.len() == 1 => c.data[0].clone(),
            MValue::Cell(c) if !c.data.is_empty() => return Err("struct arrays are not supported".into()),
            other => other.clone(),
        };
        s.set(&name, value);
    }
    one(MValue::Struct(Box::new(s)))
}

fn the_struct(args: &[MValue]) -> Result<&StructValue, String> {
    match arg(args, 0)? {
        MValue::Struct(s) => Ok(s),
        other => Err(format!("expected a struct, got a {}", other.class_name())),
    }
}

fn the_cell(args: &[MValue], i: usize) -> Result<&CellArray, String> {
    match arg(args, i)? {
        MValue::Cell(c) => Ok(c),
        other => Err(format!("expected a cell array, got a {}", other.class_name())),
    }
}

pub fn call(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    Some(match name {
        // ---- cells and structs ----
        "cell" => (|| {
            let r = if args.is_empty() { 0 } else { arg(args, 0)?.to_count()? };
            let c = if args.len() > 1 { arg(args, 1)?.to_count()? } else { r };
            let n = check_size(r, c)?;
            one(MValue::Cell(CellArray { rows: r, cols: c, data: vec![MValue::empty(); n] }))
        })(),
        "struct" => structure(args),
        "fieldnames" => the_struct(args).and_then(|s| {
            let data: Vec<MValue> = s.fields.iter().map(|f| MValue::string(&f.0)).collect();
            let n = data.len();
            one(MValue::Cell(CellArray { rows: n, cols: usize::from(n > 0), data }))
        }),
        "isfield" => (|| {
            let has = |n: &MValue| matches!(args.first(), Some(MValue::Struct(s)) if n.to_text().is_ok_and(|n| s.get(&n).is_some()));
            match arg(args, 1)? {
                MValue::Cell(c) => one(Matrix::new(c.rows, c.cols, c.data.iter().map(|n| f64::from(u8::from(has(n)))).collect()).into_logical()),
                other => one(Matrix::boolean(has(other))),
            }
        })(),
        "getfield" => the_struct(args).and_then(|s| {
            let n = text_arg(args, 1)?;
            s.get(&n).cloned().map(|v| vec![v]).ok_or_else(|| format!("there is no field '{n}'"))
        }),
        "setfield" => the_struct(args).and_then(|s| {
            let mut s = s.clone();
            s.set(&text_arg(args, 1)?, arg(args, 2)?.clone());
            one(MValue::Struct(Box::new(s)))
        }),
        "rmfield" => the_struct(args).and_then(|s| {
            let mut s = s.clone();
            let n = text_arg(args, 1)?;
            if s.get(&n).is_none() {
                return Err(format!("there is no field '{n}'"));
            }
            s.fields.retain(|f| f.0 != n);
            one(MValue::Struct(Box::new(s)))
        }),
        "struct2cell" => the_struct(args).and_then(|s| {
            let data: Vec<MValue> = s.fields.iter().map(|f| f.1.clone()).collect();
            let n = data.len();
            one(MValue::Cell(CellArray { rows: n, cols: usize::from(n > 0), data }))
        }),
        "cell2struct" => (|| {
            let c = the_cell(args, 0)?;
            let names = the_cell(args, 1)?;
            if c.data.len() != names.data.len() {
                return Err("cell2struct: one name per value is needed".into());
            }
            let mut s = StructValue::default();
            for (n, v) in names.data.iter().zip(&c.data) {
                s.set(&n.to_text()?, v.clone());
            }
            one(MValue::Struct(Box::new(s)))
        })(),
        "num2cell" => arg(args, 0).and_then(|v| {
            let (rows, cols) = v.dims();
            let m = v.num()?;
            let data = (0..m.len()).map(|i| MValue::Num(Matrix { class: m.class, ..Matrix::from_complex(1, 1, vec![m.z(i)]) })).collect();
            one(MValue::Cell(CellArray { rows, cols, data }))
        }),
        "cell2mat" => the_cell(args, 0).and_then(|c| {
            let mut rows = Vec::with_capacity(c.rows);
            for r in 0..c.rows {
                let row: Vec<MValue> = (0..c.cols).map(|col| c.data[col * c.rows + r].clone()).collect();
                if row.iter().any(|v| !matches!(v, MValue::Num(_))) {
                    return Err("cell2mat needs numeric or text contents".into());
                }
                rows.push(join(row, false)?);
            }
            if rows.is_empty() {
                return one(Matrix::empty());
            }
            join(rows, true).map(|v| vec![v])
        }),

        // ---- higher-order ----
        "cellfun" | "arrayfun" => map(it, name, args, nargout),
        "structfun" => (|| {
            let s = match arg(args, 1)? {
                MValue::Struct(s) => s,
                other => return Err(format!("structfun needs a struct, not a {}", other.class_name())),
            };
            let n = s.fields.len();
            let data: Vec<MValue> = s.fields.iter().map(|f| f.1.clone()).collect();
            let mut call = vec![args[0].clone(), MValue::Cell(CellArray { rows: n, cols: usize::from(n > 0), data })];
            call.extend_from_slice(&args[2..]);
            map(it, "cellfun", &call, nargout)
        })(),
        "feval" => function_arg(args).and_then(|f| match f {
            MValue::Func(h) => it.call_handle(&h, args[1..].to_vec(), nargout),
            _ => Err("feval needs a function".into()),
        }),
        "func2str" => arg(args, 0).and_then(|v| match v {
            MValue::Func(f) => one(Matrix::string(&f.describe())),
            other => Err(format!("func2str needs a function handle, not a {}", other.class_name())),
        }),
        "str2func" => text_arg(args, 0).and_then(|s| {
            if s.trim_start().starts_with('@') {
                let program = crate::parser::parse(&s)?;
                match program.body.first() {
                    Some(crate::ast::Stmt::Expr { expr, .. }) => it.eval(expr).map(|v| vec![v]),
                    _ => Err("str2func: not a function".into()),
                }
            } else {
                one(MValue::Func(Func::Named(s)))
            }
        }),
        "deal" => {
            let n = nargout.max(1);
            if args.len() == 1 {
                Ok(vec![args[0].clone(); n])
            } else if args.len() == n {
                Ok(args.to_vec())
            } else {
                Err("deal: the number of outputs must match the inputs".into())
            }
        }

        // ---- solvers ----
        "integral" | "quad" | "quadgk" | "quadl" => integral(it, args),
        "fzero" => fzero(it, args, nargout),
        "fminsearch" => fminsearch(it, args, nargout, false),
        "fminbnd" => fminsearch(it, args, nargout, true),
        "ode45" | "ode23" | "ode113" | "ode15s" | "ode23s" => ode_solver(it, name, args, nargout),
        _ => return None,
    })
}
