//! Cell values: typed scalars carrying optional physical/currency units, errors, and the
//! dynamic-array intermediate. Strict input parsing keeps "00123" and "1-2" as text.

use crate::date::IsoDate;
use crate::decimal::Decimal128;
use crate::unit::Unit;
use std::fmt;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ErrorCode {
    Ref,
    DivZero,
    Unit,
    Cycle,
    Type,
    Value,
    Name,
    NA,
    Num,
    Spill,
    Security,
    Calc,
    /// a WASM UDF trapped (bad memory access, division by zero ...)
    WasmTrap,
    /// a WASM UDF hit a sandbox limit (fuel, memory, stack, call depth)
    WasmLimit,
    /// two references that share no cell (`A1:A3 C1:C3`)
    Null,
}

impl ErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorCode::Ref => "#REF!",
            ErrorCode::DivZero => "#DIV/0!",
            ErrorCode::Unit => "#UNIT!",
            ErrorCode::Cycle => "#CYCLE!",
            ErrorCode::Type => "#TYPE!",
            ErrorCode::Value => "#VALUE!",
            ErrorCode::Name => "#NAME?",
            ErrorCode::NA => "#N/A",
            ErrorCode::Num => "#NUM!",
            ErrorCode::Spill => "#SPILL!",
            ErrorCode::Security => "#SEC!",
            ErrorCode::Calc => "#CALC!",
            ErrorCode::WasmTrap => "#WASM!",
            ErrorCode::WasmLimit => "#WASM_LIMIT!",
            ErrorCode::Null => "#NULL!",
        }
    }

    pub fn parse(s: &str) -> Option<ErrorCode> {
        Some(match s.trim().to_ascii_uppercase().as_str() {
            "#REF!" => ErrorCode::Ref,
            "#DIV/0!" => ErrorCode::DivZero,
            "#UNIT!" => ErrorCode::Unit,
            "#CYCLE!" => ErrorCode::Cycle,
            "#TYPE!" => ErrorCode::Type,
            "#VALUE!" => ErrorCode::Value,
            "#NAME?" | "#NAME!" => ErrorCode::Name,
            "#N/A" => ErrorCode::NA,
            "#NUM!" => ErrorCode::Num,
            "#SPILL!" => ErrorCode::Spill,
            "#SEC!" => ErrorCode::Security,
            "#CALC!" => ErrorCode::Calc,
            "#WASM!" => ErrorCode::WasmTrap,
            "#WASM_LIMIT!" => ErrorCode::WasmLimit,
            "#NULL!" => ErrorCode::Null,
            _ => return None,
        })
    }

    /// Excel ERROR.TYPE number (extended codes from 20).
    pub fn type_number(&self) -> i64 {
        match self {
            ErrorCode::Null => 1,
            ErrorCode::DivZero => 2,
            ErrorCode::Value => 3,
            ErrorCode::Ref => 4,
            ErrorCode::Name => 5,
            ErrorCode::Num => 6,
            ErrorCode::NA => 7,
            ErrorCode::Spill => 9,
            ErrorCode::Calc => 14,
            ErrorCode::Unit => 20,
            ErrorCode::Cycle => 21,
            ErrorCode::Type => 22,
            ErrorCode::Security => 23,
            ErrorCode::WasmTrap => 24,
            ErrorCode::WasmLimit => 25,
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub type UnitRef = Option<Arc<Unit>>;

/// Row-major 2-D array produced by dynamic-array formulas.
#[derive(Clone, Debug, PartialEq)]
pub struct Array {
    pub rows: usize,
    pub cols: usize,
    pub data: Vec<Value>,
}

impl Array {
    pub fn new(rows: usize, cols: usize, data: Vec<Value>) -> Array {
        debug_assert_eq!(rows * cols, data.len());
        Array { rows, cols, data }
    }

    pub fn from_rows(rows: Vec<Vec<Value>>) -> Array {
        let r = rows.len();
        let c = rows.iter().map(|x| x.len()).max().unwrap_or(0);
        let mut data = Vec::with_capacity(r * c);
        for mut row in rows {
            row.resize(c, Value::Empty);
            data.extend(row);
        }
        Array { rows: r, cols: c, data }
    }

    pub fn column(values: Vec<Value>) -> Array {
        Array { rows: values.len(), cols: 1, data: values }
    }

    #[inline]
    pub fn at(&self, r: usize, c: usize) -> &Value {
        &self.data[r * self.cols + c]
    }

    pub fn row(&self, r: usize) -> &[Value] {
        &self.data[r * self.cols..(r + 1) * self.cols]
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Value {
    #[default]
    Empty,
    Int(i64, UnitRef),
    Double(f64, UnitRef),
    Decimal(Decimal128, UnitRef),
    Text(String),
    Date(IsoDate),
    Bool(bool),
    Error(ErrorCode),
    Array(Arc<Array>),
}

impl Value {
    pub fn int(v: i64) -> Value {
        Value::Int(v, None)
    }
    pub fn num(v: f64) -> Value {
        if v.is_finite() {
            Value::Double(v, None)
        } else {
            Value::Error(ErrorCode::Num)
        }
    }
    pub fn dec(v: Decimal128) -> Value {
        Value::Decimal(v, None)
    }
    pub fn text(s: impl Into<String>) -> Value {
        Value::Text(s.into())
    }
    pub fn err(e: ErrorCode) -> Value {
        Value::Error(e)
    }
    pub fn array(a: Array) -> Value {
        Value::Array(Arc::new(a))
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Value::Empty)
    }
    pub fn is_error(&self) -> bool {
        matches!(self, Value::Error(_))
    }
    pub fn is_numeric(&self) -> bool {
        matches!(self, Value::Int(..) | Value::Double(..) | Value::Decimal(..))
    }
    pub fn is_text(&self) -> bool {
        matches!(self, Value::Text(_))
    }
    pub fn is_array(&self) -> bool {
        matches!(self, Value::Array(_))
    }
    pub fn error(&self) -> Option<ErrorCode> {
        match self {
            Value::Error(e) => Some(*e),
            _ => None,
        }
    }

    pub fn unit(&self) -> Option<&Unit> {
        match self {
            Value::Int(_, u) | Value::Double(_, u) | Value::Decimal(_, u) => u.as_deref(),
            _ => None,
        }
    }

    pub fn unit_ref(&self) -> UnitRef {
        match self {
            Value::Int(_, u) | Value::Double(_, u) | Value::Decimal(_, u) => u.clone(),
            _ => None,
        }
    }

    /// Same number with another unit.
    pub fn with_unit(self, unit: UnitRef) -> Value {
        let unit = unit.filter(|u| !u.is_empty());
        match self {
            Value::Int(v, _) => Value::Int(v, unit),
            Value::Double(v, _) => Value::Double(v, unit),
            Value::Decimal(v, _) => Value::Decimal(v, unit),
            other => other,
        }
    }

    /// Numeric value of a number (units ignored).
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(v, _) => Some(*v as f64),
            Value::Double(v, _) => Some(*v),
            Value::Decimal(v, _) => Some(v.to_f64()),
            _ => None,
        }
    }

    pub fn as_decimal(&self) -> Option<Decimal128> {
        match self {
            Value::Int(v, _) => Some(Decimal128::from_i64(*v)),
            Value::Decimal(v, _) => Some(*v),
            Value::Double(v, _) => Decimal128::from_f64(*v),
            _ => None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Empty => "Empty",
            Value::Int(..) => "Int64",
            Value::Double(..) => "Double",
            Value::Decimal(..) => "Decimal128",
            Value::Text(_) => "String",
            Value::Date(_) => "IsoDate",
            Value::Bool(_) => "Bool",
            Value::Error(_) => "Error",
            Value::Array(_) => "Array",
        }
    }

    /// Value without unit as shown in a cell (doubles with 10 significant digits).
    pub fn raw_string(&self) -> String {
        match self {
            Value::Empty => String::new(),
            Value::Int(v, _) => v.to_string(),
            Value::Double(v, _) => format_general(*v, 10),
            Value::Decimal(v, _) => v.to_string(),
            Value::Text(s) => s.clone(),
            Value::Date(d) => d.to_string(),
            Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            Value::Error(e) => e.as_str().to_string(),
            Value::Array(a) => a.data.first().map(|v| v.raw_string()).unwrap_or_default(),
        }
    }

    /// True for a number shown as a percentage (its value is the fraction: 5% is 0.05).
    pub fn is_percent(&self) -> bool {
        self.unit().is_some_and(Unit::is_percent)
    }

    /// Display text including the unit ("12.5 km/h").
    pub fn display(&self) -> String {
        if self.is_percent() {
            return match self {
                Value::Double(v, _) => format!("{}%", format_general(*v * 100.0, 10)),
                other => format!("{}%", shift_point(&other.raw_string(), 2)),
            };
        }
        let base = self.raw_string();
        match self.unit() {
            Some(u) if !base.is_empty() && self.is_numeric() => {
                let s = u.to_string();
                if s.is_empty() {
                    base
                } else {
                    format!("{base} {s}")
                }
            }
            _ => base,
        }
    }

    /// Excel text coercion for `&`, CONCAT, TEXT (15 significant digits, no unit).
    pub fn text_value(&self) -> String {
        match self {
            Value::Double(v, _) => general_text(*v),
            other => other.raw_string(),
        }
    }

    /// Lossless text used for persistence (doubles round-trip exactly, unit included).
    pub fn storage_string(&self) -> String {
        if self.is_percent() {
            // `{}` writes the digits of a double that read back as the same number, no exponent
            return match self {
                Value::Double(v, _) => format!("{}%", shift_point(&format!("{v}"), 2)),
                other => format!("{}%", shift_point(&other.raw_string(), 2)),
            };
        }
        let base = match self {
            Value::Double(v, _) => format_roundtrip(*v),
            other => other.raw_string(),
        };
        match self.unit() {
            Some(u) if self.is_numeric() && !u.to_string().is_empty() => format!("{base} {u}"),
            _ => base,
        }
    }

    /// Excel truthiness for IF/AND/OR.
    pub fn truthy(&self) -> Result<bool, ErrorCode> {
        match self {
            Value::Bool(b) => Ok(*b),
            Value::Empty => Ok(false),
            Value::Int(v, _) => Ok(*v != 0),
            Value::Double(v, _) => Ok(*v != 0.0),
            Value::Decimal(v, _) => Ok(!v.is_zero()),
            Value::Text(s) => match s.trim().to_ascii_uppercase().as_str() {
                "TRUE" => Ok(true),
                "FALSE" => Ok(false),
                _ => Err(ErrorCode::Value),
            },
            Value::Error(e) => Err(*e),
            Value::Date(_) => Ok(true),
            Value::Array(a) => a.data.first().map_or(Ok(false), |v| v.truthy()),
        }
    }

    /// Top-left element of an array, the value itself otherwise.
    pub fn scalar(self) -> Value {
        match self {
            Value::Array(a) => a.data.first().cloned().unwrap_or(Value::Empty),
            v => v,
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())
    }
}

/// `%.{sig}g`-style formatting: integers below 1e15 print whole, otherwise fixed or scientific
/// notation with at most `sig` significant digits and trailing zeros removed.
pub fn format_general(v: f64, sig: usize) -> String {
    if !v.is_finite() {
        return if v.is_nan() {
            "NaN".into()
        } else if v > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if v == v.floor() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let sci = format!("{:.*e}", sig.saturating_sub(1), v);
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if exp < -5 || exp >= sig as i32 {
        let m = trim_zeros(mant);
        return format!("{m}E{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    let decimals = (sig as i32 - 1 - exp).max(0) as usize;
    trim_zeros(&format!("{v:.decimals$}")).to_string()
}

/// A double as Excel turns it into text: 15 significant digits, with an exponent only when the
/// number needs more than 20 digits before or 18 after the decimal point.
pub fn general_text(v: f64) -> String {
    if !v.is_finite() || v == 0.0 {
        return format_general(v + 0.0, 15);
    }
    let sci = format!("{v:.14e}");
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let (m, exp) = (trim_zeros(mant), exp.parse::<i32>().unwrap_or(0));
    let digits: String = m.chars().filter(char::is_ascii_digit).collect();
    let places = digits.len() as i32 - 1 - exp;
    let sign = if v < 0.0 { "-" } else { "" };
    if exp > 19 || places > 18 {
        return format!("{m}E{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    if exp < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize));
    }
    let whole = exp as usize + 1;
    if places <= 0 {
        return format!("{sign}{digits}{}", "0".repeat(whole - digits.len()));
    }
    format!("{sign}{}.{}", &digits[..whole], &digits[whole..])
}

/// A number in the General format of a cell and of `TEXT`: at most eleven characters besides the sign.
pub fn general_short(v: f64) -> String {
    let full = general_text(v);
    let a = v.abs();
    if !v.is_finite() || full.trim_start_matches('-').len() <= 11 {
        return full;
    }
    if (1e-4..99_999_999_999.5).contains(&a) {
        let whole = if a < 1.0 { 1 } else { format!("{:.0}", a.trunc()).len() };
        // 15 digits first, so that 2.675 does not become 2.67499
        let exact: f64 = format!("{v:.14e}").parse().unwrap_or(v);
        return trim_zeros(&format!("{exact:.*}", 10usize.saturating_sub(whole))).to_string();
    }
    let sci = format!("{v:.5e}");
    let (m, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    format!("{}E{}{:02}", trim_zeros(m), if exp < 0 { '-' } else { '+' }, exp.abs())
}

fn trim_zeros(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

/// Shortest text that parses back to the same double, in fixed notation (no exponent).
pub fn format_roundtrip(v: f64) -> String {
    if !v.is_finite() {
        return format_general(v, 17);
    }
    if v == 0.0 {
        return "0".into();
    }
    format!("{v}")
}

// ---------------------------------------------------------------------------------------------
// Coordinates
// ---------------------------------------------------------------------------------------------

/// 0-based cell coordinate with 64-bit rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct CellCoord {
    pub row: u64,
    pub col: u32,
}

impl CellCoord {
    pub fn new(row: u64, col: u32) -> CellCoord {
        CellCoord { row, col }
    }

    pub fn to_a1(&self) -> String {
        format!("{}{}", col_name(self.col), self.row + 1)
    }

    pub fn from_a1(s: &str) -> Option<CellCoord> {
        let s = s.trim().replace('$', "");
        let b = s.as_bytes();
        let letters = b.iter().take_while(|c| c.is_ascii_alphabetic()).count();
        if letters == 0 || letters > 4 || letters == b.len() {
            return None;
        }
        let col = col_index(&s[..letters])?;
        let digits = &s[letters..];
        if !digits.bytes().all(|c| c.is_ascii_digit()) || digits.starts_with('0') {
            return None;
        }
        let row: u64 = digits.parse().ok()?;
        if row == 0 {
            return None;
        }
        Some(CellCoord { row: row - 1, col })
    }
}

impl fmt::Display for CellCoord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_a1())
    }
}

pub fn col_name(mut c: u32) -> String {
    let mut out = Vec::new();
    loop {
        out.push(b'A' + (c % 26) as u8);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

pub fn col_index(letters: &str) -> Option<u32> {
    let mut v: u64 = 0;
    for ch in letters.bytes() {
        if !ch.is_ascii_alphabetic() {
            return None;
        }
        v = v * 26 + (ch.to_ascii_uppercase() - b'A' + 1) as u64;
        if v > 16_384 * 64 {
            return None;
        }
    }
    if v == 0 {
        None
    } else {
        Some((v - 1) as u32)
    }
}

// ---------------------------------------------------------------------------------------------
// Strict input parsing
// ---------------------------------------------------------------------------------------------

/// Column type for strict parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StrongType {
    #[default]
    Any,
    Int64,
    Double,
    Decimal128,
    String,
    IsoDate,
    Bool,
}

impl StrongType {
    /// Name used in .aegis files.
    pub fn as_str(self) -> &'static str {
        match self {
            StrongType::Any => "Any",
            StrongType::Int64 => "Int64",
            StrongType::Double => "Double",
            StrongType::Decimal128 => "Decimal128",
            StrongType::String => "String",
            StrongType::IsoDate => "ISO-Date",
            StrongType::Bool => "Bool",
        }
    }

    pub fn parse(s: &str) -> Option<StrongType> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "any" | "" => StrongType::Any,
            "int64" | "int" | "integer" => StrongType::Int64,
            "double" | "float" | "number" => StrongType::Double,
            "decimal128" | "decimal" => StrongType::Decimal128,
            "string" | "text" => StrongType::String,
            "isodate" | "iso-date" | "date" => StrongType::IsoDate,
            "bool" | "boolean" => StrongType::Bool,
            _ => return None,
        })
    }
}

