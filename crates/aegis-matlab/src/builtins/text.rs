//! Text, printing, errors and regular expressions.

use super::{arg, matrix, one, scalar, text_arg, Handled, Outputs};
use crate::format::{self, fmt_g};
use crate::interp::Interp;
use crate::strings::{self, StrArray};
use crate::time;
use crate::value::{CellArray, Class, MValue, Matrix, StructValue};
use regex::{Regex, RegexBuilder};

const MAX_TEXT: usize = 1_000_000;

#[derive(Clone)]
enum Item {
    Num(f64),
    Text(String),
    /// text in single quotes: `%d` takes the numbers of its characters
    Chars(String),
}

fn flatten(args: &[MValue]) -> Result<Vec<Item>, String> {
    let mut out = Vec::new();
    for a in args {
        match a {
            MValue::Num(m) if m.class == Class::Char => out.push(Item::Chars(m.text())),
            MValue::Num(m) if time::is_time(m.class) => out.extend(m.re.iter().map(|&x| Item::Text(time::text(m.class, x)))),
            MValue::Str(s) => out.extend(s.data.iter().map(|t| Item::Text(t.clone()))),
            MValue::Num(m) => out.extend(m.re.iter().map(|&x| Item::Num(x))),
            MValue::Func(f) => out.push(Item::Text(f.describe())),
            other => return Err(format!("a {} cannot be formatted", other.class_name())),
        }
        if out.len() > MAX_TEXT {
            return Err("too many values to format".into());
        }
    }
    Ok(out)
}

/// Backslash escapes of a format string.
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('a' | 'b' | 'f' | 'v') => {}
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

struct Spec {
    minus: bool,
    plus: bool,
    space: bool,
    zero: bool,
    alternate: bool,
    width: usize,
    precision: Option<usize>,
    conversion: char,
}

/// `1.5e+03`, with the exponent written as C does.
fn exponential(v: f64, precision: usize) -> String {
    let s = format!("{v:.precision$e}");
    match s.split_once('e') {
        Some((m, e)) => {
            let e: i32 = e.parse().unwrap_or(0);
            format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
        }
        None => s,
    }
}

fn pad(body: String, spec: &Spec, numeric: bool) -> String {
    let len = body.chars().count();
    if len >= spec.width {
        return body;
    }
    let fill = spec.width - len;
    if spec.minus {
        body + &" ".repeat(fill)
    } else if spec.zero && numeric {
        let (sign, digits) = match body.chars().next() {
            Some(c @ ('-' | '+' | ' ')) => (c.to_string(), body[1..].to_string()),
            _ => (String::new(), body),
        };
        sign + &"0".repeat(fill) + &digits
    } else {
        " ".repeat(fill) + &body
    }
}

fn convert(spec: &Spec, item: &Item) -> String {
    let signed = |v: f64, body: String| {
        if v.is_sign_negative() || body.starts_with('-') {
            body
        } else if spec.plus {
            format!("+{body}")
        } else if spec.space {
            format!(" {body}")
        } else {
            body
        }
    };
    let v = match item {
        Item::Text(t) | Item::Chars(t) => {
            let mut t = t.clone();
            if spec.conversion == 's' {
                if let Some(p) = spec.precision {
                    t = t.chars().take(p).collect();
                }
            }
            return pad(t, spec, false);
        }
        Item::Num(v) => *v,
    };
    if !v.is_finite() && !matches!(spec.conversion, 'c') {
        return pad(signed(v, format::special(v).to_string()), spec, false);
    }
    let body = match spec.conversion {
        'd' | 'i' | 'u' => {
            if v.fract() == 0.0 && v.abs() < 9e18 {
                format!("{}", v as i64)
            } else {
                exponential(v, spec.precision.unwrap_or(6))
            }
        }
        'f' | 'F' => format!("{v:.*}", spec.precision.unwrap_or(6).min(100)),
        'e' => exponential(v, spec.precision.unwrap_or(6).min(100)),
        'E' => exponential(v, spec.precision.unwrap_or(6).min(100)).to_uppercase(),
        'g' => fmt_g(v, spec.precision.unwrap_or(6)),
        'G' => fmt_g(v, spec.precision.unwrap_or(6)).to_uppercase(),
        'x' => format!("{}{:x}", if spec.alternate { "0x" } else { "" }, v as i64),
        'X' => format!("{}{:X}", if spec.alternate { "0X" } else { "" }, v as i64),
        'o' => format!("{:o}", v as i64),
        'c' => crate::value::char_of(v).to_string(),
        // the character with that number, as in sprintf('%s', 65)
        's' if v.fract() == 0.0 && (0.0..1_114_112.0).contains(&v) => crate::value::char_of(v).to_string(),
        's' => exponential(v, spec.precision.unwrap_or(6)),
        _ => format::num2str(v),
    };
    match spec.conversion {
        'd' | 'i' | 'u' | 'f' | 'F' | 'e' | 'E' | 'g' | 'G' => pad(signed(v, body), spec, true),
        _ => pad(body, spec, false),
    }
}

