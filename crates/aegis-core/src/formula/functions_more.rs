//! More Excel functions: computed references (OFFSET, INDIRECT), LAMBDA helpers (MAP, REDUCE,
//! BYROW ...), array shaping, extra dates, text, number bases, distributions, tests, regression
//! and finance. `functions::call` falls through to this module.

use super::eval::{lift_values, to_date, to_number, Evaluator, Rect, R};
use super::functions::{self, combinations, freedom, text_number};
use super::math as special;
use super::parser::{parse_formula, Expr};
use crate::date::{days_in_month, is_leap, IsoDate};
use crate::value::{col_name, Array, ErrorCode, Value};
use std::cmp::Ordering;
use std::sync::Arc;

/// Name, fewest and most arguments (parameter hints are in `signatures.rs`).
pub const SPECS: &[(&str, usize, usize)] = &[
    // references and information
    ("OFFSET", 3, 5),
    ("INDIRECT", 1, 2),
    ("ADDRESS", 2, 5),
    ("XMATCH", 2, 4),
    ("LOOKUP", 2, 3),
    ("SINGLE", 1, 1),
    ("ISREF", 1, 1),
    ("AREAS", 1, 1),
    ("DATATABLE", 1, 5),
    ("ISFORMULA", 1, 1),
    ("FORMULATEXT", 1, 1),
    ("SHEET", 0, 1),
    ("SHEETS", 0, 1),
    ("HYPERLINK", 1, 2),
    // LAMBDA helpers and arrays
    ("MAP", 2, 254),
    ("REDUCE", 2, 3),
    ("SCAN", 2, 3),
    ("BYROW", 2, 2),
    ("BYCOL", 2, 2),
    ("MAKEARRAY", 3, 3),
    ("TEXTSPLIT", 2, 6),
    ("WRAPROWS", 2, 3),
    ("WRAPCOLS", 2, 3),
    ("EXPAND", 2, 4),
    ("FREQUENCY", 2, 2),
    ("MODE.MULT", 1, 255),
    // dates
    ("WEEKNUM", 1, 2),
    ("ISOWEEKNUM", 1, 1),
    ("YEARFRAC", 2, 3),
    ("DAYS360", 2, 3),
    ("NETWORKDAYS.INTL", 2, 4),
    ("WORKDAY.INTL", 2, 4),
    // text
    ("CLEAN", 1, 1),
    ("FIXED", 1, 3),
    ("DOLLAR", 1, 2),
    ("NUMBERVALUE", 1, 3),
    ("LENB", 1, 1),
    ("ROMAN", 1, 2),
    ("ARABIC", 1, 1),
    // math
    ("SUMX2MY2", 2, 2),
    ("SUMX2PY2", 2, 2),
    ("SUMXMY2", 2, 2),
    ("SERIESSUM", 4, 4),
    ("MULTINOMIAL", 1, 255),
    ("FACTDOUBLE", 1, 1),
    ("COMBINA", 2, 2),
    ("PERMUTATIONA", 2, 2),
    ("SQRTPI", 1, 1),
    ("SEC", 1, 1),
    ("CSC", 1, 1),
    ("COT", 1, 1),
    ("ACOT", 1, 1),
    ("SECH", 1, 1),
    ("CSCH", 1, 1),
    ("COTH", 1, 1),
    ("GAMMA", 1, 1),
    ("GAMMALN", 1, 1),
    ("ERF", 1, 2),
    ("ERFC", 1, 1),
    ("DELTA", 1, 2),
    ("GESTEP", 1, 2),
    ("BASE", 2, 3),
    ("DECIMAL", 2, 2),
    ("DEC2BIN", 1, 2),
    ("DEC2OCT", 1, 2),
    ("DEC2HEX", 1, 2),
    ("BIN2DEC", 1, 1),
    ("BIN2HEX", 1, 2),
    ("BIN2OCT", 1, 2),
    ("OCT2DEC", 1, 1),
    ("OCT2BIN", 1, 2),
    ("OCT2HEX", 1, 2),
    ("HEX2DEC", 1, 1),
    ("HEX2BIN", 1, 2),
    ("HEX2OCT", 1, 2),
    ("BITAND", 2, 2),
    ("BITOR", 2, 2),
    ("BITXOR", 2, 2),
    ("BITLSHIFT", 2, 2),
    ("BITRSHIFT", 2, 2),
    // statistics
    ("RANK.AVG", 2, 3),
    ("PERCENTRANK", 2, 3),
    ("PERCENTRANK.INC", 2, 3),
    ("PERCENTRANK.EXC", 2, 3),
    ("TRIMMEAN", 2, 2),
    ("PEARSON", 2, 2),
    ("COVAR", 2, 2),
    ("STEYX", 2, 2),
    ("FISHER", 1, 1),
    ("FISHERINV", 1, 1),
    ("GAUSS", 1, 1),
    ("PHI", 1, 1),
    ("T.DIST.RT", 2, 2),
    ("TDIST", 3, 3),
    ("TINV", 2, 2),
    ("CHISQ.DIST.RT", 2, 2),
    ("CHIDIST", 2, 2),
    ("CHISQ.INV", 2, 2),
    ("CHISQ.INV.RT", 2, 2),
    ("CHIINV", 2, 2),
    ("F.DIST", 4, 4),
    ("F.DIST.RT", 3, 3),
    ("FDIST", 3, 3),
    ("F.INV", 3, 3),
    ("F.INV.RT", 3, 3),
    ("FINV", 3, 3),
    ("GAMMA.DIST", 4, 4),
    ("GAMMA.INV", 3, 3),
    ("BETA.DIST", 4, 6),
    ("BETA.INV", 3, 5),
    ("LOGNORM.DIST", 4, 4),
    ("LOGNORM.INV", 3, 3),
    ("WEIBULL.DIST", 4, 4),
    ("HYPGEOM.DIST", 5, 5),
    ("NEGBINOM.DIST", 4, 4),
    ("BINOM.INV", 3, 3),
    ("BINOMDIST", 4, 4),
    ("POISSON", 3, 3),
    ("EXPONDIST", 3, 3),
    ("CONFIDENCE", 3, 3),
    ("CONFIDENCE.NORM", 3, 3),
    ("CONFIDENCE.T", 3, 3),
    ("CHISQ.TEST", 2, 2),
    ("CHITEST", 2, 2),
    ("F.TEST", 2, 2),
    ("FTEST", 2, 2),
    ("T.TEST", 4, 4),
    ("TTEST", 4, 4),
    ("Z.TEST", 2, 3),
    ("ZTEST", 2, 3),
    ("LINEST", 1, 4),
    ("LOGEST", 1, 4),
    ("TREND", 1, 4),
    ("GROWTH", 1, 4),
    // finance
    ("SLN", 3, 3),
    ("SYD", 4, 4),
    ("DB", 4, 5),
    ("DDB", 4, 5),
    ("EFFECT", 2, 2),
    ("NOMINAL", 2, 2),
    ("CUMIPMT", 6, 6),
    ("CUMPRINC", 6, 6),
    ("ISPMT", 4, 4),
    ("MIRR", 3, 3),
    ("RRI", 3, 3),
    ("PDURATION", 3, 3),
    ("FVSCHEDULE", 2, 2),
];

pub(super) type Num = Result<f64, ErrorCode>;

pub(super) fn num(v: f64) -> R {
    if v.is_finite() {
        Ok(Value::num(v))
    } else {
        Err(ErrorCode::Num)
    }
}

/// `ok` or #NUM!
pub(super) fn need(ok: bool) -> Result<(), ErrorCode> {
    if ok {
        Ok(())
    } else {
        Err(ErrorCode::Num)
    }
}

/// The number at `i`, or `default` when there is no such argument. As in Excel, one left empty
/// after a comma or pointing to a blank cell is 0.
pub(super) fn opt(v: &[Value], i: usize, default: f64) -> Num {
    v.get(i).map_or(Ok(default), to_number)
}

pub(super) fn at(v: &[Value], i: usize) -> Num {
    v.get(i).map_or(Err(ErrorCode::Value), to_number)
}

pub(super) fn flag(v: &[Value], i: usize, default: bool) -> Result<bool, ErrorCode> {
    v.get(i).map_or(Ok(default), Value::truthy)
}

pub(super) fn text(v: &Value) -> Result<String, ErrorCode> {
    match v {
        Value::Error(e) => Err(*e),
        v => Ok(v.text_value()),
    }
}

/// Fewest arguments of a function here or among the bond functions; 0 for others.
pub(super) fn fewest(name: &str) -> usize {
    match name {
        // a second limit is required once there is a comma for it
        "ERF" => 2,
        _ => SPECS.iter().chain(super::functions_finance::SPECS).chain(super::functions_eng::SPECS).find(|s| s.0 == name).map_or(0, |s| s.1),
    }
}

/// Without the arguments left empty at the end, for the functions that take their defaults then.
pub(super) fn trimmed(a: &[Expr], fewest: usize) -> &[Expr] {
    let mut n = a.len();
    while n > fewest && matches!(a[n - 1], Expr::Missing) {
        n -= 1;
    }
    &a[..n]
}

/// The arguments with `default` in place of argument `i` when it was left empty.
pub(super) fn filled(a: &[Expr], i: usize, default: i64) -> Vec<Expr> {
    let mut a = a.to_vec();
    if let Some(e) = a.get_mut(i).filter(|e| matches!(e, Expr::Missing)) {
        *e = Expr::Lit(Value::int(default));
    }
    a
}

