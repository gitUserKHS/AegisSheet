//! The spreadsheet function library (Excel-compatible names and semantics).

use super::eval::{lift_values, to_date, to_number, Evaluator, MAX_RANGE_CELLS, R};
use super::math as special;
use super::math::percentile_sorted;
use super::ops::{self, cmp_text, compare};
use super::parser::Expr;
use crate::date::{days_in_month, IsoDate};
use crate::decimal::Decimal128;
use crate::value::{format_general, Array, CellCoord, ErrorCode, Value};
use std::cmp::Ordering;
use std::sync::Arc;

fn w(r: R) -> Value {
    r.unwrap_or_else(Value::Error)
}

fn arity(args: &[Expr], min: usize, max: usize) -> Result<(), ErrorCode> {
    if args.len() < min || args.len() > max {
        Err(ErrorCode::Value)
    } else {
        Ok(())
    }
}

fn num(v: f64) -> R {
    if v.is_finite() {
        Ok(Value::num(v))
    } else {
        Err(ErrorCode::Num)
    }
}

/// Every function name (for help and autocomplete).
pub const NAMES: &[&str] = &[
    "ABS",
    "ACOS",
    "ACOSH",
    "AGGREGATE",
    "AND",
    "ASIN",
    "ASINH",
    "ATAN",
    "ATAN2",
    "ATANH",
    "AVEDEV",
    "AVERAGE",
    "AVG",
    "AVERAGEA",
    "AVERAGEIF",
    "AVERAGEIFS",
    "BINOM.DIST",
    "CEILING",
    "CEILING.MATH",
    "CHAR",
    "CHISQ.DIST",
    "CHOOSE",
    "CHOOSECOLS",
    "CHOOSEROWS",
    "CODE",
    "COLUMN",
    "COLUMNS",
    "COMBIN",
    "CONCAT",
    "CONCATENATE",
    "CONVERT_FX",
    "CONVERT_UNIT",
    "CORREL",
    "COS",
    "COSH",
    "COUNT",
    "COUNTA",
    "COUNTBLANK",
    "COUNTIF",
    "COUNTIFS",
    "COVARIANCE.P",
    "COVARIANCE.S",
    "DATE",
    "DATEDIF",
    "DATEVALUE",
    "DAY",
    "DAYS",
    "DEGREES",
    "DEVSQ",
    "DROP",
    "EDATE",
    "EOMONTH",
    "ERROR.TYPE",
    "EVEN",
    "EXACT",
    "EXP",
    "EXPON.DIST",
    "FACT",
    "FALSE",
    "FILTER",
    "FIND",
    "FLOOR",
    "FLOOR.MATH",
    "FORECAST",
    "FORECAST.LINEAR",
    "FV",
    "GCD",
    "GEOMEAN",
    "HARMEAN",
    "HLOOKUP",
    "HOUR",
    "HSTACK",
    "IF",
    "IFERROR",
    "IFNA",
    "IFS",
    "INDEX",
    "INT",
    "INTERCEPT",
    "IPMT",
    "IRR",
    "ISBLANK",
    "ISERR",
    "ISERROR",
    "ISEVEN",
    "ISLOGICAL",
    "ISNA",
    "ISNONTEXT",
    "ISNUMBER",
    "ISODD",
    "ISTEXT",
    "KURT",
    "LARGE",
    "LCM",
    "LEFT",
    "LEN",
    "LET",
    "LN",
    "LOG",
    "LOG10",
    "LOWER",
    "MATCH",
    "MAX",
    "MAXA",
    "MAXIFS",
    "MEDIAN",
    "MID",
    "MIN",
    "MINA",
    "MINIFS",
    "MINUTE",
    "MOD",
    "MODE",
    "MODE.SNGL",
    "MONTH",
    "MROUND",
    "N",
    "NA",
    "NETWORKDAYS",
    "NORM.DIST",
    "NORM.INV",
    "NORM.S.DIST",
    "NORM.S.INV",
    "NORMDIST",
    "NORMINV",
    "NORMSDIST",
    "NORMSINV",
    "NOT",
    "NOW",
    "NPER",
    "NPV",
    "ODD",
    "OR",
    "PERCENTILE",
    "PERCENTILE.EXC",
    "PERCENTILE.INC",
    "PERMUT",
    "PI",
    "PMT",
    "POISSON.DIST",
    "POWER",
    "PPMT",
    "PRODUCT",
    "PROPER",
    "PV",
    "QUARTILE",
    "QUARTILE.EXC",
    "QUARTILE.INC",
    "QUOTIENT",
    "RADIANS",
    "RAND",
    "RANDARRAY",
    "RANDBETWEEN",
    "RANK",
    "RANK.EQ",
    "RATE",
    "REPLACE",
    "REPT",
    "RIGHT",
    "ROUND",
    "ROUNDDOWN",
    "ROUNDUP",
    "ROW",
    "ROWS",
    "RSQ",
    "SEARCH",
    "SECOND",
    "SEQUENCE",
    "SIGN",
    "SIN",
    "SINH",
    "SKEW",
    "SLOPE",
    "SMALL",
    "SORT",
    "SORTBY",
    "SQRT",
    "STANDARDIZE",
    "STDEV",
    "STDEV.P",
    "STDEV.S",
    "STDEVP",
    "STRIP_UNIT",
    "SUBSTITUTE",
    "SUBTOTAL",
    "SUM",
    "SUMIF",
    "SUMIFS",
    "SUMPRODUCT",
    "SUMSQ",
    "SWITCH",
    "T",
    "T.DIST",
    "T.DIST.2T",
    "T.INV",
    "T.INV.2T",
    "TAKE",
    "TAN",
    "TANH",
    "TEXT",
    "TEXTAFTER",
    "TEXTBEFORE",
    "TEXTJOIN",
    "TIME",
    "TIMEVALUE",
    "TOCOL",
    "TODAY",
    "TOROW",
    "TRANSPOSE",
    "TRIM",
    "TRUE",
    "TRUNC",
    "TYPE",
    "UNICHAR",
    "UNICODE",
    "UNIQUE",
    "UNIT",
    "UPPER",
    "VALUE",
    "VAR",
    "VAR.P",
    "VAR.S",
    "VARP",
    "VLOOKUP",
    "VSTACK",
    "WEEKDAY",
    "WORKDAY",
    "XIRR",
    "XLOOKUP",
    "XNPV",
    "XOR",
    "YEAR",
];

/// Fewest arguments of the functions whose bodies read their arguments by position; fewer give
/// `#VALUE!` (Excel refuses such a formula).
fn min_args(name: &str) -> usize {
    match name {
        "REPLACE" => 4,
        "BINOM.DIST" | "DATE" | "DATEDIF" | "MID" | "NORM.DIST" | "NORM.INV" | "NORMDIST" | "NORMINV" | "STANDARDIZE" | "SUBSTITUTE" | "TIME" => 3,
        "ATAN2" | "CHISQ.DIST" | "COMBIN" | "CONVERT_UNIT" | "DAYS" | "EDATE" | "EOMONTH" | "EXACT" | "EXPON.DIST" | "FIND" | "MOD" | "MROUND" | "PERMUT"
        | "POISSON.DIST" | "POWER" | "QUOTIENT" | "REPT" | "SEARCH" | "T.DIST" | "T.DIST.2T" | "T.INV" | "T.INV.2T" | "TEXT" | "TEXTAFTER" | "TEXTBEFORE" => 2,
        "ABS" | "ACOS" | "ACOSH" | "ASIN" | "ASINH" | "ATAN" | "ATANH" | "CEILING" | "CEILING.MATH" | "CHAR" | "CODE" | "COS" | "COSH" | "DATEVALUE"
        | "DAY" | "DEGREES" | "EVEN" | "EXP" | "FACT" | "FLOOR" | "FLOOR.MATH" | "HOUR" | "INT" | "ISEVEN" | "ISODD" | "LEFT" | "LEN" | "LN" | "LOG"
        | "LOG10" | "LOWER" | "MINUTE" | "MONTH" | "N" | "NORM.S.DIST" | "NORM.S.INV" | "NORMSDIST" | "NORMSINV" | "ODD" | "PROPER" | "RADIANS" | "RIGHT"
        | "ROUND" | "ROUNDDOWN" | "ROUNDUP" | "SECOND" | "SIGN" | "SIN" | "SINH" | "SQRT" | "STRIP_UNIT" | "T" | "TAN" | "TANH" | "TIMEVALUE" | "TRIM"
        | "TRUNC" | "UNICHAR" | "UNICODE" | "UNIT" | "UPPER" | "VALUE" | "WEEKDAY" | "XIRR" | "YEAR" => 1,
        _ => 0,
    }
}

