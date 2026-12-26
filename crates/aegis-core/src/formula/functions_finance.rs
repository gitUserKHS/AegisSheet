//! Excel's bond, discount, bill and depreciation functions. The day counts, including Excel's own
//! turns at month ends, were matched against Excel's answers (`tests/data/excel_answers.txt`).

use super::eval::{to_date, to_number, Evaluator, R};
use super::functions_more::{at, days360, flag, need, num, opt, year_frac, Num};
use super::parser::Expr;
use crate::date::{days_in_month, is_leap, IsoDate};
use crate::value::{ErrorCode, Value};

/// Name, fewest and most arguments (parameter hints are in `signatures.rs`).
pub const SPECS: &[(&str, usize, usize)] = &[
    ("ACCRINT", 6, 8),
    ("ACCRINTM", 4, 5),
    ("AMORDEGRC", 6, 7),
    ("AMORLINC", 6, 7),
    ("COUPDAYBS", 3, 4),
    ("COUPDAYS", 3, 4),
    ("COUPDAYSNC", 3, 4),
    ("COUPNCD", 3, 4),
    ("COUPNUM", 3, 4),
    ("COUPPCD", 3, 4),
    ("DISC", 4, 5),
    ("DOLLARDE", 2, 2),
    ("DOLLARFR", 2, 2),
    ("DURATION", 5, 6),
    ("INTRATE", 4, 5),
    ("MDURATION", 5, 6),
    ("ODDFPRICE", 8, 9),
    ("ODDFYIELD", 8, 9),
    ("ODDLPRICE", 7, 8),
    ("ODDLYIELD", 7, 8),
    ("PRICE", 6, 7),
    ("PRICEDISC", 4, 5),
    ("PRICEMAT", 5, 6),
    ("RECEIVED", 4, 5),
    ("TBILLEQ", 3, 3),
    ("TBILLPRICE", 3, 3),
    ("TBILLYIELD", 3, 3),
    ("VDB", 5, 7),
    ("YIELD", 6, 7),
    ("YIELDDISC", 4, 5),
    ("YIELDMAT", 5, 6),
];

pub fn call(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    let &(_, min, max) = SPECS.iter().find(|s| s.0 == name)?;
    if a.len() < min || a.len() > max {
        return Some(Value::err(ErrorCode::Value));
    }
    Some(ev.lift(a, &|v| match v.iter().find_map(Value::error) {
        Some(e) => Err(e),
        None => finance(name, v),
    }))
}

/// The functions Excel took over from its Analysis ToolPak: all of these but VDB.
pub(super) fn is_analysis(name: &str) -> bool {
    name != "VDB" && SPECS.iter().any(|s| s.0 == name)
}

fn day(v: &[Value], i: usize) -> Result<IsoDate, ErrorCode> {
    to_date(v.get(i).ok_or(ErrorCode::Value)?).map(|d| d.date_only())
}

/// A choice given as a number: coupons a year (1, 2, 4) or a day count basis (0 to 4).
fn choice(x: f64, allowed: &[i64]) -> Result<i64, ErrorCode> {
    let n = x.floor() as i64;
    need(allowed.contains(&n))?;
    Ok(n)
}

fn basis(v: &[Value], i: usize) -> Result<i64, ErrorCode> {
    choice(opt(v, i, 0.0)?, &[0, 1, 2, 3, 4])
}

fn last_day(d: &IsoDate) -> bool {
    d.day == days_in_month(i64::from(d.year), d.month)
}

/// `d` moved by months; `to_end` puts it on the last day of the month.
fn months(d: &IsoDate, by: i64, to_end: bool) -> IsoDate {
    let t = i64::from(d.year) * 12 + i64::from(d.month) - 1 + by;
    let (y, m) = (t.div_euclid(12), t.rem_euclid(12) as u8 + 1);
    let last = days_in_month(y, m);
    IsoDate::ymd(y as i32, m, if to_end { last } else { d.day.min(last) })
}

fn actual(s: &IsoDate, e: &IsoDate) -> f64 {
    s.days_until(e) as f64
}

fn thirty(s: &IsoDate, e: &IsoDate, b: i64) -> f64 {
    if b == 4 {
        days360(*s, *e, true) as f64
    } else {
        // a period of the basis-0 kind, as YEARFRAC counts it
        let sign = if s <= e { 1.0 } else { -1.0 };
        let (x, y) = if s <= e { (s, e) } else { (e, s) };
        sign * (year_frac(*x, *y, 0).unwrap_or(0.0) * 360.0).round()
    }
}

