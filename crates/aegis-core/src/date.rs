//! Strict ISO-8601 dates (`YYYY-MM-DD`, optionally ` HH:MM[:SS]`). "1-2" is never a date.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IsoDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    /// Seconds after midnight (0..86399), or -1 for a plain date
    pub secs: i32,
}

impl fmt::Display for IsoDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)?;
        if self.secs >= 0 {
            let (h, m, s) = (self.secs / 3600, self.secs / 60 % 60, self.secs % 60);
            if s == 0 {
                write!(f, " {h:02}:{m:02}")?;
            } else {
                write!(f, " {h:02}:{m:02}:{s:02}")?;
            }
        }
        Ok(())
    }
}

pub fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

pub fn days_in_month(y: i64, m: u8) -> u8 {
    const D: [u8; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if m == 2 && is_leap(y) {
        29
    } else {
        D[(m as usize).clamp(1, 12) - 1]
    }
}

/// The clock of this computer in its own time zone.
#[cfg(windows)]
pub fn local_now() -> IsoDate {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        weekday: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millisecond: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(out: *mut SystemTime);
    }
    let mut t = SystemTime::default();
    // SAFETY: the call only fills the structure, whose layout is that of SYSTEMTIME
    unsafe { GetLocalTime(&mut t) };
    let secs = i32::from(t.hour) * 3600 + i32::from(t.minute) * 60 + i32::from(t.second).min(59);
    IsoDate { year: i32::from(t.year), month: t.month as u8, day: t.day as u8, secs }
}

/// The clock of this computer in its own time zone.
#[cfg(unix)]
pub fn local_now() -> IsoDate {
    use std::os::raw::{c_char, c_int, c_long};
    /// `struct tm`; the last two fields exist on Linux, the BSDs and macOS.
    #[repr(C)]
    struct Tm {
        sec: c_int,
        min: c_int,
        hour: c_int,
        mday: c_int,
        mon: c_int,
        year: c_int,
        wday: c_int,
        yday: c_int,
        isdst: c_int,
        gmtoff: c_long,
        zone: *const c_char,
    }
    extern "C" {
        fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
    }
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let mut t = Tm { sec: 0, min: 0, hour: 0, mday: 1, mon: 0, year: 70, wday: 0, yday: 0, isdst: 0, gmtoff: 0, zone: std::ptr::null() };
    // SAFETY: both pointers are valid for the call and `Tm` is laid out as `struct tm` (64-bit time_t)
    if cfg!(target_pointer_width = "64") && !unsafe { localtime_r(&secs, &mut t) }.is_null() {
        return IsoDate { year: t.year + 1900, month: (t.mon + 1) as u8, day: t.mday as u8, secs: t.hour * 3600 + t.min * 60 + t.sec.min(59) };
    }
    IsoDate::from_days_secs(secs.div_euclid(86_400), secs.rem_euclid(86_400))
}

#[cfg(not(any(windows, unix)))]
pub fn local_now() -> IsoDate {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    IsoDate::from_days_secs(secs.div_euclid(86_400), secs.rem_euclid(86_400))
}

/// Full-width characters as the ordinary ones, the way Excel reads them: `１２：３０` is `12:30`.
pub fn half_width(s: &str) -> std::borrow::Cow<'_, str> {
    let wide = |c: char| matches!(c, '\u{ff01}'..='\u{ff5e}' | '\u{3000}');
    if !s.contains(wide) {
        return s.into();
    }
    let narrow = |c: char| match c {
        '\u{3000}' => ' ',
        c if wide(c) => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        c => c,
    };
    s.chars().map(narrow).collect::<String>().into()
}

impl IsoDate {
    pub fn ymd(year: i32, month: u8, day: u8) -> IsoDate {
        IsoDate { year, month, day, secs: -1 }
    }

    pub fn has_time(&self) -> bool {
        self.secs >= 0
    }

    pub fn date_only(&self) -> IsoDate {
        IsoDate { secs: -1, ..*self }
    }

