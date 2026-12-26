//! Excel number formats (`#,##0.00;[Red]-0`, `yyyy-mm-dd`, `000-0000-0000`, `[h]:mm`, `# ?/?`),
//! used by `TEXT` and by the display of formatted cells.
//!
//! Numbers are rounded on their decimal digits (15 significant digits for doubles, all digits for
//! exact values), half away from zero as Excel does, never on the binary value.

use super::eval::to_number;
use crate::date::IsoDate;
use crate::value::{general_short, Value};

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Lit(String),
    /// `0`, `#` or `?`
    Digit(char),
    Point,
    Comma,
    Percent,
    /// `E+` (always signed) or `E-`
    Exp(bool),
    Slash,
    At,
    General,
    /// a run of `y`, `m`, `d`, `h`, `s` or `a` (Korean weekday)
    Date(char, usize),
    /// `[h]`, `[m]`, `[s]`
    Elapsed(char, usize),
    AmPm(String),
}

#[derive(Clone, Debug, Default)]
struct Section {
    parts: Vec<Part>,
    cond: Option<(String, f64)>,
    korean: bool,
    /// `[$-411]`: years of the Japanese eras
    japanese: bool,
    /// `[DBNum1]` to `[DBNum4]`: digits in Chinese or Korean characters; 0 = plain digits
    words: u8,
    /// only a colour, a condition or `[DBNum1]`, which stands for General
    bare: bool,
}

/// How `[DBNum1]` to `[DBNum4]` write the digits 0 to 9 and the units 10, 100, 1000, 10^4, 10^8, 10^12,
/// as Korean Excel does.
const WORDS: [(&str, &str); 4] = [
    ("０一二三四五六七八九", "十百千万億兆"),
    ("零壹貳參四伍六七八九", "拾百阡萬億兆"),
    ("０１２３４５６７８９", "十百千万億兆"),
    ("영일이삼사오육칠팔구", "십백천만억조"),
];

/// One digit in the characters of `[DBNum<words>]`.
fn digit(c: char, words: u8) -> char {
    match (c.to_digit(10), WORDS.get(usize::from(words).wrapping_sub(1))) {
        (Some(d), Some((digits, _))) => digits.chars().nth(d as usize).unwrap_or(c),
        _ => c,
    }
}

fn digits_in_words(s: &str, words: u8) -> String {
    s.chars().map(|c| digit(c, words)).collect()
}

/// A whole number read out: `12345` is 일만이천삼백사십오. Four digits make a group; what lies above
/// 조 is written digit by digit in front of it, as Excel does.
fn read_out(s: &str, words: u8) -> String {
    let s = s.trim_start_matches('0');
    let Some((_, units)) = WORDS.get(usize::from(words).wrapping_sub(1)) else { return s.to_string() };
    if s.is_empty() {
        return digit('0', words).to_string();
    }
    let units: Vec<char> = units.chars().collect();
    let d: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let (top, rest) = d.split_at(d.len().saturating_sub(12));
    if !top.is_empty() {
        if top.len() > 4 {
            out.extend(top.iter().map(|c| digit(*c, words)));
        } else {
            read_group(top, words, &units, &mut out);
        }
        out.push(units[5]);
    }
    let mut left = rest.len();
    while left > 0 {
        let n = (left - 1) % 4 + 1;
        let group = &rest[rest.len() - left..rest.len() - left + n];
        left -= n;
        if group.iter().any(|c| *c != '0') {
            read_group(group, words, &units, &mut out);
            if left > 0 {
                out.push(units[2 + left / 4]);
            }
        }
    }
    out
}

fn read_group(group: &[char], words: u8, units: &[char], out: &mut String) {
    for (i, c) in group.iter().enumerate() {
        let place = group.len() - 1 - i;
        if *c == '0' {
            continue;
        }
        // `[DBNum3]` alone leaves out the one of ten, hundred and thousand
        if !(words == 3 && *c == '1' && place > 0) {
            out.push(digit(*c, words));
        }
        if place > 0 {
            out.push(units[place - 1]);
        }
    }
}

/// NUMBERSTRING: 1 = 일만이천, 2 = 壹萬貳阡, 3 = 일이영영영.
pub fn number_words(v: &Value, x: f64, kind: u8) -> String {
    let n = Digits::of(v, x).round(0).int_digits();
    match kind {
        1 => read_out(&n, 4),
        2 => read_out(&n, 2),
        _ if n.is_empty() => digit('0', 4).to_string(),
        _ => digits_in_words(&n, 4),
    }
}

/// A part of a date or time: `width` digits at least. Years of four digits and numbers with a
/// leading zero are written digit by digit, others are read out (십이월, 이십사일).
fn date_number(n: i64, width: usize, words: u8) -> String {
    let s = format!("{n:0width$}");
    if words == 0 || width >= 4 || s.starts_with('0') || (words == 3 && s.len() < 3) {
        return digits_in_words(&s, words);
    }
    let read = read_out(&s, words);
    // 십이, not 일십이, except in the formal characters of `[DBNum2]`
    if words != 2 && s.len() == 2 && s.starts_with('1') {
        read.chars().skip(1).collect()
    } else {
        read
    }
}

