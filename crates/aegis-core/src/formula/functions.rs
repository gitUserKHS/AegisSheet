//! The spreadsheet function library (Excel-compatible names and semantics).

use super::eval::{lift_values, to_date, to_number, Evaluator, MAX_RANGE_CELLS, R};
use super::math as special;
use super::math::percentile_sorted;
pub use super::numfmt::format_pattern;
use super::ops::{self, cmp_text, compare};
use super::parser::{Expr, INTERSECT, RANGE};
use crate::date::{days_in_month, IsoDate, Moment};
use crate::decimal::Decimal128;
use crate::value::{format_general, Array, CellCoord, ErrorCode, Value};
use std::cmp::Ordering;
use std::collections::HashMap;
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
    "ACCRINT",
    "ACCRINTM",
    "ACOS",
    "ACOSH",
    "ACOT",
    "ACOTH",
    "ADDRESS",
    "AGGREGATE",
    "AMORDEGRC",
    "AMORLINC",
    "AND",
    "ARABIC",
    "AREAS",
    "ASC",
    "ASIN",
    "ASINH",
    "ATAN",
    "ATAN2",
    "ATANH",
    "AVEDEV",
    "AVERAGE",
    "AVERAGEA",
    "AVERAGEIF",
    "AVERAGEIFS",
    "AVG",
    "BAHTTEXT",
    "BASE",
    "BESSELI",
    "BESSELJ",
    "BESSELK",
    "BESSELY",
    "BETA.DIST",
    "BETA.INV",
    "BETADIST",
    "BETAINV",
    "BIN2DEC",
    "BIN2HEX",
    "BIN2OCT",
    "BINOM.DIST",
    "BINOM.DIST.RANGE",
    "BINOM.INV",
    "BINOMDIST",
    "BITAND",
    "BITLSHIFT",
    "BITOR",
    "BITRSHIFT",
    "BITXOR",
    "BYCOL",
    "BYROW",
    "CEILING",
    "CEILING.MATH",
    "CEILING.PRECISE",
    "CELL",
    "CHAR",
    "CHIDIST",
    "CHIINV",
    "CHISQ.DIST",
    "CHISQ.DIST.RT",
    "CHISQ.INV",
    "CHISQ.INV.RT",
    "CHISQ.TEST",
    "CHITEST",
    "CHOOSE",
    "CHOOSECOLS",
    "CHOOSEROWS",
    "CLEAN",
    "CODE",
    "COLUMN",
    "COLUMNS",
    "COMBIN",
    "COMBINA",
    "COMPLEX",
    "CONCAT",
    "CONCATENATE",
    "CONFIDENCE",
    "CONFIDENCE.NORM",
    "CONFIDENCE.T",
    "CONVERT",
    "CONVERT_FX",
    "CONVERT_UNIT",
    "CORREL",
    "COS",
    "COSH",
    "COT",
    "COTH",
    "COUNT",
    "COUNTA",
    "COUNTBLANK",
    "COUNTIF",
    "COUNTIFS",
    "COUPDAYBS",
    "COUPDAYS",
    "COUPDAYSNC",
    "COUPNCD",
    "COUPNUM",
    "COUPPCD",
    "COVAR",
    "COVARIANCE.P",
    "COVARIANCE.S",
    "CRITBINOM",
    "CSC",
    "CSCH",
    "CUMIPMT",
    "CUMPRINC",
    "DATATABLE",
    "DATE",
    "DATEDIF",
    "DATESTRING",
    "DATEVALUE",
    "DAVERAGE",
    "DAY",
    "DAYS",
    "DAYS360",
    "DB",
    "DBCS",
    "DCOUNT",
    "DCOUNTA",
    "DDB",
    "DEC2BIN",
    "DEC2HEX",
    "DEC2OCT",
    "DECIMAL",
    "DEGREES",
    "DELTA",
    "DEVSQ",
    "DGET",
    "DISC",
    "DMAX",
    "DMIN",
    "DOLLAR",
    "DOLLARDE",
    "DOLLARFR",
    "DPRODUCT",
    "DROP",
    "DSTDEV",
    "DSTDEVP",
    "DSUM",
    "DURATION",
    "DVAR",
    "DVARP",
    "EDATE",
    "EFFECT",
    "ENCODEURL",
    "EOMONTH",
    "ERF",
    "ERF.PRECISE",
    "ERFC",
    "ERFC.PRECISE",
    "ERROR.TYPE",
    "EVEN",
    "EXACT",
    "EXP",
    "EXPAND",
    "EXPON.DIST",
    "EXPONDIST",
    "F.DIST",
    "F.DIST.RT",
    "F.INV",
    "F.INV.RT",
    "F.TEST",
    "FACT",
    "FACTDOUBLE",
    "FALSE",
    "FDIST",
    "FILTER",
    "FIND",
    "FINDB",
    "FINV",
    "FISHER",
    "FISHERINV",
    "FIXED",
    "FLOOR",
    "FLOOR.MATH",
    "FLOOR.PRECISE",
    "FORECAST",
    "FORECAST.LINEAR",
    "FORMULATEXT",
    "FREQUENCY",
    "FTEST",
    "FV",
    "FVSCHEDULE",
    "GAMMA",
    "GAMMA.DIST",
    "GAMMA.INV",
    "GAMMADIST",
    "GAMMAINV",
    "GAMMALN",
    "GAMMALN.PRECISE",
    "GAUSS",
    "GCD",
    "GEOMEAN",
    "GESTEP",
    "GETPIVOTDATA",
    "GROWTH",
    "HARMEAN",
    "HEX2BIN",
    "HEX2DEC",
    "HEX2OCT",
    "HLOOKUP",
    "HOUR",
    "HSTACK",
    "HYPERLINK",
    "HYPGEOM.DIST",
    "HYPGEOMDIST",
    "IF",
    "IFERROR",
    "IFNA",
    "IFS",
    "IMABS",
    "IMAGINARY",
    "IMARGUMENT",
    "IMCONJUGATE",
    "IMCOS",
    "IMCOSH",
    "IMCOT",
    "IMCSC",
    "IMCSCH",
    "IMDIV",
    "IMEXP",
    "IMLN",
    "IMLOG10",
    "IMLOG2",
    "IMPOWER",
    "IMPRODUCT",
    "IMREAL",
    "IMSEC",
    "IMSECH",
    "IMSIN",
    "IMSINH",
    "IMSQRT",
    "IMSUB",
    "IMSUM",
    "IMTAN",
    "INDEX",
    "INDIRECT",
    "INT",
    "INTERCEPT",
    "INTRATE",
    "IPMT",
    "IRR",
    "ISBLANK",
    "ISERR",
    "ISERROR",
    "ISEVEN",
    "ISFORMULA",
    "ISLOGICAL",
    "ISNA",
    "ISNONTEXT",
    "ISNUMBER",
    "ISO.CEILING",
    "ISODD",
    "ISOWEEKNUM",
    "ISPMT",
    "ISREF",
    "ISTEXT",
    "KURT",
    "LARGE",
    "LCM",
    "LEFT",
    "LEFTB",
    "LEN",
    "LENB",
    "LET",
    "LINEST",
    "LN",
    "LOG",
    "LOG10",
    "LOGEST",
    "LOGINV",
    "LOGNORM.DIST",
    "LOGNORM.INV",
    "LOGNORMDIST",
    "LOOKUP",
    "LOWER",
    "MAKEARRAY",
    "MAP",
    "MATCH",
    "MAX",
    "MAXA",
    "MAXIFS",
    "MDURATION",
    "MEDIAN",
    "MID",
    "MIDB",
    "MIN",
    "MINA",
    "MINIFS",
    "MINUTE",
    "MIRR",
    "MOD",
    "MODE",
    "MODE.MULT",
    "MODE.SNGL",
    "MONTH",
    "MROUND",
    "MULTINOMIAL",
    "N",
    "NA",
    "NEGBINOM.DIST",
    "NEGBINOMDIST",
    "NETWORKDAYS",
    "NETWORKDAYS.INTL",
    "NOMINAL",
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
    "NUMBERSTRING",
    "NUMBERVALUE",
    "OCT2BIN",
    "OCT2DEC",
    "OCT2HEX",
    "ODD",
    "ODDFPRICE",
    "ODDFYIELD",
    "ODDLPRICE",
    "ODDLYIELD",
    "OFFSET",
    "OR",
    "PDURATION",
    "PEARSON",
    "PERCENTILE",
    "PERCENTILE.EXC",
    "PERCENTILE.INC",
    "PERCENTRANK",
    "PERCENTRANK.EXC",
    "PERCENTRANK.INC",
    "PERMUT",
    "PERMUTATIONA",
    "PHI",
    "PI",
    "PMT",
    "POISSON",
    "POISSON.DIST",
    "POWER",
    "PPMT",
    "PRICE",
    "PRICEDISC",
    "PRICEMAT",
    "PROB",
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
    "RANK.AVG",
    "RANK.EQ",
    "RATE",
    "RECEIVED",
    "REDUCE",
    "REPLACE",
    "REPLACEB",
    "REPT",
    "RIGHT",
    "RIGHTB",
    "ROMAN",
    "ROUND",
    "ROUNDDOWN",
    "ROUNDUP",
    "ROW",
    "ROWS",
    "RRI",
    "RSQ",
    "SCAN",
    "SEARCH",
    "SEARCHB",
    "SEC",
    "SECH",
    "SECOND",
    "SEQUENCE",
    "SERIESSUM",
    "SHEET",
    "SHEETS",
    "SIGN",
    "SIN",
    "SINGLE",
    "SINH",
    "SKEW",
    "SKEW.P",
    "SLN",
    "SLOPE",
    "SMALL",
    "SORT",
    "SORTBY",
    "SQRT",
    "SQRTPI",
    "STANDARDIZE",
    "STDEV",
    "STDEV.P",
    "STDEV.S",
    "STDEVA",
    "STDEVP",
    "STDEVPA",
    "STEYX",
    "STRIP_UNIT",
    "SUBSTITUTE",
    "SUBTOTAL",
    "SUM",
    "SUMIF",
    "SUMIFS",
    "SUMPRODUCT",
    "SUMSQ",
    "SUMX2MY2",
    "SUMX2PY2",
    "SUMXMY2",
    "SWITCH",
    "SYD",
    "T",
    "T.DIST",
    "T.DIST.2T",
    "T.DIST.RT",
    "T.INV",
    "T.INV.2T",
    "T.TEST",
    "TAKE",
    "TAN",
    "TANH",
    "TBILLEQ",
    "TBILLPRICE",
    "TBILLYIELD",
    "TDIST",
    "TEXT",
    "TEXTAFTER",
    "TEXTBEFORE",
    "TEXTJOIN",
    "TEXTSPLIT",
    "TIME",
    "TIMEVALUE",
    "TINV",
    "TOCOL",
    "TODAY",
    "TOROW",
    "TRANSPOSE",
    "TREND",
    "TRIM",
    "TRIMMEAN",
    "TRUE",
    "TRUNC",
    "TTEST",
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
    "VARA",
    "VARP",
    "VARPA",
    "VDB",
    "VLOOKUP",
    "VSTACK",
    "WEEKDAY",
    "WEEKNUM",
    "WEIBULL",
    "WEIBULL.DIST",
    "WORKDAY",
    "WORKDAY.INTL",
    "WRAPCOLS",
    "WRAPROWS",
    "XIRR",
    "XLOOKUP",
    "XMATCH",
    "XNPV",
    "XOR",
    "YEAR",
    "YEARFRAC",
    "YIELD",
    "YIELDDISC",
    "YIELDMAT",
    "Z.TEST",
    "ZTEST",
];

