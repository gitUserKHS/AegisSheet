//! Dates and lengths of time. A `datetime` array holds MATLAB's serial day numbers (1 January of
//! year 0 is day 1), a `duration` holds days and a calendar duration whole months; all three are
//! matrices of their own class, so indexing, joining and sorting work as for numbers.

use crate::ops::broadcast_dims;
use crate::value::{check_size, CellArray, Class, MValue, Matrix};
use aegis_core::IsoDate;

/// `datenum(1970, 1, 1)`
const UNIX_EPOCH: f64 = 719_529.0;
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

pub fn is_time(class: Class) -> bool {
    matches!(class, Class::Datetime | Class::Duration | Class::Months)
}

pub fn has_time(v: &MValue) -> bool {
    matches!(v, MValue::Num(m) if is_time(m.class))
}

/// Days of a calendar date; months and days beyond their range roll over, as in MATLAB.
pub fn serial(y: f64, m: f64, d: f64) -> f64 {
    if !(y.is_finite() && m.is_finite() && d.is_finite()) || y.abs() > 9999.0 || m.abs() > 1e5 {
        return f64::NAN;
    }
    let months = (y.trunc() * 12.0 + m.trunc() - 1.0) as i64;
    let (y, m) = (months.div_euclid(12), months.rem_euclid(12) + 1);
    // days from civil (proleptic Gregorian)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) as f64 + UNIX_EPOCH + (d - 1.0)
}

/// Year, month, day, hour, minute and second. The time is rounded to a millisecond.
pub fn parts(serial: f64) -> [f64; 6] {
    if !serial.is_finite() {
        return [f64::NAN; 6];
    }
    let mut day = serial.floor();
    let mut ms = ((serial - day) * 86_400_000.0).round();
    if ms >= 86_400_000.0 {
        day += 1.0;
        ms = 0.0;
    }
    let z = (day - UNIX_EPOCH) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let secs = ms / 1000.0;
    [y as f64, m as f64, d as f64, (secs / 3600.0).floor(), (secs / 60.0).floor() % 60.0, secs % 60.0]
}

/// 0 = Sunday
fn weekday(serial: f64) -> usize {
    // day 1 (1 January of year 0) was a Saturday
    (serial.floor() as i64 + 5).rem_euclid(7) as usize
}

fn seconds_text(s: f64) -> String {
    if s.fract() == 0.0 {
        format!("{s:02.0}")
    } else {
        format!("{s:06.3}")
    }
}

/// How one value of a time class is shown: `2026-01-31`, `2026-01-31 09:30:00`, `12:00:00`, `3mo`.
pub fn text(class: Class, x: f64) -> String {
    if x.is_nan() {
        return if class == Class::Datetime { "NaT" } else { "NaN" }.into();
    }
    match class {
        Class::Datetime => {
            let [y, m, d, h, mi, s] = parts(x);
            let date = format!("{y:04.0}-{m:02.0}-{d:02.0}");
            if h == 0.0 && mi == 0.0 && s == 0.0 {
                date
            } else {
                format!("{date} {h:02.0}:{mi:02.0}:{}", seconds_text(s))
            }
        }
        Class::Months => {
            let (y, m) = ((x / 12.0).trunc(), x % 12.0);
            match (y == 0.0, m == 0.0) {
                (_, true) if y != 0.0 => format!("{y:.0}y"),
                (true, _) => format!("{m:.0}mo"),
                _ => format!("{y:.0}y {m:.0}mo"),
            }
        }
        _ => {
            if x != 0.0 && x.fract() == 0.0 {
                return format!("{x:.0} day{}", if x.abs() == 1.0 { "" } else { "s" });
            }
            let total = (x.abs() * 86_400_000.0).round() / 1000.0;
            let sign = if x < 0.0 { "-" } else { "" };
            format!("{sign}{:02.0}:{:02.0}:{}", (total / 3600.0).floor(), (total / 60.0).floor() % 60.0, seconds_text(total % 60.0))
        }
    }
}

/// The value a sheet cell gets.
pub fn to_cell(class: Class, x: f64) -> aegis_core::Value {
    use aegis_core::Value;
    if x.is_nan() {
        return Value::Empty;
    }
    if class != Class::Datetime {
        return Value::num(x);
    }
    let day = x.floor();
    let secs = ((x - day) * 86_400.0).round() as i64;
    let (day, secs) = if secs >= 86_400 { (day + 1.0, 0) } else { (day, secs) };
    let days = (day - UNIX_EPOCH) as i64;
    Value::Date(if secs == 0 { IsoDate::from_days(days) } else { IsoDate::from_days_secs(days, secs) })
}

/// The one number used for a moment or a length of time: 90 minutes and an hour must be exactly
/// 150 minutes, although their fractions of a day differ in the last digit. `unsure` is how many
/// milliseconds of error the calculation may have left.
fn exact(x: f64, unsure: f64) -> f64 {
    let ms = x * DAY_MS;
    if (ms - ms.round()).abs() <= unsure {
        ms.round() / DAY_MS
    } else {
        x
    }
}

const DAY_MS: f64 = 86_400_000.0;
/// a day number around 740,000 resolves about 0.01 ms
const DATE_ERROR: f64 = 0.02;
const LENGTH_ERROR: f64 = 1e-6;

fn matrix(m: &Matrix, class: Class, re: Vec<f64>) -> MValue {
    let re = match class {
        Class::Datetime => re.into_iter().map(|x| exact(x, DATE_ERROR)).collect(),
        Class::Duration => re.into_iter().map(|x| exact(x, LENGTH_ERROR)).collect(),
        _ => re,
    };
    MValue::Num(Matrix { rows: m.rows, cols: m.cols, re, im: None, class })
}

/// `serial` moved by whole months; the 31st becomes the last day of a shorter month.
fn add_months(x: f64, months: f64) -> f64 {
    if x.is_nan() || months.is_nan() {
        return f64::NAN;
    }
    let [y, m, d, ..] = parts(x);
    let time = x - x.floor();
    let last = parts(serial(y, m + months + 1.0, 1.0) - 1.0)[2];
    serial(y, m + months, d.min(last)) + time
}

