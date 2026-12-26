//! Excel's engineering functions (`CONVERT`, `COMPLEX`, `IMSUM` ..., `BESSELJ` ...), the names some
//! distributions had before Excel 2010 (`WEIBULL` ...), `ENCODEURL` and `BAHTTEXT`.
//!
//! What they accept and answer was measured in Excel 2016. The Bessel functions are calculated to
//! about 14 digits; Excel's own have about 7.

use super::eval::{to_number, Evaluator, R};
use super::functions_more::{at, need, num, scalar_fn, text, trimmed, Num};
use super::parser::Expr;
use crate::value::{ErrorCode, Value};
use std::f64::consts::{FRAC_2_PI, LN_10, LN_2};

/// Name, fewest and most arguments (parameter hints are in `signatures.rs`).
pub const SPECS: &[(&str, usize, usize)] = &[
    ("CONVERT", 3, 3),
    ("COMPLEX", 2, 3),
    ("IMABS", 1, 1),
    ("IMAGINARY", 1, 1),
    ("IMARGUMENT", 1, 1),
    ("IMCONJUGATE", 1, 1),
    ("IMCOS", 1, 1),
    ("IMCOSH", 1, 1),
    ("IMCOT", 1, 1),
    ("IMCSC", 1, 1),
    ("IMCSCH", 1, 1),
    ("IMDIV", 2, 2),
    ("IMEXP", 1, 1),
    ("IMLN", 1, 1),
    ("IMLOG10", 1, 1),
    ("IMLOG2", 1, 1),
    ("IMPOWER", 2, 2),
    ("IMPRODUCT", 1, 255),
    ("IMREAL", 1, 1),
    ("IMSEC", 1, 1),
    ("IMSECH", 1, 1),
    ("IMSIN", 1, 1),
    ("IMSINH", 1, 1),
    ("IMSQRT", 1, 1),
    ("IMSUB", 2, 2),
    ("IMSUM", 1, 255),
    ("IMTAN", 1, 1),
    ("BESSELI", 2, 2),
    ("BESSELJ", 2, 2),
    ("BESSELK", 2, 2),
    ("BESSELY", 2, 2),
    ("BETADIST", 3, 5),
    ("BETAINV", 3, 5),
    ("CRITBINOM", 3, 3),
    ("GAMMADIST", 4, 4),
    ("GAMMAINV", 3, 3),
    ("HYPGEOMDIST", 4, 4),
    ("LOGINV", 3, 3),
    ("LOGNORMDIST", 3, 3),
    ("NEGBINOMDIST", 3, 3),
    ("WEIBULL", 4, 4),
    ("ENCODEURL", 1, 1),
    ("BAHTTEXT", 1, 1),
];

/// Whether the function was one of the Analysis ToolPak (see `functions::is_analysis`).
pub(super) fn is_analysis(name: &str) -> bool {
    name.starts_with("IM") && SPECS.iter().any(|s| s.0 == name) || name.starts_with("BESSEL") || matches!(name, "COMPLEX" | "CONVERT")
}

pub fn call(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    let &(_, min, max) = SPECS.iter().find(|s| s.0 == name)?;
    if a.len() < min || a.len() > max {
        return Some(Value::err(ErrorCode::Value));
    }
    if matches!(name, "IMSUM" | "IMPRODUCT") {
        return Some(total(ev, a, name == "IMSUM").unwrap_or_else(Value::Error));
    }
    let a = if name.starts_with("BETA") { trimmed(a, min) } else { a };
    Some(ev.lift(a, &|v| match v.iter().find_map(Value::error) {
        Some(e) => Err(e),
        None => scalar(name, v),
    }))
}

fn scalar(name: &str, v: &[Value]) -> R {
    match name {
        "CONVERT" => num(convert(at(v, 0)?, &text(&v[1])?, &text(&v[2])?)?),
        "COMPLEX" => {
            let suffix = match v.get(2).map(text).transpose()?.as_deref() {
                None | Some("" | "i") => 'i',
                Some("j") => 'j',
                _ => return Err(ErrorCode::Value),
            };
            Complex { re: at(v, 0)?, im: at(v, 1)?, suffix: Some(suffix) }.value()
        }
        "IMDIV" | "IMSUB" => {
            let (x, y) = (Complex::read(&v[0])?, Complex::read(&v[1])?);
            // Excel's own difference from IMSUM, which answers #VALUE!
            let suffix = same_suffix(x.suffix, y.suffix).map_err(|_| ErrorCode::Num)?;
            if name == "IMSUB" { x.minus(y) } else { x.over(y)? }.with(suffix).value()
        }
        "IMPOWER" => {
            let (z, p) = (Complex::read(&v[0])?, at(v, 1)?);
            if z.re == 0.0 && z.im == 0.0 {
                need(p > 0.0)?;
                return z.value();
            }
            polar(z.abs().powf(p), z.angle() * p).with(z.suffix).value()
        }
        n if n.starts_with("IM") => complex_fn(n, Complex::read(&v[0])?),
        n if n.starts_with("BESSEL") => {
            let (x, order) = (at(v, 0)?, at(v, 1)?.trunc());
            need((0.0..=f64::from(MAX_ORDER)).contains(&order))?;
            num(bessel(n, x, order as u32)?)
        }
        "ENCODEURL" => {
            let mut out = String::new();
            for b in text(&v[0])?.bytes() {
                match b {
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(b as char),
                    b => out.push_str(&format!("%{b:02X}")),
                }
            }
            Ok(Value::text(out))
        }
        "BAHTTEXT" => baht(at(v, 0)?).map(Value::text),
        n => num(older_name(n, v)?),
    }
}

