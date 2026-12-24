//! Access functions and operators SQLite does not have: dates, text, conversions, choices.

use crate::engine::{number_of, text_of};
use aegis_core::date::{days_in_month, IsoDate};
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value as Sql;
use rusqlite::Connection;

type Out = Result<Sql, String>;

fn date_of(v: &Sql) -> Option<IsoDate> {
    match v {
        Sql::Text(s) => IsoDate::parse_loose(s).or_else(|| crate::compat::clock(s).map(crate::compat::time_only)),
        _ => None,
    }
}

/// The date of a date and time.
pub(crate) fn day_of(v: &Sql) -> Option<Sql> {
    date_of(v).map(|d| date_text(d.date_only()))
}

/// Days of a time without a date.
fn time_share(d: &IsoDate) -> Option<f64> {
    let base = IsoDate::ymd(1899, 12, 30).to_days();
    (d.to_days() == base).then(|| f64::from(d.secs.max(0)) / 86_400.0)
}

/// A date argument: `None` for Null and for text that is no date.
fn need_date(v: &Sql) -> Result<Option<IsoDate>, String> {
    match v {
        Sql::Null => Ok(None),
        // an encrypted or otherwise unreadable value gives Null, as the other functions do
        _ => Ok(date_of(v)),
    }
}

fn date_text(d: IsoDate) -> Sql {
    Sql::Text(d.to_string())
}

fn seconds(d: &IsoDate) -> i64 {
    d.to_days() * 86_400 + i64::from(d.secs.max(0))
}

/// The date `secs` seconds after 1970; the time is kept only when there is one.
fn from_seconds(secs: i64, keep_time: bool) -> Option<IsoDate> {
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // years 1 to 9999
    if !(-719_162..=2_932_896).contains(&days) {
        return None;
    }
    Some(if rest == 0 && !keep_time { IsoDate::from_days(days) } else { IsoDate::from_days_secs(days, rest) })
}

fn real(x: f64) -> Sql {
    if x.is_finite() {
        Sql::Real(x)
    } else {
        Sql::Null
    }
}

/// A whole result as an integer when both operands were integers, as SQLite does.
fn plain(a: &Sql, b: &Sql, whole: fn(i64, i64) -> Option<i64>, real_op: fn(f64, f64) -> f64) -> Sql {
    if let (Sql::Integer(x), Sql::Integer(y)) = (a, b) {
        if let Some(v) = whole(*x, *y) {
            return Sql::Integer(v);
        }
    }
    real(real_op(number_of(a).unwrap_or(0.0), number_of(b).unwrap_or(0.0)))
}

fn add(a: &Sql, b: &Sql) -> Sql {
    if *a == Sql::Null || *b == Sql::Null {
        return Sql::Null;
    }
    let (date, days) = match (date_of(a), date_of(b)) {
        (Some(d), None) => (d, number_of(b)),
        (None, Some(d)) => (d, number_of(a)),
        (Some(x), Some(y)) if time_share(&y).is_some() => (x, time_share(&y)),
        (Some(x), Some(y)) if time_share(&x).is_some() => (y, time_share(&x)),
        _ => return plain(a, b, i64::checked_add, |x, y| x + y),
    };
    shift(date, days)
}

fn shift(date: IsoDate, days: Option<f64>) -> Sql {
    let Some(days) = days.filter(|n| n.abs() < 4e6) else { return Sql::Null };
    from_seconds(seconds(&date) + (days * 86_400.0).round() as i64, date.has_time()).map_or(Sql::Null, date_text)
}

fn subtract(a: &Sql, b: &Sql) -> Sql {
    if *a == Sql::Null || *b == Sql::Null {
        return Sql::Null;
    }
    match (date_of(a), date_of(b)) {
        (Some(x), Some(y)) => {
            let secs = seconds(&x) - seconds(&y);
            if secs % 86_400 == 0 {
                Sql::Integer(secs / 86_400)
            } else {
                Sql::Real(secs as f64 / 86_400.0)
            }
        }
        (Some(x), None) => shift(x, number_of(b).map(|n| -n)),
        _ => plain(a, b, i64::checked_sub, |x, y| x - y),
    }
}

/// `\` and `Mod` round both numbers to whole ones first.
fn whole_pair(a: &Sql, b: &Sql) -> Option<(i64, i64)> {
    let whole = |v: &Sql| number_of(v).map(|x| x.round_ties_even()).filter(|x| x.abs() < 9e18).map(|x| x as i64);
    Some((whole(a)?, whole(b)?)).filter(|p| p.1 != 0)
}