/// Operators where one side is a date or a length of time.
pub fn binary(op: &str, a: &MValue, b: &MValue) -> Result<MValue, String> {
    use Class::{Datetime, Double, Duration, Logical, Months};
    let undefined = || format!("operator '{op}' is not defined between a {} and a {}", a.class_name(), b.class_name());
    // text next to a date is read as a date
    let read = |v: &MValue, other: &MValue| -> Result<Matrix, String> {
        let beside_date = matches!(other, MValue::Num(m) if m.class == Datetime);
        match v {
            MValue::Num(m) if m.class != Class::Char => Ok(m.clone()),
            v if beside_date && (v.is_char() || matches!(v, MValue::Str(_))) => from_text(v, None),
            v @ MValue::Cell(_) if beside_date => from_text(v, None),
            _ => Err(undefined()),
        }
    };
    let (x, y) = (read(a, b)?, read(b, a)?);
    let number = |c: Class| matches!(c, Double | Logical);
    let compares = matches!(op, "==" | "~=" | "<" | "<=" | ">" | ">=");
    let class = match (op, x.class, y.class) {
        (_, p, q) if compares && p == q => Logical,
        ("-", Datetime, Datetime) => Duration,
        // plain numbers beside a date count days
        ("+" | "-", Datetime, q) if q == Duration || q == Months || number(q) => Datetime,
        ("+", p, Datetime) if p == Duration || p == Months || number(p) => Datetime,
        ("+" | "-", Duration, q) if q == Duration || number(q) => Duration,
        ("+", p, Duration) if number(p) => Duration,
        ("+" | "-", Months, Months) => Months,
        ("*" | ".*", Duration | Months, q) if number(q) => x.class,
        ("*" | ".*", p, Duration | Months) if number(p) => y.class,
        ("/" | "./", Duration, q) if number(q) => Duration,
        ("/" | "./", Duration, Duration) => Double,
        _ => return Err(undefined()),
    };
    let mut out = Vec::with_capacity(x.len().max(y.len()));
    let (rows, cols) = broadcast_dims((x.rows, x.cols), (y.rows, y.cols), |i, j| {
        let (p, q) = (x.re[i], y.re[j]);
        let flag = |b: bool| f64::from(u8::from(b));
        out.push(match op {
            "==" => flag(p == q),
            "~=" => flag(p != q),
            "<" => flag(p < q),
            "<=" => flag(p <= q),
            ">" => flag(p > q),
            ">=" => flag(p >= q),
            "+" if class == Datetime && y.class == Months => add_months(p, q),
            "+" if class == Datetime && x.class == Months => add_months(q, p),
            "-" if class == Datetime && y.class == Months => add_months(p, -q),
            "+" => p + q,
            "-" => p - q,
            "/" | "./" => p / q,
            _ => p * q,
        });
    })?;
    match class {
        Datetime => out.iter_mut().for_each(|x| *x = exact(*x, DATE_ERROR)),
        Duration => {
            let unsure = if x.class == Datetime { DATE_ERROR } else { LENGTH_ERROR };
            out.iter_mut().for_each(|x| *x = exact(*x, unsure));
        }
        _ => {}
    }
    Ok(MValue::Num(Matrix { rows, cols, re: out, im: None, class }))
}

/// `a:step:b` where the ends are dates; the step is one day unless given.
pub fn range(a: &MValue, step: Option<&MValue>, b: &MValue) -> Result<MValue, String> {
    let (start, stop) = (a.to_scalar()?, b.to_scalar()?);
    if !matches!((a, b), (MValue::Num(x), MValue::Num(y)) if x.class == y.class) {
        return Err("a range of dates needs a date at both ends".into());
    }
    let class = if let MValue::Num(m) = a { m.class } else { Class::Datetime };
    let (by, months) = match step {
        None => (1.0, false),
        Some(s) => (s.to_scalar()?, matches!(s, MValue::Num(m) if m.class == Class::Months)),
    };
    if !(by.is_finite() && by != 0.0 && start.is_finite() && stop.is_finite()) {
        return Ok(MValue::Num(Matrix { rows: 1, cols: 0, re: Vec::new(), im: None, class }));
    }
    let mut out = Vec::new();
    loop {
        let k = out.len() as f64;
        let x = if months { add_months(start, by * k) } else { start + by * k };
        if (by > 0.0 && x > stop + 1e-9) || (by < 0.0 && x < stop - 1e-9) {
            break;
        }
        out.push(match class {
            Class::Datetime => exact(x, DATE_ERROR),
            _ => exact(x, LENGTH_ERROR),
        });
        check_size(1, out.len())?;
    }
    Ok(MValue::Num(Matrix { rows: 1, cols: out.len(), re: out, im: None, class }))
}

// ---- text ----------------------------------------------------------------------------------------

