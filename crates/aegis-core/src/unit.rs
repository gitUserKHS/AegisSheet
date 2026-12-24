//! Dimensional analysis over the seven SI base dimensions plus ISO 4217 currencies.
//! `km/h`, `kg*m/s^2`, `W/m*K` (everything after the first `/` is the denominator),
//! `USD/h`, `%`. Adding incompatible units is `#UNIT!`; multiplying composes dimensions and
//! folds prefixes into the number so results are in coherent SI units.

use std::fmt;

/// Exponents of kg, m, s, K, mol, A, cd.
pub type Dims = [i8; 7];
const NAMES: [&str; 7] = ["kg", "m", "s", "K", "mol", "A", "cd"];

#[derive(Clone, Debug, Default)]
pub struct Unit {
    pub dims: Dims,
    /// ISO 4217 code ("USD") when currency_exp != 0
    pub currency: Option<[u8; 3]>,
    pub currency_exp: i8,
    /// value in this unit * scale = value in coherent SI (or currency) units
    pub scale: f64,
    pub symbol: String,
}

impl PartialEq for Unit {
    fn eq(&self, rhs: &Unit) -> bool {
        self.same_dimensions(rhs) && (self.scale_or_one() - rhs.scale_or_one()).abs() <= 1e-12 * self.scale_or_one().abs().max(1.0) && self.symbol == rhs.symbol
    }
}

impl fmt::Display for Unit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.symbol.is_empty() {
            write!(f, "{}", self.symbol)
        } else {
            write!(f, "{}", canonical_symbol(self))
        }
    }
}