pub fn call(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    if a.len() < min_args(name) {
        return Some(Value::err(ErrorCode::Value));
    }
    Some(match name {
        // ---- logical ----
        "IF" => w(f_if(ev, a)),
        "IFS" => w(f_ifs(ev, a)),
        "IFERROR" | "IFNA" => w(f_iferror(ev, a, name == "IFNA")),
        "AND" | "OR" | "XOR" => w(f_logic(ev, a, name)),
        "NOT" => {
            if a.len() != 1 {
                return Some(Value::err(ErrorCode::Value));
            }
            ev.lift(a, &|v| Ok(Value::Bool(!v[0].truthy()?)))
        }
        "TRUE" => Value::Bool(true),
        "FALSE" => Value::Bool(false),
        "SWITCH" => w(f_switch(ev, a)),
        "CHOOSE" => w(f_choose(ev, a)),
        "LET" => w(f_let(ev, a)),
        // ---- information ----
        "ISBLANK" => is_fn(ev, a, |v| v.is_empty()),
        "ISNUMBER" => is_fn(ev, a, |v| v.is_numeric() || matches!(v, Value::Date(_))),
        "ISTEXT" => is_fn(ev, a, |v| v.is_text()),
        "ISNONTEXT" => is_fn(ev, a, |v| !v.is_text()),
        "ISLOGICAL" => is_fn(ev, a, |v| matches!(v, Value::Bool(_))),
        "ISERROR" => is_fn(ev, a, |v| v.is_error()),
        "ISERR" => is_fn(ev, a, |v| v.is_error() && v.error() != Some(ErrorCode::NA)),
        "ISNA" => is_fn(ev, a, |v| v.error() == Some(ErrorCode::NA)),
        "ISEVEN" | "ISODD" => {
            let odd = name == "ISODD";
            ev.lift(a, &move |v| Ok(Value::Bool(((to_number(&v[0])?.trunc() as i64) % 2 != 0) == odd)))
        }
        "NA" => Value::err(ErrorCode::NA),
        "ERROR.TYPE" => match a.first().map(|e| ev.scalar(e)) {
            Some(Value::Error(e)) => Value::int(e.type_number()),
            _ => Value::err(ErrorCode::NA),
        },
        "TYPE" => {
            let v = a.first().map(|e| ev.eval(e)).unwrap_or_default();
            Value::int(match v {
                Value::Int(..) | Value::Double(..) | Value::Decimal(..) | Value::Date(_) | Value::Empty => 1,
                Value::Text(_) => 2,
                Value::Bool(_) => 4,
                Value::Error(_) => 16,
                Value::Array(_) => 64,
            })
        }
        "N" => ev.lift(a, &|v| {
            Ok(match &v[0] {
                x if x.is_numeric() => x.clone(),
                Value::Date(d) => Value::num(d.to_excel_serial()),
                Value::Bool(b) => Value::int(i64::from(*b)),
                Value::Error(e) => return Err(*e),
                _ => Value::int(0),
            })
        }),
        "T" => ev.lift(a, &|v| Ok(if let Value::Text(_) = v[0] { v[0].clone() } else { Value::text("") })),
        "ROW" | "COLUMN" => w(f_row_col(ev, a, name == "ROW")),
        "ROWS" | "COLUMNS" => w(ev_array1(ev, a).map(|arr| Value::int(if name == "ROWS" { arr.rows } else { arr.cols } as i64))),
        // ---- aggregates ----
        "SUM" => w(sum(ev, a)),
        "AVERAGE" | "AVG" => w(average(ev, a)),
        "CONVERT_FX" => w(f_convert_fx(ev, a)),
        "AVERAGEA" => w(stat_list(ev, a, true, |x| Ok(x.iter().sum::<f64>() / x.len().max(1) as f64))),
        "MIN" | "MAX" => w(minmax(ev, a, name == "MAX")),
        "MINA" | "MAXA" => w(stat_list(
            ev,
            a,
            true,
            if name == "MAXA" {
                |x: &[f64]| Ok(x.iter().copied().fold(f64::NEG_INFINITY, f64::max).max(if x.is_empty() { 0.0 } else { f64::NEG_INFINITY }))
            } else {
                |x: &[f64]| Ok(if x.is_empty() { 0.0 } else { x.iter().copied().fold(f64::INFINITY, f64::min) })
            },
        )),
        "COUNT" => w(count(ev, a)),
        "COUNTA" => w(counta(ev, a)),
        "COUNTBLANK" => {
            w(ev_array1(ev, a).map(|arr| Value::int(arr.data.iter().filter(|v| v.is_empty() || matches!(v, Value::Text(s) if s.is_empty())).count() as i64)))
        }
        "PRODUCT" => w(product(ev, a)),
        "SUMSQ" => w(stat(ev, a, |x| Ok(x.iter().map(|v| v * v).sum()))),
        "MEDIAN" => w(stat(ev, a, |x| sorted_pct(x, 0.5))),
        "MODE" | "MODE.SNGL" => w(stat(ev, a, mode)),
        "STDEV" | "STDEV.S" => w(stat(ev, a, |x| var(x, true).map(f64::sqrt))),
        "STDEVP" | "STDEV.P" => w(stat(ev, a, |x| var(x, false).map(f64::sqrt))),
        "VAR" | "VAR.S" => w(stat(ev, a, |x| var(x, true))),
        "VARP" | "VAR.P" => w(stat(ev, a, |x| var(x, false))),
        "DEVSQ" => w(stat(ev, a, |x| {
            let m = mean(x)?;
            Ok(x.iter().map(|v| (v - m).powi(2)).sum())
        })),
        "AVEDEV" => w(stat(ev, a, |x| {
            let m = mean(x)?;
            Ok(x.iter().map(|v| (v - m).abs()).sum::<f64>() / x.len() as f64)
        })),
        "GEOMEAN" => w(stat(ev, a, |x| {
            if x.is_empty() || x.iter().any(|v| *v <= 0.0) {
                return Err(ErrorCode::Num);
            }
            Ok((x.iter().map(|v| v.ln()).sum::<f64>() / x.len() as f64).exp())
        })),
        "HARMEAN" => w(stat(ev, a, |x| {
            if x.is_empty() || x.iter().any(|v| *v <= 0.0) {
                return Err(ErrorCode::Num);
            }
            Ok(x.len() as f64 / x.iter().map(|v| 1.0 / v).sum::<f64>())
        })),
        "SKEW" => w(stat(ev, a, |x| {
            let n = x.len() as f64;
            if n < 3.0 {
                return Err(ErrorCode::DivZero);
            }
            let m = mean(x)?;
            let s = var(x, true)?.sqrt();
            Ok(n / ((n - 1.0) * (n - 2.0)) * x.iter().map(|v| ((v - m) / s).powi(3)).sum::<f64>())
        })),
        "KURT" => w(stat(ev, a, |x| {
            let n = x.len() as f64;
            if n < 4.0 {
                return Err(ErrorCode::DivZero);
            }
            let m = mean(x)?;
            let s = var(x, true)?.sqrt();
            let s4: f64 = x.iter().map(|v| ((v - m) / s).powi(4)).sum();
            Ok(n * (n + 1.0) / ((n - 1.0) * (n - 2.0) * (n - 3.0)) * s4 - 3.0 * (n - 1.0).powi(2) / ((n - 2.0) * (n - 3.0)))
        })),
        "LARGE" | "SMALL" => w(large_small(ev, a, name == "LARGE")),
        "PERCENTILE" | "PERCENTILE.INC" | "PERCENTILE.EXC" | "QUARTILE" | "QUARTILE.INC" | "QUARTILE.EXC" => w(percentile(ev, a, name)),
        "RANK" | "RANK.EQ" => w(rank(ev, a)),
        "SUMPRODUCT" => w(sumproduct(ev, a)),
        "SUBTOTAL" | "AGGREGATE" => w(subtotal(ev, a, name == "AGGREGATE")),
        "CORREL" | "RSQ" | "COVARIANCE.S" | "COVARIANCE.P" | "SLOPE" | "INTERCEPT" => w(paired(ev, a, name)),
        "FORECAST" | "FORECAST.LINEAR" => w(forecast(ev, a)),
        "STANDARDIZE" => ev.lift(a, &|v| {
            let (x, m, s) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
            if s <= 0.0 {
                return Err(ErrorCode::Num);
            }
            num((x - m) / s)
        }),
        // ---- conditional aggregates ----
        "SUMIF" | "AVERAGEIF" => w(sumif(ev, a, name == "AVERAGEIF")),
        "COUNTIF" => w(countifs(ev, a)),
        "COUNTIFS" => w(countifs(ev, a)),
        "SUMIFS" | "AVERAGEIFS" | "MAXIFS" | "MINIFS" => w(ifs_agg(ev, a, name)),
        // ---- distributions ----
        "NORM.DIST" | "NORMDIST" => ev.lift(a, &|v| {
            let (x, m, s) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
            if s <= 0.0 {
                return Err(ErrorCode::Num);
            }
            let cum = v.get(3).map_or(Ok(true), |c| c.truthy())?;
            let z = (x - m) / s;
            num(if cum { special::norm_cdf(z) } else { special::norm_pdf(z) / s })
        }),
        "NORM.S.DIST" | "NORMSDIST" => ev.lift(a, &|v| {
            let z = to_number(&v[0])?;
            let cum = v.get(1).map_or(Ok(true), |c| c.truthy())?;
            num(if cum { special::norm_cdf(z) } else { special::norm_pdf(z) })
        }),
        "NORM.INV" | "NORMINV" => ev.lift(a, &|v| {
            let (p, m, s) = (to_number(&v[0])?, to_number(&v[1])?, to_number(&v[2])?);
            if !(p > 0.0 && p < 1.0) || s <= 0.0 {
                return Err(ErrorCode::Num);
            }
            num(m + s * special::norm_inv(p))
        }),
        "NORM.S.INV" | "NORMSINV" => ev.lift(a, &|v| {
            let p = to_number(&v[0])?;
            if !(p > 0.0 && p < 1.0) {
                return Err(ErrorCode::Num);
            }
            num(special::norm_inv(p))
        }),
        "T.DIST" => ev.lift(a, &|v| {
            let (t, df) = (to_number(&v[0])?, to_number(&v[1])?);
            let cum = v.get(2).map_or(Ok(true), |c| c.truthy())?;
            if df < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(if cum { special::t_cdf(t, df) } else { special::t_pdf(t, df) })
        }),
        "T.DIST.2T" => ev.lift(a, &|v| {
            let (t, df) = (to_number(&v[0])?, to_number(&v[1])?);
            if t < 0.0 || df < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(2.0 * (1.0 - special::t_cdf(t, df)))
        }),
        "T.INV" => ev.lift(a, &|v| {
            let (p, df) = (to_number(&v[0])?, to_number(&v[1])?);
            if !(p > 0.0 && p < 1.0) || df < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(special::t_inv(p, df))
        }),
        "T.INV.2T" => ev.lift(a, &|v| {
            let (p, df) = (to_number(&v[0])?, to_number(&v[1])?);
            if !(p > 0.0 && p <= 1.0) || df < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(special::t_inv(1.0 - p / 2.0, df))
        }),
        "CHISQ.DIST" => ev.lift(a, &|v| {
            let (x, k) = (to_number(&v[0])?, to_number(&v[1])?);
            let cum = v.get(2).map_or(Ok(true), |c| c.truthy())?;
            if x < 0.0 || k < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(if cum { special::chi2_cdf(x, k) } else { special::ln_gamma(k / 2.0).neg_exp_pdf(x, k) })
        }),
        "BINOM.DIST" => ev.lift(a, &|v| {
            let (k, n, p) = (to_number(&v[0])?.trunc(), to_number(&v[1])?.trunc(), to_number(&v[2])?);
            let cum = v.get(3).map_or(Ok(false), |c| c.truthy())?;
            if k < 0.0 || k > n || !(0.0..=1.0).contains(&p) {
                return Err(ErrorCode::Num);
            }
            let pmf = |i: f64| (ln_comb(n, i) + i * p.ln() + (n - i) * (1.0 - p).ln()).exp();
            num(if cum { (0..=k as i64).map(|i| pmf(i as f64)).sum::<f64>().min(1.0) } else { pmf(k) })
        }),
        "POISSON.DIST" => ev.lift(a, &|v| {
            let (k, l) = (to_number(&v[0])?.trunc(), to_number(&v[1])?);
            let cum = v.get(2).map_or(Ok(false), |c| c.truthy())?;
            if k < 0.0 || l < 0.0 {
                return Err(ErrorCode::Num);
            }
            num(if cum { special::gamma_q(k + 1.0, l) } else { (k * l.ln() - l - special::ln_gamma(k + 1.0)).exp() })
        }),
        "EXPON.DIST" => ev.lift(a, &|v| {
            let (x, l) = (to_number(&v[0])?, to_number(&v[1])?);
            let cum = v.get(2).map_or(Ok(true), |c| c.truthy())?;
            if x < 0.0 || l <= 0.0 {
                return Err(ErrorCode::Num);
            }
            num(if cum { 1.0 - (-l * x).exp() } else { l * (-l * x).exp() })
        }),
        // ---- math ----
        "ABS" => ev.lift(a, &|v| unary_num(&v[0], |x| x.abs(), true)),
        "SIGN" => ev.lift(a, &|v| Ok(Value::int(to_number(&v[0])?.partial_cmp(&0.0).map_or(0, |o| o as i64)))),
        "SQRT" => ev.lift(a, &|v| {
            if v[0].unit().is_some_and(|u| !u.is_dimensionless()) {
                return Ok(ops::pow(&v[0], &Value::num(0.5)));
            }
            let x = to_number(&v[0])?;
            if x < 0.0 {
                return Err(ErrorCode::Num);
            }
            num(x.sqrt())
        }),
        "EXP" => ev.lift(a, &|v| num(to_number(&v[0])?.exp())),
        "LN" => ev.lift(a, &|v| positive(&v[0]).and_then(|x| num(x.ln()))),
        "LOG10" => ev.lift(a, &|v| positive(&v[0]).and_then(|x| num(x.log10()))),
        "LOG" => ev.lift(a, &|v| {
            let x = positive(&v[0])?;
            let b = v.get(1).map_or(Ok(10.0), to_number)?;
            if b <= 0.0 || b == 1.0 {
                return Err(ErrorCode::Num);
            }
            num(x.ln() / b.ln())
        }),
        "POWER" => ev.lift(a, &|v| Ok(ops::pow(&v[0], &v[1]))),
        "PI" => Value::num(std::f64::consts::PI),
        "SIN" | "COS" | "TAN" | "ASIN" | "ACOS" | "ATAN" | "SINH" | "COSH" | "TANH" | "ASINH" | "ACOSH" | "ATANH" | "DEGREES" | "RADIANS" => {
            let f: fn(f64) -> f64 = match name {
                "SIN" => f64::sin,
                "COS" => f64::cos,
                "TAN" => f64::tan,
                "ASIN" => f64::asin,
                "ACOS" => f64::acos,
                "ATAN" => f64::atan,
                "SINH" => f64::sinh,
                "COSH" => f64::cosh,
                "TANH" => f64::tanh,
                "ASINH" => f64::asinh,
                "ACOSH" => f64::acosh,
                "ATANH" => f64::atanh,
                "DEGREES" => f64::to_degrees,
                _ => f64::to_radians,
            };
            ev.lift(a, &move |v| num(f(to_number(&v[0])?)))
        }
        "ATAN2" => ev.lift(a, &|v| {
            let (x, y) = (to_number(&v[0])?, to_number(&v[1])?);
            if x == 0.0 && y == 0.0 {
                return Err(ErrorCode::DivZero);
            }
            num(y.atan2(x))
        }),
        "ROUND" | "ROUNDUP" | "ROUNDDOWN" => {
            let mode = name.to_string();
            ev.lift(a, &move |v| round_fn(&v[0], v.get(1).map_or(Ok(0.0), to_number)? as i32, &mode))
        }
        "MROUND" => ev.lift(a, &|v| {
            let (x, m) = (to_number(&v[0])?, to_number(&v[1])?);
            if m == 0.0 {
                return Ok(Value::int(0));
            }
            if x * m < 0.0 {
                return Err(ErrorCode::Num);
            }
            num((x / m).round() * m)
        }),
        "INT" => ev.lift(a, &|v| {
            if let Value::Decimal(d, u) = &v[0] {
                let t = d.trunc_dp(0);
                let f = if d.is_negative() && t != *d { t.checked_sub(&Decimal128::ONE).ok_or(ErrorCode::Num)? } else { t };
                return Ok(Value::Decimal(f, u.clone()));
            }
            unary_num(&v[0], f64::floor, true)
        }),
        "TRUNC" => ev.lift(a, &|v| {
            let digits = v.get(1).map_or(Ok(0.0), to_number)? as i32;
            if let Value::Decimal(d, u) = &v[0] {
                return Ok(Value::Decimal(d.trunc_dp(digits), u.clone()));
            }
            let x = to_number(&v[0])?;
            let p = 10f64.powi(digits);
            num((x * p).trunc() / p)
        }),
        "MOD" => ev.lift(a, &|v| {
            let (x, d) = (to_number(&v[0])?, to_number(&v[1])?);
            if d == 0.0 {
                return Err(ErrorCode::DivZero);
            }
            if let (Some(dx), Some(dd)) = (exact_dec(&v[0]), exact_dec(&v[1])) {
                // exact: x - d*floor(x/d)
                let q = (x / d).floor();
                if let Some(r) = Decimal128::from_f64(q).and_then(|q| dd.checked_mul(&q)).and_then(|p| dx.checked_sub(&p)) {
                    return Ok(if matches!((&v[0], &v[1]), (Value::Int(..), Value::Int(..))) {
                        Value::int(r.to_i64_exact().unwrap_or(0))
                    } else {
                        Value::dec(r)
                    });
                }
            }
            num(x - d * (x / d).floor())
        }),
        "QUOTIENT" => ev.lift(a, &|v| {
            let (x, d) = (to_number(&v[0])?, to_number(&v[1])?);
            if d == 0.0 {
                return Err(ErrorCode::DivZero);
            }
            Ok(Value::int((x / d).trunc() as i64))
        }),
        "CEILING" | "CEILING.MATH" | "FLOOR" | "FLOOR.MATH" => {
            let up = name.starts_with("CEILING");
            ev.lift(a, &move |v| {
                let x = to_number(&v[0])?;
                let s = v.get(1).map_or(Ok(1.0), to_number)?.abs();
                if s == 0.0 {
                    return Ok(Value::int(0));
                }
                let q = x / s;
                num(if up { q.ceil() } else { q.floor() } * s)
            })
        }
        "EVEN" | "ODD" => {
            let even = name == "EVEN";
            ev.lift(a, &move |v| {
                let x = to_number(&v[0])?;
                let s = if x < 0.0 { -1.0 } else { 1.0 };
                let mut n = x.abs().ceil();
                if even && n % 2.0 != 0.0 {
                    n += 1.0;
                }
                if !even && n % 2.0 == 0.0 {
                    n += 1.0;
                }
                num(s * n)
            })
        }
        "FACT" => ev.lift(a, &|v| {
            let n = to_number(&v[0])?.trunc();
            if !(0.0..=170.0).contains(&n) {
                return Err(ErrorCode::Num);
            }
            num((1..=n as u64).map(|k| k as f64).product())
        }),
        "COMBIN" | "PERMUT" => {
            let comb = name == "COMBIN";
            ev.lift(a, &move |v| {
                let (n, k) = (to_number(&v[0])?.trunc(), to_number(&v[1])?.trunc());
                if n < 0.0 || k < 0.0 || k > n {
                    return Err(ErrorCode::Num);
                }
                let r = if comb { ln_comb(n, k).exp() } else { (special::ln_gamma(n + 1.0) - special::ln_gamma(n - k + 1.0)).exp() };
                num(r.round())
            })
        }
        "GCD" | "LCM" => w(gcd_lcm(ev, a, name == "GCD")),
        "RAND" => Value::num(rand01()),
        "RANDBETWEEN" => w((|| {
            let lo = ev.number(a.first().ok_or(ErrorCode::Value)?)?.ceil();
            let hi = ev.number(a.get(1).ok_or(ErrorCode::Value)?)?.floor();
            if hi < lo {
                return Err(ErrorCode::Num);
            }
            Ok(Value::int((lo + (rand01() * (hi - lo + 1.0)).floor()) as i64))
        })()),
        // ---- units ----
        "UNIT" => ev.lift(a, &|v| Ok(Value::text(v[0].unit().map(|u| u.to_string()).unwrap_or_default()))),
        "STRIP_UNIT" => ev.lift(a, &|v| Ok(if v[0].is_numeric() { v[0].clone().with_unit(None) } else { v[0].clone() })),
        "CONVERT_UNIT" => ev.lift(a, &|v| convert_unit(&v[0], &v[1].text_value())),
        // ---- text ----
        "LEN" => ev.lift(a, &|v| text1(&v[0]).map(|s| Value::int(s.chars().count() as i64))),
        "LEFT" | "RIGHT" => {
            let left = name == "LEFT";
            ev.lift(a, &move |v| {
                let s = text1(&v[0])?;
                let n = v.get(1).map_or(Ok(1.0), to_number)?;
                if n < 0.0 {
                    return Err(ErrorCode::Value);
                }
                let chars: Vec<char> = s.chars().collect();
                let n = (n as usize).min(chars.len());
                Ok(Value::text(if left { chars[..n].iter().collect::<String>() } else { chars[chars.len() - n..].iter().collect() }))
            })
        }
        "MID" => ev.lift(a, &|v| {
            let s: Vec<char> = text1(&v[0])?.chars().collect();
            let (start, n) = (to_number(&v[1])?, to_number(&v[2])?);
            if start < 1.0 || n < 0.0 {
                return Err(ErrorCode::Value);
            }
            let st = (start as usize - 1).min(s.len());
            let en = (st + n as usize).min(s.len());
            Ok(Value::text(s[st..en].iter().collect::<String>()))
        }),
        "UPPER" => ev.lift(a, &|v| text1(&v[0]).map(|s| Value::text(s.to_uppercase()))),
        "LOWER" => ev.lift(a, &|v| text1(&v[0]).map(|s| Value::text(s.to_lowercase()))),
        "PROPER" => ev.lift(a, &|v| {
            let s = text1(&v[0])?;
            let mut out = String::with_capacity(s.len());
            let mut prev_letter = false;
            for c in s.chars() {
                if c.is_alphabetic() {
                    if prev_letter {
                        out.extend(c.to_lowercase());
                    } else {
                        out.extend(c.to_uppercase());
                    }
                    prev_letter = true;
                } else {
                    out.push(c);
                    prev_letter = false;
                }
            }
            Ok(Value::text(out))
        }),
        "TRIM" => ev.lift(a, &|v| text1(&v[0]).map(|s| Value::text(s.split(' ').filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")))),
        "CONCAT" | "CONCATENATE" => w(concat_all(ev, a)),
        "TEXTJOIN" => w(textjoin(ev, a)),
        "SUBSTITUTE" => ev.lift(a, &|v| {
            let (s, old, new) = (text1(&v[0])?, text1(&v[1])?, text1(&v[2])?);
            if old.is_empty() {
                return Ok(Value::text(s));
            }
            match v.get(3) {
                None => Ok(Value::text(s.replace(&old, &new))),
                Some(n) => {
                    let n = to_number(n)? as usize;
                    if n == 0 {
                        return Err(ErrorCode::Value);
                    }
                    match s.match_indices(&old).nth(n - 1) {
                        Some((i, _)) => Ok(Value::text(format!("{}{}{}", &s[..i], new, &s[i + old.len()..]))),
                        None => Ok(Value::text(s)),
                    }
                }
            }
        }),
        "REPLACE" => ev.lift(a, &|v| {
            let s: Vec<char> = text1(&v[0])?.chars().collect();
            let (start, n) = (to_number(&v[1])?, to_number(&v[2])?);
            if start < 1.0 || n < 0.0 {
                return Err(ErrorCode::Value);
            }
            let st = (start as usize - 1).min(s.len());
            let en = (st + n as usize).min(s.len());
            Ok(Value::text(format!("{}{}{}", s[..st].iter().collect::<String>(), text1(&v[3])?, s[en..].iter().collect::<String>())))
        }),
        "FIND" | "SEARCH" => {
            let ci = name == "SEARCH";
            ev.lift(a, &move |v| {
                let (needle, hay) = (text1(&v[0])?, text1(&v[1])?);
                let start = v.get(2).map_or(Ok(1.0), to_number)? as usize;
                let hc: Vec<char> = hay.chars().collect();
                if start < 1 || start > hc.len() + 1 {
                    return Err(ErrorCode::Value);
                }
                let tail: String = hc[start - 1..].iter().collect();
                let pos = if ci {
                    if needle.contains(['*', '?']) {
                        (0..=tail.chars().count()).find(|&i| wildcard_prefix(&tail.chars().skip(i).collect::<String>(), &needle))
                    } else {
                        let (t, n) = (tail.to_lowercase(), needle.to_lowercase());
                        t.find(&n).map(|b| t[..b].chars().count())
                    }
                } else {
                    tail.find(&needle).map(|b| tail[..b].chars().count())
                };
                pos.map(|p| Value::int((p + start) as i64)).ok_or(ErrorCode::Value)
            })
        }
        "REPT" => ev.lift(a, &|v| {
            let n = to_number(&v[1])?;
            if n < 0.0 || n > 32_767.0 {
                return Err(ErrorCode::Value);
            }
            Ok(Value::text(text1(&v[0])?.repeat(n as usize)))
        }),
        "EXACT" => ev.lift(a, &|v| Ok(Value::Bool(text1(&v[0])? == text1(&v[1])?))),
        "VALUE" => ev.lift(a, &|v| {
            let p = ops::coerce_numeric_text(&v[0]);
            match p {
                Value::Date(d) => Ok(Value::num(d.to_excel_serial())),
                p if p.is_numeric() => Ok(p),
                Value::Text(s) => IsoDate::parse(&s).map(|d| Value::num(d.to_excel_serial())).ok_or(ErrorCode::Value),
                Value::Empty => Ok(Value::int(0)),
                Value::Error(e) => Err(e),
                _ => Err(ErrorCode::Value),
            }
        }),
        "TEXT" => ev.lift(a, &|v| {
            if let Value::Error(e) = v[0] {
                return Err(e);
            }
            Ok(Value::text(format_pattern(&v[0], &text1(&v[1])?)))
        }),
        "TEXTBEFORE" | "TEXTAFTER" => {
            let before = name == "TEXTBEFORE";
            ev.lift(a, &move |v| {
                let (s, d) = (text1(&v[0])?, text1(&v[1])?);
                let inst = v.get(2).map_or(Ok(1.0), to_number)? as i64;
                let idx: Vec<usize> = s.match_indices(&d).map(|(i, _)| i).collect();
                let k = if inst > 0 {
                    idx.get(inst as usize - 1)
                } else if inst < 0 {
                    idx.len().checked_sub((-inst) as usize).and_then(|j| idx.get(j))
                } else {
                    None
                };
                let Some(&i) = k else { return Err(ErrorCode::NA) };
                Ok(Value::text(if before { s[..i].to_string() } else { s[i + d.len()..].to_string() }))
            })
        }
        "CHAR" | "UNICHAR" => ev.lift(a, &|v| {
            let n = to_number(&v[0])? as u32;
            char::from_u32(n).filter(|_| n > 0).map(|c| Value::text(c.to_string())).ok_or(ErrorCode::Value)
        }),
        "CODE" | "UNICODE" => ev.lift(a, &|v| text1(&v[0])?.chars().next().map(|c| Value::int(c as i64)).ok_or(ErrorCode::Value)),
        // ---- lookup ----
        "VLOOKUP" | "HLOOKUP" => w(vhlookup(ev, a, name == "VLOOKUP")),
        "MATCH" => w(f_match(ev, a)),
        "INDEX" => w(f_index(ev, a)),
        "XLOOKUP" => w(xlookup(ev, a)),
        // ---- dynamic arrays ----
        "SEQUENCE" => w(sequence(ev, a)),
        "TRANSPOSE" => w(ev_array1(ev, a).map(|m| {
            let mut d = Vec::with_capacity(m.data.len());
            for c in 0..m.cols {
                for r in 0..m.rows {
                    d.push(m.at(r, c).clone());
                }
            }
            Value::array(Array::new(m.cols, m.rows, d))
        })),
        "SORT" => w(sort(ev, a)),
        "SORTBY" => w(sortby(ev, a)),
        "FILTER" => w(filter(ev, a)),
        "UNIQUE" => w(unique(ev, a)),
        "HSTACK" | "VSTACK" => w(stack(ev, a, name == "VSTACK")),
        "TAKE" | "DROP" => w(take_drop(ev, a, name == "TAKE")),
        "CHOOSECOLS" | "CHOOSEROWS" => w(choose_rc(ev, a, name == "CHOOSEROWS")),
        "TOCOL" | "TOROW" => w(ev_array1(ev, a).map(|m| {
            let d: Vec<Value> = m.data.iter().filter(|v| !v.is_empty()).cloned().collect();
            let n = d.len();
            if name == "TOCOL" {
                Value::array(Array::new(n, 1, d))
            } else {
                Value::array(Array::new(1, n, d))
            }
        })),
        "RANDARRAY" => w(randarray(ev, a)),
        // ---- dates ----
        "TODAY" => Value::Date(ev.host.now().date_only()),
        "NOW" => Value::Date(ev.host.now()),
        "DATE" => ev.lift(a, &|v| {
            let (y, m, d) = (to_number(&v[0])? as i64, to_number(&v[1])? as i64, to_number(&v[2])? as i64);
            let y = if (0..1900).contains(&y) { y + 1900 } else { y };
            IsoDate::from_ymd(y, m, d).map(Value::Date).ok_or(ErrorCode::Num)
        }),
        "YEAR" => ev.lift(a, &|v| to_date(&v[0]).map(|d| Value::int(d.year as i64))),
        "MONTH" => ev.lift(a, &|v| to_date(&v[0]).map(|d| Value::int(d.month as i64))),
        "DAY" => ev.lift(a, &|v| to_date(&v[0]).map(|d| Value::int(d.day as i64))),
        "HOUR" | "MINUTE" | "SECOND" => {
            let which = name.to_string();
            ev.lift(a, &move |v| {
                let secs = match &v[0] {
                    Value::Date(d) => d.secs.max(0) as i64,
                    Value::Text(s) => parse_time(s).ok_or(ErrorCode::Value)?,
                    other => ((to_number(other)?.fract().abs()) * 86_400.0).round() as i64,
                };
                Ok(Value::int(match which.as_str() {
                    "HOUR" => secs / 3600,
                    "MINUTE" => secs / 60 % 60,
                    _ => secs % 60,
                }))
            })
        }
        "TIME" => ev.lift(a, &|v| {
            let s = to_number(&v[0])? * 3600.0 + to_number(&v[1])? * 60.0 + to_number(&v[2])?;
            if s < 0.0 {
                return Err(ErrorCode::Num);
            }
            num((s % 86_400.0) / 86_400.0)
        }),
        "TIMEVALUE" => ev.lift(a, &|v| {
            let s = text1(&v[0])?;
            let secs = parse_time(&s).or_else(|| IsoDate::parse(&s).map(|d| d.secs.max(0) as i64)).ok_or(ErrorCode::Value)?;
            num(secs as f64 / 86_400.0)
        }),
        "DATEVALUE" => ev.lift(a, &|v| IsoDate::parse(&text1(&v[0])?).map(|d| Value::Date(d.date_only())).ok_or(ErrorCode::Value)),
        "WEEKDAY" => ev.lift(a, &|v| {
            let d = to_date(&v[0])?;
            let t = v.get(1).map_or(Ok(1.0), to_number)? as i64;
            let iso = d.iso_weekday() as i64; // 1=Mon..7=Sun
            Ok(Value::int(match t {
                1 | 17 => iso % 7 + 1,
                2 | 11 => iso,
                3 => iso - 1,
                12..=16 => (iso - (t - 10) + 7) % 7 + 1,
                _ => return Err(ErrorCode::Num),
            }))
        }),
        "EDATE" | "EOMONTH" => {
            let eom = name == "EOMONTH";
            ev.lift(a, &move |v| {
                let d = to_date(&v[0])?;
                let m = to_number(&v[1])?.trunc() as i64;
                let total = d.year as i64 * 12 + (d.month as i64 - 1) + m;
                let (y, mo) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u8);
                if !(1..=9999).contains(&y) {
                    return Err(ErrorCode::Num);
                }
                let dim = days_in_month(y, mo);
                Ok(Value::Date(IsoDate::ymd(y as i32, mo, if eom { dim } else { d.day.min(dim) })))
            })
        }
        "DAYS" => ev.lift(a, &|v| Ok(Value::int(to_date(&v[0])?.to_days() - to_date(&v[1])?.to_days()))),
        "DATEDIF" => ev.lift(a, &|v| datedif(to_date(&v[0])?, to_date(&v[1])?, &text1(&v[2])?)),
        "NETWORKDAYS" => w(networkdays(ev, a)),
        "WORKDAY" => w(workday(ev, a)),
        // ---- finance ----
        "PMT" | "PV" | "FV" | "NPER" => {
            let which = name.to_string();
            ev.lift(a, &move |v| {
                let g = |i: usize, d: f64| v.get(i).map_or(Ok(d), |x| if x.is_empty() { Ok(d) } else { to_number(x) });
                let (r, x1, x2, x3, ty) = (g(0, 0.0)?, g(1, 0.0)?, g(2, 0.0)?, g(3, 0.0)?, g(4, 0.0)?);
                let ty = if ty != 0.0 { 1.0 } else { 0.0 };
                num(match which.as_str() {
                    "PMT" => pmt(r, x1, x2, x3, ty),
                    "PV" => pv(r, x1, x2, x3, ty),
                    "FV" => fv(r, x1, x2, x3, ty),
                    _ => nper(r, x1, x2, x3, ty)?,
                })
            })
        }
        "IPMT" | "PPMT" => {
            let ipmt_only = name == "IPMT";
            ev.lift(a, &move |v| {
                let g = |i: usize| v.get(i).map_or(Ok(0.0), to_number);
                let (r, per, n, pvv, fvv, ty) = (g(0)?, g(1)?, g(2)?, g(3)?, g(4)?, if g(5)? != 0.0 { 1.0 } else { 0.0 });
                if per < 1.0 || per > n {
                    return Err(ErrorCode::Num);
                }
                let p = pmt(r, n, pvv, fvv, ty);
                let mut ip = fv(r, per - 1.0, p, pvv, ty) * r;
                if ty == 1.0 {
                    ip = if per == 1.0 { 0.0 } else { ip / (1.0 + r) };
                }
                num(if ipmt_only { ip } else { p - ip })
            })
        }
        "RATE" => w(rate(ev, a)),
        "NPV" => w((|| {
            let r = ev.number(a.first().ok_or(ErrorCode::Value)?)?;
            let vals = ev.numbers(&a[1..])?;
            num(vals.iter().enumerate().map(|(i, v)| v / (1.0 + r).powi(i as i32 + 1)).sum())
        })()),
        "IRR" => w((|| {
            let vals = ev.numbers(&a[..1.min(a.len())])?;
            let guess = ev.number_or(a, 1, 0.1)?;
            irr(&vals, guess)
        })()),
        "XNPV" | "XIRR" => w(xnpv_xirr(ev, a, name == "XIRR")),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------

trait NegExpPdf {
    fn neg_exp_pdf(self, x: f64, k: f64) -> f64;
}
impl NegExpPdf for f64 {
    /// chi-square density given ln Γ(k/2)
    fn neg_exp_pdf(self, x: f64, k: f64) -> f64 {
        if x == 0.0 {
            return if k == 2.0 { 0.5 } else { 0.0 };
        }
        ((k / 2.0 - 1.0) * x.ln() - x / 2.0 - (k / 2.0) * 2f64.ln() - self).exp()
    }
}

fn ln_comb(n: f64, k: f64) -> f64 {
    special::ln_gamma(n + 1.0) - special::ln_gamma(k + 1.0) - special::ln_gamma(n - k + 1.0)
}

fn rand01() -> f64 {
    use std::cell::Cell;
    thread_local! {
        static STATE: Cell<u64> = Cell::new({
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
            t ^ 0x9E37_79B9_7F4A_7C15
        });
    }
    STATE.with(|s| {
        let mut x = s.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.set(x);
        (x >> 11) as f64 / (1u64 << 53) as f64
    })
}

fn text1(v: &Value) -> Result<String, ErrorCode> {
    match v {
        Value::Error(e) => Err(*e),
        v => Ok(v.text_value()),
    }
}

fn positive(v: &Value) -> Result<f64, ErrorCode> {
    let x = to_number(v)?;
    if x <= 0.0 {
        Err(ErrorCode::Num)
    } else {
        Ok(x)
    }
}

fn exact_dec(v: &Value) -> Option<Decimal128> {
    match v {
        Value::Int(..) | Value::Decimal(..) => v.as_decimal(),
        _ => None,
    }
}

fn unary_num(v: &Value, f: fn(f64) -> f64, keep_unit: bool) -> R {
    if let Value::Error(e) = v {
        return Err(*e);
    }
    match v {
        Value::Int(x, u) if f(*x as f64) == (f(*x as f64) as i64) as f64 => Ok(Value::Int(f(*x as f64) as i64, if keep_unit { u.clone() } else { None })),
        Value::Decimal(d, u) if f(-1.0) == 1.0 => Ok(Value::Decimal(d.abs(), if keep_unit { u.clone() } else { None })),
        _ => {
            let x = to_number(v)?;
            let r = f(x);
            if !r.is_finite() {
                return Err(ErrorCode::Num);
            }
            Ok(Value::Double(r, if keep_unit { v.unit_ref() } else { None }))
        }
    }
}

fn round_fn(v: &Value, digits: i32, mode: &str) -> R {
    if let Value::Error(e) = v {
        return Err(*e);
    }
    if let Some(d) = exact_dec(v) {
        let r = match mode {
            "ROUND" => d.round_dp(digits),
            "ROUNDDOWN" => Some(d.trunc_dp(digits)),
            _ => {
                let t = d.trunc_dp(digits);
                if t == d {
                    Some(t)
                } else {
                    let step = Decimal128::parse(&format!("1e{}", -digits)).or_else(|| Decimal128::from_f64(10f64.powi(-digits)));
                    step.and_then(|s| if d.is_negative() { t.checked_sub(&s) } else { t.checked_add(&s) })
                }
            }
        };
        let r = r.ok_or(ErrorCode::Num)?;
        return Ok(match v {
            Value::Int(_, u) => Value::Int(r.to_i64_exact().ok_or(ErrorCode::Num)?, u.clone()),
            _ => Value::Decimal(r, v.unit_ref()),
        });
    }
    let x = to_number(v)?;
    let p = 10f64.powi(digits);
    let scaled = x * p;
    // Correct binary representation drift (2.675 -> 2.68 like Excel)
    let scaled = if (scaled - scaled.round()).abs() < 1e-9 * scaled.abs().max(1.0) { scaled.round() } else { scaled };
    let r = match mode {
        "ROUND" => {
            let t = scaled.trunc();
            if (scaled - t).abs() >= 0.5 - 1e-12 {
                t + scaled.signum()
            } else {
                t
            }
        }
        "ROUNDDOWN" => scaled.trunc(),
        _ => {
            if scaled.fract() == 0.0 {
                scaled
            } else {
                scaled.trunc() + scaled.signum()
            }
        }
    } / p;
    Ok(Value::Double(r, v.unit_ref()))
}

fn convert_unit(v: &Value, target: &str) -> R {
    if let Value::Error(e) = v {
        return Err(*e);
    }
    let to = crate::unit::Unit::parse(target).ok_or(ErrorCode::Unit)?;
    let from = v.unit().cloned().unwrap_or_else(crate::unit::Unit::none);
    if !from.compatible_for_add(&to) {
        return Err(ErrorCode::Unit);
    }
    let x = to_number(v)? * from.factor_to(&to);
    if !x.is_finite() {
        return Err(ErrorCode::Num);
    }
    let unit = if to.is_empty() { None } else { Some(Arc::new(to)) };
    Ok(Value::Double(x, unit))
}

fn ev_array1(ev: &mut Evaluator, a: &[Expr]) -> Result<Arc<Array>, ErrorCode> {
    ev.array(a.first().ok_or(ErrorCode::Value)?)
}

fn is_fn(ev: &mut Evaluator, a: &[Expr], f: fn(&Value) -> bool) -> Value {
    if a.len() != 1 {
        return Value::err(ErrorCode::Value);
    }
    let v = ev.eval(&a[0]);
    super::ops::lift1(&v, &|x| Value::Bool(f(x)))
}

fn f_if(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 1, 3)?;
    let c = ev.eval(&a[0]);
    if let Value::Array(arr) = &c {
        // element-wise IF with both branches evaluated once
        let t = a.get(1).map_or(Value::Bool(true), |e| ev.eval(e));
        let f = a.get(2).map_or(Value::Bool(false), |e| ev.eval(e));
        let cond = Value::Array(arr.clone());
        return Ok(lift_values(&[cond, t, f], &|v| Ok(if v[0].truthy()? { v[1].clone() } else { v[2].clone() })));
    }
    let branch = c.truthy()?;
    Ok(if branch {
        match a.get(1) {
            None => Value::Bool(true),
            Some(Expr::Missing) => Value::int(0),
            Some(e) => ev.eval(e),
        }
    } else {
        match a.get(2) {
            None => Value::Bool(false),
            Some(Expr::Missing) => Value::int(0),
            Some(e) => ev.eval(e),
        }
    })
}

fn f_ifs(ev: &mut Evaluator, a: &[Expr]) -> R {
    if a.len() < 2 || !a.len().is_multiple_of(2) {
        return Err(ErrorCode::Value);
    }
    for pair in a.chunks(2) {
        if ev.boolean(&pair[0])? {
            return Ok(ev.eval(&pair[1]));
        }
    }
    Err(ErrorCode::NA)
}

fn f_iferror(ev: &mut Evaluator, a: &[Expr], na_only: bool) -> R {
    arity(a, 2, 2)?;
    let v = ev.eval(&a[0]);
    let hit = |x: &Value| x.error().is_some_and(|e| !na_only || e == ErrorCode::NA);
    if let Value::Array(arr) = &v {
        let alt = ev.eval(&a[1]).scalar();
        return Ok(Value::array(Array::new(arr.rows, arr.cols, arr.data.iter().map(|x| if hit(x) { alt.clone() } else { x.clone() }).collect())));
    }
    Ok(if hit(&v) { ev.eval(&a[1]) } else { v })
}

fn f_logic(ev: &mut Evaluator, a: &[Expr], name: &str) -> R {
    if a.is_empty() {
        return Err(ErrorCode::Value);
    }
    let mut vals = Vec::new();
    for e in a {
        match ev.eval(e) {
            Value::Array(arr) => {
                for v in arr.data.iter() {
                    match v {
                        Value::Error(x) => return Err(*x),
                        Value::Bool(b) => vals.push(*b),
                        v if v.is_numeric() => vals.push(v.as_f64() != Some(0.0)),
                        _ => {}
                    }
                }
            }
            v => vals.push(v.truthy()?),
        }
    }
    if vals.is_empty() {
        return Err(ErrorCode::Value);
    }
    Ok(Value::Bool(match name {
        "AND" => vals.iter().all(|b| *b),
        "OR" => vals.iter().any(|b| *b),
        _ => vals.iter().filter(|b| **b).count() % 2 == 1,
    }))
}

fn f_switch(ev: &mut Evaluator, a: &[Expr]) -> R {
    if a.len() < 3 {
        return Err(ErrorCode::Value);
    }
    let x = ev.scalar(&a[0]);
    if let Value::Error(e) = x {
        return Err(e);
    }
    let pairs = &a[1..];
    let mut i = 0;
    while i + 1 < pairs.len() {
        let c = ev.scalar(&pairs[i]);
        if compare(&x, &c) == Ok(Ordering::Equal) && std::mem::discriminant(&x) == std::mem::discriminant(&c)
            || (x.is_numeric() && c.is_numeric() && compare(&x, &c) == Ok(Ordering::Equal))
        {
            return Ok(ev.eval(&pairs[i + 1]));
        }
        i += 2;
    }
    if pairs.len() % 2 == 1 {
        return Ok(ev.eval(&pairs[pairs.len() - 1]));
    }
    Err(ErrorCode::NA)
}

fn f_choose(ev: &mut Evaluator, a: &[Expr]) -> R {
    if a.len() < 2 {
        return Err(ErrorCode::Value);
    }
    let k = ev.number(&a[0])? as usize;
    if k < 1 || k >= a.len() {
        return Err(ErrorCode::Value);
    }
    Ok(ev.eval(&a[k]))
}

/// `CONVERT_FX(amount, "USD", "KRW", [date])` with the workbook's exchange-rate table.
fn f_convert_fx(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 3, 4)?;
    let mut amount = match ev.scalar(&a[0]) {
        Value::Empty => Value::int(0),
        t @ Value::Text(_) => match ops::coerce_numeric_text(&t) {
            v if v.is_numeric() => v,
            _ => return Err(ErrorCode::Value),
        },
        Value::Error(e) => return Err(e),
        v => v,
    };
    if !amount.is_numeric() {
        return Err(ErrorCode::Value);
    }
    let code = |v: Value| -> Result<[u8; 3], ErrorCode> {
        match v {
            Value::Text(s) => crate::unit::parse_currency(s.trim()).ok_or(ErrorCode::Value),
            Value::Error(e) => Err(e),
            _ => Err(ErrorCode::Value),
        }
    };
    let from = code(ev.scalar(&a[1]))?;
    let to = code(ev.scalar(&a[2]))?;
    if let Some(u) = amount.unit() {
        if !(u.is_pure_currency() && u.currency == Some(from)) {
            return Err(ErrorCode::Unit);
        }
    }
    let on = match a.get(3).map(|e| ev.scalar(e)) {
        None | Some(Value::Empty) => None,
        Some(v) => Some(to_date(&v)?),
    };
    amount = amount.with_unit(Some(Arc::new(crate::unit::Unit::currency_unit(from))));
    if from == to {
        return Ok(amount);
    }
    let fx = ev.host.fx().ok_or(ErrorCode::NA)?;
    convert_currency(&amount, from, to, fx, on).ok_or(ErrorCode::NA)
}

/// Converts a numeric value between currencies; exact amounts stay exact, doubles stay doubles.
pub fn convert_currency(amount: &Value, from: [u8; 3], to: [u8; 3], fx: &crate::fx::FxTable, on: Option<IsoDate>) -> Option<Value> {
    let unit = Some(Arc::new(crate::unit::Unit::currency_unit(to)));
    match amount {
        Value::Double(x, _) => {
            if let Some(c) = Decimal128::from_f64(*x).and_then(|d| fx.convert(d, from, to, on).ok()) {
                return Some(Value::Double(c.amount.to_f64(), unit));
            }
            let per = fx.convert(Decimal128::from_i64(1_000_000_000), from, to, on).ok()?;
            Some(Value::Double(x * (per.amount.to_f64() / 1e9), unit))
        }
        v => {
            let c = fx.convert(v.as_decimal()?, from, to, on).ok()?;
            Some(Value::Decimal(c.amount, unit))
        }
    }
}

fn f_let(ev: &mut Evaluator, a: &[Expr]) -> R {
    if a.len() < 3 || a.len().is_multiple_of(2) {
        return Err(ErrorCode::Value);
    }
    let mut pushed = 0;
    for pair in a[..a.len() - 1].chunks(2) {
        let Expr::Name(n) = &pair[0] else {
            ev.pop_locals(pushed);
            return Err(ErrorCode::Value);
        };
        if matches!(&pair[1], Expr::Call(f, _) if f == "LAMBDA") {
            ev.push_lambda(n, &pair[1]);
        } else {
            let v = ev.eval(&pair[1]);
            ev.push_local(n, v);
        }
        pushed += 1;
    }
    let r = ev.eval(&a[a.len() - 1]);
    ev.pop_locals(pushed);
    Ok(r)
}

fn f_row_col(ev: &mut Evaluator, a: &[Expr], row: bool) -> R {
    match a.first() {
        None | Some(Expr::Missing) => {
            let c = ev.cell.ok_or(ErrorCode::Value)?;
            Ok(Value::int(if row { c.row as i64 + 1 } else { c.col as i64 + 1 }))
        }
        Some(Expr::Ref(r)) => {
            let rect = ev.rect(r)?;
            if row {
                let n = rect.rows();
                if n == 1 {
                    return Ok(Value::int(rect.r0 as i64 + 1));
                }
                Ok(Value::array(Array::column((0..n).map(|i| Value::int((rect.r0 + i) as i64 + 1)).collect())))
            } else {
                let n = rect.cols();
                if n == 1 {
                    return Ok(Value::int(rect.c0 as i64 + 1));
                }
                Ok(Value::array(Array::new(1, n as usize, (0..n).map(|i| Value::int((rect.c0 + i) as i64 + 1)).collect())))
            }
        }
        Some(Expr::Spill(r)) => {
            let rect = ev.spill_rect(r)?;
            Ok(Value::int(if row { rect.r0 as i64 + 1 } else { rect.c0 as i64 + 1 }))
        }
        _ => Err(ErrorCode::Value),
    }
}

// ---- aggregates ------------------------------------------------------------------------------

fn sum(ev: &mut Evaluator, a: &[Expr]) -> R {
    let vals = ev.aggregate_values(a, false)?;
    sum_values(&vals)
}

fn sum_values(vals: &[Value]) -> R {
    // start from the first value so a column of "kg" sums to kg (a unitless 0 would not add)
    let Some((first, rest)) = vals.split_first() else { return Ok(Value::int(0)) };
    let mut acc = ops::add_sub(&Value::int(0), first, false);
    if acc.is_error() && first.is_numeric() {
        acc = first.clone();
    }
    for v in rest {
        acc = ops::add_sub(&acc, v, false);
        if let Value::Error(e) = acc {
            return Err(e);
        }
    }
    Ok(acc)
}

fn average(ev: &mut Evaluator, a: &[Expr]) -> R {
    let vals = ev.aggregate_values(a, false)?;
    if vals.is_empty() {
        return Err(ErrorCode::DivZero);
    }
    let s = sum_values(&vals)?;
    match ops::mul_div(&s, &Value::int(vals.len() as i64), true) {
        Value::Error(e) => Err(e),
        v => Ok(v),
    }
}

fn minmax(ev: &mut Evaluator, a: &[Expr], max: bool) -> R {
    let vals = ev.aggregate_values(a, false)?;
    let mut best: Option<Value> = None;
    for v in vals {
        best = Some(match best {
            None => v,
            Some(b) => {
                let o = compare(&v, &b)?;
                if (max && o == Ordering::Greater) || (!max && o == Ordering::Less) {
                    v
                } else {
                    b
                }
            }
        });
    }
    Ok(best.unwrap_or(Value::int(0)))
}

fn count(ev: &mut Evaluator, a: &[Expr]) -> R {
    let mut n = 0;
    for e in a {
        match ev.eval(e) {
            Value::Array(arr) => n += arr.data.iter().filter(|v| v.is_numeric() || matches!(v, Value::Date(_))).count(),
            v if v.is_numeric() || matches!(v, Value::Date(_)) => n += 1,
            ref t @ Value::Text(_) if !matches!(e, Expr::Ref(_)) && ops::coerce_numeric_text(t).is_numeric() => n += 1,
            Value::Bool(_) if !matches!(e, Expr::Ref(_)) => n += 1,
            _ => {}
        }
    }
    Ok(Value::int(n as i64))
}

fn counta(ev: &mut Evaluator, a: &[Expr]) -> R {
    let mut n = 0;
    for e in a {
        if matches!(e, Expr::Missing) {
            continue;
        }
        match ev.eval(e) {
            Value::Array(arr) => n += arr.data.iter().filter(|v| !v.is_empty()).count(),
            Value::Empty if matches!(e, Expr::Ref(_)) => {}
            _ => n += 1,
        }
    }
    Ok(Value::int(n as i64))
}

fn product(ev: &mut Evaluator, a: &[Expr]) -> R {
    let vals = ev.aggregate_values(a, false)?;
    if vals.is_empty() {
        return Ok(Value::int(0));
    }
    let mut acc = Value::int(1);
    for v in &vals {
        acc = ops::mul_div(&acc, v, false);
        if let Value::Error(e) = acc {
            return Err(e);
        }
    }
    Ok(acc)
}

fn stat(ev: &mut Evaluator, a: &[Expr], f: fn(&[f64]) -> Result<f64, ErrorCode>) -> R {
    let x = ev.numbers(a)?;
    num(f(&x)?)
}

/// Like `stat` but text counts as 0 and booleans as 0/1 inside ranges (the *A functions).
fn stat_list(ev: &mut Evaluator, a: &[Expr], _include_text: bool, f: fn(&[f64]) -> Result<f64, ErrorCode>) -> R {
    let mut x = Vec::new();
    for e in a {
        match ev.eval(e) {
            Value::Array(arr) => {
                for v in arr.data.iter() {
                    match v {
                        Value::Error(err) => return Err(*err),
                        Value::Bool(b) => x.push(f64::from(u8::from(*b))),
                        Value::Text(_) => x.push(0.0),
                        Value::Empty => {}
                        v => x.push(to_number(v)?),
                    }
                }
            }
            v => x.push(to_number(&v)?),
        }
    }
    if x.is_empty() {
        return Ok(Value::int(0));
    }
    num(f(&x)?)
}

fn mean(x: &[f64]) -> Result<f64, ErrorCode> {
    if x.is_empty() {
        return Err(ErrorCode::DivZero);
    }
    Ok(x.iter().sum::<f64>() / x.len() as f64)
}

fn var(x: &[f64], sample: bool) -> Result<f64, ErrorCode> {
    let n = x.len() as f64;
    if n < if sample { 2.0 } else { 1.0 } {
        return Err(ErrorCode::DivZero);
    }
    let m = mean(x)?;
    Ok(x.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / if sample { n - 1.0 } else { n })
}

fn sorted_pct(x: &[f64], p: f64) -> Result<f64, ErrorCode> {
    if x.is_empty() {
        return Err(ErrorCode::Num);
    }
    let mut s = x.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    Ok(percentile_sorted(&s, p))
}

fn mode(x: &[f64]) -> Result<f64, ErrorCode> {
    // the first value with the highest repeat count (Excel MODE.SNGL)
    let mut best = None;
    let mut best_n = 1;
    for v in x {
        let n = x.iter().filter(|w| *w == v).count();
        if n > best_n {
            best = Some(*v);
            best_n = n;
        }
    }
    best.ok_or(ErrorCode::NA)
}

fn large_small(ev: &mut Evaluator, a: &[Expr], large: bool) -> R {
    arity(a, 2, 2)?;
    let mut x = ev.numbers(&a[..1])?;
    x.sort_by(|p, q| p.partial_cmp(q).unwrap_or(Ordering::Equal));
    let ks = ev.eval(&a[1]);
    let n = x.len();
    Ok(super::ops::lift1(&ks, &|kv| {
        let k = match to_number(kv) {
            Ok(k) => k as usize,
            Err(e) => return Value::Error(e),
        };
        if k < 1 || k > n {
            return Value::err(ErrorCode::Num);
        }
        Value::num(if large { x[n - k] } else { x[k - 1] })
    }))
}

fn percentile(ev: &mut Evaluator, a: &[Expr], name: &str) -> R {
    arity(a, 2, 2)?;
    let mut x = ev.numbers(&a[..1])?;
    if x.is_empty() {
        return Err(ErrorCode::Num);
    }
    x.sort_by(|p, q| p.partial_cmp(q).unwrap_or(Ordering::Equal));
    let mut p = ev.number(&a[1])?;
    if name.starts_with("QUARTILE") {
        let q = p.trunc();
        if !(0.0..=4.0).contains(&q) {
            return Err(ErrorCode::Num);
        }
        p = q / 4.0;
    }
    if name.ends_with(".EXC") {
        let n = x.len() as f64;
        let h = p * (n + 1.0);
        if h < 1.0 || h > n {
            return Err(ErrorCode::Num);
        }
        let lo = h.floor() as usize;
        let frac = h - h.floor();
        let v = if lo >= x.len() { x[x.len() - 1] } else { x[lo - 1] + frac * (x[lo.min(x.len() - 1)] - x[lo - 1]) };
        return num(v);
    }
    if !(0.0..=1.0).contains(&p) {
        return Err(ErrorCode::Num);
    }
    num(percentile_sorted(&x, p))
}

fn rank(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let v = ev.number(&a[0])?;
    let x = ev.numbers(&a[1..2])?;
    let asc = ev.bool_or(a, 2, false)?;
    if !x.contains(&v) {
        return Err(ErrorCode::NA);
    }
    Ok(Value::int(1 + x.iter().filter(|w| if asc { **w < v } else { **w > v }).count() as i64))
}

fn sumproduct(ev: &mut Evaluator, a: &[Expr]) -> R {
    if a.is_empty() {
        return Err(ErrorCode::Value);
    }
    let arrays: Vec<Arc<Array>> = a.iter().map(|e| ev.array(e)).collect::<Result<_, _>>()?;
    let (r, c) = (arrays[0].rows, arrays[0].cols);
    if arrays.iter().any(|x| x.rows != r || x.cols != c) {
        return Err(ErrorCode::Value);
    }
    let mut total = Value::int(0);
    for i in 0..r * c {
        let mut p = Value::int(1);
        for arr in &arrays {
            let v = &arr.data[i];
            let v = match v {
                Value::Error(e) => return Err(*e),
                Value::Bool(b) if a.len() == 1 => Value::int(i64::from(*b)),
                v if v.is_numeric() => v.clone(),
                _ => Value::int(0),
            };
            p = ops::mul_div(&p, &v, false);
        }
        total = ops::add_sub(&total, &p, false);
        if let Value::Error(e) = total {
            return Err(e);
        }
    }
    Ok(total)
}

fn subtotal(ev: &mut Evaluator, a: &[Expr], aggregate: bool) -> R {
    arity(a, if aggregate { 3 } else { 2 }, usize::MAX)?;
    let code = ev.int_arg(&a[0])?;
    let (code, skip_hidden, skip_errors, skip_nested, args) = if aggregate {
        let option = ev.int_arg(&a[1])?;
        if !(1..=19).contains(&code) || !(0..=7).contains(&option) {
            return Err(ErrorCode::Value);
        }
        (code, option & 1 != 0, option & 2 != 0, option < 4, &a[2..])
    } else {
        if !(1..=11).contains(&code) && !(101..=111).contains(&code) {
            return Err(ErrorCode::Value);
        }
        (code % 100, code > 100, false, true, &a[1..])
    };
    let name = match code {
        1 => "AVERAGE",
        2 => "COUNT",
        3 => "COUNTA",
        4 => "MAX",
        5 => "MIN",
        6 => "PRODUCT",
        7 => "STDEV.S",
        8 => "STDEV.P",
        9 => "SUM",
        10 => "VAR.S",
        11 => "VAR.P",
        12 => "MEDIAN",
        13 => "MODE.SNGL",
        14 => "LARGE",
        15 => "SMALL",
        16 => "PERCENTILE.INC",
        17 => "QUARTILE.INC",
        18 => "PERCENTILE.EXC",
        19 => "QUARTILE.EXC",
        _ => return Err(ErrorCode::Value),
    };
    let (inputs, parameter) = if aggregate && code >= 14 {
        arity(args, 2, 2)?;
        args.split_at(1)
    } else {
        (args, &[][..])
    };
    let mut filtered = Vec::with_capacity(args.len());
    for input in inputs {
        let rect = match input {
            Expr::Ref(r) => Some(ev.rect(r)?),
            Expr::Struct(s) => Some(ev.rect(&ev.struct_ref(s)?)?),
            Expr::Spill(r) => Some(ev.spill_rect(r)?),
            _ => None,
        };
        let include = |v: &Value| !skip_errors || !matches!(v, Value::Error(_));
        if let Some(rect) = rect {
            if rect.rows() * u64::from(rect.cols()) > MAX_RANGE_CELLS {
                return Err(ErrorCode::Num);
            }
            let mut values = Vec::new();
            for row in rect.r0..=rect.r1 {
                if ev.host.row_hidden(&rect.sheet, row, skip_hidden) {
                    continue;
                }
                for col in rect.c0..=rect.c1 {
                    let at = CellCoord::new(row, col);
                    if skip_nested && ev.host.is_aggregate_cell(&rect.sheet, at) {
                        continue;
                    }
                    let value = ev.host.cell(&rect.sheet, at);
                    if include(&value) {
                        values.push(value);
                    }
                }
            }
            filtered.push(Expr::Lit(Value::array(Array::column(values))));
        } else if skip_errors && !matches!(input, Expr::Missing) {
            match ev.eval(input) {
                Value::Array(arr) => filtered.push(Expr::Lit(Value::array(Array::column(arr.data.iter().filter(|v| include(v)).cloned().collect())))),
                value if include(&value) => filtered.push(Expr::Lit(value)),
                _ => {}
            }
        } else {
            filtered.push(input.clone());
        }
    }
    if filtered.is_empty() {
        filtered.push(Expr::Lit(Value::array(Array::column(Vec::new()))));
    }
    filtered.extend_from_slice(parameter);
    call(ev, name, &filtered).ok_or(ErrorCode::Value).and_then(|v| if let Value::Error(e) = v { Err(e) } else { Ok(v) })
}

fn two_series(ev: &mut Evaluator, a: &[Expr]) -> Result<(Vec<f64>, Vec<f64>), ErrorCode> {
    arity(a, 2, 2)?;
    let (x, y) = (ev.array(&a[0])?, ev.array(&a[1])?);
    if x.data.len() != y.data.len() {
        return Err(ErrorCode::NA);
    }
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for (p, q) in x.data.iter().zip(y.data.iter()) {
        if let Value::Error(e) = p {
            return Err(*e);
        }
        if let Value::Error(e) = q {
            return Err(*e);
        }
        if let (Some(u), Some(v)) = (p.as_f64(), q.as_f64()) {
            xs.push(u);
            ys.push(v);
        }
    }
    Ok((xs, ys))
}

fn paired(ev: &mut Evaluator, a: &[Expr], name: &str) -> R {
    let (p, q) = two_series(ev, a)?;
    // CORREL(x, y); SLOPE/INTERCEPT/RSQ(known_y, known_x)
    let (x, y) = if matches!(name, "SLOPE" | "INTERCEPT" | "RSQ") { (q, p) } else { (p, q) };
    let n = x.len() as f64;
    if n < 2.0 {
        return Err(ErrorCode::DivZero);
    }
    let (mx, my) = (mean(&x)?, mean(&y)?);
    let sxy: f64 = x.iter().zip(&y).map(|(a, b)| (a - mx) * (b - my)).sum();
    let sxx: f64 = x.iter().map(|a| (a - mx).powi(2)).sum();
    let syy: f64 = y.iter().map(|b| (b - my).powi(2)).sum();
    num(match name {
        "COVARIANCE.S" => sxy / (n - 1.0),
        "COVARIANCE.P" => sxy / n,
        "SLOPE" => {
            if sxx == 0.0 {
                return Err(ErrorCode::DivZero);
            }
            sxy / sxx
        }
        "INTERCEPT" => {
            if sxx == 0.0 {
                return Err(ErrorCode::DivZero);
            }
            my - sxy / sxx * mx
        }
        "RSQ" => (sxy * sxy) / (sxx * syy),
        _ => {
            if sxx == 0.0 || syy == 0.0 {
                return Err(ErrorCode::DivZero);
            }
            sxy / (sxx * syy).sqrt()
        }
    })
}

fn forecast(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 3, 3)?;
    let x0 = ev.eval(&a[0]);
    let (ys, xs) = two_series(ev, &a[1..3])?;
    let (mx, my) = (mean(&xs)?, mean(&ys)?);
    let sxx: f64 = xs.iter().map(|v| (v - mx).powi(2)).sum();
    if sxx == 0.0 {
        return Err(ErrorCode::DivZero);
    }
    let b = xs.iter().zip(&ys).map(|(p, q)| (p - mx) * (q - my)).sum::<f64>() / sxx;
    Ok(super::ops::lift1(&x0, &|v| match to_number(v) {
        Ok(x) => Value::num(my + b * (x - mx)),
        Err(e) => Value::Error(e),
    }))
}

// ---- criteria --------------------------------------------------------------------------------

/// COUNTIF-style criterion: `">=10"`, `"<>서울"`, `"*역*"`, `""`, `"a|b"` (OR), or a value.
#[derive(Debug, Clone)]
pub struct Criterion {
    alts: Vec<(Ordering, bool, Value)>, // (ordering wanted, negate/allow-equal flag encoding, operand)
    ops: Vec<&'static str>,
}

impl Criterion {
    pub fn new(v: &Value) -> Criterion {
        let text = match v {
            Value::Text(s) => s.clone(),
            other => {
                return Criterion { alts: vec![(Ordering::Equal, false, other.clone())], ops: vec!["="] };
            }
        };
        let parts: Vec<&str> = if text.contains('|') { text.split('|').collect() } else { vec![text.as_str()] };
        let mut alts = Vec::new();
        let mut opsv = Vec::new();
        for p in parts {
            let (op, rest) = ["<=", ">=", "<>", "<", ">", "="].iter().find_map(|o| p.strip_prefix(o).map(|r| (*o, r))).unwrap_or(("=", p));
            let operand = match crate::value::parse_input(rest) {
                Value::Text(_) | Value::Empty => Value::text(rest),
                other => other,
            };
            alts.push((Ordering::Equal, false, operand));
            opsv.push(op);
        }
        Criterion { alts, ops: opsv }
    }

    pub fn matches(&self, v: &Value) -> bool {
        self.alts.iter().zip(&self.ops).any(|((_, _, operand), op)| criterion_match(op, operand, v))
    }
}

fn wildcard_match(text: &str, pat: &str) -> bool {
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let p: Vec<char> = pat.to_lowercase().chars().collect();
    fn rec(t: &[char], p: &[char]) -> bool {
        let (mut ti, mut pi) = (0, 0);
        let (mut star, mut mark) = (None, 0);
        while ti < t.len() {
            if pi < p.len() && p[pi] == '~' && pi + 1 < p.len() {
                if p[pi + 1] == t[ti] {
                    ti += 1;
                    pi += 2;
                    continue;
                }
            } else if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) && p[pi] != '*' {
                ti += 1;
                pi += 1;
                continue;
            } else if pi < p.len() && p[pi] == '*' {
                star = Some(pi);
                mark = ti;
                pi += 1;
                continue;
            }
            match star {
                Some(s) => {
                    pi = s + 1;
                    mark += 1;
                    ti = mark;
                }
                None => return false,
            }
        }
        while pi < p.len() && p[pi] == '*' {
            pi += 1;
        }
        pi == p.len()
    }
    rec(&t, &p)
}

fn wildcard_prefix(text: &str, pat: &str) -> bool {
    wildcard_match(text, &format!("{pat}*"))
}

fn criterion_match(op: &str, operand: &Value, v: &Value) -> bool {
    match operand {
        Value::Text(s) if op == "=" || op == "<>" => {
            let eq = if s.is_empty() {
                v.is_empty() || matches!(v, Value::Text(t) if t.is_empty())
            } else if let Value::Text(t) = v {
                if s.contains(['*', '?', '~']) {
                    wildcard_match(t, s)
                } else {
                    cmp_text(t, s) == Ordering::Equal
                }
            } else {
                false
            };
            if op == "=" {
                eq
            } else {
                !eq
            }
        }
        _ => {
            if v.is_empty() && !matches!(op, "<>") {
                return false;
            }
            let comparable = (operand.is_numeric() || matches!(operand, Value::Date(_))) == (v.is_numeric() || matches!(v, Value::Date(_)))
                && (operand.is_text() == v.is_text())
                && (matches!(operand, Value::Bool(_)) == matches!(v, Value::Bool(_)));
            if !comparable {
                return op == "<>";
            }
            match compare(v, operand) {
                Ok(o) => match op {
                    "=" => o == Ordering::Equal,
                    "<>" => o != Ordering::Equal,
                    "<" => o == Ordering::Less,
                    "<=" => o != Ordering::Greater,
                    ">" => o == Ordering::Greater,
                    ">=" => o != Ordering::Less,
                    _ => false,
                },
                Err(_) => false,
            }
        }
    }
}

fn sumif(ev: &mut Evaluator, a: &[Expr], avg: bool) -> R {
    arity(a, 2, 3)?;
    let range = ev.array(&a[0])?;
    let crit = Criterion::new(&ev.scalar(&a[1]));
    let sum_range = if a.len() == 3 { ev.array(&a[2])? } else { range.clone() };
    let mut vals = Vec::new();
    for (i, v) in range.data.iter().enumerate() {
        if crit.matches(v) {
            let (r, c) = (i / range.cols, i % range.cols);
            if r < sum_range.rows && c < sum_range.cols {
                let s = sum_range.at(r, c);
                if let Value::Error(e) = s {
                    return Err(*e);
                }
                if s.is_numeric() {
                    vals.push(s.clone());
                }
            }
        }
    }
    finish_agg(vals, if avg { "AVERAGE" } else { "SUM" })
}

fn finish_agg(vals: Vec<Value>, how: &str) -> R {
    match how {
        "SUM" => sum_values(&vals),
        "AVERAGE" => {
            if vals.is_empty() {
                return Err(ErrorCode::DivZero);
            }
            let s = sum_values(&vals)?;
            Ok(ops::mul_div(&s, &Value::int(vals.len() as i64), true))
        }
        "MAX" | "MIN" => {
            let mut best: Option<Value> = None;
            for v in vals {
                best = Some(match best {
                    None => v,
                    Some(b) => {
                        let o = compare(&v, &b)?;
                        if (how == "MAX" && o == Ordering::Greater) || (how == "MIN" && o == Ordering::Less) {
                            v
                        } else {
                            b
                        }
                    }
                });
            }
            Ok(best.unwrap_or(Value::int(0)))
        }
        _ => Err(ErrorCode::Value),
    }
}

fn criteria_mask(ev: &mut Evaluator, pairs: &[Expr], shape: Option<(usize, usize)>) -> Result<(Vec<bool>, usize, usize), ErrorCode> {
    if pairs.is_empty() || !pairs.len().is_multiple_of(2) {
        return Err(ErrorCode::Value);
    }
    let mut mask: Option<Vec<bool>> = None;
    let mut dims = shape;
    for pair in pairs.chunks(2) {
        let range = ev.array(&pair[0])?;
        let crit = Criterion::new(&ev.scalar(&pair[1]));
        match dims {
            Some((r, c)) if r != range.rows || c != range.cols => return Err(ErrorCode::Value),
            None => dims = Some((range.rows, range.cols)),
            _ => {}
        }
        let m: Vec<bool> = range.data.iter().map(|v| crit.matches(v)).collect();
        mask = Some(match mask {
            None => m,
            Some(prev) => prev.iter().zip(m).map(|(a, b)| *a && b).collect(),
        });
    }
    let (r, c) = dims.unwrap_or((0, 0));
    Ok((mask.unwrap_or_default(), r, c))
}

fn countifs(ev: &mut Evaluator, a: &[Expr]) -> R {
    let (mask, _, _) = criteria_mask(ev, a, None)?;
    Ok(Value::int(mask.iter().filter(|m| **m).count() as i64))
}

fn ifs_agg(ev: &mut Evaluator, a: &[Expr], name: &str) -> R {
    if a.len() < 3 {
        return Err(ErrorCode::Value);
    }
    let target = ev.array(&a[0])?;
    let (mask, _, _) = criteria_mask(ev, &a[1..], Some((target.rows, target.cols)))?;
    let mut vals = Vec::new();
    for (v, m) in target.data.iter().zip(mask) {
        if m {
            if let Value::Error(e) = v {
                return Err(*e);
            }
            if v.is_numeric() {
                vals.push(v.clone());
            }
        }
    }
    finish_agg(
        vals,
        match name {
            "SUMIFS" => "SUM",
            "AVERAGEIFS" => "AVERAGE",
            "MAXIFS" => "MAX",
            _ => "MIN",
        },
    )
}

// ---- text helpers ------------------------------------------------------------------------------

fn concat_all(ev: &mut Evaluator, a: &[Expr]) -> R {
    let mut s = String::new();
    for e in a {
        match ev.eval(e) {
            Value::Array(arr) => {
                for v in arr.data.iter() {
                    if let Value::Error(x) = v {
                        return Err(*x);
                    }
                    s.push_str(&v.text_value());
                }
            }
            Value::Error(x) => return Err(x),
            v => s.push_str(&v.text_value()),
        }
    }
    Ok(Value::text(s))
}

fn textjoin(ev: &mut Evaluator, a: &[Expr]) -> R {
    if a.len() < 3 {
        return Err(ErrorCode::Value);
    }
    let delim = ev.text(&a[0])?;
    let skip = ev.boolean(&a[1])?;
    let mut parts = Vec::new();
    for e in &a[2..] {
        let vals = match ev.eval(e) {
            Value::Array(arr) => arr.data.clone(),
            v => vec![v],
        };
        for v in vals {
            if let Value::Error(x) = v {
                return Err(x);
            }
            let t = v.text_value();
            if !(skip && t.is_empty()) {
                parts.push(t);
            }
        }
    }
    Ok(Value::text(parts.join(&delim)))
}

fn parse_time(s: &str) -> Option<i64> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let n: Vec<i64> = parts.iter().map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    if n[0] > 23 || n[1] > 59 || n.get(2).is_some_and(|s| *s > 59) || n.iter().any(|v| *v < 0) {
        return None;
    }
    Some(n[0] * 3600 + n[1] * 60 + n.get(2).copied().unwrap_or(0))
}