/// The distributions under the names they had before Excel 2010.
fn older_name(name: &str, v: &[Value]) -> Num {
    let flagged = |n: usize, cumulative: bool| {
        let mut v = v.to_vec();
        v.insert(n, Value::Bool(cumulative));
        v
    };
    // where the older one of the two answers something else
    match name {
        "WEIBULL" if at(v, 0)? == 0.0 && at(v, 1)? > 0.0 && at(v, 2)? > 0.0 => return Ok(0.0),
        "GAMMADIST" if at(v, 0)? == 0.0 && !v[3].truthy()? && at(v, 1)? <= 1.0 => return Err(ErrorCode::Num),
        "HYPGEOMDIST" => {
            let (k, n, m, all) = (at(v, 0)?.trunc(), at(v, 1)?.trunc(), at(v, 2)?.trunc(), at(v, 3)?.trunc());
            if k >= 0.0 && n > 0.0 && m > 0.0 && n <= all && m <= all && (k > n.min(m) || k < n + m - all) {
                return Ok(0.0);
            }
        }
        _ => {}
    }
    let (new, v) = match name {
        "BETADIST" => ("BETA.DIST", flagged(3, true)),
        "BETAINV" => ("BETA.INV", v.to_vec()),
        "CRITBINOM" => ("BINOM.INV", v.to_vec()),
        "GAMMADIST" => ("GAMMA.DIST", v.to_vec()),
        "GAMMAINV" => ("GAMMA.INV", v.to_vec()),
        "HYPGEOMDIST" => ("HYPGEOM.DIST", flagged(4, false)),
        "LOGINV" => ("LOGNORM.INV", v.to_vec()),
        "LOGNORMDIST" => ("LOGNORM.DIST", flagged(3, true)),
        "NEGBINOMDIST" => ("NEGBINOM.DIST", flagged(3, false)),
        "WEIBULL" => ("WEIBULL.DIST", v.to_vec()),
        _ => return Err(ErrorCode::Name),
    };
    scalar_fn(new).map_or(Err(ErrorCode::Name), |f| f(&v))
}

// ---- units ---------------------------------------------------------------------------------------