/// Fewest arguments of the functions whose bodies read their arguments by position; fewer give
/// `#VALUE!` (Excel refuses such a formula).
fn min_args(name: &str) -> usize {
    match name {
        "REPLACE" => 4,
        "BINOM.DIST" | "DATE" | "DATEDIF" | "MID" | "NORM.DIST" | "NORM.INV" | "NORMDIST" | "NORMINV" | "STANDARDIZE" | "SUBSTITUTE" | "TIME" => 3,
        "ATAN2" | "CHISQ.DIST" | "COMBIN" | "CONVERT_UNIT" | "DAYS" | "EDATE" | "EOMONTH" | "EXACT" | "EXPON.DIST" | "FIND" | "MOD" | "MROUND" | "PERMUT"
        | "POISSON.DIST" | "POWER" | "QUOTIENT" | "REPT" | "SEARCH" | "T.DIST" | "T.DIST.2T" | "T.INV" | "T.INV.2T" | "TEXT" | "TEXTAFTER" | "TEXTBEFORE" => 2,
        "ABS" | "ACOS" | "ACOSH" | "ASIN" | "ASINH" | "ATAN" | "ATANH" | "CEILING" | "CEILING.MATH" | "CEILING.PRECISE" | "FLOOR.PRECISE" | "ISO.CEILING"
        | "CHAR" | "CODE" | "COS" | "COSH" | "DATEVALUE" | "DAY" | "DEGREES" | "EVEN" | "EXP" | "FACT" | "FLOOR" | "FLOOR.MATH" | "HOUR" | "INT" | "ISEVEN"
        | "ISODD" | "LEFT" | "LEN" | "LN" | "LOG" | "LOG10" | "LOWER" | "MINUTE" | "MONTH" | "N" | "NORM.S.DIST" | "NORM.S.INV" | "NORMSDIST" | "NORMSINV"
        | "ODD" | "PROPER" | "RADIANS" | "RIGHT" | "ROUND" | "ROUNDDOWN" | "ROUNDUP" | "SECOND" | "SIGN" | "SIN" | "SINH" | "SQRT" | "STRIP_UNIT" | "T"
        | "TAN" | "TANH" | "TIMEVALUE" | "TRIM" | "TRUNC" | "UNICHAR" | "UNICODE" | "UNIT" | "UPPER" | "VALUE" | "WEEKDAY" | "XIRR" | "YEAR" => 1,
        _ => 0,
    }
}

/// Whether a function belongs to the program itself and not to a package.
pub fn is_core(name: &str) -> bool {
    let up = name.to_uppercase();
    matches!(up.as_str(), "LAMBDA" | "WASM" | "NORMDIST" | "NORMSDIST" | "NORMINV" | "NORMSINV" | "AVG" | "CONVERT_FX")
        || up.starts_with("WASM.")
        || NAMES.contains(&up.as_str())
}

/// Functions of Excel's former Analysis ToolPak. They refuse logical values, and a required argument
/// left empty is `#N/A`.
fn is_analysis(name: &str) -> bool {
    super::functions_finance::is_analysis(name)
        || super::functions_eng::is_analysis(name)
        || matches!(
            name,
            "ISEVEN"
                | "ISODD"
                | "EDATE"
                | "EOMONTH"
                | "WEEKNUM"
                | "YEARFRAC"
                | "QUOTIENT"
                | "GCD"
                | "LCM"
                | "MROUND"
                | "DELTA"
                | "GESTEP"
                | "WORKDAY"
                | "NETWORKDAYS"
                | "EFFECT"
                | "NOMINAL"
                | "RANDBETWEEN"
                | "ERF"
                | "ERFC"
                | "ERF.PRECISE"
                | "ERFC.PRECISE"
                | "FACTDOUBLE"
                | "SQRTPI"
                | "SERIESSUM"
                | "MULTINOMIAL"
                | "CUMIPMT"
                | "CUMPRINC"
                | "FVSCHEDULE"
                | "XNPV"
                | "XIRR"
                | "BIN2DEC"
                | "BIN2HEX"
                | "BIN2OCT"
                | "DEC2BIN"
                | "DEC2HEX"
                | "DEC2OCT"
                | "HEX2BIN"
                | "HEX2DEC"
                | "HEX2OCT"
                | "OCT2BIN"
                | "OCT2DEC"
                | "OCT2HEX"
        )
}