/// Active ISO 4217 codes with their minor units.
pub const ISO4217: &[(&str, u8)] = &[
    ("AED", 2),
    ("AFN", 2),
    ("ALL", 2),
    ("AMD", 2),
    ("ANG", 2),
    ("AOA", 2),
    ("ARS", 2),
    ("AUD", 2),
    ("AWG", 2),
    ("AZN", 2),
    ("BAM", 2),
    ("BBD", 2),
    ("BDT", 2),
    ("BGN", 2),
    ("BHD", 3),
    ("BIF", 0),
    ("BMD", 2),
    ("BND", 2),
    ("BOB", 2),
    ("BOV", 2),
    ("BRL", 2),
    ("BSD", 2),
    ("BTN", 2),
    ("BWP", 2),
    ("BYN", 2),
    ("BZD", 2),
    ("CAD", 2),
    ("CDF", 2),
    ("CHE", 2),
    ("CHF", 2),
    ("CHW", 2),
    ("CLF", 4),
    ("CLP", 0),
    ("CNY", 2),
    ("COP", 2),
    ("COU", 2),
    ("CRC", 2),
    ("CUC", 2),
    ("CUP", 2),
    ("CVE", 2),
    ("CZK", 2),
    ("DJF", 0),
    ("DKK", 2),
    ("DOP", 2),
    ("DZD", 2),
    ("EGP", 2),
    ("ERN", 2),
    ("ETB", 2),
    ("EUR", 2),
    ("FJD", 2),
    ("FKP", 2),
    ("GBP", 2),
    ("GEL", 2),
    ("GHS", 2),
    ("GIP", 2),
    ("GMD", 2),
    ("GNF", 0),
    ("GTQ", 2),
    ("GYD", 2),
    ("HKD", 2),
    ("HNL", 2),
    ("HTG", 2),
    ("HUF", 2),
    ("IDR", 2),
    ("ILS", 2),
    ("INR", 2),
    ("IQD", 3),
    ("IRR", 2),
    ("ISK", 0),
    ("JMD", 2),
    ("JOD", 3),
    ("JPY", 0),
    ("KES", 2),
    ("KGS", 2),
    ("KHR", 2),
    ("KMF", 0),
    ("KPW", 2),
    ("KRW", 0),
    ("KWD", 3),
    ("KYD", 2),
    ("KZT", 2),
    ("LAK", 2),
    ("LBP", 2),
    ("LKR", 2),
    ("LRD", 2),
    ("LSL", 2),
    ("LYD", 3),
    ("MAD", 2),
    ("MDL", 2),
    ("MGA", 2),
    ("MKD", 2),
    ("MMK", 2),
    ("MNT", 2),
    ("MOP", 2),
    ("MRU", 2),
    ("MUR", 2),
    ("MVR", 2),
    ("MWK", 2),
    ("MXN", 2),
    ("MXV", 2),
    ("MYR", 2),
    ("MZN", 2),
    ("NAD", 2),
    ("NGN", 2),
    ("NIO", 2),
    ("NOK", 2),
    ("NPR", 2),
    ("NZD", 2),
    ("OMR", 3),
    ("PAB", 2),
    ("PEN", 2),
    ("PGK", 2),
    ("PHP", 2),
    ("PKR", 2),
    ("PLN", 2),
    ("PYG", 0),
    ("QAR", 2),
    ("RON", 2),
    ("RSD", 2),
    ("RUB", 2),
    ("RWF", 0),
    ("SAR", 2),
    ("SBD", 2),
    ("SCR", 2),
    ("SDG", 2),
    ("SEK", 2),
    ("SGD", 2),
    ("SHP", 2),
    ("SLE", 2),
    ("SLL", 2),
    ("SOS", 2),
    ("SRD", 2),
    ("SSP", 2),
    ("STN", 2),
    ("SVC", 2),
    ("SYP", 2),
    ("SZL", 2),
    ("THB", 2),
    ("TJS", 2),
    ("TMT", 2),
    ("TND", 3),
    ("TOP", 2),
    ("TRY", 2),
    ("TTD", 2),
    ("TWD", 2),
    ("TZS", 2),
    ("UAH", 2),
    ("UGX", 0),
    ("USD", 2),
    ("USN", 2),
    ("UYI", 0),
    ("UYU", 2),
    ("UYW", 4),
    ("UZS", 2),
    ("VED", 2),
    ("VES", 2),
    ("VND", 0),
    ("VUV", 0),
    ("WST", 2),
    ("XAF", 0),
    ("XAG", 2),
    ("XAU", 2),
    ("XBA", 2),
    ("XBB", 2),
    ("XBC", 2),
    ("XBD", 2),
    ("XCD", 2),
    ("XCG", 2),
    ("XDR", 2),
    ("XOF", 0),
    ("XPD", 2),
    ("XPF", 0),
    ("XPT", 2),
    ("XSU", 2),
    ("XTS", 2),
    ("XUA", 2),
    ("YER", 2),
    ("ZAR", 2),
    ("ZMW", 2),
    ("ZWG", 2),
    ("ZWL", 2),
];

/// Parses an ISO 4217 code: any active code in upper case; KRW/USD/EUR/JPY in any case.
pub fn parse_currency(s: &str) -> Option<[u8; 3]> {
    let up = s.to_ascii_uppercase();
    let b = up.as_bytes();
    if b.len() != 3 {
        return None;
    }
    let legacy = matches!(up.as_str(), "KRW" | "USD" | "EUR" | "JPY");
    if s != up && !legacy {
        return None;
    }
    ISO4217.iter().find(|(c, _)| *c == up).map(|_| [b[0], b[1], b[2]])
}

pub fn currency_minor_units(code: [u8; 3]) -> u8 {
    ISO4217.iter().find(|(c, _)| c.as_bytes() == code).map_or(2, |(_, m)| *m)
}

pub fn currency_str(code: [u8; 3]) -> String {
    String::from_utf8_lossy(&code).into_owned()
}