impl Section {
    fn is_date(&self) -> bool {
        self.parts.iter().any(|p| matches!(p, Part::Date(..) | Part::Elapsed(..) | Part::AmPm(_)))
    }
    fn has_at(&self) -> bool {
        self.parts.contains(&Part::At)
    }
    /// Hours, minutes or seconds in all and nothing else of a date, which may be negative.
    fn only_elapsed(&self) -> Option<char> {
        let mut found = None;
        for p in &self.parts {
            match p {
                Part::Elapsed(c, _) if found.is_none() => found = Some(*c),
                Part::Lit(_) => {}
                _ => return None,
            }
        }
        found
    }
}

/// The name of the Japanese era of a day and the year in it.
fn era(d: &IsoDate) -> (&'static str, char, i32) {
    const ERAS: [(i32, u8, u8, &str, char); 5] =
        [(2019, 5, 1, "令和", 'R'), (1989, 1, 8, "平成", 'H'), (1926, 12, 25, "昭和", 'S'), (1912, 7, 30, "大正", 'T'), (1868, 1, 1, "明治", 'M')];
    let e = ERAS.iter().find(|e| (d.year, d.month, d.day.max(1)) >= (e.0, e.1, e.2)).unwrap_or(&ERAS[4]);
    (e.3, e.4, d.year - e.0 + 1)
}

fn starts_with_ci(chars: &[char], word: &str) -> bool {
    let mut n = 0;
    for (i, w) in word.chars().enumerate() {
        match chars.get(i) {
            Some(c) if c.eq_ignore_ascii_case(&w) => n += 1,
            _ => return false,
        }
    }
    n > 0
}

fn push_lit(parts: &mut Vec<Part>, c: char) {
    if let Some(Part::Lit(s)) = parts.last_mut() {
        s.push(c);
    } else {
        parts.push(Part::Lit(c.to_string()));
    }
}

/// Splits a format at the `;` that are not quoted, escaped or inside brackets.
fn split_sections(pattern: &str) -> Vec<Vec<char>> {
    let mut out = vec![Vec::new()];
    let (mut quoted, mut bracket, mut escaped) = (false, false, false);
    for c in pattern.chars() {
        let plain = !quoted && !bracket && !escaped;
        if plain && c == ';' {
            out.push(Vec::new());
            continue;
        }
        if escaped {
            escaped = false;
        } else if c == '"' {
            quoted = !quoted;
        } else if !quoted {
            match c {
                '\\' | '_' | '*' if !bracket => escaped = true,
                '[' => bracket = true,
                ']' => bracket = false,
                _ => {}
            }
        }
        if let Some(s) = out.last_mut() {
            s.push(c);
        }
    }
    out
}

fn bracket(inner: &str, sec: &mut Section) {
    let low = inner.to_ascii_lowercase();
    if let Some(first) = low.chars().next() {
        if matches!(first, 'h' | 'm' | 's') && low.chars().all(|c| c == first) {
            sec.parts.push(Part::Elapsed(first, low.len()));
            return;
        }
        if matches!(first, '<' | '>' | '=') {
            let n = low.chars().take_while(|c| matches!(c, '<' | '>' | '=')).count();
            if let Ok(v) = low[n..].trim().parse() {
                sec.cond = Some((low[..n].to_string(), v));
            }
            sec.bare = true;
            return;
        }
    }
    if let Some(n) = low.strip_prefix("dbnum").and_then(|n| n.parse().ok()) {
        sec.words = if n <= 4 { n } else { 0 };
    }
    sec.bare |= !low.starts_with('$');
    // `[$₩-412]`: currency text and locale; colours change no text
    if let Some(rest) = inner.strip_prefix('$') {
        let (symbol, locale) = rest.rsplit_once('-').unwrap_or((rest, ""));
        for c in symbol.chars() {
            push_lit(&mut sec.parts, c);
        }
        if locale.to_ascii_lowercase().ends_with("412") {
            sec.korean = true;
        }
        sec.japanese |= locale.to_ascii_lowercase().ends_with("411");
    }
}

