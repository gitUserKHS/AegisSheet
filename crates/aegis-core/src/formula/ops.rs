//! Operator semantics shared by the evaluator and aggregate functions: unit-checked,
//! Decimal-exact arithmetic, date arithmetic, Excel comparisons and array broadcasting.

use crate::date::IsoDate;
use crate::decimal::Decimal128;
use crate::unit::Unit;
use crate::value::{Array, ErrorCode, UnitRef, Value};
use std::cmp::Ordering;
use std::sync::Arc;

fn arc(u: Unit) -> UnitRef {
    if u.is_empty() {
        None
    } else {
        Some(Arc::new(u))
    }
}

fn exact_factor(f: f64) -> Option<Decimal128> {
    let d = Decimal128::from_f64(f)?;
    if d.is_zero() || (d.to_f64() - f).abs() > f.abs() * 1e-12 {
        return None;
    }
    Some(d)
}

// Decimal128 stores nine fractional digits. A mixed operation must not
// silently round the Double operand (e.g. 1e-12 becomes a zero divisor).
fn decimal_operand(v: &Value) -> Option<Decimal128> {
    let d = v.as_decimal()?;
    if matches!(v, Value::Double(x, _) if *x != d.to_f64()) {
        return None;
    }
    Some(d)
}

/// Text that looks like a number takes part in arithmetic like in Excel ("3" + 1 = 4).
pub fn coerce_numeric_text(v: &Value) -> Value {
    if let Value::Text(s) = v {
        let s = &crate::date::half_width(s);
        // a no-break space is a character of the text, not a blank around the number
        if s.contains('\u{a0}') {
            return v.clone();
        }
        let p = crate::value::parse_input(s);
        if p.is_numeric() {
            return p;
        }
        // "1,234", "(500)"
        if let Some(n) = super::functions::text_number(s) {
            return n;
        }
    }
    v.clone()
}

/// An operand of `+ - * /`, unary minus and `%`: numbers in text, and like in Excel also dates and
/// times ("2026-01-31" is that date, "17:30" its share of a day).
fn operand(v: &Value) -> Value {
    let n = coerce_numeric_text(v);
    match &n {
        Value::Text(s) if s.contains(|c: char| c.is_ascii_digit() || matches!(c, '０'..='９')) => super::functions::text_date(s).unwrap_or(n),
        _ => n,
    }
}

/// The same with a date as its serial number.
fn factor(v: &Value) -> Value {
    match operand(v) {
        Value::Date(d) if d.has_time() => Value::num(d.to_excel_serial()),
        Value::Date(d) => Value::int(d.to_excel_serial() as i64),
        n => no_percent(n),
    }
}

fn plain_number(v: &Value) -> bool {
    v.is_numeric() && v.unit().is_none_or(|u| u.is_dimensionless())
}

