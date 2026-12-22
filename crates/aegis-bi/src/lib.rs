//! BI official package (`package = "bi"`): registers `BI.*` formula functions into `aegis-core`'s
//! [`FunctionRegistry`] and provides dashboard sheets (KPI cards, multi-chart slicers, auto-refresh).

pub mod dashboard;

use aegis_core::formula::eval::{to_number, Evaluator, R};
use aegis_core::formula::ops;
use aegis_core::formula::parser::Expr;
use aegis_core::formula::registry::{register_default_provider, set_message, FunctionInfo, FunctionProvider, FunctionRegistry};
use aegis_core::value::{ErrorCode, Value};
use std::borrow::Cow;
use std::fmt::Display;
use std::sync::{Arc, OnceLock};

pub use dashboard::{
    apply_slicer, bi_template, dashboard_sheets, load_dashboard, refresh_all_dashboards, refresh_dashboard, remove_dashboard, remove_slicer,
    rename_sheet_references, reset_slicers, save_dashboard, slicer_form, slicer_options, DashboardSpec, KpiCard, RefreshReport, Slicer, BI_EXT_KEY,
};

fn val_err(msg: impl Display) -> ErrorCode {
    set_message(msg);
    ErrorCode::Value
}

fn arg(a: &[Expr], i: usize) -> Result<&Expr, ErrorCode> {
    match a.get(i) {
        Some(e) if !matches!(e, Expr::Missing) => Ok(e),
        _ => Err(val_err(format!("missing required argument {}", i + 1))),
    }
}

fn present(a: &[Expr], i: usize) -> Option<&Expr> {
    a.get(i).filter(|e| !matches!(e, Expr::Missing))
}

/// Parses a slicer selection argument (either `"*"` / empty = all, comma-separated text `"서울,부산"`,
/// or a range of selected labels).
fn parse_selection(ev: &mut Evaluator, e: &Expr) -> Result<Option<Vec<String>>, ErrorCode> {
    let arr = ev.array(e)?;
    let mut items = Vec::new();
    for v in &arr.data {
        if let Value::Error(err) = v {
            return Err(*err);
        }
        let s = v.display();
        let t = s.trim();
        if t.is_empty() || t == "*" {
            continue;
        }
        for part in t.split(',') {
            let p = part.trim();
            if !p.is_empty() && p != "*" {
                items.push(p.to_string());
            }
        }
    }
    if items.is_empty() {
        Ok(None) // None = All
    } else {
        Ok(Some(items))
    }
}

fn matches_selection(val: &str, sel: Option<&[String]>) -> bool {
    match sel {
        None => true,
        Some(list) => list.iter().any(|s| s.eq_ignore_ascii_case(val.trim())),
    }
}

