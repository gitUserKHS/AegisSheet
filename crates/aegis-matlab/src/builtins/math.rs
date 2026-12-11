//! Element-wise mathematics.

use super::{arg, like, matrix, one, scalar, Handled, Outputs};
use crate::interp::Interp;
use crate::ops;
use crate::value::{Class, MValue, Matrix};
use aegis_stem::special;
use num_complex::Complex64;

/// A function that may leave the real line (`sqrt(-4)`, `log(-1)`, `asin(2)`).
fn complex_map(args: &[MValue], real: fn(f64) -> f64, real_domain: fn(f64) -> bool, general: fn(Complex64) -> Complex64) -> Outputs {
    let m = matrix(args, 0)?;
    if !m.is_complex() && m.re.iter().all(|&x| x.is_nan() || real_domain(x)) {
        return one(like(m, m.re.iter().map(|&x| real(x)).collect()));
    }
    let v = (0..m.len()).map(|i| general(m.z(i))).collect();
    one(Matrix::from_complex(m.rows, m.cols, v))
}

fn real_map(args: &[MValue], f: impl Fn(f64) -> f64) -> Outputs {
    let m = matrix(args, 0)?;
    if m.is_complex() {
        return Err("this function needs real input".into());
    }
    one(like(m, m.re.iter().map(|&x| f(x)).collect()))
}

/// Applies `f` to the real and imaginary parts separately (rounding).
fn part_map(args: &[MValue], f: fn(f64) -> f64) -> Outputs {
    let m = matrix(args, 0)?;
    let v = (0..m.len()).map(|i| Complex64::new(f(m.re[i]), m.im.as_ref().map_or(0.0, |im| f(im[i])))).collect();
    one(Matrix::from_complex(m.rows, m.cols, v))
}

fn real_zip(args: &[MValue], f: impl Fn(f64, f64) -> f64) -> Outputs {
    let a = matrix(args, 0)?;
    let b = matrix(args, 1)?;
    if a.is_complex() || b.is_complex() {
        return Err("this function needs real input".into());
    }
    let mut out = Vec::new();
    let (r, c) = ops::broadcast(a, b, |i, j| out.push(f(a.re[i], b.re[j])))?;
    one(Matrix::new(r, c, out))
}

fn flags(args: &[MValue], f: fn(Complex64) -> bool) -> Outputs {
    let m = matrix(args, 0)?;
    one(like(m, (0..m.len()).map(|i| f64::from(u8::from(f(m.z(i))))).collect()).into_logical())
}

fn gcd(a: f64, b: f64) -> f64 {
    let (mut a, mut b) = (a.abs(), b.abs());
    let mut guard = 0;
    while b >= 1.0 && guard < 200 {
        (a, b) = (b, a % b);
        guard += 1;
    }
    a
}

fn is_prime(n: f64) -> bool {
    if n.fract() != 0.0 || n < 2.0 || n > 1e12 {
        return false;
    }
    let n = n as u64;
    if n < 4 {
        return true;
    }
    if n.is_multiple_of(2) {
        return false;
    }
    let mut d = 3;
    while d * d <= n {
        if n.is_multiple_of(d) {
            return false;
        }
        d += 2;
    }
    true
}

