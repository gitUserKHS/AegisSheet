//! `Format` and the functions around it, as Access writes numbers, texts and dates in Korea.

use crate::access_fn::{date_of, serial, week_number, weekday};
use crate::engine::{number_of, text_of};
use aegis_core::date::IsoDate;
use aegis_core::formula::numfmt::format_pattern;
use aegis_core::value::Value;
use rusqlite::types::Value as Sql;

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub(crate) const WEEKDAYS: [&str; 7] = ["일", "월", "화", "수", "목", "금", "토"];

fn half(d: &IsoDate) -> (&'static str, i32) {
    let h = d.secs.max(0) / 3600;
    (if h < 12 { "오전" } else { "오후" }, if h % 12 == 0 { 12 } else { h % 12 })
}

fn short_date(d: &IsoDate) -> String {
    format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)
}

fn long_date(d: &IsoDate) -> String {
    format!("{}년 {}월 {}일 {}요일", d.year, d.month, d.day, WEEKDAYS[weekday(d, 1) as usize])
}

fn long_time(d: &IsoDate) -> String {
    let (word, h) = half(d);
    let s = d.secs.max(0);
    format!("{word} {h}:{:02}:{:02}", s / 60 % 60, s % 60)
}

/// The date, the time, or both, whichever there is.
fn general_date(d: &IsoDate) -> String {
    if d.secs <= 0 && serial(d) != 0.0 {
        short_date(d)
    } else if serial(d).trunc() == 0.0 {
        long_time(d)
    } else {
        format!("{} {}", short_date(d), long_time(d))
    }
}