// (symbol, dims, scale)
const ATOMS: &[(&str, Dims, f64)] = &[
    // mass
    ("kg", [1, 0, 0, 0, 0, 0, 0], 1.0),
    ("g", [1, 0, 0, 0, 0, 0, 0], 1e-3),
    ("mg", [1, 0, 0, 0, 0, 0, 0], 1e-6),
    ("t", [1, 0, 0, 0, 0, 0, 0], 1e3),
    ("lb", [1, 0, 0, 0, 0, 0, 0], 0.453_592_37),
    // length
    ("m", [0, 1, 0, 0, 0, 0, 0], 1.0),
    ("km", [0, 1, 0, 0, 0, 0, 0], 1e3),
    ("cm", [0, 1, 0, 0, 0, 0, 0], 1e-2),
    ("mm", [0, 1, 0, 0, 0, 0, 0], 1e-3),
    ("um", [0, 1, 0, 0, 0, 0, 0], 1e-6),
    ("μm", [0, 1, 0, 0, 0, 0, 0], 1e-6),
    ("nm", [0, 1, 0, 0, 0, 0, 0], 1e-9),
    ("in", [0, 1, 0, 0, 0, 0, 0], 0.0254),
    ("ft", [0, 1, 0, 0, 0, 0, 0], 0.3048),
    ("mi", [0, 1, 0, 0, 0, 0, 0], 1609.344),
    ("au", [0, 1, 0, 0, 0, 0, 0], 1.495_978_707e11),
    ("ly", [0, 1, 0, 0, 0, 0, 0], 9.460_730_472_580_8e15),
    // time
    ("s", [0, 0, 1, 0, 0, 0, 0], 1.0),
    ("ms", [0, 0, 1, 0, 0, 0, 0], 1e-3),
    ("us", [0, 0, 1, 0, 0, 0, 0], 1e-6),
    ("μs", [0, 0, 1, 0, 0, 0, 0], 1e-6),
    ("ns", [0, 0, 1, 0, 0, 0, 0], 1e-9),
    ("min", [0, 0, 1, 0, 0, 0, 0], 60.0),
    ("h", [0, 0, 1, 0, 0, 0, 0], 3600.0),
    ("hr", [0, 0, 1, 0, 0, 0, 0], 3600.0),
    ("day", [0, 0, 1, 0, 0, 0, 0], 86400.0),
    ("yr", [0, 0, 1, 0, 0, 0, 0], 31_557_600.0),
    // temperature, amount, current, luminous intensity
    ("K", [0, 0, 0, 1, 0, 0, 0], 1.0),
    ("mol", [0, 0, 0, 0, 1, 0, 0], 1.0),
    ("mmol", [0, 0, 0, 0, 1, 0, 0], 1e-3),
    ("A", [0, 0, 0, 0, 0, 1, 0], 1.0),
    ("mA", [0, 0, 0, 0, 0, 1, 0], 1e-3),
    ("cd", [0, 0, 0, 0, 0, 0, 1], 1.0),
    // derived
    ("N", [1, 1, -2, 0, 0, 0, 0], 1.0),
    ("kN", [1, 1, -2, 0, 0, 0, 0], 1e3),
    ("J", [1, 2, -2, 0, 0, 0, 0], 1.0),
    ("kJ", [1, 2, -2, 0, 0, 0, 0], 1e3),
    ("MJ", [1, 2, -2, 0, 0, 0, 0], 1e6),
    ("cal", [1, 2, -2, 0, 0, 0, 0], 4.184),
    ("kcal", [1, 2, -2, 0, 0, 0, 0], 4184.0),
    ("eV", [1, 2, -2, 0, 0, 0, 0], 1.602_176_634e-19),
    ("Wh", [1, 2, -2, 0, 0, 0, 0], 3600.0),
    ("kWh", [1, 2, -2, 0, 0, 0, 0], 3.6e6),
    ("W", [1, 2, -3, 0, 0, 0, 0], 1.0),
    ("kW", [1, 2, -3, 0, 0, 0, 0], 1e3),
    ("MW", [1, 2, -3, 0, 0, 0, 0], 1e6),
    ("Pa", [1, -1, -2, 0, 0, 0, 0], 1.0),
    ("kPa", [1, -1, -2, 0, 0, 0, 0], 1e3),
    ("MPa", [1, -1, -2, 0, 0, 0, 0], 1e6),
    ("GPa", [1, -1, -2, 0, 0, 0, 0], 1e9),
    ("bar", [1, -1, -2, 0, 0, 0, 0], 1e5),
    ("atm", [1, -1, -2, 0, 0, 0, 0], 101_325.0),
    ("Hz", [0, 0, -1, 0, 0, 0, 0], 1.0),
    ("kHz", [0, 0, -1, 0, 0, 0, 0], 1e3),
    ("C", [0, 0, 1, 0, 0, 1, 0], 1.0),
    ("V", [1, 2, -3, 0, 0, -1, 0], 1.0),
    ("ohm", [1, 2, -3, 0, 0, -2, 0], 1.0),
    ("Ω", [1, 2, -3, 0, 0, -2, 0], 1.0),
    ("F", [-1, -2, 4, 0, 0, 2, 0], 1.0),
    ("T", [1, 0, -2, 0, 0, -1, 0], 1.0),
    ("L", [0, 3, 0, 0, 0, 0, 0], 1e-3),
    ("mL", [0, 3, 0, 0, 0, 0, 0], 1e-6),
    ("M", [0, -3, 0, 0, 1, 0, 0], 1e3), // mol/L
];