/// Moves the point of plain digits (`-1.5`) to the right, or to the left when `places` < 0.
fn shift_point(num: &str, places: i32) -> String {
    let (sign, digits) = num.strip_prefix('-').map_or(("", num.trim_start_matches('+')), |d| ("-", d));
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let all = format!("{int}{frac}");
    let at = int.len() as i64 + i64::from(places);
    let (int, frac) = if at <= 0 {
        (String::new(), format!("{}{all}", "0".repeat(at.unsigned_abs() as usize)))
    } else if at as usize >= all.len() {
        (format!("{all}{}", "0".repeat(at as usize - all.len())), String::new())
    } else {
        (all[..at as usize].to_string(), all[at as usize..].to_string())
    };
    let (int, frac) = (int.trim_start_matches('0'), frac.trim_end_matches('0'));
    let int = if int.is_empty() { "0" } else { int };
    match (int, frac) {
        ("0", "") => "0".into(),
        (_, "") => format!("{sign}{int}"),
        _ => format!("{sign}{int}.{frac}"),
    }
}

/// The value of `num`% (exact when nine decimal places are enough), marked as a percentage.
pub fn percent_value(num: &str) -> Option<Value> {
    let unit = Some(Arc::new(Unit::parse("%")?));
    let shifted = shift_point(num, -2);
    if !excess_fraction(&shifted) {
        if let Some(d) = Decimal128::parse(&shifted) {
            return Some(Value::Decimal(d, unit));
        }
    }
    shifted.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| Value::Double(v, unit))
}