fn days(s: &IsoDate, e: &IsoDate, b: i64) -> f64 {
    if b == 0 || b == 4 {
        thirty(s, e, b)
    } else {
        actual(s, e)
    }
}

/// Days of a whole coupon period.
fn period(s: &IsoDate, e: &IsoDate, freq: f64, b: i64) -> f64 {
    match b {
        1 => actual(s, e),
        3 => 365.0 / freq,
        _ => 360.0 / freq,
    }
}

/// Days of a 30/360 year; after the end of February the 31st stays the 31st.
pub(super) fn accrued_360(s: &IsoDate, e: &IsoDate) -> f64 {
    let feb_end = |d: &IsoDate| d.month == 2 && last_day(d);
    let (mut d1, mut d2) = (i64::from(s.day), i64::from(e.day));
    if (d2 == 31 && d1 >= 30) || (feb_end(s) && feb_end(e)) {
        d2 = 30;
    }
    if d1 == 31 || feb_end(s) {
        d1 = 30;
    }
    ((i64::from(e.year) - i64::from(s.year)) * 360 + (i64::from(e.month) - i64::from(s.month)) * 30 + d2 - d1) as f64
}

struct Coupon {
    /// the coupon dates around the settlement
    before: IsoDate,
    after: IsoDate,
    /// coupons still to be paid
    count: f64,
    settle: IsoDate,
    freq: f64,
    basis: i64,
}

impl Coupon {
    /// Reads settlement, maturity and the frequency and basis at `f` and `f + 1`.
    fn read(v: &[Value], f: usize) -> Result<Coupon, ErrorCode> {
        let (settle, maturity) = (day(v, 0)?, day(v, 1)?);
        let freq = choice(at(v, f)?, &[1, 2, 4])?;
        let basis = basis(v, f + 1)?;
        need(settle < maturity && settle.year >= 1900)?;
        let (step, end) = (12 / freq, last_day(&maturity));
        // straight to the right neighbourhood, then to the last coupon not after the settlement
        let apart = (i64::from(maturity.year) - i64::from(settle.year)) * 12 + i64::from(maturity.month) - i64::from(settle.month);
        let mut k = (apart / step - 1).max(1);
        while months(&maturity, -k * step, end) > settle {
            k += 1;
        }
        Ok(Coupon {
            before: months(&maturity, -k * step, end),
            after: months(&maturity, (1 - k) * step, end),
            count: k as f64,
            settle,
            freq: freq as f64,
            basis,
        })
    }

    fn days(&self) -> f64 {
        period(&self.before, &self.after, self.freq, self.basis)
    }

    /// COUPDAYS counts to the same day of the month, not to its end.
    fn shown_days(&self) -> f64 {
        if self.basis == 1 {
            actual(&self.before, &months(&self.before, 12 / self.freq as i64, false))
        } else {
            self.days()
        }
    }

    fn accrued(&self) -> f64 {
        let (s, e) = (&self.before, &self.settle);
        if self.basis == 0 {
            accrued_360(s, e)
        } else {
            days(s, e, self.basis)
        }
    }

    fn to_next(&self) -> f64 {
        if self.basis == 0 {
            self.days() - self.accrued()
        } else {
            days(&self.settle, &self.after, self.basis)
        }
    }

    /// Price for a yield, both for 100 of face value.
    fn price(&self, rate: f64, yld: f64, redemption: f64) -> f64 {
        let (e, a) = (self.days(), self.accrued());
        let w = (e - a) / e;
        let c = 100.0 * rate / self.freq;
        if self.count <= 1.0 {
            return (redemption + c) / (1.0 + w * yld / self.freq) - a / e * c;
        }
        let g = 1.0 + yld / self.freq;
        redemption / g.powf(self.count - 1.0 + w) + c * self.annuity(g, w) - c * a / e
    }

    /// Present value of one paid at every remaining coupon date.
    fn annuity(&self, g: f64, w: f64) -> f64 {
        (0..self.count as u64).map(|k| g.powf(-(k as f64 + w))).sum()
    }