impl Unit {
    pub fn none() -> Unit {
        Unit { scale: 1.0, ..Default::default() }
    }

    fn scale_or_one(&self) -> f64 {
        if self.scale == 0.0 {
            1.0
        } else {
            self.scale
        }
    }

    pub fn currency_unit(code: [u8; 3]) -> Unit {
        Unit { currency: Some(code), currency_exp: 1, scale: 1.0, symbol: currency_str(code), ..Default::default() }
    }

    pub fn is_dimensionless(&self) -> bool {
        self.dims == [0; 7] && self.currency_exp == 0
    }

    pub fn is_empty(&self) -> bool {
        self.is_dimensionless() && self.symbol.is_empty() && self.scale_or_one() == 1.0
    }

    /// A percentage is a way of showing a plain number: the value of `5%` is 0.05.
    pub fn is_percent(&self) -> bool {
        self.is_dimensionless() && self.symbol == "%"
    }

    pub fn is_pure_currency(&self) -> bool {
        self.dims == [0; 7] && self.currency_exp == 1 && self.currency.is_some()
    }

    fn cur(&self) -> Option<[u8; 3]> {
        if self.currency_exp == 0 {
            None
        } else {
            self.currency
        }
    }

    pub fn same_dimensions(&self, o: &Unit) -> bool {
        self.dims == o.dims && self.currency_exp == o.currency_exp && self.cur() == o.cur()
    }

    pub fn compatible_for_add(&self, o: &Unit) -> bool {
        self.same_dimensions(o)
    }

    /// Factor converting a value in `self` into coherent SI (or currency) units.
    pub fn base_factor(&self) -> f64 {
        self.scale_or_one()
    }

    /// Factor converting a value in `self` into `target` units.
    pub fn factor_to(&self, target: &Unit) -> f64 {
        self.scale_or_one() / target.scale_or_one()
    }

    /// Product unit and the numeric factor to apply to the product of the values.
    pub fn multiply(&self, rhs: &Unit) -> Option<(Unit, f64)> {
        self.combine(rhs, 1)
    }

    pub fn divide(&self, rhs: &Unit) -> Option<(Unit, f64)> {
        self.combine(rhs, -1)
    }

    fn combine(&self, rhs: &Unit, sign: i8) -> Option<(Unit, f64)> {
        let (c1, c2) = (self.cur(), rhs.cur());
        if c1.is_some() && c2.is_some() && c1 != c2 {
            return None;
        }
        if rhs.is_dimensionless() {
            let f = if sign > 0 { rhs.scale_or_one() } else { 1.0 / rhs.scale_or_one() };
            return Some((self.clone(), f));
        }
        if self.is_dimensionless() && sign > 0 {
            return Some((rhs.clone(), self.scale_or_one()));
        }
        let mut res = Unit::none();
        for i in 0..7 {
            res.dims[i] = self.dims[i].checked_add(sign.checked_mul(rhs.dims[i])?)?;
        }
        res.currency_exp = self.currency_exp.checked_add(sign.checked_mul(rhs.currency_exp)?)?;
        res.currency = if res.currency_exp == 0 { None } else { c1.or(c2) };
        let factor = if sign > 0 { self.scale_or_one() * rhs.scale_or_one() } else { self.scale_or_one() / rhs.scale_or_one() };
        res.symbol = canonical_symbol(&res);
        Some((res, factor))
    }