/// Excel number / date format pattern (the common subset): `0`, `0.00`, `#,##0.0`, `0%`,
/// `0.00E+00`, `yyyy-mm-dd`, `dd/mm/yyyy hh:mm:ss`, quoted literals and `@`.
pub fn format_pattern(v: &Value, pattern: &str) -> String {
    if pattern.is_empty() || pattern.eq_ignore_ascii_case("general") {
        return v.text_value();
    }
    let sections: Vec<&str> = pattern.split(';').collect();
    let x = match v {
        Value::Date(d) => Some(d.to_excel_serial()),
        Value::Text(_) => None,
        other => to_number(other).ok(),
    };
    let lower = pattern.to_ascii_lowercase();
    let is_date = lower.contains("yy") || lower.contains("dd") || lower.contains("hh") || (lower.contains('m') && !lower.contains('0') && !lower.contains('#'));
    if is_date {
        let d = match v {
            Value::Date(d) => Some(*d),
            other => to_number(other).ok().and_then(IsoDate::from_excel_serial),
        };
        let Some(d) = d else { return v.text_value() };
        return format_date(&d, sections[0]);
    }
    let Some(mut x) = x else {
        return if pattern.contains('@') { pattern.replace('@', &v.text_value()) } else { v.text_value() };
    };
    let mut sec = sections[0];
    let mut neg_prefix = x < 0.0;
    if x < 0.0 && sections.len() > 1 {
        sec = sections[1];
        x = -x;
        neg_prefix = false;
    } else if x == 0.0 && sections.len() > 2 {
        sec = sections[2];
    }
    let mut out = String::new();
    let mut literal_prefix = String::new();
    let mut literal_suffix = String::new();
    let mut num_spec = String::new();
    let mut in_quote = false;
    let mut seen_digit = false;
    for c in sec.chars() {
        if c == '"' {
            in_quote = !in_quote;
            continue;
        }
        if !in_quote
            && matches!(c, '0' | '#' | '?' | '.' | ',' | 'E' | 'e' | '+' | '-')
            && !(matches!(c, '+' | '-') && !num_spec.to_ascii_uppercase().ends_with('E'))
        {
            num_spec.push(c);
            seen_digit = true;
        } else if c == '\\' {
            continue;
        } else if seen_digit {
            literal_suffix.push(c);
        } else {
            literal_prefix.push(c);
        }
    }
    let percent = literal_suffix.contains('%') || literal_prefix.contains('%');
    if percent {
        x *= 100.0;
    }
    let spec_up = num_spec.to_ascii_uppercase();
    let body = if let Some(epos) = spec_up.find('E') {
        let mant = &spec_up[..epos];
        let decimals = mant.split_once('.').map_or(0, |(_, f)| f.len());
        let s = format!("{:.*e}", decimals, x.abs());
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let e: i32 = e.parse().unwrap_or(0);
        let edigits = spec_up[epos + 1..].trim_start_matches(['+', '-']).len().max(1);
        format!("{m}E{}{:0width$}", if e < 0 { '-' } else { '+' }, e.abs(), width = edigits)
    } else {
        let thousands = num_spec.contains(',');
        let (int_spec, frac_spec) = num_spec.split_once('.').unwrap_or((&num_spec, ""));
        let min_frac = frac_spec.chars().filter(|c| *c == '0').count();
        let max_frac = frac_spec.chars().filter(|c| matches!(c, '0' | '#' | '?')).count();
        let mut s = format!("{:.*}", max_frac, x.abs());
        if max_frac > min_frac {
            // trim optional digits
            while s.contains('.') && s.ends_with('0') && s.split_once('.').map_or(0, |(_, f)| f.len()) > min_frac {
                s.pop();
            }
            if s.ends_with('.') {
                s.pop();
            }
        }
        let (ip, fp) = match s.split_once('.') {
            Some((i, f)) => (i.to_string(), Some(f.to_string())),
            None => (s.clone(), None),
        };
        let min_int = int_spec.chars().filter(|c| *c == '0').count();
        let mut ip = if ip == "0" && min_int == 0 { String::new() } else { ip };
        while ip.len() < min_int {
            ip.insert(0, '0');
        }
        if thousands {
            let bytes: Vec<char> = ip.chars().collect();
            let mut g = String::new();
            for (i, ch) in bytes.iter().enumerate() {
                if i > 0 && (bytes.len() - i).is_multiple_of(3) {
                    g.push(',');
                }
                g.push(*ch);
            }
            ip = g;
        }
        match fp {
            Some(f) => format!("{ip}.{f}"),
            None => ip,
        }
    };
    if neg_prefix && body.chars().any(|c| c.is_ascii_digit() && c != '0') {
        out.push('-');
    }
    out.push_str(&literal_prefix);
    out.push_str(&body);
    out.push_str(&literal_suffix);
    out
}

