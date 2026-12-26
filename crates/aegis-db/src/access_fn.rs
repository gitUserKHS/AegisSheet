//! Access functions and operators SQLite does not have: dates, text, conversions, choices.

use crate::access_format::{format_date_time, format_value, format_with, WEEKDAYS};
use crate::engine::{number_of, tagged_decimal, text_of};
use aegis_core::date::{days_in_month, IsoDate};
use aegis_core::Decimal128;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value as Sql;
use rusqlite::Connection;

type Out = Result<Sql, String>;

pub(crate) fn date_of(v: &Sql) -> Option<IsoDate> {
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
        Sql::Integer(_) | Sql::Real(_) => Ok(number_of(v).and_then(from_serial)),
        _ => Ok(date_of(v)),
    }
}

/// Year, month or day of a date.
pub(crate) fn year_month_day(v: &Sql, part: usize) -> Sql {
    let d = need_date(v).ok().flatten();
    d.map_or(Sql::Null, |d| Sql::Integer([i64::from(d.year), i64::from(d.month), i64::from(d.day)][part.min(2)]))
}

/// Days since 1899-12-30, as Access counts; before it the time still counts forwards from the day.
pub(crate) fn serial(d: &IsoDate) -> f64 {
    let days = (d.to_days() - IsoDate::ymd(1899, 12, 30).to_days()) as f64;
    let time = f64::from(d.secs.max(0)) / 86_400.0;
    if days < 0.0 {
        days - time
    } else {
        days + time
    }
}

/// The date of a number.
pub(crate) fn from_serial(x: f64) -> Option<IsoDate> {
    if !(-657_434.0..2_958_466.0).contains(&x) {
        return None;
    }
    let secs = (x.fract().abs() * 86_400.0).round() as i64;
    let day = x.trunc() as i64 + IsoDate::ymd(1899, 12, 30).to_days();
    // a time without a date keeps its time, also at midnight
    from_seconds(day * 86_400 + secs, secs != 0 || x.trunc() == 0.0)
}

/// A date as the cells of a table and the date functions write it; other texts are not dates here.
fn cell_date(v: &Sql) -> Option<IsoDate> {
    match v {
        Sql::Text(s) if s.len() >= 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' && s.starts_with(|c: char| c.is_ascii_digit()) => {
            IsoDate::parse_loose(s)
        }
        _ => None,
    }
}