/// The parts of a pattern between the `;` outside quotes.
fn sections(pattern: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let (mut quoted, mut escaped) = (false, false);
    for c in pattern.chars() {
        if c == ';' && !quoted && !escaped {
            out.push(String::new());
            continue;
        }
        quoted ^= c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out
}

/// The characters of a pattern that are not quoted or escaped.
fn bare(pattern: &str) -> Vec<char> {
    let (mut quoted, mut escaped) = (false, false);
    let mut out = Vec::new();
    for c in pattern.chars() {
        if escaped {
            escaped = false;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == '\\' {
            escaped = true;
        } else if !quoted {
            out.push(c);
        }
    }
    out
}

/// `@@@-@@@@`, `&`, `<`, `>` and `!`.
fn format_text(text: &str, pattern: &str) -> String {
    let marks = bare(pattern);
    let text = if marks.contains(&'<') {
        text.to_lowercase()
    } else if marks.contains(&'>') {
        text.to_uppercase()
    } else {
        text.to_string()
    };
    let places = marks.iter().filter(|c| matches!(c, '@' | '&')).count();
    if places == 0 && marks.iter().all(|c| matches!(c, '<' | '>' | '!')) && !pattern.contains(['"', '\\']) {
        return text;
    }
    let chars: Vec<char> = text.chars().collect();
    let from_left = marks.contains(&'!');
    // characters without a place of their own go before the first, or are lost with `!`
    let extra = chars.len().saturating_sub(places);
    let missing = places.saturating_sub(chars.len());
    let mut taken = extra;
    let mut place = 0;
    let mut out = String::new();
    let (mut quoted, mut escaped) = (false, false);
    for c in pattern.chars() {
        if escaped || (quoted && c != '"') {
            escaped = false;
            out.push(c);
            continue;
        }
        match c {
            '"' => quoted = !quoted,
            '\\' => escaped = true,
            '<' | '>' | '!' => {}
            '@' | '&' => {
                if place == 0 && !from_left {
                    out.extend(&chars[..extra]);
                }
                let filled = if from_left { place < places - missing } else { place >= missing };
                if filled {
                    out.extend(chars.get(taken));
                    taken += 1;
                } else if c == '@' {
                    out.push(' ');
                }
                place += 1;
            }
            c => out.push(c),
        }
    }
    out
}

fn is_date_pattern(pattern: &str) -> bool {
    let marks = bare(pattern);
    !marks.iter().any(|c| matches!(c, '0' | '#'))
        && marks.iter().any(|c| matches!(c.to_ascii_lowercase(), 'y' | 'm' | 'd' | 'h' | 'n' | 's' | 'q' | 'w' | 'c' | 't'))
}

fn format_date(d: &IsoDate, pattern: &str, first: i64, first_week: i64) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let upper = pattern.to_uppercase();
    let twelve = ["AM/PM", "A/P", "AMPM"].iter().any(|w| upper.contains(w));
    let secs = d.secs.max(0);
    let (h, n, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    let shown_h = if twelve { half(d).1 } else { h };
    let two = |x: i32, len: usize| if len == 1 { x.to_string() } else { format!("{x:02}") };
    let mut out = String::new();
    let mut after_hour = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            let end = (i + 1..chars.len()).find(|&k| chars[k] == '"').unwrap_or(chars.len());
            out.extend(&chars[i + 1..end]);
            i = end + 1;
            continue;
        }
        if c == '\\' {
            out.extend(chars.get(i + 1));
            i += 2;
            continue;
        }
        let rest: String = chars[i..].iter().take(5).collect();
        let morning = h < 12;
        if rest.eq_ignore_ascii_case("AM/PM") {
            let word = if morning { "AM" } else { "PM" };
            out.push_str(&if rest.starts_with('a') { word.to_lowercase() } else { word.to_string() });
            i += 5;
            continue;
        }
        if rest.to_uppercase().starts_with("AMPM") {
            out.push_str(half(d).0);
            i += 4;
            continue;
        }
        if rest.to_uppercase().starts_with("A/P") {
            let word = if morning { "A" } else { "P" };
            out.push_str(&if rest.starts_with('a') { word.to_lowercase() } else { word.to_string() });
            i += 3;
            continue;
        }
        let low = c.to_ascii_lowercase();
        let len = chars[i..].iter().take_while(|x| x.to_ascii_lowercase() == low).count();
        let day = weekday(d, 1) as usize;
        let month = usize::from(d.month.clamp(1, 12)) - 1;
        let piece = match (low, len) {
            ('c', _) => general_date(d),
            ('d', 1 | 2) => two(i32::from(d.day), len),
            ('d', 3) => DAYS[day][..3].to_string(),
            ('d', 4) => DAYS[day].to_string(),
            ('d', 5) => short_date(d),
            ('d', _) => long_date(d),
            ('a', 3) => WEEKDAYS[day].to_string(),
            ('a', 4) => format!("{}요일", WEEKDAYS[day]),
            ('m', 1 | 2) if after_hour => two(n, len),
            ('m', 1 | 2) => two(i32::from(d.month), len),
            ('m', 3) => MONTHS[month][..3].to_string(),
            ('m', _) => MONTHS[month].to_string(),
            ('y', 1) => (d.to_days() - IsoDate::ymd(d.year, 1, 1).to_days() + 1).to_string(),
            ('y', 2 | 3) => format!("{:02}", d.year.rem_euclid(100)),
            ('y', _) => format!("{:04}", d.year),
            ('q', _) => d.month.div_ceil(3).to_string(),
            ('w', 1) => (weekday(d, first) + 1).to_string(),
            ('w', _) => week_number(d, first, first_week).to_string(),
            ('h', _) => two(shown_h, len),
            ('n', _) => two(n, len),
            ('s', _) => two(s, len),
            ('t', 5) => long_time(d),
            _ => chars[i..i + len].iter().collect(),
        };
        if low.is_ascii_alphabetic() {
            after_hour = low == 'h';
        }
        out.push_str(&piece);
        i += len;
    }
    out
}

/// A number in one section of a pattern.
fn format_number(x: f64, pattern: &str) -> String {
    let parts = sections(pattern);
    let given = |i: usize| parts.get(i).filter(|p| !p.is_empty()).map(String::as_str);
    let first = parts[0].as_str();
    let show = |x: f64, p: &str| format_pattern(&Value::num(x), p);
    let shown = match given(1) {
        Some(negative) if x < 0.0 => show(-x, negative),
        _ => show(x, first),
    };
    // what rounds to nothing is shown as nothing
    let nothing = !shown.contains(|c: char| ('1'..='9').contains(&c)) && first.contains(['0', '#']);
    match given(2) {
        Some(zero) if nothing => show(0.0, zero),
        _ if nothing => show(0.0, first),
        _ => shown,
    }
}