fn split_number_unit(s: &str) -> Option<(&str, Option<Unit>)> {
    let s = s.trim();
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let mut digits = 0;
    let mut dot = false;
    while i < b.len() {
        match b[i] {
            b'0'..=b'9' => {
                digits += 1;
                i += 1;
            }
            b'.' if !dot => {
                dot = true;
                i += 1;
            }
            _ => break,
        }
    }
    if digits == 0 {
        return None;
    }
    let rest = s[i..].trim();
    if rest.is_empty() {
        return Some((&s[..i], None));
    }
    // "13/1" is a day or a fraction, not 13 of some unit
    if rest.strip_prefix('/').is_some_and(|d| d.trim().bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    // `2026/1/1` is no number of a unit `/1/1`
    if rest.chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || matches!(c, '/' | '*' | '·')) {
        return None;
    }
    let u = Unit::parse(rest)?;
    if u.is_empty() {
        return None;
    }
    Some((&s[..i], Some(u)))
}

fn leading_zero_code(num: &str) -> bool {
    let n = num.trim_start_matches(['+', '-']).as_bytes();
    n.len() >= 2 && n[0] == b'0' && n[1].is_ascii_digit()
}

/// Parses typed-in text the way the C++ engine did: dates, booleans, numbers with optional
/// units; everything else (including "00123" and "1-2") stays text. A leading `'` forces text.
pub fn parse_input(raw: &str) -> Value {
    parse_typed(raw, StrongType::Any, None).unwrap_or_else(|_| Value::text(raw))
}