    pub fn parse(text: &str) -> Option<IsoDate> {
        let s = text.trim().as_bytes();
        let mut secs = -1;
        let date = if s.len() == 16 || s.len() == 19 {
            if s[10] != b' ' && s[10] != b'T' {
                return None;
            }
            let two = |i: usize| -> Option<i32> {
                if s[i].is_ascii_digit() && s[i + 1].is_ascii_digit() {
                    Some(((s[i] - b'0') * 10 + (s[i + 1] - b'0')) as i32)
                } else {
                    None
                }
            };
            let hh = two(11)?;
            if s[13] != b':' {
                return None;
            }
            let mm = two(14)?;
            let ss = if s.len() == 19 {
                if s[16] != b':' {
                    return None;
                }
                two(17)?
            } else {
                0
            };
            if hh > 23 || mm > 59 || ss > 59 {
                return None;
            }
            secs = hh * 3600 + mm * 60 + ss;
            &s[..10]
        } else {
            s
        };
        if date.len() != 10 || date[4] != b'-' || date[7] != b'-' {
            return None;
        }
        let num = |r: std::ops::Range<usize>| -> Option<i64> {
            let part = &date[r];
            if !part.iter().all(|c| c.is_ascii_digit()) {
                return None;
            }
            std::str::from_utf8(part).ok()?.parse().ok()
        };
        let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
        if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m as u8) as i64 {
            return None;
        }
        Some(IsoDate { year: y as i32, month: m as u8, day: d as u8, secs })
    }

    /// Dates people type with a four-digit year first: `2024/5/6`, `2024.5.6`, `2024-5-6`,
    /// `2024년 5월 6일`, with an optional time. Used where a function is asked to read a date;
    /// typed-in cells stay strict.
    pub fn parse_loose(text: &str) -> Option<IsoDate> {
        let t = text.trim();
        if let Some(d) = IsoDate::parse(t) {
            return Some(d);
        }
        let mut nums: Vec<i64> = Vec::new();
        let mut seps: Vec<String> = vec![String::new()];
        let mut digit = false;
        for c in t.chars() {
            if let Some(v) = c.to_digit(10).filter(|_| c.is_ascii_digit()) {
                if !digit {
                    nums.push(0);
                    seps.push(String::new());
                }
                let n = nums.last_mut()?;
                *n = n.checked_mul(10)?.checked_add(i64::from(v))?;
                digit = true;
            } else {
                digit = false;
                seps.last_mut()?.push(c);
            }
        }
        let sep: Vec<&str> = seps.iter().map(|s| s.trim()).collect();
        if !(3..=6).contains(&nums.len()) || !sep[0].is_empty() || !(1000..=9999).contains(&nums[0]) {
            return None;
        }
        let korean = sep[1] == "년" && sep[2] == "월" && sep[3] == "일";
        let plain = matches!(sep[1], "/" | "." | "-") && sep[2] == sep[1] && (sep[3].is_empty() || sep[3] == "." || sep[3] == "T");
        if !(korean || plain) || !(1..=12).contains(&nums[1]) || nums[2] < 1 || nums[2] > i64::from(days_in_month(nums[0], nums[1] as u8)) {
            return None;
        }
        let mut out = IsoDate::ymd(nums[0] as i32, nums[1] as u8, nums[2] as u8);
        if nums.len() > 3 {
            let clock = nums.len() > 4 && sep[4] == ":" && (nums.len() < 6 || sep[5] == ":") && sep[nums.len()].is_empty();
            let (h, m, s) = (nums[3], nums.get(4).copied().unwrap_or(0), nums.get(5).copied().unwrap_or(0));
            if !clock || h > 23 || m > 59 || s > 59 {
                return None;
            }
            out.secs = (h * 3600 + m * 60 + s) as i32;
        }
        Some(out)
    }

    /// A date in text the way a calculation in (Korean) Excel reads it: `2026-1-31`, `26-1-31`, `1/2`
    /// (2 January of this year), `2026/1` (the first of the month), `5-Jan-26`, `Jan 5, 2026`, with an
    /// optional time. Unlike `parse_loose` it does not take `2026.1.31`.
    pub fn parse_typed(text: &str) -> Option<IsoDate> {
        let t = Moment::parse(text)?;
        t.date.map(|d| t.clock.map_or(d, |s| IsoDate::from_days_secs(d.to_days(), s.round() as i64)))
    }

    /// Days since 1970-01-01 (Howard Hinnant's days-from-civil).
    pub fn to_days(&self) -> i64 {
        let m = self.month as i64;
        let d = self.day as i64;
        let y = self.year as i64 - i64::from(m <= 2);
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    pub fn from_days(z: i64) -> IsoDate {
        let z = z + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = mp + if mp < 10 { 3 } else { -9 };
        IsoDate::ymd((y + i64::from(m <= 2)) as i32, m as u8, d as u8)
    }

    pub fn from_days_secs(days: i64, secs: i64) -> IsoDate {
        let carry = secs.div_euclid(86_400);
        let mut out = IsoDate::from_days(days + carry);
        out.secs = secs.rem_euclid(86_400) as i32;
        out
    }

    /// Excel DATE(): month and day overflow roll into the next unit.
    pub fn from_ymd(y: i64, m: i64, d: i64) -> Option<IsoDate> {
        let m0 = m - 1;
        let y = y + m0.div_euclid(12);
        let m0 = m0.rem_euclid(12);
        if !(1..=9999).contains(&y) {
            return None;
        }
        let out = IsoDate::from_days(IsoDate::ymd(y as i32, (m0 + 1) as u8, 1).to_days() + (d - 1));
        if out.year < 1 || out.year > 9999 {
            return None;
        }
        Some(out)
    }

    /// Days since 1970 with the time of day as a fraction.
    pub fn to_days_fraction(&self) -> f64 {
        self.to_days() as f64 + if self.secs > 0 { self.secs as f64 / 86_400.0 } else { 0.0 }
    }

    /// Whole days of the Excel serial number; unlike `to_days` it counts Excel's 29 February 1900.
    pub fn serial(&self) -> i64 {
        if self.year < 1900 {
            return self.to_days() - IsoDate::ymd(1899, 12, 30).to_days();
        }
        self.date_only().to_excel_serial() as i64
    }

    /// The date of a serial number of whole days; 0 is Excel's `1900-01-00`.
    pub fn from_serial(n: i64) -> Option<IsoDate> {
        match n {
            0 => Some(IsoDate::ymd(1900, 1, 0)),
            n if n < 0 => None,
            n => IsoDate::from_excel_serial(n as f64),
        }
    }

    /// Weekday as Excel counts it, 1 = Monday .. 7 = Sunday: the days before March 1900 are one off.
    pub fn excel_weekday(&self) -> u8 {
        ((self.serial() + 5).rem_euclid(7) + 1) as u8
    }

    /// Days from `self` to `end` the way Excel counts them, which has a 29 February 1900.
    pub fn days_until(&self, end: &IsoDate) -> i64 {
        end.serial() - self.serial()
    }

    /// Excel 1900 date-system serial (honours the phantom 1900-02-29).
    pub fn to_excel_serial(&self) -> f64 {
        let base = IsoDate::ymd(1899, 12, 30).to_days();
        let mut serial = self.to_days() - base;
        if serial <= 60 {
            serial -= 1;
        }
        serial as f64 + if self.secs > 0 { self.secs as f64 / 86_400.0 } else { 0.0 }
    }

    pub fn from_excel_serial(serial: f64) -> Option<IsoDate> {
        if !serial.is_finite() || !(1.0..=2_958_465.0).contains(&serial) {
            return None;
        }
        let mut s = serial.floor() as i64;
        let mut tsec = -1i64;
        if serial != serial.floor() {
            tsec = ((serial - serial.floor()) * 86_400.0).round() as i64;
            if tsec >= 86_400 {
                tsec -= 86_400;
                s += 1;
            }
        }
        let base = IsoDate::ymd(1899, 12, 30).to_days();
        let mut out = if s == 60 { IsoDate::ymd(1900, 2, 28) } else { IsoDate::from_days(base + if s < 60 { s + 1 } else { s }) };
        out.secs = tsec as i32;
        Some(out)
    }

    /// ISO weekday 1 = Monday .. 7 = Sunday.
    pub fn iso_weekday(&self) -> u8 {
        ((self.to_days() + 3).rem_euclid(7) + 1) as u8
    }
}

