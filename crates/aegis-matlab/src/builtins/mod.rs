//! Built-in functions. Each submodule answers for its own names and returns `None` for others.

mod data;
mod func;
mod io;
mod linalg;
mod math;
mod text;

use crate::interp::Interp;
use crate::ops;
use crate::value::{check_size, CellArray, Class, MValue, Matrix};

pub type Outputs = Result<Vec<MValue>, String>;
pub type Handled = Option<Outputs>;

pub fn call(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    core(it, name, args, nargout)
        .or_else(|| math::call(it, name, args, nargout))
        .or_else(|| data::call(it, name, args, nargout))
        .or_else(|| linalg::call(it, name, args, nargout))
        .or_else(|| text::call(it, name, args, nargout))
        .or_else(|| func::call(it, name, args, nargout))
        .or_else(|| io::call(it, name, args, nargout))
}

// ---- helpers shared by the submodules ------------------------------------------------------------

pub fn one(v: impl Into<MValue>) -> Outputs {
    Ok(vec![v.into()])
}

pub fn arg(args: &[MValue], i: usize) -> Result<&MValue, String> {
    args.get(i).ok_or_else(|| "not enough input arguments".to_string())
}

pub fn matrix(args: &[MValue], i: usize) -> Result<&Matrix, String> {
    arg(args, i)?.num()
}

/// The elements of a real array, in column-major order.
pub fn reals(args: &[MValue], i: usize) -> Result<Vec<f64>, String> {
    let m = matrix(args, i)?;
    if m.is_complex() {
        return Err("complex values are not supported here".into());
    }
    Ok(m.re.clone())
}

pub fn scalar(args: &[MValue], i: usize) -> Result<f64, String> {
    arg(args, i)?.to_scalar()
}

pub fn text_arg(args: &[MValue], i: usize) -> Result<String, String> {
    arg(args, i)?.to_text()
}

/// Keeps the shape of `m` with new real values.
pub fn like(m: &Matrix, re: Vec<f64>) -> Matrix {
    Matrix::new(m.rows, m.cols, re)
}

/// `zeros(n)`, `zeros(r, c)`, `zeros([r c])`
fn size_args(args: &[MValue]) -> Result<(usize, usize), String> {
    let numeric: Vec<&MValue> = args.iter().filter(|a| !a.is_char()).collect();
    match numeric.len() {
        0 => Ok((1, 1)),
        1 => {
            let m = numeric[0].num()?;
            if m.is_scalar() {
                let n = numeric[0].to_count()?;
                Ok((n, n))
            } else if m.len() == 2 {
                Ok((m.re[0].max(0.0) as usize, m.re[1].max(0.0) as usize))
            } else {
                Err("arrays have at most two dimensions".into())
            }
        }
        _ => {
            for extra in &numeric[2..] {
                if extra.to_count()? != 1 {
                    return Err("arrays have at most two dimensions".into());
                }
            }
            Ok((numeric[0].to_count()?, numeric[1].to_count()?))
        }
    }
}

fn generate(args: &[MValue], mut f: impl FnMut(usize, usize) -> f64) -> Outputs {
    let (r, c) = size_args(args)?;
    check_size(r, c)?;
    let mut out = Vec::with_capacity(r * c);
    for col in 0..c {
        for row in 0..r {
            out.push(f(row, col));
        }
    }
    one(Matrix::new(r, c, out))
}

