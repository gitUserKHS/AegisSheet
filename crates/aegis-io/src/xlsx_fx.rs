//! The exchange rates of a workbook in an .xlsx file. Excel has no such table; it keeps a custom XML
//! part it does not know, so the rates also survive being saved by Excel.

use crate::xml::{attr, escape, Event, Reader};
use aegis_core::fx::{FxRate, FxTable};
use aegis_core::unit::{currency_str, parse_currency};
use aegis_core::{CellCoord, Decimal128, IsoDate, Value, Workbook};

pub(crate) const PART: &str = "customXml/item1.xml";
pub(crate) const RELATIONSHIP: &str = r#"<Relationship Id="exchangeRates" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.xml"/>"#;
const NAMESPACE: &str = "urn:aegissheet:exchange-rates:1";
const MAX_RATES: usize = 50_000;

pub(crate) fn to_xml(fx: &FxTable) -> String {
    let mut out = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><exchangeRates xmlns="{NAMESPACE}""#);
    if let Some(d) = fx.valuation_date {
        out.push_str(&format!(r#" valuationDate="{d}""#));
    }
    out.push('>');
    for r in fx.rates() {
        let rate = escape(&r.rate.to_string(), true);
        out.push_str(&format!(r#"<rate date="{}" base="{}" quote="{}" value="{rate}"/>"#, r.date, currency_str(r.base), currency_str(r.quote)));
    }
    out.push_str("</exchangeRates>");
    out
}

/// The rates of a custom XML part, or `None` when it is something else. Damaged entries are skipped.
pub(crate) fn from_xml(text: &str) -> Option<FxTable> {
    let mut r = Reader::new(text);
    let mut out: Option<FxTable> = None;
    while let Some(Ok(event)) = r.next() {
        let Event::Start(name, a, _) = event else { continue };
        match &mut out {
            None => {
                if !(name == "exchangeRates" && a.iter().any(|(_, v)| v == NAMESPACE)) {
                    return None;
                }
                let mut table = FxTable::default();
                table.valuation_date = attr(&a, "valuationDate").and_then(IsoDate::parse);
                out = Some(table);
            }
            Some(t) if name == "rate" && t.rates().len() < MAX_RATES => {
                let rate = (|| {
                    Some(FxRate {
                        date: IsoDate::parse(attr(&a, "date")?)?,
                        base: parse_currency(attr(&a, "base")?)?,
                        quote: parse_currency(attr(&a, "quote")?)?,
                        rate: Decimal128::parse(attr(&a, "value")?)?,
                    })
                })();
                if let Some(rate) = rate {
                    let _ = t.set_rate(rate);
                }
            }
            Some(_) => {}
        }
    }
    out
}

/// A `CONVERT_FX` formula of a file without exchange rates, and the result saved with it.
pub(crate) struct Saved {
    pub sheet: String,
    pub at: CellCoord,
    pub result: f64,
}

/// The arguments of a formula that is one call of `CONVERT_FX` and nothing else.
fn arguments(formula: &str) -> Option<Vec<&str>> {
    let f = formula.trim().strip_prefix('=')?.trim();
    let open = f.find('(')?;
    if !f[..open].trim().eq_ignore_ascii_case("CONVERT_FX") {
        return None;
    }
    let (mut depth, mut quote, mut from) = (0usize, None, open + 1);
    let mut out = Vec::new();
    for (i, c) in f.char_indices().skip_while(|(i, _)| *i <= open) {
        match (quote, c) {
            // a doubled quote closes the text and opens it again
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '{' | '[') => depth += 1,
            (None, ')') if depth == 0 => {
                out.push(&f[from..i]);
                return (i + 1 == f.len() && (3..=4).contains(&out.len())).then_some(out);
            }
            (None, ')' | '}' | ']') => depth = depth.checked_sub(1)?,
            (None, ',') if depth == 0 => {
                out.push(&f[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    None
}

/// Equal as far as rates and results with nine decimals can say.
fn same(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs() + 2e-9
}

/// The shortest rate that turns `amount` of `base` into `result` of `quote`. Rates have nine
/// decimals, so one below 1 is written the other way round: USD/KRW 1385.5, not KRW/USD 0.000721761.
fn rate_of(date: IsoDate, amount: f64, base: [u8; 3], result: f64, quote: [u8; 3]) -> Option<FxRate> {
    let inverse = result.abs() < amount.abs();
    let rate = if inverse { amount / result } else { result / amount };
    if !(rate.is_finite() && rate > 0.0) {
        return None;
    }
    // 1385.5 rather than 1385.4999999999998
    let near = |r: f64| ((if inverse { amount / r } else { amount * r }) - result).abs() <= (4e-16 * result.abs()).max(5e-10);
    let mut rounded = (0..=16).filter_map(|digits| format!("{rate:.digits$e}").parse::<f64>().ok());
    let rate = Decimal128::parse(&rounded.find(|r| near(*r)).unwrap_or(rate).to_string())?;
    let (base, quote) = if inverse { (quote, base) } else { (base, quote) };
    Some(FxRate { date, base, quote, rate })
}

/// Works out the exchange rates behind the saved results, so that the formulas go on giving them.
/// Returns how many rates were found and how many of the cells still have no result.
pub(crate) fn recover(wb: &mut Workbook, saved: &[Saved]) -> (usize, usize) {
    let today = match wb.evaluate(wb.sheets().first().map_or("", |s| s.name.as_str()), "=TODAY()") {
        Ok(Value::Date(d)) => d,
        _ => return (0, saved.len()),
    };
    let matches = |wb: &Workbook, s: &Saved| wb.sheet(&s.sheet).and_then(|sh| sh.value(s.at).as_f64()).is_some_and(|v| same(v, s.result));
    // an amount can itself be the result of another conversion
    for _ in 0..4 {
        let before = wb.fx.rates().len();
        // a rate without a date counts from today, after those that have one
        for dated in [true, false] {
            for s in saved.iter().filter(|s| !matches(wb, s)).collect::<Vec<_>>() {
                let Some(input) = wb.sheet(&s.sheet).and_then(|sh| sh.cell(s.at)).map(|c| c.input.clone()) else { continue };
                let Some(args) = arguments(&input) else { continue };
                let value = |i: usize| args.get(i).and_then(|a| wb.evaluate(&s.sheet, &format!("={a}")).ok()).filter(|v| !v.is_empty());
                let code = |i: usize| value(i).and_then(|v| parse_currency(v.display().trim()));
                let date = match value(3) {
                    Some(Value::Date(d)) => Some(d.date_only()),
                    Some(Value::Text(t)) => IsoDate::parse_loose(&t).map(|d| d.date_only()),
                    Some(v) => v.as_f64().and_then(IsoDate::from_excel_serial).map(|d| d.date_only()),
                    None => None,
                };
                if (args.len() == 4) != dated || (dated && date.is_none()) || wb.fx.rates().len() >= MAX_RATES {
                    continue;
                }
                let (Some(amount), Some(base), Some(quote)) = (value(0).and_then(|v| v.as_f64()), code(1), code(2)) else { continue };
                let date = date.unwrap_or(today);
                if wb.fx.rates().iter().any(|r| r.date == date && ((r.base, r.quote) == (base, quote) || (r.base, r.quote) == (quote, base))) {
                    continue;
                }
                // what is known already may give the result, also by way of another currency
                let known = Decimal128::from_f64(amount).and_then(|a| wb.fx.convert(a, base, quote, dated.then_some(date)).ok());
                if known.is_some_and(|c| same(c.amount.to_f64(), s.result)) {
                    continue;
                }
                if let Some(rate) = rate_of(date, amount, base, s.result, quote) {
                    let _ = wb.fx.set_rate(rate);
                }
            }
        }
        if wb.fx.rates().len() == before {
            break;
        }
        wb.recalc();
    }
    (wb.fx.rates().len(), saved.iter().filter(|s| !matches(wb, s)).count())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xlsx::{export, import, ExportOptions, ImportOptions};

    const RATES: &str = "기준일 2026-12-31\n2026-12-31 USD KRW 1385.5\n2026-06-30 USD KRW 1301.123456789012345678\n2026-12-31 EUR USD 1.0697";

    fn cells() -> Workbook {
        let mut wb = Workbook::empty();
        wb.add_sheet("환산").unwrap();
        for (a, t) in [
            ("A1", "1000"),
            ("B1", "USD"),
            ("C1", "=CONVERT_FX(A1,B1,\"KRW\",\"2026-12-31\")"),
            ("C2", "=CONVERT_FX(333.33,\"USD\",\"KRW\",DATE(2026,7,1))"),
            ("C3", "=convert_fx( 10000, \"EUR\", \"USD\" )"),
            ("C4", "=CONVERT_FX(C3,\"USD\",\"KRW\",\"2026-12-31\")"),
            ("C5", "=ROUND(CONVERT_FX(7,\"USD\",\"KRW\",\"2026-12-31\"),0)*2"),
            ("C6", "=CONVERT_FX(0,\"GBP\",\"KRW\")"),
        ] {
            wb.set_a1("환산", a, t).unwrap();
        }
        wb
    }

    fn results(wb: &Workbook) -> Vec<String> {
        ["C1", "C2", "C3", "C4", "C5"].map(|a| wb.value_a1("환산", a).as_f64().map_or("-".into(), |v| format!("{v:.6}"))).to_vec()
    }

    #[test]
    fn rates_come_back_from_xlsx() {
        let mut wb = cells();
        wb.fx = FxTable::parse_text(RATES).unwrap();
        wb.recalc();
        let (bytes, _) = export(&wb, &ExportOptions::default()).unwrap();
        let (back, rep) = import(&bytes, &ImportOptions::default()).unwrap();
        assert_eq!(back.fx, wb.fx);
        assert_eq!(results(&back), results(&wb));
        assert!(!rep.warnings.iter().any(|w| w.contains("exchange")), "{:?}", rep.warnings);
        assert_eq!(from_xml(&to_xml(&wb.fx)), Some(wb.fx));
        assert_eq!(from_xml("<a xmlns='urn:other'><rate/></a>"), None);
        let damaged = to_xml(&back.fx).replace("1385.5", "-3").replace("base=\"EUR\"", "base=\"??\"");
        assert_eq!(from_xml(&damaged).unwrap().rates().len(), 1);
        let none = export(&cells(), &ExportOptions::default()).unwrap().0;
        assert!(crate::zip::unpack(&none, &aegis_security::guard::ZipLimits::default()).unwrap().iter().all(|e| !e.name.contains("customXml")));
    }

    #[test]
    fn rates_are_worked_out_from_saved_results() {
        let mut wb = cells();
        wb.fx = FxTable::parse_text(RATES).unwrap();
        wb.recalc();
        let want = results(&wb);
        let (bytes, _) = export(&wb, &ExportOptions::default()).unwrap();
        // the file as earlier versions wrote it
        let entries = crate::zip::unpack(&bytes, &aegis_security::guard::ZipLimits::default()).unwrap();
        let old: Vec<(&str, &[u8])> = entries.iter().filter(|e| !e.name.contains("customXml")).map(|e| (e.name.as_str(), e.data.as_slice())).collect();
        let (mut back, rep) = import(&crate::zip::pack(&old, &[]).unwrap(), &ImportOptions::default()).unwrap();
        assert_eq!(results(&back), want, "{}", back.fx.to_text());
        assert!(rep.warnings.iter().any(|w| w.contains("worked out")), "{:?}", rep.warnings);
        let text = back.fx.to_text();
        assert!(text.contains("2026-12-31 USD KRW 1385.5\n") && text.contains("EUR USD 1.0697\n"), "{text}");
        // the formulas are alive: a new amount is converted
        back.set_a1("환산", "A1", "2000").unwrap();
        back.recalc();
        assert_eq!(back.value_a1("환산", "C1").as_f64(), Some(2_771_000.0));
    }

    #[test]
    fn arguments_of_a_call() {
        assert_eq!(arguments("=CONVERT_FX(SUM(A1,2),\"a,)\"\"\", 'x y'!B1)"), Some(vec!["SUM(A1,2)", "\"a,)\"\"\"", " 'x y'!B1"]));
        for f in ["=CONVERT_FX(1,2,3)+1", "=CONVERT_FX(1,2", "=CONVERT_FX(1,2)", "=ROUND(1,2,3)", "CONVERT_FX(1,2,3)", "=CONVERT_FX", "=CONVERT_FX(1})"] {
            assert_eq!(arguments(f), None, "{f}");
        }
        let (day, usd, krw) = (IsoDate::parse("2026-12-31").unwrap(), parse_currency("USD").unwrap(), parse_currency("KRW").unwrap());
        for (amount, base, result, quote) in
            [(333.33, usd, 461_828.715, krw), (1_385_500.0, krw, 1000.0, usd), (-2.0, usd, -2771.0, krw), (1.0, krw, 0.000721761, usd)]
        {
            let r = rate_of(day, amount, base, result, quote).unwrap();
            assert!((r.base, r.quote) == (usd, krw) && (r.rate.to_f64() - 1385.5).abs() < 1e-3, "{amount} {result}: {}", r.rate);
        }
        assert_eq!(rate_of(day, 333.33, usd, 461_828.715, krw).unwrap().rate.to_string(), "1385.5");
        assert_eq!(rate_of(day, 1_385_500.0, krw, 1000.0, usd).unwrap().rate.to_string(), "1385.5");
        for (amount, result) in [(0.0, 5.0), (-1.0, 5.0), (5.0, 0.0), (0.0, 0.0)] {
            assert!(rate_of(day, amount, usd, result, krw).is_none());
        }
    }
}