/// Numeric functions of scalar arguments, applied element by element to arrays.
pub(super) fn scalar_fn(name: &str) -> Option<fn(&[Value]) -> Num> {
    Some(match name {
        "SQRTPI" => |v| {
            let x = at(v, 0)?;
            need(x >= 0.0)?;
            Ok((x * std::f64::consts::PI).sqrt())
        },
        "SEC" => |v| Ok(1.0 / angle(v)?.cos()),
        "CSC" => |v| nonzero(angle(v)?).map(|x| 1.0 / x.sin()),
        "COT" => |v| nonzero(angle(v)?).map(|x| 1.0 / x.tan()),
        "ACOT" => |v| Ok(std::f64::consts::FRAC_PI_2 - at(v, 0)?.atan()),
        "SECH" => |v| Ok(1.0 / at(v, 0)?.cosh()),
        "CSCH" => |v| nonzero(at(v, 0)?).map(|x| 1.0 / x.sinh()),
        "COTH" => |v| nonzero(at(v, 0)?).map(|x| 1.0 / x.tanh()),
        "GAMMA" => |v| gamma(at(v, 0)?),
        "GAMMALN" => |v| {
            let x = at(v, 0)?;
            need(x > 0.0)?;
            Ok(special::ln_gamma(x))
        },
        "ERF" => |v| {
            let erf = |x: f64| if x.abs() < 0.5 { x.signum() * special::gamma_p(0.5, x * x) } else { 1.0 - special::erfc(x) };
            let a = at(v, 0)?;
            Ok(if v.len() > 1 { erf(at(v, 1)?) - erf(a) } else { erf(a) })
        },
        "ERFC" => |v| Ok(special::erfc(at(v, 0)?)),
        "DELTA" => |v| Ok(f64::from(at(v, 0)? == opt(v, 1, 0.0)?)),
        "GESTEP" => |v| Ok(f64::from(at(v, 0)? >= opt(v, 1, 0.0)?)),
        "FACTDOUBLE" => |v| {
            let n = at(v, 0)?.trunc();
            need((-1.0..=300.0).contains(&n))?;
            let mut r = 1.0;
            let mut k = n;
            while k > 1.0 {
                r *= k;
                k -= 2.0;
            }
            Ok(r)
        },
        "COMBINA" => |v| {
            let (n, k) = (at(v, 0)?.floor(), at(v, 1)?.floor());
            need(n >= 0.0 && k >= 0.0 && n + k <= 2_147_483_648.0 && (n > 0.0 || k == 0.0))?;
            Ok(if k == 0.0 { 1.0 } else { combinations(n + k - 1.0, k) })
        },
        "PERMUTATIONA" => |v| {
            let (n, k) = (at(v, 0)?.floor(), at(v, 1)?.floor());
            need(n >= 0.0 && k >= 0.0 && n <= 2_147_483_647.0)?;
            Ok(n.powf(k))
        },
        "BITAND" => |v| bits(v, |a, b| a & b),
        "BITOR" => |v| bits(v, |a, b| a | b),
        "BITXOR" => |v| bits(v, |a, b| a ^ b),
        "BITLSHIFT" => |v| shift(at(v, 0)?, at(v, 1)?),
        "BITRSHIFT" => |v| shift(at(v, 0)?, -at(v, 1)?),
        // ---- distributions ----
        "FISHER" => |v| {
            let x = at(v, 0)?;
            need(x.abs() < 1.0)?;
            Ok(x.atanh())
        },
        "FISHERINV" => |v| Ok(at(v, 0)?.tanh()),
        "GAUSS" => |v| Ok(special::norm_cdf(at(v, 0)?) - 0.5),
        "PHI" => |v| Ok(special::norm_pdf(at(v, 0)?)),
        "T.DIST.RT" => |v| {
            let (t, df) = (at(v, 0)?, freedom(&v[1])?);
            need(df >= 1.0)?;
            Ok(special::t_cdf(-t, df))
        },
        "TDIST" => |v| {
            let (t, df, tails) = (at(v, 0)?, freedom(&v[1])?, at(v, 2)?.trunc());
            need(t >= 0.0 && df >= 1.0 && (tails == 1.0 || tails == 2.0))?;
            Ok(tails * special::t_cdf(-t, df))
        },
        "TINV" => |v| {
            let (p, df) = (at(v, 0)?, freedom(&v[1])?);
            need(p > 0.0 && p < 2.0 && df >= 1.0)?;
            Ok(-special::t_inv(p / 2.0, df))
        },
        "CHISQ.DIST.RT" | "CHIDIST" => |v| {
            let (x, k) = (at(v, 0)?, freedom(&v[1])?);
            need(x >= 0.0 && k >= 1.0)?;
            Ok(special::gamma_q(k / 2.0, x / 2.0))
        },
        "CHISQ.INV" => |v| chi_inv(at(v, 0)?, at(v, 1)?, false),
        "CHISQ.INV.RT" | "CHIINV" => |v| chi_inv(at(v, 0)?, at(v, 1)?, true),
        "F.DIST" => |v| {
            let (x, a, b) = (at(v, 0)?, at(v, 1)?.trunc(), at(v, 2)?.trunc());
            need(x >= 0.0 && a >= 1.0 && b >= 1.0)?;
            Ok(if v[3].truthy()? { f_cdf(x, a, b) } else { f_pdf(x, a, b) })
        },
        "F.DIST.RT" | "FDIST" => |v| {
            let (x, a, b) = (at(v, 0)?, at(v, 1)?.trunc(), at(v, 2)?.trunc());
            need(x >= 0.0 && a >= 1.0 && b >= 1.0)?;
            Ok(f_sf(x, a, b))
        },
        "F.INV" => |v| f_inv(at(v, 0)?, at(v, 1)?, at(v, 2)?, false),
        "F.INV.RT" | "FINV" => |v| f_inv(at(v, 0)?, at(v, 1)?, at(v, 2)?, true),
        "GAMMA.DIST" => |v| {
            let (x, a, b) = (at(v, 0)?, at(v, 1)?, at(v, 2)?);
            need(x >= 0.0 && a > 0.0 && b > 0.0)?;
            Ok(if v[3].truthy()? {
                special::gamma_p(a, x / b)
            } else if x == 0.0 {
                match a.partial_cmp(&1.0) {
                    Some(Ordering::Equal) => 1.0 / b,
                    Some(Ordering::Greater) => 0.0,
                    _ => return Err(ErrorCode::Num),
                }
            } else {
                ((a - 1.0) * (x / b).ln() - x / b - special::ln_gamma(a)).exp() / b
            })
        },
        "GAMMA.INV" => |v| {
            let (p, a, b) = (at(v, 0)?, at(v, 1)?, at(v, 2)?);
            need((0.0..1.0).contains(&p) && a > 0.0 && b > 0.0)?;
            Ok(b * invert(|x| special::gamma_p(a, x), p, a.max(1.0)))
        },
        "BETA.DIST" => |v| {
            let (x, a, b, lo, hi) = (at(v, 0)?, at(v, 1)?, at(v, 2)?, opt(v, 4, 0.0)?, opt(v, 5, 1.0)?);
            need(a > 0.0 && b > 0.0 && hi > lo && x >= lo && x <= hi)?;
            let z = (x - lo) / (hi - lo);
            if v[3].truthy()? {
                return Ok(special::beta_inc(a, b, z));
            }
            let ln_beta = special::ln_gamma(a) + special::ln_gamma(b) - special::ln_gamma(a + b);
            Ok((xlny(a - 1.0, z) + xlny(b - 1.0, 1.0 - z) - ln_beta).exp() / (hi - lo))
        },
        "BETA.INV" => |v| {
            let (p, a, b, lo, hi) = (at(v, 0)?, at(v, 1)?, at(v, 2)?, opt(v, 3, 0.0)?, opt(v, 4, 1.0)?);
            need(p > 0.0 && p < 1.0 && a > 0.0 && b > 0.0 && hi > lo)?;
            Ok(lo + (hi - lo) * bisect(|x| special::beta_inc(a, b, x), p, 0.0, 1.0))
        },
        "LOGNORM.DIST" => |v| {
            let (x, m, s) = (at(v, 0)?, at(v, 1)?, at(v, 2)?);
            need(x > 0.0 && s > 0.0)?;
            let z = (x.ln() - m) / s;
            Ok(if v[3].truthy()? { special::norm_cdf(z) } else { special::norm_pdf(z) / (s * x) })
        },
        "LOGNORM.INV" => |v| {
            let (p, m, s) = (at(v, 0)?, at(v, 1)?, at(v, 2)?);
            need(p > 0.0 && p < 1.0 && s > 0.0)?;
            Ok((m + s * special::norm_inv(p)).exp())
        },
        "WEIBULL.DIST" => |v| {
            let (x, a, b) = (at(v, 0)?, at(v, 1)?, at(v, 2)?);
            need(x >= 0.0 && a > 0.0 && b > 0.0)?;
            let t = (x / b).powf(a);
            Ok(if v[3].truthy()? { -(-t).exp_m1() } else { a / b * (x / b).powf(a - 1.0) * (-t).exp() })
        },
        "HYPGEOM.DIST" => |v| {
            let (k, n, m, pop) = (at(v, 0)?.trunc(), at(v, 1)?.trunc(), at(v, 2)?.trunc(), at(v, 3)?.trunc());
            need(k >= 0.0 && n >= 0.0 && m >= 0.0 && n <= pop && m <= pop && pop <= 1e9)?;
            if v[4].truthy()? && k >= n.min(m) {
                return Ok(1.0);
            }
            need(n > 0.0)?;
            if k > n.min(m) || k < n + m - pop {
                return Ok(0.0);
            }
            let pmf = |i: f64| (ln_comb(m, i) + ln_comb(pop - m, n - i) - ln_comb(pop, n)).exp();
            Ok(if v[4].truthy()? { ((n + m - pop).max(0.0) as i64..=k as i64).map(|i| pmf(i as f64)).sum::<f64>().min(1.0) } else { pmf(k) })
        },
        "NEGBINOM.DIST" => |v| {
            let (f, s, p) = (at(v, 0)?.floor(), at(v, 1)?.floor(), at(v, 2)?);
            need(f >= 0.0 && s >= 1.0 && p > 0.0 && p < 1.0)?;
            Ok(if v[3].truthy()? { special::beta_inc(s, f + 1.0, p) } else { (ln_comb(f + s - 1.0, f) + s * p.ln() + f * (1.0 - p).ln()).exp() })
        },
        "BINOM.INV" => |v| {
            let (n, p, alpha) = (at(v, 0)?.trunc(), at(v, 1)?, at(v, 2)?);
            need((0.0..=1e7).contains(&n) && p > 0.0 && p < 1.0 && alpha > 0.0 && alpha < 1.0)?;
            let mut sum = 0.0;
            for k in 0..=n as u64 {
                let k = k as f64;
                sum += (ln_comb(n, k) + xlny(k, p) + xlny(n - k, 1.0 - p)).exp();
                if sum >= alpha {
                    return Ok(k);
                }
            }
            Ok(n)
        },
        "CONFIDENCE" | "CONFIDENCE.NORM" => |v| {
            let (a, s, n) = (at(v, 0)?, at(v, 1)?, at(v, 2)?.trunc());
            need(a > 0.0 && a < 1.0 && s > 0.0 && n >= 1.0)?;
            Ok(-special::norm_inv(a / 2.0) * s / n.sqrt())
        },
        "CONFIDENCE.T" => |v| {
            let (a, s, n) = (at(v, 0)?, at(v, 1)?, at(v, 2)?.trunc());
            need(a > 0.0 && a < 1.0 && s > 0.0 && n >= 1.0)?;
            if n == 1.0 {
                return Err(ErrorCode::DivZero);
            }
            Ok(-special::t_inv(a / 2.0, n - 1.0) * s / n.sqrt())
        },
        // ---- finance ----
        "SLN" => |v| {
            let life = nonzero(at(v, 2)?)?;
            Ok((at(v, 0)? - at(v, 1)?) / life)
        },
        "SYD" => |v| {
            let (cost, salvage, life, per) = (at(v, 0)?, at(v, 1)?, at(v, 2)?, at(v, 3)?);
            need(salvage >= 0.0 && life > 0.0 && per > 0.0 && per <= life)?;
            Ok((cost - salvage) * (life - per + 1.0) * 2.0 / (life * (life + 1.0)))
        },
        "DB" => |v| {
            let (cost, salvage, life, per, month) = (at(v, 0)?, at(v, 1)?, at(v, 2)?, at(v, 3)?, opt(v, 4, 12.0)?.trunc());
            need(cost >= 0.0 && salvage >= 0.0 && life > 0.0 && life <= 1e5 && per > 0.0 && (1.0..=12.0).contains(&month))?;
            need(per <= life + f64::from(month < 12.0))?;
            if cost == 0.0 {
                return Ok(0.0);
            }
            let rate = ((1.0 - (salvage / cost).powf(1.0 / life)) * 1000.0).round() / 1000.0;
            let mut total = cost * rate * month / 12.0;
            if per <= 1.0 {
                return Ok(total);
            }
            let mut dep = 0.0;
            for k in 2..=per as u64 {
                dep = (cost - total) * rate;
                if k as f64 > life {
                    dep = dep * (12.0 - month) / 12.0;
                }
                total += dep;
            }
            Ok(dep)
        },
        "DDB" => |v| {
            let (cost, salvage, life, per, factor) = (at(v, 0)?, at(v, 1)?, at(v, 2)?, at(v, 3)?, opt(v, 4, 2.0)?);
            need(cost >= 0.0 && salvage >= 0.0 && life > 0.0 && per > 0.0 && per <= life && factor > 0.0)?;
            let (rate, per) = ((factor / life).min(1.0), per.max(1.0));
            let old = if rate < 1.0 { cost * (1.0 - rate).powf(per - 1.0) } else { cost * f64::from(per == 1.0) };
            Ok((old - (old * (1.0 - rate)).max(salvage)).max(0.0))
        },
        "EFFECT" => |v| {
            let (r, n) = (at(v, 0)?, at(v, 1)?.trunc());
            need(r > 0.0 && n >= 1.0)?;
            Ok((1.0 + r / n).powf(n) - 1.0)
        },
        "NOMINAL" => |v| {
            let (r, n) = (at(v, 0)?, at(v, 1)?.trunc());
            need(r > 0.0 && n >= 1.0)?;
            Ok(n * ((1.0 + r).powf(1.0 / n) - 1.0))
        },
        "CUMIPMT" => |v| cumulative(v, true),
        "CUMPRINC" => |v| cumulative(v, false),
        "ISPMT" => |v| {
            let (r, per, n, pv) = (at(v, 0)?, at(v, 1)?, nonzero(at(v, 2)?)?, at(v, 3)?);
            Ok(-pv * r * (1.0 - per / n))
        },
        "RRI" => |v| {
            let (n, pv, fv) = (at(v, 0)?, at(v, 1)?, at(v, 2)?);
            need(n > 0.0 && pv != 0.0)?;
            Ok((fv / pv).powf(1.0 / n) - 1.0)
        },
        "PDURATION" => |v| {
            let (r, pv, fv) = (at(v, 0)?, at(v, 1)?, at(v, 2)?);
            need(r > 0.0 && pv > 0.0 && fv > 0.0)?;
            Ok((fv.ln() - pv.ln()) / r.ln_1p())
        },
        _ => return None,
    })
}

