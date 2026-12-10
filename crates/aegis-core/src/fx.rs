//! Workbook exchange-rate table (`fx` in .aegis files) and the conversions `CONVERT_FX` makes.
//!
//! Everything runs in Decimal128: a direct quote multiplies, an inverse quote divides (never
//! 1/rate), and a missing pair may be bridged through one shared currency.

use crate::date::IsoDate;
use crate::json::Json;
use crate::unit::{currency_str, parse_currency};
use crate::Decimal128;

/// 1 unit of `base` = `rate` units of `quote` on `date`.
#[derive(Clone, Debug, PartialEq)]
pub struct FxRate {
    pub date: IsoDate,
    pub base: [u8; 3],
    pub quote: [u8; 3],
    pub rate: Decimal128,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FxTable {
    /// date used when a conversion names none (None = the latest quote)
    pub valuation_date: Option<IsoDate>,
    /// sorted by (base, quote, date)
    rates: Vec<FxRate>,
}

#[derive(Clone, Copy)]
struct Leg {
    rate: Decimal128,
    inverse: bool,
    date: IsoDate,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conversion {
    pub amount: Decimal128,
    /// date of the oldest quote used
    pub rate_date: Option<IsoDate>,
    /// "USD->KRW", "KRW<-USD" (inverse) or "EUR->USD->KRW"
    pub path: String,
}

fn key(r: &FxRate) -> ([u8; 3], [u8; 3], IsoDate) {
    (r.base, r.quote, r.date)
}

impl FxTable {
    pub fn rates(&self) -> &[FxRate] {
        &self.rates
    }

    pub fn is_empty(&self) -> bool {
        self.rates.is_empty() && self.valuation_date.is_none()
    }

    /// Adds or replaces the quote for (date, base, quote).
    pub fn set_rate(&mut self, r: FxRate) -> Result<(), String> {
        if r.base == r.quote {
            return Err("Exchange rate currencies must differ".into());
        }
        if r.rate.is_negative() || r.rate.is_zero() {
            return Err("Exchange rate must be positive".into());
        }
        if self.rates.iter().any(|e| e.base == r.quote && e.quote == r.base && e.date == r.date) {
            return Err(format!("An inverse quote {}/{} already exists for {}", currency_str(r.quote), currency_str(r.base), r.date));
        }
        match self.rates.binary_search_by(|e| key(e).cmp(&key(&r))) {
            Ok(i) => self.rates[i].rate = r.rate,
            Err(i) => self.rates.insert(i, r),
        }
        Ok(())
    }

    fn find_leg(&self, from: [u8; 3], to: [u8; 3], on: Option<IsoDate>) -> Option<Leg> {
        let mut best: Option<Leg> = None;
        for e in &self.rates {
            let inverse = if e.base == from && e.quote == to {
                false
            } else if e.base == to && e.quote == from {
                true
            } else {
                continue;
            };
            if on.is_some_and(|d| e.date > d) {
                continue;
            }
            if best.is_none_or_older(e.date, inverse) {
                best = Some(Leg { rate: e.rate, inverse, date: e.date });
            }
        }
        best
    }

    /// Converts `amount`; `on` falls back to the valuation date, then to the latest quote.
    /// Only quotes dated on or before the effective date are used.
    pub fn convert(&self, amount: Decimal128, from: [u8; 3], to: [u8; 3], on: Option<IsoDate>) -> Result<Conversion, String> {
        if from == to {
            return Ok(Conversion { amount, rate_date: on.or(self.valuation_date), path: currency_str(from) });
        }
        let on = on.or(self.valuation_date);
        let apply = |v: Decimal128, l: &Leg| if l.inverse { v.checked_div(&l.rate) } else { v.checked_mul(&l.rate) };
        if let Some(l) = self.find_leg(from, to, on) {
            let out = apply(amount, &l).ok_or("Decimal128 overflow during conversion")?;
            let arrow = if l.inverse { "<-" } else { "->" };
            return Ok(Conversion { amount: out, rate_date: Some(l.date), path: format!("{}{arrow}{}", currency_str(from), currency_str(to)) });
        }
        let mut mids: Vec<[u8; 3]> = self.rates.iter().flat_map(|e| [e.base, e.quote]).filter(|c| *c != from && *c != to).collect();
        mids.sort();
        mids.dedup();
        for p in mids {
            let (Some(l1), Some(l2)) = (self.find_leg(from, p, on), self.find_leg(p, to, on)) else { continue };
            let Some(out) = apply(amount, &l1).and_then(|m| apply(m, &l2)) else { continue };
            return Ok(Conversion {
                amount: out,
                rate_date: Some(l1.date.min(l2.date)),
                path: format!("{}->{}->{}", currency_str(from), currency_str(p), currency_str(to)),
            });
        }
        let mut why = format!("No exchange rate {}/{}", currency_str(from), currency_str(to));
        if let Some(d) = on {
            why.push_str(&format!(" on or before {d}"));
        }
        Err(why)
    }

    /// Text form edited in the app, one entry per line: `기준일 2026-01-31` and
    /// `2026-01-31 USD KRW 1350.25`. Blank lines and `#` comments are ignored.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        if let Some(d) = self.valuation_date {
            out.push_str(&format!("기준일 {d}\n"));
        }
        for r in &self.rates {
            out.push_str(&format!("{} {} {} {}\n", r.date, currency_str(r.base), currency_str(r.quote), r.rate));
        }
        out
    }