pub fn add_sub(a: &Value, b: &Value, sub: bool) -> Value {
    let (a, b) = (operand(a), operand(b));
    if let Value::Error(e) = a {
        return Value::Error(e);
    }
    if let Value::Error(e) = b {
        return Value::Error(e);
    }
    // Date arithmetic
    if let (Value::Date(x), Value::Date(y)) = (&a, &b) {
        // the sum of two dates means nothing, but Excel adds their serial numbers
        if !sub {
            return finite_or_int(x.to_excel_serial() + y.to_excel_serial());
        }
        if !x.has_time() && !y.has_time() {
            return Value::int(y.days_until(x));
        }
        let secs = y.days_until(x) * 86_400 + x.secs.max(0) as i64 - y.secs.max(0) as i64;
        return if secs % 86_400 == 0 { Value::int(secs / 86_400) } else { Value::num(secs as f64 / 86_400.0) };
    }
    if matches!(a, Value::Date(_)) || matches!(b, Value::Date(_)) {
        let (dv, nv) = if let Value::Date(d) = a {
            (d, &b)
        } else if let Value::Date(d) = b {
            (d, &a)
        } else {
            unreachable!()
        };
        let truth = matches!(nv, Value::Bool(_));
        if !nv.is_empty() && !truth && !plain_number(nv) {
            return Value::err(if nv.is_text() { ErrorCode::Value } else { ErrorCode::Type });
        }
        let days = if truth { f64::from(u8::from(*nv == Value::Bool(true))) } else { nv.as_f64().unwrap_or(0.0) };
        if sub && !matches!(a, Value::Date(_)) {
            return finite_or_int(days - dv.to_excel_serial());
        }
        if !days.is_finite() || days.abs() > 4.0e6 {
            return Value::err(ErrorCode::Num);
        }
        let out = if !dv.has_time() && days == days.floor() {
            let delta = if sub { -(days as i64) } else { days as i64 };
            if dv.year >= 1900 {
                // by serial number, which counts Excel's 29 February 1900
                let n = dv.serial() + delta;
                match IsoDate::from_serial(n).filter(|_| n >= 0) {
                    Some(d) => d,
                    None => return if n < 0 { Value::int(n) } else { Value::err(ErrorCode::Num) },
                }
            } else {
                IsoDate::from_days(dv.to_days() + delta)
            }
        } else {
            let ds = (days * 86_400.0).round() as i64 * if sub { -1 } else { 1 };
            IsoDate::from_days_secs(dv.to_days(), dv.secs.max(0) as i64 + ds)
        };
        if out.year < 1 || out.year > 9999 {
            return Value::err(ErrorCode::Num);
        }
        return Value::Date(out);
    }
    // a percentage is a plain number: it stays one only among percentages
    let (a, b) = if a.is_empty() || b.is_empty() || (a.is_percent() && b.is_percent()) { (a, b) } else { (no_percent(a), no_percent(b)) };
    let to_num = |v: Value, other_unit: UnitRef| -> Value {
        match v {
            Value::Empty => Value::Int(0, other_unit),
            Value::Bool(b) => Value::int(i64::from(b)),
            v => v,
        }
    };
    if a.is_empty() && b.is_empty() {
        return Value::int(0);
    }
    let lhs = to_num(a.clone(), b.unit_ref());
    let rhs = to_num(b.clone(), a.unit_ref());
    if !lhs.is_numeric() || !rhs.is_numeric() {
        return Value::err(ErrorCode::Value);
    }
    let lu = lhs.unit().cloned().unwrap_or_else(Unit::none);
    let ru = rhs.unit().cloned().unwrap_or_else(Unit::none);
    if !lu.compatible_for_add(&ru) {
        return Value::err(ErrorCode::Unit);
    }
    let conv = ru.factor_to(&lu);
    let needs_conv = (conv - 1.0).abs() > 1e-12;
    let out_unit = lhs.unit_ref();
    let dec_factor = if needs_conv { exact_factor(conv) } else { None };
    if (matches!(lhs, Value::Decimal(..)) || matches!(rhs, Value::Decimal(..))) && (!needs_conv || dec_factor.is_some()) {
        if let (Some(da), Some(mut db)) = (decimal_operand(&lhs), decimal_operand(&rhs)) {
            if let Some(f) = dec_factor {
                match db.checked_mul(&f) {
                    Some(v) => db = v,
                    None => return Value::err(ErrorCode::Num),
                }
            }
            let r = if sub { da.checked_sub(&db) } else { da.checked_add(&db) };
            // beyond what Decimal128 holds: double precision, like Excel
            if let Some(r) = r {
                return Value::Decimal(r, out_unit);
            }
        }
    }
    if let (Value::Int(x, _), Value::Int(y, _)) = (&lhs, &rhs) {
        if !needs_conv {
            let r = if sub { x.checked_sub(*y) } else { x.checked_add(*y) };
            if let Some(r) = r {
                return Value::Int(r, out_unit);
            }
        }
    }
    let va = lhs.as_f64().unwrap_or(0.0);
    let vb = rhs.as_f64().unwrap_or(0.0) * conv;
    finite(if sub { va - vb } else { va + vb }, out_unit)
}

fn finite_or_int(v: f64) -> Value {
    if v == v.trunc() && v.abs() < 9.0e15 {
        return Value::int(v as i64);
    }
    Value::num(v)
}

fn finite(v: f64, u: UnitRef) -> Value {
    if v.is_finite() {
        Value::Double(v, u)
    } else {
        Value::err(ErrorCode::Num)
    }
}

fn no_percent(v: Value) -> Value {
    if v.is_percent() {
        v.with_unit(None)
    } else {
        v
    }
}

