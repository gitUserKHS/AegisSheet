//! Auto fill: what the cell `n` steps past the first seed gets when a block is dragged out.
//!
//! Numbers, decimals with a unit suffix, dates (by day or by month), Korean weekday and month
//! names and the other lists of Excel, times by the hour, "2026년 1분기" quarters and text ending in digits continue as series; formulas move
//! along with their relative references.

use crate::date::{days_in_month, IsoDate};
use crate::formula::rewrite::translate;
use crate::value::CellCoord;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillMode {
    /// series for patterns, copies for a single number
    #[default]
    Automatic,
    /// Ctrl-drag: a single number counts up, anything else copies
    Alternate,
    /// always a series
    Series,
    /// always copies
    Copy,
    /// formats only
    Formats,
    /// values without formats
    WithoutFormats,
}

#[derive(Clone, Debug, Default)]
pub struct Seed {
    pub origin: CellCoord,
    /// the cell's raw input
    pub raw: String,
    /// a number shown as a time of day: alone it goes on by the hour
    pub clock: bool,
}

pub fn cycle_index(n: i64, size: usize) -> usize {
    n.rem_euclid(size as i64) as usize
}

fn number(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    // "00101" is a code, not the number 101
    if b.len() > 1 && b[0] == b'0' && b[1].is_ascii_digit() {
        return None;
    }
    if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'+' | b'e' | b'E')) {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// 15 digits, as Excel shows them: without noise such as 0.30000000000000004.
fn fmt_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let short: f64 = format!("{v:.14e}").parse().unwrap_or(v);
    format!("{short}")
}

fn decimal_unit(s: &str) -> Option<(f64, usize, String)> {
    let b = s.as_bytes();
    let mut i = usize::from(s.starts_with('-'));
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == int_start || i >= b.len() || b[i] != b'.' {
        return None;
    }
    i += 1;
    let frac_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == frac_start || i == b.len() {
        return None;
    }
    let suffix = &s[i..];
    if suffix.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let v: f64 = s[..i].parse().ok().filter(|v: &f64| v.is_finite())?;
    Some((v, i - frac_start, suffix.to_string()))
}