fn call_bi(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    let r: R = match name {
        "BI.GROWTH" => (|| {
            let cur = ev.number(arg(a, 0)?)?;
            let prev = ev.number(arg(a, 1)?)?;
            if prev.abs() < 1e-15 {
                return Err(ErrorCode::DivZero);
            }
            Ok(Value::num((cur - prev) / prev.abs()))
        })(),
        "BI.SHARE" => (|| {
            let part = ev.number(arg(a, 0)?)?;
            let total = ev.number(arg(a, 1)?)?;
            if total.abs() < 1e-15 {
                return Err(ErrorCode::DivZero);
            }
            Ok(Value::num(part / total))
        })(),
        "BI.KPI_STATUS" => (|| {
            let actual = ev.number(arg(a, 0)?)?;
            let target = ev.number(arg(a, 1)?)?;
            let warn = ev.number_or(a, 2, 0.9)?;
            if target <= 0.0 {
                return Ok(Value::text(if actual >= target { "ON_TRACK" } else { "OFF_TRACK" }));
            }
            let ratio = actual / target;
            let status = if ratio >= 1.0 {
                "ON_TRACK"
            } else if ratio >= warn {
                "AT_RISK"
            } else {
                "OFF_TRACK"
            };
            Ok(Value::text(status))
        })(),
        "BI.FILTERED_SUM" | "BI.FILTERED_AVG" => (|| {
            let vals = ev.array(arg(a, 0)?)?;
            let cats = ev.array(arg(a, 1)?)?;
            let sel = parse_selection(ev, arg(a, 2)?)?;
            if vals.data.len() != cats.data.len() {
                return Err(val_err("values and categories ranges must have the same length"));
            }
            // Optional secondary criterion: (extra_range, extra_match) for multi-dimensional dashboard tables
            if a.len() > 5 {
                return Err(val_err("expected at most five arguments"));
            }
            let extra = match (present(a, 3), present(a, 4)) {
                (Some(er), Some(em)) => {
                    let arr = ev.array(er)?;
                    if arr.data.len() != vals.data.len() {
                        return Err(val_err("secondary criterion range must match values length"));
                    }
                    let m = ev.scalar(em);
                    if let Value::Error(err) = m {
                        return Err(err);
                    }
                    Some((arr, m.display()))
                }
                (None, None) => None,
                _ => return Err(val_err("extra_range and extra_match must be provided together")),
            };
            let mut sum = Value::int(0);
            let mut cnt = 0usize;
            for i in 0..vals.data.len() {
                if !matches_selection(&cats.data[i].display(), sel.as_deref()) {
                    continue;
                }
                if let Some((ref earr, ref ematch)) = extra {
                    if !earr.data[i].display().eq_ignore_ascii_case(ematch.trim()) {
                        continue;
                    }
                }
                let v = &vals.data[i];
                if let Value::Error(err) = v {
                    return Err(*err);
                }
                if v.is_empty() {
                    continue;
                }
                // Preserve exact numbers and units through the same arithmetic as SUM.
                let numeric = ops::coerce_numeric_text(v);
                let n = if numeric.is_numeric() {
                    numeric
                } else if let Ok(x) = to_number(v) {
                    Value::num(x)
                } else {
                    continue;
                };
                sum = if cnt == 0 { n } else { ops::add_sub(&sum, &n, false) };
                if let Value::Error(err) = sum {
                    return Err(err);
                }
                cnt += 1;
            }
            if name == "BI.FILTERED_AVG" && cnt > 0 {
                Ok(ops::mul_div(&sum, &Value::int(cnt as i64), true))
            } else {
                Ok(sum)
            }
        })(),
        "BI.FILTERED_COUNT" => (|| {
            let cats = ev.array(arg(a, 0)?)?;
            let sel = parse_selection(ev, arg(a, 1)?)?;
            let mut cnt = 0i64;
            for v in &cats.data {
                if !v.is_empty() && matches_selection(&v.display(), sel.as_deref()) {
                    cnt += 1;
                }
            }
            Ok(Value::int(cnt))
        })(),
        _ => return None,
    };
    Some(r.unwrap_or_else(Value::Error))
}

pub struct BiProvider {
    infos: Vec<FunctionInfo>,
}

impl BiProvider {
    pub fn new() -> BiProvider {
        let info = |name: &'static str, params: &'static str, summary: &'static str, example: &'static str, returns: &'static str| FunctionInfo {
            name: Cow::Borrowed(name),
            package: Cow::Borrowed("bi"),
            category: Cow::Borrowed("BI"),
            params: Cow::Borrowed(params),
            summary: Cow::Borrowed(summary),
            example: Some(Cow::Borrowed(example)),
            returns: Some(Cow::Borrowed(returns)),
            pure: true,
        };
        BiProvider {
            infos: vec![
                info(
                    "BI.GROWTH",
                    "current, previous",
                    "Period-over-period growth rate (current - previous) / |previous|",
                    "=BI.GROWTH(120, 100)",
                    "growth ratio (e.g. 0.2)",
                ),
                info("BI.SHARE", "part, total", "Share of a segment relative to the total", "=BI.SHARE(45, 180)", "share ratio (e.g. 0.25)"),
                info(
                    "BI.KPI_STATUS",
                    "actual, target, [warn_ratio]",
                    "Evaluates KPI status against a target (ON_TRACK, AT_RISK, OFF_TRACK)",
                    "=BI.KPI_STATUS(95, 100, 0.9)",
                    "status text",
                ),
                info(
                    "BI.FILTERED_SUM",
                    "values, categories, slicer_selection, [extra_range, extra_match]",
                    "Sums values matching a BI slicer selection (\"*\" = all) and optional breakdown key",
                    "=BI.FILTERED_SUM({100;200;150}, {\"서울\";\"부산\";\"서울\"}, \"서울\")",
                    "filtered sum",
                ),
                info(
                    "BI.FILTERED_AVG",
                    "values, categories, slicer_selection, [extra_range, extra_match]",
                    "Averages values matching a BI slicer selection",
                    "=BI.FILTERED_AVG({100;200;150}, {\"서울\";\"부산\";\"서울\"}, \"서울\")",
                    "filtered average",
                ),
                info(
                    "BI.FILTERED_COUNT",
                    "categories, slicer_selection",
                    "Counts non-empty rows matching a BI slicer selection",
                    "=BI.FILTERED_COUNT({\"서울\";\"부산\";\"서울\"}, \"서울\")",
                    "count",
                ),
            ],
        }
    }

    pub fn shared() -> Arc<BiProvider> {
        static BI: OnceLock<Arc<BiProvider>> = OnceLock::new();
        BI.get_or_init(|| Arc::new(BiProvider::new())).clone()
    }
}