pub fn mul_div(a: &Value, b: &Value, div: bool) -> Value {
    let (a, b) = (factor(a), factor(b));
    if let Value::Error(e) = a {
        return Value::Error(e);
    }
    if let Value::Error(e) = b {
        return Value::Error(e);
    }
    let fix = |v: Value| match v {
        Value::Empty => Value::int(0),
        Value::Bool(b) => Value::int(i64::from(b)),
        v => v,
    };
    let (lhs, rhs) = (fix(a), fix(b));
    if !lhs.is_numeric() || !rhs.is_numeric() {
        return Value::err(ErrorCode::Value);
    }
    let lu = lhs.unit().cloned().unwrap_or_else(Unit::none);
    let ru = rhs.unit().cloned().unwrap_or_else(Unit::none);
    let Some((unit, factor)) = (if div { lu.divide(&ru) } else { lu.multiply(&ru) }) else {
        return Value::err(ErrorCode::Unit);
    };
    let unit = arc(unit);
    if div && rhs.as_f64() == Some(0.0) {
        return Value::err(ErrorCode::DivZero);
    }
    let has_factor = (factor - 1.0).abs() > 1e-12;
    if matches!(lhs, Value::Decimal(..)) || matches!(rhs, Value::Decimal(..)) {
        if let (Some(da), Some(db)) = (decimal_operand(&lhs), decimal_operand(&rhs)) {
            let raw = if div {
                // Inexact quotients (100/3) are computed in double precision like Excel
                da.div_exact(&db)
            } else {
                da.mul_exact(&db)
            };
            if let Some(mut r) = raw {
                if has_factor {
                    match exact_factor(factor).and_then(|f| r.mul_exact(&f)) {
                        Some(v) => r = v,
                        None => {
                            return finite(
                                lhs.as_f64().unwrap_or(0.0) * if div { 1.0 / rhs.as_f64().unwrap_or(1.0) } else { rhs.as_f64().unwrap_or(0.0) } * factor,
                                unit,
                            )
                        }
                    }
                }
                return Value::Decimal(r, unit);
            }
        }
    }
    if !div && !has_factor {
        if let (Value::Int(x, _), Value::Int(y, _)) = (&lhs, &rhs) {
            if let Some(r) = x.checked_mul(*y) {
                return Value::Int(r, unit);
            }
        }
    }
    let (va, vb) = (lhs.as_f64().unwrap_or(0.0), rhs.as_f64().unwrap_or(0.0));
    finite(if div { va / vb } else { va * vb } * factor, unit)
}

pub fn pow(a: &Value, b: &Value) -> Value {
    let (a, b) = (factor(a), factor(b));
    if let Value::Error(e) = a {
        return Value::Error(e);
    }
    if let Value::Error(e) = b {
        return Value::Error(e);
    }
    let num = |v: &Value| match v {
        Value::Empty => Some(0.0),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Date(d) => Some(d.to_excel_serial()),
        v => v.as_f64(),
    };
    let (Some(x), Some(y)) = (num(&a), num(&b)) else { return Value::err(ErrorCode::Value) };
    if b.unit().is_some_and(|u| !u.is_dimensionless()) {
        return Value::err(ErrorCode::Unit);
    }
    if x == 0.0 && y == 0.0 {
        return Value::err(ErrorCode::Num);
    }
    // Units: an integer power of a unit (m^2), otherwise only dimensionless bases
    let unit = match a.unit() {
        Some(u) if !u.is_dimensionless() => {
            if y == 0.5 {
                return match u.sqrt() {
                    Some((su, f)) => finite(x.sqrt() * f, arc(su)),
                    None => Value::err(ErrorCode::Unit),
                };
            }
            if y.fract() != 0.0 || y.abs() > 8.0 {
                return Value::err(ErrorCode::Unit);
            }
            match u.powi(y as i32) {
                Some((pu, f)) => return finite(x.powf(y) * f, arc(pu)),
                None => return Value::err(ErrorCode::Unit),
            }
        }
        _ => None,
    };
    if x == 0.0 && y < 0.0 {
        return Value::err(ErrorCode::DivZero);
    }
    // Exact integer powers stay integers
    if let (Value::Int(bx, _), true) = (&a, y.fract() == 0.0 && (0.0..64.0).contains(&y)) {
        if let Some(r) = bx.checked_pow(y as u32) {
            return Value::int(r);
        }
    }
    if let (Value::Decimal(d, _), true) = (&a, y.fract() == 0.0 && (0.0..=32.0).contains(&y)) {
        let mut acc = Some(Decimal128::ONE);
        for _ in 0..y as u32 {
            acc = acc.and_then(|v| v.mul_exact(d));
        }
        if let Some(v) = acc {
            if v.to_f64() != 0.0 || x == 0.0 {
                return Value::dec(v);
            }
        }
    }
    finite(x.powf(y), unit)
}