/// Reads text by a pattern such as `yyyy-MM-dd HH:mm:ss`; `None` if it does not fit.
fn parse_with(text: &str, pattern: &str) -> Option<f64> {
    let t: Vec<char> = text.trim().chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut i, mut k) = (0, 0);
    let mut v = [f64::NAN, 1.0, 1.0, 0.0, 0.0, 0.0];
    let mut pm = None;
    while k < p.len() {
        let c = p[k];
        let run = p[k..].iter().take_while(|x| **x == c).count();
        if c == '\'' {
            // quoted text in a pattern stands for itself
            let end = p[k + 1..].iter().position(|x| *x == '\'')? + k + 1;
            for x in &p[k + 1..end] {
                if t.get(i) != Some(x) {
                    return None;
                }
                i += 1;
            }
            k = end + 1;
            continue;
        }
        k += run;
        let mut digits = |max: usize| -> Option<f64> {
            let s: String = t[i.min(t.len())..].iter().take(max).take_while(|x| x.is_ascii_digit()).collect();
            i += s.len();
            s.parse().ok()
        };
        // digits run together when the next pattern letter follows at once (yyyyMMdd)
        let tight = p.get(k).is_some_and(|n| n.is_ascii_alphabetic());
        match (c, run) {
            ('y' | 'u', 2) => v[0] = digits(2).map(|y| if y < 50.0 { 2000.0 + y } else { 1900.0 + y })?,
            ('y' | 'u', _) => v[0] = digits(4)?,
            ('M', 1 | 2) => v[1] = digits(2)?,
            ('M', _) => {
                let rest: String = t[i.min(t.len())..].iter().collect::<String>().to_lowercase();
                let (m, name) = MONTHS.iter().enumerate().find_map(|(m, name)| {
                    let full = name.to_lowercase();
                    let short = full[..3].to_string();
                    if rest.starts_with(&full) {
                        Some((m, full))
                    } else {
                        rest.starts_with(&short).then_some((m, short))
                    }
                })?;
                i += name.len();
                v[1] = (m + 1) as f64;
            }
            ('d', 1 | 2) => v[2] = digits(2)?,
            ('H' | 'h', _) => v[3] = digits(2)?,
            ('m', _) => v[4] = digits(2)?,
            ('s', _) => v[5] = digits(2)?,
            ('S', n) => v[5] += digits(if tight { n } else { 9 }).map(|x| x / 10f64.powi(n as i32))?,
            ('a', _) => {
                let two: String = t[i.min(t.len())..].iter().take(2).collect::<String>().to_uppercase();
                pm = Some(match two.as_str() {
                    "AM" => false,
                    "PM" => true,
                    _ => return None,
                });
                i += 2;
            }
            (c, _) if c.is_ascii_alphabetic() => return None,
            (c, n) => {
                for _ in 0..n {
                    if t.get(i) != Some(&c) {
                        return None;
                    }
                    i += 1;
                }
            }
        }
    }
    if let Some(pm) = pm {
        v[3] = v[3] % 12.0 + if pm { 12.0 } else { 0.0 };
    }
    let real = |x: f64, lo: f64, hi: f64| x >= lo && x <= hi;
    let fits = i == t.len() && real(v[1], 1.0, 12.0) && real(v[2], 1.0, 31.0) && real(v[3], 0.0, 24.0) && real(v[4], 0.0, 59.0) && real(v[5], 0.0, 60.0);
    let day = serial(v[0], v[1], v[2]);
    // 31 February is not a date
    (fits && parts(day)[1] == v[1]).then(|| exact(day + (v[3] * 3600.0 + v[4] * 60.0 + v[5]) / 86_400.0, DATE_ERROR))
}

/// The spellings `datetime` recognises on its own.
const KNOWN: &[&str] = &[
    "yyyy-MM-dd",
    "yyyy-MM-dd HH:mm:ss",
    "yyyy-MM-dd HH:mm",
    "yyyy-MM-dd'T'HH:mm:ss",
    "yyyy-MM-dd HH:mm:ss.SSS",
    "yyyy/MM/dd",
    "yyyy/MM/dd HH:mm:ss",
    "yyyy/MM/dd HH:mm",
    "yyyy.MM.dd",
    "dd-MMM-yyyy",
    "dd-MMM-yyyy HH:mm:ss",
    "MM/dd/yyyy",
    "MM/dd/yyyy HH:mm:ss",
    "MMMM dd, yyyy",
];

fn from_text(v: &MValue, pattern: Option<&str>) -> Result<Matrix, String> {
    let s = crate::strings::to_strings(v)?;
    let mut re = Vec::with_capacity(s.data.len());
    for t in &s.data {
        let blank = t.trim().is_empty() || t.eq_ignore_ascii_case("nat");
        let found = match pattern {
            _ if blank => Some(f64::NAN),
            Some(p) => parse_with(t, p),
            None => KNOWN.iter().find_map(|p| parse_with(t, p)),
        };
        re.push(found.ok_or_else(|| match pattern {
            Some(p) => format!("'{t}' does not match the date format '{p}'"),
            None => format!("'{t}' is not a date this can recognise; add 'InputFormat', 'yyyy-MM-dd'"),
        })?);
    }
    Ok(Matrix { rows: s.rows, cols: s.cols, re, im: None, class: Class::Datetime })
}

/// Writes a date by a `datetime` pattern (`yyyy-MM-dd HH:mm:ss`).
fn format_with(x: f64, pattern: &str) -> Result<String, String> {
    if x.is_nan() {
        return Ok("NaT".into());
    }
    if x.is_infinite() {
        return Ok(if x > 0.0 { "Inf" } else { "-Inf" }.into());
    }
    if x.abs() > 1e8 {
        return Err(format!("{x} is too large for a date"));
    }
    let [y, m, d, h, mi, s] = parts(x);
    let p: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut k = 0;
    while k < p.len() {
        let c = p[k];
        if c == '\'' {
            let end = p[k + 1..].iter().position(|x| *x == '\'').map_or(p.len(), |e| e + k + 1);
            out.extend(&p[k + 1..end]);
            k = end + 1;
            continue;
        }
        let n = p[k..].iter().take_while(|x| **x == c).count();
        k += n;
        let number = |v: f64| format!("{v:0n$.0}");
        out.push_str(&match (c, n) {
            ('y' | 'u', 2) => format!("{:02.0}", y % 100.0),
            ('y' | 'u', _) => format!("{y:04.0}"),
            ('M', 1 | 2) => number(m),
            ('M', 3) => MONTHS[m as usize - 1][..3].to_string(),
            ('M', _) => MONTHS[m as usize - 1].to_string(),
            ('d', _) => number(d),
            ('e' | 'E', 4) => DAYS[weekday(x)].to_string(),
            ('e' | 'E', _) => DAYS[weekday(x)][..3].to_string(),
            ('Q', 3) => format!("Q{:.0}", ((m - 1.0) / 3.0).floor() + 1.0),
            ('Q', _) => format!("{:.0}", ((m - 1.0) / 3.0).floor() + 1.0),
            ('H', _) => number(h),
            ('h', _) => number(if h % 12.0 == 0.0 { 12.0 } else { h % 12.0 }),
            ('m', _) => number(mi),
            ('s', _) => number(s.floor()),
            ('S', _) => format!("{:.*}", n, s.fract())[2..].to_string(),
            ('a', _) => if h < 12.0 { "AM" } else { "PM" }.to_string(),
            (c, _) if c.is_ascii_alphabetic() => return Err(format!("the date format letter '{c}' is not supported")),
            (c, n) => std::iter::repeat_n(c, n).collect(),
        });
    }
    Ok(out)
}