    fn yield_of(&self, rate: f64, price: f64, redemption: f64) -> Num {
        let c = rate / self.freq;
        if self.count <= 1.0 {
            let e = if matches!(self.basis, 1..=3) { actual(&self.before, &self.after) } else { self.days() };
            let paid = price / 100.0 + self.accrued() / e * c;
            return Ok(
                (redemption / 100.0 + c - paid) / paid * self.freq * e / if self.basis == 0 { accrued_360(&self.settle, &self.after) } else { self.to_next() }
            );
        }
        solve_yield(|y| self.price(rate, y, redemption) - price, self.freq)
    }

    /// Macaulay duration in years.
    fn duration(&self, rate: f64, yld: f64) -> f64 {
        let w = (self.days() - self.accrued()) / self.days();
        let (c, g) = (100.0 * rate / self.freq, 1.0 + yld / self.freq);
        let last = self.count - 1.0 + w;
        let face = 100.0 * g.powf(-last);
        let timed: f64 = (0..self.count as u64).map(|k| k as f64 + w).map(|t| t * c * g.powf(-t)).sum();
        (timed + last * face) / (c * self.annuity(g, w) + face) / self.freq
    }
}

/// The yield at which `f`, a price less the wanted one, is zero: the price falls as the yield rises.
fn solve_yield(f: impl Fn(f64) -> f64, freq: f64) -> Num {
    let mut lo = -freq * 0.999_999;
    let mut hi = 1.0;
    while f(hi) > 0.0 {
        hi *= 2.0;
        need(hi < 1e9)?;
    }
    if !f(lo).is_finite() {
        lo = -freq * 0.99;
    }
    need(f(lo) > 0.0)?;
    super::math::brent(f, lo, hi, 1e-15).map_err(|_| ErrorCode::Num)
}

/// ODDFPRICE and ODDFYIELD: a bond whose first period is shorter or longer than the others.
fn odd_first(v: &[Value], to_yield: bool) -> Num {
    let (settle, maturity, issue, first) = (day(v, 0)?, day(v, 1)?, day(v, 2)?, day(v, 3)?);
    let (rate, x, redemption) = (at(v, 4)?, at(v, 5)?, at(v, 6)?);
    let freq = choice(at(v, 7)?, &[1, 2, 4])?;
    let b = basis(v, 8)?;
    need(issue < settle && settle < first && first < maturity && rate >= 0.0 && redemption > 0.0)?;
    need(if to_yield { x > 0.0 } else { x >= 0.0 })?;
    let (step, f) = (12 / freq, freq as f64);
    // the first coupon has to be one of the dates counted back from the maturity
    let mut count = 0;
    while months(&maturity, -count * step, last_day(&maturity)) > first {
        count += 1;
    }
    need(months(&maturity, -count * step, last_day(&maturity)) == first)?;
    let quasi = |k: i64| months(&first, -k * step, false);
    let before = quasi(1);
    // a whole first period is not odd; Excel refuses it
    need(issue != before)?;
    // the first coupon and the interest accrued, in periods, and the periods until it is paid
    let (mut coupon, mut accrued, mut wait) = (0.0, 0.0, 0.0);
    if issue > before {
        let whole = period(&before, &first, f, b);
        coupon = days(&issue, &first, b) / whole;
        accrued = days(&issue, &settle, b) / whole;
        wait = days(&settle, &first, b) / whole;
    } else {
        for k in 1.. {
            let (s, e) = (quasi(k), quasi(k - 1));
            let whole = period(&s, &e, f, b);
            coupon += if issue <= s { 1.0 } else { days(&issue, &e, b) / whole };
            let from = s.max(issue);
            if settle > from {
                accrued += days(&from, &settle.min(e), b) / whole;
            }
            if s <= settle && settle < e {
                wait = days(&settle, &e, b) / whole + (k - 1) as f64;
            }
            if s <= issue {
                break;
            }
        }
        // Excel waits one period more when the first coupon is paid at the end of a month
        if last_day(&first) {
            wait += 1.0;
        }
    }
    let c = 100.0 * rate / f;
    let price = |y: f64| {
        let g = 1.0 + y / f;
        let regular: f64 = (1..=count).map(|k| g.powf(-(k as f64 + wait))).sum();
        redemption * g.powf(-(count as f64 + wait)) + c * coupon * g.powf(-wait) + c * regular - c * accrued
    };
    if to_yield {
        solve_yield(|y| price(y) - x, f)
    } else {
        Ok(price(x))
    }
}