pub fn call(it: &mut Interp, name: &str, args: &[MValue], _nargout: usize) -> Handled {
    use std::f64::consts::PI;
    let always = |_: f64| true;
    Some(match name {
        "sin" => complex_map(args, f64::sin, always, |z| z.sin()),
        "cos" => complex_map(args, f64::cos, always, |z| z.cos()),
        "tan" => complex_map(args, f64::tan, always, |z| z.tan()),
        "sinh" => complex_map(args, f64::sinh, always, |z| z.sinh()),
        "cosh" => complex_map(args, f64::cosh, always, |z| z.cosh()),
        "tanh" => complex_map(args, f64::tanh, always, |z| z.tanh()),
        "asin" => complex_map(args, f64::asin, |x| x.abs() <= 1.0, |z| z.asin()),
        "acos" => complex_map(args, f64::acos, |x| x.abs() <= 1.0, |z| z.acos()),
        "atan" => complex_map(args, f64::atan, always, |z| z.atan()),
        "asinh" => complex_map(args, f64::asinh, always, |z| z.asinh()),
        "acosh" => complex_map(args, f64::acosh, |x| x >= 1.0, |z| z.acosh()),
        "atanh" => complex_map(args, f64::atanh, |x| x.abs() <= 1.0, |z| z.atanh()),
        "sind" => real_map(args, |x| if x % 180.0 == 0.0 { 0.0 } else { (x * PI / 180.0).sin() }),
        "cosd" => real_map(args, |x| if (x - 90.0) % 180.0 == 0.0 { 0.0 } else { (x * PI / 180.0).cos() }),
        "tand" => real_map(args, |x| (x * PI / 180.0).tan()),
        "asind" => real_map(args, |x| x.asin() * 180.0 / PI),
        "acosd" => real_map(args, |x| x.acos() * 180.0 / PI),
        "atand" => real_map(args, |x| x.atan() * 180.0 / PI),
        "deg2rad" => real_map(args, |x| x * PI / 180.0),
        "rad2deg" => real_map(args, |x| x * 180.0 / PI),
        "atan2" => real_zip(args, f64::atan2),
        "hypot" => real_zip(args, f64::hypot),
        "exp" => complex_map(args, f64::exp, always, |z| z.exp()),
        "expm1" => real_map(args, f64::exp_m1),
        "log" => complex_map(args, f64::ln, |x| x >= 0.0, |z| z.ln()),
        "log2" => complex_map(args, f64::log2, |x| x >= 0.0, |z| z.ln() / std::f64::consts::LN_2),
        "log10" => complex_map(args, f64::log10, |x| x >= 0.0, |z| z.ln() / std::f64::consts::LN_10),
        "log1p" => real_map(args, f64::ln_1p),
        "sqrt" => complex_map(args, f64::sqrt, |x| x >= 0.0, |z| z.sqrt()),
        "realsqrt" => real_map(args, f64::sqrt),
        "cbrt" => real_map(args, f64::cbrt),
        "nthroot" => scalar(args, 1)
            .and_then(|n| real_map(args, |x| if x < 0.0 && n.fract() == 0.0 && (n as i64).rem_euclid(2) == 1 { -(-x).powf(1.0 / n) } else { x.powf(1.0 / n) })),
        "pow2" => real_map(args, |x| 2f64.powf(x)),
        "nextpow2" => real_map(args, |x| if x == 0.0 { 0.0 } else { x.abs().log2().ceil() }),
        "abs" => matrix(args, 0).and_then(|m| one(like(m, (0..m.len()).map(|i| m.z(i).norm()).collect()))),
        "angle" | "arg" => matrix(args, 0).and_then(|m| one(like(m, (0..m.len()).map(|i| m.z(i).arg()).collect()))),
        "real" => matrix(args, 0).and_then(|m| one(like(m, m.re.clone()))),
        "imag" => matrix(args, 0).and_then(|m| one(like(m, m.im.clone().unwrap_or_else(|| vec![0.0; m.len()])))),
        "conj" => matrix(args, 0).and_then(|m| one(Matrix { im: m.im.as_ref().map(|v| v.iter().map(|x| -x).collect()), class: Class::Double, ..m.clone() })),
        "complex" => (|| {
            let a = matrix(args, 0)?;
            let b = match args.get(1) {
                Some(v) => v.num()?.clone(),
                None => Matrix::scalar(0.0),
            };
            let mut re = Vec::new();
            let mut im = Vec::new();
            let (r, c) = ops::broadcast(a, &b, |i, j| {
                re.push(a.re[i]);
                im.push(b.re[j]);
            })?;
            one(Matrix { rows: r, cols: c, re, im: Some(im), class: Class::Double })
        })(),
        "sign" => matrix(args, 0).and_then(|m| {
            let v = (0..m.len())
                .map(|i| {
                    let z = m.z(i);
                    if z.im == 0.0 {
                        Complex64::new(
                            if z.re > 0.0 {
                                1.0
                            } else if z.re < 0.0 {
                                -1.0
                            } else {
                                z.re
                            },
                            0.0,
                        )
                    } else {
                        z / z.norm()
                    }
                })
                .collect();
            one(Matrix::from_complex(m.rows, m.cols, v))
        }),
        "floor" => part_map(args, f64::floor),
        "ceil" => part_map(args, f64::ceil),
        "fix" => part_map(args, f64::trunc),
        "round" => (|| {
            let digits = if args.len() > 1 { scalar(args, 1)? } else { 0.0 };
            let f = 10f64.powi(digits.clamp(-300.0, 300.0) as i32);
            let m = matrix(args, 0)?;
            let round = |x: f64| if x.is_finite() { (x * f).round() / f } else { x };
            let v = (0..m.len()).map(|i| Complex64::new(round(m.re[i]), m.im.as_ref().map_or(0.0, |im| round(im[i])))).collect();
            one(Matrix::from_complex(m.rows, m.cols, v))
        })(),
        // MATLAB: mod takes the sign of the divisor, rem that of the dividend
        "mod" => real_zip(args, |a, b| {
            if b == 0.0 {
                return a;
            }
            let r = a - (a / b).floor() * b;
            if (r - b).abs() < b.abs() * 1e-14 {
                0.0
            } else {
                r
            }
        }),
        "rem" => real_zip(args, |a, b| if b == 0.0 { f64::NAN } else { a % b }),
        "idivide" => real_zip(args, |a, b| (a / b).trunc()),
        "gcd" => real_zip(args, gcd),
        "lcm" => real_zip(args, |a, b| if a == 0.0 || b == 0.0 { 0.0 } else { (a / gcd(a, b) * b).abs() }),
        "factorial" => real_map(args, |n| {
            if n < 0.0 || n.fract() != 0.0 {
                f64::NAN
            } else if n > 170.0 {
                f64::INFINITY
            } else {
                (1..=n as u32).fold(1.0, |a, k| a * f64::from(k))
            }
        }),
        "nchoosek" => (|| {
            let n = scalar(args, 0)?;
            let k = scalar(args, 1)?;
            if !(n >= 0.0 && k >= 0.0 && n.fract() == 0.0 && k.fract() == 0.0 && k <= n && n <= 1e6) {
                return Err("nchoosek needs whole numbers with 0 <= k <= n".into());
            }
            let k = k.min(n - k) as u64;
            let mut r = 1.0f64;
            for i in 0..k {
                r = r * (n - i as f64) / (i as f64 + 1.0);
            }
            one(Matrix::scalar(r.round()))
        })(),
        "primes" => (|| {
            let n = scalar(args, 0)?;
            if n > 2_000_000.0 {
                return Err("primes is limited to 2,000,000".into());
            }
            let n = n.max(0.0) as usize;
            let mut sieve = vec![true; n + 1];
            let mut out = Vec::new();
            for i in 2..=n {
                if sieve[i] {
                    out.push(i as f64);
                    let mut j = i * i;
                    while j <= n {
                        sieve[j] = false;
                        j += i;
                    }
                }
            }
            one(Matrix::row(out))
        })(),
        "isprime" => matrix(args, 0).and_then(|m| one(like(m, m.re.iter().map(|&x| f64::from(u8::from(is_prime(x)))).collect()).into_logical())),
        "gamma" => real_map(args, special::gamma),
        "gammaln" => real_map(args, special::ln_gamma),
        "erf" => real_map(args, special::erf),
        "erfc" => real_map(args, special::erfc),
        "normcdf" | "normpdf" | "norminv" => (|| {
            let mu = if args.len() > 1 { scalar(args, 1)? } else { 0.0 };
            let s = if args.len() > 2 { scalar(args, 2)? } else { 1.0 };
            if s <= 0.0 {
                return Err("the standard deviation must be positive".into());
            }
            match name {
                "normcdf" => real_map(args, |x| special::norm_cdf((x - mu) / s)),
                "normpdf" => real_map(args, |x| (-0.5 * ((x - mu) / s).powi(2)).exp() / (s * (2.0 * PI).sqrt())),
                _ => real_map(args, |p| mu + s * special::norm_inv(p)),
            }
        })(),
        "isnan" => flags(args, |z| z.re.is_nan() || z.im.is_nan()),
        "isinf" => flags(args, |z| z.re.is_infinite() || z.im.is_infinite()),
        "isfinite" => flags(args, |z| z.re.is_finite() && z.im.is_finite()),

        // ---- operators as functions ----
        "plus" | "minus" | "times" | "rdivide" | "ldivide" | "power" | "mtimes" | "mrdivide" | "mldivide" | "mpower" | "eq" | "ne" | "lt" | "le" | "gt"
        | "ge" | "and" | "or" => (|| {
            let op = match name {
                "plus" => "+",
                "minus" => "-",
                "times" => ".*",
                "rdivide" => "./",
                "ldivide" => ".\\",
                "power" => ".^",
                "mtimes" => "*",
                "mrdivide" => "/",
                "mldivide" => "\\",
                "mpower" => "^",
                "eq" => "==",
                "ne" => "~=",
                "lt" => "<",
                "le" => "<=",
                "gt" => ">",
                "ge" => ">=",
                "and" => "&",
                _ => "|",
            };
            it.step()?;
            ops::binary(op, arg(args, 0)?, arg(args, 1)?).map(|v| vec![v])
        })(),
        "not" => flags(args, |z| z.re == 0.0 && z.im == 0.0),
        "uminus" => matrix(args, 0).and_then(|m| ops::elementwise("*", m, &Matrix::scalar(-1.0)).and_then(one)),
        "uplus" => arg(args, 0).map(|v| vec![v.clone()]),
        "xor" => real_zip(args, |a, b| f64::from(u8::from((a != 0.0) != (b != 0.0)))).map(|v| {
            v.into_iter()
                .map(|x| match x {
                    MValue::Num(m) => MValue::Num(m.into_logical()),
                    other => other,
                })
                .collect()
        }),
        _ => return None,
    })
}