fn parse_section(c: &[char]) -> Section {
    let mut sec = Section::default();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        let mut n = 1;
        match ch {
            '"' => {
                let end = c[i + 1..].iter().position(|x| *x == '"').map_or(c.len(), |p| i + 1 + p);
                for x in &c[i + 1..end] {
                    push_lit(&mut sec.parts, *x);
                }
                n = end + 1 - i;
            }
            '\\' => {
                if let Some(x) = c.get(i + 1) {
                    push_lit(&mut sec.parts, *x);
                }
                n = 2;
            }
            // `_x` leaves the width of x, `*x` fills the cell: one space and nothing in plain text
            '_' => {
                push_lit(&mut sec.parts, ' ');
                n = 2;
            }
            '*' => n = 2,
            '[' => {
                let end = c[i..].iter().position(|x| *x == ']').map_or(c.len(), |p| i + p);
                bracket(&c[i + 1..end].iter().collect::<String>(), &mut sec);
                n = end + 1 - i;
            }
            '0' | '#' | '?' => sec.parts.push(Part::Digit(ch)),
            '.' => sec.parts.push(Part::Point),
            ',' => sec.parts.push(Part::Comma),
            '%' => sec.parts.push(Part::Percent),
            '/' => sec.parts.push(Part::Slash),
            '@' => sec.parts.push(Part::At),
            'E' | 'e' if matches!(c.get(i + 1), Some('+' | '-')) => {
                sec.parts.push(Part::Exp(c[i + 1] == '+'));
                n = 2;
            }
            'G' | 'g' if starts_with_ci(&c[i..], "general") => {
                sec.parts.push(Part::General);
                n = 7;
            }
            'G' if starts_with_ci(&c[i..], "G/표준") => {
                sec.parts.push(Part::General);
                n = 4;
            }
            'A' | 'a' if starts_with_ci(&c[i..], "am/pm") => {
                sec.parts.push(Part::AmPm("AM/PM".into()));
                n = 5;
            }
            'A' | 'a' if starts_with_ci(&c[i..], "a/p") => {
                sec.parts.push(Part::AmPm(c[i..i + 3].iter().collect()));
                n = 3;
            }
            '오' if starts_with_ci(&c[i..], "오전/오후") => {
                sec.parts.push(Part::AmPm("오전/오후".into()));
                n = 5;
            }
            // e: the year of the local calendar, the same as yyyy in Korea; g: the era, which Korea has
            // none of; b: the year of the Buddhist calendar
            'e' | 'E' | 'g' | 'G' | 'b' | 'B' if !c.iter().any(|x| matches!(x, '0' | '#' | '?')) => {
                n = c[i..].iter().take_while(|x| x.eq_ignore_ascii_case(&ch)).count();
                sec.parts.push(Part::Date(ch.to_ascii_lowercase(), n));
            }
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' | 'a' | 'A' => {
                let low = ch.to_ascii_lowercase();
                n = c[i..].iter().take_while(|x| x.to_ascii_lowercase() == low).count();
                if low == 'a' && n < 3 {
                    for x in &c[i..i + n] {
                        push_lit(&mut sec.parts, *x);
                    }
                } else {
                    sec.parts.push(Part::Date(low, n));
                }
            }
            other => push_lit(&mut sec.parts, other),
        }
        i += n;
    }
    if sec.parts.is_empty() && sec.bare {
        sec.parts.push(Part::General);
    }
    sec
}

/// Decimal digits of a non-negative number: value = 0.d1d2d3... x 10^point.
#[derive(Clone, Debug)]
struct Digits {
    d: Vec<u8>,
    point: i32,
}

impl Digits {
    fn of(v: &Value, x: f64) -> Digits {
        let s = match v {
            Value::Int(n, _) => n.unsigned_abs().to_string(),
            Value::Decimal(n, _) => n.abs().to_string(),
            _ => {
                let sci = format!("{:.14e}", x.abs());
                let (m, e) = sci.split_once('e').unwrap_or((&sci, "0"));
                let d: Vec<u8> = m.bytes().filter(u8::is_ascii_digit).map(|c| c - b'0').collect();
                return Digits { d, point: e.parse::<i32>().unwrap_or(0) + 1 }.trimmed();
            }
        };
        let (ip, fp) = s.split_once('.').unwrap_or((&s, ""));
        Digits { d: ip.bytes().chain(fp.bytes()).filter(u8::is_ascii_digit).map(|c| c - b'0').collect(), point: ip.len() as i32 }.trimmed()
    }

    fn trimmed(mut self) -> Digits {
        let lead = self.d.iter().take_while(|c| **c == 0).count();
        self.d.drain(..lead);
        self.point -= lead as i32;
        while self.d.last() == Some(&0) {
            self.d.pop();
        }
        if self.d.is_empty() {
            self.point = 0;
        }
        self
    }

    /// Rounds half up to `places` digits after the decimal point.
    fn round(mut self, places: i32) -> Digits {
        let keep = self.point + places;
        if keep < 0 {
            return Digits { d: Vec::new(), point: 0 };
        }
        let keep = keep as usize;
        if keep >= self.d.len() {
            return self;
        }
        let up = self.d[keep] >= 5;
        self.d.truncate(keep);
        if up {
            let mut i = keep;
            loop {
                if i == 0 {
                    self.d.insert(0, 1);
                    self.point += 1;
                    break;
                }
                i -= 1;
                if self.d[i] == 9 {
                    self.d[i] = 0;
                } else {
                    self.d[i] += 1;
                    break;
                }
            }
        }
        self.trimmed()
    }

    fn int_digits(&self) -> String {
        (0..self.point.max(0)).map(|i| char::from(b'0' + self.d.get(i as usize).copied().unwrap_or(0))).collect()
    }

    fn frac_digits(&self, places: usize) -> String {
        (0..places as i32)
            .map(|k| {
                let i = self.point + k;
                char::from(b'0' + if i < 0 { 0 } else { self.d.get(i as usize).copied().unwrap_or(0) })
            })
            .collect()
    }

    fn is_zero(&self) -> bool {
        self.d.is_empty()
    }
}