pub fn neg(a: &Value) -> Value {
    match if matches!(a, Value::Text(_) | Value::Date(_)) { factor(a) } else { a.clone() } {
        Value::Error(e) => Value::Error(e),
        Value::Decimal(d, u) => Value::Decimal(d.neg(), u),
        Value::Int(v, u) => match v.checked_neg() {
            Some(n) => Value::Int(n, u),
            None => Value::Double(-(v as f64), u),
        },
        Value::Double(v, u) => Value::Double(-v, u),
        Value::Empty => Value::int(0),
        Value::Bool(b) => Value::int(-i64::from(b)),
        _ => Value::err(ErrorCode::Value),
    }
}

pub fn percent(a: &Value) -> Value {
    match factor(a) {
        Value::Error(e) => Value::Error(e),
        v @ (Value::Int(..) | Value::Decimal(..)) => {
            let d = v.as_decimal().and_then(|d| d.checked_div(&Decimal128::from_i64(100)));
            d.map_or(Value::err(ErrorCode::Num), Value::dec)
        }
        Value::Double(v, _) => Value::num(v / 100.0),
        Value::Empty => Value::int(0),
        _ => Value::err(ErrorCode::Value),
    }
}

pub fn concat(a: &Value, b: &Value) -> Value {
    if let Value::Error(e) = a {
        return Value::Error(*e);
    }
    if let Value::Error(e) = b {
        return Value::Error(*e);
    }
    Value::Text(a.text_value() + &b.text_value())
}

fn type_rank(v: &Value) -> u8 {
    match v {
        Value::Int(..) | Value::Double(..) | Value::Decimal(..) | Value::Date(_) => 0,
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        Value::Empty => 3,
        _ => 4,
    }
}

/// Punctuation in the order Excel sorts it, before digits and letters.
const MARKS: &str = " !\"#$%&()*,./:;?@[]^_`{|}~₩\\€+<=>·";

/// Place of a character in Excel's order: punctuation, digits, letters, Hangul, Chinese characters.
/// `None` for the hyphen and the apostrophe, which count only when nothing else differs.
fn sort_weight(c: char) -> Option<u32> {
    // full-width forms stand next to the plain ones
    let c = if ('！'..='～').contains(&c) { char::from_u32(c as u32 - 0xFEE0).unwrap_or(c) } else { c };
    Some(match c {
        '-' | '\'' => return None,
        '0'..='9' => 1000 + c as u32,
        'a'..='z' => 2000 + c as u32,
        'A'..='Z' => 2000 + c.to_ascii_lowercase() as u32,
        'à'..='å' | 'À'..='Å' => 2000 + 'a' as u32,
        'ç' | 'Ç' => 2000 + 'c' as u32,
        'è'..='ë' | 'È'..='Ë' => 2000 + 'e' as u32,
        'ì'..='ï' | 'Ì'..='Ï' => 2000 + 'i' as u32,
        'ñ' | 'Ñ' => 2000 + 'n' as u32,
        'ò'..='ö' | 'Ò'..='Ö' => 2000 + 'o' as u32,
        'ù'..='ü' | 'Ù'..='Ü' => 2000 + 'u' as u32,
        '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' => 0x20_0000 + c as u32,
        c => match MARKS.chars().position(|m| m == c) {
            Some(p) => 1 + p as u32,
            None if c.is_ascii() => 100 + c as u32,
            None if c.is_alphabetic() => 0x1_0000 + c.to_lowercase().next().unwrap_or(c) as u32,
            None => 500 + (c as u32 & 0xFF),
        },
    })
}