fn interval_error(name: &str) -> String {
    format!("'{name}' is not a date interval (yyyy, q, m, y, d, w, ww, h, n, s)")
}

/// Sunday = 0 of the date, counted from the first day of the week (1 = Sunday).
fn weekday(d: &IsoDate, first: i64) -> i64 {
    (i64::from(d.iso_weekday()) % 7 - (first - 1)).rem_euclid(7)
}

/// Number of the week a day falls in, counted from a fixed week.
fn week_index(d: &IsoDate, first: i64) -> i64 {
    (d.to_days() - weekday(d, first)).div_euclid(7)
}

fn first_day(a: &[Sql], at: usize) -> Result<i64, String> {
    match a.get(at) {
        None | Some(Sql::Null) => Ok(1),
        Some(v) => match number_of(v).map(|x| x as i64) {
            Some(0) => Ok(1),
            Some(n @ 1..=7) => Ok(n),
            _ => Err("the first day of the week is a number from 1 (Sunday) to 7".into()),
        },
    }
}

fn date_diff(a: &[Sql]) -> Out {
    let unit = text_of(&a[0]).to_lowercase();
    let first = first_day(a, 3)?;
    let known = ["yyyy", "q", "m", "y", "d", "w", "ww", "h", "n", "s"];
    if !known.contains(&unit.as_str()) {
        return Err(interval_error(&unit));
    }
    let (Some(x), Some(y)) = (need_date(&a[1])?, need_date(&a[2])?) else { return Ok(Sql::Null) };
    let months = |d: &IsoDate| i64::from(d.year) * 12 + i64::from(d.month) - 1;
    let units = |size: i64| seconds(&y).div_euclid(size) - seconds(&x).div_euclid(size);
    Ok(Sql::Integer(match unit.as_str() {
        "yyyy" => i64::from(y.year) - i64::from(x.year),
        "q" => months(&y).div_euclid(3) - months(&x).div_euclid(3),
        "m" => months(&y) - months(&x),
        "w" => (y.to_days() - x.to_days()) / 7,
        "ww" => week_index(&y, first) - week_index(&x, first),
        "h" => units(3600),
        "n" => units(60),
        "s" => units(1),
        _ => y.to_days() - x.to_days(),
    }))
}

fn date_add(a: &[Sql]) -> Out {
    let unit = text_of(&a[0]).to_lowercase();
    let months = match unit.as_str() {
        "yyyy" => 12,
        "q" => 3,
        "m" => 1,
        _ => 0,
    };
    let size = match unit.as_str() {
        "y" | "d" | "w" => 86_400,
        "ww" => 7 * 86_400,
        "h" => 3600,
        "n" => 60,
        "s" => 1,
        _ if months > 0 => 0,
        _ => return Err(interval_error(&unit)),
    };
    let (Some(n), Some(d)) = (number_of(&a[1]), need_date(&a[2])?) else { return Ok(Sql::Null) };
    if n.abs() > 1e12 {
        return Ok(Sql::Null);
    }
    let n = n.trunc() as i64;
    if months > 0 {
        // the last day of the month when the month is too short
        let total = i64::from(d.year) * 12 + i64::from(d.month) - 1 + n * months;
        let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u8 + 1);
        if !(1..=9999).contains(&y) {
            return Ok(Sql::Null);
        }
        let mut out = IsoDate::ymd(y as i32, m, d.day.min(days_in_month(y, m)));
        out.secs = d.secs;
        return Ok(date_text(out));
    }
    Ok(from_seconds(seconds(&d) + n * size, d.has_time()).map_or(Sql::Null, date_text))
}

fn date_part(a: &[Sql]) -> Out {
    let unit = text_of(&a[0]).to_lowercase();
    let first = first_day(a, 2)?;
    let Some(d) = need_date(&a[1])? else { return Ok(Sql::Null) };
    let secs = i64::from(d.secs.max(0));
    let new_year = IsoDate::ymd(d.year, 1, 1);
    Ok(Sql::Integer(match unit.as_str() {
        "yyyy" => i64::from(d.year),
        "q" => (i64::from(d.month) + 2) / 3,
        "m" => i64::from(d.month),
        "y" => d.to_days() - new_year.to_days() + 1,
        "d" => i64::from(d.day),
        "w" => weekday(&d, first) + 1,
        "ww" => week_index(&d, first) - week_index(&new_year, first) + 1,
        "h" => secs / 3600,
        "n" => secs / 60 % 60,
        "s" => secs % 60,
        _ => return Err(interval_error(&unit)),
    }))
}