/// Names, value in the first unit of the group, and how often a metric prefix counts (0: none is
/// allowed; 2 for areas, 3 for volumes).
type Unit = (&'static str, f64, i32);

const INCH: f64 = 0.0254;
const FOOT: f64 = 0.3048;
const YARD: f64 = 0.9144;
const MILE: f64 = 1609.344;
const SEA_MILE: f64 = 1852.0;
const LIGHT_YEAR: f64 = 9.460_730_472_580_8e15;
const POINT: f64 = INCH / 72.0;
const POUND: f64 = 453.592_37;
const GALLON: f64 = 3.785_411_784;
const UK_PINT: f64 = 0.568_261_25;
/// Horsepower and the pound force in newton metres (per second).
const FOOT_POUND: f64 = 1.355_817_948_331_400_3;

const fn square(x: f64) -> f64 {
    x * x
}

/// A cube of metres in litres.
const fn litres(x: f64) -> f64 {
    x * x * x * 1000.0
}

const UNITS: &[&[Unit]] = &[
    // mass
    &[
        ("g", 1.0, 1),
        ("sg", 14_593.902_937_206_363, 0),
        ("lbm", POUND, 0),
        ("u", 1.660_538_782e-24, 1),
        ("ozm", POUND / 16.0, 0),
        ("grain", POUND / 7000.0, 0),
        ("cwt shweight", POUND * 100.0, 0),
        ("uk_cwt lcwt hweight", POUND * 112.0, 0),
        ("stone", POUND * 14.0, 0),
        ("ton", POUND * 2000.0, 0),
        ("uk_ton LTON brton", POUND * 2240.0, 0),
    ],
    // length
    &[
        ("m", 1.0, 1),
        ("mi", MILE, 0),
        ("Nmi", SEA_MILE, 0),
        ("in", INCH, 0),
        ("ft", FOOT, 0),
        ("yd", YARD, 0),
        ("ang", 1e-10, 1),
        ("ell", 1.143, 0),
        ("ly", LIGHT_YEAR, 1),
        ("parsec pc", 30_856_775_812_815_532.0, 1),
        ("Picapt Pica", POINT, 0),
        ("pica", INCH / 6.0, 0),
        ("survey_mi", 5280.0 * 1200.0 / 3937.0, 0),
    ],
    // time
    &[("sec s", 1.0, 1), ("mn min", 60.0, 0), ("hr", 3600.0, 0), ("day d", 86_400.0, 0), ("yr", 31_557_600.0, 0)],
    // pressure
    &[("Pa p", 1.0, 1), ("atm at", 101_325.0, 1), ("mmHg", 133.322, 1), ("psi", 6_894.757_293_168_361_7, 0), ("Torr", 101_325.0 / 760.0, 0)],
    // force
    &[("N", 1.0, 1), ("dyn dy", 1e-5, 1), ("lbf", 4.448_221_615_260_500_5, 0), ("pond", 0.009_806_65, 1)],
    // energy
    &[
        ("J", 1.0, 1),
        ("e", 1e-7, 1),
        ("c", 4.184, 1),
        ("cal", 4.1868, 1),
        ("eV ev", 1.602_176_487e-19, 1),
        ("HPh hh", FOOT_POUND * 550.0 * 3600.0, 0),
        ("Wh wh", 3600.0, 1),
        ("flb", FOOT_POUND, 0),
        ("BTU btu", 1_055.055_852_62, 0),
    ],
    // power
    &[("W w", 1.0, 1), ("HP h", FOOT_POUND * 550.0, 0), ("PS", 735.498_75, 0)],
    // magnetism
    &[("T", 1.0, 1), ("ga", 1e-4, 1)],
    // volume
    &[
        ("l L lt", 1.0, 1),
        ("tsp", GALLON / 768.0, 0),
        ("tspm", 0.005, 0),
        ("tbs", GALLON / 256.0, 0),
        ("oz", GALLON / 128.0, 0),
        ("cup", GALLON / 16.0, 0),
        ("pt us_pt", GALLON / 8.0, 0),
        ("uk_pt", UK_PINT, 1),
        ("qt", GALLON / 4.0, 0),
        ("uk_qt", UK_PINT * 2.0, 0),
        ("gal", GALLON, 0),
        ("uk_gal", UK_PINT * 8.0, 0),
        ("ang3 ang^3", 1e-27, 3),
        ("barrel", GALLON * 42.0, 0),
        ("bushel", 35.239_070_166_88, 0),
        ("in3 in^3", litres(INCH), 0),
        ("ft3 ft^3", litres(FOOT), 0),
        ("yd3 yd^3", litres(YARD), 0),
        ("mi3 mi^3", litres(MILE), 0),
        ("Nmi3 Nmi^3", litres(SEA_MILE), 0),
        ("ly3 ly^3", litres(LIGHT_YEAR), 0),
        ("m3 m^3", 1000.0, 3),
        ("Picapt3 Picapt^3 Pica3 Pica^3", litres(POINT), 0),
        ("GRT regton", litres(FOOT) * 100.0, 0),
        ("MTON", litres(FOOT) * 40.0, 0),
    ],
    // area
    &[
        ("m2 m^2", 1.0, 2),
        ("uk_acre", MILE * MILE / 640.0, 0),
        ("us_acre", square(5280.0 * 1200.0 / 3937.0) / 640.0, 0),
        ("ang2 ang^2", 1e-20, 2),
        ("ar", 100.0, 1),
        ("ha", 10_000.0, 0),
        ("Morgen", 2500.0, 0),
        ("in2 in^2", square(INCH), 0),
        ("ft2 ft^2", square(FOOT), 0),
        ("yd2 yd^2", square(YARD), 0),
        ("mi2 mi^2", square(MILE), 0),
        ("Nmi2 Nmi^2", square(SEA_MILE), 0),
        ("ly2 ly^2", square(LIGHT_YEAR), 0),
        ("Picapt2 Picapt^2 Pica2 Pica^2", square(POINT), 0),
    ],
    // information, the only one with binary prefixes
    &[("bit", 1.0, 1), ("byte", 8.0, 1)],
    // speed
    &[
        ("m/s m/sec", 1.0, 1),
        ("m/h m/hr", 1.0 / 3600.0, 1),
        ("mph", MILE / 3600.0, 1),
        ("kn", SEA_MILE / 3600.0, 0),
        ("admkn", 0.514_773_333_333_333_31, 0),
    ],
    // temperature, with the zero points in `kelvin`
    &[("K kel", 1.0, 1), ("C cel", 1.0, 0), ("F fah", 5.0 / 9.0, 0), ("Rank", 5.0 / 9.0, 0), ("Reau", 1.25, 0)],
];

const INFORMATION: usize = 10;
const TEMPERATURE: usize = 12;

const PREFIXES: &[(&str, i32)] = &[
    ("Y", 24),
    ("Z", 21),
    ("E", 18),
    ("P", 15),
    ("T", 12),
    ("G", 9),
    ("M", 6),
    ("k", 3),
    ("h", 2),
    ("da", 1),
    ("e", 1),
    ("d", -1),
    ("c", -2),
    ("m", -3),
    ("u", -6),
    ("n", -9),
    ("p", -12),
    ("f", -15),
    ("a", -18),
    ("z", -21),
    ("y", -24),
];

const BINARY: &[(&str, i32)] = &[("Yi", 80), ("Zi", 70), ("Ei", 60), ("Pi", 50), ("Ti", 40), ("Gi", 30), ("Mi", 20), ("ki", 10)];

/// Group, value in the first unit of the group and the kelvins at its zero.
fn unit(name: &str) -> Option<(usize, f64, f64)> {
    let find = |n: &str| UNITS.iter().enumerate().find_map(|(g, list)| list.iter().find(|u| u.0.split(' ').any(|x| x == n)).map(|u| (g, u)));
    if name.is_empty() {
        return None;
    }
    if let Some((g, &(names, factor, _))) = find(name) {
        let zero = match names.split(' ').next() {
            Some("C" | "Reau") if g == TEMPERATURE => 273.15,
            Some("F") if g == TEMPERATURE => 459.67 * 5.0 / 9.0,
            _ => 0.0,
        };
        return Some((g, factor, zero));
    }
    for &(p, power) in BINARY {
        if let Some((g, u)) = name.strip_prefix(p).and_then(find).filter(|(g, _)| *g == INFORMATION) {
            return Some((g, u.1 * f64::from(power).exp2(), 0.0));
        }
    }
    PREFIXES.iter().find_map(|&(p, power)| {
        let (g, u) = name.strip_prefix(p).and_then(find).filter(|(_, u)| u.2 > 0)?;
        Some((g, scaled(u.1, power * u.2), 0.0))
    })
}

/// `x * 10^p`, dividing by the exact power when `p` is negative.
fn scaled(x: f64, p: i32) -> f64 {
    if p < 0 {
        x / 10f64.powi(-p)
    } else {
        x * 10f64.powi(p)
    }
}

fn convert(x: f64, from: &str, to: &str) -> Num {
    let ((a, fa, za), (b, fb, zb)) = (unit(from).ok_or(ErrorCode::NA)?, unit(to).ok_or(ErrorCode::NA)?);
    if a != b {
        return Err(ErrorCode::NA);
    }
    if from == to || (fa, za) == (fb, zb) {
        return Ok(x);
    }
    if a == TEMPERATURE {
        // degrees apart from the shift, which is exact in the tenths people write
        let shift = za - zb;
        return Ok((x * fa + if shift.abs() < 1e-9 { 0.0 } else { shift }) / fb);
    }
    Ok(x * fa / fb)
}

// ---- complex numbers -----------------------------------------------------------------------------

/// A complex number of a text such as `3+4i`. `suffix` is None when the text had no imaginary part.
#[derive(Clone, Copy)]
struct Complex {
    re: f64,
    im: f64,
    suffix: Option<char>,
}

fn same_suffix(a: Option<char>, b: Option<char>) -> Result<Option<char>, ErrorCode> {
    match (a, b) {
        (Some(x), Some(y)) if x != y => Err(ErrorCode::Value),
        _ => Ok(a.or(b)),
    }
}

fn polar(r: f64, angle: f64) -> Complex {
    Complex { re: r * angle.cos(), im: r * angle.sin(), suffix: None }
}

fn complex(re: f64, im: f64) -> Complex {
    Complex { re, im, suffix: None }
}

impl Complex {
    fn read(v: &Value) -> Result<Complex, ErrorCode> {
        match v {
            Value::Text(s) => Complex::parse(s).ok_or(ErrorCode::Num),
            Value::Bool(_) => Err(ErrorCode::Value),
            v => to_number(v).map(|re| complex(re, 0.0)),
        }
    }

    fn parse(s: &str) -> Option<Complex> {
        let s = s.trim();
        let Some(suffix) = s.chars().last().filter(|c| matches!(c, 'i' | 'j')) else { return plain(s).map(|re| complex(re, 0.0)) };
        let body = s[..s.len() - 1].trim_end();
        // the sign between the parts: not the one of an exponent, nor the first of two
        let bytes = body.as_bytes();
        let split = (1..bytes.len()).rev().find(|&i| {
            let before = body[..i].trim_end().bytes().last();
            matches!(bytes[i], b'+' | b'-') && !matches!(before, None | Some(b'+' | b'-')) && !(matches!(bytes[i - 1], b'e' | b'E') && i > 1)
        });
        let (re, im) = match split {
            Some(i) => (plain(&body[..i])?, &body[i..]),
            None => (0.0, body),
        };
        let im = match im.trim() {
            "" | "+" => 1.0,
            "-" => -1.0,
            // after the sign between the parts another one may follow
            t => match t.strip_prefix('+').filter(|r| split.is_some() && r.trim_start().starts_with('-')) {
                Some(rest) => plain(rest)?,
                None => plain(t)?,
            },
        };
        Some(Complex { re, im, suffix: Some(suffix) })
    }

    fn with(self, suffix: Option<char>) -> Complex {
        Complex { suffix, ..self }
    }

    fn abs(self) -> f64 {
        self.re.hypot(self.im)
    }

    fn angle(self) -> f64 {
        self.im.atan2(self.re)
    }

    fn minus(self, o: Complex) -> Complex {
        complex(self.re - o.re, self.im - o.im)
    }

    fn times(self, o: Complex) -> Complex {
        complex(self.re * o.re - self.im * o.im, self.re * o.im + self.im * o.re)
    }

    fn over(self, o: Complex) -> Result<Complex, ErrorCode> {
        let d = o.re * o.re + o.im * o.im;
        need(d != 0.0)?;
        if d.is_finite() && d > f64::MIN_POSITIVE {
            return Ok(complex((self.re * o.re + self.im * o.im) / d, (self.im * o.re - self.re * o.im) / d));
        }
        Ok(polar(self.abs() / o.abs(), self.angle() - o.angle()))
    }

    /// The text Excel writes: 15 digits, no part that is zero, `i` alone for one.
    fn value(self) -> R {
        need(self.re.is_finite() && self.im.is_finite())?;
        let part = |x: f64| Value::num(x).text_value();
        let suffix = self.suffix.unwrap_or('i');
        let im = match self.im {
            0.0 => return Ok(Value::text(part(self.re))),
            1.0 => String::new(),
            -1.0 => "-".into(),
            x => part(x),
        };
        let re = if self.re == 0.0 { String::new() } else { part(self.re) };
        let plus = if re.is_empty() || im.starts_with('-') { "" } else { "+" };
        Ok(Value::text(format!("{re}{plus}{im}{suffix}")))
    }
}

/// A number as Excel reads it in a complex number: with thousands separators, but no currency,
/// percent or date.
fn plain(s: &str) -> Option<f64> {
    let s = s.trim();
    let digits = s.strip_prefix(['+', '-']).map_or(s, str::trim_start);
    if !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') || !digits.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'e' | b'E' | b'+' | b'-')) {
        return None;
    }
    let clean = if digits.contains(',') {
        let whole = digits.split(['.', 'e', 'E']).next()?;
        let mut groups = whole.split(',');
        let first = groups.next()?;
        if first.is_empty() || !groups.all(|g| g.len() == 3) || digits[whole.len()..].contains(',') {
            return None;
        }
        digits.replace(',', "")
    } else {
        digits.to_string()
    };
    let x = clean.parse::<f64>().ok().filter(|x| x.is_finite())?;
    Some(if s.starts_with('-') { -x } else { x })
}