/// A date, a time of day or both, read from text as a calculation in (Korean) Excel reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    pub date: Option<IsoDate>,
    /// seconds after midnight; `25:30` goes on past a day
    pub clock: Option<f64>,
}

const MONTH_NAMES: [&str; 12] = ["JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE", "JULY", "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER"];

impl Moment {
    pub fn parse(text: &str) -> Option<Moment> {
        let half = half_width(text);
        let t = half.trim_matches(' ');
        if !t.contains(|c: char| c.is_ascii_digit()) || t.len() > 64 {
            return None;
        }
        let only = |date| Moment { date, clock: None };
        if let Some(d) = IsoDate::parse(t).or_else(|| IsoDate::parse_loose(t)).filter(|_| !t.contains('.')) {
            let day = (d.year >= 1900).then_some(d.date_only())?;
            return Some(Moment { date: Some(day), clock: d.has_time().then_some(f64::from(d.secs)) });
        }
        if let Some(d) = typed_day(t) {
            return Some(only(Some(d)));
        }
        if let Some(s) = typed_clock(t) {
            return Some(Moment { date: None, clock: Some(s) });
        }
        // a date and a time in either order
        t.match_indices(' ').find_map(|(i, _)| {
            let (a, b) = (t[..i].trim(), t[i..].trim());
            let (date, clock) = match (typed_day(a), typed_clock(b)) {
                (Some(d), Some(s)) => (d, s),
                _ => (typed_day(b)?, typed_clock(a)?),
            };
            Some(Moment { date: Some(date), clock: Some(clock) })
        })
    }