/// Lays integer digits over the placeholders of `parts` (right to left; the first placeholder takes
/// every remaining digit), keeping the literals between them.
fn lay_integer(parts: &[Part], digits: &str, thousands: bool, words: u8) -> String {
    let d: Vec<char> = digits.chars().collect();
    let mut left = d.len();
    let mut pieces: Vec<String> = Vec::new();
    let mut placed = 0;
    let first = parts.iter().position(|p| matches!(p, Part::Digit(_)));
    let mut put = |c: char, pieces: &mut Vec<String>| {
        if thousands && placed > 0 && placed % 3 == 0 {
            pieces.push(if c == ' ' { " ".into() } else { ",".into() });
        }
        placed += 1;
        pieces.push(digit(c, words).to_string());
    };
    for (i, p) in parts.iter().enumerate().rev() {
        match p {
            Part::Digit(kind) => {
                if left > 0 {
                    left -= 1;
                    put(d[left], &mut pieces);
                } else if *kind == '0' {
                    put('0', &mut pieces);
                } else if *kind == '?' {
                    put(' ', &mut pieces);
                }
                if Some(i) == first {
                    while left > 0 {
                        left -= 1;
                        put(d[left], &mut pieces);
                    }
                }
            }
            Part::Lit(s) => pieces.push(s.clone()),
            Part::Percent => pieces.push("%".into()),
            Part::Slash => pieces.push("/".into()),
            _ => {}
        }
    }
    pieces.reverse();
    pieces.concat()
}

fn lay_fraction(parts: &[Part], digits: &str, words: u8) -> String {
    let d: Vec<char> = digits.chars().collect();
    let last = d.iter().rposition(|c| *c != '0').map_or(0, |p| p + 1);
    let mut out = String::new();
    let mut k = 0;
    for p in parts {
        match p {
            Part::Digit(kind) => {
                let c = d.get(k).copied().unwrap_or('0');
                k += 1;
                if k <= last || *kind == '0' {
                    out.push(digit(c, words));
                } else if *kind == '?' {
                    out.push(' ');
                }
            }
            Part::Lit(s) => out.push_str(s),
            Part::Percent => out.push('%'),
            Part::Slash => out.push('/'),
            Part::Point => out.push('.'),
            _ => {}
        }
    }
    out
}

/// Closest fraction to `x` in [0, 1) with a denominator up to `max`.
fn best_fraction(x: f64, max: u64) -> (u64, u64) {
    let (mut best, mut err) = ((0, 1), x);
    for den in 1..=max {
        let num = (x * den as f64).round();
        let e = (x - num / den as f64).abs();
        if e + 1e-13 < err {
            best = (num as u64, den);
            err = e;
        }
    }
    best
}

fn fraction(sec: &Section, x: f64) -> Option<(String, bool)> {
    let slash = sec.parts.iter().position(|p| *p == Part::Slash)?;
    let is_digit = |p: &Part| matches!(p, Part::Digit(_));
    let num_from = sec.parts[..slash].iter().rposition(|p| !is_digit(p)).map_or(0, |p| p + 1);
    let num_width = slash - num_from;
    if num_width == 0 {
        return None;
    }
    // the denominator: placeholders, or a fixed number written as text (`# ?/8`)
    let tail = &sec.parts[slash + 1..];
    let den_width = tail.iter().take_while(|p| is_digit(p)).count();
    let (fixed, after) = match tail.first() {
        Some(Part::Lit(s)) => {
            let n: String = s.chars().take_while(char::is_ascii_digit).collect();
            (n.parse::<u64>().ok().filter(|v| *v > 0)?, Some(s[n.len()..].to_string()))
        }
        _ if den_width > 0 => (0, None),
        _ => return None,
    };
    let head = &sec.parts[..num_from];
    let whole = head.iter().any(is_digit);
    let (mut ip, frac) = if whole { (x.floor(), x - x.floor()) } else { (0.0, x) };
    let (mut num, den) = if fixed > 0 {
        ((frac * fixed as f64).round() as u64, fixed)
    } else {
        let max = 10u64.pow(den_width.min(4) as u32) - 1;
        let (n, d) = best_fraction(frac - frac.floor(), max);
        (n + frac.floor() as u64 * d, d)
    };
    if whole && num == den {
        ip += 1.0;
        num = 0;
    }
    let int_text = format!("{ip:.0}");
    let mut out = String::new();
    if whole {
        let shown = if ip == 0.0 && num != 0 { "" } else { int_text.as_str() };
        out.push_str(&lay_integer(head, shown, false, sec.words));
    } else {
        for p in head {
            if let Part::Lit(s) = p {
                out.push_str(s);
            }
        }
    }
    let dw = if fixed > 0 { fixed.to_string().len() } else { den_width };
    if num == 0 && whole {
        out.push_str(&" ".repeat(num_width + 1 + dw));
    } else {
        out.push_str(&format!("{num:>num_width$}/{den:<dw$}"));
    }
    if let Some(a) = after {
        out.push_str(&a);
    }
    let rest = if fixed > 0 { 1 } else { den_width };
    for p in tail.iter().skip(rest) {
        if let Part::Lit(s) = p {
            out.push_str(s);
        }
    }
    Some((out, num != 0 || ip != 0.0))
}