fn complex_fn(name: &str, z: Complex) -> R {
    let (x, y) = (z.re, z.im);
    // sine, cosine and their hyperbolic relatives in parts
    let sin = || complex(x.sin() * y.cosh(), x.cos() * y.sinh());
    let cos = || complex(x.cos() * y.cosh(), -x.sin() * y.sinh());
    let sinh = || complex(x.sinh() * y.cos(), x.cosh() * y.sin());
    let cosh = || complex(x.cosh() * y.cos(), x.sinh() * y.sin());
    let one = complex(1.0, 0.0);
    // tan z = (sin 2x + i sinh 2y) / (cos 2x + cosh 2y), without overflow for a large y
    let tan = || {
        if y.abs() > 20.0 {
            return Ok(complex(4.0 * x.sin() * x.cos() * (-2.0 * y.abs()).exp(), y.signum()));
        }
        let d = (2.0 * x).cos() + (2.0 * y).cosh();
        need(d != 0.0)?;
        Ok::<_, ErrorCode>(complex((2.0 * x).sin() / d, (2.0 * y).sinh() / d))
    };
    let log = |base: f64| {
        need(z.abs() != 0.0)?;
        Ok::<_, ErrorCode>(complex(z.abs().ln() / base, z.angle() / base))
    };
    let r = match name {
        "IMREAL" => return num(x),
        "IMAGINARY" => return num(y),
        "IMABS" => return num(z.abs()),
        "IMARGUMENT" => {
            return if z.abs() == 0.0 { Err(ErrorCode::DivZero) } else { num(z.angle()) };
        }
        "IMCONJUGATE" => complex(x, -y),
        "IMEXP" => polar(x.exp(), y),
        "IMLN" => log(1.0)?,
        "IMLOG10" => log(LN_10)?,
        "IMLOG2" => log(LN_2)?,
        "IMSQRT" => polar(z.abs().sqrt(), z.angle() / 2.0),
        "IMSIN" => sin(),
        "IMCOS" => cos(),
        "IMTAN" => tan()?,
        "IMSINH" => sinh(),
        "IMCOSH" => cosh(),
        "IMSEC" => one.over(cos())?,
        "IMCSC" => one.over(sin())?,
        "IMSECH" => one.over(cosh())?,
        "IMCSCH" => one.over(sinh())?,
        "IMCOT" => one.over(tan()?)?,
        _ => return Err(ErrorCode::Name),
    };
    r.with(z.suffix).value()
}