/// `datestr` spells patterns differently: `mm` is the month, `MM` the minute.
fn datestr_pattern(p: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = p.chars().collect();
    let mut k = 0;
    while k < chars.len() {
        let c = chars[k];
        let n = chars[k..].iter().take_while(|x| **x == c).count();
        k += n;
        let c = match (c, n) {
            ('m', _) => 'M',
            ('M', _) => 'm',
            ('S', _) => 's',
            ('F', _) => 'S',
            ('d', 3) => 'e',
            (c, _) => c,
        };
        out.extend(std::iter::repeat_n(c, n));
    }
    out
}

// ---- functions ---------------------------------------------------------------------------------------

/// Functions that accept dates and lengths of time. The others refuse them instead of reading the
/// day number as an ordinary number.
const ACCEPT: &[&str] = &[
    "size",
    "numel",
    "length",
    "ndims",
    "rows",
    "columns",
    "height",
    "width",
    "isempty",
    "isscalar",
    "isvector",
    "isrow",
    "iscolumn",
    "ismatrix",
    "issquare",
    "class",
    "isa",
    "isnumeric",
    "isfloat",
    "ischar",
    "isstring",
    "islogical",
    "isbool",
    "iscell",
    "isstruct",
    "isreal",
    "iscellstr",
    "isdatetime",
    "isduration",
    "isnat",
    "ismissing",
    "isnan",
    "is_function_handle",
    "repmat",
    "reshape",
    "horzcat",
    "vertcat",
    "cat",
    "transpose",
    "ctranspose",
    "fliplr",
    "flipud",
    "flip",
    "circshift",
    "isequal",
    "isequaln",
    "struct",
    "setfield",
    "cellfun",
    "arrayfun",
    "feval",
    "deal",
    "num2cell",
    "string",
    "char",
    "cellstr",
    "disp",
    "display",
    "sprintf",
    "fprintf",
    "error",
    "warning",
    "min",
    "max",
    "sort",
    "unique",
    "diff",
    "mean",
    "median",
    "range",
    "sum",
    "cumsum",
    "abs",
    "ismember",
    "union",
    "intersect",
    "setdiff",
    "find",
    "numunique",
    "plus",
    "minus",
    "times",
    "rdivide",
    "mtimes",
    "mrdivide",
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
    "writematrix",
    "writecell",
    "writetable",
    "csvwrite",
    "findgroups",
    "table",
    "splitapply",
    "rmmissing",
    "xirr",
    "datetime",
    "datenum",
    "datestr",
    "datevec",
    "year",
    "month",
    "day",
    "hour",
    "minute",
    "second",
    "quarter",
    "weekday",
    "ymd",
    "hms",
    "days",
    "hours",
    "minutes",
    "seconds",
    "years",
    "milliseconds",
    "calmonths",
    "calyears",
    "dateshift",
    "isweekend",
    "daysact",
    "timeofday",
    "exceltime",
    "posixtime",
    "yyyymmdd",
    "week",
    "isbetween",
    "yearfrac",
    "bounds",
    "maxk",
    "mink",
    "issorted",
];

pub fn accepts(name: &str) -> bool {
    ACCEPT.contains(&name)
}

/// Gives the first result of an ordinary function its time class back.
pub fn restore(name: &str, args: &[MValue], mut out: Vec<MValue>) -> Result<Vec<MValue>, String> {
    let class = args.iter().find_map(|a| if let MValue::Num(m) = a { is_time(m.class).then_some(m.class) } else { None });
    let Some(class) = class else { return Ok(out) };
    let class = match name {
        "min" | "max" | "sort" | "unique" | "median" | "mean" | "union" | "intersect" | "setdiff" => class,
        "sum" | "cumsum" | "abs" if class == Class::Datetime => return Err(format!("{name} is not defined for a datetime")),
        "sum" | "cumsum" | "abs" => class,
        "diff" | "range" => {
            if class == Class::Datetime {
                Class::Duration
            } else {
                class
            }
        }
        _ => return Ok(out),
    };
    // the length between two moments is no more exact than the moments
    let unsure = if args.iter().any(|a| matches!(a, MValue::Num(m) if m.class == Class::Datetime)) { DATE_ERROR } else { LENGTH_ERROR };
    if let Some(MValue::Num(m)) = out.first_mut() {
        m.class = class;
        m.re.iter_mut().for_each(|x| *x = exact(*x, unsure));
    }
    Ok(out)
}

pub fn field(m: &Matrix, name: &str) -> Result<MValue, String> {
    let at = match name {
        "Year" => 0,
        "Month" => 1,
        "Day" => 2,
        "Hour" => 3,
        "Minute" => 4,
        "Second" => 5,
        _ => return Err(format!("a datetime has no property '{name}' here (Year, Month, Day, Hour, Minute and Second work)")),
    };
    Ok(matrix(m, Class::Double, m.re.iter().map(|&x| parts(x)[at]).collect()))
}

/// A numeric or text argument read as dates.
fn dates(args: &[MValue], i: usize) -> Result<Matrix, String> {
    match args.get(i).ok_or("not enough input arguments")? {
        MValue::Num(m) if m.class == Class::Datetime => Ok(m.clone()),
        MValue::Num(m) if matches!(m.class, Class::Double | Class::Logical) && !m.is_complex() => Ok(Matrix { class: Class::Datetime, ..m.clone() }),
        v if v.is_text() || matches!(v, MValue::Cell(_) | MValue::Str(_)) => from_text(v, None),
        other => Err(format!("a {} is not a date", other.class_name())),
    }
}

