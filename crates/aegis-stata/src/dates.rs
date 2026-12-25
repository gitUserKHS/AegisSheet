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
        return Some(crate::dataset::missing_text(x));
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

/// The period `k` of a year, counted from 1960.
pub fn period(year: f64, k: f64, per_year: f64) -> f64 {
    if (100.0..=9999.0).contains(&year) && (1.0..=per_year).contains(&k) {
        (year - 1960.0) * per_year + k - 1.0
    } else {
        f64::NAN
    }
}

// ---- reading ------------------------------------------------------------------------------------

/// A year as written: two digits need a century, from the mask (`20Y`) or from the latest year
/// they may mean.
fn year_of(digits: &str, century: Option<f64>, latest: Option<f64>) -> f64 {
    let Ok(y) = digits.parse::<f64>() else { return f64::NAN };
    if digits.len() > 2 {
        return y;
    }
    match (century, latest) {
        (_, Some(latest)) => {
            let candidate = (latest / 100.0).floor() * 100.0 + y;
            if candidate > latest {
                candidate - 100.0
            } else {
                candidate
            }
        }
        (Some(century), None) => century * 100.0 + y,
        (None, None) => f64::NAN,
    }
}

/// The letters of a mask with the century written before `Y`.
fn mask_letters(mask: &str) -> Vec<(char, Option<f64>)> {
    let mut century = String::new();
    let mut out = Vec::new();
    for c in mask.chars() {
        if c.is_ascii_digit() {
            century.push(c);
        } else if c.is_ascii_alphabetic() || c == '#' {
            out.push((c, century.parse().ok()));
            century.clear();
        }
    }
    out
}

/// Runs of digits and runs of letters, each with the place where it starts.
fn pieces(text: &str) -> Vec<(usize, &str)> {
    let mut out: Vec<(usize, &str)> = Vec::new();
    let mut from: Option<(usize, bool)> = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        let kind = c.is_alphanumeric().then(|| c.is_ascii_digit());
        if let Some((start, digits)) = from {
            if kind != Some(digits) {
                out.push((start, &text[start..i]));
                from = None;
            }
        }
        if from.is_none() {
            from = kind.map(|digits| (i, digits));
        }
    }
    out
}

fn month_named(text: &str) -> Option<f64> {
    let k = MONTHS.iter().position(|m| text.len() >= 3 && m.to_lowercase().starts_with(text)).or_else(|| (text == "sept").then_some(8))?;
    Some((k + 1) as f64)
}

/// Reads the fields a mask names; `None` when the text does not hold them. A sheet's dates may
/// carry words between the numbers (`2026년 1월 31일`) and a time after them, which `date()` leaves out.
fn read_fields(text: &str, mask: &str, latest: Option<f64>) -> Option<[f64; 6]> {
    let text = text.trim().to_lowercase();
    let letters = mask_letters(mask);
    let all = pieces(&text);
    let mut tokens: Vec<(usize, &str)> = all.iter().copied().filter(|(_, t)| t.starts_with(|c: char| c.is_ascii_digit()) || month_named(t).is_some()).collect();
    // one long number: 20260131, 260131, 20260131134530
    if let ([(at, digits)], true) = (tokens.as_slice(), letters.len() > 1) {
        let years = |long: usize| letters.iter().map(|(c, _)| if *c == 'Y' { long } else { 2 }).sum::<usize>();
        let long = [4, 2].into_iter().find(|l| years(*l) == digits.len())?;
        let (at, digits) = (*at, *digits);
        let mut from = 0;
        tokens = letters
            .iter()
            .map(|(c, _)| {
                let len = if *c == 'Y' { long } else { 2 };
                from += len;
                (at + from - len, &digits[from - len..from])
            })
            .collect();
    }
    let mut out = [f64::NAN, 1.0, 1.0, 0.0, 0.0, 0.0];
    let mut tokens = tokens.into_iter();
    for (letter, century) in letters {
        let Some((at, token)) = tokens.next() else {
            // the seconds, or the minutes too, may be left out
            if matches!(letter, 'm' | 's') {
                continue;
            }
            return None;
        };
        let number = token.parse::<f64>().ok();
        match letter {
            'Y' => out[0] = year_of(token, century, latest),
            'M' => out[1] = month_named(token).or(number)?,
            'D' => out[2] = number?,
            'h' => {
                let hour = number?;
                let half = all.iter().map(|t| t.1).find(|t| matches!(*t, "am" | "pm" | "a" | "p" | "오전" | "오후"));
                out[3] = match half {
                    Some("pm" | "p" | "오후") if hour < 12.0 => hour + 12.0,
                    Some("am" | "a" | "오전") if hour == 12.0 => 0.0,
                    _ => hour,
                };
            }
            'm' => out[4] = number?,
            's' => {
                // a decimal part belongs to the seconds
                let rest = &text[at + token.len()..];
                let part = rest.strip_prefix('.').map_or(0, |r| r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len()));
                out[5] = if part > 0 {
                    tokens.next();
                    text[at..at + token.len() + 1 + part].parse().ok()?
                } else {
                    number?
                };
            }
            '#' => {}
            _ => return None,
        }
    }
    Some(out)
}

