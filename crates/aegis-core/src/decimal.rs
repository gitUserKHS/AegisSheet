//! Exact fixed-scale decimal: a sign and a 128-bit magnitude counted in units of 10^-9.
//! `0.1 + 0.2 == 0.3` exactly. Multiplication and division round half away from zero at the
//! ninth fractional digit (the same rule as the C++ engine this replaces).

use std::cmp::Ordering;
use std::fmt;

pub const SCALE: u128 = 1_000_000_000;
pub const FRACTION_DIGITS: usize = 9;

#[derive(Clone, Copy, Default, Eq)]
pub struct Decimal128 {
    mag: u128,
    neg: bool,
}

impl std::hash::Hash for Decimal128 {
    /// Consistent with `eq`: -0 and +0 hash alike.
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.mag.hash(h);
        (self.neg && self.mag != 0).hash(h);
    }
}

impl PartialEq for Decimal128 {
    fn eq(&self, other: &Self) -> bool {
        self.mag == other.mag && (self.neg == other.neg || self.mag == 0)
    }
}

impl fmt::Debug for Decimal128 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Decimal128({self})")
    }
}

impl fmt::Display for Decimal128 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mag == 0 {
            return write!(f, "0");
        }
        let int = self.mag / SCALE;
        let frac = self.mag % SCALE;
        if self.neg {
            write!(f, "-")?;
        }
        write!(f, "{int}")?;
        if frac != 0 {
            let s = format!("{frac:09}");
            write!(f, ".{}", s.trim_end_matches('0'))?;
        }
        Ok(())
    }
}

// --- 256-bit helpers --------------------------------------------------------------------------

type U256 = [u64; 4]; // little-endian limbs

fn mul_128(a: u128, b: u128) -> U256 {
    let al = [a as u64, (a >> 64) as u64];
    let bl = [b as u64, (b >> 64) as u64];
    let mut out = [0u64; 4];
    for i in 0..2 {
        let mut carry: u128 = 0;
        for j in 0..2 {
            let cur = out[i + j] as u128 + (al[i] as u128) * (bl[j] as u128) + carry;
            out[i + j] = cur as u64;
            carry = cur >> 64;
        }
        let mut k = i + 2;
        while carry != 0 && k < 4 {
            let cur = out[k] as u128 + carry;
            out[k] = cur as u64;
            carry = cur >> 64;
            k += 1;
        }
    }
    out
}

fn add_small(a: &mut U256, mut v: u64) {
    for limb in a.iter_mut() {
        let (s, c) = limb.overflowing_add(v);
        *limb = s;
        if !c {
            return;
        }
        v = 1;
    }
}

/// (quotient, remainder) of a 256-bit value divided by a 128-bit divisor (shift-subtract).
fn divmod_256(n: U256, d: u128) -> (U256, u128) {
    if d >> 64 == 0 && d != 0 {
        // fast path: 64-bit divisor
        let d64 = d as u64;
        let mut q = [0u64; 4];
        let mut rem: u128 = 0;
        for i in (0..4).rev() {
            let cur = (rem << 64) | n[i] as u128;
            q[i] = (cur / d64 as u128) as u64;
            rem = cur % d64 as u128;
        }
        return (q, rem);
    }
    let mut q = [0u64; 4];
    let mut rem: u128 = 0;
    for bit in (0..256).rev() {
        let top = rem >> 127;
        rem = (rem << 1) | ((n[bit / 64] >> (bit % 64)) & 1) as u128;
        if top != 0 || rem >= d {
            rem = rem.wrapping_sub(d);
            q[bit / 64] |= 1 << (bit % 64);
        }
    }
    (q, rem)
}

fn fits_128(v: &U256) -> Option<u128> {
    if v[2] == 0 && v[3] == 0 {
        Some(v[0] as u128 | (v[1] as u128) << 64)
    } else {
        None
    }
}

impl Decimal128 {
    pub const ZERO: Decimal128 = Decimal128 { mag: 0, neg: false };
    pub const ONE: Decimal128 = Decimal128 { mag: SCALE, neg: false };

    /// From raw scaled units (value = raw / 10^9).
    pub const fn from_raw(mag: u128, neg: bool) -> Decimal128 {
        Decimal128 { mag, neg: neg && mag != 0 }
    }

    pub fn raw(&self) -> (u128, bool) {
        (self.mag, self.neg)
    }

    pub fn is_zero(&self) -> bool {
        self.mag == 0
    }

    pub fn is_negative(&self) -> bool {
        self.neg && self.mag != 0
    }

    pub fn from_i64(v: i64) -> Decimal128 {
        Decimal128::from_raw(v.unsigned_abs() as u128 * SCALE, v < 0)
    }