/// `IMSUM` and `IMPRODUCT`, which take ranges as well. A blank cell is 0 to both.
fn total(ev: &mut Evaluator, a: &[Expr], add: bool) -> R {
    let mut sum = if add { complex(0.0, 0.0) } else { complex(1.0, 0.0) };
    for e in a {
        let v = ev.eval(e);
        let cells = match &v {
            Value::Array(x) => &x.data[..],
            v => std::slice::from_ref(v),
        };
        for v in cells {
            let z = Complex::read(v)?;
            let suffix = same_suffix(sum.suffix, z.suffix)?;
            sum = if add { complex(sum.re + z.re, sum.im + z.im) } else { sum.times(z) }.with(suffix);
        }
    }
    sum.value()
}

// ---- Bessel functions ----------------------------------------------------------------------------

const EULER: f64 = 0.577_215_664_901_532_9;
/// The highest order, which keeps one cell from taking seconds.
const MAX_ORDER: u32 = 100_000;
/// From here on the asymptotic series of J and Y is exact to the last digits.
const LARGE: f64 = 25.0;

fn bessel(name: &str, x: f64, n: u32) -> Num {
    // the sign of an odd order for a negative argument
    let sign = if x < 0.0 && n % 2 == 1 { -1.0 } else { 1.0 };
    match name {
        "BESSELJ" => {
            // more than a double can tell the phase of
            need(x.abs() < 134_217_728.0)?;
            Ok(sign * bessel_j(x.abs(), n))
        }
        "BESSELI" => Ok(sign * bessel_i(x.abs(), n)),
        "BESSELY" => {
            need(x > 0.0 && x < 134_217_728.0)?;
            let (y0, y1) = if x < LARGE { small_y(x) } else { (hankel(x, 0).1, hankel(x, 1).1) };
            Ok(upwards(y0, y1, n, |k| 2.0 * k / x, -1.0))
        }
        _ => {
            need(x > 0.0)?;
            let (k0, k1) = (bessel_k(x, 0.0), bessel_k(x, 1.0));
            Ok(upwards(k0, k1, n, |k| 2.0 * k / x, 1.0))
        }
    }
}