/// A number written with digits, an optional point and an optional exponent (`-7.2e-05`), without
/// a unit; codes with leading zeros are not numbers.
pub fn plain_number(raw: &str) -> Option<f64> {
    let t = raw.trim();
    let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
    let numeric = digits.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && digits.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
    if !numeric || leading_zero_code(t) {
        return None;
    }
    t.parse().ok().filter(|v: &f64| v.is_finite())
}

/// Reads a field of a text file for a script: like typed text, but `1e-05` is a number.
pub fn parse_field(raw: &str) -> Value {
    match parse_input(raw) {
        Value::Text(t) if !raw.starts_with('\'') => plain_number(raw).map_or(Value::Text(t), Value::num),
        other => other,
    }
}

/// Strict parse for a typed column; Err carries the message shown to the user.
pub fn parse_typed(raw: &str, ty: StrongType, col_unit: Option<&Unit>) -> Result<Value, String> {
    if matches!(ty, StrongType::Any | StrongType::String) {
        if let Some(rest) = raw.strip_prefix('\'') {
            return Ok(Value::text(rest));
        }
    }
    let t = raw.trim();
    if t.is_empty() {
        return Ok(Value::Empty);
    }
    let unit_arc = |u: Option<Unit>| -> UnitRef { u.or_else(|| col_unit.cloned()).filter(|u| !u.is_empty()).map(Arc::new) };
    match ty {
        StrongType::String => Ok(Value::text(raw)),
        StrongType::IsoDate => IsoDate::parse(t).map(Value::Date).ok_or_else(|| format!("Expected strict ISO-Date YYYY-MM-DD (got '{t}')")),
        StrongType::Bool => match t.to_ascii_uppercase().as_str() {
            "TRUE" => Ok(Value::Bool(true)),
            "FALSE" => Ok(Value::Bool(false)),
            _ => Err(format!("Expected Bool TRUE/FALSE (got '{t}')")),
        },
        StrongType::Double if t.contains(['e', 'E']) && plain_number(t).is_some() => Ok(Value::Double(plain_number(t).unwrap_or(0.0), unit_arc(None))),
        StrongType::Int64 | StrongType::Double | StrongType::Decimal128 => {
            let (num, unit) = split_number_unit(t).ok_or_else(|| format!("Invalid numeric literal: '{t}'"))?;
            if let (Some(cu), Some(iu)) = (col_unit, unit.as_ref()) {
                if !cu.is_empty() && !cu.compatible_for_add(iu) {
                    return Err(format!("Unit mismatch: expected '{cu}', got '{iu}'"));
                }
            }
            if unit.as_ref().or(col_unit).is_some_and(Unit::is_percent) {
                let v = percent_value(num).ok_or_else(|| format!("Invalid numeric literal: '{t}'"))?;
                return Ok(match (ty, &v) {
                    (StrongType::Double, _) => Value::Double(v.as_f64().unwrap_or(0.0), v.unit_ref()),
                    _ => v,
                });
            }
            let factor = match (col_unit, unit.as_ref()) {
                (Some(cu), Some(iu)) if !cu.is_empty() && iu != cu => Some(iu.factor_to(cu)),
                _ => None,
            };
            let out_unit = if factor.is_some() { col_unit.cloned() } else { unit };
            match ty {
                StrongType::Int64 => {
                    let v: i64 = num.trim_start_matches('+').parse().map_err(|_| format!("Expected Int64 integer (got '{num}')"))?;
                    match factor {
                        Some(f) => {
                            let c = v as f64 * f;
                            if c.fract() != 0.0 {
                                return Err("Unit conversion produces non-integer value for Int64 column".into());
                            }
                            Ok(Value::Int(c as i64, unit_arc(out_unit)))
                        }
                        None => Ok(Value::Int(v, unit_arc(out_unit))),
                    }
                }
                StrongType::Double => {
                    let v: f64 = num.parse().map_err(|_| format!("Expected Double (got '{num}')"))?;
                    Ok(Value::Double(v * factor.unwrap_or(1.0), unit_arc(out_unit)))
                }
                _ => {
                    let d = Decimal128::parse(num).ok_or_else(|| format!("Invalid Decimal128 literal (got '{num}')"))?;
                    let d = match factor {
                        Some(f) => {
                            let fd = Decimal128::from_f64(f).filter(|x| !x.is_zero() && (x.to_f64() - f).abs() <= f.abs() * 1e-12);
                            fd.and_then(|fd| d.checked_mul(&fd)).ok_or("The value cannot be stored exactly (Decimal128 keeps 9 decimal places)")?
                        }
                        None => d,
                    };
                    Ok(Value::Decimal(d, unit_arc(out_unit)))
                }
            }
        }
        StrongType::Any => {
            if let Some(e) = ErrorCode::parse(t) {
                return Ok(Value::Error(e));
            }
            if let Some(d) = IsoDate::parse(t) {
                return Ok(Value::Date(d));
            }
            match t.to_ascii_uppercase().as_str() {
                "TRUE" => return Ok(Value::Bool(true)),
                "FALSE" => return Ok(Value::Bool(false)),
                _ => {}
            }
            if let Some((num, unit)) = split_number_unit(t) {
                if unit.as_ref().is_some_and(Unit::is_percent) {
                    if let Some(v) = percent_value(num).filter(|_| !leading_zero_code(num)) {
                        return Ok(v);
                    }
                } else if !leading_zero_code(num) {
                    let u = unit_arc(unit);
                    if !num.contains('.') {
                        if let Ok(v) = num.trim_start_matches('+').parse::<i64>() {
                            return Ok(Value::Int(v, u));
                        }
                    }
                    if let Some(Value::Decimal(d, _)) = crate::formula::parser::number_literal(num.trim_start_matches('+')) {
                        return Ok(Value::Decimal(d, u));
                    }
                    if let Ok(v) = num.parse::<f64>() {
                        if v.is_finite() {
                            return Ok(Value::Double(v, u));
                        }
                    }
                }
            }
            Ok(Value::text(raw))
        }
    }
}