fn format_date(d: &IsoDate, pat: &str) -> String {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let chars: Vec<char> = pat.chars().collect();
    let secs = d.secs.max(0);
    let has_hour = pat.to_ascii_lowercase().contains('h');
    let ampm = pat.to_ascii_uppercase().contains("AM/PM");
    let mut out = String::new();
    let mut i = 0;
    let mut last_was_hour = false;
    while i < chars.len() {
        let c = chars[i].to_ascii_lowercase();
        let mut n = 1;
        while i + n < chars.len() && chars[i + n].to_ascii_lowercase() == c {
            n += 1;
        }
        match c {
            'y' => {
                out.push_str(&if n <= 2 { format!("{:02}", d.year % 100) } else { format!("{:04}", d.year) });
                last_was_hour = false;
            }
            'm' => {
                // minutes when after an hour or before seconds
                let next_is_sec = chars[i + n..].iter().find(|c| c.is_alphabetic()).is_some_and(|c| c.eq_ignore_ascii_case(&'s'));
                if (last_was_hour || next_is_sec) && n <= 2 {
                    out.push_str(&format!("{:0w$}", secs / 60 % 60, w = n));
                } else {
                    out.push_str(&match n {
                        1 => d.month.to_string(),
                        2 => format!("{:02}", d.month),
                        3 => MONTHS[d.month as usize - 1][..3].to_string(),
                        _ => MONTHS[d.month as usize - 1].to_string(),
                    });
                }
                last_was_hour = false;
            }
            'd' => {
                out.push_str(&match n {
                    1 => d.day.to_string(),
                    2 => format!("{:02}", d.day),
                    3 => DAYS[d.iso_weekday() as usize - 1][..3].to_string(),
                    _ => DAYS[d.iso_weekday() as usize - 1].to_string(),
                });
                last_was_hour = false;
            }
            'h' => {
                let mut h = secs / 3600;
                if ampm {
                    h = if h % 12 == 0 { 12 } else { h % 12 };
                }
                out.push_str(&format!("{:0w$}", h, w = n.min(2)));
                last_was_hour = true;
            }
            's' => {
                out.push_str(&format!("{:0w$}", secs % 60, w = n.min(2)));
                last_was_hour = false;
            }
            'a' if pat[pat.char_indices().nth(i).map_or(0, |x| x.0)..].to_ascii_uppercase().starts_with("AM/PM") => {
                out.push_str(if secs >= 43_200 { "PM" } else { "AM" });
                n = 5;
            }
            '"' => {
                let mut j = i + 1;
                while j < chars.len() && chars[j] != '"' {
                    out.push(chars[j]);
                    j += 1;
                }
                n = j + 1 - i;
            }
            _ => {
                for _ in 0..n {
                    out.push(chars[i]);
                }
            }
        }
        let _ = has_hour;
        i += n;
    }
    out
}