/// The serial day numbers of dates, of text that spells dates, or of numbers that are some already.
pub fn day_numbers(v: &MValue) -> Result<Vec<f64>, String> {
    dates(std::slice::from_ref(v), 0).map(|m| m.re)
}

/// `f(year, month, day, ...)` over arguments of equal size or single values.
fn from_parts(args: &[MValue]) -> Result<Matrix, String> {
    let ms: Vec<&Matrix> = args.iter().map(MValue::num).collect::<Result<_, _>>()?;
    if ms.len() == 1 && ms[0].cols >= 3 {
        // one row per date
        let m = ms[0];
        let at = |r: usize, c: usize| if c < m.cols { m.at(r, c) } else { 0.0 };
        let row = |r: usize| serial(at(r, 0), at(r, 1), at(r, 2)) + (at(r, 3) * 3600.0 + at(r, 4) * 60.0 + at(r, 5)) / 86_400.0;
        let re = (0..m.rows).map(|r| exact(row(r), DATE_ERROR)).collect();
        return Ok(Matrix { rows: m.rows, cols: 1, re, im: None, class: Class::Datetime });
    }
    if ms.len() < 3 {
        return Err("a date needs a year, a month and a day".into());
    }
    let shape = ms.iter().find(|m| !m.is_scalar()).unwrap_or(&ms[0]);
    if ms.iter().any(|m| !m.is_scalar() && (m.rows, m.cols) != (shape.rows, shape.cols)) {
        return Err("the parts of a date must have the same size".into());
    }
    let at = |k: usize, i: usize| ms.get(k).map_or(0.0, |m| if m.is_scalar() { m.re[0] } else { m.re[i] });
    let one = |i: usize| serial(at(0, i), at(1, i), at(2, i)) + (at(3, i) * 3600.0 + at(4, i) * 60.0 + at(5, i)) / 86_400.0;
    let re = (0..shape.len()).map(|i| exact(one(i), DATE_ERROR)).collect();
    Ok(Matrix { rows: shape.rows, cols: shape.cols, re, im: None, class: Class::Datetime })
}

/// `'Name', value` after the first arguments: (positional arguments, input format, conversion)
type Options<'a> = (&'a [MValue], Option<String>, Option<String>);

fn options(args: &[MValue]) -> Result<Options<'_>, String> {
    let (mut input, mut convert) = (None, None);
    let mut end = args.len();
    for i in 0..args.len().saturating_sub(1) {
        if !args[i].is_text() {
            continue;
        }
        let key = args[i].to_text()?.to_ascii_lowercase();
        match key.as_str() {
            "inputformat" => input = Some(args[i + 1].to_text()?),
            "convertfrom" => convert = Some(args[i + 1].to_text()?.to_ascii_lowercase()),
            "format" => {
                let wanted = args[i + 1].to_text()?;
                if !matches!(wanted.as_str(), "yyyy-MM-dd" | "yyyy-MM-dd HH:mm:ss" | "default" | "defaultdate") {
                    return Err("dates are always shown as yyyy-MM-dd HH:mm:ss; use string(d, 'format') for another form".into());
                }
            }
            "locale" | "timezone" => return Err(format!("the option '{key}' is not supported")),
            _ => continue,
        }
        end = end.min(i);
    }
    if let Some(word) = args[..end].iter().skip(1).find(|a| a.is_text()) {
        return Err(format!("'{}' is not an option of datetime (InputFormat, ConvertFrom and Format are)", word.to_text()?));
    }
    Ok((&args[..end], input, convert))
}

/// `clock`: today and now may be used (they are refused in formulas, whose results must not change
/// by themselves).
pub fn datetime(args: &[MValue], clock: bool) -> Result<MValue, String> {
    let (args, input, convert) = options(args)?;
    let now = || now(clock);
    let Some(first) = args.first() else { return now().map(|x| time_scalar(Class::Datetime, x)) };
    if let Some(from) = convert {
        let m = first.num()?;
        let f: fn(f64) -> f64 = match from.as_str() {
            "datenum" => |x| x,
            "excel" => |x| x + 693_960.0,
            "posixtime" => |x| x / 86_400.0 + UNIX_EPOCH,
            "yyyymmdd" => |x| serial((x / 10_000.0).floor(), (x / 100.0).floor() % 100.0, x % 100.0),
            other => return Err(format!("'ConvertFrom' cannot be '{other}' (use datenum, excel, posixtime or yyyymmdd)")),
        };
        return Ok(matrix(m, Class::Datetime, m.re.iter().map(|&x| f(x)).collect()));
    }
    if first.is_text() && input.is_none() {
        let word = first.to_text()?.to_ascii_lowercase();
        let shift = match word.as_str() {
            "now" => return now().map(|x| time_scalar(Class::Datetime, x)),
            "today" => Some(0.0),
            "yesterday" => Some(-1.0),
            "tomorrow" => Some(1.0),
            _ => None,
        };
        if let Some(shift) = shift {
            return now().map(|x| time_scalar(Class::Datetime, x.floor() + shift));
        }
    }
    Ok(MValue::Num(match first {
        MValue::Num(m) if m.class == Class::Datetime => m.clone(),
        MValue::Num(m) if m.class != Class::Char => from_parts(args)?,
        v => from_text(v, input.as_deref())?,
    }))
}

pub fn now(clock: bool) -> Result<f64, String> {
    if !clock {
        return Err("the current date is not available in a formula; pass it in, e.g. MATLAB.EVAL(\"...\", TODAY())".into());
    }
    Ok(UNIX_EPOCH + aegis_core::date::local_now().to_days_fraction())
}

fn time_scalar(class: Class, x: f64) -> MValue {
    MValue::Num(Matrix { rows: 1, cols: 1, re: vec![x], im: None, class })
}

fn text_result(m: &Matrix, like: &MValue, pattern: &str) -> Result<MValue, String> {
    let data: Vec<String> = m.re.iter().map(|&x| format_with(x, pattern)).collect::<Result<_, _>>()?;
    Ok(if data.len() == 1 && !matches!(like, MValue::Cell(_)) {
        MValue::string(&data[0])
    } else {
        MValue::Cell(CellArray { rows: m.rows, cols: m.cols, data: data.iter().map(|s| MValue::string(s)).collect() })
    })
}