/// ODDLPRICE and ODDLYIELD: a bond bought after its last regular coupon.
fn odd_last(v: &[Value], to_yield: bool) -> Num {
    let (settle, maturity, last) = (day(v, 0)?, day(v, 1)?, day(v, 2)?);
    let (rate, x, redemption) = (at(v, 3)?, at(v, 4)?, at(v, 5)?);
    let freq = choice(at(v, 6)?, &[1, 2, 4])?;
    let b = basis(v, 7)?;
    need(last < settle && settle < maturity && rate >= 0.0 && redemption > 0.0)?;
    need(if to_yield { x > 0.0 } else { x >= 0.0 })?;
    let (step, f) = (12 / freq, freq as f64);
    // in periods: the last coupon, the interest accrued and the time to the maturity
    let (mut coupon, mut accrued, mut wait) = (0.0, 0.0, 0.0);
    for k in 0.. {
        let (s, e) = (months(&last, k * step, false), months(&last, (k + 1) * step, false));
        if s >= maturity {
            break;
        }
        // the actual length also in the bases with years of 360 and 365 days
        let whole = if matches!(b, 1..=3) { actual(&s, &e) } else { period(&s, &e, f, b) };
        let end = e.min(maturity);
        coupon += days(&s, &end, b) / whole;
        if settle > s {
            accrued += days(&s, &settle.min(end), b) / whole;
        }
        if settle < end {
            wait += days(&s.max(settle), &end, b) / whole;
        }
    }
    let c = 100.0 * rate / f;
    Ok(if to_yield { ((redemption + coupon * c) / (x + accrued * c) - 1.0) * f / wait } else { (redemption + coupon * c) / (1.0 + wait * x / f) - accrued * c })
}

/// Interest of a bond bought at its issue, up to the settlement, by whole coupon periods counted
/// from the first interest date.
fn accrint(v: &[Value]) -> Num {
    let (issue, first, settle) = (day(v, 0)?, day(v, 1)?, day(v, 2)?);
    let (rate, par) = (at(v, 3)?, opt(v, 4, 1000.0)?);
    let freq = choice(at(v, 5)?, &[1, 2, 4])?;
    let b = basis(v, 6)?;
    let whole = flag(v, 7, true)?;
    need(rate > 0.0 && par > 0.0 && issue < settle)?;
    let (step, end, f) = (12 / freq, last_day(&first), freq as f64);
    let coupon = |k: i64| months(&first, k * step, end);
    let base = coupon(-1);
    // the length of a period with a part before it; the other ones are a full 360 / f in basis 4
    let length = |s: &IsoDate, e: &IsoDate| if b == 4 { days(s, e, b) } else { period(s, e, f, b) };
    let one = period(&base, &first, f, b);
    // from a date before or after, counted straight
    let spell = |s: &IsoDate, e: &IsoDate| if b == 0 { accrued_360(s, e) } else { days(s, e, b) };
    let from = |s: &IsoDate| {
        if b == 0 && *s <= settle {
            accrued_360(s, &settle)
        } else if b == 0 || b == 4 {
            days360_signed(s, &settle, b)
        } else {
            actual(s, &settle)
        }
    };
    let start = issue.max(base);
    let mut k = -1;
    let mut parts = 0.0;
    while coupon(k) > issue {
        let (p, n) = (coupon(k - 1), coupon(k));
        parts += if p >= issue { 1.0 } else { spell(&issue, &n) / length(&p, &n) };
        k -= 1;
    }
    let share = if !whole {
        // Excel counts from the last but one of the coupon dates between issue and first interest,
        // reckoned from the issue; 30E/360 knows no last day of February
        let (mut n, issued_last) = (0, last_day(&issue) && (b != 4 || issue.month != 2));
        while months(&issue, (n + 1) * step, issued_last) <= first {
            n += 1;
        }
        from(&months(&issue, (n - 1).max(0) * step, issued_last)) / one
    } else if settle <= first {
        parts + from(&start) / one
    } else {
        let mut k = 0;
        parts += if issue > first {
            // the coupon dates go on until one is after the issue
            while coupon(k) < issue {
                k += 1;
            }
            if coupon(k) >= settle {
                return Ok(par * rate / f * from(&issue) / one);
            }
            if coupon(k) == issue {
                0.0
            } else {
                spell(&issue, &coupon(k)) / length(&coupon(k - 1), &coupon(k))
            }
        } else if start == base {
            1.0
        } else {
            spell(&start, &first) / length(&base, &first)
        };
        // a period that ends on the settlement day is counted by its days, not as a whole
        while coupon(k + 1) < settle {
            parts += 1.0;
            k += 1;
        }
        parts + spell(&coupon(k), &settle) / one
    };
    Ok(par * rate / f * share)
}

