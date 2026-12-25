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

/// Bit operations on whole numbers from 0 to 2^53 - 1.
fn bits(args: &[MValue], f: fn(u64, u64) -> u64) -> Outputs {
    let whole = |m: &Matrix| m.re.iter().all(|&x| (0.0..9_007_199_254_740_992.0).contains(&x) && x.fract() == 0.0);
    if !whole(matrix(args, 0)?) || !whole(matrix(args, 1)?) {
        return Err("bit operations need whole numbers from 0 to 2^53-1".into());
    }
    real_zip(args, |a, b| f(a as u64, b as u64) as f64)
}

/// x >= 0 with cdf(x) = p for a rising cdf.
fn invert(cdf: impl Fn(f64) -> f64, p: f64) -> f64 {
    if !(0.0..=1.0).contains(&p) {
        return f64::NAN;
    }
    if p == 0.0 || p == 1.0 {
        return if p == 0.0 { 0.0 } else { f64::INFINITY };
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    while cdf(hi) < p && hi < 1e300 {
        hi *= 2.0;
    }
    for _ in 0..2000 {
        let mid = 0.5 * (lo + hi);
        if mid <= lo || mid >= hi {
            break;
        }
        if cdf(mid) < p {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// Distribution functions of a first argument of any shape and scalar parameters.
fn distribution(name: &str, args: &[MValue]) -> Outputs {
    let par = |i: usize, default: Option<f64>| match (args.get(i), default) {
        (None, Some(d)) => Ok(d),
        _ => scalar(args, i),
    };
    let positive = |v: f64| if v > 0.0 { Ok(v) } else { Err(format!("{name}: the parameters must be positive")) };
    let ln_choose = |n: f64, k: f64| special::ln_gamma(n + 1.0) - special::ln_gamma(k + 1.0) - special::ln_gamma(n - k + 1.0);
    let ln_power = |k: f64, p: f64| if k == 0.0 { 0.0 } else { k * p.ln() };
    match name {
        "tcdf" | "tpdf" | "tinv" => {
            let v = positive(par(1, None)?)?;
            match name {
                "tcdf" => real_map(args, |x| special::t_cdf(x, v)),
                "tpdf" => real_map(args, |x| special::t_pdf(x, v)),
                _ => real_map(args, |p| special::t_inv(p, v)),
            }
        }
        "chi2cdf" | "chi2pdf" | "chi2inv" => {
            let k = positive(par(1, None)?)?;
            match name {
                "chi2cdf" => real_map(args, |x| if x <= 0.0 { 0.0 } else { special::chi2_cdf(x, k) }),
                "chi2pdf" => real_map(args, |x| {
                    if x < 0.0 {
                        0.0
                    } else {
                        (ln_power(k / 2.0 - 1.0, x) - x / 2.0 - k / 2.0 * std::f64::consts::LN_2 - special::ln_gamma(k / 2.0)).exp()
                    }
                }),
                _ => real_map(args, |p| invert(|x| special::chi2_cdf(x, k), p)),
            }
        }
        "fcdf" | "finv" => {
            let (a, b) = (positive(par(1, None)?)?, positive(par(2, None)?)?);
            if name == "fcdf" {
                real_map(args, |x| if x <= 0.0 { 0.0 } else { special::f_cdf(x, a, b) })
            } else {
                real_map(args, |p| invert(|x| special::f_cdf(x, a, b), p))
            }
        }
        "expcdf" | "exppdf" | "expinv" => {
            let mu = positive(par(1, Some(1.0))?)?;
            match name {
                "expcdf" => real_map(args, |x| if x <= 0.0 { 0.0 } else { -(-x / mu).exp_m1() }),
                "exppdf" => real_map(args, |x| if x < 0.0 { 0.0 } else { (-x / mu).exp() / mu }),
                _ => real_map(args, |p| if (0.0..=1.0).contains(&p) { -mu * (-p).ln_1p() } else { f64::NAN }),
            }
        }
        "unifcdf" | "unifpdf" => {
            let (a, b) = (par(1, Some(0.0))?, par(2, Some(1.0))?);
            positive(b - a)?;
            if name == "unifcdf" {
                real_map(args, |x| ((x - a) / (b - a)).clamp(0.0, 1.0))
            } else {
                real_map(args, |x| if (a..=b).contains(&x) { 1.0 / (b - a) } else { 0.0 })
            }
        }
        "binopdf" | "binocdf" => {
            let (n, p) = (par(1, None)?, par(2, None)?);
            if n < 0.0 || n.fract() != 0.0 || !(0.0..=1.0).contains(&p) {
                return Err(format!("{name}: n must be a whole number and p between 0 and 1"));
            }
            if name == "binopdf" {
                real_map(args, |k| if k < 0.0 || k > n || k.fract() != 0.0 { 0.0 } else { (ln_choose(n, k) + ln_power(k, p) + ln_power(n - k, 1.0 - p)).exp() })
            } else {
                real_map(args, |k| {
                    let k = k.floor();
                    if k < 0.0 {
                        0.0
                    } else if k >= n {
                        1.0
                    } else {
                        special::beta_inc(n - k, k + 1.0, 1.0 - p)
                    }
                })
            }
        }
        _ => {
            let l = positive(par(1, None)?)?;
            if name == "poisspdf" {
                real_map(args, |k| if k < 0.0 || k.fract() != 0.0 { 0.0 } else { (k * l.ln() - l - special::ln_gamma(k + 1.0)).exp() })
            } else {
                real_map(args, |k| if k < 0.0 { 0.0 } else { special::gamma_q(k.floor() + 1.0, l) })
            }
        }
    }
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
            let digits = args.get(1).filter(|a| !a.is_empty()).map_or(Ok(0.0), MValue::to_scalar)?;
            let significant = args.get(2).map(MValue::to_text).transpose()?.is_some_and(|t| t.eq_ignore_ascii_case("significant"));
            if digits.fract() != 0.0 || significant && digits < 1.0 {
                return Err("round: the number of digits must be a whole number (at least 1 for 'significant')".into());
            }
            let m = matrix(args, 0)?;
            let round = |x: f64| {
                if !x.is_finite() || x == 0.0 {
                    return x;
                }
                let places = if significant { digits - 1.0 - x.abs().log10().floor() } else { digits };
                // a power of ten below one is not exact, so divide by its reciprocal
                let f = 10f64.powi(places.abs().min(300.0) as i32);
                if places >= 0.0 {
                    (x * f).round() / f
                } else {
                    (x / f).round() * f
                }
            };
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
        "idivide" => (|| match args.get(2).map_or(Ok("fix".to_string()), MValue::to_text)?.to_ascii_lowercase().as_str() {
            "floor" => real_zip(args, |a, b| (a / b).floor()),
            "ceil" => real_zip(args, |a, b| (a / b).ceil()),
            "round" => real_zip(args, |a, b| (a / b).round()),
            _ => real_zip(args, |a, b| (a / b).trunc()),
        })(),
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
        "nchoosek" if args.first().is_some_and(|v| v.numel() > 1) => (|| {
            // every way to take k of the elements, one in each row
            let v = matrix(args, 0)?;
            let (n, k) = (v.len(), arg(args, 1)?.to_count()?);
            if k > n {
                return one(Matrix::new(0, k, Vec::new()));
            }
            let count = (0..k.min(n - k)).fold(1.0, |r, i| r * (n - i) as f64 / (i + 1) as f64).round();
            crate::value::check_size(count.min(1e12) as usize, k)?;
            let mut pick: Vec<usize> = (0..k).collect();
            let mut rows = Vec::with_capacity(count as usize * k);
            loop {
                rows.extend(pick.iter().map(|&i| v.re[i]));
                let Some(at) = (0..k).rev().find(|&i| pick[i] != i + n - k) else { break };
                pick[at] += 1;
                for i in at + 1..k {
                    pick[i] = pick[i - 1] + 1;
                }
            }
            one(Matrix { class: v.class, ..Matrix::from_row_major(count as usize, k, &rows) })
        })(),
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
        // the other tail
        n if n.ends_with("cdf") && args.last().is_some_and(|a| a.is_char() && !a.is_empty()) => (|| {
            let args = &args[..args.len() - 1];
            if n == "normcdf" {
                // the small values of the far tail stay exact
                let (mu, s) = (args.get(1).map_or(Ok(0.0), MValue::to_scalar)?, args.get(2).map_or(Ok(1.0), MValue::to_scalar)?);
                if s <= 0.0 {
                    return Err("the standard deviation must be positive".into());
                }
                return real_map(args, |x| special::norm_cdf((mu - x) / s));
            }
            let below = distribution(n, args)?;
            one(ops::elementwise("-", &Matrix::scalar(1.0), below[0].num()?)?)
        })(),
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
        "tcdf" | "tpdf" | "tinv" | "chi2cdf" | "chi2pdf" | "chi2inv" | "fcdf" | "finv" | "expcdf" | "exppdf" | "expinv" | "unifcdf" | "unifpdf" | "binopdf"
        | "binocdf" | "poisspdf" | "poisscdf" => distribution(name, args),
        "bitand" => bits(args, |a, b| a & b),
        "bitor" => bits(args, |a, b| a | b),
        "bitxor" => bits(args, |a, b| a ^ b),
        "bitshift" => real_zip(args, |a, k| {
            let r = if k.abs() > 63.0 { 0.0 } else { (a * 2f64.powi(k as i32)).floor() };
            if a < 0.0 || a.fract() != 0.0 || k.fract() != 0.0 {
                f64::NAN
            } else {
                r % 9_007_199_254_740_992.0
            }
        }),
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
