//! Stata's date formats: `%td %tm %tq %th %tw %ty %tc` with their default look, and masks such as
//! `%tdCCYY-NN-DD`.

use crate::dataset::date_of;

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub const DAY_MS: f64 = 86_400_000.0;

/// Year and 1-based period of a count of periods since 1960.
fn split(x: f64, per_year: f64) -> (f64, f64) {
    let years = (x / per_year).floor();
    (1960.0 + years, x - years * per_year + 1.0)
}

/// The text of `x` in a date format; `None` when it is not a date format or not a date.
pub fn text(x: f64, format: &str) -> Option<String> {
    let f = format.strip_prefix('%')?.trim_start_matches('-');
    let (kind, mask) = match f.strip_prefix('t') {
        Some(rest) => {
            let kind = rest.chars().next()?;
            (kind, &rest[kind.len_utf8()..])
        }
        None => ('d', f.strip_prefix('d')?),
    };
    if !x.is_finite() || x.abs() > 1e16 {
        return Some(".".into());
    }
    // the day that stands for the period, for a mask
    let x = x.floor();
    let (day, ms) = match kind {
        'd' => (x, 0.0),
        'c' | 'C' => ((x / DAY_MS).floor(), x.rem_euclid(DAY_MS)),
        'm' => (day_of_month(x), 0.0),
        'q' => (day_of_month(x * 3.0), 0.0),
        'h' => (day_of_month(x * 6.0), 0.0),
        'y' => (day_of_month((x - 1960.0) * 12.0), 0.0),
        'w' => (day_of_week_number(x), 0.0),
        _ => return None,
    };
    if mask.is_empty() {
        let period = |letter: char, per_year: f64| {
            let (y, k) = split(x, per_year);
            format!("{y:.0}{letter}{k:.0}")
        };
        return Some(match kind {
            'd' => masked(day, ms, "DDmonCCYY")?,
            'c' | 'C' => masked(day, ms, "DDmonCCYY_HH:MM:SS")?,
            'm' => period('m', 12.0),
            'q' => period('q', 4.0),
            'h' => period('h', 2.0),
            'w' => period('w', 52.0),
            _ => format!("{x:.0}"),
        });
    }
    masked(day, ms, mask)
}

/// First day of month `m` counted from 1960m1.
pub fn day_of_month(m: f64) -> f64 {
    let (y, k) = split(m.floor(), 12.0);
    crate::expr::ymd(y, k, 1.0)
}

/// First day of week `w` counted from 1960w1; Stata's weeks start again on every 1 January.
pub fn day_of_week_number(w: f64) -> f64 {
    let (y, k) = split(w.floor(), 52.0);
    crate::expr::ymd(y, 1.0, 1.0) + 7.0 * (k - 1.0)
}

fn masked(day: f64, ms: f64, mask: &str) -> Option<String> {
    let Some(d) = date_of(day) else { return Some(".".into()) };
    let (year, month, date) = (i64::from(d.year), usize::from(d.month), i64::from(d.day));
    let weekday = (day.floor() as i64 + 5).rem_euclid(7) as usize;
    let second = (ms / 1000.0).floor() as i64;
    let (hour, minute, second) = (second / 3600, second / 60 % 60, second % 60);
    let half = if hour % 12 == 0 { 12 } else { hour % 12 };
    let name = MONTHS[month - 1];
    let first_day = crate::expr::ymd(year as f64, 1.0, 1.0);
    let codes: [(&str, String); 26] = [
        ("Month", name.into()),
        ("month", name.to_lowercase()),
        ("Mon", name[..3].into()),
        ("mon", name[..3].to_lowercase()),
        ("Dayname", DAYS[weekday].into()),
        ("Day", DAYS[weekday][..3].into()),
        ("day", DAYS[weekday][..3].to_lowercase()),
        ("CC", format!("{:02}", year / 100)),
        ("cc", (year / 100).to_string()),
        ("YY", format!("{:02}", year % 100)),
        ("yy", (year % 100).to_string()),
        ("JJJ", format!("{:03}", day - first_day + 1.0)),
        ("NN", format!("{month:02}")),
        ("nn", month.to_string()),
        ("DD", format!("{date:02}")),
        ("dd", date.to_string()),
        ("HH", format!("{hour:02}")),
        ("Hh", format!("{half:02}")),
        ("hh", half.to_string()),
        ("MM", format!("{minute:02}")),
        ("SS", format!("{second:02}")),
        ("AM", if hour < 12 { "AM" } else { "PM" }.into()),
        ("am", if hour < 12 { "am" } else { "pm" }.into()),
        ("q", ((month - 1) / 3 + 1).to_string()),
        ("h", ((month - 1) / 6 + 1).to_string()),
        ("_", " ".into()),
    ];
    let mut out = String::new();
    let mut rest = mask;
    while let Some(c) = rest.chars().next() {
        if c == '!' {
            // the next character stands for itself
            let mut chars = rest[1..].chars();
            out.extend(chars.next());
            rest = chars.as_str();
        } else if let Some((code, value)) = codes.iter().find(|(code, _)| rest.starts_with(code)) {
            out.push_str(value);
            rest = &rest[code.len()..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_masked_dates() {
        let d = crate::expr::ymd(2026.0, 1.0, 31.0);
        assert_eq!(text(d, "%td").as_deref(), Some("31jan2026"));
        assert_eq!(text(d, "%tdCCYY-NN-DD").as_deref(), Some("2026-01-31"));
        assert_eq!(text(d, "%tdMon_dd,_CCYY").as_deref(), Some("Jan 31, 2026"));
        assert_eq!(text(d, "%tdDay").as_deref(), Some("Sat"));
        assert_eq!(text(792.0, "%tm").as_deref(), Some("2026m1"));
        assert_eq!(text(792.0, "%tmCCYY-NN").as_deref(), Some("2026-01"));
        assert_eq!(text(-1.0, "%tq").as_deref(), Some("1959q4"));
        assert_eq!(text(2026.0, "%ty").as_deref(), Some("2026"));
        assert_eq!(text(d * DAY_MS + 3_723_000.0, "%tc").as_deref(), Some("31jan2026 01:02:03"));
        assert_eq!(text(f64::NAN, "%tm").as_deref(), Some("."));
        assert_eq!(text(1.0, "%9.2f"), None);
    }
}