/// `date("2026-01-31", "YMD")`; without a day or month in the mask the first one is meant.
pub fn parse_date(text: &str, mask: &str, latest: Option<f64>) -> f64 {
    let mask = mask.to_ascii_uppercase();
    if !mask.contains('Y') || mask.contains(|c: char| c.is_ascii_alphabetic() && !"YMD".contains(c)) {
        return f64::NAN;
    }
    read_fields(text, &mask, latest).map_or(f64::NAN, |[y, m, d, ..]| crate::expr::ymd(y, m, d))
}

/// `clock("2026-01-31 14:30:00", "YMDhms")`: milliseconds since 1960.
pub fn parse_clock(text: &str, mask: &str, latest: Option<f64>) -> f64 {
    let Some([y, m, d, h, min, s]) = read_fields(text, mask, latest) else { return f64::NAN };
    // a time without a date is one of the first day
    let day = if mask.contains('Y') { crate::expr::ymd(y, m, d) } else { 0.0 };
    if (0.0..24.0).contains(&h) && (0.0..60.0).contains(&min) && (0.0..60.0).contains(&s) {
        day * DAY_MS + ((h * 3600.0 + min * 60.0 + s) * 1000.0).round()
    } else {
        f64::NAN
    }
}

/// `monthly("2026m3", "YM")`, `quarterly("1/2026", "QY")`: periods since 1960.
pub fn parse_period(text: &str, mask: &str, per_year: f64, latest: Option<f64>) -> f64 {
    let lower = text.trim().to_lowercase();
    let letters = mask_letters(&mask.to_ascii_uppercase());
    let mut tokens: Vec<&str> = pieces(&lower)
        .into_iter()
        .map(|t| t.1)
        .filter(|t| t.starts_with(|c: char| c.is_ascii_digit()) || (per_year == 12.0 && month_named(t).is_some()))
        .collect();
    // 202603
    if let ([digits], 2) = (tokens.as_slice(), letters.len()) {
        if digits.len() < 5 {
            return f64::NAN;
        }
        let cut = if letters[0].0 == 'Y' { 4 } else { digits.len() - 4 };
        tokens = vec![&digits[..cut], &digits[cut..]];
    }
    if tokens.len() != letters.len() {
        return f64::NAN;
    }
    let (mut year, mut k) = (f64::NAN, 1.0);
    for ((letter, century), token) in letters.into_iter().zip(tokens) {
        if letter == 'Y' {
            year = year_of(token, century, latest);
        } else {
            k = month_named(token).or_else(|| token.parse().ok()).unwrap_or(f64::NAN);
        }
    }
    if per_year == 1.0 {
        return if (100.0..=9999.0).contains(&year) { year } else { f64::NAN };
    }
    period(year, k, per_year)
}

// ---- writing ------------------------------------------------------------------------------------