fn core(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    use std::f64::consts;
    let constant = |v: f64| if args.is_empty() { one(Matrix::scalar(v)) } else { generate(args, |_, _| v) };
    Some(match name {
        "pi" => constant(consts::PI),
        "Inf" | "inf" => constant(f64::INFINITY),
        "NaN" | "nan" | "NA" => constant(f64::NAN),
        "eps" => {
            if args.len() == 1 && args[0].num().is_ok_and(|m| !m.is_char_like()) && args[0].numel() == 1 {
                scalar(args, 0).and_then(|x| {
                    let a = x.abs();
                    one(Matrix::scalar(f64::from_bits(a.to_bits() + 1) - a))
                })
            } else {
                constant(f64::EPSILON)
            }
        }
        "i" | "j" => one(Matrix::from_complex(1, 1, vec![num_complex::Complex64::new(0.0, 1.0)])),
        "realmax" => constant(f64::MAX),
        "realmin" => constant(f64::MIN_POSITIVE),
        "flintmax" => constant(9_007_199_254_740_992.0),
        "intmax" => one(Matrix::scalar(f64::from(i32::MAX))),
        "intmin" => one(Matrix::scalar(f64::from(i32::MIN))),
        "true" => generate(args, |_, _| 1.0).map(|v| v.into_iter().map(logical).collect()),
        "false" => generate(args, |_, _| 0.0).map(|v| v.into_iter().map(logical).collect()),

        // ---- construction ----
        "zeros" => generate(args, |_, _| 0.0),
        "ones" => generate(args, |_, _| 1.0),
        "eye" => generate(args, |r, c| f64::from(u8::from(r == c))),
        "rand" => generate(args, |_, _| it.rng.uniform()),
        "randn" => generate(args, |_, _| it.rng.normal()),
        "randi" => (|| {
            let range = matrix(args, 0)?;
            let (lo, hi) = if range.len() >= 2 { (range.re[0], range.re[1]) } else { (1.0, scalar(args, 0)?) };
            if !(lo.is_finite() && hi.is_finite() && hi >= lo) {
                return Err("randi needs an upper limit at least as large as the lower one".into());
            }
            generate(&args[1..], |_, _| (lo + (it.rng.uniform() * (hi - lo + 1.0)).floor()).min(hi))
        })(),
        "randperm" => (|| {
            let n = arg(args, 0)?.to_count()?;
            let mut v: Vec<f64> = (1..=n).map(|k| k as f64).collect();
            for k in (1..n).rev() {
                let j = ((it.rng.uniform() * (k + 1) as f64) as usize).min(k);
                v.swap(k, j);
            }
            if args.len() > 1 {
                v.truncate(arg(args, 1)?.to_count()?);
            }
            one(Matrix::row(v))
        })(),
        "rng" => (|| {
            let seed = match args.first() {
                Some(a) if a.is_char() => 0.0,
                Some(a) => a.to_scalar()?,
                None => 0.0,
            };
            it.rng = aegis_stem::rng::Rng::new(seed.abs() as u64);
            Ok(Vec::new())
        })(),
        "linspace" | "logspace" => (|| {
            let a = scalar(args, 0)?;
            let b = scalar(args, 1)?;
            let n = if args.len() > 2 {
                arg(args, 2)?.to_count()?
            } else if name == "linspace" {
                100
            } else {
                50
            };
            check_size(1, n)?;
            let v: Vec<f64> = (0..n)
                .map(|k| if k + 1 == n { b } else { a + (b - a) * k as f64 / (n - 1) as f64 })
                .map(|x| if name == "logspace" { 10f64.powf(x) } else { x })
                .collect();
            one(Matrix::new(1, n, v))
        })(),
        "colon" => (|| {
            let (a, step, b) = if args.len() > 2 { (scalar(args, 0)?, scalar(args, 1)?, scalar(args, 2)?) } else { (scalar(args, 0)?, 1.0, scalar(args, 1)?) };
            let n = crate::interp::range_len(a, step, b);
            check_size(1, n)?;
            one(Matrix::new(1, n, (0..n).map(|k| a + step * k as f64).collect()))
        })(),
        "repmat" => (|| {
            let v = arg(args, 0)?;
            let (m, n) = size_args(&args[1..])?;
            let (r, c) = v.dims();
            check_size(r.saturating_mul(m), c.saturating_mul(n))?;
            if m == 0 || n == 0 || v.is_empty() {
                return one(Matrix::new(r * m, 0, Vec::new()));
            }
            let row = crate::interp::join(vec![v.clone(); n], false)?;
            one(crate::interp::join(vec![row; m], true)?)
        })(),
        "reshape" => (|| {
            let v = arg(args, 0)?;
            let total = v.numel();
            let dims: Vec<Option<usize>> = if args.len() == 2 {
                reals(args, 1)?.iter().map(|d| Some(d.max(0.0) as usize)).collect()
            } else {
                args[1..].iter().map(|a| if a.is_empty() { Ok(None) } else { a.to_count().map(Some) }).collect::<Result<_, _>>()?
            };
            if dims.len() < 2 || dims[2..].iter().any(|d| *d != Some(1)) {
                return Err("arrays have at most two dimensions".into());
            }
            let (r, c) = match (dims[0], dims[1]) {
                (Some(r), Some(c)) => (r, c),
                (Some(r), None) if r > 0 => (r, total / r),
                (None, Some(c)) if c > 0 => (total / c, c),
                _ => return Err("reshape needs at least one size".into()),
            };
            if r.checked_mul(c) != Some(total) {
                return Err(format!("cannot reshape {total} elements into {r}x{c}"));
            }
            match v.clone() {
                MValue::Num(mut m) => {
                    m.rows = r;
                    m.cols = c;
                    one(m)
                }
                MValue::Cell(a) => one(MValue::Cell(CellArray { rows: r, cols: c, data: a.data })),
                other => one(other),
            }
        })(),
        "meshgrid" | "ndgrid" => (|| {
            let x = reals(args, 0)?;
            let y = if args.len() > 1 { reals(args, 1)? } else { x.clone() };
            let (rows, cols) = if name == "meshgrid" { (y.len(), x.len()) } else { (x.len(), y.len()) };
            check_size(rows, cols)?;
            let mut a = Vec::with_capacity(rows * cols);
            let mut b = Vec::with_capacity(rows * cols);
            for c in 0..cols {
                for r in 0..rows {
                    if name == "meshgrid" {
                        a.push(x[c]);
                        b.push(y[r]);
                    } else {
                        a.push(x[r]);
                        b.push(y[c]);
                    }
                }
            }
            Ok(vec![Matrix::new(rows, cols, a).into(), Matrix::new(rows, cols, b).into()])
        })(),

        // ---- sizes and types ----
        "size" => (|| {
            let (r, c) = arg(args, 0)?.dims();
            if args.len() > 1 {
                let d = arg(args, 1)?.to_count()?;
                return one(Matrix::scalar(match d {
                    1 => r,
                    2 => c,
                    _ => 1,
                } as f64));
            }
            if nargout >= 2 {
                let mut out = vec![MValue::scalar(r as f64), MValue::scalar(c as f64)];
                out.resize(nargout, MValue::scalar(1.0));
                Ok(out)
            } else {
                one(Matrix::row(vec![r as f64, c as f64]))
            }
        })(),
        "numel" => arg(args, 0).and_then(|v| one(Matrix::scalar(v.numel() as f64))),
        "length" => arg(args, 0).and_then(|v| {
            let (r, c) = v.dims();
            one(Matrix::scalar(if r == 0 || c == 0 { 0 } else { r.max(c) } as f64))
        }),
        "ndims" => one(Matrix::scalar(2.0)),
        "rows" => arg(args, 0).and_then(|v| one(Matrix::scalar(v.dims().0 as f64))),
        "columns" => arg(args, 0).and_then(|v| one(Matrix::scalar(v.dims().1 as f64))),
        "isempty" => arg(args, 0).map(|v| vec![MValue::boolean(v.is_empty())]),
        "isscalar" => arg(args, 0).map(|v| vec![MValue::boolean(v.numel() == 1)]),
        "isvector" => arg(args, 0).map(|v| {
            let (r, c) = v.dims();
            vec![MValue::boolean((r == 1 || c == 1) && v.numel() > 0)]
        }),
        "isrow" => arg(args, 0).map(|v| vec![MValue::boolean(v.dims().0 == 1)]),
        "iscolumn" => arg(args, 0).map(|v| vec![MValue::boolean(v.dims().1 == 1)]),
        "ismatrix" => one(Matrix::boolean(true)),
        "issquare" => arg(args, 0).map(|v| vec![MValue::boolean(v.dims().0 == v.dims().1)]),
        "class" => arg(args, 0).map(|v| vec![MValue::string(v.class_name())]),
        "isa" => (|| {
            let class = arg(args, 0)?.class_name();
            let want = text_arg(args, 1)?;
            one(Matrix::boolean(want == class || (want == "numeric" && class == "double") || (want == "float" && class == "double")))
        })(),
        "isnumeric" | "isfloat" => arg(args, 0).map(|v| vec![MValue::boolean(v.class_name() == "double")]),
        "ischar" => arg(args, 0).map(|v| vec![MValue::boolean(v.is_char())]),
        "islogical" | "isbool" => arg(args, 0).map(|v| vec![MValue::boolean(v.class_name() == "logical")]),
        "iscell" => arg(args, 0).map(|v| vec![MValue::boolean(matches!(v, MValue::Cell(_)))]),
        "isstruct" => arg(args, 0).map(|v| vec![MValue::boolean(matches!(v, MValue::Struct(_)))]),
        "isreal" => arg(args, 0).map(|v| vec![MValue::boolean(matches!(v, MValue::Num(m) if !m.is_complex()))]),
        "is_function_handle" => arg(args, 0).map(|v| vec![MValue::boolean(matches!(v, MValue::Func(_)))]),
        "iscellstr" => arg(args, 0).map(|v| vec![MValue::boolean(matches!(v, MValue::Cell(c) if c.data.iter().all(MValue::is_char)))]),
        "double" => arg(args, 0).and_then(|v| match v {
            MValue::Num(m) => one(Matrix { class: Class::Double, ..m.clone() }),
            other => Err(format!("cannot convert a {} to double", other.class_name())),
        }),
        "single" | "int8" | "int16" | "int32" | "int64" | "uint8" | "uint16" | "uint32" | "uint64" => matrix(args, 0).and_then(|m| {
            let (lo, hi) = match name {
                "int8" => (-128.0, 127.0),
                "uint8" => (0.0, 255.0),
                "int16" => (-32768.0, 32767.0),
                "uint16" => (0.0, 65535.0),
                "int32" => (f64::from(i32::MIN), f64::from(i32::MAX)),
                "uint32" => (0.0, f64::from(u32::MAX)),
                "int64" => (i64::MIN as f64, i64::MAX as f64),
                "uint64" => (0.0, u64::MAX as f64),
                _ => (f64::NEG_INFINITY, f64::INFINITY),
            };
            let round = name != "single";
            // values are rounded and saturated; arithmetic afterwards is in double precision
            one(like(
                m,
                m.re.iter()
                    .map(|&x| {
                        if round {
                            if x.is_nan() {
                                0.0
                            } else {
                                x.round().clamp(lo, hi)
                            }
                        } else {
                            f64::from(x as f32)
                        }
                    })
                    .collect(),
            ))
        }),
        "logical" => matrix(args, 0).and_then(|m| {
            if m.re.iter().any(|v| v.is_nan()) {
                return Err("NaN cannot be converted to logical".into());
            }
            one(like(m, m.re.iter().map(|&x| f64::from(u8::from(x != 0.0))).collect()).into_logical())
        }),

        // ---- workspace ----
        "nargin" if args.is_empty() => it.nargs("nargin__").map(|v| vec![v]),
        "nargout" if args.is_empty() => it.nargs("nargout__").map(|v| vec![v]),
        "exist" => (|| {
            let n = text_arg(args, 0)?;
            let code = if it.get_var(&n).is_some() {
                1.0
            } else if it.is_user_function(&n) {
                2.0
            } else {
                0.0
            };
            one(Matrix::scalar(code))
        })(),
        "clear" => (|| {
            let names: Vec<String> = args.iter().map(MValue::to_text).collect::<Result<_, _>>()?;
            it.clear_vars(&names);
            Ok(Vec::new())
        })(),
        "clc" | "close" | "clf" | "format" | "more" | "drawnow" | "pause" => {
            if name == "close" {
                it.host.close_figures();
            }
            if name == "format" {
                it.format_long = args.first().is_some_and(|a| a.to_text().is_ok_and(|t| t == "long"));
            }
            Ok(Vec::new())
        }
        "tic" => {
            it.set_var("tic__", MValue::empty());
            Ok(Vec::new())
        }
        // timing is deliberately not available: formulas must give the same result every time
        "toc" => one(Matrix::scalar(0.0)),
        "identity__" => size_args(args).and_then(|(n, _)| ops::identity(n).and_then(one)),
        _ => return None,
    })
}

fn logical(v: MValue) -> MValue {
    match v {
        MValue::Num(m) => MValue::Num(m.into_logical()),
        other => other,
    }
}

impl Matrix {
    pub(crate) fn is_char_like(&self) -> bool {
        self.class == Class::Char
    }
}