impl Default for BiProvider {
    fn default() -> BiProvider {
        BiProvider::new()
    }
}

impl FunctionProvider for BiProvider {
    fn package(&self) -> &str {
        "bi"
    }

    fn functions(&self) -> &[FunctionInfo] {
        &self.infos
    }

    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        call_bi(ev, name, args)
    }
}

pub fn provider() -> Arc<dyn FunctionProvider> {
    BiProvider::shared()
}

pub fn register_default() {
    register_default_provider(provider());
}

pub fn registry_with_bi() -> FunctionRegistry {
    FunctionRegistry::with_providers([provider()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::{CellCoord, Workbook};
    use std::panic::{catch_unwind, AssertUnwindSafe};

    #[test]
    fn filtered_aggregates_keep_precision_and_skip_blanks() {
        let mut wb = Workbook::with_registry(registry_with_bi());
        wb.set_a1("Sheet1", "A1", "2").unwrap();
        wb.set_a1("Sheet1", "A3", "6").unwrap();
        let eval = |f| wb.evaluate("Sheet1", f).unwrap();
        assert_eq!(eval(r#"=BI.FILTERED_SUM({9007199254740992;1;-9007199254740992},{"a";"a";"a"},"a")"#).display(), "1");
        assert_eq!(eval(r#"=BI.FILTERED_SUM({0.1;0.2;-0.3},{"a";"a";"a"},"a")"#).as_f64(), Some(0.0));
        assert_eq!(eval(r#"=BI.FILTERED_SUM({0.0;1e-12},{"a";"a"},"a")"#).as_f64(), Some(1e-12));
        assert_eq!(eval(r#"=BI.FILTERED_AVG(A1:A3,{"a";"a";"a"},"a")"#).as_f64(), Some(4.0));
        assert!(eval(r#"=BI.FILTERED_SUM({1;2},{"a";"a"},"a",{"x";"y"})"#).is_error());
        assert!(eval(r#"=BI.FILTERED_AVG({1;2},{"a";"a"},"a",,"x")"#).is_error());
    }

    #[test]
    fn dashboard_slicer_drives_multiple_charts_and_kpi_cards() {
        let mut wb = bi_template();
        let dash = load_dashboard(&wb, "Dashboard").unwrap();
        assert_eq!(dash.kpi_cards.len(), 3);
        assert_eq!(dash.slicers.len(), 1);
        assert_eq!(dash.auto_refresh_secs, 60);
        // All regions: 180k + 140k + 120k + 110k + 95k + 85k = 730,000
        assert_eq!(dash.kpi_cards[0].cached_value, "730,000원");
        assert!(dash.kpi_cards[0].cached_delta.as_deref().unwrap().contains("+12.3%"));
        assert_eq!(wb.value_a1("Dashboard", "B9").display(), "395000"); // Q1 all
        assert_eq!(wb.value_a1("Dashboard", "B13").display(), "395000"); // Software all

        // Apply slicer = ["서울"] -> BOTH charts' backing tables, KPI cards AND SalesData filter update!
        let rep = apply_slicer(&mut wb, "Dashboard", "region", vec!["서울".into()]).unwrap();
        assert_eq!((rep.dashboards_refreshed, rep.kpis_updated, rep.slicers_applied), (1, 3, 1));
        let dash2 = load_dashboard(&wb, "Dashboard").unwrap();
        assert_eq!(dash2.kpi_cards[0].cached_value, "320,000원");
        assert_eq!(dash2.kpi_cards[2].cached_value, "2건");
        assert_eq!(wb.value_a1("Dashboard", "B9").display(), "180000"); // Q1 Seoul
        assert_eq!(wb.value_a1("Dashboard", "B10").display(), "140000"); // Q2 Seoul
        let sales = wb.sheet("SalesData").unwrap();
        assert_eq!(sales.look.filtered_rows(6, &|at| sales.value(at)).len(), 4);
        assert!(sales.look.hidden_rows.is_empty());

        // Multi-select slicer = ["서울", "부산"] -> comma-separated control cell works too!
        apply_slicer(&mut wb, "Dashboard", "region", vec!["서울".into(), "부산".into()]).unwrap();
        assert_eq!(load_dashboard(&wb, "Dashboard").unwrap().kpi_cards[0].cached_value, "550,000원");
        assert_eq!(load_dashboard(&wb, "Dashboard").unwrap().kpi_cards[2].cached_value, "4건");

        // Reset slicer to All (empty selection)
        apply_slicer(&mut wb, "Dashboard", "region", Vec::new()).unwrap();
        assert_eq!(load_dashboard(&wb, "Dashboard").unwrap().kpi_cards[0].cached_value, "730,000원");
        assert!(wb.sheet("SalesData").unwrap().look.hidden_rows.is_empty());
    }

    #[test]
    fn a_slicer_covers_the_first_record_of_a_sheet_with_named_columns() {
        let mut wb = bi_template();
        // the sample's titles move from row 1 to the column names, as a CSV file has them
        let titles: Vec<String> = (0..wb.sheet("SalesData").unwrap().used_size().1).map(|c| wb.value("SalesData", CellCoord::new(0, c)).display()).collect();
        wb.delete_rows("SalesData", 0, 1).unwrap();
        for (c, t) in titles.iter().enumerate() {
            wb.sheet_mut("SalesData").unwrap().column_mut(c as u32).name = t.clone();
        }
        let slicer = load_dashboard(&wb, "Dashboard").unwrap().slicers[0].clone();
        let first = wb.value("SalesData", CellCoord::new(0, slicer.source_col)).display();
        assert!(dashboard::slicer_options(&wb, &slicer).unwrap().contains(&first));
        let other = dashboard::slicer_options(&wb, &slicer).unwrap().into_iter().find(|o| *o != first).unwrap();
        apply_slicer(&mut wb, "Dashboard", "region", vec![other]).unwrap();
        let sales = wb.sheet("SalesData").unwrap();
        assert!(sales.look.filtered_rows(5, &|at| sales.value(at)).contains(&0));
    }

    #[test]
    fn slicer_preserves_manual_hiding_and_other_column_filters() {
        let mut wb = bi_template();
        wb.sheet_mut("SalesData").unwrap().look.hidden_rows.extend([1, 4]);
        apply_slicer(&mut wb, "Dashboard", "region", vec!["서울".into()]).unwrap();
        let filter = wb.sheet_mut("SalesData").unwrap().look.filter.as_mut().unwrap();
        let other = filter.c1;
        assert!(!filter.values.contains_key(&other));
        filter.criteria.insert(other, ">100000".into());
        apply_slicer(&mut wb, "Dashboard", "region", vec!["*".into()]).unwrap();
        let look = &wb.sheet("SalesData").unwrap().look;
        assert_eq!(look.hidden_rows.iter().copied().collect::<Vec<_>>(), [1, 4]);
        let filter = look.filter.as_ref().unwrap();
        assert_eq!(filter.criteria[&other], ">100000");
        assert!(filter.values.is_empty());
        assert_eq!(load_dashboard(&wb, "Dashboard").unwrap().kpi_cards[0].cached_value, "730,000원");
    }

    #[test]
    fn removing_a_dashboard_preserves_sheet_contents_and_releases_its_filter() {
        let mut wb = bi_template();
        let original = wb.sheet("Dashboard").unwrap().look.to_json_keys();
        wb.set_a1("Dashboard", "N1", "=1+2").unwrap();
        wb.sheet_mut("SalesData").unwrap().look.hidden_rows.insert(3);
        apply_slicer(&mut wb, "Dashboard", "region", vec!["서울".into()]).unwrap();
        let filter = wb.sheet_mut("SalesData").unwrap().look.filter.as_mut().unwrap();
        filter.criteria.insert(3, ">100000".into());
        remove_dashboard(&mut wb, "Dashboard").unwrap();
        assert!(dashboard_sheets(&wb).is_empty());
        assert_eq!(wb.sheet("Dashboard").unwrap().look.to_json_keys(), original);
        assert_eq!(wb.value_a1("Dashboard", "N1").display(), "3");
        assert_eq!(wb.value_a1("Dashboard", "B6").display(), "*");
        assert_eq!(wb.value_a1("Dashboard", "B9").display(), "395000");
        let look = &wb.sheet("SalesData").unwrap().look;
        assert!(look.hidden_rows.contains(&3));
        let filter = look.filter.as_ref().unwrap();
        assert!(filter.values.is_empty());
        assert_eq!(filter.criteria[&3], ">100000");
        assert!(remove_dashboard(&mut wb, "Dashboard").is_err());
    }

    #[test]
    fn reset_and_delete_slicers_keep_other_cards_and_manual_user_edits() {
        let mut wb = bi_template();
        apply_slicer(&mut wb, "Dashboard", "region", vec!["서울".into()]).unwrap();
        reset_slicers(&mut wb, "Dashboard").unwrap();
        assert!(wb.sheet("SalesData").unwrap().look.filter.is_none());
        let spec = load_dashboard(&wb, "Dashboard").unwrap();
        assert_eq!(spec.kpi_cards[0].cached_value, "730,000원");
        assert!(spec.slicers[0].selected.is_empty());
        apply_slicer(&mut wb, "Dashboard", "region", vec!["부산".into()]).unwrap();
        wb.set_a1("Dashboard", "B6", "=1+2").unwrap();
        let filter = wb.sheet_mut("SalesData").unwrap().look.filter.as_mut().unwrap();
        filter.values.insert(0, ["서울".to_string()].into());
        remove_slicer(&mut wb, "Dashboard", 0).unwrap();
        assert_eq!(wb.value_a1("Dashboard", "B6").display(), "3");
        let spec = load_dashboard(&wb, "Dashboard").unwrap();
        assert_eq!(spec.kpi_cards.len(), 3);
        assert!(spec.slicers.is_empty());
        assert!(wb.sheet("SalesData").unwrap().look.filter.as_ref().unwrap().values[&0].contains("서울"));
    }

    #[test]
    fn renaming_a_source_updates_kpis_and_slicers() {
        let mut wb = bi_template();
        wb.rename_sheet("SalesData", "Sales Data").unwrap();
        rename_sheet_references(&mut wb, "SalesData", "Sales Data").unwrap();
        apply_slicer(&mut wb, "Dashboard", "region", vec!["서울".into()]).unwrap();
        let spec = load_dashboard(&wb, "Dashboard").unwrap();
        assert_eq!(spec.slicers[0].source_sheet, "Sales Data");
        assert_eq!(spec.kpi_cards[0].cached_value, "320,000원");
        assert!(wb.sheet("Sales Data").unwrap().look.filter.is_some());
    }

    #[test]
    fn every_bi_function_has_working_example_and_survives_arity_fuzz() {
        let reg = registry_with_bi();
        for info in BiProvider::shared().functions() {
            let ex = info.example.as_deref().unwrap();
            let v = Workbook::with_registry(reg.clone()).evaluate("Sheet1", ex).unwrap();
            assert!(!v.is_error(), "{}: {ex} gave {}", info.name, v.display());
        }
        let args = ["", "1", "1,0", "1,2,3", "{1;2},{\"a\";\"b\"},\"a\"", "-1,-1,-1,-1,-1,-1"];
        let base = Workbook::with_registry(reg);
        for info in BiProvider::shared().functions() {
            for a in args {
                let f = format!("={}({a})", info.name);
                let mut wb = base.clone();
                let r = catch_unwind(AssertUnwindSafe(|| {
                    if wb.set_a1("Sheet1", "E5", &f).is_ok() {
                        wb.recalc();
                    }
                }));
                assert!(r.is_ok(), "BI formula panicked: {f}");
            }
        }
    }
}