// ---- lookup -----------------------------------------------------------------------------------

fn values_equal(a: &Value, b: &Value) -> bool {
    let kinds = |v: &Value| match v {
        Value::Int(..) | Value::Double(..) | Value::Decimal(..) | Value::Date(_) => 0,
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        Value::Empty => 3,
        _ => 4,
    };
    kinds(a) == kinds(b) && compare(a, b) == Ok(Ordering::Equal)
}

fn lookup_exact(key: &Value, items: &[&Value], wildcard: bool) -> Option<usize> {
    if wildcard {
        if let Value::Text(p) = key {
            if p.contains(['*', '?', '~']) {
                return items.iter().position(|v| matches!(v, Value::Text(t) if wildcard_match(t, p)));
            }
        }
    }
    items.iter().position(|v| values_equal(key, v))
}

/// Largest item <= key in ascending data (binary search like Excel).
fn lookup_approx(key: &Value, items: &[&Value]) -> Option<usize> {
    let mut best = None;
    let (mut lo, mut hi) = (0usize, items.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        match compare(items[mid], key) {
            Ok(Ordering::Greater) => hi = mid,
            Ok(_) => {
                best = Some(mid);
                lo = mid + 1;
            }
            Err(_) => hi = mid,
        }
    }
    best
}

fn vhlookup(ev: &mut Evaluator, a: &[Expr], vertical: bool) -> R {
    arity(a, 3, 4)?;
    let key = ev.scalar(&a[0]);
    if let Value::Error(e) = key {
        return Err(e);
    }
    let table = ev.array(&a[1])?;
    let idx = ev.int_arg(&a[2])?;
    let approx = ev.bool_or(a, 3, true)?;
    let n = if vertical { table.cols } else { table.rows } as i64;
    if idx < 1 {
        return Err(ErrorCode::Value);
    }
    if idx > n {
        return Err(ErrorCode::Ref);
    }
    let len = if vertical { table.rows } else { table.cols };
    let items: Vec<&Value> = (0..len).map(|i| if vertical { table.at(i, 0) } else { table.at(0, i) }).collect();
    let hit = if approx { lookup_approx(&key, &items) } else { lookup_exact(&key, &items, true) }.ok_or(ErrorCode::NA)?;
    let k = idx as usize - 1;
    Ok(if vertical { table.at(hit, k).clone() } else { table.at(k, hit).clone() })
}