fn count(v: &Sql) -> usize {
    number_of(v).map_or(0, |n| n.clamp(0.0, 1e6) as usize)
}

/// `InStr([start,] text, find [, compare])`: position of the text, ignoring case unless compare is 0.
fn in_str(a: &[Sql]) -> Out {
    let (start, text, find) = if a.len() == 2 { (1, &a[0], &a[1]) } else { (count(&a[0]), &a[1], &a[2]) };
    if *text == Sql::Null || *find == Sql::Null {
        return Ok(Sql::Null);
    }
    if start == 0 {
        return Err("InStr counts positions from 1".into());
    }
    let exact = a.get(3).and_then(number_of) == Some(0.0);
    let (text, find) = (fold(&text_of(text), exact), fold(&text_of(find), exact));
    if find.is_empty() {
        return Ok(Sql::Integer(if text.is_empty() { 0 } else { start as i64 }));
    }
    let at = (start - 1..text.len()).find(|&i| text[i..].starts_with(&find));
    Ok(Sql::Integer(at.map_or(0, |i| i as i64 + 1)))
}

/// One character per position, so that lengths do not change.
fn fold(s: &str, exact: bool) -> Vec<char> {
    s.chars().map(|c| if exact { c } else { c.to_lowercase().next().unwrap_or(c) }).collect()
}

fn in_str_rev(a: &[Sql]) -> Out {
    if a[0] == Sql::Null || a[1] == Sql::Null {
        return Ok(Sql::Null);
    }
    let (text, find) = (fold(&text_of(&a[0]), false), fold(&text_of(&a[1]), false));
    let limit = a.get(2).and_then(number_of).filter(|n| *n > 0.0).map_or(text.len(), |n| (n as usize).min(text.len()));
    let at = (0..limit).rev().find(|&i| i + find.len() <= limit && text[i..].starts_with(&find));
    Ok(Sql::Integer(at.map_or(0, |i| i as i64 + 1)))
}

fn convert_case(a: &[Sql]) -> Out {
    if a[0] == Sql::Null {
        return Ok(Sql::Null);
    }
    let s = text_of(&a[0]);
    Ok(Sql::Text(match number_of(&a[1]).map(|x| x as i64) {
        Some(1) => s.to_uppercase(),
        Some(2) => s.to_lowercase(),
        Some(3) => {
            let mut start = true;
            let mut out = String::new();
            for c in s.chars() {
                if start {
                    out.extend(c.to_uppercase());
                } else {
                    out.extend(c.to_lowercase());
                }
                start = c.is_whitespace();
            }
            out
        }
        _ => return Err("StrConv supports 1 (upper), 2 (lower) and 3 (proper case)".into()),
    }))
}

/// `Partition(number, start, stop, interval)`: the range a number falls in, as `" 21: 40"`.
fn partition(a: &[Sql]) -> Out {
    let whole = |v: &Sql| number_of(v).map(|x| x.round_ties_even()).filter(|x| x.abs() < 1e15).map(|x| x as i64);
    let (Some(n), Some(start), Some(stop), Some(step)) = (whole(&a[0]), whole(&a[1]), whole(&a[2]), whole(&a[3])) else { return Ok(Sql::Null) };
    if start < 0 || stop <= start || step < 1 {
        return Err("Partition needs 0 <= start < stop and an interval of at least 1".into());
    }
    let width = (stop + 1).to_string().len().max((start - 1).to_string().len());
    let side = |x: Option<i64>| format!("{:>width$}", x.map_or_else(String::new, |x| x.to_string()));
    let (low, high) = if n < start {
        (None, Some(start - 1))
    } else if n > stop {
        (Some(stop + 1), None)
    } else {
        let low = start + (n - start) / step * step;
        (Some(low), Some((low + step - 1).min(stop)))
    };
    Ok(Sql::Text(format!("{}:{}", side(low), side(high))))
}

fn truthy(v: &Sql) -> bool {
    number_of(v).is_some_and(|x| x != 0.0)
}

fn math(v: &Sql, f: fn(f64) -> f64) -> Out {
    Ok(number_of(v).map_or(Sql::Null, |x| real(f(x))))
}