    /// Whole-number value when the decimal has no fractional part and fits i64.
    pub fn to_i64_exact(&self) -> Option<i64> {
        if !self.mag.is_multiple_of(SCALE) {
            return None;
        }
        let w = self.mag / SCALE;
        if self.neg {
            if w <= i64::MAX as u128 + 1 {
                Some((w as i128).wrapping_neg() as i64)
            } else {
                None
            }
        } else if w <= i64::MAX as u128 {
            Some(w as i64)
        } else {
            None
        }
    }

    /// Strict parse: `[+-]digits[.digits]`. More than nine fraction digits round half up.
    pub fn parse(text: &str) -> Option<Decimal128> {
        let s = text.trim();
        let (neg, s) = match s.as_bytes().first()? {
            b'-' => (true, &s[1..]),
            b'+' => (false, &s[1..]),
            _ => (false, s),
        };
        let (int, frac) = match s.find('.') {
            Some(i) => (&s[..i], &s[i + 1..]),
            None => (s, ""),
        };
        if int.is_empty() && frac.is_empty() {
            return None;
        }
        if !int.bytes().all(|c| c.is_ascii_digit()) || !frac.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let mut mag: u128 = 0;
        for c in int.bytes() {
            mag = mag.checked_mul(10)?.checked_add((c - b'0') as u128)?;
        }
        mag = mag.checked_mul(SCALE)?;
        let mut f: u128 = 0;
        let fb = frac.as_bytes();
        for k in 0..FRACTION_DIGITS {
            f = f * 10 + fb.get(k).map_or(0, |c| (c - b'0') as u128);
        }
        if fb.len() > FRACTION_DIGITS && fb[FRACTION_DIGITS] >= b'5' {
            f += 1;
        }
        mag = mag.checked_add(f)?;
        Some(Decimal128::from_raw(mag, neg))
    }

    /// From a double through its 9-digit fixed representation (|v| <= 1e27).
    pub fn from_f64(v: f64) -> Option<Decimal128> {
        if !v.is_finite() || v.abs() > 1e27 {
            return None;
        }
        Decimal128::parse(&format!("{v:.9}"))
    }

    pub fn to_f64(&self) -> f64 {
        let int = (self.mag / SCALE) as f64;
        let frac = (self.mag % SCALE) as f64 / SCALE as f64;
        let v = int + frac;
        if self.neg {
            -v
        } else {
            v
        }
    }

    pub fn abs(&self) -> Decimal128 {
        Decimal128::from_raw(self.mag, false)
    }

    pub fn neg(&self) -> Decimal128 {
        Decimal128::from_raw(self.mag, !self.neg)
    }

    pub fn checked_add(&self, rhs: &Decimal128) -> Option<Decimal128> {
        if self.neg == rhs.neg || self.mag == 0 || rhs.mag == 0 {
            if self.mag == 0 {
                return Some(*rhs);
            }
            if rhs.mag == 0 {
                return Some(*self);
            }
            return Some(Decimal128::from_raw(self.mag.checked_add(rhs.mag)?, self.neg));
        }
        Some(if self.mag >= rhs.mag { Decimal128::from_raw(self.mag - rhs.mag, self.neg) } else { Decimal128::from_raw(rhs.mag - self.mag, rhs.neg) })
    }

    pub fn checked_sub(&self, rhs: &Decimal128) -> Option<Decimal128> {
        self.checked_add(&rhs.neg())
    }

    pub fn checked_mul(&self, rhs: &Decimal128) -> Option<Decimal128> {
        if self.mag == 0 || rhs.mag == 0 {
            return Some(Decimal128::ZERO);
        }
        let mut p = mul_128(self.mag, rhs.mag);
        add_small(&mut p, (SCALE / 2) as u64);
        let (q, _) = divmod_256(p, SCALE);
        Some(Decimal128::from_raw(fits_128(&q)?, self.neg != rhs.neg))
    }

    /// The product as long as nine fraction digits lose nothing of it that a double would keep: a small
    /// product such as 0.000001 × 0.000001 is `None`.
    pub fn mul_exact(&self, rhs: &Decimal128) -> Option<Decimal128> {
        let product = self.checked_mul(rhs)?;
        let (_, rem) = divmod_256(mul_128(self.mag, rhs.mag), SCALE);
        (rem == 0 || product.mag >= 1_000_000 * SCALE).then_some(product)
    }

    /// The quotient when nine fraction digits hold all of it.
    pub fn div_exact(&self, rhs: &Decimal128) -> Option<Decimal128> {
        if rhs.mag == 0 {
            return None;
        }
        let (q, rem) = divmod_256(mul_128(self.mag, SCALE), rhs.mag);
        (rem == 0).then_some(())?;
        Some(Decimal128::from_raw(fits_128(&q)?, self.neg != rhs.neg))
    }