/// The lists Korean Excel fills in.
const CYCLES: [&[&str]; 11] = [
    &["월", "화", "수", "목", "금", "토", "일"],
    &["월요일", "화요일", "수요일", "목요일", "금요일", "토요일", "일요일"],
    &["1월", "2월", "3월", "4월", "5월", "6월", "7월", "8월", "9월", "10월", "11월", "12월"],
    &["1사분기", "2사분기", "3사분기", "4사분기"],
    &["자", "축", "인", "묘", "진", "사", "오", "미", "신", "유", "술", "해"],
    &["갑", "을", "병", "정", "무", "기", "경", "신", "임", "계"],
    &["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
    &["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
    &["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
    &["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"],
    &["Q1", "Q2", "Q3", "Q4"],
];

fn quarter_index(t: &str) -> Option<i64> {
    let (y, q) = t.split_once("년 ")?;
    let q = q.strip_suffix("분기")?;
    if q.len() != 1 || !(b'1'..=b'4').contains(&q.as_bytes()[0]) {
        return None;
    }
    let year: i64 = y.parse().ok().filter(|y| (1..=9999).contains(y))?;
    Some(year * 4 + (q.as_bytes()[0] - b'1') as i64)
}

/// What a cell of the pattern is. Neighbours of one kind go on together; anything else is repeated.
#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Blank,
    /// text without a number, a formula, TRUE
    Same,
    Number {
        percent: bool,
    },
    /// `1.5 kg`
    Measure(String),
    Date,
    Quarter,
    Cycle(usize),
    /// text around its last run of digits: `Item 007`
    Counted(String, String),
}

/// The last run of digits of a text, from and to.
fn last_digits(s: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let end = b.iter().rposition(u8::is_ascii_digit)? + 1;
    Some((b[..end].iter().rposition(|c| !c.is_ascii_digit()).map_or(0, |p| p + 1), end))
}

fn cycle_position(cycle: usize, s: &str) -> Option<i64> {
    CYCLES[cycle].iter().position(|c| c.eq_ignore_ascii_case(s)).map(|p| p as i64)
}

fn kind(s: &str) -> Kind {
    if s.is_empty() {
        return Kind::Blank;
    }
    if s.starts_with('=') {
        return Kind::Same;
    }
    if number(s).is_some() {
        return Kind::Number { percent: false };
    }
    if s.strip_suffix('%').is_some_and(|n| number(n).is_some()) {
        return Kind::Number { percent: true };
    }
    if let Some((_, _, unit)) = decimal_unit(s) {
        return Kind::Measure(unit);
    }
    if IsoDate::parse(s).is_some() {
        return Kind::Date;
    }
    if let Some(c) = (0..CYCLES.len()).find(|c| cycle_position(*c, s).is_some()) {
        return Kind::Cycle(c);
    }
    if quarter_index(s).is_some() {
        return Kind::Quarter;
    }
    match last_digits(s) {
        Some((a, b)) if s[a..b].parse::<i64>().is_ok_and(|v| v <= 1_000_000_000_000) => Kind::Counted(s[..a].into(), s[b..].into()),
        _ => Kind::Same,
    }
}

/// The step between whole numbers that are evenly spaced (1 for a single one).
fn even_step(v: &[i64]) -> Option<i64> {
    match v {
        [] => None,
        [_] => Some(1),
        [a, b, ..] => v.windows(2).all(|w| w[1] - w[0] == b - a).then_some(b - a),
    }
}

/// Value of the straight line through the numbers at place `at` (the best one when they are uneven).
fn on_line(v: &[f64], at: i64, alone: f64) -> f64 {
    let n = v.len() as f64;
    match v {
        [a] => a + at as f64 * alone,
        [a, b] => a + at as f64 * (b - a),
        _ if v.windows(2).all(|w| w[1] - w[0] == v[1] - v[0]) => v[0] + at as f64 * (v[1] - v[0]),
        _ => {
            let (mx, my) = ((n - 1.0) / 2.0, v.iter().sum::<f64>() / n);
            let sxx: f64 = (0..v.len()).map(|i| (i as f64 - mx).powi(2)).sum();
            let sxy: f64 = v.iter().enumerate().map(|(i, y)| (i as f64 - mx) * (y - my)).sum();
            my + sxy / sxx * (at as f64 - mx)
        }
    }
}

/// The date at place `at` of dates that are evenly spaced in months or in days.
fn on_calendar(dates: &[IsoDate], at: i64) -> Option<String> {
    let first = dates.first()?;
    let length = |d: &IsoDate| i64::from(days_in_month(i64::from(d.year), d.month));
    let month = |d: &IsoDate| i64::from(d.year) * 12 + i64::from(d.month) - 1;
    let same_time = dates.iter().all(|d| d.secs == first.secs);
    let months = even_step(&dates.iter().map(month).collect::<Vec<_>>());
    let ends = dates.iter().all(|d| i64::from(d.day) == length(d));
    let days = dates.iter().all(|d| i64::from(d.day) == i64::from(first.day).min(length(d)));
    if let Some(step) = months.filter(|m| dates.len() > 1 && *m != 0 && same_time && (ends || days)) {
        let index = month(first) + at * step;
        if !(12..=119_999).contains(&index) {
            return None;
        }
        let (y, m) = (index / 12, (index % 12 + 1) as u8);
        let len = i64::from(days_in_month(y, m));
        let mut d = IsoDate::from_ymd(y, i64::from(m), if ends { len } else { i64::from(first.day).min(len) })?;
        d.secs = first.secs;
        return Some(d.to_string());
    }
    if same_time {
        let step = even_step(&dates.iter().map(IsoDate::to_days).collect::<Vec<_>>())?;
        let mut d = IsoDate::from_days(first.to_days() + at * step);
        d.secs = first.secs;
        return Some(d.to_string());
    }
    let seconds: Vec<i64> = dates.iter().map(|d| d.to_days() * 86_400 + i64::from(d.secs.max(0))).collect();
    let v = seconds[0] + at * even_step(&seconds)?;
    Some(IsoDate::from_days_secs(v.div_euclid(86_400), v.rem_euclid(86_400)).to_string())
}

/// The text the cell `n` seeds past the first one (negative = before it) gets at `dest`.
///
/// As in Excel, cells of one kind next to each other are one series (blank cells between them stay
/// blank), and every series of the pattern goes on by itself.
pub fn fill_value(seeds: &[Seed], n: i64, dest: CellCoord, mode: FillMode) -> String {
    let place = cycle_index(n, seeds.len());
    let source = &seeds[place];
    if source.raw.starts_with('=') {
        return translate(&source.raw, dest.row as i64 - source.origin.row as i64, dest.col as i64 - source.origin.col as i64);
    }
    let repeat = || source.raw.clone();
    let own = kind(&source.raw);
    if mode == FillMode::Copy || matches!(own, Kind::Blank | Kind::Same) {
        return repeat();
    }
    let numeric = matches!(own, Kind::Number { .. });
    let single_number = seeds.len() == 1 && numeric;
    if (mode == FillMode::Alternate && !single_number) || (single_number && mode == FillMode::Automatic && !source.clock) {
        return repeat();
    }
    // the cells of the series this one belongs to
    let joined = |i: &usize| kind(&seeds[*i].raw) == own;
    let between = |i: &usize| seeds[*i].raw.is_empty() || joined(i);
    let start = (0..place).rev().take_while(between).filter(joined).last().unwrap_or(place);
    let members: Vec<usize> = (start..seeds.len()).take_while(between).filter(joined).collect();
    let texts: Vec<&str> = members.iter().map(|i| seeds[*i].raw.as_str()).collect();
    let nth = members.iter().position(|i| *i == place).unwrap_or(0) as i64;
    let at = n.div_euclid(seeds.len() as i64) * members.len() as i64 + nth;
    let next = match &own {
        Kind::Blank | Kind::Same => None,
        Kind::Number { percent } => {
            let v: Vec<f64> = texts.iter().filter_map(|t| number(t.trim_end_matches('%'))).collect();
            let v = on_line(&v, at, if source.clock { 1.0 / 24.0 } else { 1.0 });
            v.is_finite().then(|| fmt_num(v) + if *percent { "%" } else { "" })
        }
        Kind::Measure(unit) => {
            let v: Vec<(f64, usize)> = texts.iter().filter_map(|t| decimal_unit(t)).map(|(v, places, _)| (v, places)).collect();
            let places = v.iter().map(|v| v.1).max().unwrap_or(1).clamp(1, 10);
            let v = on_line(&v.iter().map(|v| v.0).collect::<Vec<_>>(), at, 1.0);
            (v.is_finite() && v.abs() <= 1e15).then(|| {
                let text = format!("{v:.places$}");
                match text.strip_prefix('-') {
                    Some(zero) if zero.chars().all(|c| c == '0' || c == '.') => format!("{zero}{unit}"),
                    _ => format!("{text}{unit}"),
                }
            })
        }
        Kind::Date => on_calendar(&texts.iter().filter_map(|t| IsoDate::parse(t)).collect::<Vec<_>>(), at),
        Kind::Quarter => {
            let v: Vec<i64> = texts.iter().filter_map(|t| quarter_index(t)).collect();
            even_step(&v).map(|step| v[0] + at * step).filter(|i| (4..=39_999).contains(i)).map(|i| format!("{}년 {}분기", i / 4, i % 4 + 1))
        }
        Kind::Cycle(c) => {
            let v: Vec<i64> = texts.iter().filter_map(|t| cycle_position(*c, t)).collect();
            let size = CYCLES[*c].len();
            let step = v.get(1).map_or(1, |b| b - v[0]);
            let even = v.windows(2).all(|w| (w[1] - w[0] - step) % size as i64 == 0);
            even.then(|| CYCLES[*c][cycle_index(v[0] + at * step, size)]).map(|t| if texts[0].starts_with('q') { t.to_lowercase() } else { t.to_string() })
        }
        Kind::Counted(before, after) => {
            let digits: Vec<&str> = texts.iter().filter_map(|t| last_digits(t).map(|(a, b)| &t[a..b])).collect();
            let v: Vec<i64> = digits.iter().filter_map(|d| d.parse().ok()).collect();
            even_step(&v).map(|step| {
                // counting down past 0 goes up again
                let value = (v[0] + at * step).abs();
                let width = if digits[0].starts_with('0') { digits[0].len() } else { 1 };
                // 1st, 2nd, 3rd, 4th
                let ordinal = match (value % 10, value % 100 / 10) {
                    (1, t) if t != 1 => "st",
                    (2, t) if t != 1 => "nd",
                    (3, t) if t != 1 => "rd",
                    _ => "th",
                };
                let after = if before.is_empty() && matches!(after.as_str(), "st" | "nd" | "rd" | "th") { ordinal } else { after };
                format!("{before}{value:0width$}{after}")
            })
        }
    };
    next.unwrap_or_else(repeat)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeds(v: &[&str]) -> Vec<Seed> {
        v.iter().enumerate().map(|(i, r)| Seed { origin: CellCoord::new(i as u64, 0), raw: r.to_string(), clock: false }).collect()
    }

    fn run(v: &[&str], n: i64, mode: FillMode) -> String {
        fill_value(&seeds(v), n, CellCoord::new(n as u64, 0), mode)
    }

    #[test]
    fn series_kinds() {
        use FillMode::*;
        assert_eq!(run(&["1", "3"], 2, Automatic), "5");
        assert_eq!(run(&["5"], 3, Automatic), "5");
        assert_eq!(run(&["5"], 3, Alternate), "8");
        assert_eq!(run(&["5"], 3, Series), "8");
        assert_eq!(run(&["1", "3"], 2, Copy), "1");
        assert_eq!(run(&["0.1", "0.2"], 2, Automatic), "0.3");
        assert_eq!(run(&["1.5 kg", "3.0 kg"], 2, Automatic), "4.5 kg");
        assert_eq!(run(&["2026-01-31"], 1, Automatic), "2026-02-01");
        assert_eq!(run(&["2026-01-31", "2026-02-28"], 2, Automatic), "2026-03-31");
        assert_eq!(run(&["2026-01-15", "2026-01-22"], 2, Automatic), "2026-01-29");
        assert_eq!(run(&["월"], 7, Automatic), "월");
        assert_eq!(run(&["화요일"], 6, Automatic), "월요일");
        assert_eq!(run(&["1월", "3월"], 6, Automatic), "1월");
        assert_eq!(run(&["2026년 4분기"], 1, Automatic), "2027년 1분기");
        assert_eq!(run(&["Item 007"], 3, Automatic), "Item 010");
        assert_eq!(run(&["00101"], 1, Automatic), "00102");
        assert_eq!(run(&["abc"], 2, Automatic), "abc");
        assert_eq!(fill_value(&seeds(&["=A1*2"]), 3, CellCoord::new(3, 1), Automatic), "=B4*2");
        assert_eq!(run(&["1", "2"], -1, Automatic), "0");
        assert_eq!(run(&["10%"], 1, Automatic), "10%");
        assert_eq!(run(&["10%", "15%"], 2, Automatic), "20%");
        assert_eq!(run(&["2026-01-01 12:00"], 1, Automatic), "2026-01-02 12:00");
    }

    /// Answers of Excel 2016 (Korean).
    #[test]
    fn as_excel_fills() {
        let fill = |v: &str, places: &[i64]| {
            let v: Vec<&str> = v.split('|').collect();
            places.iter().map(|n| run(&v, if *n > 0 { v.len() as i64 - 1 + n } else { *n }, FillMode::Automatic)).collect::<Vec<_>>().join("|")
        };
        let (down, up) = (&[1, 2, 3, 4, 5, 6], &[-1, -2, -3, -4, -5, -6]);
        for (seeds, after, before) in [
            ("5|item1", "6|item2|7|item3|8|item4", "item0|4|item1|3|item2|2"),
            ("5|6|item1", "7|8|item2|9|10|item3", "item0|4|3|item1|2|1"),
            ("1||3", "5||7|9||11", "-1||-3|-5||-7"),
            ("||5", "||6|||7", "4|||3||"),
            ("1|2|3|10", "11|13.8|16.6|19.4|22.2|25", "-3|-5.8|-8.6|-11.4|-14.2|-17"),
            ("item1|item3|item4", "item1|item3|item4|item1|item3|item4", "item4|item3|item1|item4|item3|item1"),
            ("item5|item3", "item1|item1|item3|item5|item7|item9", "item7|item9|item11|item13|item15|item17"),
            ("item1|x5", "item2|x6|item3|x7|item4|x8", "x4|item0|x3|item1|x2|item2"),
            ("월|화|목", "월|화|목|월|화|목", "목|화|월|목|화|월"),
            ("월|일", "토|금|목|수|화|월", "화|수|목|금|토|일"),
            ("12월|11월", "10월|9월|8월|7월|6월|5월", "1월|2월|3월|4월|5월|6월"),
            (
                "2026-01-01|2026-01-03|2026-01-04",
                "2026-01-01|2026-01-03|2026-01-04|2026-01-01|2026-01-03|2026-01-04",
                "2026-01-04|2026-01-03|2026-01-01|2026-01-04|2026-01-03|2026-01-01",
            ),
            ("Q4", "Q1|Q2|Q3|Q4|Q1|Q2", "Q3|Q2|Q1|Q4|Q3|Q2"),
            ("MON", "Tue|Wed|Thu|Fri|Sat|Sun", "Sun|Sat|Fri|Thu|Wed|Tue"),
            ("jan", "Feb|Mar|Apr|May|Jun|Jul", "Dec|Nov|Oct|Sep|Aug|Jul"),
            ("11th", "12th|13th|14th|15th|16th|17th", "10th|9th|8th|7th|6th|5th"),
            ("21st", "22nd|23rd|24th|25th|26th|27th", "20th|19th|18th|17th|16th|15th"),
            ("자|축", "인|묘|진|사|오|미", "해|술|유|신|미|오"),
            ("1|2|x|3", "3|4|x|4|5|6", "2|x|0|-1|1|x"),
            ("제1장 2절", "제1장 3절|제1장 4절|제1장 5절|제1장 6절|제1장 7절|제1장 8절", "제1장 1절|제1장 0절|제1장 1절|제1장 2절|제1장 3절|제1장 4절"),
        ] {
            assert_eq!(fill(seeds, down), after, "{seeds}");
            assert_eq!(fill(seeds, up), before, "{seeds}");
        }
        let clock = [Seed { origin: CellCoord::default(), raw: "0.5".into(), clock: true }];
        assert_eq!(fill_value(&clock, 1, CellCoord::new(1, 0), FillMode::Automatic), "0.541666666666667");
    }
}