fn days360_signed(s: &IsoDate, e: &IsoDate, b: i64) -> f64 {
    if b == 4 || s <= e {
        return thirty(s, e, b);
    }
    let (mut d1, mut d2) = (i64::from(s.day), i64::from(e.day));
    if d2 == 31 && d1 >= 30 {
        d2 = 30;
    }
    if d1 == 31 || (s.month == 2 && last_day(s)) {
        d1 = 30;
    }
    ((i64::from(e.year) - i64::from(s.year)) * 360 + (i64::from(e.month) - i64::from(s.month)) * 30 + d2 - d1) as f64
}

/// Years from issue to maturity, settlement to maturity and issue to settlement of a security that
/// pays its interest at maturity.
fn spans(issue: IsoDate, settle: IsoDate, maturity: IsoDate, b: i64) -> Result<(f64, f64, f64), ErrorCode> {
    let held = year_frac(issue, settle, b)?;
    if b == 1 {
        // one length of the year for all three: that of the time already gone
        let year = if held > 0.0 { actual(&issue, &settle) / held } else { 365.0 };
        return Ok((actual(&issue, &maturity) / year, actual(&settle, &maturity) / year, held));
    }
    let all = year_frac(issue, maturity, b)?;
    Ok((all, if b == 0 { all - held } else { year_frac(settle, maturity, b)? }, held))
}

/// Settlement and maturity, the years between them, and two amounts that must be positive.
fn discount(v: &[Value]) -> Result<(f64, f64, f64), ErrorCode> {
    let (s, m) = (day(v, 0)?, day(v, 1)?);
    let (x, y) = (at(v, 2)?, at(v, 3)?);
    let b = basis(v, 4)?;
    need(x > 0.0 && y > 0.0 && s < m)?;
    Ok((x, y, year_frac(s, m, b)?))
}

fn bill(v: &[Value]) -> Result<(f64, f64), ErrorCode> {
    let (s, m, x) = (day(v, 0)?, day(v, 1)?, at(v, 2)?);
    need(x > 0.0 && s < m && m <= months(&s, 12, false))?;
    Ok((actual(&s, &m), x))
}

/// First year's share of a year for the French depreciation functions.
fn first_share(mut bought: IsoDate, mut end: IsoDate, b: i64) -> Num {
    if bought == end {
        return Ok(1.0);
    }
    if b == 0 {
        return Ok(accrued_360(&bought, &end) / 360.0);
    }
    if b == 1 || b == 3 {
        // a leap day counts as the day before
        for d in [&mut bought, &mut end] {
            if d.month == 2 && d.day == 29 {
                d.day = 28;
            }
        }
    }
    if b == 1 {
        return Ok(actual(&bought, &end) / if is_leap(i64::from(bought.year)) { 366.0 } else { 365.0 });
    }
    year_frac(bought, end, b)
}