/// Case-insensitive text comparison in the order of Korean Excel: punctuation, digits, letters, Hangul.
pub fn cmp_text(a: &str, b: &str) -> Ordering {
    if a.len() == b.len() && a.eq_ignore_ascii_case(b) {
        return Ordering::Equal;
    }
    let (low_a, low_b) = (a.to_lowercase(), b.to_lowercase());
    if low_a == low_b {
        return Ordering::Equal;
    }
    let (wa, wb) = (a.chars().filter_map(sort_weight), b.chars().filter_map(sort_weight));
    // the same letters: the shorter, then the plainer text comes first
    wa.cmp(wb).then_with(|| low_a.chars().count().cmp(&low_b.chars().count())).then_with(|| low_a.cmp(&low_b))
}

/// Numeric value used for ordering (dates as Excel serials).
pub fn order_number(v: &Value) -> Option<f64> {
    match v {
        Value::Date(d) => Some(d.to_excel_serial()),
        v => v.as_f64(),
    }
}

/// Excel ordering for comparison operators and sorting; Err for errors and unit mismatches.
pub fn compare(a: &Value, b: &Value) -> Result<Ordering, ErrorCode> {
    if let Value::Error(e) = a {
        return Err(*e);
    }
    if let Value::Error(e) = b {
        return Err(*e);
    }
    let fill = |e: &Value, other: &Value| -> Value {
        if !e.is_empty() {
            return e.clone();
        }
        match other {
            Value::Text(_) => Value::text(""),
            Value::Bool(_) => Value::Bool(false),
            _ => Value::int(0),
        }
    };
    let (a, b) = (fill(a, b), fill(b, a));
    let (ra, rb) = (type_rank(&a), type_rank(&b));
    if ra != rb {
        return Ok(ra.cmp(&rb));
    }
    match (&a, &b) {
        (Value::Text(x), Value::Text(y)) => Ok(cmp_text(x, y)),
        (Value::Bool(x), Value::Bool(y)) => Ok(x.cmp(y)),
        (Value::Decimal(x, _), Value::Decimal(y, _)) if a.unit() == b.unit() => Ok(x.cmp(y)),
        (Value::Int(x, _), Value::Int(y, _)) if a.unit() == b.unit() => Ok(x.cmp(y)),
        _ => {
            let mut y = order_number(&b).unwrap_or(0.0);
            if let (Some(ua), Some(ub)) = (a.unit(), b.unit()) {
                if !ua.compatible_for_add(ub) {
                    return Err(ErrorCode::Unit);
                }
                y *= ub.factor_to(ua);
            }
            let x = order_number(&a).unwrap_or(0.0);
            Ok(x.partial_cmp(&y).unwrap_or(Ordering::Equal))
        }
    }
}

pub fn compare_op(a: &Value, b: &Value, op: crate::formula::parser::BinOp) -> Value {
    use crate::formula::parser::BinOp::*;
    match compare(a, b) {
        Err(e) => Value::Error(e),
        Ok(o) => Value::Bool(match op {
            Eq => o == Ordering::Equal,
            Ne => o != Ordering::Equal,
            Lt => o == Ordering::Less,
            Le => o != Ordering::Greater,
            Gt => o == Ordering::Greater,
            Ge => o != Ordering::Less,
            _ => false,
        }),
    }
}

/// Applies `f` element-wise with Excel broadcasting when either side is an array.
pub fn lift2(a: &Value, b: &Value, f: &dyn Fn(&Value, &Value) -> Value) -> Value {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            let rows = x.rows.max(y.rows);
            let cols = x.cols.max(y.cols);
            let pick = |arr: &Array, r: usize, c: usize| -> Option<Value> {
                let rr = if arr.rows == 1 { 0 } else { r };
                let cc = if arr.cols == 1 { 0 } else { c };
                if rr < arr.rows && cc < arr.cols {
                    Some(arr.at(rr, cc).clone())
                } else {
                    None
                }
            };
            let mut data = Vec::with_capacity(rows * cols);
            for r in 0..rows {
                for c in 0..cols {
                    data.push(match (pick(x, r, c), pick(y, r, c)) {
                        (Some(p), Some(q)) => f(&p, &q),
                        _ => Value::err(ErrorCode::NA),
                    });
                }
            }
            Value::array(Array::new(rows, cols, data))
        }
        (Value::Array(x), s) => Value::array(Array::new(x.rows, x.cols, x.data.iter().map(|v| f(v, s)).collect())),
        (s, Value::Array(y)) => Value::array(Array::new(y.rows, y.cols, y.data.iter().map(|v| f(s, v)).collect())),
        _ => f(a, b),
    }
}