    /// Quotient rounded half up at the ninth digit; `None` for division by zero or overflow.
    pub fn checked_div(&self, rhs: &Decimal128) -> Option<Decimal128> {
        if rhs.mag == 0 {
            return None;
        }
        if self.mag == 0 {
            return Some(Decimal128::ZERO);
        }
        let n = mul_128(self.mag, SCALE);
        let (mut q, rem) = divmod_256(n, rhs.mag);
        // 2*rem >= d  (without overflow)
        if rem >= rhs.mag - rem {
            add_small(&mut q, 1);
        }
        Some(Decimal128::from_raw(fits_128(&q)?, self.neg != rhs.neg))
    }

    /// True when `self / rhs` is exact at nine fraction digits.
    pub fn divides_exactly(&self, rhs: &Decimal128) -> bool {
        self.div_exact(rhs).is_some()
    }

    /// `round_dp` with halves going to the even digit.
    pub fn round_even(&self, digits: i32) -> Option<Decimal128> {
        let up = self.round_dp(digits)?;
        let shift = FRACTION_DIGITS as i32 - digits;
        if !(1..=38).contains(&shift) {
            return Some(up);
        }
        let unit = 10u128.pow(shift as u32);
        let odd = up.mag / unit % 2 == 1;
        let half = self.mag % unit * 2 == unit;
        Some(if odd && half { Decimal128::from_raw(up.mag - unit, up.neg) } else { up })
    }

    /// Rounds half away from zero to `digits` fraction digits (negative digits round to tens...).
    pub fn round_dp(&self, digits: i32) -> Option<Decimal128> {
        if digits >= FRACTION_DIGITS as i32 {
            return Some(*self);
        }
        let shift = FRACTION_DIGITS as i32 - digits;
        if shift > 38 {
            return Some(Decimal128::ZERO);
        }
        let unit = 10u128.checked_pow(shift as u32)?;
        let q = self.mag / unit;
        let r = self.mag % unit;
        let q = if r * 2 >= unit { q + 1 } else { q };
        Some(Decimal128::from_raw(q.checked_mul(unit)?, self.neg))
    }

    pub fn trunc_dp(&self, digits: i32) -> Decimal128 {
        if digits >= FRACTION_DIGITS as i32 {
            return *self;
        }
        let shift = (FRACTION_DIGITS as i32 - digits).min(38) as u32;
        let unit = 10u128.pow(shift);
        Decimal128::from_raw(self.mag / unit * unit, self.neg)
    }
}

impl PartialOrd for Decimal128 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Decimal128 {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.is_negative(), other.is_negative()) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => self.mag.cmp(&other.mag),
            (true, true) => other.mag.cmp(&self.mag),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Decimal128 {
        Decimal128::parse(s).unwrap()
    }

    #[test]
    fn exact_arithmetic() {
        assert_eq!(d("0.1").checked_add(&d("0.2")).unwrap(), d("0.3"));
        assert_eq!(d("19.99").checked_mul(&d("3")).unwrap().to_string(), "59.97");
        assert_eq!(d("-1.5").checked_add(&d("1.5")).unwrap(), Decimal128::ZERO);
        assert_eq!(d("10").checked_div(&d("4")).unwrap().to_string(), "2.5");
        assert_eq!(d("1").checked_div(&d("3")).unwrap().to_string(), "0.333333333");
        assert_eq!(d("2").checked_div(&d("3")).unwrap().to_string(), "0.666666667");
        assert!(d("1").checked_div(&Decimal128::ZERO).is_none());
        assert!(!d("100").divides_exactly(&d("3")));
        assert!(d("19.99").divides_exactly(&d("2")));
        assert_eq!(d("-0.000000001").to_string(), "-0.000000001");
        assert_eq!(d("1.0000000005").to_string(), "1.000000001");
        assert!(d("-2") < d("1") && d("-2") < d("-1"));
        assert_eq!(d("123456789012345678901234.5").checked_mul(&d("1000")).unwrap().to_string(), "123456789012345678901234500");
        assert!(d("300000000000000000000000000").checked_mul(&d("10")).is_some());
        assert!(Decimal128::parse("1e5").is_none());
        assert!(Decimal128::parse("1.2.3").is_none());
        assert_eq!(d("2.345").round_dp(2).unwrap().to_string(), "2.35");
        assert_eq!(d("-2.345").round_dp(2).unwrap().to_string(), "-2.35");
        assert_eq!(d("1234").round_dp(-2).unwrap().to_string(), "1200");
        assert_eq!(Decimal128::from_f64(0.1).unwrap(), d("0.1"));
        assert_eq!(d("-7").to_i64_exact(), Some(-7));
        assert!((d("3.25").to_f64() - 3.25).abs() < 1e-15);
    }

    #[test]
    fn huge_division() {
        let big = d("99999999999999999999999999999");
        let q = big.checked_div(&d("0.5")).unwrap();
        assert_eq!(q.to_string(), "199999999999999999999999999998");
        let q = big.checked_div(&d("12345678901234567.123456789")).unwrap();
        assert!((q.to_f64() - 99999999999999999999999999999.0 / 12345678901234567.123456789).abs() / q.to_f64() < 1e-12);
    }
}