/// `string(d, 'yyyy-MM')` and `char(d, ...)`: the dates as text in the given form.
pub fn formatted(m: &Matrix, pattern: &str) -> Result<Vec<String>, String> {
    m.re.iter().map(|&x| format_with(x, pattern)).collect()
}

/// `month(d, 'name')`, `day(d, 'dayofyear')`, `week(d)`: numbers, or names in a cell array.
fn calendar_part(name: &str, args: &[MValue]) -> Result<Vec<MValue>, String> {
    let m = dates(args, 0)?;
    let kind = args.get(1).map(MValue::to_text).transpose()?.unwrap_or_default().to_ascii_lowercase();
    if kind.ends_with("name") {
        let text = |x: f64| {
            let full = if x.is_nan() {
                ""
            } else if name == "month" {
                MONTHS[parts(x)[1] as usize - 1]
            } else {
                DAYS[weekday(x)]
            };
            MValue::string(if kind == "shortname" { full.get(..3).unwrap_or(full) } else { full })
        };
        return Ok(vec![MValue::Cell(CellArray { rows: m.rows, cols: m.cols, data: m.re.iter().map(|&x| text(x)).collect() })]);
    }
    let number = |x: f64| {
        let [y, mo, d, ..] = parts(x);
        // weeks begin on Sunday, and the first one holds the first day of the year or month
        let weeks = |first: f64| ((x.floor() - first + weekday(first) as f64) / 7.0).floor() + 1.0;
        match (name, kind.as_str()) {
            ("month", _) => mo,
            ("week", "weekofmonth") => weeks(serial(y, mo, 1.0)),
            ("week", _) => weeks(serial(y, 1.0, 1.0)),
            (_, "dayofyear") => x.floor() - serial(y, 1.0, 1.0) + 1.0,
            (_, "dayofweek") => weekday(x) as f64 + 1.0,
            _ => d,
        }
    };
    Ok(vec![matrix(&m, Class::Double, m.re.iter().map(|&x| if x.is_nan() { x } else { number(x) }).collect())])
}