pub fn lift1(a: &Value, f: &dyn Fn(&Value) -> Value) -> Value {
    match a {
        Value::Array(x) => Value::array(Array::new(x.rows, x.cols, x.data.iter().map(f).collect())),
        _ => f(a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::parse_input;

    fn d(s: &str) -> Value {
        Value::dec(Decimal128::parse(s).unwrap())
    }

    #[test]
    fn exact_and_unit_arithmetic() {
        assert_eq!(add_sub(&d("0.1"), &d("0.2"), false), d("0.3"));
        assert_eq!(add_sub(&Value::int(2), &Value::text("3"), false), Value::int(5));
        assert_eq!(mul_div(&d("100"), &d("3"), true).as_f64().unwrap(), 100.0 / 3.0);
        assert_eq!(mul_div(&d("19.99"), &d("2"), true), d("9.995"));
        assert_eq!(mul_div(&Value::int(1), &Value::int(0), true), Value::err(ErrorCode::DivZero));
        let km = parse_input("3 km");
        let m = parse_input("500 m");
        let s = add_sub(&km, &m, false);
        assert_eq!(s.as_f64(), Some(3.5));
        assert_eq!(s.unit().unwrap().symbol, "km");
        assert_eq!(add_sub(&km, &parse_input("2 s"), false), Value::err(ErrorCode::Unit));
        let v = mul_div(&parse_input("10 m"), &parse_input("2 s"), true);
        assert_eq!(v.as_f64(), Some(5.0));
        assert_eq!(v.unit().unwrap().symbol, "m/s");
        let area = pow(&parse_input("3 m"), &Value::int(2));
        assert_eq!(area.unit().unwrap().symbol, "m^2");
        assert_eq!(pow(&Value::int(2), &Value::int(10)), Value::int(1024));
        assert_eq!(compare(&parse_input("1 km"), &parse_input("999 m")), Ok(Ordering::Greater));
    }

    #[test]
    fn mixed_precision_preserves_small_floating_operands() {
        let tiny = Value::num(1e-12);
        assert_eq!(add_sub(&d("0.0"), &tiny, false).as_f64(), Some(1e-12));
        assert_eq!(mul_div(&tiny, &d("1.0"), false).as_f64(), Some(1e-12));
        assert_eq!(mul_div(&d("1.0"), &tiny, true).as_f64(), Some(1e12));
        assert_eq!(mul_div(&d("1.0"), &Value::num(0.0), true), Value::err(ErrorCode::DivZero));
        // nine fraction digits hold neither of these, a double does
        assert_eq!(mul_div(&d("0.000001"), &d("0.000001"), false).as_f64(), Some(1e-12));
        assert_eq!(mul_div(&d("0.674"), &d("0.24"), true).as_f64(), Some(0.674 / 0.24));
        assert_eq!(mul_div(&d("10000000000000000000000000000"), &d("0.000000001"), true).as_f64(), Some(1e28 / 1e-9));
    }

    #[test]
    fn dates_and_comparisons() {
        let a = Value::Date(IsoDate::ymd(2026, 3, 15));
        let b = Value::Date(IsoDate::ymd(2026, 3, 1));
        assert_eq!(add_sub(&a, &b, true), Value::int(14));
        assert_eq!(add_sub(&a, &Value::int(20), false), Value::Date(IsoDate::ymd(2026, 4, 4)));
        assert_eq!(compare(&Value::text("abc"), &Value::text("ABC")), Ok(Ordering::Equal));
        assert_eq!(compare(&Value::int(5), &Value::text("a")), Ok(Ordering::Less));
        assert_eq!(compare(&Value::Empty, &Value::int(0)), Ok(Ordering::Equal));
        let arr = Value::array(Array::new(2, 1, vec![Value::int(1), Value::int(2)]));
        let r = lift2(&arr, &Value::int(10), &|x, y| mul_div(x, y, false));
        assert_eq!(r, Value::array(Array::new(2, 1, vec![Value::int(10), Value::int(20)])));
    }
}