/// The arguments of such a function, evaluated once.
fn analysis_args(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Result<Vec<Expr>, ErrorCode> {
    let required = min_args(name).max(super::functions_more::fewest(name));
    super::functions_more::trimmed(a, required)
        .iter()
        .enumerate()
        .map(|(i, e)| {
            if matches!(e, Expr::Missing) {
                return match (name, i) {
                    ("ACCRINT", 4) | ("ACCRINTM", 3) => Ok(Expr::Lit(Value::int(1000))),
                    _ if i < required => Err(ErrorCode::NA),
                    _ => Ok(e.clone()),
                };
            }
            match ev.eval(e) {
                // the last argument of ACCRINT is a yes or no
                Value::Bool(_) if name != "ACCRINT" || i < 7 => Err(ErrorCode::Value),
                // whether an empty or a text argument is a cell matters to some
                Value::Empty | Value::Text(_) if is_reference(e) || matches!(e, Expr::Name(_)) => Ok(e.clone()),
                v => Ok(Expr::Lit(v)),
            }
        })
        .collect()
}

pub fn call(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    if a.len() < min_args(name) {
        return Some(Value::err(ErrorCode::Value));
    }
    let plain;
    let a = if is_analysis(name) {
        match analysis_args(ev, name, a) {
            Ok(x) => {
                plain = x;
                &plain[..]
            }
            Err(e) => return Some(Value::Error(e)),
        }
    } else {
        a
    };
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
            ev.lift(a, &move |v| Ok(Value::Bool((to_number(&v[0])?.trunc() % 2.0 != 0.0) == odd)))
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
        "T" => ev.lift(a, &|v| {
            Ok(match &v[0] {
                Value::Error(e) => return Err(*e),
                x @ Value::Text(_) => x.clone(),
                _ => Value::text(""),
            })
        }),
        "ROW" | "COLUMN" => w(f_row_col(ev, a, name == "ROW")),
        "ROWS" | "COLUMNS" => w((|| {
            // whole columns and rows count all of them, not only the used ones
            if let Some(Expr::Ref(r)) = a.first() {
                if name == "ROWS" && r.whole_col {
                    ev.rect(r)?;
                    return Ok(Value::int(super::rewrite::LAST_ROW as i64 + 1));
                }
                if name == "COLUMNS" && r.start.col == 0 && r.end.is_some_and(|e| e.col == super::rewrite::LAST_COL) {
                    ev.rect(r)?;
                    return Ok(Value::int(i64::from(super::rewrite::LAST_COL) + 1));
                }
            }
            let size = match a.first().and_then(|e| ev.as_ref(e)) {
                Some(r) => r.map(|r| (r.rows() as i64, i64::from(r.cols())))?,
                None => match a.first().map(|e| ev.eval(e)) {
                    Some(Value::Array(m)) => (m.rows as i64, m.cols as i64),
                    Some(Value::Error(e)) => return Err(e),
                    _ => return Err(ErrorCode::Value),
                },
            };
            Ok(Value::int(if name == "ROWS" { size.0 } else { size.1 }))
        })()),
        // ---- aggregates ----
        "SUM" => w(sum(ev, a)),
        "AVERAGE" | "AVG" => w(average(ev, a)),
        "CONVERT_FX" => w(f_convert_fx(ev, a)),
        "AVERAGEA" => w(stat_list(ev, a, mean)),
        "STDEVA" => w(stat_list(ev, a, |x| var(x, true).map(f64::sqrt))),
        "STDEVPA" => w(stat_list(ev, a, |x| var(x, false).map(f64::sqrt))),
        "VARA" => w(stat_list(ev, a, |x| var(x, true))),
        "VARPA" => w(stat_list(ev, a, |x| var(x, false))),
        "MIN" | "MAX" => w(minmax(ev, a, name == "MAX")),
        "MINA" | "MAXA" => w(stat_list(
            ev,
            a,
            if name == "MAXA" {
                |x: &[f64]| Ok(x.iter().copied().fold(f64::NEG_INFINITY, f64::max).max(if x.is_empty() { 0.0 } else { f64::NEG_INFINITY }))
            } else {
                |x: &[f64]| Ok(if x.is_empty() { 0.0 } else { x.iter().copied().fold(f64::INFINITY, f64::min) })
            },
        )),
        "COUNT" => w(count(ev, a)),
        "COUNTA" => w(counta(ev, a)),
        "COUNTBLANK" => w(a.first().ok_or(ErrorCode::Value).and_then(|e| {
            let arr = ev.cells(e)?;
            let blank = |v: &&Value| v.is_empty() || matches!(v, Value::Text(s) if s.is_empty());
            Ok(Value::int((arr.data.iter().filter(blank).count() + unused_cells(e, arr.rows, arr.cols)) as i64))
        })),
        "PRODUCT" => w(product(ev, a)),
        "SUMSQ" => w(stat(ev, a, |x| Ok(x.iter().map(|v| v * v).sum()))),
        "MEDIAN" => w(stat(ev, a, |x| sorted_pct(x, 0.5))),
        "MODE" | "MODE.SNGL" => w(only_numbers(ev, a).and_then(|()| stat(ev, a, mode))),
        "STDEV" | "STDEV.S" => w(stat(ev, a, |x| var(x, true).map(f64::sqrt))),
        "STDEVP" | "STDEV.P" => w(stat(ev, a, |x| var(x, false).map(f64::sqrt))),
        "VAR" | "VAR.S" => w(stat(ev, a, |x| var(x, true))),
        "VARP" | "VAR.P" => w(stat(ev, a, |x| var(x, false))),
        "DEVSQ" => w(stat(ev, a, |x| {
            let m = mean(x).map_err(|_| ErrorCode::Num)?;
            Ok(x.iter().map(|v| (v - m).powi(2)).sum())
        })),
        "AVEDEV" => w(stat(ev, a, |x| {
            let m = mean(x).map_err(|_| ErrorCode::Num)?;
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
            let s = spread_of(x, true)?;
            Ok(n / ((n - 1.0) * (n - 2.0)) * x.iter().map(|v| ((v - m) / s).powi(3)).sum::<f64>())
        })),
        "SKEW.P" => w(stat(ev, a, |x| {
            if x.len() < 3 {
                return Err(ErrorCode::DivZero);
            }
            let m = mean(x)?;
            let s = spread_of(x, false)?;
            Ok(x.iter().map(|v| ((v - m) / s).powi(3)).sum::<f64>() / x.len() as f64)
        })),
        "KURT" => w(stat(ev, a, |x| {
            let n = x.len() as f64;
            if n < 4.0 {
                return Err(ErrorCode::DivZero);
            }
            let m = mean(x)?;
            let s = spread_of(x, true)?;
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
            let (t, df) = (to_number(&v[0])?, freedom(&v[1])?);
            let cum = v.get(2).map_or(Ok(true), |c| c.truthy())?;
            if df < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(if cum { special::t_cdf(t, df) } else { special::t_pdf(t, df) })
        }),
        "T.DIST.2T" => ev.lift(a, &|v| {
            let (t, df) = (to_number(&v[0])?, freedom(&v[1])?);
            if t < 0.0 || df < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(2.0 * special::t_cdf(-t, df))
        }),
        "T.INV" => ev.lift(a, &|v| {
            let (p, df) = (to_number(&v[0])?, freedom(&v[1])?);
            if !(p > 0.0 && p < 1.0) || df < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(special::t_inv(p, df))
        }),
        "T.INV.2T" => ev.lift(a, &|v| {
            let (p, df) = (to_number(&v[0])?, freedom(&v[1])?);
            if !(p > 0.0 && p < 2.0) || df < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(special::t_inv(1.0 - p / 2.0, df))
        }),
        "CHISQ.DIST" => ev.lift(a, &|v| {
            let (x, k) = (to_number(&v[0])?, freedom(&v[1])?);
            let cum = v.get(2).map_or(Ok(true), |c| c.truthy())?;
            if x < 0.0 || k < 1.0 {
                return Err(ErrorCode::Num);
            }
            num(if cum { special::chi2_cdf(x, k) } else { special::ln_gamma(k / 2.0).neg_exp_pdf(x, k) })
        }),
        "BINOM.DIST" => ev.lift(a, &|v| {
            let (k, n, p) = (to_number(&v[0])?.floor(), to_number(&v[1])?.floor(), to_number(&v[2])?);
            let cum = v.get(3).map_or(Ok(false), |c| c.truthy())?;
            if k < 0.0 || k > n || n > 2_147_483_647.0 || !(0.0..=1.0).contains(&p) {
                return Err(ErrorCode::Num);
            }
            // 0 * ln 0 is 0 here, so p = 0 and p = 1 are ordinary cases
            let part = |k: f64, q: f64| if k == 0.0 { 0.0 } else { k * q.ln() };
            let pmf = |i: f64| (ln_comb(n, i) + part(i, p) + part(n - i, 1.0 - p)).exp();
            num(if cum { (0..=k as i64).map(|i| pmf(i as f64)).sum::<f64>().min(1.0) } else { pmf(k) })
        }),
        "POISSON.DIST" => ev.lift(a, &|v| {
            let (k, l) = (to_number(&v[0])?.floor(), to_number(&v[1])?);
            let cum = v.get(2).map_or(Ok(false), |c| c.truthy())?;
            if k < 0.0 || l < 0.0 {
                return Err(ErrorCode::Num);
            }
            if l == 0.0 {
                return Ok(Value::int(i64::from(cum || k == 0.0)));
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
            if b == 1.0 {
                return Err(ErrorCode::DivZero);
            }
            if b <= 0.0 {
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
            let turns = matches!(name, "SIN" | "COS" | "TAN");
            ev.lift(a, &move |v| {
                let x = to_number(&v[0])?;
                // no digit of the angle within a turn is left beyond 2^27, where Excel stops too
                if turns && x.abs() >= 134_217_728.0 {
                    return Err(ErrorCode::Num);
                }
                num(f(x))
            })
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
            multiple(nearest(x / m).abs().mul_add(1.0 + 1e-14, 0.5).floor() * (x / m).signum(), &v[1])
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
            let p = 10f64.powi(digits.clamp(-400, 400));
            // more digits than a double holds change nothing; fewer than it has give 0
            num(if !(x * p).is_finite() {
                x
            } else if p == 0.0 {
                0.0
            } else {
                (x * p).trunc() / p
            })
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
            // the quotient has no whole digits left to take a remainder from
            if (x / d).abs() >= 9.0e15 {
                return Err(ErrorCode::Num);
            }
            num(x - d * (x / d).floor())
        }),
        "QUOTIENT" => ev.lift(a, &|v| {
            let (x, d) = (to_number(&v[0])?, to_number(&v[1])?);
            if d == 0.0 {
                return Err(ErrorCode::DivZero);
            }
            let q = (x / d).trunc();
            if q.abs() < 9.0e15 {
                return Ok(Value::int(q as i64));
            }
            num(q)
        }),
        "CEILING" | "FLOOR" => {
            let up = name == "CEILING";
            ev.lift(a, &move |v| {
                let x = to_number(&v[0])?;
                let one = Value::int(1);
                let step = v.get(1).unwrap_or(&one);
                let s = to_number(step)?;
                if x == 0.0 || (s == 0.0 && up) {
                    return Ok(Value::int(0));
                }
                if s == 0.0 {
                    return Err(ErrorCode::DivZero);
                }
                if x > 0.0 && s < 0.0 {
                    return Err(ErrorCode::Num);
                }
                // the sign of the step decides: CEILING(-2.5, -2) = -4, CEILING(-2.5, 2) = -2
                let q = nearest(x / s);
                multiple(if up { q.ceil() } else { q.floor() }, step)
            })
        }
        "CEILING.MATH" | "FLOOR.MATH" | "CEILING.PRECISE" | "ISO.CEILING" | "FLOOR.PRECISE" => {
            let a = &super::functions_more::filled(a, 1, 1);
            let up = name.contains("CEILING");
            ev.lift(a, &move |v| {
                let x = to_number(&v[0])?;
                let step = match v.get(1) {
                    None => Value::int(1),
                    Some(s) if to_number(s)? < 0.0 => ops::neg(s),
                    Some(s) => s.clone(),
                };
                let s = to_number(&step)?;
                if s == 0.0 {
                    return Ok(Value::int(0));
                }
                let away = x < 0.0 && v.get(2).map_or(Ok(0.0), to_number)? != 0.0;
                let q = nearest(x / s);
                multiple(if up != away { q.ceil() } else { q.floor() }, &step)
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
            let n = to_number(&v[0])?.floor();
            if !(0.0..=170.0).contains(&n) {
                return Err(ErrorCode::Num);
            }
            num((1..=n as u64).map(|k| k as f64).product())
        }),
        "COMBIN" | "PERMUT" => {
            let comb = name == "COMBIN";
            ev.lift(a, &move |v| {
                let (n, k) = (to_number(&v[0])?.floor(), to_number(&v[1])?.floor());
                if n < 0.0 || k < 0.0 || k > n || n > 2_147_483_647.0 {
                    return Err(ErrorCode::Num);
                }
                num(if comb { combinations(n, k) } else { permutations(n, k) })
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
            if start < 1.0 || n < 0.0 || start.max(n) > 2_147_483_647.0 {
                return Err(ErrorCode::Value);
            }
            let st = (start as usize - 1).min(s.len());
            let en = st.saturating_add(n as usize).min(s.len());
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
        "CONCAT" => w(concat_all(ev, a)),
        // cell by cell, where CONCAT joins whole ranges
        "CONCATENATE" => ev.lift(a, &|v| v.iter().map(text1).collect::<Result<String, _>>().map(Value::text)),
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
            if start < 1.0 || n < 0.0 || start.max(n) > 2_147_483_647.0 {
                return Err(ErrorCode::Value);
            }
            let st = (start as usize - 1).min(s.len());
            let en = st.saturating_add(n as usize).min(s.len());
            Ok(Value::text(format!("{}{}{}", s[..st].iter().collect::<String>(), text1(&v[3])?, s[en..].iter().collect::<String>())))
        }),
        "FIND" | "SEARCH" => {
            let ci = name == "SEARCH";
            ev.lift(a, &move |v| find_text(v, ci))
        }
        "REPT" => ev.lift(a, &|v| {
            let n = to_number(&v[1])?;
            if n < 0.0 || n > 32_767.0 {
                return Err(ErrorCode::Value);
            }
            let s = text1(&v[0])?;
            // Excel's longest cell text
            if s.chars().count() as f64 * n.trunc() > 32_767.0 {
                return Err(ErrorCode::Value);
            }
            Ok(Value::text(s.repeat(n as usize)))
        }),
        "EXACT" => ev.lift(a, &|v| Ok(Value::Bool(text1(&v[0])? == text1(&v[1])?))),
        "VALUE" => ev.lift(a, &|v| {
            let p = ops::coerce_numeric_text(&v[0]);
            match p {
                Value::Date(d) => Ok(Value::num(d.to_excel_serial())),
                p if p.is_numeric() && p.unit().is_none() => Ok(p),
                p if p.is_numeric() => Ok(text_number(&v[0].text_value()).unwrap_or(p)),
                Value::Text(s) => match text_number(&s) {
                    Some(n) => Ok(n),
                    None => Moment::parse(&s).map(|m| Value::num(m.serial())).ok_or(ErrorCode::Value),
                },
                Value::Empty => Ok(Value::int(0)),
                Value::Error(e) => Err(e),
                _ => Err(ErrorCode::Value),
            }
        }),
        "TEXT" => ev.lift(a, &|v| {
            if let Value::Error(e) = v[0] {
                return Err(e);
            }
            let pattern = text1(&v[1])?;
            // text that reads as a number or a date is formatted as one; a blank is 0
            let number = match &v[0] {
                Value::Text(_) => to_number(&v[0]).ok().map(Value::num),
                Value::Empty => Some(Value::int(0)),
                _ => None,
            };
            let x = number.as_ref().unwrap_or(&v[0]);
            if pattern.is_empty() && (x.is_numeric() || matches!(x, Value::Date(_))) {
                return Ok(Value::text(""));
            }
            super::numfmt::try_pattern(x, &super::numfmt::typed_pattern(&pattern)).map(Value::text).ok_or(ErrorCode::Value)
        }),
        "TEXTBEFORE" | "TEXTAFTER" => {
            let before = name == "TEXTBEFORE";
            ev.lift(a, &move |v| text_around(v, before))
        }
        "UNICHAR" => ev.lift(a, &|v| {
            let n = to_number(&v[0])? as u32;
            if (0xD800..0xE000).contains(&n) {
                return Err(ErrorCode::NA);
            }
            char::from_u32(n).filter(|_| n > 0).map(|c| Value::text(c.to_string())).ok_or(ErrorCode::Value)
        }),
        "UNICODE" => ev.lift(a, &|v| text1(&v[0])?.chars().next().map(|c| Value::int(c as i64)).ok_or(ErrorCode::Value)),
        // the codes of Korean Windows: CODE("가") is 45217
        "CHAR" => ev.lift(a, &|v| {
            let n = to_number(&v[0])? as u32;
            crate::codepage::char_of(n).map(|c| Value::text(c.to_string())).ok_or(ErrorCode::Value)
        }),
        "CODE" => ev.lift(a, &|v| text1(&v[0])?.chars().next().map(|c| Value::int(i64::from(crate::codepage::code_of(c)))).ok_or(ErrorCode::Value)),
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
        "TOCOL" | "TOROW" => w(to_line(ev, a, name == "TOCOL")),
        "RANDARRAY" => w(randarray(ev, a)),
        // ---- dates ----
        "TODAY" => Value::Date(ev.host.now().date_only()),
        "NOW" => Value::Date(ev.host.now()),
        "DATE" => ev.lift(a, &|v| {
            let (y, m, d) = (to_number(&v[0])?.floor(), to_number(&v[1])?.floor(), to_number(&v[2])?.floor());
            if m.abs() > 32_767.0 || y.abs() > 1e6 {
                return Err(ErrorCode::Num);
            }
            // Excel counts at most 32767 days on
            let (y, m, d) = (y as i64, m as i64, d.min(32_767.0) as i64);
            let y = if y < 1900 { y + 1900 } else { y };
            let first = IsoDate::from_ymd(y, m, 1).ok_or(ErrorCode::Num)?;
            if first.year < 1900 {
                // there is no day before 1900
                return IsoDate::from_ymd(y, m, d).filter(|d| d.year >= 1900).map(Value::Date).ok_or(ErrorCode::Num);
            }
            IsoDate::from_serial(first.serial() + d - 1).map(Value::Date).ok_or(ErrorCode::Num)
        }),
        "YEAR" => ev.lift(a, &|v| to_date(&v[0]).map(|d| Value::int(d.year as i64))),
        "MONTH" => ev.lift(a, &|v| to_date(&v[0]).map(|d| Value::int(d.month as i64))),
        "DAY" => ev.lift(a, &|v| to_date(&v[0]).map(|d| Value::int(d.day as i64))),
        "HOUR" | "MINUTE" | "SECOND" => {
            let which = name.to_string();
            ev.lift(a, &move |v| {
                let secs = match &v[0] {
                    Value::Date(d) => d.secs.max(0) as i64,
                    other => {
                        // text reads as a time, a date (midnight) or a serial number
                        let read = if let Value::Text(s) = other { read_date(s).map(|d| f64::from(d.secs.max(0)) / 86_400.0) } else { None };
                        let clock = if let Value::Text(s) = other { Moment::parse(s).map(|m| m.serial()) } else { None };
                        let t = match clock.or(read) {
                            Some(t) => t,
                            None => to_number(other)?,
                        };
                        if !(0.0..2_958_466.0).contains(&t) {
                            return Err(ErrorCode::Num);
                        }
                        (t.fract() * 86_400.0).round() as i64 % 86_400
                    }
                };
                Ok(Value::int(match which.as_str() {
                    "HOUR" => secs / 3600,
                    "MINUTE" => secs / 60 % 60,
                    _ => secs % 60,
                }))
            })
        }
        "TIME" => ev.lift(a, &|v| {
            let (h, m, s) = (to_number(&v[0])?.floor(), to_number(&v[1])?.floor(), to_number(&v[2])?.floor());
            let t = h * 3600.0 + m * 60.0 + s;
            if t < 0.0 || [h, m, s].iter().any(|x| *x > 32_767.0) {
                return Err(ErrorCode::Num);
            }
            num((t % 86_400.0) / 86_400.0)
        }),
        // both read a date with a time; a plain number is neither
        "TIMEVALUE" => ev.lift(a, &|v| {
            let s = text1(&v[0])?;
            let secs = match Moment::parse(&s) {
                Some(m) => m.clock.unwrap_or(0.0),
                None => f64::from(read_date(&s).ok_or(ErrorCode::Value)?.secs.max(0)),
            };
            num((secs % 86_400.0) / 86_400.0)
        }),
        "DATEVALUE" => ev.lift(a, &|v| {
            let s = text1(&v[0])?;
            match (read_date(&s), Moment::parse(&s)) {
                (Some(d), _) => Ok(Value::Date(d.date_only())),
                (None, Some(m)) => Ok(Value::int(m.serial().floor() as i64)),
                _ => Err(ErrorCode::Value),
            }
        }),
        "WEEKDAY" => ev.lift(a, &|v| {
            let d = to_date(&v[0])?;
            let t = v.get(1).map_or(Ok(1.0), to_number)? as i64;
            let iso = d.excel_weekday() as i64; // 1=Mon..7=Sun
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
                let m = to_number(&v[1])?.trunc().clamp(-1e6, 1e6) as i64;
                let total = d.year as i64 * 12 + (d.month as i64 - 1) + m;
                let (y, mo) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u8);
                if !(1..=9999).contains(&y) {
                    return Err(ErrorCode::Num);
                }
                let dim = days_in_month(y, mo);
                if d.year < 1900 {
                    return Ok(Value::Date(IsoDate::ymd(y as i32, mo, if eom { dim } else { d.day.min(dim) })));
                }
                // counted on from the first, since the day may be the 0 of 1900-01-00
                let first = IsoDate::ymd(y as i32, mo, 1).serial();
                let day = if eom { dim } else { d.day.min(dim) };
                IsoDate::from_serial(first + i64::from(day) - 1).filter(|_| y >= 1900).map(Value::Date).ok_or(ErrorCode::Num)
            })
        }
        "DAYS" => ev.lift(a, &|v| {
            // serial numbers, which count a 29 February 1900
            let day = |v: &Value| {
                Ok(match v {
                    Value::Int(..) | Value::Double(..) | Value::Decimal(..) => to_date(v).and_then(|_| to_number(v))?,
                    v => to_date(v)?.to_excel_serial(),
                }
                .floor())
            };
            num(day(&v[0])? - day(&v[1])?)
        }),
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
                if per < 1.0 || per > n.ceil() {
                    return Err(ErrorCode::Num);
                }
                let paid = principal(r, per, n, pvv, fvv, ty);
                num(if ipmt_only { pmt(r, n, pvv, fvv, ty) - paid } else { paid })
            })
        }
        "RATE" => w(rate(ev, a)),
        "NPV" => w((|| {
            let r = ev.number(a.first().ok_or(ErrorCode::Value)?)?;
            let vals = ev.numbers(&a[1..])?;
            if r == -1.0 {
                return Err(ErrorCode::DivZero);
            }
            num(vals.iter().enumerate().map(|(i, v)| v / (1.0 + r).powi(i as i32 + 1)).sum())
        })()),
        "IRR" => w((|| {
            let vals = ev.numbers(&a[..1.min(a.len())])?;
            let guess = ev.classic_or(a, 1, 0.1)?;
            if guess <= -1.0 {
                return Err(ErrorCode::Value);
            }
            irr(&vals, guess)
        })()),
        "XNPV" | "XIRR" => w(xnpv_xirr(ev, a, name == "XIRR")),
        _ => {
            return super::functions_more::call(ev, name, a)
                .or_else(|| super::functions_finance::call(ev, name, a))
                .or_else(|| super::functions_db::call(ev, name, a))
                .or_else(|| super::functions_eng::call(ev, name, a))
        }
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

/// A quotient within rounding error of a whole number is that number (6.3 / 0.1 = 63).
fn nearest(q: f64) -> f64 {
    let r = q.round();
    if r != 0.0 && (q - r).abs() <= 1e-14 * r.abs().max(1.0) * 4.0 {
        r
    } else {
        q
    }
}

/// `n` times `step`, exact when the step is.
fn multiple(n: f64, step: &Value) -> R {
    let step = step.clone().with_unit(None);
    if n.abs() < 9.0e15 && matches!(step, Value::Int(..) | Value::Decimal(..)) {
        if let v @ (Value::Int(..) | Value::Decimal(..)) = ops::mul_div(&Value::int(n as i64), &step, false) {
            return Ok(v);
        }
    }
    num(n * to_number(&step)?)
}

/// Degrees of freedom: a whole number. Beyond 10^10 Excel gives up.
pub(super) fn freedom(v: &Value) -> Result<f64, ErrorCode> {
    let k = to_number(v)?.trunc();
    if k > 1e10 {
        return Err(ErrorCode::Num);
    }
    Ok(k)
}

/// n choose k, exact while the result fits the 53 bits of a double.
pub(super) fn combinations(n: f64, k: f64) -> f64 {
    let k = k.min(n - k);
    let mut r: u128 = 1;
    for i in 0..k.min(1e6) as u128 {
        match r.checked_mul(n as u128 - i) {
            // the product of i + 1 consecutive numbers is divisible by (i + 1)!
            Some(p) => r = p / (i + 1),
            None => return ln_comb(n, k).exp(),
        }
    }
    r as f64
}

pub(super) fn permutations(n: f64, k: f64) -> f64 {
    let mut r = 1.0;
    for i in 0..k as u64 {
        r *= n - i as f64;
        if !f64::is_finite(r) {
            break;
        }
    }
    r
}

/// True for an array of more than one value.
pub(super) fn is_multi(v: &Value) -> bool {
    matches!(v, Value::Array(a) if a.data.len() > 1)
}

/// `CHOOSE({1,2}, A1:A9, C1:C9)`: the chosen columns side by side.
fn choose_many(ev: &mut Evaluator, ks: &Array, options: &[Expr]) -> R {
    let mut picked = Vec::with_capacity(ks.data.len());
    let mut cache: Vec<Option<Value>> = vec![None; options.len()];
    for k in &ks.data {
        let i = (to_number(k)? as usize).checked_sub(1).filter(|i| *i < options.len()).ok_or(ErrorCode::Value)?;
        if cache[i].is_none() {
            cache[i] = Some(ev.eval(&options[i]));
        }
        picked.push(cache[i].clone().unwrap_or_default());
    }
    let size = |f: fn(&Array) -> usize| picked.iter().map(|v| if let Value::Array(a) = v { f(a) } else { 1 }).max().unwrap_or(1);
    let (rows, cols) = (ks.rows.max(size(|a| a.rows)), ks.cols.max(size(|a| a.cols)));
    let mut data = Vec::with_capacity(rows * cols);
    for r in 0..rows {
        for c in 0..cols {
            let (kr, kc) = (if ks.rows == 1 { 0 } else { r }, if ks.cols == 1 { 0 } else { c });
            if kr >= ks.rows || kc >= ks.cols {
                data.push(Value::err(ErrorCode::NA));
                continue;
            }
            data.push(match &picked[kr * ks.cols + kc] {
                Value::Array(a) => {
                    let (ar, ac) = (if a.rows == 1 { 0 } else { r }, if a.cols == 1 { 0 } else { c });
                    if ar < a.rows && ac < a.cols {
                        a.at(ar, ac).clone()
                    } else {
                        Value::err(ErrorCode::NA)
                    }
                }
                v => v.clone(),
            });
        }
    }
    Ok(Value::array(Array::new(rows, cols, data)))
}

/// Number written the way people type it: `1,234.5`, `₩1,000`, `(500)`, `12%`, `1.5e3`.
pub(super) fn text_number(s: &str) -> Option<Value> {
    let s = crate::date::half_width(s);
    let mut t = s.trim();
    let mut neg = false;
    if let Some(inner) = t.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        neg = true;
        t = inner.trim();
    }
    let mut percent = 0;
    while let Some(x) = t.strip_suffix('%') {
        percent += 1;
        t = x.trim_end();
    }
    if let Some(x) = t.strip_prefix('%').filter(|_| percent == 0) {
        percent = 1;
        t = x.trim_start();
    }
    if percent > 1 {
        return None;
    }
    const MONEY: [char; 6] = ['$', '₩', '￦', '€', '£', '¥'];
    // the sign stands before or after the currency
    let mut money = false;
    for _ in 0..2 {
        if let Some(x) = t.strip_prefix(MONEY).filter(|_| !money) {
            money = true;
            t = x.trim_start();
        }
        if let Some(x) = t.strip_prefix(['-', '+']) {
            neg ^= t.starts_with('-');
            t = x.trim_start();
            if x.starts_with(['-', '+']) {
                return None;
            }
        }
    }
    // "1 1/2" is one and a half
    if let Some((whole, part)) = t.split_once(' ') {
        let n = |x: &str| x.trim().parse::<u32>().ok().filter(|_| x.trim().bytes().all(|b| b.is_ascii_digit())).map(f64::from);
        if let Some((above, below)) = part.split_once('/') {
            let v = n(whole)? + n(above)? / n(below).filter(|d| *d > 0.0)?;
            return Some(Value::num(if neg { -v } else { v } / 100f64.powi(percent)));
        }
    }
    let t = t.strip_suffix('원').unwrap_or(t).trim();
    let (int, rest) = t.split_at(t.find(['.', 'e', 'E']).unwrap_or(t.len()));
    if int.contains(',') {
        let groups: Vec<&str> = int.split(',').collect();
        if groups[0].is_empty() || groups[1..].iter().any(|g| g.len() < 3) {
            return None;
        }
    }
    let plain = format!("{}{rest}", int.replace(',', ""));
    if !plain.starts_with(|c: char| c.is_ascii_digit() || c == '.') || !plain.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')) {
        return None;
    }
    let mut v = super::parser::number_literal(&plain)?;
    // too small for a double, which Excel leaves as text
    let mantissa = plain.split(['e', 'E']).next().unwrap_or("");
    if v.as_f64() == Some(0.0) && mantissa.contains(|c: char| matches!(c, '1'..='9')) {
        return None;
    }
    if neg {
        v = ops::neg(&v);
    }
    for _ in 0..percent {
        v = ops::percent(&v);
    }
    Some(v)
}