    /// Unit raised to an integer power.
    pub fn powi(&self, k: i32) -> Option<(Unit, f64)> {
        if self.is_dimensionless() {
            return Some((Unit::none(), 1.0));
        }
        let mut res = Unit::none();
        for i in 0..7 {
            res.dims[i] = i8::try_from(self.dims[i] as i32 * k).ok()?;
        }
        res.currency_exp = i8::try_from(self.currency_exp as i32 * k).ok()?;
        res.currency = if res.currency_exp == 0 { None } else { self.cur() };
        res.symbol = canonical_symbol(&res);
        Some((res, self.scale_or_one().powi(k)))
    }

    /// Square root of a unit with even exponents (m^2 -> m).
    pub fn sqrt(&self) -> Option<(Unit, f64)> {
        if self.dims.iter().any(|d| d % 2 != 0) || self.currency_exp % 2 != 0 {
            return None;
        }
        let mut res = Unit::none();
        for i in 0..7 {
            res.dims[i] = self.dims[i] / 2;
        }
        res.currency_exp = self.currency_exp / 2;
        res.currency = if res.currency_exp == 0 { None } else { self.cur() };
        res.symbol = canonical_symbol(&res);
        Some((res, self.scale_or_one().sqrt()))
    }

    pub fn parse(text: &str) -> Option<Unit> {
        let s = text.trim();
        if s.is_empty() {
            return Some(Unit::none());
        }
        if s == "%" {
            return Some(Unit { scale: 1.0, symbol: "%".into(), ..Default::default() });
        }
        let mut acc = Unit::none();
        let mut in_denom = false;
        let mut rest = s;
        loop {
            let sep = rest.find(['*', '/', '·']);
            let part = match sep {
                Some(i) => &rest[..i],
                None => rest,
            };
            let atom = parse_atom(part)?;
            let sign: i8 = if in_denom { -1 } else { 1 };
            if acc.currency_exp != 0 && atom.currency_exp != 0 && acc.currency != atom.currency {
                return None;
            }
            for i in 0..7 {
                acc.dims[i] = acc.dims[i].checked_add(sign * atom.dims[i])?;
            }
            acc.currency_exp = acc.currency_exp.checked_add(sign * atom.currency_exp)?;
            if atom.currency_exp != 0 {
                acc.currency = atom.currency;
            }
            acc.scale = if in_denom { acc.scale / atom.scale } else { acc.scale * atom.scale };
            match sep {
                None => break,
                Some(i) => {
                    let ch = rest[i..].chars().next().unwrap_or('*');
                    in_denom = in_denom || ch == '/';
                    rest = &rest[i + ch.len_utf8()..];
                }
            }
        }
        if acc.currency_exp == 0 {
            acc.currency = None;
        }
        acc.symbol = s.to_string();
        Some(acc)
    }
}