/// True when a number has more digits behind the point than Decimal128 keeps.
pub fn excess_fraction(num: &str) -> bool {
    let Some((_, f)) = num.split_once('.') else { return false };
    let digits = &f[..f.bytes().take_while(u8::is_ascii_digit).count()];
    digits.trim_end_matches('0').len() > crate::decimal::FRACTION_DIGITS
}

/// Text that re-creates the value when typed into a cell.
pub fn input_text(v: &Value) -> String {
    let raw = v.storage_string();
    if let Value::Text(s) = v {
        let t = s.trim();
        if s.is_empty() || s.starts_with('\'') || t.starts_with('=') || !matches!(parse_input(s), Value::Text(_)) {
            return format!("'{s}");
        }
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_any_parsing() {
        assert_eq!(parse_input("42"), Value::int(42));
        assert_eq!(parse_input("00123"), Value::text("00123"));
        assert_eq!(parse_input("1-2"), Value::text("1-2"));
        for t in ["2026/1/1", "2026/1/2", "1/1/1", "1/1", "5*1", "7 1"] {
            assert_eq!(parse_input(t), Value::text(t));
        }
        assert!(["5/s", "5 1/s", "5 m/s"].iter().all(|t| parse_input(t).is_numeric()));
        assert_eq!(parse_input("1e5"), Value::text("1e5"));
        assert_eq!(parse_field("-7.2e-05"), Value::num(-7.2e-5));
        assert_eq!(parse_field("007"), Value::text("007"));
        assert_eq!(
            (plain_number("1E3"), plain_number(".5"), plain_number("1-2"), plain_number("e5"), plain_number("5 kg")),
            (Some(1000.0), Some(0.5), None, None, None)
        );
        assert_eq!(parse_input("0.5"), Value::dec(Decimal128::parse("0.5").unwrap()));
        assert_eq!(parse_input("true"), Value::Bool(true));
        assert_eq!(parse_input("#N/A"), Value::err(ErrorCode::NA));
        assert_eq!(parse_input("'=1+1"), Value::text("=1+1"));
        assert!(matches!(parse_input("2026-01-31"), Value::Date(_)));
        let v = parse_input("12.5 km/h");
        assert_eq!(v.as_f64(), Some(12.5));
        assert_eq!(v.unit().unwrap().symbol, "km/h");
        assert_eq!(v.display(), "12.5 km/h");
        assert_eq!(parse_input("10 USD").unit().unwrap().symbol, "USD");
    }

    #[test]
    fn a_percentage_is_its_fraction() {
        for (text, value, shown) in
            [("5%", 0.05, "5%"), ("5 %", 0.05, "5%"), ("-12.5%", -0.125, "-12.5%"), ("+300%", 3.0, "300%"), ("0%", 0.0, "0%"), (".5%", 0.005, "0.5%")]
        {
            let v = parse_input(text);
            assert_eq!((v.as_f64(), v.is_percent(), v.display().as_str(), v.storage_string().as_str()), (Some(value), true, shown, shown), "{text}");
        }
        for text in ["0.07%", "7.0000000001%", "0.123456789123%", "33.333333333333337%"] {
            let v = parse_input(text);
            assert_eq!((v.storage_string().as_str(), parse_input(&v.storage_string())), (text, v), "{text}");
        }
        let x = Value::Double(0.07 * 1.1, parse_input("1%").unit_ref());
        assert_eq!(parse_input(&x.storage_string()), x);
        assert_eq!(parse_input("05%"), Value::text("05%"));
        let pct = Unit::parse("%").unwrap();
        assert_eq!(parse_typed("5", StrongType::Decimal128, Some(&pct)).unwrap(), parse_input("5%"));
        assert_eq!(parse_typed("5%", StrongType::Double, None).unwrap().as_f64(), Some(0.05));
        assert!(!parse_input("5 %/h").is_percent());
    }

    #[test]
    fn typed_columns() {
        let kg = Unit::parse("kg").unwrap();
        let v = parse_typed("1500 g", StrongType::Decimal128, Some(&kg)).unwrap();
        assert_eq!(v.as_decimal().unwrap().to_string(), "1.5");
        assert!(parse_typed("3 m", StrongType::Double, Some(&kg)).is_err());
        assert!(parse_typed("1-2", StrongType::IsoDate, None).is_err());
        assert!(parse_typed("2.5", StrongType::Int64, None).is_err());
    }

    #[test]
    fn formatting() {
        assert_eq!(format_general(0.1 + 0.2, 10), "0.3");
        assert_eq!(format_general(0.1 + 0.2, 15), "0.3");
        assert_eq!(format_general(1.0 / 3.0, 10), "0.3333333333");
        assert_eq!(format_general(1e20, 10), "100000000000000000000".to_string().replace("100000000000000000000", "1E+20"));
        assert_eq!(format_general(1.5e-7, 10), "1.5E-07");
        assert_eq!(format_general(-2.0, 10), "-2");
        assert_eq!(format_roundtrip(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(CellCoord::from_a1("$B$12"), Some(CellCoord::new(11, 1)));
        assert_eq!(CellCoord::new(0, 27).to_a1(), "AB1");
        assert!(CellCoord::from_a1("A0").is_none());
        assert_eq!(col_name(16383), "XFD");
        assert_eq!(input_text(&Value::text("00123")), "00123");
        assert_eq!(input_text(&Value::text("42")), "'42");
        assert_eq!(input_text(&Value::text("hello")), "hello");
    }
}