/// `TEXTBEFORE` / `TEXTAFTER(text, delimiter, [instance], [ignore case], [match end], [if not found])`
fn text_around(v: &[Value], before: bool) -> R {
    let (s, d) = (text1(&v[0])?, text1(&v[1])?);
    let given = |i: usize| v.get(i).filter(|x| !x.is_empty());
    let inst = given(2).map_or(Ok(1.0), to_number)?.trunc();
    let ignore_case = given(3).map_or(Ok(false), Value::truthy)?;
    let match_end = given(4).map_or(Ok(false), Value::truthy)?;
    if inst == 0.0 {
        return Err(ErrorCode::Value);
    }
    let text: Vec<char> = s.chars().collect();
    let delim: Vec<char> = d.chars().collect();
    let eq = |a: char, b: char| a == b || (ignore_case && a.to_lowercase().eq(b.to_lowercase()));
    let mut hits: Vec<(usize, usize)> = Vec::new();
    if delim.is_empty() {
        hits.push(if inst > 0.0 { (0, 0) } else { (text.len(), text.len()) });
    } else {
        let mut i = 0;
        while i + delim.len() <= text.len() {
            if text[i..i + delim.len()].iter().zip(&delim).all(|(a, b)| eq(*a, *b)) {
                hits.push((i, i + delim.len()));
                i += delim.len();
            } else {
                i += 1;
            }
        }
        if match_end {
            if inst > 0.0 {
                hits.push((text.len(), text.len()));
            } else {
                hits.insert(0, (0, 0));
            }
        }
    }
    let k = inst.abs() as usize;
    let hit = if inst > 0.0 { hits.get(k - 1) } else { hits.len().checked_sub(k).and_then(|j| hits.get(j)) };
    match hit {
        Some(&(a, b)) => Ok(Value::text(if before { &text[..a] } else { &text[b..] }.iter().collect::<String>())),
        None => given(5).cloned().ok_or(ErrorCode::NA),
    }
}