const WEEKDAYS: [&str; 7] = ["일", "월", "화", "수", "목", "금", "토"];

fn ranged(v: &Sql, low: i64, high: i64, what: &str) -> Result<Option<i64>, String> {
    match number_of(v).map(|x| x as i64) {
        None => Ok(None),
        Some(n) if (low..=high).contains(&n) => Ok(Some(n)),
        Some(n) => Err(format!("{what} is a number from {low} to {high}, not {n}")),
    }
}

type Function = (&'static str, usize, usize, fn(&[Sql]) -> Out);

const FUNCTIONS: &[Function] = &[
    ("access_add", 2, 2, |a| Ok(add(&a[0], &a[1]))),
    ("access_sub", 2, 2, |a| Ok(subtract(&a[0], &a[1]))),
    ("access_power", 2, 2, |a| Ok(number_of(&a[0]).zip(number_of(&a[1])).map_or(Sql::Null, |(x, y)| real(x.powf(y))))),
    ("access_idiv", 2, 2, |a| Ok(whole_pair(&a[0], &a[1]).map_or(Sql::Null, |(x, y)| Sql::Integer(x.wrapping_div(y))))),
    ("access_mod", 2, 2, |a| Ok(whole_pair(&a[0], &a[1]).map_or(Sql::Null, |(x, y)| Sql::Integer(x.wrapping_rem(y))))),
    ("datediff", 3, 5, date_diff),
    ("dateadd", 3, 3, date_add),
    ("datepart", 2, 4, date_part),
    ("dateserial", 3, 3, |a| {
        let part = |v: &Sql| number_of(v).filter(|x| x.abs() < 1e6).map(|x| x.round_ties_even() as i64);
        let (Some(y), Some(m), Some(d)) = (part(&a[0]), part(&a[1]), part(&a[2])) else { return Ok(Sql::Null) };
        Ok(IsoDate::from_ymd(y, m, d).map_or(Sql::Null, date_text))
    }),
    ("datevalue", 1, 1, |a| Ok(need_date(&a[0])?.map_or(Sql::Null, |d| date_text(d.date_only())))),
    ("timevalue", 1, 1, |a| Ok(need_date(&a[0])?.map_or(Sql::Null, |d| date_text(crate::compat::time_only(i64::from(d.secs.max(0))))))),
    ("timeserial", 3, 3, |a| {
        let part = |v: &Sql| number_of(v).filter(|x| x.abs() < 1e6).map(|x| x.round_ties_even() as i64);
        let (Some(h), Some(m), Some(s)) = (part(&a[0]), part(&a[1]), part(&a[2])) else { return Ok(Sql::Null) };
        let secs = h * 3600 + m * 60 + s;
        Ok(from_seconds(IsoDate::ymd(1899, 12, 30).to_days() * 86_400 + secs, true).map_or(Sql::Null, date_text))
    }),
    ("cdate", 1, 1, |a| Ok(need_date(&a[0])?.map_or(Sql::Null, date_text))),
    ("isdate", 1, 1, |a| Ok(Sql::Integer(-i64::from(date_of(&a[0]).is_some())))),
    ("weekday", 1, 2, |a| {
        let first = first_day(a, 1)?;
        Ok(need_date(&a[0])?.map_or(Sql::Null, |d| Sql::Integer(weekday(&d, first) + 1)))
    }),
    ("weekdayname", 1, 3, |a| {
        let Some(n) = ranged(&a[0], 1, 7, "the weekday")? else { return Ok(Sql::Null) };
        let name = WEEKDAYS[((n - 1 + first_day(a, 2)? - 1) % 7) as usize];
        Ok(Sql::Text(if a.get(1).is_some_and(truthy) { name.to_string() } else { format!("{name}요일") }))
    }),
    ("monthname", 1, 2, |a| Ok(ranged(&a[0], 1, 12, "the month")?.map_or(Sql::Null, |n| Sql::Text(format!("{n}월"))))),
    ("hour", 1, 1, |a| Ok(need_date(&a[0])?.map_or(Sql::Null, |d| Sql::Integer(i64::from(d.secs.max(0)) / 3600)))),
    ("minute", 1, 1, |a| Ok(need_date(&a[0])?.map_or(Sql::Null, |d| Sql::Integer(i64::from(d.secs.max(0)) / 60 % 60)))),
    ("second", 1, 1, |a| Ok(need_date(&a[0])?.map_or(Sql::Null, |d| Sql::Integer(i64::from(d.secs.max(0)) % 60)))),
    ("access_instr", 2, 4, in_str),
    ("instrrev", 2, 3, in_str_rev),
    ("strreverse", 1, 1, |a| Ok(if a[0] == Sql::Null { Sql::Null } else { Sql::Text(text_of(&a[0]).chars().rev().collect()) })),
    ("strconv", 2, 2, convert_case),
    ("strcomp", 2, 3, |a| {
        if a[0] == Sql::Null || a[1] == Sql::Null {
            return Ok(Sql::Null);
        }
        let exact = a.get(2).and_then(number_of) == Some(0.0);
        Ok(Sql::Integer(fold(&text_of(&a[0]), exact).cmp(&fold(&text_of(&a[1]), exact)) as i64))
    }),
    ("access_string", 2, 2, |a| {
        let c = match &a[1] {
            Sql::Integer(n) => u32::try_from(*n).ok().and_then(char::from_u32),
            v => text_of(v).chars().next(),
        };
        Ok(c.map_or(Sql::Null, |c| Sql::Text(std::iter::repeat_n(c, count(&a[0])).collect())))
    }),
    ("chr", 1, 1, |a| {
        let c = number_of(&a[0]).filter(|x| (0.0..1_114_112.0).contains(x)).and_then(|x| char::from_u32(x as u32));
        Ok(c.map_or(Sql::Null, |c| Sql::Text(c.to_string())))
    }),
    ("asc", 1, 1, |a| Ok(text_of(&a[0]).chars().next().map_or(Sql::Null, |c| Sql::Integer(i64::from(u32::from(c)))))),
    ("fix", 1, 1, |a| Ok(number_of(&a[0]).map_or(Sql::Null, |x| if x.abs() < 9e15 { Sql::Integer(x.trunc() as i64) } else { Sql::Real(x) }))),
    ("sgn", 1, 1, |a| Ok(number_of(&a[0]).map_or(Sql::Null, |x| Sql::Integer(i64::from(x > 0.0) - i64::from(x < 0.0))))),
    // natural logarithm, as in Access
    ("log", 1, 1, |a| math(&a[0], f64::ln)),
    ("exp", 1, 1, |a| math(&a[0], f64::exp)),
    ("sin", 1, 1, |a| math(&a[0], f64::sin)),
    ("cos", 1, 1, |a| math(&a[0], f64::cos)),
    ("tan", 1, 1, |a| math(&a[0], f64::tan)),
    ("atn", 1, 1, |a| math(&a[0], f64::atan)),
    ("cbool", 1, 1, |a| Ok(number_of(&a[0]).map_or(Sql::Null, |x| Sql::Integer(-i64::from(x != 0.0))))),
    ("ccur", 1, 1, |a| Ok(number_of(&a[0]).map_or(Sql::Null, |x| real((x * 1e4).round_ties_even() / 1e4)))),
    ("csng", 1, 1, |a| Ok(number_of(&a[0]).map_or(Sql::Null, real))),
    ("cvar", 1, 1, |a| Ok(a[0].clone())),
    ("partition", 4, 4, partition),
    ("choose", 2, 100, |a| {
        let at = number_of(&a[0]).filter(|n| *n >= 1.0).map(|n| n as usize);
        Ok(at.and_then(|i| a.get(i)).cloned().unwrap_or(Sql::Null))
    }),
    ("switch", 2, 100, |a| {
        if a.len() % 2 == 1 {
            return Err("Switch needs pairs of a condition and a value".into());
        }
        Ok(a.chunks(2).find(|p| truthy(&p[0])).map_or(Sql::Null, |p| p[1].clone()))
    }),
];

pub fn register(c: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    for &(name, least, most, f) in FUNCTIONS {
        c.create_scalar_function(name, -1, flags, move |ctx| {
            let shown = name.trim_start_matches("access_");
            let fail = |e: String| rusqlite::Error::UserFunctionError(e.into());
            if ctx.len() < least || ctx.len() > most {
                return Err(fail(format!("{shown} takes {least} to {most} arguments")));
            }
            let values = (0..ctx.len()).map(|i| ctx.get::<Sql>(i)).collect::<rusqlite::Result<Vec<_>>>()?;
            f(&values).map_err(fail)
        })?;
    }
    Ok(())
}