/// An angle small enough to have digits within a turn (Excel's limit of 2^27).
fn angle(v: &[Value]) -> Num {
    let x = at(v, 0)?;
    need(x.abs() < 134_217_728.0)?;
    Ok(x)
}

fn nonzero(x: f64) -> Num {
    if x == 0.0 {
        Err(ErrorCode::DivZero)
    } else {
        Ok(x)
    }
}

/// `a * ln b` with 0 * ln 0 = 0
fn xlny(a: f64, b: f64) -> f64 {
    if a == 0.0 {
        0.0
    } else {
        a * b.ln()
    }
}

fn ln_comb(n: f64, k: f64) -> f64 {
    if k < 0.0 || k > n {
        return f64::NEG_INFINITY;
    }
    special::ln_gamma(n + 1.0) - special::ln_gamma(k + 1.0) - special::ln_gamma(n - k + 1.0)
}

fn gamma(x: f64) -> Num {
    need(x != 0.0 && !(x < 0.0 && x.fract() == 0.0))?;
    if x > 0.0 && x.fract() == 0.0 && x <= 171.0 {
        return Ok((1..x as u64).map(|k| k as f64).product());
    }
    if x < 0.5 {
        return Ok(std::f64::consts::PI / ((std::f64::consts::PI * x).sin() * gamma(1.0 - x)?));
    }
    Ok(special::ln_gamma(x).exp())
}

fn whole(x: f64) -> Result<u64, ErrorCode> {
    need(x >= 0.0 && x.fract() == 0.0 && x < 281_474_976_710_656.0)?;
    Ok(x as u64)
}

fn bits(v: &[Value], f: fn(u64, u64) -> u64) -> Num {
    Ok(f(whole(at(v, 0)?)?, whole(at(v, 1)?)?) as f64)
}

fn shift(x: f64, by: f64) -> Num {
    let n = whole(x)?;
    need(by.abs() <= 53.0)?;
    let by = by.trunc() as i32;
    let r = if by >= 0 { u128::from(n) << by } else { u128::from(n) >> -by };
    need(r < 281_474_976_710_656)?;
    Ok(r as f64)
}

fn f_cdf(x: f64, a: f64, b: f64) -> f64 {
    special::beta_inc(a / 2.0, b / 2.0, a * x / (a * x + b))
}

/// Upper tail of the F distribution, accurate for small probabilities.
fn f_sf(x: f64, a: f64, b: f64) -> f64 {
    special::beta_inc(b / 2.0, a / 2.0, b / (a * x + b))
}

fn f_pdf(x: f64, a: f64, b: f64) -> f64 {
    if x == 0.0 {
        return match a as i64 {
            1 => f64::INFINITY,
            2 => 1.0,
            _ => 0.0,
        };
    }
    let ln_beta = special::ln_gamma(a / 2.0) + special::ln_gamma(b / 2.0) - special::ln_gamma((a + b) / 2.0);
    (a / 2.0 * (a / b).ln() + (a / 2.0 - 1.0) * x.ln() - (a + b) / 2.0 * (a * x / b).ln_1p() - ln_beta).exp()
}

