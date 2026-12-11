//! Number formats and plain-text tables in the style of Stata's results window.

/// `%9.0g`-like general format: no leading zero before the decimal point, as Stata prints.
pub fn general(x: f64, width: usize) -> String {
    if x.is_nan() {
        return ".".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    let digits = width.saturating_sub(1).clamp(4, 16);
    if x.fract() == 0.0 && x.abs() < 10f64.powi(digits as i32) {
        return format!("{x:.0}");
    }
    let magnitude = x.abs().log10().floor() as i32;
    if magnitude >= digits as i32 || magnitude < -5 {
        let s = format!("{:.*e}", digits.saturating_sub(5).max(2), x);
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let e: i32 = e.parse().unwrap_or(0);
        return format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    let decimals = (digits as i32 - 1 - magnitude.max(0)).clamp(0, 12) as usize;
    let mut s = format!("{x:.decimals$}");
    if s.contains('.') {
        s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    if let Some(rest) = s.strip_prefix("0.") {
        format!(".{rest}")
    } else if let Some(rest) = s.strip_prefix("-0.") {
        format!("-.{rest}")
    } else {
        s
    }
}

fn commas(s: &str) -> String {
    let (sign, rest) = s.strip_prefix('-').map_or(("", s), |r| ("-", r));
    let (whole, fraction) = rest.split_once('.').map_or((rest, None), |(a, b)| (a, Some(b)));
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    match fraction {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

/// A number with a Stata display format such as `%9.2f`, `%12.0gc` or `%8.3e`.
pub fn format_number(x: f64, format: &str) -> String {
    let Some(spec) = format.strip_prefix('%') else { return general(x, 10) };
    if x.is_nan() {
        return ".".into();
    }
    let spec = spec.trim_start_matches('-').trim_start_matches('0');
    let width: usize = spec.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(10);
    let rest: String = spec.chars().skip_while(char::is_ascii_digit).collect();
    let rest = rest.strip_prefix('.').unwrap_or(&rest);
    let decimals: usize = rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0);
    let kind: String = rest.chars().skip_while(char::is_ascii_digit).collect();
    let body = match kind.chars().next() {
        Some('f') => format!("{x:.*}", decimals.min(30)),
        Some('e') => format!("{x:.*e}", decimals.min(30)),
        _ if decimals > 0 => format!("{x:.*}", decimals.min(30)),
        _ => general(x, width),
    };
    if kind.ends_with('c') {
        commas(&body)
    } else {
        body
    }
}

/// A number for a results column of nine characters.
pub fn num(x: f64) -> String {
    general(x, 9)
}

pub fn fixed(x: f64, decimals: usize) -> String {
    if x.is_nan() {
        ".".into()
    } else {
        format!("{x:.decimals$}")
    }
}

/// Characters a string occupies in a fixed-width window (Korean and CJK take two).
pub fn width(s: &str) -> usize {
    s.chars()
        .map(|c| {
            if ('\u{1100}'..='\u{115f}').contains(&c)
                || ('\u{2e80}'..='\u{d7a3}').contains(&c)
                || ('\u{f900}'..='\u{faff}').contains(&c)
                || ('\u{ff00}'..='\u{ff60}').contains(&c)
            {
                2
            } else {
                1
            }
        })
        .sum()
}

pub fn pad_left(s: &str, w: usize) -> String {
    format!("{}{s}", " ".repeat(w.saturating_sub(width(s))))
}

pub fn pad_right(s: &str, w: usize) -> String {
    format!("{s}{}", " ".repeat(w.saturating_sub(width(s))))
}

/// A table with the first column left of a bar and the others right-aligned:
/// `header` is printed above a rule, `body` below it; an empty row draws another rule.
pub fn render(header: &[String], body: &[Vec<String>]) -> String {
    let columns = body.iter().map(Vec::len).chain([header.len()]).max().unwrap_or(0);
    let mut widths = vec![0usize; columns];
    for row in std::iter::once(header).chain(body.iter().map(Vec::as_slice)) {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(width(cell));
        }
    }
    if let Some(first) = widths.first_mut() {
        *first = (*first).max(10);
    }
    for w in widths.iter_mut().skip(1) {
        *w = (*w).max(8);
    }
    let rule = |cross: char| {
        let rest: usize = widths.iter().skip(1).map(|w| w + 2).sum();
        format!("{}{cross}{}\n", "-".repeat(widths.first().copied().unwrap_or(0) + 1), "-".repeat(rest))
    };
    let line = |row: &[String]| {
        let mut s = String::new();
        for (i, w) in widths.iter().enumerate() {
            let cell = row.get(i).map_or("", String::as_str);
            if i == 0 {
                s.push_str(&pad_left(cell, *w));
                s.push_str(" |");
            } else {
                s.push_str("  ");
                s.push_str(&pad_left(cell, *w));
            }
        }
        s.trim_end().to_string() + "\n"
    };
    let mut out = String::new();
    if !header.is_empty() {
        out.push_str(&line(header));
        out.push_str(&rule('+'));
    }
    for row in body {
        if row.is_empty() {
            out.push_str(&rule('+'));
        } else {
            out.push_str(&line(row));
        }
    }
    out.push_str(&rule('-'));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stata_style_numbers() {
        assert_eq!(general(1.0 / 3.0, 9), ".3333333");
        assert_eq!(general(-0.5, 9), "-.5");
        assert_eq!(general(1234.0, 9), "1234");
        assert_eq!(general(f64::NAN, 9), ".");
        assert_eq!(format_number(1234567.891, "%12.2fc"), "1,234,567.89");
        assert_eq!(format_number(2.5, "%9.3f"), "2.500");
    }
}