    /// As an Excel serial number.
    pub fn serial(&self) -> f64 {
        self.date.map_or(0.0, |d| d.serial() as f64) + self.clock.unwrap_or(0.0) / 86_400.0
    }
}

/// `9:30`, `9:30:15.5`, `9:30 PM`, `9 am`, `9시 30분`: seconds after midnight. One part may run over
/// (`25:00`, `9:60`).
fn typed_clock(t: &str) -> Option<f64> {
    let up = t.to_ascii_uppercase();
    let (body, half) = match ["AM", "PM", "A", "P"].iter().find_map(|m| up.strip_suffix(m).map(|b| (b, m.starts_with('P')))) {
        // the mark stands apart from the time
        Some((b, pm)) => (b.strip_suffix(' ')?.trim_end(), Some(pm)),
        None => (up.as_str(), None),
    };
    let korean = body.contains('시');
    let parts: Vec<String> = if korean {
        let mut rest = body;
        let mut out = Vec::new();
        for (i, mark) in ['시', '분', '초'].into_iter().enumerate() {
            let Some((n, after)) = rest.split_once(mark) else { break };
            // the parts stand apart: `9시 30분`
            if i > 0 && !n.starts_with(' ') {
                return None;
            }
            out.push(n.trim().to_string());
            rest = after;
        }
        if !rest.is_empty() || out.len() < 2 {
            return None;
        }
        out
    } else {
        body.split(':').map(|p| p.trim().to_string()).collect()
    };
    if parts.len() > 3 || (parts.len() < 2 && half.is_none()) {
        return None;
    }
    let last = parts.len() - 1;
    let mut n = [0f64; 3];
    for (i, p) in parts.iter().enumerate() {
        let (whole, frac) = p.split_once('.').unwrap_or((p, "0"));
        let digits = |s: &str| !s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(whole) || whole.len() > 4 || !digits(frac) || (p.contains('.') && !(i == last && i > 0 && !korean)) {
            return None;
        }
        n[i] = p.parse().ok()?;
    }
    if [n[0] > 23.0, n[1] > 59.0, n[2] >= 60.0].iter().filter(|over| **over).count() > 1 {
        return None;
    }
    if let Some(pm) = half {
        if !(0.0..=12.0).contains(&n[0]) {
            return None;
        }
        n[0] = n[0] % 12.0 + if pm { 12.0 } else { 0.0 };
    }
    Some(n[0] * 3600.0 + n[1] * 60.0 + n[2])
}