/// x in [lo, hi] with f(x) = p for a non-decreasing f.
fn bisect(f: impl Fn(f64) -> f64, p: f64, mut lo: f64, mut hi: f64) -> f64 {
    for _ in 0..2000 {
        let mid = 0.5 * (lo + hi);
        if mid <= lo || mid >= hi {
            break;
        }
        if f(mid) < p {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// x >= 0 with cdf(x) = p; `start` is a first guess of the upper bound.
fn invert(cdf: impl Fn(f64) -> f64, p: f64, start: f64) -> f64 {
    if p <= 0.0 {
        0.0
    } else {
        rising(cdf, p, start)
    }
}

/// x >= 0 where the upper tail sf(x) falls to p.
fn invert_tail(sf: impl Fn(f64) -> f64, p: f64, start: f64) -> f64 {
    if p >= 1.0 {
        0.0
    } else {
        rising(|x| -sf(x), -p, start)
    }
}

fn rising(f: impl Fn(f64) -> f64, p: f64, start: f64) -> f64 {
    let mut hi = start.max(1e-3);
    while f(hi) < p && hi < 1e300 {
        hi *= 2.0;
    }
    bisect(f, p, 0.0, hi)
}

fn chi_inv(p: f64, k: f64, upper: bool) -> Num {
    need((0.0..=1.0).contains(&p) && k >= 1.0 && (if upper { p > 0.0 } else { p < 1.0 }))?;
    let k = k.trunc();
    Ok(if upper { invert_tail(|x| special::gamma_q(k / 2.0, x / 2.0), p, k) } else { invert(|x| special::gamma_p(k / 2.0, x / 2.0), p, k) })
}

fn f_inv(p: f64, a: f64, b: f64, upper: bool) -> Num {
    let (a, b) = (a.trunc(), b.trunc());
    need((0.0..=1.0).contains(&p) && a >= 1.0 && b >= 1.0 && (if upper { p > 0.0 } else { p < 1.0 }))?;
    Ok(if upper { invert_tail(|x| f_sf(x, a, b), p, 1.0) } else { invert(|x| f_cdf(x, a, b), p, 1.0) })
}

/// Interest or principal paid from one period to another. Excel rounds a broken start up.
fn cumulative(v: &[Value], interest: bool) -> Num {
    let (r, n, pv, s, e, ty) = (at(v, 0)?, at(v, 1)?, at(v, 2)?, at(v, 3)?.ceil(), at(v, 4)?.trunc(), at(v, 5)?);
    need(r > 0.0 && n > 0.0 && pv > 0.0 && s >= 1.0 && e >= s && e <= n && e - s <= 1e6 && (ty == 0.0 || ty == 1.0))?;
    let p = functions::pmt(r, n, pv, 0.0, ty);
    let mut sum = 0.0;
    for k in s as u64..=e as u64 {
        let paid = functions::principal(r, k as f64, n, pv, 0.0, ty);
        sum += if interest { p - paid } else { paid };
    }
    Ok(sum)
}

pub fn call(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    let &(_, min, max) = SPECS.iter().find(|s| s.0 == name)?;
    if a.len() < min || a.len() > max {
        return Some(Value::err(ErrorCode::Value));
    }
    let a = if name.starts_with("BETA.") { trimmed(a, min) } else { a };
    if let Some(f) = scalar_fn(name) {
        return Some(ev.lift(a, &|v| {
            if let Some(e) = v.iter().find_map(Value::error) {
                return Err(e);
            }
            num(f(v)?)
        }));
    }
    let r = match name {
        "OFFSET" | "INDIRECT" => ev.as_ref(&Expr::Call(name.into(), a.to_vec())).unwrap_or(Err(ErrorCode::Ref)).map(|r| match ev.read_rect(&r) {
            Value::Array(x) if x.data.len() == 1 => x.data[0].clone(),
            v => v,
        }),
        "ADDRESS" => {
            // a blank cell is FALSE there, an argument left out is not
            let style = a.get(3).filter(|e| !matches!(e, Expr::Missing)).map(|e| ev.scalar(e));
            let blank = style.is_some_and(|v| v.is_empty());
            return Some(ev.lift(a, &|v| {
                let mut v = v.to_vec();
                if blank {
                    v[3] = Value::Bool(false);
                }
                address(&v)
            }));
        }
        "XMATCH" => xmatch(ev, a),
        "DATATABLE" => crate::data_table::call(ev, a),
        "LOOKUP" => lookup(ev, a),
        "SINGLE" => Ok(single(ev, &a[0])),
        "AREAS" => match ev.areas(&a[0]) {
            Some(list) => list.map(|l| Value::int(l.len() as i64)),
            None => ev.as_ref(&a[0]).unwrap_or(Err(ErrorCode::Value)).map(|_| Value::int(1)),
        },
        "ISREF" if ev.areas(&a[0]).is_some() => Ok(Value::Bool(true)),
        "ISREF" => Ok(Value::Bool(ev.as_ref(&a[0]).is_some_and(|r| r.is_ok()))),
        "ISFORMULA" | "FORMULATEXT" => (|| {
            let r = ev.as_ref(&a[0]).ok_or(ErrorCode::Value)??;
            let f = ev.host.formula_text(&r.sheet, crate::value::CellCoord::new(r.r0, r.c0));
            Ok(match f {
                f if name == "ISFORMULA" => Value::Bool(f.is_some()),
                Some(f) => Value::text(f),
                None => return Err(ErrorCode::NA),
            })
        })(),
        "SHEET" => (|| {
            let sheet = match a.first() {
                None => ev.sheet.clone(),
                Some(e) => match ev.as_ref(e) {
                    Some(r) => r?.sheet,
                    None => ev.text(e)?,
                },
            };
            ev.host.sheet_number(&sheet).map(|n| Value::int(n as i64 + 1)).ok_or(ErrorCode::NA)
        })(),
        "SHEETS" => match a.first() {
            None => Ok(Value::int(ev.host.sheet_count() as i64)),
            Some(e) => match ev.areas(e) {
                Some(list) => list.and_then(|l| {
                    let mut names = std::collections::HashSet::new();
                    for e in &l {
                        names.insert(ev.as_ref(e).ok_or(ErrorCode::Value)??.sheet);
                    }
                    Ok(Value::int(names.len() as i64))
                }),
                None => ev.as_ref(e).unwrap_or(Err(ErrorCode::Value)).map(|_| Value::int(1)),
            },
        },
        "HYPERLINK" => match ev.scalar(&a[0]) {
            Value::Error(e) => Err(e),
            address => a.get(1).map_or_else(|| text(&address).map(Value::text), |e| Ok(ev.scalar(e))),
        },
        "MAP" | "REDUCE" | "SCAN" | "BYROW" | "BYCOL" | "MAKEARRAY" => lambda_helper(ev, name, a),
        "TEXTSPLIT" => text_split(ev, a),
        "WRAPROWS" | "WRAPCOLS" => wrap(ev, a, name == "WRAPROWS"),
        "EXPAND" => expand(ev, a),
        "FREQUENCY" => frequency(ev, a),
        "MODE.MULT" => mode_mult(ev, a),
        "WEEKNUM" | "ISOWEEKNUM" | "YEARFRAC" | "DAYS360" => return Some(ev.lift(a, &|v| dates(name, v))),
        "NETWORKDAYS.INTL" | "WORKDAY.INTL" => workdays(ev, a, name.starts_with('N')),
        "FIXED" => return Some(ev.lift(&filled(a, 1, 2), &|v| texts(name, v))),
        "CLEAN" | "DOLLAR" | "NUMBERVALUE" | "LENB" | "ROMAN" | "ARABIC" => return Some(ev.lift(a, &|v| texts(name, v))),
        "BASE" | "DECIMAL" => return Some(ev.lift(a, &|v| base(name, v))),
        n if n.contains("2BIN") || n.contains("2OCT") || n.contains("2DEC") || n.contains("2HEX") => return Some(ev.lift(a, &|v| convert_base(name, v))),
        "SUMX2MY2" | "SUMX2PY2" | "SUMXMY2" | "PEARSON" | "COVAR" | "STEYX" => paired(ev, a, name),
        "SERIESSUM" => (|| {
            let (x, n, m) = (ev.number(&a[0])?, ev.number(&a[1])?, ev.number(&a[2])?);
            let c = ev.array(&a[3])?;
            let mut s = 0.0;
            for (i, v) in c.data.iter().enumerate() {
                let power = n + i as f64 * m;
                need(x != 0.0 || power != 0.0)?;
                s += to_number(v)? * x.powf(power);
            }
            num(s)
        })(),
        "MULTINOMIAL" => functions::strict_numbers(ev, a).and_then(|x| {
            need(x.iter().all(|v| *v >= 0.0))?;
            let mut total = 0.0;
            let mut r = 1.0;
            for v in x {
                total += v.trunc();
                r *= combinations(total, v.trunc());
            }
            num(r)
        }),
        "RANK.AVG" => (|| {
            let v = ev.number(&a[0])?;
            let x = ev.numbers(&a[1..2])?;
            let asc = ev.classic_bool(a, 2, false)?;
            let same = x.iter().filter(|w| **w == v).count();
            if same == 0 {
                return Err(ErrorCode::NA);
            }
            let before = x.iter().filter(|w| if asc { **w < v } else { **w > v }).count();
            num(before as f64 + (same as f64 + 1.0) / 2.0)
        })(),
        "PERCENTRANK" | "PERCENTRANK.INC" | "PERCENTRANK.EXC" => percent_rank(ev, a, name.ends_with("EXC")),
        "TRIMMEAN" => (|| {
            let mut x = ev.numbers(&a[..1])?;
            let p = ev.number(&a[1])?;
            need(!x.is_empty() && (0.0..1.0).contains(&p))?;
            x.sort_by(f64::total_cmp);
            let cut = (x.len() as f64 * p / 2.0 + 1e-9).floor() as usize;
            let kept = &x[cut..x.len() - cut];
            num(kept.iter().sum::<f64>() / kept.len() as f64)
        })(),
        "BINOMDIST" => return functions::call(ev, "BINOM.DIST", a),
        "POISSON" => return functions::call(ev, "POISSON.DIST", a),
        "EXPONDIST" => return functions::call(ev, "EXPON.DIST", a),
        "CHISQ.TEST" | "CHITEST" => chi_test(ev, a),
        "F.TEST" | "FTEST" => (|| {
            let (x, y) = (ev.numbers(&a[..1])?, ev.numbers(&a[1..2])?);
            let ((_, vx), (_, vy)) = (mean_var(&x)?, mean_var(&y)?);
            nonzero(vx)?;
            nonzero(vy)?;
            let p = f_sf(vx / vy, x.len() as f64 - 1.0, y.len() as f64 - 1.0);
            num(2.0 * p.min(1.0 - p))
        })(),
        "T.TEST" | "TTEST" => t_test(ev, a),
        "Z.TEST" | "ZTEST" => (|| {
            let x = ev.numbers(&a[..1])?;
            if x.is_empty() {
                return Err(ErrorCode::NA);
            }
            let mu = ev.number(&a[1])?;
            let n = x.len() as f64;
            let m = x.iter().sum::<f64>() / n;
            let s = match a.get(2) {
                Some(e) => {
                    let s = ev.number(e)?;
                    need(s > 0.0)?;
                    s
                }
                None => mean_var(&x)?.1.sqrt(),
            };
            nonzero(s)?;
            num(special::norm_cdf(-(m - mu) / (s / n.sqrt())))
        })(),
        "LINEST" | "LOGEST" => linest(ev, a, name == "LOGEST"),
        "TREND" | "GROWTH" => trend(ev, a, name == "GROWTH"),
        "MIRR" => (|| {
            let x = ev.numbers(&a[..1])?;
            let (fin, re) = (ev.number(&a[1])?, ev.number(&a[2])?);
            let n = x.len() as f64;
            let neg: f64 = x.iter().enumerate().filter(|(_, v)| **v < 0.0).map(|(i, v)| v / (1.0 + fin).powi(i as i32)).sum();
            let pos: f64 = x.iter().enumerate().filter(|(_, v)| **v > 0.0).map(|(i, v)| v * (1.0 + re).powf(n - 1.0 - i as f64)).sum();
            if neg == 0.0 || pos == 0.0 {
                return Err(ErrorCode::DivZero);
            }
            num((-pos / neg).powf(1.0 / (n - 1.0)) - 1.0)
        })(),
        "FVSCHEDULE" => (|| {
            let p = ev.number(&a[0])?;
            let mut r = p;
            for v in &ev.array(&a[1])?.data {
                r *= 1.0 + to_number(v)?;
            }
            num(r)
        })(),
        _ => return None,
    };
    Some(r.unwrap_or_else(Value::Error))
}

// ---- references --------------------------------------------------------------------------------

/// `R3C2`, `R[-1]C`: row and column (0-based) of an R1C1 reference.
fn r1c1(t: &str, cell: Option<crate::value::CellCoord>) -> Option<(i64, i64)> {
    let up = t.trim().to_ascii_uppercase();
    let (r, c) = up.strip_prefix('R')?.split_once('C')?;
    let part = |s: &str, own: Option<i64>| -> Option<i64> {
        if s.is_empty() {
            return own;
        }
        match s.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
            Some(d) => Some(own? + d.parse::<i64>().ok().filter(|d| d.abs() < 1 << 40)?),
            None => s.parse::<i64>().ok().filter(|v| (1..1 << 40).contains(v)).map(|v| v - 1),
        }
    };
    Some((part(r, cell.map(|c| c.row as i64))?, part(c, cell.map(|c| i64::from(c.col)))?))
}

/// The cells a computed reference stands for (`OFFSET(...)`, `INDIRECT(...)`, `INDEX(range, ...)`).
pub(super) fn computed_ref(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Result<Rect, ErrorCode>> {
    const LAST_ROW: i64 = 1 << 40;
    match name {
        "OFFSET" if (3..=5).contains(&a.len()) => Some((|| {
            let base = ev.as_ref(&a[0]).ok_or(ErrorCode::Value)??;
            let (dr, dc) = (ev.int_arg(&a[1])?, ev.int_arg(&a[2])?);
            let h = ev.int_or(a, 3, base.rows() as i64)?;
            let w = ev.int_or(a, 4, i64::from(base.cols()))?;
            if h == 0 || w == 0 {
                return Err(ErrorCode::Ref);
            }
            // a negative size extends up or to the left
            let span = |from: i64, n: i64| if n > 0 { (from, from.saturating_add(n - 1)) } else { (from.saturating_add(n + 1), from) };
            let (r0, r1) = span((base.r0 as i64).saturating_add(dr), h);
            let (c0, c1) = span(i64::from(base.c0).saturating_add(dc), w);
            if r0 < 0 || c0 < 0 || r1 > LAST_ROW || c1 > 16_383 {
                return Err(ErrorCode::Ref);
            }
            let r = Rect { sheet: base.sheet, r0: r0 as u64, c0: c0 as u32, r1: r1 as u64, c1: c1 as u32 };
            ev.note_dynamic(&r)?;
            Ok(r)
        })()),
        "INDIRECT" if (1..=2).contains(&a.len()) => Some((|| {
            let t = ev.text(&a[0])?;
            let r = if ev.classic_bool(a, 1, true)? {
                match parse_formula(t.trim()) {
                    Ok(e @ (Expr::Ref(_) | Expr::Name(_) | Expr::Struct(_) | Expr::Spill(_))) => {
                        ev.as_ref(&e).ok_or(ErrorCode::Ref)?.map_err(|_| ErrorCode::Ref)?
                    }
                    _ => return Err(ErrorCode::Ref),
                }
            } else {
                let (sheet, body) = match t.rsplit_once('!') {
                    Some((s, b)) => (s.trim_matches('\'').replace("''", "'"), b),
                    None => (ev.sheet.clone(), t.as_str()),
                };
                let (from, to) = body.split_once(':').unwrap_or((body, body));
                let (p, q) = (r1c1(from, ev.cell).ok_or(ErrorCode::Ref)?, r1c1(to, ev.cell).ok_or(ErrorCode::Ref)?);
                if !ev.host.has_sheet(&sheet) || p.0.min(q.0) < 0 || p.1.min(q.1) < 0 || p.1.max(q.1) > 16_383 {
                    return Err(ErrorCode::Ref);
                }
                Rect { sheet, r0: p.0.min(q.0) as u64, c0: p.1.min(q.1) as u32, r1: p.0.max(q.0) as u64, c1: p.1.max(q.1) as u32 }
            };
            ev.note_dynamic(&r)?;
            Ok(r)
        })()),
        "INDEX" if (2..=4).contains(&a.len()) => {
            let picked = match ev.index_area(a) {
                Ok(p) => p,
                Err(e) => return Some(Err(e)),
            };
            let a = picked.as_deref().unwrap_or(a);
            let base = match ev.as_ref(&a[0])? {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some((|| {
                let (r, c) = (ev.int_arg(&a[1])?, ev.int_or(a, 2, 0)?);
                let (r, c) = if a.len() == 2 && base.rows() == 1 && base.cols() > 1 { (1, r) } else { (r, c) };
                if r < 0 || c < 0 {
                    return Err(ErrorCode::Value);
                }
                if r as u64 > base.rows() || c > i64::from(base.cols()) {
                    return Err(ErrorCode::Ref);
                }
                let (r0, r1) = if r == 0 { (base.r0, base.r1) } else { (base.r0 + r as u64 - 1, base.r0 + r as u64 - 1) };
                let (c0, c1) = if c == 0 { (base.c0, base.c1) } else { (base.c0 + c as u32 - 1, base.c0 + c as u32 - 1) };
                Ok(Rect { sheet: base.sheet.clone(), r0, c0, r1, c1 })
            })())
        }
        _ => None,
    }
}

fn address(v: &[Value]) -> R {
    // here an argument left empty does take its default: `ADDRESS(1,3,,,"시트")`
    let given = |i: usize| v.get(i).filter(|x| !x.is_empty());
    let (r, c, kind) = (at(v, 0)?.trunc(), at(v, 1)?.trunc(), given(2).map_or(Ok(1.0), to_number)?.trunc());
    if r < 1.0 || r > 1e12 || !(1.0..=16_384.0).contains(&c) || !(1.0..=4.0).contains(&kind) {
        return Err(ErrorCode::Value);
    }
    let (row_abs, col_abs) = (kind == 1.0 || kind == 2.0, kind == 1.0 || kind == 3.0);
    let body = if given(3).map_or(Ok(true), Value::truthy)? {
        format!("{}{}{}{r}", if col_abs { "$" } else { "" }, col_name(c as u32 - 1), if row_abs { "$" } else { "" })
    } else {
        let part = |l: &str, n: f64, abs: bool| if abs { format!("{l}{n}") } else { format!("{l}[{n}]") };
        part("R", r, row_abs) + &part("C", c, col_abs)
    };
    let sheet = match v.get(4) {
        None | Some(Value::Empty) => String::new(),
        Some(s) => super::rewrite::sheet_prefix(&text(s)?),
    };
    Ok(Value::text(sheet + &body))
}

/// `@range`: the cell of the range in the formula's own row or column, or the first value.
fn single(ev: &mut Evaluator, e: &Expr) -> Value {
    if let (Some(Ok(r)), Some(cell)) = (ev.as_ref(e), ev.cell) {
        if r.rows() == 1 && r.cols() == 1 {
            return ev.scalar(e);
        }
        let row = if r.rows() == 1 { r.r0 } else { cell.row };
        let col = if r.cols() == 1 { r.c0 } else { cell.col };
        // several rows and columns meet the formula's cell only when it lies inside both
        if (r.r0..=r.r1).contains(&row) && (r.c0..=r.c1).contains(&col) {
            return ev.host.cell(&r.sheet, crate::value::CellCoord::new(row, col));
        }
        return Value::err(ErrorCode::Value);
    }
    ev.scalar(e)
}

fn xmatch(ev: &mut Evaluator, a: &[Expr]) -> R {
    let key = ev.eval(&a[0]);
    let look = ev.array(&a[1])?;
    if look.rows != 1 && look.cols != 1 {
        return Err(ErrorCode::Value);
    }
    let (mode, search) = (ev.int_or(a, 2, 0)?, ev.int_or(a, 3, 1)?);
    let items: Vec<&Value> = look.data.iter().collect();
    Ok(lift_values(&[key], &|k| functions::xfind(&k[0], &items, mode, search)?.map(|i| Value::int(i as i64 + 1)).ok_or(ErrorCode::NA)))
}

fn lookup(ev: &mut Evaluator, a: &[Expr]) -> R {
    let key = ev.eval(&a[0]);
    let look = ev.array(&a[1])?;
    let vector = look.rows == 1 || look.cols == 1;
    // array form: search the first column (or row when wider than tall), answer from the last
    let by_row = look.cols > look.rows;
    let (items, answers): (Vec<Value>, Vec<Value>) = match a.get(2) {
        Some(e) => {
            // of a block its first row or column is searched
            let items = match (vector, by_row) {
                (true, _) => look.data.clone(),
                (_, true) => look.row(0).to_vec(),
                _ => (0..look.rows).map(|r| look.at(r, 0).clone()).collect(),
            };
            (items, ev.array(e)?.data.clone())
        }
        None if vector => (look.data.clone(), look.data.clone()),
        None if by_row => (look.row(0).to_vec(), look.row(look.rows - 1).to_vec()),
        None => ((0..look.rows).map(|r| look.at(r, 0).clone()).collect(), (0..look.rows).map(|r| look.at(r, look.cols - 1).clone()).collect()),
    };
    let refs: Vec<&Value> = items.iter().collect();
    Ok(lift_values(&[key], &|k| {
        if let Value::Error(e) = k[0] {
            return Err(e);
        }
        functions::lookup_approx(&k[0], &refs).and_then(|i| answers.get(i).cloned()).ok_or(ErrorCode::NA)
    }))
}

// ---- LAMBDA helpers ----------------------------------------------------------------------------

fn lambda_helper(ev: &mut Evaluator, name: &str, a: &[Expr]) -> R {
    let (f, rest) = a.split_last().ok_or(ErrorCode::Value)?;
    // the value a call must give for one element
    let one = |v: Value| if functions::is_multi(&v) { Value::err(ErrorCode::Calc) } else { v.scalar() };
    match name {
        "MAP" => {
            let arrays: Vec<Arc<Array>> = rest.iter().map(|e| ev.array(e)).collect::<Result<_, _>>()?;
            let (rows, cols) = (arrays.iter().map(|x| x.rows).max().unwrap_or(0), arrays.iter().map(|x| x.cols).max().unwrap_or(0));
            let mut out = Vec::with_capacity(rows * cols);
            for r in 0..rows {
                for c in 0..cols {
                    let args = arrays.iter().map(|x| if r < x.rows && c < x.cols { x.at(r, c).clone() } else { Value::err(ErrorCode::NA) }).collect();
                    out.push(one(ev.call_lambda(f, args)?));
                }
            }
            Ok(Value::array(Array::new(rows, cols, out)))
        }
        "REDUCE" | "SCAN" => {
            let (init, arr) = if rest.len() == 2 { (Some(ev.eval(&rest[0])), ev.array(&rest[1])?) } else { (None, ev.array(&rest[0])?) };
            let mut acc = init;
            let mut trail = Vec::with_capacity(arr.data.len());
            for v in &arr.data {
                let next = match acc.take() {
                    None | Some(Value::Empty) if rest.len() == 1 || matches!(rest[0], Expr::Missing) => v.clone(),
                    prev => ev.call_lambda(f, vec![prev.unwrap_or_default(), v.clone()])?,
                };
                if name == "SCAN" {
                    trail.push(one(next.clone()));
                }
                acc = Some(next);
            }
            Ok(if name == "SCAN" { Value::array(Array::new(arr.rows, arr.cols, trail)) } else { acc.unwrap_or(Value::Empty) })
        }
        "BYROW" | "BYCOL" => {
            let arr = ev.array(&rest[0])?;
            let row = name == "BYROW";
            let n = if row { arr.rows } else { arr.cols };
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let part =
                    if row { Array::new(1, arr.cols, arr.row(i).to_vec()) } else { Array::column((0..arr.rows).map(|r| arr.at(r, i).clone()).collect()) };
                out.push(one(ev.call_lambda(f, vec![Value::array(part)])?));
            }
            Ok(Value::array(if row { Array::new(n, 1, out) } else { Array::new(1, n, out) }))
        }
        _ => {
            let (rows, cols) = (ev.int_arg(&rest[0])?, ev.int_arg(&rest[1])?);
            if rows < 1 || cols < 1 || rows.saturating_mul(cols) > 4_000_000 {
                return Err(ErrorCode::Value);
            }
            let mut out = Vec::with_capacity((rows * cols) as usize);
            for r in 1..=rows {
                for c in 1..=cols {
                    out.push(one(ev.call_lambda(f, vec![Value::int(r), Value::int(c)])?));
                }
            }
            Ok(Value::array(Array::new(rows as usize, cols as usize, out)))
        }
    }
}

// ---- arrays ------------------------------------------------------------------------------------

fn delimiters(ev: &mut Evaluator, a: &[Expr], i: usize) -> Result<Vec<String>, ErrorCode> {
    match a.get(i) {
        None | Some(Expr::Missing) => Ok(Vec::new()),
        Some(e) => {
            let d: Vec<String> = ev.array(e)?.data.iter().map(text).collect::<Result<_, _>>()?;
            if d.iter().any(String::is_empty) {
                return Err(ErrorCode::Value);
            }
            Ok(d)
        }
    }
}

fn split_any(s: &str, delims: &[String], ignore_case: bool) -> Vec<String> {
    if delims.is_empty() {
        return vec![s.to_string()];
    }
    let chars: Vec<char> = s.chars().collect();
    let ds: Vec<Vec<char>> = delims.iter().map(|d| d.chars().collect()).collect();
    let eq = |a: char, b: char| a == b || (ignore_case && a.to_lowercase().eq(b.to_lowercase()));
    let mut out = vec![String::new()];
    let mut i = 0;
    while i < chars.len() {
        // the longest delimiter that starts here
        let hit = ds.iter().filter(|d| i + d.len() <= chars.len() && d.iter().zip(&chars[i..]).all(|(x, y)| eq(*x, *y))).map(Vec::len).max();
        match hit {
            Some(n) => {
                out.push(String::new());
                i += n;
            }
            None => {
                if let Some(s) = out.last_mut() {
                    s.push(chars[i]);
                }
                i += 1;
            }
        }
    }
    out
}

fn text_split(ev: &mut Evaluator, a: &[Expr]) -> R {
    let s = ev.text(&a[0])?;
    let (cd, rd) = (delimiters(ev, a, 1)?, delimiters(ev, a, 2)?);
    if cd.is_empty() && rd.is_empty() {
        return Err(ErrorCode::Value);
    }
    let skip = ev.bool_or(a, 3, false)?;
    let ignore_case = ev.bool_or(a, 4, false)?;
    let pad = match a.get(5) {
        None | Some(Expr::Missing) => Value::err(ErrorCode::NA),
        Some(e) => ev.scalar(e),
    };
    let keep = |v: &String| !(skip && v.is_empty());
    let rows: Vec<Vec<String>> =
        split_any(&s, &rd, ignore_case).into_iter().filter(keep).map(|r| split_any(&r, &cd, ignore_case).into_iter().filter(keep).collect()).collect();
    let w = rows.iter().map(Vec::len).max().unwrap_or(0);
    if w == 0 {
        return Err(ErrorCode::Calc);
    }
    let mut data = Vec::with_capacity(rows.len() * w);
    for r in &rows {
        data.extend((0..w).map(|c| r.get(c).map_or(pad.clone(), Value::text)));
    }
    Ok(Value::array(Array::new(rows.len(), w, data)))
}

fn wrap(ev: &mut Evaluator, a: &[Expr], rows: bool) -> R {
    let v = ev.array(&a[0])?;
    let n = ev.int_arg(&a[1])?;
    if v.rows != 1 && v.cols != 1 {
        return Err(ErrorCode::Value);
    }
    need(n >= 1)?;
    let n = (n as usize).min(v.data.len().max(1));
    let pad = match a.get(2) {
        None | Some(Expr::Missing) => Value::err(ErrorCode::NA),
        Some(e) => ev.scalar(e),
    };
    let lines = v.data.len().div_ceil(n);
    let get = |line: usize, k: usize| v.data.get(line * n + k).cloned().unwrap_or(pad.clone());
    let data = if rows { (0..lines * n).map(|i| get(i / n, i % n)).collect() } else { (0..lines * n).map(|i| get(i % lines, i / lines)).collect() };
    Ok(Value::array(if rows { Array::new(lines, n, data) } else { Array::new(n, lines, data) }))
}

fn expand(ev: &mut Evaluator, a: &[Expr]) -> R {
    let v = ev.array(&a[0])?;
    let (r, c) = (ev.int_or(a, 1, v.rows as i64)?, ev.int_or(a, 2, v.cols as i64)?);
    if r < v.rows as i64 || c < v.cols as i64 {
        return Err(ErrorCode::Value);
    }
    need(r.saturating_mul(c) <= 4_000_000)?;
    let pad = match a.get(3) {
        None | Some(Expr::Missing) => Value::err(ErrorCode::NA),
        Some(e) => ev.scalar(e),
    };
    let (r, c) = (r as usize, c as usize);
    let data = (0..r * c).map(|i| if i / c < v.rows && i % c < v.cols { v.at(i / c, i % c).clone() } else { pad.clone() }).collect();
    Ok(Value::array(Array::new(r, c, data)))
}

fn frequency(ev: &mut Evaluator, a: &[Expr]) -> R {
    let x = ev.numbers(&a[..1])?;
    let bins = ev.numbers(&a[1..2])?;
    let mut order: Vec<usize> = (0..bins.len()).collect();
    order.sort_by(|&i, &j| bins[i].total_cmp(&bins[j]));
    let mut out = vec![0i64; bins.len() + 1];
    for v in x {
        let k = order.partition_point(|&i| bins[i] < v);
        out[order.get(k).copied().unwrap_or(bins.len())] += 1;
    }
    Ok(Value::array(Array::column(out.into_iter().map(Value::int).collect())))
}

fn mode_mult(ev: &mut Evaluator, a: &[Expr]) -> R {
    functions::only_numbers(ev, a)?;
    let x = ev.numbers(a)?;
    let mut counts: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    for v in &x {
        *counts.entry((v + 0.0).to_bits()).or_default() += 1;
    }
    let top = counts.values().copied().max().unwrap_or(0);
    if top < 2 {
        return Err(ErrorCode::NA);
    }
    let mut out = Vec::new();
    for v in x {
        // each mode once, in order of first appearance
        if counts.get(&(v + 0.0).to_bits()) == Some(&top) {
            counts.remove(&(v + 0.0).to_bits());
            out.push(Value::num(v));
        }
    }
    Ok(Value::array(Array::column(out)))
}

// ---- dates -------------------------------------------------------------------------------------

pub(super) fn days360(s: IsoDate, e: IsoDate, european: bool) -> i64 {
    let (mut d1, mut d2) = (i64::from(s.day), i64::from(e.day));
    let (mut m2, mut y2) = (i64::from(e.month), i64::from(e.year));
    if european {
        (d1, d2) = (d1.min(30), d2.min(30));
    } else {
        if s.day == days_in_month(i64::from(s.year), s.month) {
            d1 = 30;
        }
        if d2 == 31 {
            if d1 >= 30 {
                d2 = 30;
            } else {
                d2 = 1;
                m2 += 1;
                if m2 > 12 {
                    (m2, y2) = (1, y2 + 1);
                }
            }
        }
    }
    (y2 - i64::from(s.year)) * 360 + (m2 - i64::from(s.month)) * 30 + d2 - d1
}

pub(super) fn year_frac(s: IsoDate, e: IsoDate, basis: i64) -> Num {
    let (s, e) = if s <= e { (s, e) } else { (e, s) };
    let days = s.days_until(&e) as f64;
    let (y1, y2) = (i64::from(s.year), i64::from(e.year));
    Ok(match basis {
        0 => super::functions_finance::accrued_360(&s, &e) / 360.0,
        1 => {
            let within = y1 == y2 || (y2 == y1 + 1 && (s.month, s.day) >= (e.month, e.day));
            let year = if y1 == y2 {
                if is_leap(y1) {
                    366.0
                } else {
                    365.0
                }
            } else if within {
                // 366 when a 29 February lies in the period
                let leap_day = |y: i64| is_leap(y) && (s.to_days()..=e.to_days()).contains(&IsoDate::ymd(y as i32, 2, 29).to_days());
                if leap_day(y1) || leap_day(y2) {
                    366.0
                } else {
                    365.0
                }
            } else {
                (y1..=y2).map(|y| if is_leap(y) { 366.0 } else { 365.0 }).sum::<f64>() / (y2 - y1 + 1) as f64
            };
            days / year
        }
        2 => days / 360.0,
        3 => days / 365.0,
        4 => days360(s, e, true) as f64 / 360.0,
        _ => return Err(ErrorCode::Num),
    })
}

/// Weeks as Excel counts them, whose serial numbers before March 1900 are a day off the calendar.
fn iso_week(d: IsoDate) -> i64 {
    let days = d.serial();
    // the week belongs to the year of its Thursday
    let thursday = days + 4 - functions::weekday_of(days) as i64;
    match IsoDate::from_serial(thursday) {
        Some(t) if thursday > 0 => (thursday - IsoDate::ymd(t.year, 1, 1).serial()) / 7 + 1,
        _ => 52,
    }
}

fn dates(name: &str, v: &[Value]) -> R {
    let d = |i: usize| to_date(&v[i]);
    match name {
        "ISOWEEKNUM" => Ok(Value::int(iso_week(d(0)?))),
        "WEEKNUM" => {
            let day = d(0)?;
            // ISO weekday the week starts on
            let start = match opt(v, 1, 1.0)?.trunc() as i64 {
                1 | 17 => 7,
                2 | 11 => 1,
                k @ 12..=16 => k - 10,
                21 => return Ok(Value::int(iso_week(day))),
                _ => return Err(ErrorCode::Num),
            };
            let jan1 = IsoDate::ymd(day.year, 1, 1).serial();
            let lead = (functions::weekday_of(jan1) as i64 - start).rem_euclid(7);
            Ok(Value::int((day.serial() - jan1 + lead) / 7 + 1))
        }
        "YEARFRAC" => num(year_frac(d(0)?, d(1)?, opt(v, 2, 0.0)?.floor() as i64)?),
        _ => Ok(Value::int(days360(d(0)?, d(1)?, flag(v, 2, false)?))),
    }
}

/// Which ISO weekdays (Monday first) are days off.
fn weekend(ev: &mut Evaluator, a: &[Expr], i: usize) -> Result<[bool; 7], ErrorCode> {
    let v = match a.get(i) {
        None | Some(Expr::Missing) => Value::int(1),
        Some(e) => ev.scalar(e),
    };
    let mut off = [false; 7];
    if let Value::Text(t) = &v {
        if t.len() != 7 || !t.bytes().all(|c| c == b'0' || c == b'1') {
            return Err(ErrorCode::Value);
        }
        for (k, c) in t.bytes().enumerate() {
            off[k] = c == b'1';
        }
        return Ok(off);
    }
    let k = to_number(&v)?.trunc();
    match k as i64 {
        // 1 = Saturday and Sunday, 2 = Sunday and Monday ...
        k @ 1..=7 => {
            off[(k as usize + 4) % 7] = true;
            off[(k as usize + 5) % 7] = true;
        }
        // 11 = Sunday only, 12 = Monday only ...
        k @ 11..=17 => off[(k as usize - 11 + 6) % 7] = true,
        _ => return Err(ErrorCode::Num),
    }
    Ok(off)
}

fn workdays(ev: &mut Evaluator, a: &[Expr], count: bool) -> R {
    let first = to_date(&ev.scalar(&a[0]))?;
    let start = first.serial();
    let off = weekend(ev, a, 2)?;
    let hol: std::collections::HashSet<i64> = functions::holidays(ev, a, 3)?.into_iter().collect();
    let free = |d: i64| off[functions::weekday_of(d) - 1] || hol.contains(&d);
    if count {
        let end = to_date(&ev.scalar(&a[1]))?.serial();
        let (lo, hi, sign) = if start <= end { (start, end, 1) } else { (end, start, -1) };
        return Ok(Value::int(sign * (lo..=hi).filter(|d| !free(*d)).count() as i64));
    }
    let n = ev.number(&a[1])?.floor();
    if off.iter().all(|x| *x) {
        return Err(ErrorCode::Value);
    }
    need(n.abs() <= 400_000.0)?;
    let n = n as i64;
    let mut d = start;
    let mut left = n.abs();
    while left > 0 {
        d += n.signum();
        if !free(d) {
            left -= 1;
        }
    }
    functions::serial_day(d, &first)
}

// ---- text --------------------------------------------------------------------------------------

fn texts(name: &str, v: &[Value]) -> R {
    match name {
        "CLEAN" => Ok(Value::text(text(&v[0])?.chars().filter(|c| (*c as u32) >= 32).collect::<String>())),
        // bytes in a double-byte character set: 2 for Korean, Chinese and Japanese characters
        "LENB" => Ok(Value::int(text(&v[0])?.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum())),
        "FIXED" | "DOLLAR" => {
            let x = match &v[0] {
                Value::Text(t) => match text_number(t) {
                    Some(n) => n,
                    None => Value::num(to_number(&v[0])?),
                },
                Value::Empty => Value::int(0),
                x => {
                    to_number(x)?;
                    x.clone()
                }
            };
            // the won has no smaller coin
            let digits = opt(v, 1, if name == "FIXED" { 2.0 } else { 0.0 })?.trunc();
            need(digits.abs() <= 127.0)?;
            let digits = digits as i32;
            let x = functions::round_fn(&x, digits, "ROUND")?;
            let places = "0".repeat(digits.max(0) as usize);
            let int = if name == "FIXED" && flag(v, 2, false)? { "0" } else { "#,##0" };
            let body = if places.is_empty() { int.to_string() } else { format!("{int}.{places}") };
            Ok(Value::text(functions::format_pattern(&x, &if name == "DOLLAR" { format!("₩{body};-₩{body}") } else { body })))
        }
        "NUMBERVALUE" => {
            let sep = |i: usize, d: char| -> Result<char, ErrorCode> { v.get(i).map_or(Ok(d), |s| text(s)?.chars().next().ok_or(ErrorCode::Value)) };
            let dec = sep(1, '.')?;
            // `NUMBERVALUE("1.234,5",",")`: the other mark then separates the groups
            let group = sep(2, if dec == ',' { '.' } else { ',' })?;
            if dec == group {
                return Err(ErrorCode::Value);
            }
            let whole = match &v[0] {
                Value::Date(d) => return Ok(Value::num(d.to_excel_serial())),
                x => text(x)?,
            };
            let mut t: String = whole.chars().filter(|c| !c.is_whitespace()).collect();
            if t.is_empty() {
                return Ok(Value::int(0));
            }
            // each percent sign divides by a hundred
            let mut percent = 0;
            while t.ends_with('%') {
                t.pop();
                percent += 1;
            }
            let (ip, fp) = t.split_once(dec).unwrap_or((&t, ""));
            if fp.contains(group) {
                return Err(ErrorCode::Value);
            }
            let plain = format!("{}{}{fp}", ip.replace(group, ""), if t.contains(dec) { "." } else { "" });
            match text_number(&plain) {
                Some(n) if percent == 0 => Ok(n),
                Some(n) => num(to_number(&n)? / 100f64.powi(percent)),
                None => num(to_number(&Value::text(whole))?),
            }
        }
        "ROMAN" => {
            let n = to_number(&v[0])?.trunc();
            // 0 classic to 4 simplified; TRUE and FALSE stand for the two ends
            let form = match v.get(1) {
                None => 0.0,
                Some(Value::Bool(b)) => f64::from(!b) * 4.0,
                Some(x) => to_number(x)?.trunc(),
            };
            if !(0.0..=3999.0).contains(&n) || !(0.0..=4.0).contains(&form) {
                return Err(ErrorCode::Value);
            }
            Ok(Value::text(roman(n as i32, form as usize)))
        }
        _ => {
            let t = text(&v[0])?.trim().to_ascii_uppercase();
            let (neg, t) = t.strip_prefix('-').map_or((false, t.as_str()), |r| (true, r));
            let val = |c: char| ROMAN.iter().find(|(_, s)| s.len() == 1 && s.starts_with(c)).map(|(k, _)| i64::from(*k));
            let digits: Vec<i64> = t.chars().map(val).collect::<Option<_>>().ok_or(ErrorCode::Value)?;
            let sum: i64 = digits.iter().enumerate().map(|(i, d)| if digits.get(i + 1).is_some_and(|n| n > d) { -d } else { *d }).sum();
            Ok(Value::int(if neg { -sum } else { sum }))
        }
    }
}

/// Roman numerals; a higher form lets a smaller sign stand before a much larger one (499 = ID).
fn roman(mut n: i32, form: usize) -> String {
    const SIGNS: [(char, i32); 7] = [('M', 1000), ('D', 500), ('C', 100), ('L', 50), ('X', 10), ('V', 5), ('I', 1)];
    let mut out = String::new();
    for i in (0..SIGNS.len()).step_by(2) {
        let mut at = i;
        let digit = n / SIGNS[at].1;
        if digit % 5 == 4 {
            let big = if digit == 4 { at - 1 } else { at - 2 };
            for _ in 0..form {
                if at + 1 >= SIGNS.len() || SIGNS[big].1 - SIGNS[at + 1].1 > n {
                    break;
                }
                at += 1;
            }
            out.push(SIGNS[at].0);
            out.push(SIGNS[big].0);
            n += SIGNS[at].1 - SIGNS[big].1;
        } else {
            if digit > 4 {
                out.push(SIGNS[at - 1].0);
            }
            out.extend((0..digit % 5).map(|_| SIGNS[at].0));
            n %= SIGNS[at].1;
        }
    }
    out
}

const ROMAN: [(u16, &str); 13] =
    [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")];

// ---- number bases ------------------------------------------------------------------------------

fn digits_in(mut n: u64, radix: u64) -> String {
    let mut out = Vec::new();
    loop {
        out.push(char::from_digit((n % radix) as u32, radix as u32).unwrap_or('0').to_ascii_uppercase());
        n /= radix;
        if n == 0 {
            break;
        }
    }
    out.iter().rev().collect()
}

/// The digits given to a conversion; a date stands for its serial number.
fn code_text(v: &Value) -> Result<String, ErrorCode> {
    match v {
        Value::Date(d) => Ok(d.serial().to_string()),
        v => text(v),
    }
}

fn base(name: &str, v: &[Value]) -> R {
    let radix = at(v, 1)?.trunc();
    need((2.0..=36.0).contains(&radix))?;
    if name == "BASE" {
        let n = at(v, 0)?.floor();
        let width = opt(v, 2, 0.0)?.floor();
        need((0.0..9_007_199_254_740_992.0).contains(&n) && (0.0..=255.0).contains(&width))?;
        return Ok(Value::text(format!("{:0>w$}", digits_in(n as u64, radix as u64), w = width as usize)));
    }
    let mut r = 0.0;
    for c in code_text(&v[0])?.chars() {
        r = r * radix + f64::from(c.to_digit(radix as u32).ok_or(ErrorCode::Num)?);
    }
    num(r)
}

/// `DEC2BIN` and the other conversions: ten digits, negative numbers in two's complement.
fn convert_base(name: &str, v: &[Value]) -> R {
    let (from, to) = name.split_once('2').ok_or(ErrorCode::Name)?;
    let radix = |s: &str| match s {
        "BIN" => 2u64,
        "OCT" => 8,
        "HEX" => 16,
        _ => 10,
    };
    let (rf, rt) = (radix(from), radix(to));
    let n: i64 = if rf == 10 {
        let x = at(v, 0)?.trunc();
        need(x.abs() <= 549_755_813_888.0)?;
        x as i64
    } else {
        let t = code_text(&v[0])?;
        need(t.len() <= 10)?;
        let raw = if t.is_empty() { 0 } else { i64::from_str_radix(&t, rf as u32).ok().filter(|n| *n >= 0).ok_or(ErrorCode::Num)? };
        let modulus = (rf as i64).pow(10);
        if raw >= modulus / 2 {
            raw - modulus
        } else {
            raw
        }
    };
    if rt == 10 {
        return Ok(Value::int(n));
    }
    let modulus = (rt as i64).pow(10);
    need(n >= -modulus / 2 && n < modulus / 2)?;
    if n < 0 {
        if let Some(w) = v.get(1) {
            need((1.0..=10.0).contains(&to_number(w)?.trunc()))?;
        }
        return Ok(Value::text(digits_in((n + modulus) as u64, rt)));
    }
    let s = digits_in(n as u64, rt);
    let width = match v.get(1) {
        None => s.len() as f64,
        Some(w) => to_number(w)?.trunc(),
    };
    need(width >= s.len() as f64 && width <= 10.0)?;
    Ok(Value::text(format!("{s:0>w$}", w = width as usize)))
}

// ---- statistics --------------------------------------------------------------------------------

/// Mean and sample variance.
fn mean_var(x: &[f64]) -> Result<(f64, f64), ErrorCode> {
    let n = x.len() as f64;
    if x.len() < 2 {
        return Err(ErrorCode::DivZero);
    }
    let m = x.iter().sum::<f64>() / n;
    Ok((m, x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (n - 1.0)))
}

fn paired(ev: &mut Evaluator, a: &[Expr], name: &str) -> R {
    match name {
        "PEARSON" => return functions::call(ev, "CORREL", a).ok_or(ErrorCode::Name),
        "COVAR" => return functions::call(ev, "COVARIANCE.P", a).ok_or(ErrorCode::Name),
        _ => {}
    }
    let (p, q) = functions::two_series(ev, a)?;
    match name {
        "SUMX2MY2" => num(p.iter().zip(&q).map(|(x, y)| x * x - y * y).sum()),
        "SUMX2PY2" => num(p.iter().zip(&q).map(|(x, y)| x * x + y * y).sum()),
        "SUMXMY2" => num(p.iter().zip(&q).map(|(x, y)| (x - y).powi(2)).sum()),
        _ => {
            // STEYX(known_y, known_x)
            let n = p.len() as f64;
            if n < 3.0 {
                return Err(ErrorCode::DivZero);
            }
            let (my, mx) = (p.iter().sum::<f64>() / n, q.iter().sum::<f64>() / n);
            let sxx = nonzero(q.iter().map(|x| (x - mx).powi(2)).sum())?;
            let sxy: f64 = p.iter().zip(&q).map(|(y, x)| (y - my) * (x - mx)).sum();
            let syy: f64 = p.iter().map(|y| (y - my).powi(2)).sum();
            num(((syy - sxy * sxy / sxx).max(0.0) / (n - 2.0)).sqrt())
        }
    }
}

fn percent_rank(ev: &mut Evaluator, a: &[Expr], exclusive: bool) -> R {
    let mut x = ev.numbers(&a[..1])?;
    let v = ev.number(&a[1])?;
    let sig = ev.int_or(a, 2, 3)?;
    if x.is_empty() {
        return Err(ErrorCode::NA);
    }
    need(sig >= 1)?;
    x.sort_by(f64::total_cmp);
    let n = x.len() as f64;
    if v < x[0] || v > x[x.len() - 1] {
        return Err(ErrorCode::NA);
    }
    let below = x.partition_point(|w| *w < v);
    // position among the sorted values, interpolated between neighbours
    let pos = if x[below] == v { below as f64 } else { below as f64 - 1.0 + (v - x[below - 1]) / (x[below] - x[below - 1]) };
    let p = if exclusive {
        (pos + 1.0) / (n + 1.0)
    } else if n == 1.0 {
        1.0
    } else {
        pos / (n - 1.0)
    };
    let scale = 10f64.powi(sig.min(15) as i32);
    num((p * scale + 1e-9).floor() / scale)
}

fn chi_test(ev: &mut Evaluator, a: &[Expr]) -> R {
    let (o, e) = (ev.array(&a[0])?, ev.array(&a[1])?);
    if o.rows != e.rows || o.cols != e.cols || o.data.len() < 2 {
        return Err(ErrorCode::NA);
    }
    let mut chi = 0.0;
    let number = |v: &Value| matches!(v, Value::Int(..) | Value::Double(..) | Value::Decimal(..) | Value::Date(_) | Value::Error(_));
    // pairs with a blank or a text are left out but still count as a degree of freedom
    for (x, y) in o.data.iter().zip(&e.data).filter(|(x, y)| number(x) && number(y)) {
        let (x, y) = (to_number(x)?, nonzero(to_number(y)?)?);
        chi += (x - y).powi(2) / y;
    }
    let df = if o.rows > 1 && o.cols > 1 { (o.rows - 1) * (o.cols - 1) } else { o.data.len() - 1 };
    num(special::gamma_q(df as f64 / 2.0, chi / 2.0))
}

fn t_test(ev: &mut Evaluator, a: &[Expr]) -> R {
    let (tails, kind) = (ev.int_arg(&a[2])?, ev.int_arg(&a[3])?);
    need((1..=2).contains(&tails) && (1..=3).contains(&kind))?;
    let (t, df) = if kind == 1 {
        let (x, y) = functions::two_series(ev, &a[..2])?;
        let d: Vec<f64> = x.iter().zip(&y).map(|(p, q)| p - q).collect();
        let (m, v) = mean_var(&d)?;
        (m / nonzero(v / d.len() as f64)?.sqrt(), d.len() as f64 - 1.0)
    } else {
        let (x, y) = (ev.numbers(&a[..1])?, ev.numbers(&a[1..2])?);
        let ((mx, vx), (my, vy)) = (mean_var(&x)?, mean_var(&y)?);
        let (nx, ny) = (x.len() as f64, y.len() as f64);
        if kind == 2 {
            let df = nx + ny - 2.0;
            let pooled = ((nx - 1.0) * vx + (ny - 1.0) * vy) / df;
            ((mx - my) / nonzero(pooled * (1.0 / nx + 1.0 / ny))?.sqrt(), df)
        } else {
            let (p, q) = (vx / nx, vy / ny);
            let s = nonzero(p + q)?;
            ((mx - my) / s.sqrt(), s * s / (p * p / (nx - 1.0) + q * q / (ny - 1.0)))
        }
    };
    num(tails as f64 * special::t_cdf(-t.abs(), df))
}

/// Least squares fit of `y` on the columns of `x` (and a constant).
struct Fit {
    /// slopes in column order, then the constant (0 without one)
    coef: Vec<f64>,
    se: Vec<f64>,
    sse: f64,
    ssr: f64,
    df: f64,
}

/// Householder QR least squares; a column that depends on the others gets coefficient 0.
fn least_squares(y: &[f64], x: &[Vec<f64>], constant: bool) -> Fit {
    let n = y.len();
    let (mean_y, means): (f64, Vec<f64>) =
        if constant { (y.iter().sum::<f64>() / n as f64, x.iter().map(|c| c.iter().sum::<f64>() / n as f64).collect()) } else { (0.0, vec![0.0; x.len()]) };
    // centring takes the constant out of the problem
    let mut a: Vec<Vec<f64>> = x.iter().zip(&means).map(|(c, m)| c.iter().map(|v| v - m).collect()).collect();
    let mut b: Vec<f64> = y.iter().map(|v| v - mean_y).collect();
    let norms: Vec<f64> = a.iter().map(|c| c.iter().map(|v| v * v).sum::<f64>().sqrt()).collect();
    let syy: f64 = b.iter().map(|v| v * v).sum();
    let mut used: Vec<usize> = Vec::new();
    let mut diag = Vec::new();
    for j in 0..a.len() {
        let k = used.len();
        if k >= n {
            break;
        }
        let len = a[j][k..].iter().map(|v| v * v).sum::<f64>().sqrt();
        if len <= 1e-10 * norms[j] || len == 0.0 {
            continue;
        }
        let alpha = if a[j][k] > 0.0 { -len } else { len };
        let mut h: Vec<f64> = a[j][k..].to_vec();
        h[0] -= alpha;
        let hh: f64 = h.iter().map(|v| v * v).sum();
        let reflect = |c: &mut [f64]| {
            let s = 2.0 * h.iter().zip(c.iter()).map(|(p, q)| p * q).sum::<f64>() / hh;
            c.iter_mut().zip(&h).for_each(|(q, p)| *q -= s * p);
        };
        for c in a.iter_mut().skip(j) {
            reflect(&mut c[k..]);
        }
        reflect(&mut b[k..]);
        diag.push(a[j][k]);
        used.push(j);
    }
    let k = used.len();
    let sse: f64 = b[k..].iter().map(|v| v * v).sum();
    // R^-1, column by column
    let mut inv = vec![vec![0.0; k]; k];
    for c in 0..k {
        for r in (0..=c).rev() {
            let s: f64 = (r + 1..=c).map(|m| a[used[m]][r] * inv[m][c]).sum();
            inv[r][c] = (f64::from(r == c) - s) / diag[r];
        }
    }
    let df = n as f64 - k as f64 - f64::from(constant);
    let s2 = sse / df;
    let mut coef = vec![0.0; x.len()];
    let mut se = vec![0.0; x.len()];
    for r in 0..k {
        coef[used[r]] = (r..k).map(|c| inv[r][c] * b[c]).sum();
        se[used[r]] = (s2 * (r..k).map(|c| inv[r][c] * inv[r][c]).sum::<f64>()).sqrt();
    }
    // the constant and its variance: s2 (1/n + m' (R'R)^-1 m)
    let c0 = mean_y - coef.iter().zip(&means).map(|(p, q)| p * q).sum::<f64>();
    let lever: f64 = (0..k).map(|c| (0..=c).map(|r| inv[r][c] * means[used[r]]).sum::<f64>().powi(2)).sum();
    coef.push(if constant { c0 } else { 0.0 });
    se.push((s2 * (1.0 / n as f64 + lever)).sqrt());
    Fit { coef, se, sse, ssr: syy - sse, df }
}

type Regression = (Vec<f64>, Vec<Vec<f64>>, bool);

/// known_y and the columns of known_x; also whether the variables run across (y is a row).
fn regression_input(ev: &mut Evaluator, a: &[Expr], log: bool) -> Result<Regression, ErrorCode> {
    let numbers = |m: &Array| m.data.iter().map(filled_number).collect::<Result<Vec<_>, _>>();
    let ym = ev.array(&a[0])?;
    let mut y = numbers(&ym)?;
    if log {
        need(y.iter().all(|v| *v > 0.0))?;
        y.iter_mut().for_each(|v| *v = v.ln());
    }
    let across = ym.rows == 1 && ym.cols > 1;
    let x = match a.get(1) {
        None | Some(Expr::Missing) => vec![(1..=y.len()).map(|i| i as f64).collect()],
        Some(e) => columns(&*ev.array(e)?, y.len(), across, ym.rows == 1 || ym.cols == 1)?,
    };
    Ok((y, x, across))
}

/// A regression takes no blanks.
fn filled_number(v: &Value) -> Num {
    if v.is_empty() {
        Err(ErrorCode::Value)
    } else {
        to_number(v)
    }
}

/// The explanatory variables of a matrix with `n` observations.
fn columns(m: &Array, n: usize, across: bool, vector: bool) -> Result<Vec<Vec<f64>>, ErrorCode> {
    let get = |r: usize, c: usize| filled_number(m.at(r, c));
    if m.data.len() == n {
        return Ok(vec![m.data.iter().map(filled_number).collect::<Result<_, _>>()?]);
    }
    if !vector {
        return Err(ErrorCode::Ref);
    }
    if across {
        if m.cols != n {
            return Err(ErrorCode::Ref);
        }
        return (0..m.rows).map(|r| (0..n).map(|c| get(r, c)).collect()).collect();
    }
    if m.rows != n {
        return Err(ErrorCode::Ref);
    }
    (0..m.cols).map(|c| (0..n).map(|r| get(r, c)).collect()).collect()
}

fn linest(ev: &mut Evaluator, a: &[Expr], log: bool) -> R {
    let (y, x, _) = regression_input(ev, a, log)?;
    let constant = ev.bool_or(a, 2, true)?;
    let stats = ev.bool_or(a, 3, false)?;
    if y.is_empty() || (constant && y.len() < 2) {
        return Err(ErrorCode::Num);
    }
    let fit = least_squares(&y, &x, constant);
    let w = x.len() + 1;
    let k = x.len() as f64;
    // Excel lists the last variable first and the constant last
    let order = |v: &[f64]| -> Vec<f64> { v[..w - 1].iter().rev().chain(&v[w - 1..]).copied().collect() };
    let mut coef = order(&fit.coef);
    if log {
        coef.iter_mut().for_each(|c| *c = c.exp());
    }
    let mut data: Vec<Value> = coef.into_iter().map(Value::num).collect();
    if !stats {
        return Ok(Value::array(Array::new(1, w, data)));
    }
    let na = Value::err(ErrorCode::NA);
    let mut se: Vec<Value> = order(&fit.se).into_iter().map(Value::num).collect();
    if !constant {
        se[w - 1] = na.clone();
    }
    data.extend(se);
    let row = |p: f64, q: f64| -> Vec<Value> {
        let q = if q.is_nan() || q.is_infinite() { Value::err(ErrorCode::Num) } else { Value::num(q) };
        [Value::num(p), q].into_iter().chain(std::iter::repeat_n(na.clone(), w - 2)).collect()
    };
    data.extend(row(fit.ssr / (fit.ssr + fit.sse), (fit.sse / fit.df).sqrt()));
    data.extend(row(fit.ssr / k / (fit.sse / fit.df), fit.df));
    data.extend(row(fit.ssr, fit.sse));
    Ok(Value::array(Array::new(5, w, data)))
}

fn trend(ev: &mut Evaluator, a: &[Expr], log: bool) -> R {
    let (y, x, across) = regression_input(ev, a, log)?;
    let constant = ev.bool_or(a, 3, true)?;
    if y.is_empty() {
        return Err(ErrorCode::Num);
    }
    let fit = least_squares(&y, &x, constant);
    // new_x: the same number of variables; with one variable any shape
    let (points, rows, cols) = match a.get(2) {
        None | Some(Expr::Missing) => {
            let (r, c) = if across { (1, y.len()) } else { (y.len(), 1) };
            (x, r, c)
        }
        Some(e) => {
            let m = ev.array(e)?;
            if x.len() == 1 {
                (vec![m.data.iter().map(filled_number).collect::<Result<_, _>>()?], m.rows, m.cols)
            } else {
                let n = if across { m.cols } else { m.rows };
                if (if across { m.rows } else { m.cols }) != x.len() {
                    return Err(ErrorCode::Ref);
                }
                (columns(&m, n, across, true)?, if across { 1 } else { n }, if across { n } else { 1 })
            }
        }
    };
    let last = fit.coef[fit.coef.len() - 1];
    let data = (0..rows * cols)
        .map(|i| {
            let v = last + points.iter().zip(&fit.coef).map(|(p, c)| p[i] * c).sum::<f64>();
            Value::num(if log { v.exp() } else { v })
        })
        .collect();
    Ok(Value::array(Array::new(rows, cols, data)))
}