fn amortize(v: &[Value], declining: bool) -> Num {
    let (cost, bought, end, salvage) = (at(v, 0)?, day(v, 1)?, day(v, 2)?, at(v, 3)?);
    let (per, rate) = (at(v, 4)?, at(v, 5)?);
    let per = if declining { per.trunc() } else { per.ceil() };
    let b = basis(v, 6)?;
    need(cost > 0.0 && salvage >= 0.0 && salvage <= cost && per >= 0.0 && rate > 0.0 && (rate <= 1.0 || !declining) && bought <= end && b != 2)?;
    let share = first_share(bought, end, b)?;
    if !declining {
        let (one, all) = (cost * rate, cost - salvage);
        let first = (share * one).min(all);
        let full = ((all - first) / one).trunc();
        return Ok(if per == 0.0 {
            first
        } else if per <= full {
            one
        } else if per == full + 1.0 {
            all - one * full - first
        } else {
            0.0
        });
    }
    let life = 1.0 / rate;
    let faster = match life {
        l if l.ceil() < 3.0 => 1.0,
        l if l < 5.0 => 1.5,
        l if l <= 6.0 => 2.0,
        _ => 2.5,
    };
    // half of the rest in the last year but one, all of it in the last
    let last = life.ceil() - 1.0;
    let mut dep = (cost * rate * faster * share).round().min(cost - salvage);
    if per == 0.0 {
        return Ok(dep);
    }
    if per > last {
        return Ok(0.0);
    }
    let mut book = cost - dep;
    for i in 1..=per as u64 {
        if book < salvage {
            return Ok(0.0);
        }
        let i = i as f64;
        dep = if i == last {
            book
        } else if i == last - 1.0 {
            book * 0.5
        } else {
            book * rate * faster
        };
        book -= dep;
    }
    Ok(dep.round())
}

/// Declining balance between two moments of an asset's life.
fn vdb(v: &[Value]) -> Num {
    let (cost, salvage, life) = (at(v, 0)?, at(v, 1)?, at(v, 2)?);
    let (start, end, factor) = (at(v, 3)?, at(v, 4)?, opt(v, 5, 2.0)?);
    let stay = flag(v, 6, false)?;
    need(cost >= 0.0 && salvage >= 0.0 && life > 0.0 && start >= 0.0 && start <= end && end <= life && factor >= 0.0 && end <= 1e6)?;
    if salvage > cost {
        return Ok(if start == 0.0 && end > 0.0 { cost - salvage } else { 0.0 });
    }
    let rate = (factor / life).min(1.0);
    let declining = |cost: f64, per: f64| -> f64 {
        let old = if rate < 1.0 {
            cost * (1.0 - rate).powf(per - 1.0)
        } else if per == 1.0 {
            cost
        } else {
            0.0
        };
        let new = cost * (1.0 - rate).powf(per);
        (old - new.max(salvage)).max(0.0)
    };
    if stay {
        let (first, last) = (start.floor() + 1.0, end.ceil());
        let mut sum = 0.0;
        let mut i = first;
        while i <= last {
            let part = if i == first {
                end.min(first) - start
            } else if i == last {
                end + 1.0 - last
            } else {
                1.0
            };
            sum += declining(cost, i) * part;
            i += 1.0;
        }
        return Ok(sum);
    }
    // Excel counts whole periods from the fraction of the start (for 3.25: 0.25, 1.25, 2.25, ...),
    // and goes over to the straight line once that writes off as much
    let (mut book, mut sum, mut line) = (cost, 0.0, None);
    let mut write_off = |book: f64, t: f64| -> f64 {
        if let Some(d) = line {
            return d;
        }
        let (d, left) = (book * rate, book - salvage);
        if d >= left {
            return left.max(0.0);
        }
        let even = left / (life - t);
        if even >= d * (1.0 - 1e-12) {
            line = Some(even);
            return even;
        }
        d
    };
    let mut t = start.fract();
    if t > 0.0 {
        book -= t * write_off(cost, 0.0);
    }
    while t < end - 1e-9 {
        let d = write_off(book, t);
        if t >= start - 1e-9 {
            sum += d * (end - t).min(1.0);
        }
        book -= d;
        t += 1.0;
    }
    Ok(sum)
}

/// `1.02` read as one and 2/16 and back.
fn dollars(v: &[Value], to_decimal: bool) -> Num {
    let (x, parts) = (at(v, 0)?, at(v, 1)?.trunc());
    need(parts >= 0.0)?;
    if parts == 0.0 {
        return Err(ErrorCode::DivZero);
    }
    let scale = 10f64.powf(parts.log10().ceil());
    let (whole, rest) = (x.trunc(), x.fract());
    Ok(if to_decimal { whole + rest * scale / parts } else { whole + rest * parts / scale })
}