/// `f(k+1) = step(k) f(k) + sign f(k-1)` from orders 0 and 1 up to `n`.
fn upwards(f0: f64, f1: f64, n: u32, step: impl Fn(f64) -> f64, sign: f64) -> f64 {
    let (mut a, mut b) = (f0, f1);
    for k in 1..n {
        (a, b) = (b, step(f64::from(k)) * b + sign * a);
        if !b.is_finite() {
            return b;
        }
    }
    if n == 0 {
        f0
    } else {
        b
    }
}

/// J and Y of order 0 or 1 for a large argument.
fn hankel(x: f64, n: u32) -> (f64, f64) {
    let mu = 4.0 * f64::from(n * n);
    let (mut p, mut q, mut term) = (1.0, 0.0, 1.0f64);
    for k in 1..60u32 {
        let odd = f64::from(2 * k - 1);
        let next = term * (mu - odd * odd) / (f64::from(k) * 8.0 * x);
        if next.abs() >= term.abs() || next == 0.0 {
            break;
        }
        term = next;
        match k % 4 {
            1 => q += term,
            2 => p -= term,
            3 => q -= term,
            _ => p += term,
        }
        if term.abs() < 1e-18 {
            break;
        }
    }
    // cos and sin of x - n pi/2 - pi/4 from those of x, which lose no digits
    let (s, c) = x.sin_cos();
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let (cos, sin) = if n == 0 { ((c + s) * half, (s - c) * half) } else { ((s - c) * half, -(s + c) * half) };
    let scale = (FRAC_2_PI / x).sqrt();
    (scale * (p * cos - q * sin), scale * (p * sin + q * cos))
}