fn f_match(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let key = ev.scalar(&a[0]);
    if let Value::Error(e) = key {
        return Err(e);
    }
    let arr = ev.array(&a[1])?;
    if arr.rows != 1 && arr.cols != 1 {
        return Err(ErrorCode::NA);
    }
    let kind = ev.int_or(a, 2, 1)?;
    let items: Vec<&Value> = arr.data.iter().collect();
    let hit = match kind {
        0 => lookup_exact(&key, &items, true),
        1 => lookup_approx(&key, &items),
        _ => {
            // descending: smallest item >= key
            let mut best = None;
            for (i, v) in items.iter().enumerate() {
                match compare(v, &key) {
                    Ok(Ordering::Less) => break,
                    Ok(_) => best = Some(i),
                    Err(_) => {}
                }
            }
            best
        }
    };
    hit.map(|i| Value::int(i as i64 + 1)).ok_or(ErrorCode::NA)
}

fn f_index(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let arr = ev.array(&a[0])?;
    let r = ev.int_arg(&a[1])?;
    let c = ev.int_or(a, 2, 0)?;
    if r < 0 || c < 0 {
        return Err(ErrorCode::Value);
    }
    let (r, c) = (r as usize, c as usize);
    // one-dimensional shorthand: INDEX(row_vector, k)
    let (r, c) = if a.len() == 2 && arr.rows == 1 && arr.cols > 1 { (1, r) } else { (r, c) };
    match (r, c) {
        (0, 0) => Ok(Value::Array(arr)),
        (0, c) => {
            if c > arr.cols {
                return Err(ErrorCode::Ref);
            }
            Ok(Value::array(Array::column((0..arr.rows).map(|i| arr.at(i, c - 1).clone()).collect())))
        }
        (r, 0) => {
            if r > arr.rows {
                return Err(ErrorCode::Ref);
            }
            if arr.cols == 1 {
                return Ok(arr.at(r - 1, 0).clone());
            }
            Ok(Value::array(Array::new(1, arr.cols, arr.row(r - 1).to_vec())))
        }
        (r, c) => {
            if r > arr.rows || c > arr.cols {
                return Err(ErrorCode::Ref);
            }
            Ok(arr.at(r - 1, c - 1).clone())
        }
    }
}

