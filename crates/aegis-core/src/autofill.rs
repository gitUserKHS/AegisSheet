//! Auto fill: what the cell `n` steps past the first seed gets when a block is dragged out.
//!
//! Numbers, decimals with a unit suffix, dates (by day or by month), Korean weekday and month
//! names, "2026년 1분기" quarters and text ending in digits continue as series; formulas move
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

#[derive(Clone, Debug)]
pub struct Seed {
    pub origin: CellCoord,
    /// the cell's raw input
    pub raw: String,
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

fn fmt_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v}");
        if s.contains('e') {
            s
        } else {
            // trim float noise such as 0.30000000000000004
            let r = (v * 1e10).round() / 1e10;
            format!("{r}")
        }
    }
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

const CYCLES: [&[&str]; 3] = [
    &["월", "화", "수", "목", "금", "토", "일"],
    &["월요일", "화요일", "수요일", "목요일", "금요일", "토요일", "일요일"],
    &["1월", "2월", "3월", "4월", "5월", "6월", "7월", "8월", "9월", "10월", "11월", "12월"],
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

/// The text the cell `n` seeds past the first one (negative = before it) gets at `dest`.
pub fn fill_value(seeds: &[Seed], n: i64, dest: CellCoord, mode: FillMode) -> String {
    let source = &seeds[cycle_index(n, seeds.len())];
    if source.raw.starts_with('=') {
        return translate(&source.raw, dest.row as i64 - source.origin.row as i64, dest.col as i64 - source.origin.col as i64);
    }
    let first = seeds[0].raw.as_str();
    if mode == FillMode::Copy || first.is_empty() {
        return source.raw.clone();
    }
    let numeric = number(first);
    let single_numeric = seeds.len() == 1 && numeric.is_some();
    if (mode == FillMode::Alternate && !single_numeric) || (single_numeric && mode != FillMode::Series && mode != FillMode::Alternate) {
        return source.raw.clone();
    }
    let last = seeds[seeds.len() - 1].raw.as_str();
    let distance = seeds.len() as i64 - 1;
    if let Some(a) = numeric {
        let Some(b) = number(last) else { return source.raw.clone() };
        let step = if distance > 0 { (b - a) / distance as f64 } else { 1.0 };
        let v = a + n as f64 * step;
        return if v.is_finite() { fmt_num(v) } else { source.raw.clone() };
    }
    if let Some((a, pa, suffix)) = decimal_unit(first) {
        let Some((b, pb, sb)) = decimal_unit(last).filter(|x| x.2 == suffix) else { return source.raw.clone() };
        let _ = sb;
        let step = if distance > 0 { (b - a) / distance as f64 } else { 1.0 };
        let v = a + n as f64 * step;
        if !v.is_finite() || v.abs() > 1e15 {
            return source.raw.clone();
        }
        let mut text = format!("{:.*}", pa.max(pb).clamp(1, 10), v);
        if text.starts_with('-') && text.chars().skip(1).all(|c| c == '0' || c == '.') {
            text.remove(0);
        }
        return text + &suffix;
    }
    if let Some(d0) = IsoDate::parse(first).filter(|d| d.secs < 0) {
        let Some(d1) = IsoDate::parse(last) else { return source.raw.clone() };
        let mlen = |d: &IsoDate| days_in_month(d.year as i64, d.month) as i64;
        let month_step = (d1.year as i64 - d0.year as i64) * 12 + d1.month as i64 - d0.month as i64;
        let month_end = d0.day as i64 == mlen(&d0) && d1.day as i64 == mlen(&d1);
        if distance > 0 && month_step != 0 && month_step % distance == 0 && (d1.day as i64 == (d0.day as i64).min(mlen(&d1)) || month_end) {
            let index = d0.year as i64 * 12 + d0.month as i64 - 1 + n * (month_step / distance);
            if !(12..=119_999).contains(&index) {
                return source.raw.clone();
            }
            let (y, m) = (index / 12, (index % 12 + 1) as u8);
            let len = days_in_month(y, m) as i64;
            let day = if month_end { len } else { (d0.day as i64).min(len) };
            return IsoDate::from_ymd(y, m as i64, day).map_or_else(|| source.raw.clone(), |d| d.date_only().to_string());
        }
        let days = if distance > 0 { (d1.to_days() - d0.to_days()) / distance } else { 1 };
        return IsoDate::from_days(d0.to_days() + n * days).date_only().to_string();
    }
    for cycle in CYCLES {
        let Some(i) = cycle.iter().position(|c| *c == first) else { continue };
        let mut step = 1;
        if distance > 0 {
            let Some(j) = cycle.iter().position(|c| *c == seeds[1].raw) else { return source.raw.clone() };
            step = j as i64 - i as i64;
        }
        return cycle[cycle_index(i as i64 + n * step, cycle.len())].to_string();
    }
    if let Some(q0) = quarter_index(first) {
        let Some(q1) = quarter_index(last) else { return source.raw.clone() };
        let index = q0 + n * if distance > 0 { (q1 - q0) / distance } else { 1 };
        if !(4..=39_999).contains(&index) {
            return source.raw.clone();
        }
        return format!("{}년 {}분기", index / 4, index % 4 + 1);
    }
    // text ending in a run of digits: "Item 007" -> "Item 008"
    let b = first.as_bytes();
    let Some(end) = b.iter().rposition(|c| c.is_ascii_digit()) else { return source.raw.clone() };
    let start = b[..end].iter().rposition(|c| !c.is_ascii_digit()).map_or(0, |p| p + 1);
    let (prefix, suffix) = (&first[..start], &first[end + 1..]);
    let digits = |s: &str| -> Option<i64> {
        if !s.starts_with(prefix) || !s.ends_with(suffix) || s.len() <= prefix.len() + suffix.len() {
            return None;
        }
        let mid = &s[start..s.len() - suffix.len()];
        if !mid.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        mid.parse::<i64>().ok().filter(|v| *v <= 1_000_000_000_000)
    };
    let (Some(a), Some(z)) = (digits(first), digits(last)) else { return source.raw.clone() };
    let step = if distance > 0 { (z - a) / distance } else { 1 };
    let mut value = (a + n * step).to_string();
    let width = end - start + 1;
    if b[start] == b'0' && !value.starts_with('-') && value.len() < width {
        value = "0".repeat(width - value.len()) + &value;
    }
    format!("{prefix}{value}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeds(v: &[&str]) -> Vec<Seed> {
        v.iter().enumerate().map(|(i, r)| Seed { origin: CellCoord::new(i as u64, 0), raw: r.to_string() }).collect()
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
    }
}