/// MATLAB's `sprintf`: the format is reused until every value has been printed.
pub fn sprintf(fmt: &str, args: &[MValue]) -> Result<String, String> {
    let mut items = flatten(args)?;
    let chars: Vec<char> = unescape(fmt).chars().collect();
    let mut out = String::new();
    let mut next = 0usize;
    loop {
        let mut i = 0;
        let mut consumed_any = false;
        while i < chars.len() {
            if chars[i] != '%' {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            if chars.get(i + 1) == Some(&'%') {
                out.push('%');
                i += 2;
                continue;
            }
            let start = i;
            i += 1;
            let mut spec = Spec { minus: false, plus: false, space: false, zero: false, alternate: false, width: 0, precision: None, conversion: ' ' };
            while let Some(c) = chars.get(i) {
                match c {
                    '-' => spec.minus = true,
                    '+' => spec.plus = true,
                    ' ' => spec.space = true,
                    '0' => spec.zero = true,
                    '#' => spec.alternate = true,
                    _ => break,
                }
                i += 1;
            }
            let number = |items: &[Item], i: &mut usize, next: &mut usize| -> Option<usize> {
                if chars.get(*i) == Some(&'*') {
                    *i += 1;
                    let v = match items.get(*next) {
                        Some(Item::Num(v)) => *v as usize,
                        _ => 0,
                    };
                    *next += 1;
                    return Some(v.min(10_000));
                }
                let mut v = None;
                while let Some(d) = chars.get(*i).and_then(|c| c.to_digit(10)) {
                    v = Some((v.unwrap_or(0) * 10 + d as usize).min(10_000));
                    *i += 1;
                }
                v
            };
            spec.width = number(&items, &mut i, &mut next).unwrap_or(0);
            if chars.get(i) == Some(&'.') {
                i += 1;
                spec.precision = Some(number(&items, &mut i, &mut next).unwrap_or(0));
            }
            // length modifiers such as %ld mean nothing here
            while matches!(chars.get(i), Some('l' | 'h')) {
                i += 1;
            }
            let Some(&c) = chars.get(i) else {
                out.extend(&chars[start..]);
                break;
            };
            i += 1;
            if !"diufFeEgGxXocs".contains(c) {
                out.extend(&chars[start..i]);
                continue;
            }
            spec.conversion = c;
            if items.is_empty() {
                out.push_str(&pad(String::new(), &spec, false));
                continue;
            }
            if let Some(Item::Chars(t)) = items.get(next).filter(|_| !"sc".contains(c)) {
                if !t.is_empty() {
                    let codes: Vec<Item> = t.chars().map(|c| Item::Num(f64::from(u32::from(c)))).collect();
                    items.splice(next..=next, codes);
                }
            }
            let Some(item) = items.get(next) else {
                return Ok(out);
            };
            next += 1;
            consumed_any = true;
            out.push_str(&convert(&spec, item));
            if out.len() > MAX_TEXT {
                return Err("the formatted text is too long".into());
            }
        }
        if next >= items.len() || !consumed_any || out.len() > MAX_TEXT {
            return Ok(out);
        }
    }
}

fn cell_of_text(items: Vec<String>) -> MValue {
    MValue::Cell(CellArray::row(items.iter().map(|s| MValue::string(s)).collect()))
}

/// Applies `f` to a string or to every string of a cell array.
fn map_text(v: &MValue, f: &dyn Fn(&str) -> MValue) -> Result<MValue, String> {
    match v {
        MValue::Cell(c) => {
            let data = c.data.iter().map(|x| map_text(x, f)).collect::<Result<_, _>>()?;
            Ok(MValue::Cell(CellArray { rows: c.rows, cols: c.cols, data }))
        }
        other => Ok(f(&other.to_text()?)),
    }
}

/// A logical test of a string or of each string in a cell array.
fn test_text(v: &MValue, f: &dyn Fn(&str) -> bool) -> Outputs {
    match v {
        MValue::Cell(c) => {
            let values = c.data.iter().map(|x| f64::from(u8::from(x.to_text().is_ok_and(|s| f(&s))))).collect();
            one(Matrix::new(c.rows, c.cols, values).into_logical())
        }
        other => one(Matrix::boolean(f(&other.to_text()?))),
    }
}

fn compare(args: &[MValue], ignore_case: bool, prefix: Option<usize>) -> Outputs {
    let fold = |s: String| {
        if ignore_case {
            s.to_lowercase()
        } else {
            s
        }
    };
    let equal = |a: &MValue, b: &MValue| -> bool {
        if !a.is_text() || !b.is_text() {
            return false;
        }
        let (x, y) = (fold(a.to_text().unwrap_or_default()), fold(b.to_text().unwrap_or_default()));
        match prefix {
            Some(n) => x.chars().count() >= n && y.chars().count() >= n && x.chars().take(n).eq(y.chars().take(n)),
            None => x == y,
        }
    };
    let a = arg(args, 0)?;
    let b = arg(args, 1)?;
    match (a, b) {
        (MValue::Cell(x), MValue::Cell(y)) if x.data.len() == y.data.len() => {
            let v = x.data.iter().zip(&y.data).map(|(p, q)| f64::from(u8::from(equal(p, q)))).collect();
            one(Matrix::new(x.rows, x.cols, v).into_logical())
        }
        (MValue::Cell(x), other) | (other, MValue::Cell(x)) => {
            let v = x.data.iter().map(|p| f64::from(u8::from(equal(p, other)))).collect();
            one(Matrix::new(x.rows, x.cols, v).into_logical())
        }
        _ => one(Matrix::boolean(equal(a, b))),
    }
}

pub fn parse_number(s: &str) -> f64 {
    let t = s.trim().replace(',', "");
    match t.to_ascii_lowercase().as_str() {
        "inf" | "+inf" => f64::INFINITY,
        "-inf" => f64::NEG_INFINITY,
        _ if t.chars().all(|c| c.is_ascii_digit() || "+-.eE".contains(c)) => t.parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn num2str(args: &[MValue]) -> Outputs {
    let v = arg(args, 0)?;
    let m = v.num()?;
    if m.class == Class::Char {
        return one(m.clone());
    }
    if let Some(a) = args.get(1) {
        if a.is_char() {
            return one(Matrix::string(&sprintf(&a.to_text()?, std::slice::from_ref(v))?));
        }
    }
    let precision = args.get(1).map(MValue::to_count).transpose()?;
    let one_number = |x: f64| match precision {
        Some(p) => fmt_g(x, p),
        None => format::num2str(x),
    };
    let text = |i: usize| match &m.im {
        Some(im) => format::complex_str(m.re[i], im[i], &one_number),
        None => one_number(m.re[i]),
    };
    if m.len() == 1 {
        return one(Matrix::string(&text(0)));
    }
    if m.len() > 10_000 {
        return Err("num2str: the array is too large".into());
    }
    // columns of whole numbers stand two apart; others share one precision and a width that goes with it
    let whole = m.re.iter().all(|x| !x.is_finite() || x.fract() == 0.0);
    let largest = m.re.iter().filter(|x| x.is_finite()).fold(0.0f64, |a, x| a.max(x.abs()));
    let digits = precision.unwrap_or_else(|| if largest > 0.0 { (largest.log10().floor() as i64 + 5).clamp(5, 16) as usize } else { 5 });
    let spread = m.im.is_none() && (!whole || precision.is_some());
    let cells: Vec<String> = (0..m.len()).map(|i| if spread { fmt_g(m.re[i], digits) } else { text(i) }).collect();
    let mut width = cells.iter().map(String::len).max().unwrap_or(0);
    if spread {
        width = width.max(digits + 5 + usize::from(m.re.iter().any(|x| *x < 0.0)));
    }
    let lines: Vec<String> = (0..m.rows).map(|r| (0..m.cols).map(|c| format!("{:>width$}", cells[c * m.rows + r])).collect::<Vec<_>>().join("  ")).collect();
    // rows of one char matrix must have equal length
    let strip = lines.iter().map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
    let lines: Vec<String> = lines.iter().map(|l| l[strip..].to_string()).collect();
    let cols = lines.first().map_or(0, |l| l.chars().count());
    let codes: Vec<f64> = lines.iter().flat_map(|l| l.chars().map(|c| f64::from(u32::from(c)))).collect();
    let mut out = Matrix::from_row_major(lines.len(), cols, &codes);
    out.class = Class::Char;
    one(out)
}

fn mat2str(args: &[MValue]) -> Outputs {
    let m = matrix(args, 0)?;
    let precision = args.get(1).map(MValue::to_count).transpose()?.unwrap_or(15);
    if m.len() > 10_000 {
        return Err("mat2str: the array is too large".into());
    }
    let number = |r: usize, c: usize| {
        let i = c * m.rows + r;
        if m.class == Class::Logical {
            return if m.re[i] != 0.0 { "true".to_string() } else { "false".to_string() };
        }
        match &m.im {
            Some(im) => format!("{}{}{}i", fmt_g(m.re[i], precision), if im[i] < 0.0 { "-" } else { "+" }, fmt_g(im[i].abs(), precision)),
            None => fmt_g(m.re[i], precision),
        }
    };
    if m.class == Class::Char {
        return one(Matrix::string(&format!("'{}'", m.text())));
    }
    let rows: Vec<String> = (0..m.rows).map(|r| (0..m.cols).map(|c| number(r, c)).collect::<Vec<_>>().join(" ")).collect();
    let body = rows.join(";");
    one(Matrix::string(&if m.is_scalar() { body } else { format!("[{body}]") }))
}

/// Translates the MATLAB spellings the regex crate does not know.
fn compile(pattern: &str, ignore_case: bool) -> Result<Regex, String> {
    if pattern.len() > 2000 {
        return Err("the regular expression is too long".into());
    }
    let p = pattern.replace("\\<", "\\b").replace("\\>", "\\b");
    RegexBuilder::new(&p).case_insensitive(ignore_case).size_limit(1 << 20).build().map_err(|e| format!("bad regular expression: {e}"))
}

fn regexp(args: &[MValue], nargout: usize, ignore_case: bool) -> Outputs {
    let pattern = text_arg(args, 1)?;
    let re = compile(&pattern, ignore_case)?;
    let options: Vec<String> = args[2..].iter().map(|a| a.to_text().map(|s| s.to_ascii_lowercase())).collect::<Result<_, _>>()?;
    let once = options.iter().any(|o| o == "once");
    let mut order: Vec<&str> = options.iter().map(String::as_str).filter(|o| *o != "once").collect();
    if order.is_empty() {
        order = vec!["start", "end", "tokenextents", "match", "tokens", "names", "split"];
    }
    if let MValue::Cell(c) = arg(args, 0)? {
        // one result per string
        let mut columns: Vec<Vec<MValue>> = vec![Vec::new(); nargout.max(1)];
        for item in &c.data {
            let mut one_args = args.to_vec();
            one_args[0] = item.clone();
            for (k, v) in regexp(&one_args, nargout, ignore_case)?.into_iter().take(columns.len()).enumerate() {
                columns[k].push(v);
            }
        }
        return Ok(columns.into_iter().map(|data| MValue::Cell(CellArray { rows: c.rows, cols: c.cols, data })).collect());
    }
    let s = text_arg(args, 0)?;
    // positions are counted in characters
    let position = |byte: usize| s[..byte].chars().count();
    let captures: Vec<regex::Captures> = re.captures_iter(&s).take(if once { 1 } else { 100_000 }).collect();
    let tokens = |c: &regex::Captures| {
        let groups: Vec<String> =
            if c.len() > 1 { (1..c.len()).map(|i| c.get(i).map_or(String::new(), |m| m.as_str().to_string())).collect() } else { vec![c[0].to_string()] };
        cell_of_text(groups)
    };
    let names = |c: &regex::Captures| {
        let mut st = StructValue::default();
        for name in re.capture_names().flatten() {
            st.set(name, MValue::string(c.name(name).map_or("", |m| m.as_str())));
        }
        MValue::Struct(Box::new(st))
    };
    let pick = |mut list: Vec<MValue>, empty: MValue| -> MValue {
        if once {
            if list.is_empty() {
                empty
            } else {
                list.swap_remove(0)
            }
        } else {
            MValue::Cell(CellArray::row(list))
        }
    };
    let numbers = |v: Vec<f64>| -> MValue {
        if once {
            v.first().map_or(MValue::empty(), |&x| MValue::scalar(x))
        } else {
            Matrix::row(v).into()
        }
    };
    let mut out = Vec::new();
    for what in order.into_iter().take(nargout.max(1)) {
        out.push(match what {
            "match" => pick(captures.iter().map(|c| MValue::string(&c[0])).collect(), MValue::string("")),
            "tokens" => pick(captures.iter().map(tokens).collect(), MValue::Cell(CellArray::row(Vec::new()))),
            // one struct for each match
            "names" if captures.is_empty() => MValue::Struct(Box::default()),
            "names" => crate::interp::join(captures.iter().map(names).collect(), false)?,
            "start" => numbers(captures.iter().filter_map(|c| c.get(0)).map(|m| (position(m.start()) + 1) as f64).collect()),
            "end" => numbers(captures.iter().filter_map(|c| c.get(0)).map(|m| position(m.end()) as f64).collect()),
            "split" => {
                let mut parts = Vec::new();
                let mut from = 0;
                for m in captures.iter().filter_map(|c| c.get(0)) {
                    parts.push(s[from..m.start()].to_string());
                    from = m.end();
                }
                parts.push(s[from..].to_string());
                cell_of_text(parts)
            }
            "tokenextents" => MValue::Cell(CellArray::row(
                captures
                    .iter()
                    .map(|c| {
                        let mut v = Vec::new();
                        for i in usize::from(c.len() > 1)..c.len() {
                            if let Some(m) = c.get(i) {
                                v.push((position(m.start()) + 1) as f64);
                                v.push(position(m.end()) as f64);
                            }
                        }
                        let rows = v.len() / 2;
                        MValue::Num(Matrix::from_row_major(rows, 2, &v))
                    })
                    .collect(),
            )),
            other => return Err(format!("regexp: unknown option '{other}'")),
        });
    }
    Ok(out)
}

/// `$1` in MATLAB replacements becomes `${1}`; a lone `$` stays literal.
fn replacement(r: &str) -> String {
    let r = unescape(r);
    let chars: Vec<char> = r.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' {
            let digits: String = chars[i + 1..].iter().take_while(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                out.push_str("$$");
                i += 1;
            } else {
                out.push_str(&format!("${{{digits}}}"));
                i += 1 + digits.len();
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// The text of an error() or warning() call and its identifier.
fn message(args: &[MValue]) -> Result<(String, String), String> {
    match args.first() {
        Some(MValue::Struct(s)) => {
            let get = |k: &str| s.get(k).and_then(|v| v.to_text().ok()).unwrap_or_default();
            Ok((get("message"), get("identifier")))
        }
        Some(a) => {
            let first = a.to_text()?;
            let is_id = args.len() > 1 && first.contains(':') && !first.contains(char::is_whitespace) && !first.contains('%') && !first.ends_with(':');
            if is_id {
                Ok((sprintf(&text_arg(args, 1)?, &args[2..])?, first))
            } else if args.len() == 1 {
                Ok((first, String::new()))
            } else {
                Ok((sprintf(&first, &args[1..])?, String::new()))
            }
        }
        None => Err("not enough input arguments".into()),
    }
}

/// `'IgnoreCase', true` after the pattern.
fn ignore_case(args: &[MValue]) -> Result<bool, String> {
    match (args.get(2), args.get(3)) {
        (None, _) => Ok(false),
        (Some(_), Some(v)) => Ok(v.num()?.truthy()),
        _ => Err("'IgnoreCase' needs true or false".into()),
    }
}

pub fn call(it: &mut Interp, name: &str, args: &[MValue], nargout: usize) -> Handled {
    Some(match name {
        // ---- printing ----
        "disp" => arg(args, 0).map(|v| {
            let text = match v {
                MValue::Num(m) if m.is_scalar() && m.class != Class::Char => format::show("x", v, it.format_long).trim_start_matches("x = ").to_string(),
                other => format::body(other, it.format_long),
            };
            it.print(&text);
            Vec::new()
        }),
        "display" => arg(args, 0).map(|v| {
            let text = format::show("ans", v, it.format_long);
            it.print(&text);
            Vec::new()
        }),
        "sprintf" => text_arg(args, 0).and_then(|f| sprintf(&f, &args[1..])).and_then(|s| one(Matrix::string(&s))),
        "fprintf" => (|| {
            let mut rest = args;
            if let Some(first) = args.first() {
                if !first.is_text() && first.numel() == 1 && args.len() > 1 {
                    let fid = first.to_scalar()?;
                    if fid != 1.0 && fid != 2.0 {
                        return Err("fprintf can only print to the command window; use writematrix to write files".into());
                    }
                    rest = &args[1..];
                }
            }
            let text = match rest.first() {
                Some(f) if f.is_text() => sprintf(&f.to_text()?, &rest[1..])?,
                Some(v) => sprintf("%g", std::slice::from_ref(v))?,
                None => String::new(),
            };
            it.print(&text);
            Ok(Vec::new())
        })(),

        // ---- errors ----
        "error" => message(args).and_then(|(m, id)| {
            it.last_error_id = id;
            Err(if m.is_empty() { "error".to_string() } else { m })
        }),
        "MException" => (|| {
            let mut s = StructValue::default();
            s.set("identifier", MValue::string(&text_arg(args, 0)?));
            s.set("message", MValue::string(&sprintf(&text_arg(args, 1)?, &args[2..])?));
            one(MValue::Struct(Box::new(s)))
        })(),
        "rethrow" | "throw" => message(args).and_then(|(m, id)| {
            it.last_error_id = id;
            Err(m)
        }),
        "warning" => (|| {
            if let Some(a) = args.first() {
                if a.is_text() && matches!(a.to_text()?.as_str(), "off" | "on") {
                    return Ok(Vec::new());
                }
            }
            let (m, _) = message(args)?;
            it.print(&format!("Warning: {m}\n"));
            Ok(Vec::new())
        })(),
        "assert" => (|| {
            let ok = match arg(args, 0)? {
                MValue::Num(m) => m.truthy(),
                other => return Err(format!("assert needs a logical condition, not a {}", other.class_name())),
            };
            if ok {
                return Ok(Vec::new());
            }
            if args.len() < 2 {
                return Err("Assertion failed.".into());
            }
            let (m, id) = message(&args[1..])?;
            it.last_error_id = id;
            Err(m)
        })(),

        // ---- conversion ----
        "num2str" => num2str(args),
        "int2str" => matrix(args, 0).and_then(|m| {
            let rounded = Matrix { class: Class::Double, ..super::like(m, m.re.iter().map(|x| x.round()).collect()) };
            num2str(&[rounded.into()])
        }),
        "mat2str" => mat2str(args),
        "str2double" => arg(args, 0).and_then(|v| match v {
            MValue::Cell(c) => one(Matrix::new(c.rows, c.cols, c.data.iter().map(|x| x.to_text().map_or(f64::NAN, |s| parse_number(&s))).collect())),
            other => one(Matrix::scalar(other.to_text().map_or(f64::NAN, |s| parse_number(&s)))),
        }),
        "str2num" => text_arg(args, 0).map(|s| {
            // the text is an expression: '3+4', '1:3', '[1 2; 3 4]'
            let program = crate::parser::parse(&format!("[{s}]"));
            let value = match program.as_ref().map(|p| p.body.as_slice()) {
                Ok([crate::ast::Stmt::Expr { expr, .. }]) => it.eval(expr).ok().filter(|v| matches!(v, MValue::Num(m) if !m.is_empty() && !m.is_char_like())),
                _ => None,
            };
            match value {
                Some(v) => vec![v, MValue::boolean(true)],
                None => vec![MValue::empty(), MValue::boolean(false)],
            }
        }),
        "string" => (|| {
            let v = arg(args, 0)?;
            if let (MValue::Num(m), Some(pattern)) = (v, args.get(1)) {
                if m.class == Class::Datetime {
                    let data = time::formatted(m, &pattern.to_text()?)?;
                    return one(MValue::Str(StrArray { rows: m.rows, cols: m.cols, data }));
                }
            }
            one(MValue::Str(strings::to_strings(v)?))
        })(),
        "strings" => super::size_args(args).and_then(|(rows, cols)| {
            let n = crate::value::check_size(rows, cols)?;
            one(MValue::Str(StrArray { rows, cols, data: vec![String::new(); n] }))
        }),
        "newline" => one(Matrix::string("\n")),
        "char" => (|| {
            let mut lines = Vec::new();
            if let Some(MValue::Num(m)) = args.first() {
                if time::is_time(m.class) {
                    lines = match args.get(1) {
                        Some(pattern) => time::formatted(m, &pattern.to_text()?)?,
                        None => strings::to_strings(&args[0])?.data,
                    };
                } else if args.len() == 1 {
                    return one(Matrix { class: Class::Char, im: None, ..m.clone() });
                }
            }
            for a in if lines.is_empty() { args } else { &[] } {
                match a {
                    MValue::Str(s) => lines.extend(s.data.iter().cloned()),
                    MValue::Cell(c) => {
                        for x in &c.data {
                            lines.push(x.to_text()?);
                        }
                    }
                    other => lines.push(other.to_text()?),
                }
            }
            let width = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
            crate::value::check_size(lines.len(), width)?;
            let codes: Vec<f64> = lines.iter().flat_map(|l| l.chars().chain(std::iter::repeat(' ')).take(width).map(|c| f64::from(u32::from(c)))).collect();
            let mut m = Matrix::from_row_major(lines.len(), width, &codes);
            m.class = Class::Char;
            one(m)
        })(),
        "cellstr" => arg(args, 0).and_then(|v| match v {
            MValue::Cell(c) => Ok(vec![MValue::Cell(c.clone())]),
            MValue::Str(_) => Ok(vec![strings::to_list(v)]),
            MValue::Num(m) if time::is_time(m.class) => Ok(vec![strings::to_list(&MValue::Str(strings::to_strings(v)?))]),
            MValue::Num(m) => {
                let rows: Vec<MValue> = (0..m.rows)
                    .map(|r| {
                        let line: String = (0..m.cols).map(|c| crate::value::char_of(m.at(r, c))).collect();
                        MValue::string(line.trim_end())
                    })
                    .collect();
                let n = rows.len();
                one(MValue::Cell(CellArray { rows: n, cols: usize::from(n > 0), data: rows }))
            }
            other => Err(format!("cellstr cannot convert a {}", other.class_name())),
        }),
        "dec2bin" | "dec2hex" => (|| {
            let v = scalar(args, 0)?;
            if v < 0.0 || v.fract() != 0.0 || v > 2f64.powi(53) {
                return Err(format!("{name} needs a non-negative whole number"));
            }
            let width = args.get(1).map(MValue::to_count).transpose()?.unwrap_or(0).min(1000);
            let s = if name == "dec2bin" { format!("{:0width$b}", v as u64) } else { format!("{:0width$X}", v as u64) };
            one(Matrix::string(&s))
        })(),
        "bin2dec" | "hex2dec" => text_arg(args, 0).and_then(|s| {
            let radix = if name == "bin2dec" { 2 } else { 16 };
            u64::from_str_radix(s.trim(), radix).map_err(|_| format!("{name}: '{s}' is not a number")).and_then(|v| one(Matrix::scalar(v as f64)))
        }),

        // ---- strings ----
        "upper" | "lower" => {
            arg(args, 0).and_then(|v| map_text(v, &|s| MValue::string(&if name == "upper" { s.to_uppercase() } else { s.to_lowercase() })).map(|v| vec![v]))
        }
        "strtrim" => arg(args, 0).and_then(|v| map_text(v, &|s| MValue::string(s.trim())).map(|v| vec![v])),
        "deblank" => arg(args, 0).and_then(|v| map_text(v, &|s| MValue::string(s.trim_end())).map(|v| vec![v])),
        "blanks" => arg(args, 0).and_then(MValue::to_count).and_then(|n| one(Matrix::string(&" ".repeat(n.min(MAX_TEXT))))),
        "strlength" => arg(args, 0).and_then(|v| match v {
            MValue::Str(s) => one(Matrix::new(s.rows, s.cols, s.data.iter().map(|t| t.chars().count() as f64).collect())),
            MValue::Cell(c) => {
                let lengths = c.data.iter().map(|x| x.to_text().map(|t| t.chars().count() as f64)).collect::<Result<_, _>>()?;
                one(Matrix::new(c.rows, c.cols, lengths))
            }
            other => one(Matrix::scalar(other.numel() as f64)),
        }),
        "strrep" => (|| {
            let old = text_arg(args, 1)?;
            let new = text_arg(args, 2)?;
            map_text(arg(args, 0)?, &|s| MValue::string(&if old.is_empty() { s.to_string() } else { s.replace(&old, &new) })).map(|v| vec![v])
        })(),
        "strcat" if args.iter().any(|a| matches!(a, MValue::Str(_))) => strings::strcat(args).map(|v| vec![v]),
        "strcat" => (|| {
            if args.iter().any(|a| matches!(a, MValue::Cell(_))) {
                let n = args.iter().map(|a| if matches!(a, MValue::Cell(_)) { a.numel() } else { 1 }).max().unwrap_or(1);
                let mut out = vec![String::new(); n];
                for a in args {
                    for (i, slot) in out.iter_mut().enumerate() {
                        let piece = match a {
                            MValue::Cell(c) if c.data.len() == 1 => c.data[0].to_text()?,
                            MValue::Cell(c) => c.data.get(i).ok_or("strcat: cell arrays differ in size")?.to_text()?,
                            other => other.to_text()?,
                        };
                        slot.push_str(&piece);
                    }
                }
                return Ok(vec![cell_of_text(out)]);
            }
            let mut out = String::new();
            for a in args {
                out.push_str(a.to_text()?.trim_end_matches([' ', '\t', '\n']));
                if out.len() > MAX_TEXT {
                    return Err("strcat: the result is too long".into());
                }
            }
            one(Matrix::string(&out))
        })(),
        "strsplit" | "split" => (|| {
            let s = text_arg(args, 0)?;
            let delimiters: Vec<String> = match args.get(1) {
                Some(MValue::Cell(c)) => c.data.iter().map(|x| x.to_text().map(|d| unescape(&d))).collect::<Result<_, _>>()?,
                Some(a) => vec![unescape(&a.to_text()?)],
                None => vec![" ".into(), "\t".into(), "\n".into()],
            };
            let delimiters: Vec<String> = delimiters.into_iter().filter(|d| !d.is_empty()).collect();
            // strsplit takes delimiters side by side for one, split does not
            let collapse = match args.get(3) {
                Some(v) => v.num()?.truthy(),
                None if args.len() == 3 => return Err(format!("{name}: 'CollapseDelimiters' needs true or false")),
                None => name == "strsplit",
            };
            let mut parts = Vec::new();
            let mut current = String::new();
            let mut rest = s.as_str();
            while !rest.is_empty() {
                // the longest delimiter wins
                match delimiters.iter().filter(|d| rest.starts_with(d.as_str())).max_by_key(|d| d.len()) {
                    Some(d) => {
                        parts.push(std::mem::take(&mut current));
                        rest = &rest[d.len()..];
                        while let Some(d) = delimiters.iter().filter(|d| collapse && rest.starts_with(d.as_str())).max_by_key(|d| d.len()) {
                            rest = &rest[d.len()..];
                        }
                    }
                    None => {
                        let c = rest.chars().next().unwrap_or(' ');
                        current.push(c);
                        rest = &rest[c.len_utf8()..];
                    }
                }
            }
            parts.push(current);
            // split gives a column, strsplit a row
            let list = cell_of_text(parts);
            Ok(vec![if name == "split" { crate::interp::transpose(list, false) } else { list }])
        })(),
        "strjoin" | "join" => (|| {
            let MValue::Cell(c) = arg(args, 0)? else { return Err("strjoin needs a cell array of text".into()) };
            let delimiter = match args.get(1) {
                Some(a) => unescape(&a.to_text()?),
                None => " ".into(),
            };
            let parts: Vec<String> = c.data.iter().map(MValue::to_text).collect::<Result<_, _>>()?;
            let total: usize = parts.iter().map(String::len).sum::<usize>() + delimiter.len() * parts.len();
            if total > MAX_TEXT {
                return Err("strjoin: the result is too long".into());
            }
            one(Matrix::string(&parts.join(&delimiter)))
        })(),
        "strcmp" => compare(args, false, None),
        "strcmpi" => compare(args, true, None),
        "strncmp" => scalar(args, 2).and_then(|n| compare(args, false, Some(n as usize))),
        "strncmpi" => scalar(args, 2).and_then(|n| compare(args, true, Some(n as usize))),
        "strfind" => (|| {
            let s: Vec<char> = text_arg(args, 0)?.chars().collect();
            let p: Vec<char> = text_arg(args, 1)?.chars().collect();
            let hits: Vec<f64> = if p.is_empty() || p.len() > s.len() {
                Vec::new()
            } else {
                (0..=s.len() - p.len()).filter(|&i| s[i..i + p.len()] == p[..]).map(|i| (i + 1) as f64).collect()
            };
            one(Matrix::row(hits))
        })(),
        "contains" | "startsWith" | "endsWith" => (|| {
            let patterns: Vec<String> = match arg(args, 1)? {
                MValue::Cell(c) => c.data.iter().map(MValue::to_text).collect::<Result<_, _>>()?,
                other => vec![other.to_text()?],
            };
            let fold = ignore_case(args)?;
            let patterns: Vec<String> = patterns.into_iter().map(|p| if fold { p.to_lowercase() } else { p }).collect();
            test_text(arg(args, 0)?, &|s| {
                let low = if fold { s.to_lowercase() } else { String::new() };
                let s = if fold { low.as_str() } else { s };
                patterns.iter().any(|p| match name {
                    "contains" => s.contains(p.as_str()),
                    "startsWith" => s.starts_with(p.as_str()),
                    _ => s.ends_with(p.as_str()),
                })
            })
        })(),
        "replace" | "erase" => (|| {
            let list = |v: &MValue| -> Result<Vec<String>, String> {
                match v {
                    MValue::Cell(c) => c.data.iter().map(MValue::to_text).collect(),
                    other => Ok(vec![other.to_text()?]),
                }
            };
            let old = list(arg(args, 1)?)?;
            let new = if name == "erase" { vec![String::new()] } else { list(arg(args, 2)?)? };
            if new.len() != 1 && new.len() != old.len() {
                return Err("replace: one new text, or one for each old text, is needed".into());
            }
            // the text is read once from left to right, so a replacement is not replaced again
            let swap = |s: &str| {
                let mut out = String::with_capacity(s.len());
                let mut rest = s;
                while let Some(c) = rest.chars().next() {
                    match old.iter().enumerate().filter(|(_, o)| !o.is_empty() && rest.starts_with(o.as_str())).max_by_key(|(_, o)| o.len()) {
                        Some((i, o)) => {
                            out.push_str(&new[if new.len() == 1 { 0 } else { i }]);
                            rest = &rest[o.len()..];
                        }
                        None => {
                            out.push(c);
                            rest = &rest[c.len_utf8()..];
                        }
                    }
                }
                out
            };
            map_text(arg(args, 0)?, &|s| MValue::string(&swap(s))).map(|v| vec![v])
        })(),
        "strip" => (|| {
            let side = args.get(1).map(MValue::to_text).transpose()?.unwrap_or_else(|| "both".into());
            let (side, mark) = match side.as_str() {
                "left" | "right" | "both" => (side, args.get(2).map(MValue::to_text).transpose()?),
                _ => ("both".to_string(), Some(side)),
            };
            let drop = |c: char| mark.as_ref().map_or(c.is_whitespace(), |m| m.starts_with(c));
            map_text(arg(args, 0)?, &|s| {
                MValue::string(match side.as_str() {
                    "left" => s.trim_start_matches(drop),
                    "right" => s.trim_end_matches(drop),
                    _ => s.trim_matches(drop),
                })
            })
            .map(|v| vec![v])
        })(),
        "extractBefore" | "extractAfter" => (|| {
            let before = name == "extractBefore";
            let mark = arg(args, 1)?;
            let by_text = if mark.is_text() { Some(mark.to_text()?) } else { None };
            let at = if by_text.is_none() { mark.to_count()? } else { 0 };
            let cut = |s: &str| -> Option<String> {
                match &by_text {
                    Some(m) => s.find(m.as_str()).map(|p| if before { s[..p].to_string() } else { s[p + m.len()..].to_string() }),
                    None if before => Some(s.chars().take(at.saturating_sub(1)).collect()),
                    None => Some(s.chars().skip(at).collect()),
                }
            };
            // text without the mark gives an empty text here (MATLAB: a missing string)
            map_text(arg(args, 0)?, &|s| MValue::string(&cut(s).unwrap_or_default())).map(|v| vec![v])
        })(),
        "extractBetween" => (|| {
            let (from, to) = (arg(args, 1)?, arg(args, 2)?);
            if from.is_text() != to.is_text() {
                return Err("extractBetween needs two texts or two positions".into());
            }
            if !from.is_text() {
                let (a, b) = (from.to_count()?.max(1), to.to_count()?);
                return map_text(arg(args, 0)?, &|s| MValue::string(&s.chars().skip(a - 1).take((b + 1).saturating_sub(a)).collect::<String>()))
                    .map(|v| vec![v]);
            }
            let (a, b) = (from.to_text()?, to.to_text()?);
            let cut = |s: &str| {
                let start = s.find(a.as_str())? + a.len();
                let end = s[start..].find(b.as_str())? + start;
                Some(s[start..end].to_string())
            };
            map_text(arg(args, 0)?, &|s| MValue::string(&cut(s).unwrap_or_default())).map(|v| vec![v])
        })(),
        "insertBefore" | "insertAfter" => (|| {
            let (mark, new) = (text_arg(args, 1)?, text_arg(args, 2)?);
            if mark.is_empty() {
                return Err(format!("{name} needs the text to look for"));
            }
            let with = if name == "insertBefore" { format!("{new}{mark}") } else { format!("{mark}{new}") };
            map_text(arg(args, 0)?, &|s| MValue::string(&s.replace(&mark, &with))).map(|v| vec![v])
        })(),
        "reverse" => arg(args, 0).and_then(|v| map_text(v, &|s| MValue::string(&s.chars().rev().collect::<String>())).map(|v| vec![v])),
        "pad" => (|| {
            let v = arg(args, 0)?;
            let longest = match v {
                MValue::Cell(c) => c.data.iter().map(|x| x.to_text().map(|t| t.chars().count())).collect::<Result<Vec<_>, _>>()?.into_iter().max().unwrap_or(0),
                _ => 0,
            };
            let mut width = longest;
            let (mut side, mut fill) = ("right".to_string(), ' ');
            for a in &args[1..] {
                if !a.is_text() {
                    width = a.to_count()?.min(MAX_TEXT);
                    continue;
                }
                let t = a.to_text()?;
                match t.as_str() {
                    "left" | "right" | "both" => side = t,
                    _ => fill = t.chars().next().unwrap_or(' '),
                }
            }
            let pad = |s: &str| {
                let room = width.saturating_sub(s.chars().count());
                let left = match side.as_str() {
                    "left" => room,
                    "both" => room / 2,
                    _ => 0,
                };
                let run = |n: usize| std::iter::repeat_n(fill, n).collect::<String>();
                format!("{}{s}{}", run(left), run(room - left))
            };
            map_text(v, &|s| MValue::string(&pad(s))).map(|v| vec![v])
        })(),
        "splitlines" => text_arg(args, 0).map(|s| {
            let lines = s.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
            vec![crate::interp::transpose(cell_of_text(lines), false)]
        }),
        "count" => (|| {
            let fold = ignore_case(args)?;
            let p = text_arg(args, 1)?;
            let p = if fold { p.to_lowercase() } else { p };
            let n = |s: &str| match (p.is_empty(), fold) {
                (true, _) => 0.0,
                (_, true) => s.to_lowercase().matches(p.as_str()).count() as f64,
                _ => s.matches(p.as_str()).count() as f64,
            };
            match arg(args, 0)? {
                MValue::Cell(c) => {
                    let v = c.data.iter().map(|x| x.to_text().map(|s| n(&s))).collect::<Result<_, _>>()?;
                    one(Matrix::new(c.rows, c.cols, v))
                }
                other => one(Matrix::scalar(n(&other.to_text()?))),
            }
        })(),
        "isspace" | "isdigit" | "isletter" | "isstrprop" => (|| {
            let kind = match name {
                "isspace" => "wspace".to_string(),
                "isdigit" => "digit".to_string(),
                "isletter" => "alpha".to_string(),
                _ => text_arg(args, 1)?,
            };
            let m = matrix(args, 0)?;
            let values =
                m.re.iter()
                    .map(|&code| {
                        let c = crate::value::char_of(code);
                        let hit = m.class == Class::Char
                            && match kind.as_str() {
                                "wspace" => c.is_whitespace(),
                                "digit" => c.is_ascii_digit(),
                                "alpha" => c.is_alphabetic(),
                                "alphanum" => c.is_alphanumeric(),
                                "upper" => c.is_uppercase(),
                                "lower" => c.is_lowercase(),
                                "punct" => c.is_ascii_punctuation(),
                                _ => false,
                            };
                        f64::from(u8::from(hit))
                    })
                    .collect();
            one(super::like(m, values).into_logical())
        })(),

        // ---- regular expressions ----
        "regexp" => regexp(args, nargout, false),
        "regexpi" => regexp(args, nargout, true),
        "regexprep" => (|| {
            let options: Vec<String> = args.iter().skip(3).map(|a| a.to_text().map(|t| t.to_ascii_lowercase())).collect::<Result<_, _>>()?;
            let has = |o: &str| options.iter().any(|x| x == o);
            let list = |v: &MValue| crate::tables::names_of(v);
            let (old, new) = (list(arg(args, 1)?)?, list(arg(args, 2)?)?);
            if new.len() != 1 && new.len() != old.len() {
                return Err("regexprep: one replacement, or one for each expression, is needed".into());
            }
            let old: Vec<Regex> = old.iter().map(|p| compile(p, has("ignorecase"))).collect::<Result<_, _>>()?;
            let new: Vec<String> = new.iter().map(|r| replacement(r)).collect();
            let limit = usize::from(has("once"));
            map_text(arg(args, 0)?, &|s| {
                let mut s = s.to_string();
                for (i, re) in old.iter().enumerate() {
                    s = re.replacen(&s, limit, new[if new.len() == 1 { 0 } else { i }].as_str()).into_owned();
                }
                MValue::string(&s)
            })
            .map(|v| vec![v])
        })(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(fmt: &str, args: &[MValue]) -> String {
        sprintf(fmt, args).unwrap()
    }

    #[test]
    fn sprintf_follows_matlab() {
        assert_eq!(f("%d items\\n", &[MValue::scalar(3.0)]), "3 items\n");
        assert_eq!(f("%d,", &[Matrix::row(vec![1.0, 2.0, 3.0]).into()]), "1,2,3,");
        assert_eq!(f("%s=%.2f;", &[MValue::string("a"), MValue::scalar(1.0), MValue::string("b"), MValue::scalar(2.5)]), "a=1.00;b=2.50;");
        assert_eq!(f("%5.1f|%-4d|%+d", &[MValue::scalar(2.25), MValue::scalar(7.0), MValue::scalar(5.0)]), "  2.2|7   |+5");
        assert_eq!(f("100%%", &[]), "100%");
        assert_eq!(f("%d", &[MValue::scalar(f64::NAN)]), "NaN");
        assert_eq!(f("%.3e", &[MValue::scalar(1234.5)]), "1.234e+03");
        assert_eq!(f("%g and %g", &[Matrix::row(vec![1.0, 2.0, 3.0]).into()]), "1 and 23 and ");
    }
}