pub fn call(clock: bool, name: &str, args: &[MValue], nargout: usize) -> Option<Result<Vec<MValue>, String>> {
    let one = |v: MValue| Ok(vec![v]);
    let part = |k: usize| dates(args, 0).and_then(|m| one(matrix(&m, Class::Double, m.re.iter().map(|&x| parts(x)[k]).collect())));
    // days(3) makes a duration, days(d) gives the number of days in one
    let unit = |per_day: f64| -> Result<Vec<MValue>, String> {
        let m = args.first().ok_or("not enough input arguments")?.num()?;
        match m.class {
            Class::Duration => {
                let count = |x: &f64| match (x * DAY_MS).round() {
                    ms if (x * DAY_MS - ms).abs() <= LENGTH_ERROR => ms / (DAY_MS / per_day),
                    _ => x * per_day,
                };
                one(matrix(m, Class::Double, m.re.iter().map(count).collect()))
            }
            Class::Double | Class::Logical => one(matrix(m, Class::Duration, m.re.iter().map(|x| x / per_day).collect())),
            _ => Err(format!("{name} needs a number or a duration, not a {}", args[0].class_name())),
        }
    };
    let calendar = |months: f64| -> Result<Vec<MValue>, String> {
        let m = args.first().ok_or("not enough input arguments")?.num()?;
        if m.class != Class::Double || m.re.iter().any(|x| x.is_finite() && x.fract() != 0.0) {
            return Err(format!("{name} needs whole numbers"));
        }
        one(matrix(m, Class::Months, m.re.iter().map(|x| x * months).collect()))
    };
    Some(match name {
        "datetime" => datetime(args, clock).map(|v| vec![v]),
        "NaT" => one(time_scalar(Class::Datetime, f64::NAN)),
        "now" => now(clock).map(|x| vec![MValue::scalar(x)]),
        "today" => now(clock).map(|x| vec![MValue::scalar(x.floor())]),
        "year" => part(0),
        "month" | "day" | "week" => calendar_part(name, args),
        "hour" => part(3),
        "minute" => part(4),
        "second" => part(5),
        "quarter" => dates(args, 0).and_then(|m| one(matrix(&m, Class::Double, m.re.iter().map(|&x| ((parts(x)[1] - 1.0) / 3.0).floor() + 1.0).collect()))),
        "ymd" | "hms" => dates(args, 0).map(|m| {
            let from = if name == "ymd" { 0 } else { 3 };
            (from..from + nargout.clamp(1, 3)).map(|k| matrix(&m, Class::Double, m.re.iter().map(|&x| parts(x)[k]).collect())).collect()
        }),
        "weekday" => {
            dates(args, 0).and_then(|m| one(matrix(&m, Class::Double, m.re.iter().map(|&x| if x.is_nan() { x } else { weekday(x) as f64 + 1.0 }).collect())))
        }
        "isweekend" => dates(args, 0)
            .and_then(|m| one(matrix(&m, Class::Logical, m.re.iter().map(|&x| f64::from(u8::from(x.is_finite() && matches!(weekday(x), 0 | 6)))).collect()))),
        "isnat" => args.first().ok_or_else(|| "not enough input arguments".to_string()).and_then(|v| match v {
            MValue::Num(m) if m.class == Class::Datetime => one(matrix(m, Class::Logical, m.re.iter().map(|x| f64::from(u8::from(x.is_nan()))).collect())),
            other => Err(format!("isnat needs a datetime, not a {}", other.class_name())),
        }),
        "isdatetime" | "isduration" => {
            let wanted = if name == "isdatetime" { Class::Datetime } else { Class::Duration };
            one(MValue::boolean(matches!(args.first(), Some(MValue::Num(m)) if m.class == wanted)))
        }
        "days" => unit(1.0),
        "hours" => unit(24.0),
        "minutes" => unit(1440.0),
        "seconds" => unit(86_400.0),
        "milliseconds" => unit(86_400_000.0),
        "years" => unit(1.0 / 365.2425),
        "calmonths" => calendar(1.0),
        "calyears" => calendar(12.0),
        "caldays" => unit(1.0),
        "duration" => (|| {
            let ms: Vec<&Matrix> = args.iter().map(MValue::num).collect::<Result<_, _>>()?;
            let length = |h: f64, m: f64, s: f64, ms: f64| h / 24.0 + m / 1440.0 + (s + ms / 1000.0) / 86_400.0;
            if let [m] = ms[..] {
                // one row for each length
                if m.cols != 3 {
                    return Err("duration needs hours, minutes and seconds".into());
                }
                let re = (0..m.rows).map(|r| length(m.at(r, 0), m.at(r, 1), m.at(r, 2), 0.0)).collect();
                return one(MValue::Num(Matrix { rows: m.rows, cols: 1, re, im: None, class: Class::Duration }));
            }
            if ms.len() < 3 {
                return Err("duration needs hours, minutes and seconds".into());
            }
            let shape = ms.iter().find(|m| !m.is_scalar()).unwrap_or(&ms[0]);
            if ms.iter().any(|m| !m.is_scalar() && (m.rows, m.cols) != (shape.rows, shape.cols)) {
                return Err("the parts of a duration must have the same size".into());
            }
            let at = |k: usize, i: usize| ms.get(k).map_or(0.0, |m| if m.is_scalar() { m.re[0] } else { m.re[i] });
            one(matrix(shape, Class::Duration, (0..shape.len()).map(|i| length(at(0, i), at(1, i), at(2, i), at(3, i))).collect()))
        })(),
        // yearfrac(from, to, basis): 0 actual/actual, 1 30/360, 2 actual/360, 3 actual/365
        "yearfrac" => (|| {
            let (a, b) = (dates(args, 0)?, dates(args, 1)?);
            let basis = args.get(2).map_or(Ok(0.0), MValue::to_scalar)?;
            if ![0.0, 1.0, 2.0, 3.0].contains(&basis) {
                return Err("yearfrac: the bases 0 to 3 are supported".into());
            }
            let between = |from: f64, to: f64| {
                let ([y1, m1, d1, ..], [y2, m2, d2, ..]) = (parts(from), parts(to));
                match basis as u8 {
                    0 => {
                        // whole years, then the rest as a part of the year it lies in
                        let after = |n: f64| serial(y1 + n, m1, d1);
                        let mut n = y2 - y1;
                        if after(n) > to {
                            n -= 1.0;
                        }
                        n + (to - after(n)) / (after(n + 1.0) - after(n))
                    }
                    1 => {
                        let d1 = d1.min(30.0);
                        let d2 = if d2 == 31.0 && d1 == 30.0 { 30.0 } else { d2 };
                        ((y2 - y1) * 360.0 + (m2 - m1) * 30.0 + d2 - d1) / 360.0
                    }
                    2 => (to - from) / 360.0,
                    _ => (to - from) / 365.0,
                }
            };
            let mut out = Vec::new();
            let (r, c) = broadcast_dims((a.rows, a.cols), (b.rows, b.cols), |i, j| {
                let (x, y) = (a.re[i].floor(), b.re[j].floor());
                out.push(if x.is_nan() || y.is_nan() {
                    f64::NAN
                } else if x <= y {
                    between(x, y)
                } else {
                    -between(y, x)
                });
            })?;
            one(MValue::Num(Matrix::new(r, c, out)))
        })(),
        "isbetween" => (|| {
            let (x, lo, hi) = (dates(args, 0)?, dates(args, 1)?, dates(args, 2)?);
            let kind = args.get(3).map_or(Ok("closed".to_string()), MValue::to_text)?.to_ascii_lowercase();
            let (open_low, open_high) =
                (matches!(kind.as_str(), "open" | "openleft" | "closedright"), matches!(kind.as_str(), "open" | "openright" | "closedleft"));
            let mut above = Vec::new();
            let (rows, cols) =
                broadcast_dims((x.rows, x.cols), (lo.rows, lo.cols), |i, j| above.push((i, if open_low { x.re[i] > lo.re[j] } else { x.re[i] >= lo.re[j] })))?;
            let mut out = Vec::new();
            let (rows, cols) = broadcast_dims((rows, cols), (hi.rows, hi.cols), |i, j| {
                let (at, above) = above[i];
                out.push(f64::from(u8::from(above && if open_high { x.re[at] < hi.re[j] } else { x.re[at] <= hi.re[j] })));
            })?;
            one(MValue::Num(Matrix::new(rows, cols, out).into_logical()))
        })(),
        "datenum" => (|| {
            let m = if args.len() >= 3 || matches!(args.first(), Some(MValue::Num(m)) if m.class == Class::Double && m.cols >= 3) {
                from_parts(args)?
            } else if args.len() == 2 {
                let pattern = datestr_pattern(&args[1].to_text()?);
                from_text(&args[0], Some(&pattern))?
            } else {
                dates(args, 0)?
            };
            one(matrix(&m, Class::Double, m.re.clone()))
        })(),
        "datestr" => (|| {
            let m = dates(args, 0)?;
            let whole = m.re.iter().all(|x| x.is_nan() || x.fract() == 0.0);
            let pattern = match args.get(1) {
                Some(p) if p.is_text() => datestr_pattern(&p.to_text()?),
                Some(p) => match p.to_scalar()? as i64 {
                    0 => "dd-MMM-yyyy HH:mm:ss",
                    1 => "dd-MMM-yyyy",
                    2 => "MM/dd/yy",
                    10 => "yyyy",
                    12 => "MMMyy",
                    23 => "MM/dd/yyyy",
                    26 => "yyyy/MM/dd",
                    28 => "MMMyyyy",
                    29 => "yyyy-MM-dd",
                    30 => "yyyyMMdd'T'HHmmss",
                    31 => "yyyy-MM-dd HH:mm:ss",
                    n => return Err(format!("datestr: format number {n} is not supported; give the format as text")),
                }
                .to_string(),
                None => if whole { "dd-MMM-yyyy" } else { "dd-MMM-yyyy HH:mm:ss" }.to_string(),
            };
            one(text_result(&m, &MValue::empty(), &pattern)?)
        })(),
        "datevec" => dates(args, 0).and_then(|m| {
            let rows: Vec<f64> = m.re.iter().flat_map(|&x| parts(x)).collect();
            if nargout > 1 {
                return Ok((0..nargout.min(6)).map(|k| matrix(&m, Class::Double, m.re.iter().map(|&x| parts(x)[k]).collect())).collect());
            }
            one(MValue::Num(Matrix::from_row_major(m.len(), 6, &rows)))
        }),
        "yyyymmdd" => dates(args, 0).and_then(|m| {
            let f = |x: f64| {
                let [y, mo, d, ..] = parts(x);
                y * 10_000.0 + mo * 100.0 + d
            };
            one(matrix(&m, Class::Double, m.re.iter().map(|&x| f(x)).collect()))
        }),
        "exceltime" => dates(args, 0).and_then(|m| one(matrix(&m, Class::Double, m.re.iter().map(|x| x - 693_960.0).collect()))),
        "posixtime" => dates(args, 0).and_then(|m| one(matrix(&m, Class::Double, m.re.iter().map(|x| (x - UNIX_EPOCH) * 86_400.0).collect()))),
        "timeofday" => dates(args, 0).and_then(|m| one(matrix(&m, Class::Duration, m.re.iter().map(|x| x - x.floor()).collect()))),
        "daysact" => dates(args, 0).and_then(|a| {
            let b = dates(args, 1)?;
            let mut out = Vec::new();
            let (rows, cols) = broadcast_dims((a.rows, a.cols), (b.rows, b.cols), |i, j| out.push(b.re[j].floor() - a.re[i].floor()))?;
            one(MValue::Num(Matrix::new(rows, cols, out)))
        }),
        "eomday" => (|| {
            let (y, m) = (args.first().ok_or("eomday needs a year and a month")?.num()?, args.get(1).ok_or("eomday needs a year and a month")?.num()?);
            let mut out = Vec::new();
            let (rows, cols) = broadcast_dims((y.rows, y.cols), (m.rows, m.cols), |i, j| out.push(parts(serial(y.re[i], m.re[j] + 1.0, 1.0) - 1.0)[2]))?;
            one(MValue::Num(Matrix::new(rows, cols, out)))
        })(),
        "dateshift" => (|| {
            let m = dates(args, 0)?;
            let side = args.get(1).ok_or("dateshift needs 'start' or 'end' and a unit")?.to_text()?;
            let what = args.get(2).ok_or("dateshift needs 'start' or 'end' and a unit")?.to_text()?;
            let shift = match args.get(3) {
                Some(v) if v.is_text() => match v.to_text()?.to_ascii_lowercase().as_str() {
                    "next" => 1.0,
                    "previous" => -1.0,
                    _ => 0.0,
                },
                Some(v) => v.to_scalar()?,
                None => 0.0,
            };
            let end = match side.as_str() {
                "start" => false,
                "end" => true,
                other => return Err(format!("dateshift: '{other}' is not supported (use 'start' or 'end')")),
            };
            // the first day of the unit after the one `x` is in is one past its end
            let span = match what.as_str() {
                "month" => 1.0,
                "quarter" => 3.0,
                "year" => 12.0,
                "day" | "week" => 0.0,
                other => return Err(format!("dateshift: the unit '{other}' is not supported")),
            };
            let f = |x: f64| {
                if x.is_nan() {
                    return x;
                }
                let [y, mo, ..] = parts(x);
                let start = |k: f64| match what.as_str() {
                    "day" => x.floor() + k,
                    "week" => x.floor() - weekday(x) as f64 + 7.0 * k,
                    _ => serial(y, ((mo - 1.0) / span).floor() * span + 1.0 + span * k, 1.0),
                };
                if end && what != "day" {
                    start(shift + 1.0) - 1.0
                } else {
                    start(shift)
                }
            };
            one(matrix(&m, Class::Datetime, m.re.iter().map(|&x| f(x)).collect()))
        })(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_days_match_matlab() {
        // datenum values from the MATLAB documentation and Excel's serials
        assert_eq!(serial(1970.0, 1.0, 1.0), 719_529.0);
        assert_eq!(serial(2000.0, 1.0, 1.0), 730_486.0);
        assert_eq!(serial(2026.0, 13.0, 1.0), serial(2027.0, 1.0, 1.0));
        assert_eq!(parts(serial(2024.0, 2.0, 29.0) + 0.5), [2024.0, 2.0, 29.0, 12.0, 0.0, 0.0]);
        // 24 December 2026 is a Thursday
        assert_eq!(weekday(serial(2026.0, 12.0, 24.0)), 4);
        for x in [1.0, 366.0, 693_960.0, 730_486.0, 740_000.25] {
            let p = parts(x);
            assert_eq!(serial(p[0], p[1], p[2]) + p[3] / 24.0, x);
        }
    }

    #[test]
    fn dates_are_read_and_written() {
        assert_eq!(parse_with("2026-02-29", "yyyy-MM-dd"), None);
        assert_eq!(parse_with("20260131", "yyyyMMdd"), Some(serial(2026.0, 1.0, 31.0)));
        assert_eq!(parse_with("31-Jan-2026", "dd-MMM-yyyy"), Some(serial(2026.0, 1.0, 31.0)));
        assert_eq!(format_with(serial(2026.0, 1.0, 5.0) + 0.75, "yyyy/MM/dd hh:mm a").unwrap(), "2026/01/05 06:00 PM");
        assert_eq!(datestr_pattern("yyyy-mm-dd HH:MM:SS"), "yyyy-MM-dd HH:mm:ss");
        assert_eq!(add_months(serial(2026.0, 1.0, 31.0), 1.0), serial(2026.0, 2.0, 28.0));
    }
}