/// J of the orders 0..=top, by the recurrence downwards.
fn all_j(x: f64, top: u32) -> Vec<f64> {
    let reach = f64::from(top).max(x);
    let start = ((reach + 30.0 + 12.0 * reach.cbrt()) as usize / 2) * 2;
    let mut out = vec![0.0; top as usize + 1];
    let (mut after, mut now, mut sum) = (0.0, 1e-280, 0.0);
    for k in (0..start).rev() {
        (after, now) = (now, 2.0 * (k + 1) as f64 / x * now - after);
        if now.abs() > 1e250 {
            for v in [&mut after, &mut now, &mut sum].into_iter().chain(&mut out) {
                *v *= 1e-250;
            }
        }
        if k <= top as usize {
            out[k] = now;
        }
        if k % 2 == 0 {
            sum += if k == 0 { now } else { 2.0 * now };
        }
    }
    out.iter_mut().for_each(|v| *v /= sum);
    out
}

fn bessel_j(x: f64, n: u32) -> f64 {
    if x == 0.0 {
        return f64::from(n == 0);
    }
    if x >= LARGE && f64::from(n) < x {
        return upwards(hankel(x, 0).0, hankel(x, 1).0, n, |k| 2.0 * k / x, -1.0);
    }
    // the first term of the series is all there is, and the recurrence would overflow
    if x * x / 4.0 < 1e-17 * f64::from(n + 1) {
        return power_over_factorial(x / 2.0, n);
    }
    all_j(x, n)[n as usize]
}

/// `h^n / n!`
fn power_over_factorial(h: f64, n: u32) -> f64 {
    let mut r = 1.0;
    for k in 1..=n {
        r *= h / f64::from(k);
        if r == 0.0 {
            break;
        }
    }
    r
}

/// Y of order 0 by its series over J, and of order 1 as the derivative of that.
fn small_y(x: f64) -> (f64, f64) {
    let j = all_j(x, 2 * (x as u32 + 25) + 1);
    let log = (x / 2.0).ln() + EULER;
    let (mut a, mut b) = (0.0, 0.0);
    for k in 1..j.len() / 2 {
        let f = if k % 2 == 0 { k as f64 } else { -(k as f64) };
        a += j[2 * k] / f;
        b += (j[2 * k - 1] - j[2 * k + 1]) / f;
    }
    (FRAC_2_PI * (log * j[0] - 2.0 * a), FRAC_2_PI * (log * j[1] - j[0] / x + b))
}

fn bessel_i(x: f64, n: u32) -> f64 {
    if x == 0.0 {
        return f64::from(n == 0);
    }
    if x * x / 4.0 < 1e-17 * f64::from(n + 1) {
        return power_over_factorial(x / 2.0, n);
    }
    // beyond this every order that matters is over the largest number, or needs an order as large
    if x > 1e4 {
        return f64::INFINITY;
    }
    let start = (f64::from(n) + 40.0 + x + 8.0 * x.sqrt()) as u64;
    let (mut after, mut now, mut sum, mut found) = (0.0, 1e-280, 0.0, 0.0);
    for k in (0..start).rev() {
        (after, now) = (now, 2.0 * (k + 1) as f64 / x * now + after);
        if now > 1e250 {
            after *= 1e-250;
            now *= 1e-250;
            sum *= 1e-250;
            found *= 1e-250;
        }
        if k == u64::from(n) {
            found = now;
        }
        sum += if k == 0 { now } else { 2.0 * now };
    }
    // in two halves: e^x may be over the largest number when the result is not
    (x / 2.0).exp() * (found / sum) * (x / 2.0).exp()
}

/// K of order 0 or 1: the integral of `exp(-x cosh t) cosh(nt)`, for which equal steps are exact.
fn bessel_k(x: f64, n: f64) -> f64 {
    let step = (0.4 / x.sqrt()).min(0.1);
    let mut sum = 0.5;
    for k in 1..100_000 {
        let t = f64::from(k) * step;
        let half = (t / 2.0).sinh();
        let fall = 2.0 * x * half * half;
        if fall > 60.0 {
            break;
        }
        sum += (-fall).exp() * (n * t).cosh();
    }
    step * sum * (-x).exp()
}

// ---- Thai ----------------------------------------------------------------------------------------

/// An amount of money in Thai words.
fn baht(x: f64) -> Result<String, ErrorCode> {
    need(x.abs() < 1e15)?;
    let satang = (x.abs() * 100.0 + 1e-6).round() as u64;
    let (whole, rest) = (satang / 100, satang % 100);
    let mut out = String::new();
    if x < 0.0 && satang > 0 {
        out.push_str("ลบ");
    }
    if whole > 0 || rest == 0 {
        out.push_str(&thai(whole));
        out.push_str("บาท");
    }
    if rest == 0 {
        out.push_str("ถ้วน");
    } else {
        out.push_str(&thai(rest));
        out.push_str("สตางค์");
    }
    Ok(out)
}