/// `Format(value [, pattern [, first day of the week [, first week of the year]]])`.
pub(crate) fn format_value(v: &Sql, pattern: &str, first: i64, first_week: i64) -> String {
    let lower = pattern.trim().to_ascii_lowercase();
    let plain = |v: &Sql| date_of(v).map_or_else(|| text_of(v), |d| general_date(&d));
    if pattern.is_empty() {
        return plain(v);
    }
    let time = |d: IsoDate, long: bool| {
        let (word, h) = half(&d);
        let (h24, n) = (d.secs.max(0) / 3600, d.secs.max(0) / 60 % 60);
        if long {
            format!("{word} {h:02}:{n:02}")
        } else {
            format!("{h24:02}:{n:02}")
        }
    };
    let as_date = || date_of(v).or_else(|| number_of(v).and_then(crate::access_fn::from_serial));
    let named = match lower.as_str() {
        "general number" => return number_of(v).map_or_else(|| text_of(v), |x| text_of(&Sql::Real(x))),
        "yes/no" | "true/false" | "on/off" => {
            let (yes, no) = lower.split_once('/').unwrap_or_default();
            let word = if number_of(v).is_some_and(|x| x != 0.0) { yes } else { no };
            return if *v == Sql::Null { String::new() } else { word[..1].to_uppercase() + &word[1..] };
        }
        "general date" | "long date" | "medium date" | "short date" | "long time" | "medium time" | "short time" => {
            let Some(d) = as_date() else { return text_of(v) };
            return match lower.as_str() {
                "general date" => general_date(&d),
                "long date" => long_date(&d),
                "medium date" => format!("{:02}년 {}월 {}일", d.year.rem_euclid(100), d.month, d.day),
                "short date" => short_date(&d),
                "long time" => long_time(&d),
                "medium time" => time(d, true),
                _ => time(d, false),
            };
        }
        "fixed" => "0.00",
        "percent" => "0.00%",
        "standard" => "#,##0.00",
        "currency" => "₩#,##0;-₩#,##0",
        "scientific" => "0.00E+00",
        _ => pattern,
    };
    let marks = bare(named);
    let texts = marks.iter().any(|c| matches!(c, '@' | '&' | '<' | '>' | '!')) && !marks.iter().any(|c| matches!(c, '0' | '#'));
    if texts {
        let parts = sections(named);
        let text = text_of(v);
        return match parts.get(1).filter(|_| text.is_empty()) {
            Some(empty) => format_text("", empty),
            None if text.is_empty() => String::new(),
            None => format_text(&text, &parts[0]),
        };
    }
    if *v == Sql::Null {
        // the fourth section is for Null
        return sections(named).get(3).map_or_else(String::new, |p| format_text("", p));
    }
    if is_date_pattern(named) {
        return as_date().map_or_else(|| text_of(v), |d| format_date(&d, named, first, first_week));
    }
    let number = number_of(v).or_else(|| date_of(v).map(|d| serial(&d)));
    number.map_or_else(|| text_of(v), |x| format_number(x, named))
}

/// `FormatNumber(x [, digits [, leading zero [, parentheses [, groups]]]])` and its relatives;
/// `sign` goes before the number and `end` after it.
pub(crate) fn format_with(a: &[Sql], usual: i64, sign: &str, end: &str, scale: f64) -> Result<Sql, String> {
    if a[0] == Sql::Null {
        return Ok(Sql::Text(String::new()));
    }
    let Some(x) = number_of(&a[0]) else { return Ok(Sql::Null) };
    let option = |i: usize| a.get(i).and_then(number_of).filter(|n| *n != -2.0);
    let digits = option(1).filter(|n| *n >= 0.0).map_or(usual, |n| n as i64);
    if digits > 30 {
        return Err("at most 30 digits after the point".into());
    }
    let zero = if option(2) == Some(0.0) { "#" } else { "0" };
    let whole = if option(4) == Some(0.0) { zero.to_string() } else { format!("#,##{zero}") };
    let point = if digits > 0 { format!(".{}", "0".repeat(digits as usize)) } else { String::new() };
    let shown = format_pattern(&Value::num((x * scale).abs()), &format!("{whole}{point}"));
    let nothing = shown.chars().all(|c| matches!(c, '0' | '.' | ','));
    Ok(Sql::Text(match (x < 0.0 && !nothing, option(3).is_some_and(|n| n != 0.0)) {
        (true, true) => format!("({sign}{shown}{end})"),
        (true, false) => format!("-{sign}{shown}{end}"),
        _ => format!("{sign}{shown}{end}"),
    }))
}

/// `FormatDateTime(d [, kind])`: general, long date, short date, long time, short time.
pub(crate) fn format_date_time(a: &[Sql]) -> Result<Sql, String> {
    let name = match a.get(1).and_then(number_of).map_or(0, |n| n as i64) {
        0 => "General Date",
        1 => "Long Date",
        2 => "Short Date",
        3 => "Long Time",
        4 => "Short Time",
        n => return Err(format!("the kind of FormatDateTime is a number from 0 to 4, not {n}")),
    };
    Ok(Sql::Text(if a[0] == Sql::Null { String::new() } else { format_value(&a[0], name, 1, 1) }))
}