fn masked(day: f64, ms: f64, mask: &str) -> Option<String> {
    let Some(d) = date_of(day) else { return Some(".".into()) };
    let (year, month, date) = (i64::from(d.year), usize::from(d.month), i64::from(d.day));
    let weekday = (day.floor() as i64 + 5).rem_euclid(7) as usize;
    let second = (ms / 1000.0).floor() as i64;
    let (hour, minute, second) = (second / 3600, second / 60 % 60, second % 60);
    let half = if hour % 12 == 0 { 12 } else { hour % 12 };
    let name = MONTHS[month - 1];
    let first_day = crate::expr::ymd(year as f64, 1.0, 1.0);
    let week = ((day - first_day) / 7.0).floor().min(51.0) + 1.0;
    let week = week as i64;
    let codes = [
        ("Month", name.into()),
        ("month", name.to_lowercase()),
        ("Mon", name[..3].into()),
        ("mon", name[..3].to_lowercase()),
        ("DAYNAME", DAYS[weekday].to_uppercase()),
        ("Dayname", DAYS[weekday].into()),
        ("Day", DAYS[weekday][..3].into()),
        ("day", DAYS[weekday][..3].to_lowercase()),
        ("DAY", DAYS[weekday][..3].to_uppercase()),
        ("Da", DAYS[weekday][..2].into()),
        ("da", DAYS[weekday][..2].to_lowercase()),
        ("CC", format!("{:02}", year / 100)),
        ("cc", (year / 100).to_string()),
        ("YY", format!("{:02}", year % 100)),
        ("yy", (year % 100).to_string()),
        ("JJJ", format!("{:03}", day - first_day + 1.0)),
        ("jjj", format!("{:.0}", day - first_day + 1.0)),
        ("WW", format!("{week:02}")),
        ("ww", week.to_string()),
        ("NN", format!("{month:02}")),
        ("nn", month.to_string()),
        ("DD", format!("{date:02}")),
        ("dd", date.to_string()),
        ("HH", format!("{hour:02}")),
        ("hH", hour.to_string()),
        ("Hh", format!("{half:02}")),
        ("hh", half.to_string()),
        ("MM", format!("{minute:02}")),
        ("SS", format!("{second:02}")),
        ("mm", minute.to_string()),
        ("ss", second.to_string()),
        (".sss", format!(".{:03}", ms as i64 % 1000)),
        (".ss", format!(".{:02}", ms as i64 % 1000 / 10)),
        (".s", format!(".{}", ms as i64 % 1000 / 100)),
        ("A.M.", if hour < 12 { "A.M." } else { "P.M." }.into()),
        ("a.m.", if hour < 12 { "a.m." } else { "p.m." }.into()),
        ("AM", if hour < 12 { "AM" } else { "PM" }.into()),
        ("am", if hour < 12 { "am" } else { "pm" }.into()),
        ("q", ((month - 1) / 3 + 1).to_string()),
        ("h", ((month - 1) / 6 + 1).to_string()),
        ("_", " ".into()),
        ("+", String::new()),
        // the letters of older versions: %dD_m_CY
        ("D", format!("{date:02}")),
        ("d", date.to_string()),
        ("m", name[..3].into()),
        ("M", name.into()),
        ("l", name[..3].to_lowercase()),
        ("L", name.to_lowercase()),
        ("N", format!("{month:02}")),
        ("n", month.to_string()),
        ("C", format!("{:02}", year / 100)),
        ("Y", format!("{:02}", year % 100)),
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

    #[test]
    fn texts_become_dates() {
        let d = crate::expr::ymd(2026.0, 1.0, 31.0);
        for (text, mask) in [
            ("31jan2026", "DMY"),
            ("1/31/26", "MD20Y"),
            ("20260131", "YMD"),
            ("260131", "20YMD"),
            ("Jan 31, 2026", "MDY"),
            ("2026년 1월 31일", "YMD"),
            ("Sat 2026.01.31", "YMD"),
            ("2026-01-31 14:30", "YMD"),
        ] {
            assert_eq!(parse_date(text, mask, None), d, "{text} {mask}");
        }
        assert_eq!(parse_date("Jan 2026", "MY", None), d - 30.0);
        for (text, latest, year) in [("1/15/08", 1999.0, 1908.0), ("1/15/08", 2019.0, 2008.0), ("1/15/51", 2000.0, 1951.0), ("1/15/00", 2050.0, 2000.0)] {
            assert_eq!(parse_date(text, "MDY", Some(latest)), crate::expr::ymd(year, 1.0, 15.0), "{text} {latest}");
        }
        for (text, mask) in [("1/31/26", "MDY"), ("abc", "YMD"), ("2026-02-30", "YMD"), ("2026-01", "YMD"), ("31", "D"), ("", "YMD")] {
            assert!(parse_date(text, mask, None).is_nan(), "{text} {mask}");
        }
        let noon = d * DAY_MS + 12.0 * 3_600_000.0;
        for (text, mask) in [("2026-01-31 12:00:00", "YMDhms"), ("31jan2026 12:00 pm", "DMYhm"), ("20260131120000", "YMDhms"), ("12:00 1/31/2026", "hmMDY")] {
            assert_eq!(parse_clock(text, mask, None), noon, "{text} {mask}");
        }
        assert_eq!(parse_clock("2026-01-31 오후 12:00:00.250", "YMDhms", None), noon + 250.0);
        assert!(parse_clock("2026-01-31", "YMDhms", None).is_nan());
        assert!(parse_clock("2026-01-31 25:00", "YMDhm", None).is_nan());
        assert_eq!(parse_period("2026m3", "YM", 12.0, None), 794.0);
        assert_eq!(parse_period("Mar 2026", "MY", 12.0, None), 794.0);
        assert_eq!(parse_period("202603", "YM", 12.0, None), 794.0);
        assert_eq!(parse_period("2026w5", "YW", 52.0, None), 3436.0);
        assert!(parse_period("2026m13", "YM", 12.0, None).is_nan());
    }
}