fn finance(name: &str, v: &[Value]) -> R {
    let date = |d: IsoDate| Ok(Value::Date(d));
    num(match name {
        "ACCRINT" => accrint(v)?,
        "ACCRINTM" => {
            let (issue, settle, rate, par) = (day(v, 0)?, day(v, 1)?, at(v, 2)?, opt(v, 3, 1000.0)?);
            let b = basis(v, 4)?;
            need(rate > 0.0 && par > 0.0 && issue < settle)?;
            par * rate * year_frac(issue, settle, b)?
        }
        "AMORLINC" => amortize(v, false)?,
        "AMORDEGRC" => amortize(v, true)?,
        "VDB" => vdb(v)?,
        "DOLLARDE" => dollars(v, true)?,
        "DOLLARFR" => dollars(v, false)?,
        "COUPPCD" => {
            let d = Coupon::read(v, 2)?.before;
            return date(if d.year < 1900 { IsoDate::ymd(1900, 1, 0) } else { d });
        }
        "COUPNCD" => return date(Coupon::read(v, 2)?.after),
        "COUPNUM" => Coupon::read(v, 2)?.count,
        "COUPDAYS" => Coupon::read(v, 2)?.shown_days(),
        "COUPDAYBS" => Coupon::read(v, 2)?.accrued(),
        "COUPDAYSNC" => Coupon::read(v, 2)?.to_next(),
        "PRICE" | "YIELD" => {
            let c = Coupon::read(v, 5)?;
            let (rate, x, redemption) = (at(v, 2)?, at(v, 3)?, at(v, 4)?);
            need(rate >= 0.0 && redemption > 0.0)?;
            if name == "PRICE" {
                need(x >= 0.0)?;
                c.price(rate, x, redemption)
            } else {
                need(x > 0.0)?;
                c.yield_of(rate, x, redemption)?
            }
        }
        "ODDFPRICE" | "ODDFYIELD" => odd_first(v, name == "ODDFYIELD")?,
        "ODDLPRICE" | "ODDLYIELD" => odd_last(v, name == "ODDLYIELD")?,
        "DURATION" | "MDURATION" => {
            let c = Coupon::read(v, 4)?;
            let (rate, yld) = (at(v, 2)?, at(v, 3)?);
            need(rate >= 0.0 && yld >= 0.0)?;
            c.duration(rate, yld) / if name == "MDURATION" { 1.0 + yld / c.freq } else { 1.0 }
        }
        "DISC" => {
            let (price, redemption, t) = discount(v)?;
            (redemption - price) / redemption / t
        }
        "INTRATE" | "YIELDDISC" => {
            let (paid, back, t) = discount(v)?;
            (back - paid) / paid / t
        }
        "RECEIVED" => {
            let (paid, rate, t) = discount(v)?;
            need(rate * t < 1.0)?;
            paid / (1.0 - rate * t)
        }
        "PRICEDISC" => {
            let (rate, redemption, t) = discount(v)?;
            redemption - rate * redemption * t
        }
        "PRICEMAT" | "YIELDMAT" => {
            let (settle, maturity, issue) = (day(v, 0)?, day(v, 1)?, day(v, 2)?);
            let (rate, x) = (at(v, 3)?, at(v, 4)?);
            let b = basis(v, 5)?;
            need(rate >= 0.0 && x >= 0.0 && settle < maturity && issue <= settle)?;
            let (all, left, held) = spans(issue, settle, maturity, b)?;
            if name == "PRICEMAT" {
                (100.0 + all * rate * 100.0) / (1.0 + left * x) - held * rate * 100.0
            } else {
                need(x > 0.0)?;
                ((1.0 + all * rate) / (x / 100.0 + held * rate) - 1.0) / left
            }
        }
        "TBILLPRICE" => {
            let (n, rate) = bill(v)?;
            let p = 100.0 * (1.0 - rate * n / 360.0);
            need(p >= 0.0)?;
            p
        }
        "TBILLYIELD" => {
            let (n, price) = bill(v)?;
            (100.0 - price) / price * 360.0 / n
        }
        "TBILLEQ" => {
            let (n, rate) = bill(v)?;
            let price = 1.0 - rate * n / 360.0;
            need(price > 0.0)?;
            if n <= 182.0 {
                365.0 * rate / (360.0 - rate * n)
            } else {
                let t = n / if n == 366.0 { 366.0 } else { 365.0 };
                (-2.0 * t + 2.0 * (t * t - (2.0 * t - 1.0) * (1.0 - 1.0 / price)).sqrt()) / (2.0 * t - 1.0)
            }
        }
        _ => to_number(&Value::err(ErrorCode::Name))?,
    })
}