fn xlookup(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 3, 6)?;
    let keyv = ev.eval(&a[0]);
    let look = ev.array(&a[1])?;
    let ret = ev.array(&a[2])?;
    let vertical = look.cols == 1;
    let n = look.data.len();
    if !(look.rows == 1 || look.cols == 1) {
        return Err(ErrorCode::Value);
    }
    if (vertical && ret.rows != n) || (!vertical && ret.cols != n) {
        return Err(ErrorCode::Value);
    }
    let not_found = a.get(3).filter(|e| !matches!(e, Expr::Missing)).map(|e| ev.eval(e));
    let mode = ev.int_or(a, 4, 0)?;
    let search = ev.int_or(a, 5, 1)?;
    let items: Vec<&Value> = look.data.iter().collect();
    let one = |key: &Value| -> Value {
        let order: Vec<usize> = if search < 0 { (0..n).rev().collect() } else { (0..n).collect() };
        let mut hit = None;
        match mode {
            0 | 2 => {
                for &i in &order {
                    let m = if mode == 2 {
                        match (key, items[i]) {
                            (Value::Text(p), Value::Text(t)) => wildcard_match(t, p),
                            _ => values_equal(key, items[i]),
                        }
                    } else {
                        values_equal(key, items[i])
                    };
                    if m {
                        hit = Some(i);
                        break;
                    }
                }
            }
            -1 | 1 => {
                let mut best: Option<usize> = None;
                for &i in &order {
                    match compare(items[i], key) {
                        Ok(Ordering::Equal) if values_equal(items[i], key) => {
                            best = Some(i);
                            break;
                        }
                        Ok(o) if (mode == -1 && o == Ordering::Less) || (mode == 1 && o == Ordering::Greater) => {
                            let better = match best {
                                None => true,
                                Some(b) => {
                                    let ob = compare(items[i], items[b]).unwrap_or(Ordering::Equal);
                                    (mode == -1 && ob == Ordering::Greater) || (mode == 1 && ob == Ordering::Less)
                                }
                            };
                            if better {
                                best = Some(i);
                            }
                        }
                        _ => {}
                    }
                }
                hit = best;
            }
            _ => return Value::err(ErrorCode::Value),
        }
        match hit {
            Some(i) => {
                if vertical {
                    if ret.cols == 1 {
                        ret.at(i, 0).clone()
                    } else {
                        Value::array(Array::new(1, ret.cols, ret.row(i).to_vec()))
                    }
                } else if ret.rows == 1 {
                    ret.at(0, i).clone()
                } else {
                    Value::array(Array::column((0..ret.rows).map(|r| ret.at(r, i).clone()).collect()))
                }
            }
            None => not_found.clone().unwrap_or(Value::err(ErrorCode::NA)),
        }
    };
    Ok(match &keyv {
        Value::Array(keys) => Value::array(Array::new(keys.rows, keys.cols, keys.data.iter().map(|k| one(k).scalar()).collect())),
        k => one(k),
    })
}

// ---- dynamic arrays --------------------------------------------------------------------------

fn sequence(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 1, 4)?;
    let r = ev.int_arg(&a[0])?;
    let c = ev.int_or(a, 1, 1)?;
    if r < 1 || c < 1 || r * c > 4_000_000 {
        return Err(ErrorCode::Value);
    }
    let start = a.get(2).filter(|e| !matches!(e, Expr::Missing)).map(|e| ev.scalar(e)).unwrap_or(Value::int(1));
    let step = a.get(3).filter(|e| !matches!(e, Expr::Missing)).map(|e| ev.scalar(e)).unwrap_or(Value::int(1));
    let mut data = Vec::with_capacity((r * c) as usize);
    let mut cur = start;
    for _ in 0..r * c {
        data.push(cur.clone());
        cur = ops::add_sub(&cur, &step, false);
    }
    Ok(Value::array(Array::new(r as usize, c as usize, data)))
}