/// `TOCOL` / `TOROW(array, [ignore: 1 blanks, 2 errors, 3 both], [scan by column])`
fn to_line(ev: &mut Evaluator, a: &[Expr], column: bool) -> R {
    arity(a, 1, 3)?;
    let m = ev_array1(ev, a)?;
    let ignore = ev.int_or(a, 1, 0)?;
    let by_col = ev.bool_or(a, 2, false)?;
    if !(0..=3).contains(&ignore) {
        return Err(ErrorCode::Value);
    }
    let src = if by_col { transpose(&m).data } else { m.data.clone() };
    let d: Vec<Value> = src.into_iter().filter(|v| !((ignore & 1 != 0 && v.is_empty()) || (ignore & 2 != 0 && v.is_error()))).collect();
    if d.is_empty() {
        return Err(ErrorCode::Calc);
    }
    let n = d.len();
    Ok(Value::array(if column { Array::new(n, 1, d) } else { Array::new(1, n, d) }))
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

pub(crate) fn round_fn(v: &Value, digits: i32, mode: &str) -> R {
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
    let p = 10f64.powi(digits.clamp(-400, 400));
    let scaled = x * p;
    if !scaled.is_finite() || p == 0.0 {
        return Ok(Value::Double(if p == 0.0 { 0.0 } else { x }, v.unit_ref()));
    }
    // Correct binary representation drift (2.675 -> 2.68 like Excel)
    let tiny = scaled != 0.0 && scaled.abs() < 0.5;
    let scaled = if !tiny && (scaled - scaled.round()).abs() < 1e-9 * scaled.abs().max(1.0) { scaled.round() } else { scaled };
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
    for (k, pair) in a.chunks(2).enumerate() {
        let c = ev.eval(&pair[0]);
        if is_multi(&c) {
            // element by element from the first array condition on
            let mut vals = vec![c, ev.eval(&pair[1])];
            vals.extend(a[2 * k + 2..].iter().map(|e| ev.eval(e)));
            return Ok(lift_values(&vals, &|v| {
                for p in v.chunks(2) {
                    if p[0].truthy()? {
                        return Ok(p[1].clone());
                    }
                }
                Err(ErrorCode::NA)
            }));
        }
        if c.scalar().truthy()? {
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

/// Whether an argument is a cell reference (text and logicals in referenced cells are skipped by
/// aggregates, typed ones are converted).
pub(super) fn is_reference(e: &Expr) -> bool {
    matches!(e, Expr::Ref(_) | Expr::Spill(_) | Expr::Struct(_))
        || matches!(e, Expr::Call(n, _) if matches!(n.as_str(), "OFFSET" | "INDIRECT" | "INDEX" | RANGE | INTERSECT))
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
            // a referenced cell that is empty or holds text does not take part (Excel)
            Value::Empty | Value::Text(_) if is_reference(e) => {}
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
    let same = |x: &Value, c: &Value| {
        compare(x, c) == Ok(Ordering::Equal) && (std::mem::discriminant(x) == std::mem::discriminant(c) || (x.is_numeric() && c.is_numeric()))
    };
    let x = ev.eval(&a[0]);
    let pairs = &a[1..];
    if is_multi(&x) {
        let mut vals = vec![x];
        vals.extend(pairs.iter().map(|e| ev.eval(e)));
        return Ok(lift_values(&vals, &|v| {
            if let Value::Error(e) = v[0] {
                return Err(e);
            }
            let rest = &v[1..];
            for p in rest.chunks_exact(2) {
                if same(&v[0], &p[0]) {
                    return Ok(p[1].clone());
                }
            }
            if rest.len() % 2 == 1 {
                return Ok(rest[rest.len() - 1].clone());
            }
            Err(ErrorCode::NA)
        }));
    }
    let x = x.scalar();
    if let Value::Error(e) = x {
        return Err(e);
    }
    let mut i = 0;
    while i + 1 < pairs.len() {
        let c = ev.scalar(&pairs[i]);
        if same(&x, &c) {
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
    let k = ev.eval(&a[0]);
    if let (true, Value::Array(ks)) = (is_multi(&k), &k) {
        return choose_many(ev, ks, &a[1..]);
    }
    let k = to_number(&k.scalar())? as usize;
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
        let b = ev.bound(&pair[1]);
        ev.bind(n, b);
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
        Some(e) => {
            let rect = ev.as_ref(e).ok_or(ErrorCode::Value)??;
            let (first, n) = if row { (rect.r0, rect.rows()) } else { (u64::from(rect.c0), u64::from(rect.cols())) };
            if n > MAX_RANGE_CELLS {
                return Err(ErrorCode::Num);
            }
            let v: Vec<Value> = (first..first + n).map(|i| Value::int(i as i64 + 1)).collect();
            Ok(match v.as_slice() {
                [one] => one.clone(),
                _ if row => Value::array(Array::column(v)),
                _ => Value::array(Array::new(1, v.len(), v)),
            })
        }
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
    let mut acc = if first.is_percent() { first.clone() } else { ops::add_sub(&Value::int(0), first, false) };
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
        v if s.is_percent() => Ok(v.with_unit(s.unit_ref())),
        v => Ok(v),
    }
}

fn minmax(ev: &mut Evaluator, a: &[Expr], max: bool) -> R {
    let (vals, dates) = ev.aggregate_values_dates(a)?;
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
    let best = best.unwrap_or(Value::int(0));
    if dates {
        // the latest of a column of dates is a date
        return Ok(best.as_f64().and_then(IsoDate::from_excel_serial).map_or(best, Value::Date));
    }
    Ok(best)
}

fn count(ev: &mut Evaluator, a: &[Expr]) -> R {
    let mut n = 0;
    for e in a {
        match ev.eval(e) {
            // `COUNT(,3)` counts the omitted argument, a 0
            Value::Empty if matches!(e, Expr::Missing) => n += 1,
            Value::Array(arr) => n += arr.data.iter().filter(|v| v.is_numeric() || matches!(v, Value::Date(_))).count(),
            v if v.is_numeric() || matches!(v, Value::Date(_)) => n += 1,
            ref t @ Value::Text(_) if !is_reference(e) && to_number(t).is_ok() => n += 1,
            Value::Bool(_) if !is_reference(e) => n += 1,
            _ => {}
        }
    }
    Ok(Value::int(n as i64))
}

fn counta(ev: &mut Evaluator, a: &[Expr]) -> R {
    let mut n = 0;
    for e in a {
        match ev.eval(e) {
            Value::Array(arr) => n += arr.data.iter().filter(|v| !v.is_empty()).count(),
            Value::Empty if is_reference(e) => {}
            _ => n += 1,
        }
    }
    Ok(Value::int(n as i64))
}

fn product(ev: &mut Evaluator, a: &[Expr]) -> R {
    let given: Vec<Expr> = a.iter().filter(|e| !matches!(e, Expr::Missing)).cloned().collect();
    let vals = ev.aggregate_values(&given, false)?;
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
fn stat_list(ev: &mut Evaluator, a: &[Expr], f: fn(&[f64]) -> Result<f64, ErrorCode>) -> R {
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
            // one referenced cell counts like a range
            Value::Empty if !matches!(e, Expr::Missing) => {}
            Value::Text(_) if is_reference(e) || matches!(e, Expr::Name(_)) => x.push(0.0),
            v => x.push(to_number(&v)?),
        }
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

/// The standard deviation, which must not be 0.
fn spread_of(x: &[f64], sample: bool) -> Result<f64, ErrorCode> {
    let s = var(x, sample)?.sqrt();
    if s > 0.0 {
        Ok(s)
    } else {
        Err(ErrorCode::DivZero)
    }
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
            Ok(k) => {
                if large {
                    k.ceil() as usize
                } else {
                    k as usize
                }
            }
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
        let q = p.floor();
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
    let asc = ev.classic_bool(a, 2, false)?;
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
                v if v.is_numeric() => v.clone(),
                Value::Date(d) => Value::num(d.to_excel_serial()),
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
    let mut areas = Vec::with_capacity(inputs.len());
    for input in inputs {
        match ev.areas(input) {
            Some(list) => areas.extend(list?),
            None => areas.push(input.clone()),
        }
    }
    let mut filtered = Vec::with_capacity(args.len());
    for input in &areas {
        let rect = ev.as_ref(input).transpose()?;
        let include = |v: &Value| !skip_errors || !matches!(v, Value::Error(_));
        if let Some(rect) = rect {
            if rect.rows() * u64::from(rect.cols()) > MAX_RANGE_CELLS {
                return Err(ErrorCode::Num);
            }
            let mut values = Vec::new();
            let hidden = ev.host.rows_hidden(&rect.sheet, rect.r0, rect.r1, skip_hidden);
            for row in rect.r0..=rect.r1 {
                if hidden.contains(&row) {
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
    if !parameter.is_empty() && filtered.len() > 1 {
        // LARGE, PERCENTILE... take one list
        let mut all = Vec::new();
        for e in &filtered {
            match ev.eval(e) {
                Value::Array(m) => all.extend(m.data.iter().cloned()),
                v => all.push(v),
            }
        }
        filtered = vec![Expr::Lit(Value::array(Array::column(all)))];
    }
    filtered.extend_from_slice(parameter);
    call(ev, name, &filtered).ok_or(ErrorCode::Value).and_then(|v| if let Value::Error(e) = v { Err(e) } else { Ok(v) })
}

pub(super) fn two_series(ev: &mut Evaluator, a: &[Expr]) -> Result<(Vec<f64>, Vec<f64>), ErrorCode> {
    arity(a, 2, 2)?;
    if a.contains(&Expr::Missing) {
        return Err(ErrorCode::Value);
    }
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
        if let (Some(u), Some(v)) = (ops::order_number(p), ops::order_number(q)) {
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
        return if name == "COVARIANCE.P" { Ok(Value::int(0)) } else { Err(ErrorCode::DivZero) };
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
        "RSQ" => {
            if sxx == 0.0 || syy == 0.0 {
                return Err(ErrorCode::DivZero);
            }
            (sxy * sxy) / (sxx * syy)
        }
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
    /// a criterion of a formula, with Excel's rules and without `a|b`
    formula: bool,
}

const COMPARISONS: [&str; 6] = ["<=", ">=", "<>", "<", ">", "="];

/// The number, date, logical value or error that the text after the operator of a criterion stands
/// for: `1,000`, `₩1,000`, `(5)`, `1/31`, `12:00`.
pub(crate) fn criterion_operand(rest: &str) -> Value {
    match crate::value::parse_input(rest.trim()) {
        Value::Text(_) | Value::Empty => {}
        v => return v,
    }
    let read = text_number(rest).or_else(|| Moment::parse(rest).map(|m| Value::num(m.serial())));
    read.or_else(|| read_date(rest).map(Value::Date)).unwrap_or_else(|| Value::text(rest))
}

impl Criterion {
    pub fn new(v: &Value) -> Criterion {
        let text = match v {
            Value::Text(s) => s.clone(),
            other => {
                return Criterion { alts: vec![(Ordering::Equal, false, other.clone())], ops: vec!["="], formula: false };
            }
        };
        let parts: Vec<&str> = if text.contains('|') { text.split('|').collect() } else { vec![text.as_str()] };
        let mut alts = Vec::new();
        let mut opsv = Vec::new();
        for p in parts {
            let (op, rest) = COMPARISONS.iter().find_map(|o| p.strip_prefix(o).map(|r| (*o, r))).unwrap_or(("=", p));
            let operand = match crate::value::parse_input(rest) {
                Value::Text(_) | Value::Empty => criterion_operand(rest),
                other => other,
            };
            // `1,500` or `2026/1/1` is the value, and a text written so
            if op == "=" && !operand.is_text() {
                alts.push((Ordering::Equal, false, Value::text(rest)));
                opsv.push(op);
            }
            alts.push((Ordering::Equal, false, operand));
            opsv.push(op);
        }
        Criterion { alts, ops: opsv, formula: false }
    }

    /// The criterion of COUNTIF, SUMIFS and the like.
    pub fn formula(v: &Value) -> Criterion {
        let (op, operand) = match v {
            Value::Text(s) => match COMPARISONS.iter().find_map(|o| s.strip_prefix(o).map(|r| (*o, r))) {
                Some((op, "")) => (op, Value::Empty),
                Some((op, rest)) => (op, criterion_operand(rest)),
                None if s.is_empty() => ("=", Value::text("")),
                None => ("=", criterion_operand(s)),
            },
            v => ("=", v.clone()),
        };
        Criterion { alts: vec![(Ordering::Equal, false, operand)], ops: vec![op], formula: true }
    }

    pub fn matches(&self, v: &Value) -> bool {
        self.alts.iter().zip(&self.ops).any(|((_, _, operand), op)| match v {
            _ if self.formula => formula_criterion(op, operand, v),
            // a filter in Excel for "is not 1500" keeps the text "1500"
            Value::Text(_) if *op == "<>" && !operand.is_text() => true,
            _ => criterion_match(op, operand, v),
        })
    }
}

/// Whether a cell meets a criterion of a formula. `operand` is Empty for a bare operator (`"="`: cells
/// with nothing in them) and `""` for an empty criterion (also cells holding an empty text).
fn formula_criterion(op: &str, operand: &Value, v: &Value) -> bool {
    let equal = match operand {
        Value::Empty => v.is_empty(),
        Value::Text(s) if s.is_empty() => v.is_empty() || matches!(v, Value::Text(t) if t.is_empty()),
        Value::Text(s) => match v {
            // `~` escapes only where there is a wildcard
            Value::Text(t) if s.contains(['*', '?']) => wildcard_match(t, s),
            Value::Text(t) => cmp_text(t, s) == Ordering::Equal,
            _ => false,
        },
        Value::Error(e) => matches!(v, Value::Error(x) if x == e),
        // "1" typed as text counts as the number 1, except for `<>`
        _ => match v {
            Value::Text(_) if op == "=" && lookup_kind(operand) == Some(0) => matches!(criterion_operand(&v.text_value()), n if values_equal(&n, operand)),
            _ => values_equal(v, operand),
        },
    };
    match op {
        "=" => equal,
        "<>" => !equal,
        _ if lookup_kind(v).is_none() || lookup_kind(v) != lookup_kind(operand) => false,
        _ => match compare(v, operand) {
            Ok(o) => match op {
                "<" => o == Ordering::Less,
                "<=" => o != Ordering::Greater,
                ">" => o == Ordering::Greater,
                _ => o != Ordering::Less,
            },
            Err(_) => false,
        },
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

/// FIND, and SEARCH with `ci`: text, text to look in, first character.
pub(super) fn find_text(v: &[Value], ci: bool) -> R {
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
}

fn wildcard_prefix(text: &str, pat: &str) -> bool {
    wildcard_match(text, &format!("{pat}*"))
}

pub(super) fn criterion_match(op: &str, operand: &Value, v: &Value) -> bool {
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
            // "1" typed as text counts as the number 1 for equality, as in Excel
            if let (Value::Text(t), true, "=" | "<>") = (v, operand.is_numeric(), op) {
                let n = ops::coerce_numeric_text(&Value::text(t.trim()));
                if n.is_numeric() {
                    return (compare(&n, operand) == Ok(Ordering::Equal)) == (op == "=");
                }
            }
            if let (Value::Error(x), Value::Error(y)) = (v, operand) {
                return (x == y) == (op == "=");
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

/// Runs a conditional aggregate once per criterion: `COUNTIF(A1:A9, D1:D3)` spills three counts.
fn each_criterion(ev: &mut Evaluator, crits: &[&Expr], f: &dyn Fn(&[Criterion]) -> R) -> R {
    let vals: Vec<Value> = crits.iter().map(|e| ev.eval(e)).collect();
    // an empty criterion cell stands for 0
    let one = |v: &Value| Criterion::formula(&if v.is_empty() { Value::int(0) } else { v.clone() });
    if vals.iter().any(is_multi) {
        return Ok(lift_values(&vals, &|v| f(&v.iter().map(one).collect::<Vec<_>>())));
    }
    f(&vals.into_iter().map(|v| one(&v.scalar())).collect::<Vec<_>>())
}

/// Numbers and dates as the conditional aggregates add them up.
fn agg_number(v: &Value) -> Option<Value> {
    match v {
        Value::Date(d) => Some(Value::num(d.to_excel_serial())),
        v if v.is_numeric() => Some(v.clone()),
        _ => None,
    }
}

fn sumif(ev: &mut Evaluator, a: &[Expr], avg: bool) -> R {
    arity(a, 2, 3)?;
    let range = ev.cells(&a[0])?;
    let sum_range = match a.get(2) {
        None | Some(Expr::Missing) => range.clone(),
        Some(e) => match ev.as_ref(e) {
            // the sum range starts at the given cell and takes the size of the criteria range
            Some(Ok(mut r)) if !matches!(e, Expr::Ref(r) if r.whole_col) => {
                let (r1, c1) = (r.r0 + (range.rows as u64).max(1) - 1, r.c0 + (range.cols as u32).max(1) - 1);
                if (r1, c1) != (r.r1, r.c1) {
                    (r.r1, r.c1) = (r1, c1);
                    ev.note_dynamic(&r)?;
                }
                match ev.read_rect(&r) {
                    Value::Array(x) => x,
                    Value::Error(x) => return Err(x),
                    v => Arc::new(Array::new(1, 1, vec![v])),
                }
            }
            Some(Err(x)) => return Err(x),
            _ => ev.array(e)?,
        },
    };
    each_criterion(ev, &[&a[1]], &|crit| {
        let mut vals = Vec::new();
        for (i, v) in range.data.iter().enumerate() {
            if !crit[0].matches(v) {
                continue;
            }
            let (r, c) = (i / range.cols, i % range.cols);
            if r < sum_range.rows && c < sum_range.cols {
                let s = sum_range.at(r, c);
                if let Value::Error(e) = s {
                    return Err(*e);
                }
                vals.extend(agg_number(s));
            }
        }
        finish_agg(vals, if avg { "AVERAGE" } else { "SUM" })
    })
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

/// The ranges and criteria of `COUNTIFS`-style argument pairs.
struct Criteria<'e> {
    ranges: Vec<Arc<Array>>,
    crits: Vec<&'e Expr>,
    rows: usize,
    cols: usize,
}

impl Criteria<'_> {
    /// Whole columns of different sheets may differ in used length; the missing cells are blank.
    fn matches(&self, crits: &[Criterion], i: usize) -> bool {
        self.ranges.iter().zip(crits).all(|(r, c)| c.matches(r.data.get(i).unwrap_or(&Value::Empty)))
    }
}

fn criteria<'e>(ev: &mut Evaluator, pairs: &'e [Expr], target: Option<(&Expr, &Array)>) -> Result<Criteria<'e>, ErrorCode> {
    if pairs.is_empty() || !pairs.len().is_multiple_of(2) {
        return Err(ErrorCode::Value);
    }
    let whole = |e: &Expr| matches!(e, Expr::Ref(r) if r.whole_col) || matches!(e, Expr::Struct(_));
    let mut out = Criteria { ranges: Vec::new(), crits: Vec::new(), rows: 0, cols: 0 };
    let mut all_whole = true;
    let mut dims = Vec::new();
    if let Some((e, arr)) = target {
        all_whole &= whole(e);
        dims.push((arr.rows, arr.cols));
    }
    for pair in pairs.chunks(2) {
        let range = ev.cells(&pair[0])?;
        all_whole &= whole(&pair[0]);
        dims.push((range.rows, range.cols));
        out.ranges.push(range);
        out.crits.push(&pair[1]);
    }
    if dims.iter().any(|d| d.1 != dims[0].1 || (d.0 != dims[0].0 && !all_whole)) {
        return Err(ErrorCode::Value);
    }
    out.rows = dims.iter().map(|d| d.0).max().unwrap_or(0);
    out.cols = dims[0].1;
    Ok(out)
}

/// Cells of a whole column below the used rows, up to the last row of Excel.
fn unused_cells(e: &Expr, rows: usize, cols: usize) -> usize {
    match e {
        Expr::Ref(r) if r.whole_col => 1_048_576usize.saturating_sub(rows) * cols,
        _ => 0,
    }
}

fn countifs(ev: &mut Evaluator, a: &[Expr]) -> R {
    let c = criteria(ev, a, None)?;
    let crits = c.crits.clone();
    // the cells of whole columns below the used rows are blank and can match too
    let unused = unused_cells(&a[0], c.rows, c.cols);
    each_criterion(ev, &crits, &|cr| {
        let below = if cr.iter().all(|x| x.matches(&Value::Empty)) { unused } else { 0 };
        Ok(Value::int(((0..c.rows * c.cols).filter(|i| c.matches(cr, *i)).count() + below) as i64))
    })
}

fn ifs_agg(ev: &mut Evaluator, a: &[Expr], name: &str) -> R {
    if a.len() < 3 {
        return Err(ErrorCode::Value);
    }
    let target = ev.array(&a[0])?;
    let c = criteria(ev, &a[1..], Some((&a[0], &target)))?;
    let crits = c.crits.clone();
    each_criterion(ev, &crits, &|cr| {
        let mut vals = Vec::new();
        let mut dates = true;
        for (i, v) in target.data.iter().enumerate() {
            if !c.matches(cr, i) {
                continue;
            }
            if let Value::Error(e) = v {
                return Err(*e);
            }
            if let Some(n) = agg_number(v) {
                dates &= matches!(v, Value::Date(_));
                vals.push(n);
            }
        }
        let extreme = matches!(name, "MAXIFS" | "MINIFS");
        let dates = dates && extreme && !vals.is_empty();
        let r = finish_agg(
            vals,
            match name {
                "SUMIFS" => "SUM",
                "AVERAGEIFS" => "AVERAGE",
                "MAXIFS" => "MAX",
                _ => "MIN",
            },
        )?;
        Ok(if dates { r.as_f64().and_then(IsoDate::from_excel_serial).map_or(r, Value::Date) } else { r })
    })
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

/// What Excel makes of text typed into a cell that is no number as it stands: the number behind
/// `1,000`, `₩1,000`, `(1,000)`, `1e-5`, `1 1/2`, `12:30` or `2026-1-5`, and the number format that
/// shows it as it was typed. `None` when it stays text, as codes (`007`), days without a year (`1-5`,
/// `1/3`) and ratios (`1:2`) do.
pub fn read_typed(text: &str) -> Option<(String, String)> {
    let half = crate::date::half_width(text);
    let t = half.trim();
    if !t.contains(|c: char| c.is_ascii_digit()) || t.starts_with(['=', '\'', '@']) || !matches!(crate::value::parse_input(text), Value::Text(_)) {
        return None;
    }
    let mut pieces = t.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty());
    let first = pieces.next()?;
    if first.len() == 4 && pieces.clone().count() >= 2 && t.starts_with(first) {
        let korean = t.contains('년');
        if let Some(Value::Date(d)) = text_date(t).filter(|_| korean || t[4..].starts_with(['-', '/'])) {
            let clock = if d.has_time() { " h:mm" } else { "" };
            return Some((d.to_string(), if korean { format!("yyyy\"년\" m\"월\" d\"일\"{clock}") } else { String::new() }));
        }
    }
    if let Some((hour, rest)) = t.split_once(':') {
        let minutes = rest.bytes().take_while(u8::is_ascii_digit).count();
        if minutes != 2 || hour.is_empty() || !hour.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let v = text_date(t)?;
        let share = v.as_f64().filter(|_| !matches!(v, Value::Date(_)))?;
        let half_day = t.ends_with(['m', 'M']);
        let format = match (rest.contains(':'), rest.contains('.')) {
            _ if share >= 1.0 => "[h]:mm:ss",
            (true, true) => "mm:ss.0",
            (true, false) if half_day => "h:mm:ss AM/PM",
            (true, false) => "h:mm:ss",
            _ if half_day => "h:mm AM/PM",
            _ => "h:mm",
        };
        return Some((format!("{share}"), format.into()));
    }
    if (first.len() > 1 && first.starts_with('0')) || t.ends_with('원') {
        return None;
    }
    let v = text_number(t)?;
    let decimals = if t.contains('.') { ".00" } else { "" };
    let format = if let Some(symbol) = t.chars().find(|c| "₩￦$€£¥".contains(*c)) {
        format!("{}#,##0{decimals}", if symbol == '￦' { '₩' } else { symbol })
    } else if t.contains('%') {
        format!("0{decimals}%")
    } else if t.contains(['e', 'E']) {
        "0.00E+00".into()
    } else if let Some((_, below)) = t.split_once('/') {
        if below.trim().len() > 1 { "# ??/??" } else { "# ?/?" }.into()
    } else if t.contains(',') {
        format!("#,##0{decimals}")
    } else {
        String::new()
    };
    let raw = match v {
        Value::Double(d, _) => format!("{d}"),
        v => v.storage_string(),
    };
    crate::value::parse_input(&raw).is_numeric().then_some((raw, format))
}

/// A date, or a time of day as its share of a day, written as text.
pub(super) fn text_date(s: &str) -> Option<Value> {
    let m = Moment::parse(s)?;
    Some(match (m.date, m.clock) {
        (Some(d), None) => Value::Date(d),
        (Some(d), Some(t)) => Value::Date(IsoDate::from_days_secs(d.to_days(), t.round() as i64)),
        (None, t) => Value::num(t.unwrap_or(0.0) / 86_400.0),
    })
}

/// The date a function is asked to read: also `2026.1.31`, which calculations refuse as Excel does.
pub(super) fn read_date(s: &str) -> Option<IsoDate> {
    IsoDate::parse_loose(s).or_else(|| IsoDate::parse_typed(s))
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

/// 0 number, 1 text, 2 logical; lookups never match across kinds. Blanks and errors have none.
fn lookup_kind(v: &Value) -> Option<u8> {
    match v {
        Value::Int(..) | Value::Double(..) | Value::Decimal(..) | Value::Date(_) => Some(0),
        Value::Text(_) => Some(1),
        Value::Bool(_) => Some(2),
        _ => None,
    }
}

/// Largest item <= key in ascending data: Excel's binary search over all the cells, whose answer on
/// unsorted data people know too. Blanks, errors and values of another kind are stepped over.
pub(super) fn lookup_approx(key: &Value, items: &[&Value]) -> Option<usize> {
    let zero = Value::int(0);
    let key = if key.is_empty() { &zero } else { key };
    let kind = lookup_kind(key)?;
    let (mut lo, mut hi) = (0, items.len());
    let mut best = None;
    while lo < hi {
        let mid = (lo + hi - 1) / 2;
        let Some(p) = (mid..hi).find(|&p| lookup_kind(items[p]) == Some(kind)) else {
            hi = mid;
            continue;
        };
        match compare(items[p], key) {
            Ok(Ordering::Less) => {
                best = Some(p);
                lo = p + 1;
            }
            Ok(Ordering::Equal) => {
                // the last of a run of equal cells
                let same = |q: &usize| lookup_kind(items[*q]) == Some(kind) && compare(items[*q], key) == Ok(Ordering::Equal);
                return (p..items.len()).take_while(same).last();
            }
            _ => hi = p,
        }
    }
    best
}

/// A lookup value: a blank cell stands for 0, and never finds a blank.
fn lookup_key(v: Value) -> Result<Value, ErrorCode> {
    match v {
        Value::Error(e) => Err(e),
        Value::Empty => Ok(Value::int(0)),
        v => Ok(v),
    }
}

fn vhlookup(ev: &mut Evaluator, a: &[Expr], vertical: bool) -> R {
    arity(a, 3, 4)?;
    let key = lookup_key(ev.scalar(&a[0]))?;
    let table = ev.array(&a[1])?;
    let idx = ev.int_arg(&a[2])?;
    let approx = ev.classic_bool(a, 3, true)?;
    let n = if vertical { table.cols } else { table.rows } as i64;
    let len = if vertical { table.rows } else { table.cols };
    let items: Vec<&Value> = (0..len).map(|i| if vertical { table.at(i, 0) } else { table.at(0, i) }).collect();
    let hit = if approx { lookup_approx(&key, &items) } else { lookup_exact(&key, &items, true) }.ok_or(ErrorCode::NA)?;
    // a key that is not there comes before a wrong column
    if idx < 1 {
        return Err(ErrorCode::Value);
    }
    if idx > n {
        return Err(ErrorCode::Ref);
    }
    let k = idx as usize - 1;
    Ok(if vertical { table.at(hit, k).clone() } else { table.at(k, hit).clone() })
}

fn f_match(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let key = lookup_key(ev.scalar(&a[0]))?;
    let arr = ev.array(&a[1])?;
    if arr.rows != 1 && arr.cols != 1 {
        return Err(ErrorCode::NA);
    }
    // only the sign of the match type counts
    let kind = ev.classic_or(a, 2, 1.0)?;
    let items: Vec<&Value> = arr.data.iter().collect();
    let hit = if kind == 0.0 {
        lookup_exact(&key, &items, true)
    } else if kind > 0.0 {
        lookup_approx(&key, &items)
    } else {
        // descending: up to the first item below the key, or the first equal to it
        let mut best = None;
        for (i, v) in items.iter().enumerate().filter(|(_, v)| lookup_kind(v) == lookup_kind(&key)) {
            match compare(v, &key) {
                Ok(Ordering::Less) => break,
                Ok(Ordering::Equal) => {
                    best = Some(i);
                    break;
                }
                Ok(_) => best = Some(i),
                Err(_) => {}
            }
        }
        best
    };
    hit.map(|i| Value::int(i as i64 + 1)).ok_or(ErrorCode::NA)
}

fn f_index(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let arr = ev.array(&a[0])?;
    let (rows, cols) = (ev.eval(&a[1]), a.get(2).map(|e| ev.eval(e)));
    if is_multi(&rows) || cols.as_ref().is_some_and(is_multi) {
        // INDEX(range, SEQUENCE(3)): one value per position
        let line = cols.is_none() && arr.rows == 1;
        let args = [rows, cols.unwrap_or(Value::int(1))];
        return Ok(lift_values(&args, &|v| {
            let (r, c) = (to_number(&v[0])?.trunc(), to_number(&v[1])?.trunc());
            let (r, c) = if line { (1.0, r) } else { (r, c) };
            if r < 1.0 || c < 1.0 || r > arr.rows as f64 || c > arr.cols as f64 {
                return Err(ErrorCode::Ref);
            }
            Ok(arr.at(r as usize - 1, c as usize - 1).clone())
        }));
    }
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

/// Position XLOOKUP and XMATCH find: `mode` 0 exact, 2 wildcards, -1/1 exact or the next smaller
/// or larger item; a negative `search` starts at the end.
pub(super) fn xfind(key: &Value, items: &[&Value], mode: i64, search: i64) -> Result<Option<usize>, ErrorCode> {
    if let Value::Error(e) = key {
        return Err(*e);
    }
    if !(-1..=2).contains(&mode) || !matches!(search, -2 | -1 | 1 | 2) {
        return Err(ErrorCode::Value);
    }
    let same = |v: &Value| match (key, v) {
        (Value::Text(p), Value::Text(t)) if mode == 2 => wildcard_match(t, p),
        _ => values_equal(key, v),
    };
    let exact = if search < 0 { items.iter().rposition(|v| same(v)) } else { items.iter().position(|v| same(v)) };
    if exact.is_some() || mode == 0 || mode == 2 {
        return Ok(exact);
    }
    let mut best: Option<usize> = None;
    let mut consider = |i: usize| {
        let v = items[i];
        if lookup_kind(v) != lookup_kind(key) {
            return;
        }
        let side = if mode == -1 { Ordering::Less } else { Ordering::Greater };
        if compare(v, key) == Ok(side) && best.is_none_or(|b| compare(v, items[b]) == Ok(side.reverse())) {
            best = Some(i);
        }
    };
    if search < 0 {
        (0..items.len()).rev().for_each(&mut consider);
    } else {
        (0..items.len()).for_each(&mut consider);
    }
    Ok(best)
}

/// Where each value of a lookup range stands, for a formula that looks up many keys at once.
/// Finds what `values_equal` finds; keys it cannot answer are searched one by one.
struct ExactIndex<'a> {
    items: &'a [&'a Value],
    text: HashMap<String, (usize, usize)>,
    /// by the number both sides are compared as; several exact decimals can share one
    number: HashMap<u64, Vec<usize>>,
    blank: Option<(usize, usize)>,
}

impl<'a> ExactIndex<'a> {
    /// None when an index is not worth it or units need converting.
    fn new(items: &'a [&'a Value], keys: usize) -> Option<ExactIndex<'a>> {
        if keys < 8 || items.len() < 32 {
            return None;
        }
        let mut ix = ExactIndex { items, text: HashMap::new(), number: HashMap::new(), blank: None };
        for (i, v) in items.iter().enumerate() {
            match v {
                Value::Text(t) => ix.text.entry(t.to_lowercase()).or_insert((i, i)).1 = i,
                Value::Empty => ix.blank.get_or_insert((i, i)).1 = i,
                v if lookup_kind(v) == Some(0) => ix.number.entry(Self::number_key(v)?).or_default().push(i),
                _ => {}
            }
        }
        Some(ix)
    }

    fn number_key(v: &Value) -> Option<u64> {
        let x = ops::order_number(v).filter(|x| (v.unit().is_none() || v.is_percent()) && !x.is_nan())?;
        // 0 and -0 are the same number
        Some((x + 0.0).to_bits())
    }

    fn find(&self, key: &Value, last: bool) -> Option<usize> {
        let pick = |p: (usize, usize)| if last { p.1 } else { p.0 };
        let same = |i: &&usize| values_equal(key, self.items[**i]);
        match key {
            Value::Text(t) => self.text.get(&t.to_lowercase()).copied().map(pick),
            Value::Empty => self.blank.map(pick),
            k => match Self::number_key(k).filter(|_| lookup_kind(k) == Some(0)) {
                Some(x) => {
                    let list = self.number.get(&x)?;
                    if last { list.iter().rev().find(same) } else { list.iter().find(same) }.copied()
                }
                None if last => self.items.iter().rposition(|v| values_equal(key, v)),
                None => self.items.iter().position(|v| values_equal(key, v)),
            },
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
    let index = match &keyv {
        Value::Array(keys) if mode == 0 && matches!(search, -2 | -1 | 1 | 2) => ExactIndex::new(&items, keys.data.len()),
        _ => None,
    };
    let one = |key: &Value| -> Value {
        let found = match (&index, key) {
            (Some(ix), k) if !k.is_error() => Ok(ix.find(k, search < 0)),
            _ => xfind(key, &items, mode, search),
        };
        let hit = match found {
            Ok(h) => h,
            Err(e) => return Value::Error(e),
        };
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
    if r < 1 || c < 1 || r.saturating_mul(c) > 4_000_000 {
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

/// A total order for sorting: numbers, text, logicals, errors; blanks always come last (Excel).
/// Incomparable values (unit mismatches) compare by plain number so the order stays consistent.
fn sort_order(x: &Value, y: &Value, desc: bool) -> Ordering {
    let rank = |v: &Value| match v {
        Value::Empty => 4,
        Value::Error(_) => 3,
        v => lookup_kind(v).unwrap_or(3),
    };
    let (rx, ry) = (rank(x), rank(y));
    if rx == 4 || ry == 4 {
        return rx.cmp(&ry);
    }
    let o = rx.cmp(&ry).then_with(|| match (x, y) {
        (Value::Error(_), _) => Ordering::Equal,
        _ if rx == 0 => {
            // unit-aware when both convert, exact when both are exact
            let same_unit = x.unit() == y.unit();
            match (x, y) {
                (Value::Int(..) | Value::Decimal(..), Value::Int(..) | Value::Decimal(..)) if same_unit => compare(x, y).unwrap_or(Ordering::Equal),
                _ => sort_number(x).total_cmp(&sort_number(y)),
            }
        }
        _ => compare(x, y).unwrap_or(Ordering::Equal),
    });
    if desc {
        o.reverse()
    } else {
        o
    }
}

/// Number in the base unit of its dimension.
fn sort_number(v: &Value) -> f64 {
    let x = ops::order_number(v).unwrap_or(0.0);
    let x = x * v.unit().map_or(1.0, crate::unit::Unit::base_factor);
    // -0.0 and 0.0 are the same value
    if x == 0.0 {
        0.0
    } else {
        x
    }
}

fn sort_rows(rows: &mut [Vec<Value>], keys: &[(usize, bool)]) {
    rows.sort_by(|x, y| keys.iter().map(|&(k, desc)| sort_order(&x[k], &y[k], desc)).find(|o| o.is_ne()).unwrap_or(Ordering::Equal));
}

/// Whole numbers of an argument that may be an array (`SORT(x, {1,2}, {1,-1})`).
fn int_list(ev: &mut Evaluator, a: &[Expr], i: usize, default: i64) -> Result<Vec<i64>, ErrorCode> {
    match a.get(i) {
        None | Some(Expr::Missing) => Ok(vec![default]),
        Some(e) => ev.array(e)?.data.iter().map(|v| Ok(to_number(v)?.trunc() as i64)).collect(),
    }
}

fn sort(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 1, 4)?;
    let arr = ev.array(&a[0])?;
    let idx = int_list(ev, a, 1, 1)?;
    let order = int_list(ev, a, 2, 1)?;
    let by_col = ev.bool_or(a, 3, false)?;
    let t = if by_col { transpose(&arr) } else { (*arr).clone() };
    if idx.iter().any(|i| *i < 1 || *i as usize > t.cols) || order.iter().any(|o| *o != 1 && *o != -1) || (order.len() != 1 && order.len() != idx.len()) {
        return Err(ErrorCode::Value);
    }
    let keys: Vec<(usize, bool)> = idx.iter().enumerate().map(|(k, i)| (*i as usize - 1, order[if order.len() == 1 { 0 } else { k }] == -1)).collect();
    let mut rows: Vec<Vec<Value>> = (0..t.rows).map(|r| t.row(r).to_vec()).collect();
    sort_rows(&mut rows, &keys);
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
        let ord = ev.int_or(a, i + 1, 1)?;
        if ord != 1 && ord != -1 {
            return Err(ErrorCode::Value);
        }
        keys.push((k, ord == -1));
        i += 2;
    }
    // a row of keys sorts the columns, a column of keys the rows
    let by_col = keys.iter().all(|(k, _)| k.rows == 1 && k.cols == arr.cols) && !(arr.cols == 1 && arr.rows == 1);
    let t = if by_col { transpose(&arr) } else { (*arr).clone() };
    if keys.iter().any(|(k, _)| k.data.len() != t.rows || (k.rows != 1 && k.cols != 1)) {
        return Err(ErrorCode::Value);
    }
    let mut idx: Vec<usize> = (0..t.rows).collect();
    idx.sort_by(|&x, &y| keys.iter().map(|(k, desc)| sort_order(&k.data[x], &k.data[y], *desc)).find(|o| o.is_ne()).unwrap_or(Ordering::Equal));
    let out = Array::from_rows(idx.iter().map(|&r| t.row(r).to_vec()).collect());
    Ok(Value::array(if by_col { transpose(&out) } else { out }))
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
    // rows that may be equal share a bucket; `same` decides inside it
    let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
    let mut found: Vec<(usize, usize)> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let slot = buckets.entry(r.iter().map(match_key).collect::<Vec<_>>().join("\u{1}")).or_default();
        match slot.iter().find(|&&k| same(&rows[found[k].0], r)) {
            Some(&k) => found[k].1 += 1,
            None => {
                slot.push(found.len());
                found.push((i, 1));
            }
        }
    }
    let out: Vec<Vec<Value>> = found.into_iter().filter(|(_, n)| !once || *n == 1).map(|(i, _)| rows[i].clone()).collect();
    if out.is_empty() {
        return Err(ErrorCode::Calc);
    }
    let res = Array::from_rows(out);
    Ok(Value::array(if by_col { transpose(&res) } else { res }))
}

/// Text that is equal for values `values_equal` treats as equal.
fn match_key(v: &Value) -> String {
    match v {
        Value::Text(s) => format!("t{}", s.to_lowercase()),
        Value::Bool(b) => format!("b{b}"),
        Value::Empty => "e".into(),
        v => match lookup_kind(v) {
            // ten digits: values a hair apart may share a bucket, equal ones always do
            Some(0) => format!("n{:.9e}", sort_number(v)),
            _ => "x".into(),
        },
    }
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
    if r < 1 || c < 1 || r.saturating_mul(c) > 4_000_000 || hi < lo {
        return Err(ErrorCode::Value);
    }
    let data = (0..r * c)
        .map(|_| if int { Value::int((lo.ceil() + (rand01() * (hi.floor() - lo.ceil() + 1.0)).floor()) as i64) } else { Value::num(lo + rand01() * (hi - lo)) })
        .collect();
    Ok(Value::array(Array::new(r as usize, c as usize, data)))
}

/// MODE takes arrays: a single value that is no number is an error.
pub(super) fn only_numbers(ev: &mut Evaluator, a: &[Expr]) -> Result<(), ErrorCode> {
    for e in a {
        match ev.eval(e) {
            Value::Array(_) | Value::Date(_) => {}
            Value::Error(x) => return Err(x),
            v if v.is_numeric() => {}
            _ => return Err(ErrorCode::Value),
        }
    }
    Ok(())
}

/// Numbers of GCD, LCM and MULTINOMIAL: text in a cell counts when it reads as a number and is an
/// error otherwise.
pub(super) fn strict_numbers(ev: &mut Evaluator, a: &[Expr]) -> Result<Vec<f64>, ErrorCode> {
    let mut out = Vec::new();
    for e in a {
        let v = ev.eval(e);
        let items = if let Value::Array(m) = &v { &m.data[..] } else { std::slice::from_ref(&v) };
        for v in items {
            match v {
                Value::Empty => {}
                Value::Bool(_) => return Err(ErrorCode::Value),
                v => out.push(to_number(v)?),
            }
        }
    }
    Ok(out)
}

fn gcd_lcm(ev: &mut Evaluator, a: &[Expr], gcd: bool) -> R {
    let x = strict_numbers(ev, a)?;
    if x.iter().any(|v| *v < 0.0 || *v >= 9_007_199_254_740_992.0) {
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
            (acc / g(acc, v)).checked_mul(v).ok_or(ErrorCode::Num)?
        };
    }
    i64::try_from(acc).map(Value::int).map_err(|_| ErrorCode::Num)
}

// ---- dates -----------------------------------------------------------------------------------

fn datedif(s: IsoDate, e: IsoDate, unit: &str) -> R {
    let (s, e) = (s.date_only(), e.date_only());
    if e < s {
        return Err(ErrorCode::Num);
    }
    let months = (e.year - s.year) as i64 * 12 + e.month as i64 - s.month as i64 - i64::from(e.day < s.day);
    Ok(Value::int(match unit.to_ascii_uppercase().as_str() {
        "D" => s.days_until(&e),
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
            // Excel moves the end into the year after the start, but takes the length of the month
            // before the end from the end's own year
            let year = s.year as i64 + i64::from((e.month, e.day) < (s.month, s.day));
            let end = IsoDate::from_ymd(year, e.month as i64, 1).ok_or(ErrorCode::Num)?.to_days() + e.day as i64 - 1;
            let february = if e.month == 3 && e.day < s.day { days_in_month(e.year as i64, 2) as i64 - days_in_month(year, 2) as i64 } else { 0 };
            end - s.to_days() + february
        }
        _ => return Err(ErrorCode::Num),
    }))
}

pub(super) fn holidays(ev: &mut Evaluator, a: &[Expr], i: usize) -> Result<Vec<i64>, ErrorCode> {
    match a.get(i) {
        None | Some(Expr::Missing) => Ok(Vec::new()),
        Some(e) => {
            let arr = ev.array(e)?;
            arr.data.iter().filter(|v| !v.is_empty()).map(|v| to_date(v).map(|d| d.serial())).collect()
        }
    }
}

/// Weekday (1 = Monday) of a serial number of whole days.
pub(super) fn weekday_of(serial: i64) -> usize {
    ((serial + 5).rem_euclid(7) + 1) as usize
}

fn networkdays(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let s = to_date(&ev.scalar(&a[0]))?.serial();
    let e = to_date(&ev.scalar(&a[1]))?.serial();
    let hol = holidays(ev, a, 2)?;
    let (lo, hi, sign) = if s <= e { (s, e, 1) } else { (e, s, -1) };
    if hi - lo > 4_000_000 {
        return Err(ErrorCode::Num);
    }
    let n = (lo..=hi).filter(|d| weekday_of(*d) <= 5 && !hol.contains(d)).count() as i64;
    Ok(Value::int(sign * n))
}

fn workday(ev: &mut Evaluator, a: &[Expr]) -> R {
    arity(a, 2, 3)?;
    let from = to_date(&ev.scalar(&a[0]))?;
    let mut d = from.serial();
    let n = ev.number(&a[1])?.floor();
    if n.abs() > 4_000_000.0 {
        return Err(ErrorCode::Num);
    }
    let n = n as i64;
    let hol = holidays(ev, a, 2)?;
    let step = if n >= 0 { 1 } else { -1 };
    let mut left = n.abs();
    while left > 0 {
        d += step;
        if weekday_of(d) <= 5 && !hol.contains(&d) {
            left -= 1;
        }
    }
    serial_day(d, &from)
}

/// A date counted from another one; before 1900 only where that one was too.
pub(super) fn serial_day(d: i64, from: &IsoDate) -> R {
    if from.year < 1900 && d < 0 {
        return Ok(Value::Date(IsoDate::from_days(IsoDate::ymd(1899, 12, 30).to_days() + d)));
    }
    IsoDate::from_serial(d).map(Value::Date).ok_or(ErrorCode::Num)
}

// ---- finance ---------------------------------------------------------------------------------

/// The part of payment number `k` that pays off the loan.
pub(super) fn principal(r: f64, k: f64, n: f64, pv: f64, fv: f64, ty: f64) -> f64 {
    if r == 0.0 {
        return -(pv + fv) / n;
    }
    if ty == 1.0 && k == 1.0 {
        return pmt(r, n, pv, fv, ty);
    }
    if r <= -1.0 {
        return f64::NAN;
    }
    let ln = r.ln_1p();
    r * (pv + fv) * ((k - 1.0 - n) * ln).exp() / (-n * ln).exp_m1() / (1.0 + r * ty)
}

pub fn pmt(r: f64, n: f64, pv: f64, fv: f64, ty: f64) -> f64 {
    if r == 0.0 {
        return -(pv + fv) / n;
    }
    if r <= -1.0 {
        return f64::NAN;
    }
    // with (1 + r)^-n, which neither overflows for long terms nor loses digits for small rates
    let g = -n * r.ln_1p();
    -(r * (pv + fv * g.exp())) / ((1.0 + r * ty) * -g.exp_m1())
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
    let g = n * r.ln_1p();
    let (f, less) = if r > -1.0 { (g.exp(), g.exp_m1()) } else { ((1.0 + r).powf(n), (1.0 + r).powf(n) - 1.0) };
    -(pv * f + p * (1.0 + r * ty) * less / r)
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
    if n <= 0.0 {
        return Err(ErrorCode::Num);
    }
    let fvv = ev.number_or(a, 3, 0.0)?;
    let ty = if ev.number_or(a, 4, 0.0)? != 0.0 { 1.0 } else { 0.0 };
    let mut r = ev.classic_or(a, 5, 0.1)?;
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
        // nothing is left at -100 %, whatever was paid
        if r < -0.999_999 {
            break;
        }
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
    // a start too far off: the crossing nearest to the guess
    let guess = ev.classic_or(a, 5, 0.1)?;
    let steps: Vec<f64> = (1..=400).map(|i| -1.0 + 1.03f64.powi(i - 230)).collect();
    let mut found: Option<f64> = None;
    for w in steps.windows(2) {
        let (y0, y1) = (f(w[0]), f(w[1]));
        if y0.is_finite() && y1.is_finite() && (y0 > 0.0) != (y1 > 0.0) {
            if let Ok(x) = super::math::brent(f, w[0], w[1], 1e-15) {
                if found.is_none_or(|b| (x - guess).abs() < (b - guess).abs()) {
                    found = Some(x);
                }
            }
        }
    }
    found.map(Value::num).ok_or(ErrorCode::Num)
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
    let dates: Vec<i64> = ev.array(dates_e)?.data.iter().map(|v| to_date(v).map(|d| d.serial())).collect::<Result<_, _>>()?;
    if vals.len() != dates.len() || vals.is_empty() {
        return Err(ErrorCode::Num);
    }
    let d0 = dates[0];
    let f = |r: f64| vals.iter().zip(&dates).map(|(v, d)| v / (1.0 + r).powf((d - d0) as f64 / 365.0)).sum::<f64>();
    if !irr_mode {
        let r = ev.number(extra.ok_or(ErrorCode::Value)?)?;
        if r <= 0.0 {
            return Err(ErrorCode::Num);
        }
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