fn parse_atom(tok: &str) -> Option<Unit> {
    let tok = tok.trim();
    if tok.is_empty() || tok == "1" {
        return Some(Unit::none());
    }
    let (base, exp) = match tok.find('^') {
        Some(i) => {
            let e: i32 = tok[i + 1..].trim().parse().ok()?;
            if !(-4..=4).contains(&e) {
                return None;
            }
            (&tok[..i], e)
        }
        None => {
            // trailing superscripts m² m³
            if let Some(b) = tok.strip_suffix('²') {
                (b, 2)
            } else if let Some(b) = tok.strip_suffix('³') {
                (b, 3)
            } else {
                (tok, 1)
            }
        }
    };
    if let Some((_, dims, scale)) = ATOMS.iter().find(|(s, _, _)| *s == base) {
        let mut d = [0i8; 7];
        for i in 0..7 {
            d[i] = i8::try_from(dims[i] as i32 * exp).ok()?;
        }
        return Some(Unit { dims: d, scale: scale.powi(exp), symbol: base.to_string(), ..Default::default() });
    }
    if base == "%" {
        return Some(Unit { scale: 0.01f64.powi(exp), symbol: "%".into(), ..Default::default() });
    }
    let code = parse_currency(base)?;
    Some(Unit { currency: Some(code), currency_exp: exp as i8, scale: 1.0, symbol: currency_str(code), ..Default::default() })
}

fn canonical_symbol(u: &Unit) -> String {
    if u.is_dimensionless() {
        return u.symbol.clone();
    }
    // Recognize common derived units
    if u.cur().is_none() {
        for name in ["N", "J", "W", "Pa", "V", "C", "ohm", "Hz"] {
            if let Some((_, d, _)) = ATOMS.iter().find(|(s, _, _)| *s == name) {
                if *d == u.dims {
                    return name.to_string();
                }
            }
        }
    }
    let mut num = Vec::new();
    let mut den = Vec::new();
    let mut push = |name: &str, e: i8| {
        if e == 0 {
            return;
        }
        let a = e.unsigned_abs();
        let part = if a > 1 { format!("{name}^{a}") } else { name.to_string() };
        if e > 0 {
            num.push(part);
        } else {
            den.push(part);
        }
    };
    if let Some(c) = u.cur() {
        push(&currency_str(c), u.currency_exp);
    }
    for (i, n) in NAMES.iter().enumerate() {
        push(n, u.dims[i]);
    }
    match (num.is_empty(), den.is_empty()) {
        (true, true) => String::new(),
        (false, true) => num.join("*"),
        (true, false) => format!("1/{}", den.join("*")),
        (false, false) => format!("{}/{}", num.join("*"), den.join("*")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_convert() {
        let kmh = Unit::parse("km/h").unwrap();
        let ms = Unit::parse("m/s").unwrap();
        assert!(kmh.compatible_for_add(&ms));
        assert!((kmh.factor_to(&ms) - 1.0 / 3.6).abs() < 1e-15);
        let n = Unit::parse("kg*m/s^2").unwrap();
        assert_eq!(n.dims, [1, 1, -2, 0, 0, 0, 0]);
        let w = Unit::parse("W/m*K").unwrap();
        assert_eq!(w.dims, [1, 1, -3, -1, 0, 0, 0]);
        assert!(Unit::parse("USD/h").unwrap().currency.is_some());
        assert!(Unit::parse("usd").is_some());
        assert!(Unit::parse("chf").is_none());
        assert!(Unit::parse("CHF").is_some());
        assert!(Unit::parse("USD*EUR").is_none());
        assert!(Unit::parse("furlong").is_none());
        assert!(Unit::parse("m²").unwrap().dims[1] == 2);
    }

    #[test]
    fn multiply_divide() {
        let n = Unit::parse("N").unwrap();
        let m = Unit::parse("m").unwrap();
        let (j, f) = n.multiply(&m).unwrap();
        assert_eq!(j.symbol, "J");
        assert_eq!(f, 1.0);
        let km = Unit::parse("km").unwrap();
        let h = Unit::parse("h").unwrap();
        let (v, f) = km.divide(&h).unwrap();
        assert_eq!(v.symbol, "m/s");
        assert!((f - 1000.0 / 3600.0).abs() < 1e-15);
        let usd = Unit::parse("USD").unwrap();
        let eur = Unit::parse("EUR").unwrap();
        assert!(usd.multiply(&eur).is_none());
        let (sq, _) = m.powi(2).unwrap();
        assert_eq!(sq.symbol, "m^2");
    }
}