fn sort_rows(rows: &mut [Vec<Value>], keys: &[(usize, bool)]) {
    rows.sort_by(|x, y| {
        for &(k, desc) in keys {
            let o = compare(&x[k], &y[k]).unwrap_or(Ordering::Equal);
            let o = if desc { o.reverse() } else { o };
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
}

fn sort(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 1, 4)?;
    let arr = ev.array(&a[0])?;
    let idx = ev.int_or(a, 1, 1)?;
    let order = ev.int_or(a, 2, 1)?;
    let by_col = ev.bool_or(a, 3, false)?;
    let t = if by_col { transpose(&arr) } else { (*arr).clone() };
    if idx < 1 || idx as usize > t.cols || !(order == 1 || order == -1) {
        return Err(ErrorCode::Value);
    }
    let mut rows: Vec<Vec<Value>> = (0..t.rows).map(|r| t.row(r).to_vec()).collect();
    sort_rows(&mut rows, &[(idx as usize - 1, order == -1)]);
    let out = Array::from_rows(rows);
    Ok(Value::array(if by_col { transpose(&out) } else { out }))
}

fn sortby(ev: &mut Evaluator, a: &[Expr]) -> R {
    if a.len() < 2 {
        return Err(ErrorCode::Value);
    }
    let arr = ev.array(&a[0])?;
    let mut keys: Vec<(Arc<Array>, bool)> = Vec::new();
    let mut i = 1;
    while i < a.len() {
        let k = ev.array(&a[i])?;
        if k.data.len() != arr.rows {
            return Err(ErrorCode::Value);
        }
        let ord = ev.int_or(a, i + 1, 1)?;
        keys.push((k, ord == -1));
        i += 2;
    }
    let mut idx: Vec<usize> = (0..arr.rows).collect();
    idx.sort_by(|&x, &y| {
        for (k, desc) in &keys {
            let o = compare(&k.data[x], &k.data[y]).unwrap_or(Ordering::Equal);
            let o = if *desc { o.reverse() } else { o };
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
    Ok(Value::array(Array::from_rows(idx.iter().map(|&r| arr.row(r).to_vec()).collect())))
}

fn transpose(m: &Array) -> Array {
    let mut d = Vec::with_capacity(m.data.len());
    for c in 0..m.cols {
        for r in 0..m.rows {
            d.push(m.at(r, c).clone());
        }
    }
    Array::new(m.cols, m.rows, d)
}

fn filter(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let arr = ev.array(&a[0])?;
    let inc = ev.array(&a[1])?;
    let by_rows = inc.cols == 1 && inc.rows == arr.rows;
    let by_cols = inc.rows == 1 && inc.cols == arr.cols && !by_rows;
    if !by_rows && !by_cols {
        return Err(ErrorCode::Value);
    }
    let mut keep = Vec::new();
    for v in inc.data.iter() {
        keep.push(v.truthy()?);
    }
    let out = if by_rows {
        Array::from_rows((0..arr.rows).filter(|r| keep[*r]).map(|r| arr.row(r).to_vec()).collect())
    } else {
        let cols: Vec<usize> = (0..arr.cols).filter(|c| keep[*c]).collect();
        Array::from_rows((0..arr.rows).map(|r| cols.iter().map(|&c| arr.at(r, c).clone()).collect()).collect())
    };
    if out.data.is_empty() {
        return match a.get(2) {
            Some(e) if !matches!(e, Expr::Missing) => Ok(ev.eval(e)),
            _ => Err(ErrorCode::Calc),
        };
    }
    Ok(Value::array(out))
}

fn unique(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 1, 3)?;
    let arr = ev.array(&a[0])?;
    let by_col = ev.bool_or(a, 1, false)?;
    let once = ev.bool_or(a, 2, false)?;
    let t = if by_col { transpose(&arr) } else { (*arr).clone() };
    let rows: Vec<Vec<Value>> = (0..t.rows).map(|r| t.row(r).to_vec()).collect();
    let same = |x: &Vec<Value>, y: &Vec<Value>| x.iter().zip(y).all(|(p, q)| values_equal(p, q));
    let mut out: Vec<Vec<Value>> = Vec::new();
    for r in &rows {
        let n = rows.iter().filter(|o| same(o, r)).count();
        if out.iter().any(|o| same(o, r)) {
            continue;
        }
        if once && n > 1 {
            continue;
        }
        out.push(r.clone());
    }
    if out.is_empty() {
        return Err(ErrorCode::Calc);
    }
    let res = Array::from_rows(out);
    Ok(Value::array(if by_col { transpose(&res) } else { res }))
}

fn stack(ev: &mut Evaluator, a: &[Expr], vertical: bool) -> R {
    if a.is_empty() {
        return Err(ErrorCode::Value);
    }
    let parts: Vec<Arc<Array>> = a.iter().map(|e| ev.array(e)).collect::<Result<_, _>>()?;
    if vertical {
        let cols = parts.iter().map(|p| p.cols).max().unwrap_or(0);
        let mut rows = Vec::new();
        for p in &parts {
            for r in 0..p.rows {
                let mut row = p.row(r).to_vec();
                row.resize(cols, Value::err(ErrorCode::NA));
                rows.push(row);
            }
        }
        Ok(Value::array(Array::from_rows(rows)))
    } else {
        let nrows = parts.iter().map(|p| p.rows).max().unwrap_or(0);
        let mut rows = vec![Vec::new(); nrows];
        for p in &parts {
            for (r, row) in rows.iter_mut().enumerate() {
                for c in 0..p.cols {
                    row.push(if r < p.rows { p.at(r, c).clone() } else { Value::err(ErrorCode::NA) });
                }
            }
        }
        Ok(Value::array(Array::from_rows(rows)))
    }
}

fn take_drop(ev: &mut Evaluator, a: &[Expr], take: bool) -> R {
    arity(a, 2, 3)?;
    let arr = ev.array(&a[0])?;
    let nr = match a.get(1) {
        Some(Expr::Missing) | None => None,
        Some(e) => Some(ev.int_arg(e)?),
    };
    let nc = match a.get(2) {
        Some(Expr::Missing) | None => None,
        Some(e) => Some(ev.int_arg(e)?),
    };
    let span = |n: Option<i64>, len: usize| -> (usize, usize) {
        match n {
            None => (0, len),
            Some(k) => {
                let k_abs = (k.unsigned_abs() as usize).min(len);
                match (take, k >= 0) {
                    (true, true) => (0, k_abs),
                    (true, false) => (len - k_abs, len),
                    (false, true) => (k_abs, len),
                    (false, false) => (0, len - k_abs),
                }
            }
        }
    };
    let (r0, r1) = span(nr, arr.rows);
    let (c0, c1) = span(nc, arr.cols);
    if r1 <= r0 || c1 <= c0 {
        return Err(ErrorCode::Calc);
    }
    Ok(Value::array(Array::from_rows((r0..r1).map(|r| (c0..c1).map(|c| arr.at(r, c).clone()).collect()).collect())))
}

fn choose_rc(ev: &mut Evaluator, a: &[Expr], rows: bool) -> R {
    if a.len() < 2 {
        return Err(ErrorCode::Value);
    }
    let arr = ev.array(&a[0])?;
    let len = if rows { arr.rows } else { arr.cols } as i64;
    let mut picks = Vec::new();
    for e in &a[1..] {
        for v in ev.array(e)?.data.iter() {
            let k = to_number(v)? as i64;
            let k = if k < 0 { len + k + 1 } else { k };
            if k < 1 || k > len {
                return Err(ErrorCode::Value);
            }
            picks.push(k as usize - 1);
        }
    }
    Ok(Value::array(if rows {
        Array::from_rows(picks.iter().map(|&r| arr.row(r).to_vec()).collect())
    } else {
        Array::from_rows((0..arr.rows).map(|r| picks.iter().map(|&c| arr.at(r, c).clone()).collect()).collect())
    }))
}

fn randarray(ev: &mut Evaluator, a: &[Expr]) -> R {
    let r = ev.int_or(a, 0, 1)?;
    let c = ev.int_or(a, 1, 1)?;
    let lo = ev.number_or(a, 2, 0.0)?;
    let hi = ev.number_or(a, 3, 1.0)?;
    let int = ev.bool_or(a, 4, false)?;
    if r < 1 || c < 1 || r * c > 4_000_000 || hi < lo {
        return Err(ErrorCode::Value);
    }
    let data = (0..r * c)
        .map(|_| if int { Value::int((lo.ceil() + (rand01() * (hi.floor() - lo.ceil() + 1.0)).floor()) as i64) } else { Value::num(lo + rand01() * (hi - lo)) })
        .collect();
    Ok(Value::array(Array::new(r as usize, c as usize, data)))
}

fn gcd_lcm(ev: &mut Evaluator, a: &[Expr], gcd: bool) -> R {
    let x = ev.numbers(a)?;
    if x.iter().any(|v| *v < 0.0) {
        return Err(ErrorCode::Num);
    }
    fn g(a: u64, b: u64) -> u64 {
        if b == 0 {
            a
        } else {
            g(b, a % b)
        }
    }
    let mut acc: u64 = if gcd { 0 } else { 1 };
    for v in x {
        let v = v.trunc() as u64;
        acc = if gcd {
            g(acc, v)
        } else if v == 0 || acc == 0 {
            0
        } else {
            acc / g(acc, v) * v
        };
    }
    Ok(Value::int(acc as i64))
}

// ---- dates -----------------------------------------------------------------------------------

fn datedif(s: IsoDate, e: IsoDate, unit: &str) -> R {
    if e < s {
        return Err(ErrorCode::Num);
    }
    let months = (e.year - s.year) as i64 * 12 + e.month as i64 - s.month as i64 - i64::from(e.day < s.day);
    Ok(Value::int(match unit.to_ascii_uppercase().as_str() {
        "D" => e.to_days() - s.to_days(),
        "M" => months,
        "Y" => months / 12,
        "YM" => months % 12,
        "MD" => {
            if e.day >= s.day {
                (e.day - s.day) as i64
            } else {
                let (py, pm) = if e.month == 1 { (e.year as i64 - 1, 12) } else { (e.year as i64, e.month - 1) };
                (days_in_month(py, pm) as i64 - s.day as i64 + e.day as i64).max(0)
            }
        }
        "YD" => {
            let mut anchor = IsoDate::from_ymd(e.year as i64, s.month as i64, s.day as i64).ok_or(ErrorCode::Num)?;
            if anchor > e {
                anchor = IsoDate::from_ymd(e.year as i64 - 1, s.month as i64, s.day as i64).ok_or(ErrorCode::Num)?;
            }
            e.to_days() - anchor.to_days()
        }
        _ => return Err(ErrorCode::Num),
    }))
}

fn holidays(ev: &mut Evaluator, a: &[Expr], i: usize) -> Result<Vec<i64>, ErrorCode> {
    match a.get(i) {
        None | Some(Expr::Missing) => Ok(Vec::new()),
        Some(e) => {
            let arr = ev.array(e)?;
            arr.data.iter().filter(|v| !v.is_empty()).map(|v| to_date(v).map(|d| d.to_days())).collect()
        }
    }
}

fn networkdays(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let s = to_date(&ev.scalar(&a[0]))?.to_days();
    let e = to_date(&ev.scalar(&a[1]))?.to_days();
    let hol = holidays(ev, a, 2)?;
    let (lo, hi, sign) = if s <= e { (s, e, 1) } else { (e, s, -1) };
    if hi - lo > 400_000 {
        return Err(ErrorCode::Num);
    }
    let n = (lo..=hi).filter(|d| IsoDate::from_days(*d).iso_weekday() <= 5 && !hol.contains(d)).count() as i64;
    Ok(Value::int(sign * n))
}

fn workday(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let mut d = to_date(&ev.scalar(&a[0]))?.to_days();
    let n = ev.int_arg(&a[1])?;
    if n.abs() > 400_000 {
        return Err(ErrorCode::Num);
    }
    let hol = holidays(ev, a, 2)?;
    let step = if n >= 0 { 1 } else { -1 };
    let mut left = n.abs();
    while left > 0 {
        d += step;
        if IsoDate::from_days(d).iso_weekday() <= 5 && !hol.contains(&d) {
            left -= 1;
        }
    }
    Ok(Value::Date(IsoDate::from_days(d)))
}

// ---- finance ---------------------------------------------------------------------------------

pub fn pmt(r: f64, n: f64, pv: f64, fv: f64, ty: f64) -> f64 {
    if r == 0.0 {
        return -(pv + fv) / n;
    }
    let f = (1.0 + r).powf(n);
    -(r * (pv * f + fv)) / ((1.0 + r * ty) * (f - 1.0))
}

pub fn pv(r: f64, n: f64, p: f64, fv: f64, ty: f64) -> f64 {
    if r == 0.0 {
        return -(fv + p * n);
    }
    let f = (1.0 + r).powf(n);
    -(fv + p * (1.0 + r * ty) * (f - 1.0) / r) / f
}

pub fn fv(r: f64, n: f64, p: f64, pv: f64, ty: f64) -> f64 {
    if r == 0.0 {
        return -(pv + p * n);
    }
    let f = (1.0 + r).powf(n);
    -(pv * f + p * (1.0 + r * ty) * (f - 1.0) / r)
}

fn nper(r: f64, p: f64, pv: f64, fv: f64, ty: f64) -> Result<f64, ErrorCode> {
    if r == 0.0 {
        if p == 0.0 {
            return Err(ErrorCode::Num);
        }
        return Ok(-(pv + fv) / p);
    }
    let num = p * (1.0 + r * ty) - fv * r;
    let den = p * (1.0 + r * ty) + pv * r;
    if num / den <= 0.0 {
        return Err(ErrorCode::Num);
    }
    Ok((num / den).ln() / (1.0 + r).ln())
}

fn rate(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 3, 6)?;
    let n = ev.number(&a[0])?;
    let p = ev.number(&a[1])?;
    let pvv = ev.number(&a[2])?;
    let fvv = ev.number_or(a, 3, 0.0)?;
    let ty = if ev.number_or(a, 4, 0.0)? != 0.0 { 1.0 } else { 0.0 };
    let mut r = ev.number_or(a, 5, 0.1)?;
    let f = |r: f64| -> f64 {
        if r.abs() < 1e-12 {
            pvv + p * n + fvv
        } else {
            let g = (1.0 + r).powf(n);
            pvv * g + p * (1.0 + r * ty) * (g - 1.0) / r + fvv
        }
    };
    for _ in 0..200 {
        let y = f(r);
        if y.abs() < 1e-10 {
            return num(r);
        }
        let h = 1e-7 * r.abs().max(1e-4);
        let d = (f(r + h) - f(r - h)) / (2.0 * h);
        if d == 0.0 || !d.is_finite() {
            break;
        }
        let nr = r - y / d;
        if !nr.is_finite() || nr <= -1.0 {
            break;
        }
        if (nr - r).abs() < 1e-12 {
            return num(nr);
        }
        r = nr;
    }
    Err(ErrorCode::Num)
}

fn irr(vals: &[f64], guess: f64) -> R {
    if !(vals.iter().any(|v| *v > 0.0) && vals.iter().any(|v| *v < 0.0)) {
        return Err(ErrorCode::Num);
    }
    let npv = |r: f64| vals.iter().enumerate().map(|(i, v)| v / (1.0 + r).powi(i as i32)).sum::<f64>();
    let mut r = guess;
    for _ in 0..100 {
        let y = npv(r);
        let d: f64 = vals.iter().enumerate().map(|(i, v)| -(i as f64) * v / (1.0 + r).powi(i as i32 + 1)).sum();
        if d == 0.0 {
            break;
        }
        let nr = r - y / d;
        if (nr - r).abs() < 1e-12 {
            return num(nr);
        }
        if !nr.is_finite() || nr <= -1.0 {
            break;
        }
        r = nr;
    }
    // fallback: bisection on [-0.99, 10]
    super::math::brent(npv, -0.999, 10.0, 1e-14).map(Value::num).map_err(|_| ErrorCode::Num)
}

fn xnpv_xirr(ev: &mut Evaluator, a: &[Expr], irr_mode: bool) -> R {
    let (vals_e, dates_e, extra) = if irr_mode {
        (&a[0], a.get(1).ok_or(ErrorCode::Value)?, a.get(2))
    } else {
        (a.get(1).ok_or(ErrorCode::Value)?, a.get(2).ok_or(ErrorCode::Value)?, Some(&a[0]))
    };
    let vals: Vec<f64> = ev.array(vals_e)?.data.iter().map(to_number).collect::<Result<_, _>>()?;
    let dates: Vec<i64> = ev.array(dates_e)?.data.iter().map(|v| to_date(v).map(|d| d.to_days())).collect::<Result<_, _>>()?;
    if vals.len() != dates.len() || vals.is_empty() {
        return Err(ErrorCode::Num);
    }
    let d0 = dates[0];
    let f = |r: f64| vals.iter().zip(&dates).map(|(v, d)| v / (1.0 + r).powf((d - d0) as f64 / 365.0)).sum::<f64>();
    if !irr_mode {
        let r = ev.number(extra.ok_or(ErrorCode::Value)?)?;
        return num(f(r));
    }
    let guess = match extra {
        Some(e) if !matches!(e, Expr::Missing) => ev.number(e)?,
        _ => 0.1,
    };
    let mut r = guess;
    for _ in 0..100 {
        let y = f(r);
        let h = 1e-7;
        let d = (f(r + h) - f(r - h)) / (2.0 * h);
        if d == 0.0 || !d.is_finite() {
            break;
        }
        let nr = r - y / d;
        if (nr - r).abs() < 1e-12 {
            return num(nr);
        }
        if !nr.is_finite() || nr <= -1.0 {
            break;
        }
        r = nr;
    }
    super::math::brent(f, -0.999, 10.0, 1e-14).map(Value::num).map_err(|_| ErrorCode::Num)
}

#[allow(dead_code)]
fn general(v: f64) -> String {
    format_general(v, 15)
}