/// A day without a time.
fn typed_day(t: &str) -> Option<IsoDate> {
    let year = |y: i32, digits: usize| match (digits, y) {
        (1 | 2, 0..=29) => Some(2000 + y),
        (1 | 2, _) => Some(1900 + y),
        (4, 1900..) => Some(y),
        _ => None,
    };
    let valid = |y: i32, m: i32, d: i32| {
        ((1..=12).contains(&m) && d >= 1 && d <= i32::from(days_in_month(i64::from(y), m as u8))).then(|| IsoDate::ymd(y, m as u8, d as u8))
    };
    let number = |p: &str| -> Option<(i32, usize)> {
        if p.is_empty() || p.len() > 4 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some((p.parse().ok()?, p.len()))
    };
    let this = local_now().year;
    if let Some(from) = t.find(|c: char| c.is_ascii_alphabetic()) {
        // 5-Jan-2026, 5 Jan, Jan-26, January 5, 2026
        let len = t[from..].bytes().take_while(u8::is_ascii_alphabetic).count();
        let name = t[from..from + len].to_ascii_uppercase();
        let m = MONTH_NAMES.iter().position(|n| *n == name || n[..3] == name)? as i32 + 1;
        let sep = |c: char| matches!(c, ' ' | '-' | '/');
        let (before, after) = (t[..from].trim_end_matches(sep), t[from + len..].trim_start_matches(sep));
        // the last of the month's days that fit, else a year
        let day_or_year = |n: (i32, usize)| match valid(this, m, n.0) {
            Some(d) if n.1 < 3 => Some(d),
            _ => valid(year(n.0, n.1)?, m, 1),
        };
        if before.is_empty() {
            let mut parts = after.splitn(2, ',');
            let first = number(parts.next()?.trim())?;
            return match parts.next() {
                Some(y) => {
                    let y = number(y.trim())?;
                    valid(year(y.0, y.1)?, m, first.0)
                }
                None => day_or_year(first),
            };
        }
        let first = number(before)?;
        if after.is_empty() {
            return day_or_year(first);
        }
        let y = number(after)?;
        return if first.1 < 3 { valid(year(y.0, y.1)?, m, first.0) } else { None };
    }
    let sep = t.chars().find(|c| matches!(c, '/' | '-'))?;
    let parts: Vec<(i32, usize)> = t.split(sep).map(|p| number(p.trim())).collect::<Option<_>>()?;
    match parts[..] {
        [y, m, d] if m.1 < 3 && d.1 < 3 => valid(year(y.0, y.1)?, m.0, d.0),
        [y, m] if y.1 == 4 && m.1 < 3 => valid(year(y.0, y.1)?, m.0, 1),
        // month and day; day and month where only that is possible
        [a, b] if a.1 < 3 && b.1 < 3 => valid(this, a.0, b.0).or_else(|| (a.0 > 12).then(|| valid(this, b.0, a.0)).flatten()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_parsing() {
        assert_eq!(IsoDate::parse("2026-03-15"), Some(IsoDate::ymd(2026, 3, 15)));
        assert!(IsoDate::parse("2026-02-29").is_none());
        assert!(IsoDate::parse("2024-02-29").is_some());
        assert!(IsoDate::parse("1-2").is_none());
        assert!(IsoDate::parse("2026/03/15").is_none());
        for t in ["2024/5/6", "2024.05.06", "2024. 5. 6.", "2024-5-6", "2024년 5월 6일"] {
            assert_eq!(IsoDate::parse_loose(t), Some(IsoDate::ymd(2024, 5, 6)), "{t}");
        }
        assert_eq!(IsoDate::parse_loose("2024/5/6 7:08").unwrap().secs, 7 * 3600 + 8 * 60);
        for t in ["5/6/2024", "2024/13/1", "2024/2/30", "2024-5", "010-1234-5678", "2024/5/6 25:00", "1.2.3"] {
            assert!(IsoDate::parse_loose(t).is_none(), "{t}");
        }
        let dt = IsoDate::parse("2026-03-15 18:30").unwrap();
        assert_eq!(dt.secs, 18 * 3600 + 30 * 60);
        assert_eq!(dt.to_string(), "2026-03-15 18:30");
    }

    #[test]
    fn day_arithmetic_and_serials() {
        let d = IsoDate::ymd(2000, 1, 1);
        assert_eq!(d.to_days(), 10_957);
        assert_eq!(IsoDate::from_days(d.to_days()), d);
        assert_eq!(IsoDate::from_ymd(2026, 14, 1), Some(IsoDate::ymd(2027, 2, 1)));
        assert_eq!(IsoDate::from_ymd(2026, 3, 0), Some(IsoDate::ymd(2026, 2, 28)));
        assert_eq!(IsoDate::ymd(2026, 1, 1).to_excel_serial(), 46_023.0);
        assert_eq!(IsoDate::from_excel_serial(46_023.0), Some(IsoDate::ymd(2026, 1, 1)));
        assert_eq!(IsoDate::ymd(1900, 1, 1).to_excel_serial(), 1.0);
        // no time zone is more than 14 hours from UTC
        let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as f64 / 86_400.0;
        assert!((local_now().to_days_fraction() - utc).abs() < 0.6);
        assert_eq!(IsoDate::ymd(2026, 12, 9).iso_weekday(), 3);
    }

    /// What Excel 2016 (Korean) makes of the same texts in a calculation.
    #[test]
    fn typed_dates_as_in_excel() {
        let this = local_now().year;
        let ymd = |t: &str| IsoDate::parse_typed(t).map(|d| (d.year, d.month, d.day));
        for (t, want) in [
            ("26-1-31", (2026, 1, 31)),
            ("26/1/31", (2026, 1, 31)),
            ("2026-1-31", (2026, 1, 31)),
            ("2026년 1월 31일", (2026, 1, 31)),
            ("1/2/26", (2001, 2, 26)),
            ("99-1-1", (1999, 1, 1)),
            ("30-1-1", (1930, 1, 1)),
            ("29-1-1", (2029, 1, 1)),
            ("0-1-1", (2000, 1, 1)),
            ("2026/1", (2026, 1, 1)),
            ("1/2", (this, 1, 2)),
            ("1 / 2", (this, 1, 2)),
            ("13/1", (this, 1, 13)),
            ("31-12", (this, 12, 31)),
            ("２０２６－１－３１", (2026, 1, 31)),
            ("１/２", (this, 1, 2)),
        ] {
            assert_eq!(ymd(t), Some(want), "{t}");
        }
        // hours beyond a day carry over
        assert_eq!(ymd("1/2 25:00"), Some((this, 1, 3)));
        assert_eq!(IsoDate::parse_typed("26-1-31 10:30").unwrap().secs, 10 * 3600 + 30 * 60);
        for t in [
            "26.1.31",
            "2026.1.31",
            "1/32",
            "1/31/2026",
            "31/1/2026",
            "2/30",
            "1/2026",
            "126-1-1",
            "-1/2",
            "1//2",
            "2026-1-31.",
            "1899-12-31",
            "10000-1-1",
            "1.2",
            "010-1234-5678",
            "1101-01",
            "9:30",
            "",
            "-",
            "2026-13-1",
            "5",
            "1-2-3-4",
        ] {
            assert_eq!(ymd(t), None, "{t}");
        }
        assert_eq!(half_width("（１，２３４．５％）　가"), "(1,234.5%) 가");
    }
}