fn thai(n: u64) -> String {
    const DIGITS: [&str; 10] = ["ศูนย์", "หนึ่ง", "สอง", "สาม", "สี่", "ห้า", "หก", "เจ็ด", "แปด", "เก้า"];
    const PLACES: [&str; 6] = ["", "สิบ", "ร้อย", "พัน", "หมื่น", "แสน"];
    if n == 0 {
        return DIGITS[0].into();
    }
    let mut out = if n >= 1_000_000 { thai(n / 1_000_000) + "ล้าน" } else { String::new() };
    let low = n % 1_000_000;
    for place in (0..6).rev() {
        let digit = low / 10u64.pow(place) % 10;
        match (place, digit) {
            (_, 0) => {}
            (1, 1) => out.push_str("สิบ"),
            (1, 2) => out.push_str("ยี่สิบ"),
            // one after tens or hundreds
            (0, 1) if n > 1 => out.push_str("เอ็ด"),
            (place, digit) => {
                out.push_str(DIGITS[digit as usize]);
                out.push_str(PLACES[place as usize]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-13 * b.abs().max(1e-300), "{a} is not {b}");
    }

    #[test]
    fn bessel_functions_have_their_digits() {
        // reference values from tables with 16 digits and more
        close(bessel("BESSELJ", 1.0, 0).unwrap(), 0.765_197_686_557_966_6);
        close(bessel("BESSELJ", 1.0, 1).unwrap(), 0.440_050_585_744_933_5);
        close(bessel("BESSELJ", 10.0, 5).unwrap(), -0.234_061_528_186_793_6);
        close(bessel("BESSELJ", 100.0, 0).unwrap(), 0.019_985_850_304_223_12);
        close(bessel("BESSELY", 1.0, 0).unwrap(), 0.088_256_964_215_676_96);
        close(bessel("BESSELY", 1.0, 1).unwrap(), -0.781_212_821_300_288_7);
        close(bessel("BESSELI", 1.0, 0).unwrap(), 1.266_065_877_752_008_4);
        close(bessel("BESSELI", -1.0, 1).unwrap(), -0.565_159_103_992_485);
        close(bessel("BESSELK", 1.0, 0).unwrap(), 0.421_024_438_240_708_34);
        close(bessel("BESSELK", 1.0, 1).unwrap(), 0.601_907_230_197_234_6);
        assert_eq!(bessel("BESSELY", 0.0, 0), Err(ErrorCode::Num));
        // the ways of calculating agree where they meet, and with J(n)Y(n+1) - J(n+1)Y(n)
        for x in [0.3, 2.0, 7.7, 24.9, 25.1, 60.0, 900.0] {
            for n in [0, 1, 4, 11] {
                let f = |name: &str, n: u32| bessel(name, x, n).unwrap();
                let w = f("BESSELJ", n + 1) * f("BESSELY", n) - f("BESSELJ", n) * f("BESSELY", n + 1);
                assert!((w * PI * x / 2.0 - 1.0).abs() < 1e-10, "x {x} n {n}: {w}");
                if x < 300.0 {
                    let w = f("BESSELI", n) * f("BESSELK", n + 1) + f("BESSELI", n + 1) * f("BESSELK", n);
                    assert!((w * x - 1.0).abs() < 1e-11, "x {x} n {n}: {w}");
                }
            }
        }
        assert_eq!(bessel("BESSELJ", 1.0, 1000), Ok(0.0));
        assert!(bessel("BESSELJ", 30.0, 90).unwrap() > 0.0);
    }

    #[test]
    fn complex_numbers_are_read_as_in_excel() {
        let read = |s: &str| Complex::parse(s).map(|z| (z.re, z.im));
        assert_eq!(read("3+4i"), Some((3.0, 4.0)));
        assert_eq!(read("-j"), Some((0.0, -1.0)));
        assert_eq!(read("1E+3+2.5E-2i"), Some((1000.0, 0.025)));
        assert_eq!(read(" 3 - 4i"), Some((3.0, -4.0)));
        assert_eq!(read("3+-4i"), Some((3.0, -4.0)));
        assert_eq!(read("1,000+2i"), Some((1000.0, 2.0)));
        for bad in ["", "abc", "3+4", "4i+3", "3+4I", "3+4ij", "--3i", "i3", "infi", "nan", "1,00+i"] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn units_convert_as_in_excel() {
        close(convert(1.0, "lbm", "kg").unwrap(), 0.453_592_37);
        close(convert(1.0, "km2", "m2").unwrap(), 1e6);
        close(convert(-40.0, "C", "F").unwrap(), -40.0);
        close(convert(1.0, "kibyte", "bit").unwrap(), 8192.0);
        assert_eq!(convert(1.0, "kft", "m"), Err(ErrorCode::NA));
        assert_eq!(convert(1.0, "m", "g"), Err(ErrorCode::NA));
        for list in UNITS {
            assert_eq!(list[0].1, 1.0);
        }
        assert_eq!((UNITS[INFORMATION][0].0, UNITS[TEMPERATURE][0].0), ("bit", "K kel"));
    }
}