/// The number a value counts as: dates count their days.
fn num(v: &Sql) -> Option<f64> {
    number_of(v).or_else(|| cell_date(v).map(|d| serial(&d)))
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

/// A whole result as an integer when both operands were integers, as SQLite does. Null when one of
/// them is no number: Access refuses to calculate with other texts.
fn plain(a: &Sql, b: &Sql, whole: fn(i64, i64) -> Option<i64>, real_op: fn(f64, f64) -> f64) -> Sql {
    if let (Sql::Integer(x), Sql::Integer(y)) = (a, b) {
        if let Some(v) = whole(*x, *y) {
            return Sql::Integer(v);
        }
    }
    num(a).zip(num(b)).map_or(Sql::Null, |(x, y)| real(real_op(x, y)))
}

fn add(a: &Sql, b: &Sql) -> Sql {
    if *a == Sql::Null || *b == Sql::Null {
        return Sql::Null;
    }
    let (date, days) = match (cell_date(a), cell_date(b)) {
        (Some(d), None) => (d, number_of(b)),
        (None, Some(d)) => (d, number_of(a)),
        (Some(x), Some(y)) if time_share(&y).is_some() => (x, time_share(&y)),
        (Some(x), Some(y)) if time_share(&x).is_some() => (y, time_share(&x)),
        (None, None) if matches!((a, b), (Sql::Text(_), Sql::Text(_))) => return Sql::Text(text_of(a) + &text_of(b)),
        _ => return plain(a, b, i64::checked_add, |x, y| x + y),
    };
    match (days, a, b) {
        // a date column joined with a text
        (None, Sql::Text(x), Sql::Text(y)) => Sql::Text(format!("{x}{y}")),
        _ => shift(date, days),
    }
}

fn shift(date: IsoDate, days: Option<f64>) -> Sql {
    let Some(days) = days.filter(|n| n.abs() < 4e6) else { return Sql::Null };
    from_seconds(seconds(&date) + (days * 86_400.0).round() as i64, date.has_time()).map_or(Sql::Null, date_text)
}

fn subtract(a: &Sql, b: &Sql) -> Sql {
    if *a == Sql::Null || *b == Sql::Null {
        return Sql::Null;
    }
    match (cell_date(a), cell_date(b)) {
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
    let whole = |v: &Sql| num(v).map(|x| x.round_ties_even()).filter(|x| x.abs() < 9e18).map(|x| x as i64);
    Some((whole(a)?, whole(b)?)).filter(|p| p.1 != 0)
}

fn interval_error(name: &str) -> String {
    format!("'{name}' is not a date interval (yyyy, q, m, y, d, w, ww, h, n, s)")
}

/// Sunday = 0 of the date, counted from the first day of the week (1 = Sunday).
pub(crate) fn weekday(d: &IsoDate, first: i64) -> i64 {
    (i64::from(d.iso_weekday()) % 7 - (first - 1)).rem_euclid(7)
}

/// Number of the week a day falls in, counted from a fixed week.
fn week_index(d: &IsoDate, first: i64) -> i64 {
    (d.to_days() - weekday(d, first)).div_euclid(7)
}

/// The week of the year. `kind`: week 1 holds 1 January (1), is the first with four days (2) or the
/// first whole one (3).
pub(crate) fn week_number(d: &IsoDate, first: i64, kind: i64) -> i64 {
    if !(2..=3).contains(&kind) {
        return week_index(d, first) - week_index(&IsoDate::ymd(d.year, 1, 1), first) + 1;
    }
    let start = |year: i32| {
        let day = IsoDate::ymd(year, 1, 1);
        let gone = weekday(&day, first);
        let counts = 7 - gone >= if kind == 2 { 4 } else { 7 };
        day.to_days() - gone + if counts { 0 } else { 7 }
    };
    let days = d.to_days();
    let from = [start(d.year + 1), start(d.year), start(d.year - 1)].into_iter().find(|s| *s <= days).unwrap_or(days);
    (days - from) / 7 + 1
}

/// The kind of the first week of a year, an argument of its own.
fn first_week(a: &[Sql], at: usize) -> i64 {
    a.get(at).and_then(number_of).map_or(1, |n| n as i64)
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
    let n = match unit.as_str() {
        "yyyy" => i64::from(y.year) - i64::from(x.year),
        "q" => months(&y).div_euclid(3) - months(&x).div_euclid(3),
        "m" => months(&y) - months(&x),
        "w" => (y.to_days() - x.to_days()) / 7,
        "ww" => week_index(&y, first) - week_index(&x, first),
        "h" => units(3600),
        "n" => units(60),
        "s" => units(1),
        _ => y.to_days() - x.to_days(),
    };
    // the result is a Long
    Ok(long(n as f64))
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
        "ww" => week_number(&d, first, first_week(a, 3)),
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
    Ok(num(v).map_or(Sql::Null, |x| real(f(x))))
}

/// A rounded number within the limits of its type; Null when it does not fit.
fn fits(v: &Sql, low: f64, high: f64) -> Sql {
    num(v).map(|x| x.round_ties_even()).filter(|x| (low..=high).contains(x)).map_or(Sql::Null, |x| Sql::Integer(x as i64))
}

fn long(x: f64) -> Sql {
    fits(&Sql::Real(x), f64::from(i32::MIN), f64::from(i32::MAX))
}

/// `Hex` and `Oct`: negative numbers as a Long, or as 64 bits when they were not whole numbers.
fn digits(v: &Sql, show: fn(u64) -> String) -> Sql {
    let Some(x) = num(v).map(|x| x.round_ties_even()).filter(|x| x.abs() < 9e18) else { return Sql::Null };
    let n = x as i64;
    let small = matches!(v, Sql::Integer(_)) && i32::try_from(n).is_ok();
    Sql::Text(show(if small { u64::from(n as i32 as u32) } else { n as u64 }))
}

/// `Replace(text, find, new [, start [, count [, compare]]])`, ignoring case unless compare is 0.
fn replace(a: &[Sql]) -> Out {
    if a[..3].contains(&Sql::Null) {
        return Ok(Sql::Null);
    }
    let text: Vec<char> = text_of(&a[0]).chars().collect();
    let start = a.get(3).and_then(number_of).map_or(1, |n| n as i64);
    if start < 1 {
        return Err("Replace counts positions from 1".into());
    }
    let mut left = a.get(4).and_then(number_of).map_or(-1, |n| n as i64);
    let exact = a.get(5).and_then(number_of) == Some(0.0);
    let (folded, find) = (fold(&text.iter().collect::<String>(), exact), fold(&text_of(&a[1]), exact));
    let new = text_of(&a[2]);
    let mut out = String::new();
    let mut i = (start - 1) as usize;
    while i < text.len() {
        if left != 0 && !find.is_empty() && folded[i..].starts_with(&find) {
            out.push_str(&new);
            i += find.len();
            left -= 1;
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    Ok(Sql::Text(out))
}

/// The number a text begins with. Spaces do not count, and `&H` starts a hexadecimal number.
fn val(v: &Sql) -> Sql {
    if *v == Sql::Null {
        return Sql::Null;
    }
    let t: String = text_of(v).chars().filter(|c| !c.is_whitespace()).collect();
    for (mark, base) in [("&H", 16), ("&O", 8)] {
        if let Some(rest) = t.get(..2).filter(|m| m.eq_ignore_ascii_case(mark)).and(t.get(2..)) {
            let end = rest.find(|c: char| !c.is_digit(base)).unwrap_or(rest.len());
            return Sql::Integer(i64::from_str_radix(&rest[..end], base).unwrap_or(0));
        }
    }
    let end = (0..=t.len().min(400))
        .rev()
        .filter(|&i| t.is_char_boundary(i))
        .find(|&i| t[..i].ends_with(|c: char| c.is_ascii_digit() || c == '.') && t[..i].parse::<f64>().is_ok_and(f64::is_finite));
    Sql::Real(end.and_then(|i| t[..i].parse().ok()).unwrap_or(0.0))
}

/// A Like pattern of Access: `*`, `?`, `#`, `[a-z]` and `[!a-z]`, ignoring case.
fn like(text: &[char], pattern: &[char]) -> bool {
    // where to go on after the last `*`
    let mut again: Option<(usize, usize)> = None;
    let (mut t, mut p) = (0, 0);
    loop {
        if pattern.get(p) == Some(&'*') {
            again = Some((t, p + 1));
            p += 1;
            continue;
        }
        if p == pattern.len() && t == text.len() {
            return true;
        }
        let step = text.get(t).and_then(|&c| one(c, &pattern[p..]));
        if let Some(n) = step {
            t += 1;
            p += n;
            continue;
        }
        match again {
            Some((from, after)) if from < text.len() => {
                again = Some((from + 1, after));
                (t, p) = (from + 1, after);
            }
            _ => return false,
        }
    }
}

/// How much of the pattern the character `c` uses up, when it fits.
fn one(c: char, pattern: &[char]) -> Option<usize> {
    match *pattern.first()? {
        '?' => Some(1),
        '#' => c.is_ascii_digit().then_some(1),
        '[' => {
            let not = pattern.get(1) == Some(&'!');
            let from = if not { 2 } else { 1 };
            // a `]` right after the bracket is a character
            let end = (from + 1..pattern.len()).find(|&k| pattern[k] == ']')?;
            let set = &pattern[from..end];
            let mut found = false;
            let mut k = 0;
            while k < set.len() {
                if set.get(k + 1) == Some(&'-') && k + 2 < set.len() {
                    found |= (set[k]..=set[k + 2]).contains(&c);
                    k += 3;
                } else {
                    found |= set[k] == c;
                    k += 1;
                }
            }
            (found != not).then_some(end + 1)
        }
        x => (x == c).then_some(1),
    }
}

/// `text LIKE pattern ESCAPE mark`. The mark `*` stands for a pattern of Access, in which `%` and `_`
/// work as in other databases when it holds nothing else; the mark `%` for ALike.
fn like_function(a: &[Sql]) -> Out {
    let (pattern, text) = (&a[0], &a[1]);
    if *pattern == Sql::Null || *text == Sql::Null {
        return Ok(Sql::Null);
    }
    let mark = a.get(2).map(text_of).unwrap_or_default();
    let (pattern, text) = (fold(&text_of(pattern), false), fold(&text_of(text), false));
    if mark == "*" && (pattern.iter().any(|c| matches!(c, '*' | '?' | '#' | '[')) || !pattern.iter().any(|c| matches!(c, '%' | '_'))) {
        return Ok(Sql::Integer(i64::from(like(&text, &pattern))));
    }
    let escape = mark.chars().next().filter(|c| !matches!(c, '*' | '%'));
    // written as a pattern of Access
    let mut own = Vec::new();
    let mut chars = pattern.into_iter();
    while let Some(c) = chars.next() {
        let c = if Some(c) == escape { Err(chars.next().unwrap_or(c)) } else { Ok(c) };
        match c {
            Ok('%') => own.push('*'),
            Ok('_') => own.push('?'),
            Ok(c) | Err(c) if matches!(c, '*' | '?' | '#' | '[') => own.extend(['[', c, ']']),
            Ok(c) | Err(c) => own.push(c),
        }
    }
    Ok(Sql::Integer(i64::from(like(&text, &own))))
}

/// The order of texts in a Korean database: signs, digits, Hangul, Latin letters, Kana. Case and
/// the two shapes of Kana and of wide letters are equal; `-` and `'` only decide between equals.
pub fn compare_texts(a: &str, b: &str) -> std::cmp::Ordering {
    compare_in_order(a, b, false)
}

/// `latin_first` as `StrComp` has it, which orders in the way of Windows and not of the database.
fn compare_in_order(a: &str, b: &str, latin_first: bool) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() && a.eq_ignore_ascii_case(b) {
        return std::cmp::Ordering::Equal;
    }
    fn key(c: char) -> (u8, u32, u32) {
        let c = match u32::from(c) {
            n @ 0xFF01..=0xFF5E => char::from_u32(n - 0xFEE0).unwrap_or(c),
            n @ 0x30A1..=0x30F6 => char::from_u32(n - 0x60).unwrap_or(c),
            _ => c,
        };
        let low = c.to_lowercase().next().unwrap_or(c);
        let n = u32::from(low);
        match low {
            'a'..='z' => (4, n, 0),
            '0'..='9' => (1, n, 0),
            '①'..='⑨' => (1, n - 0x2460 + u32::from('1'), 1),
            // a consonant alone comes before the syllables that begin with it
            'ㄱ'..='ㅎ' => {
                const FIRST: &str = "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ";
                match FIRST.chars().position(|x| x == low) {
                    Some(i) => (2, 0xAC00 + i as u32 * 588, 0),
                    None => (2, 0xAC00, n),
                }
            }
            '가'..='힣' => (2, n, 1),
            '\u{4E00}'..='\u{9FFF}' => (3, n, 0),
            '\u{00C0}'..='\u{00FF}' => {
                const BASE: &[u8; 32] = b"aaaaaaaceeeeiiiidnooooo~ouuuuyts";
                (4, u32::from(BASE[(n - 0xC0) as usize % 32]), n)
            }
            'ぁ'..='ゖ' => (5, n, 0),
            c if c.is_alphabetic() => (4, n, 0),
            _ => (0, SIGNS.chars().position(|x| x == low).map_or(1000 + n, |i| i as u32), 0),
        }
    }
    const SIGNS: &str = " _!\"#%&()*,./:;?@[\\]^`{|}~+<=>$";
    let light = |c: &char| !matches!(c, '-' | '\'');
    let place = |k: (u8, u32, u32)| match k.0 {
        4 if latin_first => (2, k.1, k.2),
        2 | 3 if latin_first => (k.0 + 1, k.1, k.2),
        _ => k,
    };
    let rest = |s: &str| s.char_indices().filter(|(_, c)| !light(c)).map(|(i, c)| (std::cmp::Reverse(i), c)).collect::<Vec<_>>();
    a.chars().filter(light).map(key).map(place).cmp(b.chars().filter(light).map(key).map(place)).then_with(|| rest(a).cmp(&rest(b)))
}

/// True, False or Null.
fn truth(v: &Sql) -> Option<bool> {
    (*v != Sql::Null).then(|| truthy(v))
}

fn yes(v: Option<bool>) -> Out {
    Ok(v.map_or(Sql::Null, |b| Sql::Integer(-i64::from(b))))
}

/// The arguments of a loan function from `at` on, with what the ones left out stand for.
fn amounts<const N: usize>(a: &[Sql], usual: [f64; N]) -> Option<[f64; N]> {
    let mut out = usual;
    for (i, x) in out.iter_mut().enumerate() {
        match a.get(i) {
            Some(Sql::Null) => return None,
            Some(v) => *x = num(v)?,
            None => {}
        }
    }
    Some(out)
}

/// What payments of 1 are worth at the end, and what 1 grows to.
fn growth(rate: f64, periods: f64, due: f64) -> (f64, f64) {
    if rate == 0.0 {
        return (periods, 1.0);
    }
    let grown = (1.0 + rate).powf(periods);
    ((grown - 1.0) / rate * (1.0 + rate * due), grown)
}

fn payment(rate: f64, periods: f64, now: f64, end: f64, due: f64) -> f64 {
    let (paid, grown) = growth(rate, periods, due);
    -(now * grown + end) / paid
}

fn worth(rate: f64, periods: f64, pay: f64, now: f64, due: f64) -> f64 {
    let (paid, grown) = growth(rate, periods, due);
    -(now * grown + pay * paid)
}

/// The interest in payment number `at`.
fn interest([rate, at, periods, now, end, due]: [f64; 6]) -> Option<f64> {
    if at < 1.0 || at > periods {
        return None;
    }
    let pay = payment(rate, periods, now, end, due);
    Some(if due == 0.0 {
        worth(rate, at - 1.0, pay, now, 0.0) * rate
    } else if at == 1.0 {
        0.0
    } else {
        (worth(rate, at - 2.0, pay, now, 1.0) - pay) * rate
    })
}

fn rate_of([periods, pay, now, end, due, guess]: [f64; 6]) -> Option<f64> {
    let miss = |rate: f64| {
        let (paid, grown) = growth(rate, periods, due);
        now * grown + pay * paid + end
    };
    let (mut x0, mut x1) = (guess, guess * 1.1 + 0.001);
    for _ in 0..100 {
        let (y0, y1) = (miss(x0), miss(x1));
        if (y1 - y0).abs() < f64::MIN_POSITIVE {
            break;
        }
        let next = x1 - y1 * (x1 - x0) / (y1 - y0);
        if !next.is_finite() || next <= -1.0 {
            return None;
        }
        (x0, x1) = (x1, next);
        if (x1 - x0).abs() < 1e-14 {
            break;
        }
    }
    (miss(x1).abs() < 1e-6 * (now.abs() + pay.abs() + end.abs()).max(1.0)).then_some(x1)
}

fn money(x: Option<f64>) -> Out {
    Ok(x.map_or(Sql::Null, real))
}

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
    ("access_power", 2, 2, |a| Ok(num(&a[0]).zip(num(&a[1])).map_or(Sql::Null, |(x, y)| real(x.powf(y))))),
    ("access_mul", 2, 2, |a| Ok(plain(&a[0], &a[1], i64::checked_mul, |x, y| x * y))),
    ("access_div", 2, 2, |a| Ok(num(&a[0]).zip(num(&a[1])).filter(|p| p.1 != 0.0).map_or(Sql::Null, |(x, y)| real(x / y)))),
    ("access_neg", 1, 1, |a| Ok(plain(&Sql::Integer(0), &a[0], i64::checked_sub, |x, y| x - y))),
    ("access_yes", 1, 1, |a| yes(truth(&a[0]))),
    ("access_xor", 2, 2, |a| yes(truth(&a[0]).zip(truth(&a[1])).map(|(x, y)| x != y))),
    ("access_eqv", 2, 2, |a| yes(truth(&a[0]).zip(truth(&a[1])).map(|(x, y)| x == y))),
    ("access_imp", 2, 2, |a| {
        yes(match (truth(&a[0]), truth(&a[1])) {
            (Some(false), _) | (_, Some(true)) => Some(true),
            (Some(true), Some(false)) => Some(false),
            _ => None,
        })
    }),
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
        if [h, m, s].iter().any(|x| x.abs() > 32_767) {
            return Ok(Sql::Null);
        }
        let secs = h * 3600 + m * 60 + s;
        Ok(from_serial(secs as f64 / 86_400.0).map_or(Sql::Null, date_text))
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
    ("monthname", 1, 2, |a| {
        let short = a.get(1).is_some_and(truthy);
        Ok(ranged(&a[0], 1, 12, "the month")?.map_or(Sql::Null, |n| Sql::Text(if short { n.to_string() } else { format!("{n}월") })))
    }),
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
        let (x, y) = (text_of(&a[0]), text_of(&a[1]));
        Ok(Sql::Integer(if exact { x.cmp(&y) } else { compare_in_order(&x, &y, true) } as i64))
    }),
    ("access_string", 2, 2, |a| {
        let c = match &a[1] {
            Sql::Integer(n) => u32::try_from(*n).ok().and_then(char::from_u32),
            v => text_of(v).chars().next(),
        };
        Ok(c.map_or(Sql::Null, |c| Sql::Text(std::iter::repeat_n(c, count(&a[0])).collect())))
    }),
    ("chr", 1, 1, |a| {
        // codes of the Korean code page above 127, also as the negative numbers Asc gives
        let code = number_of(&a[0]).map(|x| if x < 0.0 { x + 65_536.0 } else { x }).filter(|x| (0.0..65_536.0).contains(x));
        let c = code.and_then(|x| if x < 1.0 { Some('\0') } else { aegis_core::codepage::char_of(x as u32) });
        Ok(c.map_or(Sql::Null, |c| Sql::Text(c.to_string())))
    }),
    ("chrw", 1, 1, |a| {
        let c = number_of(&a[0]).map(|x| if x < 0.0 { x + 65_536.0 } else { x }).and_then(|x| char::from_u32(x as u32));
        Ok(c.map_or(Sql::Null, |c| Sql::Text(c.to_string())))
    }),
    // the code in the Korean code page, as a 16-bit number
    ("asc", 1, 1, |a| {
        let code = |c: char| i64::from(aegis_core::codepage::code_of(c) as u16 as i16);
        Ok(text_of(&a[0]).chars().next().map_or(Sql::Null, |c| Sql::Integer(code(c))))
    }),
    ("ascw", 1, 1, |a| Ok(text_of(&a[0]).encode_utf16().next().map_or(Sql::Null, |c| Sql::Integer(i64::from(c as i16))))),
    ("fix", 1, 1, |a| {
        Ok(match number_of(&a[0]) {
            Some(x) if x.abs() < 9e15 => Sql::Integer(x.trunc() as i64),
            Some(x) => Sql::Real(x),
            None => day_of(&a[0]).unwrap_or(Sql::Null),
        })
    }),
    ("sgn", 1, 1, |a| Ok(num(&a[0]).map_or(Sql::Null, |x| Sql::Integer(i64::from(x > 0.0) - i64::from(x < 0.0))))),
    ("cint", 1, 1, |a| Ok(fits(&a[0], -32_768.0, 32_767.0))),
    ("clng", 1, 1, |a| Ok(fits(&a[0], f64::from(i32::MIN), f64::from(i32::MAX)))),
    ("cbyte", 1, 1, |a| Ok(fits(&a[0], 0.0, 255.0))),
    ("cdbl", 1, 1, |a| Ok(num(&a[0]).map_or(Sql::Null, Sql::Real))),
    ("access_hex", 1, 1, |a| Ok(digits(&a[0], |n| format!("{n:X}")))),
    ("oct", 1, 1, |a| Ok(digits(&a[0], |n| format!("{n:o}")))),
    ("str", 1, 1, |a| {
        Ok(num(&a[0]).map_or(Sql::Null, |x| {
            let shown = text_of(&Sql::Real(x));
            // no zero before the point
            let shown = shown.strip_prefix("-0.").map(|r| format!("-.{r}")).or_else(|| shown.strip_prefix("0.").map(|r| format!(".{r}"))).unwrap_or(shown);
            Sql::Text(if x < 0.0 { shown } else { format!(" {shown}") })
        }))
    }),
    ("val", 1, 1, |a| Ok(val(&a[0]))),
    ("access_len", 1, 1, |a| Ok(if a[0] == Sql::Null { Sql::Null } else { Sql::Integer(text_of(&a[0]).chars().count() as i64) })),
    ("access_replace", 3, 6, replace),
    ("access_format", 1, 4, |a| {
        let (first, week) = (first_day(a, 2)?, first_week(a, 3));
        Ok(Sql::Text(format_value(&a[0], &a.get(1).map(text_of).unwrap_or_default(), first, week)))
    }),
    ("formatnumber", 1, 5, |a| format_with(a, 2, "", "", 1.0)),
    ("formatcurrency", 1, 5, |a| format_with(a, 0, "₩", "", 1.0)),
    ("formatpercent", 1, 5, |a| format_with(a, 2, "", "%", 100.0)),
    ("formatdatetime", 1, 2, format_date_time),
    ("typename", 1, 1, |a| {
        Ok(Sql::Text(
            match &a[0] {
                Sql::Null => "Null",
                Sql::Integer(_) => "Long",
                Sql::Real(_) => "Double",
                Sql::Blob(_) => "Decimal",
                v if cell_date(v).is_some() => "Date",
                _ => "String",
            }
            .into(),
        ))
    }),
    ("vartype", 1, 1, |a| {
        Ok(Sql::Integer(match &a[0] {
            Sql::Null => 1,
            Sql::Integer(_) => 3,
            Sql::Real(_) => 5,
            Sql::Blob(_) => 14,
            v if cell_date(v).is_some() => 7,
            _ => 8,
        }))
    }),
    ("pmt", 3, 5, |a| money(amounts(a, [0.0; 5]).filter(|x| x[1] != 0.0).map(|[r, n, p, f, t]| payment(r, n, p, f, t)))),
    ("fv", 3, 5, |a| money(amounts(a, [0.0; 5]).map(|[r, n, p, v, t]| worth(r, n, p, v, t)))),
    ("pv", 3, 5, |a| {
        money(amounts(a, [0.0; 5]).map(|[r, n, p, f, t]| {
            let (paid, grown) = growth(r, n, t);
            -(p * paid + f) / grown
        }))
    }),
    ("nper", 3, 5, |a| {
        money(amounts(a, [0.0; 5]).map(|[r, p, v, f, t]| {
            if r == 0.0 {
                return -(v + f) / p;
            }
            let p = p * (1.0 + r * t);
            ((p - f * r) / (p + v * r)).ln() / (1.0 + r).ln()
        }))
    }),
    ("ipmt", 4, 6, |a| money(amounts(a, [0.0; 6]).and_then(interest))),
    ("ppmt", 4, 6, |a| money(amounts(a, [0.0; 6]).and_then(|x| Some(payment(x[0], x[2], x[3], x[4], x[5]) - interest(x)?)))),
    ("rate", 3, 6, |a| money(amounts(a, [0.0, 0.0, 0.0, 0.0, 0.0, 0.1]).and_then(rate_of))),
    ("sln", 3, 3, |a| money(amounts(a, [0.0; 3]).filter(|x| x[2] != 0.0).map(|[c, s, l]| (c - s) / l))),
    ("syd", 4, 4, |a| money(amounts(a, [0.0; 4]).filter(|x| x[2] > 0.0).map(|[c, s, l, p]| (c - s) * (l - p + 1.0) * 2.0 / (l * (l + 1.0))))),
    ("ddb", 4, 5, |a| {
        money(amounts(a, [0.0, 0.0, 0.0, 0.0, 2.0]).filter(|x| x[2] > 0.0 && (1.0..=1e5).contains(&x[3])).map(|[cost, salvage, life, period, factor]| {
            let (mut left, mut now) = (cost, 0.0);
            for _ in 0..period as u32 {
                now = (left * (factor / life).min(1.0)).min((left - salvage).max(0.0));
                left -= now;
            }
            now
        }))
    }),
    // natural logarithm, as in Access
    ("log", 1, 1, |a| math(&a[0], f64::ln)),
    ("exp", 1, 1, |a| math(&a[0], f64::exp)),
    ("sin", 1, 1, |a| math(&a[0], f64::sin)),
    ("cos", 1, 1, |a| math(&a[0], f64::cos)),
    ("tan", 1, 1, |a| math(&a[0], f64::tan)),
    ("atn", 1, 1, |a| math(&a[0], f64::atan)),
    ("cbool", 1, 1, |a| {
        Ok(match text_of(&a[0]).trim().to_ascii_lowercase().as_str() {
            "true" => Sql::Integer(-1),
            "false" => Sql::Integer(0),
            _ => num(&a[0]).map_or(Sql::Null, |x| Sql::Integer(-i64::from(x != 0.0))),
        })
    }),
    ("ccur", 1, 1, |a| {
        // halves as they are written, not as the nearest binary number
        let written = |x: f64| format!("{:.9}", x * 1e4).parse::<f64>().unwrap_or(x * 1e4);
        Ok(num(&a[0]).map_or(Sql::Null, |x| real(written(x).round_ties_even() / 1e4)))
    }),
    // halves go to the even digit
    ("access_round", 1, 2, |a| {
        let places = a.get(1).map_or(Some(0.0), num).map(|n| n.round_ties_even());
        let (Some(x), Some(places)) = (num(&a[0]), places) else { return Ok(Sql::Null) };
        if !(0.0..=22.0).contains(&places) {
            return Err("Round needs 0 to 22 decimal places".into());
        }
        let exact = match &a[0] {
            Sql::Blob(b) => tagged_decimal(b),
            _ => Decimal128::parse(&format!("{x}")),
        };
        let Some(d) = exact.and_then(|d| d.round_even(places as i32)) else { return Ok(real(x)) };
        Ok(match (&a[0], d.to_i64_exact()) {
            (Sql::Integer(i), _) => Sql::Integer(*i),
            _ => real(d.to_string().parse().unwrap_or_else(|_| d.to_f64())),
        })
    }),
    ("csng", 1, 1, |a| Ok(num(&a[0]).map_or(Sql::Null, real))),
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

/// The collation of text columns.
pub(crate) const TEXT_COLLATION: &str = "AEGIS_TEXT";

pub fn register(c: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    c.create_collation(TEXT_COLLATION, compare_texts)?;
    c.create_scalar_function("like", 3, flags, |ctx| {
        let values = (0..ctx.len()).map(|i| crate::engine::stored(ctx.get_raw(i))).collect::<Vec<_>>();
        like_function(&values).map_err(|e| rusqlite::Error::UserFunctionError(e.into()))
    })?;
    for &(name, least, most, f) in FUNCTIONS {
        c.create_scalar_function(name, -1, flags, move |ctx| {
            let shown = name.trim_start_matches("access_");
            let fail = |e: String| rusqlite::Error::UserFunctionError(e.into());
            if ctx.len() < least || ctx.len() > most {
                return Err(fail(format!("{shown} takes {least} to {most} arguments")));
            }
            let values = (0..ctx.len()).map(|i| crate::engine::stored(ctx.get_raw(i))).collect::<Vec<_>>();
            f(&values).map_err(fail)
        })?;
    }
    Ok(())
}