    pub fn parse_text(text: &str) -> Result<FxTable, String> {
        let mut t = FxTable::default();
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fail = |m: &str| format!("{}행: {m}", i + 1);
            let toks: Vec<&str> = line.split([' ', '\t', ',']).filter(|s| !s.is_empty()).collect();
            let Some(head) = toks.first() else { continue };
            let first = head.to_ascii_lowercase();
            if toks[0] == "기준일" || first == "valuation" || first == "base" {
                match (toks.len(), toks.get(1).and_then(|d| IsoDate::parse(d))) {
                    (2, Some(d)) => t.valuation_date = Some(d),
                    _ => return Err(fail("기준일은 '기준일 YYYY-MM-DD' 형식이어야 합니다")),
                }
                continue;
            }
            let parsed = (toks.len() == 4)
                .then(|| Some((IsoDate::parse(toks[0])?, parse_currency(toks[1])?, parse_currency(toks[2])?, Decimal128::parse(toks[3])?)))
                .flatten();
            let Some((date, base, quote, rate)) = parsed else {
                return Err(fail("'YYYY-MM-DD 기준통화 상대통화 환율' 형식이어야 합니다 (예: 2026-01-31 USD KRW 1350.25)"));
            };
            t.set_rate(FxRate { date, base, quote, rate }).map_err(|e| fail(&e))?;
        }
        Ok(t)
    }

    /// The `fx` object of a .aegis file.
    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        if let Some(d) = self.valuation_date {
            o.set("valuation_date", Json::str(d.to_string()));
        }
        let rates = self
            .rates
            .iter()
            .map(|r| {
                let mut e = Json::obj();
                e.set("date", Json::str(r.date.to_string()));
                e.set("base", Json::str(currency_str(r.base)));
                e.set("quote", Json::str(currency_str(r.quote)));
                e.set("rate", Json::str(r.rate.to_string()));
                e
            })
            .collect();
        o.set("rates", Json::Arr(rates));
        o
    }

    /// Reads an `fx` object; damaged entries are skipped.
    pub fn from_json(j: &Json) -> FxTable {
        let mut t = FxTable { valuation_date: j.str_of("valuation_date").and_then(IsoDate::parse), ..Default::default() };
        for e in j.get("rates").and_then(Json::as_arr).unwrap_or(&[]) {
            let rate = e.str_of("rate").and_then(Decimal128::parse).or_else(|| e.get("rate").and_then(Json::as_f64).and_then(Decimal128::from_f64));
            let r = (|| {
                Some(FxRate {
                    date: IsoDate::parse(e.str_of("date")?)?,
                    base: parse_currency(e.str_of("base")?)?,
                    quote: parse_currency(e.str_of("quote")?)?,
                    rate: rate?,
                })
            })();
            if let Some(r) = r {
                let _ = t.set_rate(r);
            }
        }
        t
    }
}

trait Older {
    fn is_none_or_older(&self, date: IsoDate, inverse: bool) -> bool;
}

impl Older for Option<Leg> {
    /// A later quote wins; on the same date a direct quote beats an inverse one.
    fn is_none_or_older(&self, date: IsoDate, inverse: bool) -> bool {
        match self {
            None => true,
            Some(b) => date > b.date || (date == b.date && !inverse),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> [u8; 3] {
        parse_currency(s).unwrap()
    }

    #[test]
    fn convert_direct_inverse_bridge_and_dates() {
        let t = FxTable::parse_text("기준일 2026-02-01\n2026-01-31 USD KRW 1350.25\n2026-01-01 USD KRW 1300\n2026-01-31 EUR USD 1.08\n# comment\n").unwrap();
        let d = |v: &str| Decimal128::parse(v).unwrap();
        let r = t.convert(d("2"), c("USD"), c("KRW"), None).unwrap();
        assert_eq!((r.amount.to_string(), r.path.as_str()), ("2700.5".to_string(), "USD->KRW"));
        let r = t.convert(d("2"), c("USD"), c("KRW"), IsoDate::parse("2026-01-15")).unwrap();
        assert_eq!(r.amount.to_string(), "2600");
        let r = t.convert(d("2700.5"), c("KRW"), c("USD"), None).unwrap();
        assert_eq!((r.amount.to_string(), r.path.as_str()), ("2".to_string(), "KRW<-USD"));
        let r = t.convert(d("10"), c("EUR"), c("KRW"), None).unwrap();
        assert_eq!((r.amount.to_string(), r.path.as_str()), ("14582.7".to_string(), "EUR->USD->KRW"));
        assert!(t.convert(d("1"), c("USD"), c("KRW"), IsoDate::parse("2025-12-31")).is_err());
        assert_eq!(FxTable::from_json(&t.to_json()), t);
        assert_eq!(FxTable::parse_text(&t.to_text()).unwrap(), t);
        assert!(FxTable::parse_text("2026-01-31 USD KRW -1").is_err());
        assert!(FxTable::parse_text("2026-01-31 USD KRW 1\n2026-01-31 KRW USD 1").is_err());
    }
}