/// Lays a non-negative number over a section. Also tells whether any non-zero digit is shown.
fn number(sec: &Section, v: &Value, x: f64) -> (String, bool) {
    if let Some(done) = fraction(sec, x.abs()) {
        return done;
    }
    let parts = &sec.parts;
    let percent = parts.iter().filter(|p| **p == Part::Percent).count() as i32;
    let last_digit = parts.iter().rposition(|p| matches!(p, Part::Digit(_)));
    let Some(last_digit) = last_digit else {
        let shown = if sec.words > 0 && (1e-9..1e30).contains(&x.abs()) {
            let d = Digits::of(v, x);
            let places = (d.d.len() as i32 - d.point).max(0) as usize;
            let point = if places > 0 { "." } else { "" };
            format!("{}{point}{}", read_out(&d.int_digits(), sec.words), digits_in_words(&d.frac_digits(places), sec.words))
        } else {
            digits_in_words(&general_short(x.abs()), sec.words)
        };
        let text = parts
            .iter()
            .map(|p| match p {
                Part::Lit(s) => s.clone(),
                Part::General => shown.clone(),
                Part::Percent => "%".into(),
                Part::Point => ".".into(),
                Part::Comma => ",".into(),
                Part::Slash => "/".into(),
                _ => String::new(),
            })
            .collect::<String>();
        return (text, x != 0.0);
    };
    let exp_at = parts.iter().position(|p| matches!(p, Part::Exp(_)));
    let mant_end = exp_at.unwrap_or(parts.len());
    let point_at = parts[..mant_end].iter().position(|p| *p == Part::Point);
    let int_end = point_at.unwrap_or(mant_end);
    let int_parts = &parts[..int_end];
    let frac_parts = point_at.map_or(&[][..], |p| &parts[p + 1..mant_end]);
    let places = frac_parts.iter().filter(|p| matches!(p, Part::Digit(_))).count();
    // `#,##0,,`: commas after the last digit of the integer or the whole number scale by 1000
    let scale = |ps: &[Part]| {
        let after = ps.iter().rposition(|p| matches!(p, Part::Digit(_))).map_or(0, |p| p + 1);
        ps[after..].iter().take_while(|p| **p == Part::Comma).count() as i32
    };
    let thousand_steps = if places > 0 { scale(frac_parts) + scale(int_parts) } else { scale(int_parts) };
    let first = int_parts.iter().position(|p| matches!(p, Part::Digit(_)));
    let last_int = int_parts.iter().rposition(|p| matches!(p, Part::Digit(_)));
    let thousands = matches!((first, last_int), (Some(a), Some(b)) if int_parts[a..b].contains(&Part::Comma));

    let mut digits = Digits::of(v, x);
    if !digits.is_zero() {
        digits.point += 2 * percent - 3 * thousand_steps;
    }
    let (mut exponent, mut out) = (0i32, String::new());
    if exp_at.is_some() {
        let width = int_parts.iter().filter(|p| matches!(p, Part::Digit(_))).count().max(1) as i32;
        if !digits.is_zero() {
            // one integer digit per placeholder; `##0.0E+0` keeps multiples of three
            exponent = if width > 1 { (digits.point - 1).div_euclid(width) * width } else { digits.point - 1 };
            let mut m = digits.clone();
            m.point -= exponent;
            let rounded = m.round(places as i32);
            if rounded.point > width {
                exponent += width;
                digits.point -= exponent;
                digits = digits.round(places as i32);
            } else {
                digits = rounded;
            }
        }
    } else {
        digits = digits.round(places as i32);
    }
    let shown = !digits.is_zero();
    let mut int_text = digits.int_digits();
    if exp_at.is_some() && int_text.is_empty() {
        int_text.push('0');
    }
    if first.is_some() {
        out.push_str(&lay_integer(int_parts, &int_text, thousands, sec.words));
    } else {
        for p in int_parts {
            if let Part::Lit(s) = p {
                out.push_str(s);
            }
        }
        out.push_str(&digits_in_words(&int_text, sec.words));
    }
    if point_at.is_some() {
        // the point stays when an optional fraction is empty: 5 in `0.##` is `5.`, as in Excel
        out.push('.');
        out.push_str(&lay_fraction(frac_parts, &digits.frac_digits(places), sec.words));
    }
    if let Some(e) = exp_at {
        let signed = parts[e] == Part::Exp(true);
        out.push('E');
        if exponent < 0 {
            out.push('-');
        } else if signed {
            out.push('+');
        }
        out.push_str(&lay_integer(&parts[e + 1..=last_digit.max(e)], &exponent.unsigned_abs().to_string(), false, sec.words));
        for p in parts.iter().skip(last_digit.max(e) + 1) {
            if let Part::Lit(s) = p {
                out.push_str(s);
            }
        }
    }
    (out, shown)
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const DAYS_KO: [&str; 7] = ["월", "화", "수", "목", "금", "토", "일"];

fn date(sec: &Section, v: &Value, x: f64) -> Option<String> {
    let parts = &sec.parts;
    // digits after `s.` are fractions of a second
    let sub = parts
        .windows(2)
        .position(|w| matches!(w[0], Part::Date('s', _) | Part::Elapsed('s', _)) && w[1] == Part::Point)
        .map_or(0, |p| parts[p + 2..].iter().take_while(|q| **q == Part::Digit('0')).count())
        .min(3);
    let ticks = 10i64.pow(sub as u32);
    if !(0.0..2_958_466.0).contains(&x) {
        // only a bare `[h]`, `[m]` or `[s]` counts below zero
        let c = sec.only_elapsed()?;
        let t = match c {
            'h' => (x * 24.0).trunc(),
            'm' => (x * 1440.0).trunc(),
            _ => (x * 86_400.0).round(),
        };
        let text = parts.iter().map(|p| match p {
            Part::Elapsed(_, n) => format!("{:0>1$}", format!("{:.0}", t.abs()), (*n).min(20)),
            Part::Lit(s) => s.clone(),
            _ => String::new(),
        });
        return Some(format!("{}{}", if x < 0.0 { "-" } else { "" }, text.collect::<String>()));
    }
    let (day, tick) = match v {
        Value::Date(d) => (d.date_only(), d.secs.max(0) as i64 * ticks),
        _ => {
            let mut whole = x.floor();
            let mut t = ((x - whole) * 86_400.0 * ticks as f64).round() as i64;
            if t >= 86_400 * ticks {
                t = 0;
                whole += 1.0;
            }
            // serial 0 is Excel's "1900-01-00"
            let d = if whole < 1.0 { IsoDate::ymd(1900, 1, 0) } else { IsoDate::from_excel_serial(whole).unwrap_or(IsoDate::ymd(1900, 1, 0)) };
            (d, t)
        }
    };
    let secs = tick / ticks;
    let days = match v {
        Value::Date(d) => d.date_only().to_excel_serial() as i64,
        _ => (x + 0.5 / 86_400.0 / ticks as f64).floor() as i64,
    };
    let total = days.saturating_mul(86_400) + secs;
    let ampm = parts.iter().any(|p| matches!(p, Part::AmPm(_)));
    let part = |n: i64, width: usize| date_number(n, width, sec.words);
    let weekday = (day.excel_weekday() - 1) as usize;
    let mut out = String::new();
    let mut last = ' ';
    for (i, p) in parts.iter().enumerate() {
        let next = parts[i + 1..].iter().find_map(|q| match q {
            Part::Date(c, _) | Part::Elapsed(c, _) => Some(*c),
            _ => None,
        });
        match p {
            Part::Date('y', n) => out.push_str(&if *n <= 2 { part(i64::from(day.year % 100), 2) } else { part(i64::from(day.year), 4) }),
            Part::Date('b', n) if *n <= 2 => out.push_str(&part(i64::from((day.year + 543) % 100), 2)),
            Part::Date('b', _) => out.push_str(&part(i64::from(day.year + 543), 4)),
            Part::Date('g', _) if !sec.japanese => {}
            Part::Date('g', n) => {
                let (name, letter, _) = era(&day);
                match n {
                    1 => out.push(letter),
                    2 => out.extend(name.chars().next()),
                    _ => out.push_str(name),
                }
            }
            Part::Date('e', n) if sec.japanese => out.push_str(&part(i64::from(era(&day).2), (*n).min(2))),
            Part::Date('e', _) => out.push_str(&part(i64::from(day.year), 4)),
            Part::Date('m', n) if *n <= 2 && (last == 'h' || next == Some('s')) => out.push_str(&part(secs / 60 % 60, *n)),
            Part::Date('m', n) => {
                let name = MONTHS[(day.month as usize).clamp(1, 12) - 1];
                out.push_str(&match n {
                    1 | 2 => part(i64::from(day.month), *n),
                    3 if sec.korean => part(i64::from(day.month), 1),
                    3 => name[..3].to_string(),
                    4 if sec.korean => format!("{}월", part(i64::from(day.month), 1)),
                    5 => name[..1].to_string(),
                    _ => name.to_string(),
                });
            }
            Part::Date('d', n) => out.push_str(&match n {
                1 | 2 => part(i64::from(day.day), *n),
                3 if sec.korean => DAYS_KO[weekday].to_string(),
                3 => DAYS[weekday][..3].to_string(),
                _ if sec.korean => format!("{}요일", DAYS_KO[weekday]),
                _ => DAYS[weekday].to_string(),
            }),
            Part::Date('a', n) => {
                out.push_str(DAYS_KO[weekday]);
                if *n > 3 {
                    out.push_str("요일");
                }
            }
            Part::Date('h', n) => {
                let h = secs / 3600;
                let h = if ampm && h % 12 == 0 {
                    12
                } else if ampm {
                    h % 12
                } else {
                    h
                };
                out.push_str(&part(h, (*n).min(2)));
            }
            Part::Date(_, n) => out.push_str(&part(secs % 60, (*n).min(2))),
            Part::Elapsed(c, n) => {
                let t = match c {
                    'h' => total / 3600,
                    'm' => total / 60,
                    _ => total,
                };
                out.push_str(&part(t, (*n).min(20)));
            }
            Part::AmPm(kind) => {
                let pm = secs >= 43_200;
                let mark = if sec.korean || kind.starts_with('오') {
                    if pm {
                        "오후"
                    } else {
                        "오전"
                    }
                } else if kind == "AM/PM" {
                    if pm {
                        "PM"
                    } else {
                        "AM"
                    }
                } else if pm {
                    &kind[2..]
                } else {
                    &kind[..1]
                };
                out.push_str(mark);
            }
            Part::Lit(s) => out.push_str(s),
            Part::Slash => out.push('/'),
            Part::Comma => out.push(','),
            Part::Percent => out.push('%'),
            Part::Point if sub > 0 && last == 's' => out.push_str(&format!(".{:0sub$}", tick % ticks)),
            Part::Point => out.push('.'),
            Part::Digit(_) | Part::Exp(_) | Part::At | Part::General => {}
        }
        if let Part::Date(c, _) | Part::Elapsed(c, _) = p {
            last = *c;
        }
    }
    Some(out)
}

/// Text of a value in an Excel number format. A value the format cannot show (text without an `@`
/// section, a date out of range) keeps its plain text.
pub fn format_pattern(v: &Value, pattern: &str) -> String {
    try_pattern(v, pattern).unwrap_or_else(|| v.text_value())
}

/// A pattern as the function `TEXT` takes it in Korean Excel: `\` is the won sign of the Korean keyboard
/// and `!` lets the next character stand for itself. (In a cell's number format `\` does the latter.)
pub fn typed_pattern(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let (mut quoted, mut bracket) = (false, false);
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' if !bracket => quoted = !quoted,
            '[' if !quoted => bracket = true,
            ']' if !quoted => bracket = false,
            '\\' if !quoted && !bracket => {
                out.push_str("\"₩\"");
                continue;
            }
            '!' if !quoted && !bracket => {
                out.extend(['\\', chars.next().unwrap_or('!')]);
                continue;
            }
            '_' | '*' if !quoted && !bracket => {
                out.push(c);
                out.extend(chars.next());
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

/// `format_pattern`, or None for a number that a date format cannot show (`TEXT` gives `#VALUE!`).
pub fn try_pattern(v: &Value, pattern: &str) -> Option<String> {
    if pattern.is_empty() || pattern.eq_ignore_ascii_case("general") {
        return Some(v.text_value());
    }
    let secs: Vec<Section> = split_sections(pattern).iter().map(|s| parse_section(s)).collect();
    let x = match v {
        Value::Date(d) => Some(d.to_excel_serial()),
        Value::Text(_) | Value::Bool(_) | Value::Error(_) => None,
        other => to_number(other).ok(),
    };
    let Some(x) = x else {
        let sec = secs.get(3).or_else(|| secs.last().filter(|s| s.has_at()));
        return Some(match (v, sec) {
            (Value::Text(t), Some(sec)) => sec
                .parts
                .iter()
                .map(|p| match p {
                    Part::At | Part::General => t.clone(),
                    Part::Lit(s) => s.clone(),
                    _ => String::new(),
                })
                .collect(),
            _ => v.text_value(),
        });
    };
    // a trailing text section does not take part in choosing by sign
    let n = if secs.len() > 1 && secs.len() < 4 && secs.last().is_some_and(Section::has_at) { secs.len() - 1 } else { secs.len().min(3) };
    let holds = |(op, c): &(String, f64)| match op.as_str() {
        "<" => x < *c,
        "<=" => x <= *c,
        ">" => x > *c,
        ">=" => x >= *c,
        "<>" => x != *c,
        _ => x == *c,
    };
    let conditional = secs[..n].iter().any(|s| s.cond.is_some());
    let (k, minus) = if conditional {
        match secs[..n].iter().position(|s| s.cond.as_ref().is_none_or(holds)) {
            // `[<0]` sections write their own sign
            Some(k) => (k, x < 0.0 && !secs[k].cond.as_ref().is_some_and(|(op, c)| op.starts_with('<') && *c <= 0.0)),
            None => return Some("#".repeat(8)),
        }
    } else if x < 0.0 && n > 1 {
        (1, false)
    } else if x == 0.0 && n > 2 {
        (2, false)
    } else {
        (0, x < 0.0)
    };
    let sec = &secs[k];
    if sec.is_date() {
        return date(sec, v, x);
    }
    if sec.has_at() {
        // a format for text shows a number as General does, without its other characters
        return Some(if matches!(v, Value::Date(_)) { v.text_value() } else { general_short(x) });
    }
    let (body, shown) = number(sec, v, x);
    Some(if minus && shown { format!("-{body}") } else { body })
}

/// Whether a number format shows a date: a `y` or `d` outside quotes and brackets.
pub fn is_date_format(code: &str) -> bool {
    let b = code.as_bytes();
    let (mut q, mut br) = (false, false);
    let mut i = 0;
    while i < b.len() {
        let c = b[i].to_ascii_lowercase();
        if q {
            q = c != b'"';
        } else if br {
            br = c != b']';
        } else if c == b'"' {
            q = true;
        } else if c == b'[' {
            br = true;
        } else if matches!(c, b'\\' | b'_' | b'*') {
            i += 1;
        } else if c == b'y' || c == b'd' {
            return true;
        }
        i += 1;
    }
    false
}

/// A number in the General format cut to fit a cell, as Excel does: fewer decimals first, then an
/// exponent. `fits` tells whether a text has room. None when nothing short enough is the number.
pub fn shorter_number(text: &str, fits: impl Fn(&str) -> bool) -> Option<String> {
    let (number, unit) = text.split_at(text.find(' ').unwrap_or(text.len()));
    let v: f64 = number.parse().ok()?;
    let decimals = number.split_once('.').map_or(0, |(_, d)| d.len()).min(15);
    let sign = |t: String| if t.trim_start_matches(['-', '0', '.']).is_empty() { "0".to_string() } else { t };
    if v == 0.0 || v.abs() >= 1e-4 {
        for places in (0..decimals).rev() {
            let t = format!("{v:.places$}");
            let t = sign(if places > 0 { t.trim_end_matches('0').trim_end_matches('.').to_string() } else { t }) + unit;
            if fits(&t) {
                return Some(t);
            }
        }
    }
    (0..=5usize).rev().find_map(|places| {
        let t = format!("{v:.places$e}");
        let (m, exp) = t.split_once('e')?;
        let exp: i32 = exp.parse().ok()?;
        let m = if m.contains('.') { m.trim_end_matches('0').trim_end_matches('.') } else { m };
        let t = format!("{m}E{}{:02}{unit}", if exp < 0 { '-' } else { '+' }, exp.abs());
        fits(&t).then_some(t)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::parse_input;

    fn f(v: &str, p: &str) -> String {
        format_pattern(&parse_input(v), p)
    }

    #[test]
    fn numbers_round_on_decimal_digits() {
        for (v, p, want) in [
            ("0.5", "0", "1"),
            ("2.5", "0", "3"),
            ("2.675", "0.00", "2.68"),
            ("1.005", "0.00", "1.01"),
            ("999.995", "#,##0.00", "1,000.00"),
            ("1234.5", "₩#,##0", "₩1,235"),
            ("0.256", "0.0%", "25.6%"),
            ("0.285", "0%", "29%"),
            ("1234567", "#,##0,", "1,235"),
            ("1234567890", "0.0,,", "1234.6"),
            ("12345.678", "0.00E+00", "1.23E+04"),
            ("0.00012", "0.0E+00", "1.2E-04"),
            ("123456", "##0.0E+0", "123.5E+3"),
            ("9.999", "0.0E+0", "1.0E+1"),
            ("5", "0.##", "5."),
            ("5.1", "0.0#", "5.1"),
            ("0.5", "#.00", ".50"),
            ("7", "000", "007"),
            ("-0.4", "0", "0"),
        ] {
            assert_eq!(f(v, p), want, "{v} in {p}");
        }
        assert_eq!(format_pattern(&Value::num(2.675), "0.00"), "2.68");
        assert_eq!(format_pattern(&Value::num(0.1 + 0.2), "0.0000000000000000"), "0.3000000000000000");
    }

    #[test]
    fn sections_literals_and_masks() {
        for (v, p, want) in [
            ("1234567", "000-0000", "123-4567"),
            ("1012345678", "000-0000-0000", "010-1234-5678"),
            ("-5", "[Red]0;[Blue]-0", "-5"),
            ("-5", "#,##0;(#,##0)", "(5)"),
            ("0", "#,##0;-#,##0;\"-\"", "-"),
            ("5", "0 \"added; ok\"", "5 added; ok"),
            ("12345.678", "#,##0.00_)", "12,345.68 "),
            ("3", "General\"개\"", "3개"),
            ("1500", "[>=1000]#,##0,\"K\";0", "2K"),
            ("15", "[>=1000]#,##0,\"K\";0", "15"),
            ("1234", "[$₩-412]#,##0", "₩1,234"),
            ("12.5", "# ?/?", "12 1/2"),
            ("0.75", "?/?", "3/4"),
            ("0.3", "# ?/8", " 2/8"),
        ] {
            assert_eq!(f(v, p), want, "{v} in {p}");
        }
        assert_eq!(format_pattern(&Value::text("abc"), "0;0;0;@\"!\""), "abc!");
        assert_eq!(format_pattern(&Value::text("abc"), "0.00"), "abc");
        assert_eq!(format_pattern(&Value::Bool(true), "0"), "TRUE");
    }

    #[test]
    fn dates_and_times() {
        for (v, p, want) in [
            ("2024-03-05", "yyyy\"년\" m월 d일", "2024년 3월 5일"),
            ("2024-03-05", "yyyy-mm-dd (aaa)", "2024-03-05 (화)"),
            ("2024-03-05", "aaaa", "화요일"),
            ("2024-03-05", "d", "5"),
            ("2024-03-05", "ddd, mmm d", "Tue, Mar 5"),
            ("2024-03-05", "[$-412]dddd", "화요일"),
            ("2024-03-05 18:07:09", "h:mm:ss AM/PM", "6:07:09 PM"),
            ("2024-03-05 18:07:09", "오전/오후 h:mm", "오후 6:07"),
            ("0.25", "h:mm", "6:00"),
            ("1.5", "[h]:mm", "36:00"),
            ("0.5", "hh:mm:ss.00", "12:00:00.00"),
            ("0.999999", "[h]:mm", "24:00"),
        ] {
            assert_eq!(f(v, p), want, "{v} in {p}");
        }
        assert_eq!(f("-1", "yyyy"), "-1");
    }

    #[test]
    fn long_numbers_are_shortened() {
        let fit = |t: &str, n: usize| shorter_number(t, |s| s.chars().count() <= n);
        assert_eq!(fit("79.3478123456", 8).as_deref(), Some("79.34781"));
        assert_eq!(fit("-0.98765", 5).as_deref(), Some("-0.99"));
        assert_eq!(fit("2.0004", 4).as_deref(), Some("2"));
        assert_eq!(fit("-0.0004", 4).as_deref(), Some("0"));
        assert_eq!(fit("0.0000123456", 8).as_deref(), Some("1.23E-05"));
        assert_eq!(fit("123456789012", 8).as_deref(), Some("1.23E+11"));
        assert_eq!(fit("12.3456 kPa", 8).as_deref(), Some("12.3 kPa"));
        assert_eq!(fit("123456", 4), None);
        assert!(is_date_format("yyyy-mm-dd") && !is_date_format("[Red]0.0 \"day\""));
    }
}
