//! BI dashboard metadata persisted in `Sheet.extensions["bi"]`: KPI cards, multi-chart slicers,
//! auto-refresh intervals, reactive refresh engine and a complete BI template workbook.

use aegis_core::json::Json;
use aegis_core::packages::ExtensionSlot;
use aegis_core::present::{Area, AutoFilter, CellStyle, Chart, ChartKind};
use aegis_core::sql;
use aegis_core::{CellCoord, Value, Workbook};
use aegis_packages::forms::{FormField, FormSpec};
use std::collections::{BTreeSet, HashSet};

pub const BI_EXT_KEY: &str = "bi";
pub const BI_EXT_VERSION: &str = "1.0";

#[derive(Clone, Debug, PartialEq)]
pub struct KpiCard {
    pub id: String,
    pub title: String,
    /// Formula evaluated against the workbook (e.g. `=SUM(SalesData!D2:D9)`).
    pub formula: String,
    /// Optional comparison/target formula for delta display (e.g. `=500000`).
    pub target_formula: Option<String>,
    pub suffix: String,
    pub accent_rgb: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Cached display text updated on `refresh_dashboard`.
    pub cached_value: String,
    pub cached_delta: Option<String>,
}

impl KpiCard {
    pub fn new(id: impl Into<String>, title: impl Into<String>, formula: impl Into<String>) -> KpiCard {
        KpiCard {
            id: id.into(),
            title: title.into(),
            formula: formula.into(),
            target_formula: None,
            suffix: String::new(),
            accent_rgb: 0x2563EB,
            x: 16.0,
            y: 16.0,
            w: 220.0,
            h: 96.0,
            cached_value: String::new(),
            cached_delta: None,
        }
    }
}

/// Multi-chart interactive slicer bound to a source sheet column and optional control cell on
/// the dashboard sheet (which formulas and charts reference reactively).
#[derive(Clone, Debug, PartialEq)]
pub struct Slicer {
    pub id: String,
    pub title: String,
    pub source_sheet: String,
    pub source_col: u32,
    /// Selected values (empty = all values active).
    pub selected: Vec<String>,
    /// Optional cell on the dashboard sheet where the active selection is mirrored (`*` for all,
    /// or first value / comma-joined list) so reactive `BI.FILTERED_*` formulas and charts update.
    pub control_cell: Option<String>,
    /// Names/titles of connected charts or target sheets driven by this slicer.
    pub target_charts: Vec<String>,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DashboardSpec {
    pub title: String,
    /// Automatic refresh interval in seconds (`0` = manual refresh only).
    pub auto_refresh_secs: u32,
    pub kpi_cards: Vec<KpiCard>,
    pub slicers: Vec<Slicer>,
}

impl DashboardSpec {
    pub fn to_json(&self) -> Json {
        let s = |v: &str| Json::Str(v.to_string());
        let cards: Vec<Json> = self
            .kpi_cards
            .iter()
            .map(|c| {
                let mut o = Json::Obj(vec![
                    ("id".into(), s(&c.id)),
                    ("title".into(), s(&c.title)),
                    ("formula".into(), s(&c.formula)),
                    ("suffix".into(), s(&c.suffix)),
                    ("accent_rgb".into(), Json::Int(c.accent_rgb as i64)),
                    ("x".into(), Json::Num(c.x as f64)),
                    ("y".into(), Json::Num(c.y as f64)),
                    ("w".into(), Json::Num(c.w as f64)),
                    ("h".into(), Json::Num(c.h as f64)),
                    ("cached_value".into(), s(&c.cached_value)),
                ]);
                if let Some(tf) = &c.target_formula {
                    o.set("target_formula", s(tf));
                }
                if let Some(d) = &c.cached_delta {
                    o.set("cached_delta", s(d));
                }
                o
            })
            .collect();
        let slicers: Vec<Json> = self
            .slicers
            .iter()
            .map(|sl| {
                let mut o = Json::Obj(vec![
                    ("id".into(), s(&sl.id)),
                    ("title".into(), s(&sl.title)),
                    ("source_sheet".into(), s(&sl.source_sheet)),
                    ("source_col".into(), Json::Int(sl.source_col as i64)),
                    ("selected".into(), Json::Arr(sl.selected.iter().map(|v| s(v)).collect())),
                    ("target_charts".into(), Json::Arr(sl.target_charts.iter().map(|v| s(v)).collect())),
                    ("x".into(), Json::Num(sl.x as f64)),
                    ("y".into(), Json::Num(sl.y as f64)),
                    ("w".into(), Json::Num(sl.w as f64)),
                    ("h".into(), Json::Num(sl.h as f64)),
                ]);
                if let Some(cc) = &sl.control_cell {
                    o.set("control_cell", s(cc));
                }
                o
            })
            .collect();
        Json::Obj(vec![
            ("title".into(), s(&self.title)),
            ("auto_refresh_secs".into(), Json::Int(self.auto_refresh_secs as i64)),
            ("kpi_cards".into(), Json::Arr(cards)),
            ("slicers".into(), Json::Arr(slicers)),
        ])
    }

    pub fn from_json(j: &Json) -> DashboardSpec {
        let title = j.str_of("title").unwrap_or("대시보드").to_string();
        let auto_refresh_secs = j.get("auto_refresh_secs").and_then(Json::as_i64).unwrap_or(0).clamp(0, 86_400) as u32;
        let kpi_cards: Vec<KpiCard> = j
            .get("kpi_cards")
            .and_then(Json::as_arr)
            .unwrap_or(&[])
            .iter()
            .filter_map(|c| {
                Some(KpiCard {
                    id: c.str_of("id")?.to_string(),
                    title: c.str_of("title").unwrap_or("KPI").to_string(),
                    formula: c.str_of("formula").unwrap_or("").to_string(),
                    target_formula: c.str_of("target_formula").map(str::to_string).filter(|s| !s.is_empty()),
                    suffix: c.str_of("suffix").unwrap_or("").to_string(),
                    accent_rgb: c.get("accent_rgb").and_then(Json::as_i64).unwrap_or(0x2563EB) as u32,
                    x: c.get("x").and_then(Json::as_f64).unwrap_or(16.0) as f32,
                    y: c.get("y").and_then(Json::as_f64).unwrap_or(16.0) as f32,
                    w: c.get("w").and_then(Json::as_f64).unwrap_or(220.0) as f32,
                    h: c.get("h").and_then(Json::as_f64).unwrap_or(96.0) as f32,
                    cached_value: c.str_of("cached_value").unwrap_or("").to_string(),
                    cached_delta: c.str_of("cached_delta").map(str::to_string).filter(|s| !s.is_empty()),
                })
            })
            .collect();
        let slicers: Vec<Slicer> = j
            .get("slicers")
            .and_then(Json::as_arr)
            .unwrap_or(&[])
            .iter()
            .filter_map(|sl| {
                Some(Slicer {
                    id: sl.str_of("id")?.to_string(),
                    title: sl.str_of("title").unwrap_or("슬라이서").to_string(),
                    source_sheet: sl.str_of("source_sheet")?.to_string(),
                    source_col: sl.get("source_col").and_then(Json::as_i64).unwrap_or(0).max(0) as u32,
                    selected: sl.get("selected").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(str::to_string).collect(),
                    control_cell: sl.str_of("control_cell").map(str::to_string).filter(|s| !s.is_empty()),
                    target_charts: sl.get("target_charts").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(str::to_string).collect(),
                    x: sl.get("x").and_then(Json::as_f64).unwrap_or(16.0) as f32,
                    y: sl.get("y").and_then(Json::as_f64).unwrap_or(130.0) as f32,
                    w: sl.get("w").and_then(Json::as_f64).unwrap_or(200.0) as f32,
                    h: sl.get("h").and_then(Json::as_f64).unwrap_or(140.0) as f32,
                })
            })
            .collect();
        DashboardSpec { title, auto_refresh_secs, kpi_cards, slicers }
    }
}

/// Loads the BI `DashboardSpec` from `sheet.extensions["bi"]`, if the sheet is a BI dashboard.
pub fn load_dashboard(wb: &Workbook, sheet_name: &str) -> Option<DashboardSpec> {
    let sh = wb.sheet(sheet_name)?;
    let slot = sh.extensions.get(BI_EXT_KEY)?;
    let j = slot.data_json().ok()?;
    Some(DashboardSpec::from_json(&j))
}

/// Saves `spec` into `sheet.extensions["bi"]`, creating the sheet if needed.
pub fn save_dashboard(wb: &mut Workbook, sheet_name: &str, spec: &DashboardSpec) -> Result<(), String> {
    if wb.sheet(sheet_name).is_none() {
        wb.add_sheet(sheet_name)?;
    }
    if let Some(sh) = wb.sheet_mut(sheet_name) {
        sh.extensions.insert(BI_EXT_KEY.to_string(), ExtensionSlot::new(BI_EXT_VERSION, spec.to_json()));
    }
    Ok(())
}

/// Lists all BI dashboard sheet names in `wb`.
pub fn dashboard_sheets(wb: &Workbook) -> Vec<String> {
    wb.sheets().iter().filter(|s| s.extensions.contains_key(BI_EXT_KEY)).map(|s| s.name.clone()).collect()
}

/// Collects distinct non-empty values for a slicer's source column (never reads encrypted columns).
pub fn slicer_options(wb: &Workbook, slicer: &Slicer) -> Result<Vec<String>, String> {
    let sh = wb.sheet(&slicer.source_sheet).ok_or_else(|| format!("slicer source sheet '{}' not found", slicer.source_sheet))?;
    if sh.is_encrypted(slicer.source_col) {
        return Err("slicers cannot target encrypted columns".into());
    }
    let (rows, _) = sh.used_size();
    let mut vals = BTreeSet::new();
    for r in u64::from(!sh.names_are_titles())..rows {
        let v = sh.value(CellCoord::new(r, slicer.source_col)).display();
        if !v.is_empty() {
            vals.insert(v);
        }
    }
    Ok(vals.into_iter().collect())
}

/// Builds a shared `FormSpec` dialog for choosing values on a slicer.
pub fn slicer_form(wb: &Workbook, dash_sheet: &str, slicer_id: &str) -> Result<FormSpec, String> {
    let spec = load_dashboard(wb, dash_sheet).ok_or_else(|| format!("'{dash_sheet}' is not a BI dashboard"))?;
    let sl = spec.slicers.iter().find(|s| s.id == slicer_id).ok_or_else(|| format!("slicer '{slicer_id}' not found"))?;
    let options = slicer_options(wb, sl)?;
    let all_on = sl.selected.is_empty();
    let items: Vec<(String, bool)> = options.into_iter().map(|opt| (opt.clone(), all_on || sl.selected.iter().any(|s| s.eq_ignore_ascii_case(&opt)))).collect();
    Ok(FormSpec {
        title: format!("슬라이서 필터 — {}", sl.title),
        ok_label: "적용".into(),
        fields: vec![
            FormField::Info {
                text: format!("원본: '{}' ({}개 차트 연동). 모두 선택하거나 모두 해제하면 전체 보기로 돌아갑니다.", sl.source_sheet, sl.target_charts.len()),
            },
            FormField::List { key: "selected".into(), label: "표시할 항목".into(), items },
        ],
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RefreshReport {
    pub dashboards_refreshed: usize,
    pub kpis_updated: usize,
    pub slicers_applied: usize,
}

/// Update references inside the BI extension after a sheet has been renamed.
pub fn rename_sheet_references(wb: &mut Workbook, old: &str, new: &str) -> Result<(), String> {
    use aegis_core::formula::rewrite::rename_sheet;
    for sheet in dashboard_sheets(wb) {
        let Some(mut spec) = load_dashboard(wb, &sheet) else { continue };
        let before = spec.clone();
        for sl in &mut spec.slicers {
            if sl.source_sheet.eq_ignore_ascii_case(old) {
                sl.source_sheet = new.into();
            }
        }
        for card in &mut spec.kpi_cards {
            card.formula = rename_sheet(&card.formula, old, new);
            if let Some(target) = &mut card.target_formula {
                *target = rename_sheet(target, old, new);
            }
        }
        if spec != before {
            save_dashboard(wb, &sheet, &spec)?;
        }
    }
    Ok(())
}

fn control_text(sl: &Slicer) -> String {
    if sl.selected.is_empty() {
        "*".into()
    } else {
        aegis_core::value::input_text(&Value::text(sl.selected.join(",")))
    }
}

// Only undo the filter and control value that this slicer actually wrote.
// Users can edit either one independently after the last dashboard refresh.
fn release_slicer(wb: &mut Workbook, sheet: &str, sl: &Slicer) {
    if sl.selected.is_empty() {
        return;
    }
    if let Some(at) = sl.control_cell.as_deref().and_then(CellCoord::from_a1) {
        if wb.sheet(sheet).is_some_and(|s| !s.is_encrypted(at.col))
            && wb.input(sheet, at).is_some_and(|text| text == control_text(sl) || text == sl.selected.join(","))
        {
            let _ = wb.set(sheet, at, "*");
        }
    }
    let Some(source) = wb.sheet_mut(&sl.source_sheet) else { return };
    let Some(filter) = &mut source.look.filter else { return };
    let Some(values) = filter.values.get(&sl.source_col) else { return };
    if filter.criteria.get(&sl.source_col).is_some_and(String::is_empty) || !values.iter().all(|v| sl.selected.iter().any(|s| s.trim().eq_ignore_ascii_case(v)))
    {
        return;
    }
    filter.values.remove(&sl.source_col);
    filter.periods.remove(&sl.source_col);
    if !filter.is_active() {
        source.look.filter = None;
    }
}

/// Remove BI overlays and release their filters. Ordinary cells and charts belong to the sheet.
pub fn remove_dashboard(wb: &mut Workbook, sheet: &str) -> Result<(), String> {
    let spec = load_dashboard(wb, sheet).ok_or("현재 시트는 BI 대시보드가 아닙니다.")?;
    for sl in &spec.slicers {
        release_slicer(wb, sheet, sl);
    }
    wb.sheet_mut(sheet).ok_or("시트를 찾을 수 없습니다.")?.extensions.remove(BI_EXT_KEY);
    wb.recalc();
    Ok(())
}

/// Remove a single slicer without leaving a hidden filter on the source sheet.
pub fn remove_slicer(wb: &mut Workbook, sheet: &str, index: usize) -> Result<(), String> {
    let mut spec = load_dashboard(wb, sheet).ok_or("현재 시트는 BI 대시보드가 아닙니다.")?;
    let sl = spec.slicers.get(index).ok_or("슬라이서를 찾을 수 없습니다.")?;
    release_slicer(wb, sheet, sl);
    spec.slicers.remove(index);
    save_dashboard(wb, sheet, &spec)?;
    refresh_dashboard(wb, sheet).map(|_| ())
}

pub fn reset_slicers(wb: &mut Workbook, sheet: &str) -> Result<(), String> {
    let mut spec = load_dashboard(wb, sheet).ok_or("현재 시트는 BI 대시보드가 아닙니다.")?;
    for sl in &mut spec.slicers {
        release_slicer(wb, sheet, sl);
        sl.selected.clear();
    }
    save_dashboard(wb, sheet, &spec)?;
    refresh_dashboard(wb, sheet).map(|_| ())
}

/// Updates a slicer's selected values and immediately refreshes the dashboard (auto-filters,
/// control cells, pivots, bound SQL views, formulas and KPI cards).
pub fn apply_slicer(wb: &mut Workbook, dash_sheet: &str, slicer_id: &str, selected: Vec<String>) -> Result<RefreshReport, String> {
    let mut spec = load_dashboard(wb, dash_sheet).ok_or_else(|| format!("'{dash_sheet}' is not a BI dashboard"))?;
    let sl = spec.slicers.iter_mut().find(|s| s.id == slicer_id).ok_or_else(|| format!("slicer '{slicer_id}' not found"))?;
    release_slicer(wb, dash_sheet, sl);
    sl.selected = selected.into_iter().filter(|s| !s.trim().is_empty() && s.trim() != "*").collect();
    save_dashboard(wb, dash_sheet, &spec)?;
    refresh_dashboard(wb, dash_sheet)
}

/// Formats numeric KPI values with thousand separators (e.g. `730000` -> `730,000`), leaving
/// non-numeric strings untouched.
fn format_kpi_value(val: &Value) -> String {
    let Some(x) = val.as_f64() else { return val.display() };
    if !x.is_finite() {
        return val.display();
    }
    let neg = x < 0.0;
    let abs = x.abs();
    let rounded = if let Value::Int(n, _) = val {
        n.unsigned_abs().to_string()
    } else if let Value::Decimal(d, _) = val {
        d.round_dp(2).unwrap_or(*d).abs().to_string()
    } else if (abs - abs.round()).abs() < 1e-9 && abs < 1e15 {
        format!("{}", abs.round() as u64)
    } else {
        let s = format!("{abs:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    let (int_part, frac_part) = match rounded.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rounded.as_str(), None),
    };
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3 + 2);
    if neg && rounded != "0" {
        grouped.push('-');
    }
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (int_part.len() - idx) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    if let Some(f) = frac_part {
        grouped.push('.');
        grouped.push_str(f);
    }
    grouped
}

#[test]
fn kpi_display_preserves_large_integers_and_decimal_rounding() {
    assert_eq!(format_kpi_value(&Value::int(9007199254740993)), "9,007,199,254,740,993");
    assert_eq!(format_kpi_value(&aegis_core::value::parse_input("9007199254740993.126")), "9,007,199,254,740,993.13");
    assert_eq!(format_kpi_value(&Value::num(-0.0001)), "0");
}

/// Refreshes one BI dashboard sheet:
/// 1. Applies every slicer's selection to its `source_sheet` AutoFilter and writes
///    its reactive `control_cell` (if configured),
/// 2. Refreshes bound SQL views & live pivot tables,
/// 3. Recalculates workbook formulas,
/// 4. Evaluates every KPI card (`formula` and optional `target_formula` delta) and persists cached values.
pub fn refresh_dashboard(wb: &mut Workbook, dash_sheet: &str) -> Result<RefreshReport, String> {
    let mut spec = load_dashboard(wb, dash_sheet).ok_or_else(|| format!("'{dash_sheet}' is not a BI dashboard"))?;
    let mut rep = RefreshReport { dashboards_refreshed: 1, kpis_updated: 0, slicers_applied: 0 };

    // 1. Apply each slicer (mirror to control cell + apply non-destructive AutoFilter on source sheet)
    let mut source_filters: std::collections::BTreeMap<String, Vec<(u32, HashSet<String>)>> = std::collections::BTreeMap::new();
    for sl in &spec.slicers {
        if let Some(at) = sl.control_cell.as_deref().and_then(CellCoord::from_a1) {
            let text = control_text(sl);
            // A control cell may have been repurposed since setup. Never overwrite a user edit.
            if wb.sheet(dash_sheet).is_some_and(|s| !s.is_encrypted(at.col)) && matches!(wb.input(dash_sheet, at), None | Some("*")) {
                wb.set(dash_sheet, at, &text)?;
            }
        }
        if !sl.selected.is_empty() {
            let set = sl.selected.iter().map(|s| s.trim().to_ascii_lowercase()).collect();
            source_filters.entry(sl.source_sheet.clone()).or_default().push((sl.source_col, set));
        }
        rep.slicers_applied += 1;
    }

    for (src_name, col_sets) in source_filters {
        if let Some(sh) = wb.sheet_mut(&src_name) {
            let (used_r, used_c) = sh.used_size();
            if used_c == 0 {
                continue;
            }
            // AutoFilter already drives row visibility. Duplicating its rows into
            // hidden_rows makes them indistinguishable from manual user choices.
            let mut af = sh.look.filter.take().unwrap_or_else(|| AutoFilter { c1: used_c - 1, ..Default::default() });
            // a filter made here (the user's own have criteria) follows where the titles are
            if af.header_row == 0 && af.criteria.is_empty() && af.held.is_empty() {
                af.names_as_titles = sh.names_are_titles();
            }
            for (col, set) in col_sets {
                if sh.is_encrypted(col) || col >= used_c || af.criteria.get(&col).is_some_and(String::is_empty) || af.held.contains_key(&col) {
                    continue;
                }
                // AutoFilter compares exact display strings, BI selections ignore ASCII case.
                let labels =
                    (af.first_row()..used_r).map(|r| sh.value(CellCoord::new(r, col)).display()).filter(|s| set.contains(&s.to_ascii_lowercase())).collect();
                af.c0 = af.c0.min(col);
                af.c1 = af.c1.max(col);
                af.values.insert(col, labels);
                af.periods.remove(&col);
            }
            sh.look.filter = af.is_active().then_some(af);
        }
    }

    // 2. Refresh bound SQL views & live pivots, then recalculate
    let _ = wb.refresh_all_queries(&sql::SqlOptions::default(), "bi");
    let _ = wb.refresh_all_pivots();
    wb.recalc();

    // 3. Evaluate KPI cards and cache their displayed values & deltas
    for card in &mut spec.kpi_cards {
        if card.formula.trim().is_empty() {
            continue;
        }
        let val = wb.evaluate(dash_sheet, &card.formula).unwrap_or_default();
        let disp = format_kpi_value(&val);
        card.cached_value = if card.suffix.is_empty() { disp } else { format!("{disp}{}", card.suffix) };
        card.cached_delta = None;
        if let Some(ref tf) = card.target_formula {
            if let Ok(tv) = wb.evaluate(dash_sheet, tf) {
                if let (Some(a), Some(t)) = (val.as_f64(), tv.as_f64()) {
                    if t.abs() > 1e-12 {
                        let pct = (a - t) / t.abs() * 100.0;
                        let arrow = if pct >= 0.0 { "▲" } else { "▼" };
                        card.cached_delta = Some(format!("{arrow} {:+.1}% (목표 대비)", pct));
                    }
                }
            }
        }
        rep.kpis_updated += 1;
    }

    save_dashboard(wb, dash_sheet, &spec)?;
    Ok(rep)
}

/// Refreshes ALL BI dashboards in `wb` (called by auto-refresh timers and manual Refresh All).
pub fn refresh_all_dashboards(wb: &mut Workbook) -> RefreshReport {
    let mut total = RefreshReport::default();
    for sh in dashboard_sheets(wb) {
        if let Ok(r) = refresh_dashboard(wb, &sh) {
            total.dashboards_refreshed += r.dashboards_refreshed;
            total.kpis_updated += r.kpis_updated;
            total.slicers_applied += r.slicers_applied;
        }
    }
    total
}

/// Builds a complete BI Dashboard template (`Dashboard` first + `SalesData`, with 3 KPI cards,
/// 1 Region slicer connected to 2 live charts cleanly laid out with zero overlap, and 60s auto-refresh).
pub fn bi_template() -> Workbook {
    let mut wb = Workbook::empty();
    wb.register_provider(crate::provider());
    let _ = wb.add_sheet("Dashboard");
    let _ = wb.add_sheet("SalesData");

    let rows: &[(&str, &str, &str, &str, &str)] = &[
        ("Region", "Category", "Quarter", "Revenue", "Cost"),
        ("서울", "소프트웨어", "Q1", "180000", "70000"),
        ("서울", "하드웨어", "Q2", "140000", "90000"),
        ("부산", "소프트웨어", "Q1", "120000", "50000"),
        ("부산", "하드웨어", "Q2", "110000", "65000"),
        ("대구", "소프트웨어", "Q1", "95000", "42000"),
        ("대구", "하드웨어", "Q2", "85000", "54000"),
    ];
    for (r, (reg, cat, q, rev, cost)) in rows.iter().enumerate() {
        let rr = r as u64;
        for (c, val) in [reg, cat, q, rev, cost].iter().enumerate() {
            let _ = wb.set("SalesData", CellCoord::new(rr, c as u32), val);
        }
    }

    // Rows 1-5 are dedicated to the top KPI & Slicer card band; reactive summary tables sit cleanly below (row 6+)
    let _ = wb.set_a1("Dashboard", "A6", "선택 지역");
    let _ = wb.set_a1("Dashboard", "B6", "*");

    let _ = wb.set_a1("Dashboard", "A8", "분기");
    let _ = wb.set_a1("Dashboard", "B8", "매출");
    let _ = wb.set_a1("Dashboard", "A9", "Q1");
    let _ = wb.set_a1("Dashboard", "B9", "=BI.FILTERED_SUM(SalesData!D2:D7, SalesData!A2:A7, $B$6, SalesData!C2:C7, A9)");
    let _ = wb.set_a1("Dashboard", "A10", "Q2");
    let _ = wb.set_a1("Dashboard", "B10", "=BI.FILTERED_SUM(SalesData!D2:D7, SalesData!A2:A7, $B$6, SalesData!C2:C7, A10)");

    let _ = wb.set_a1("Dashboard", "A12", "분류");
    let _ = wb.set_a1("Dashboard", "B12", "매출");
    let _ = wb.set_a1("Dashboard", "A13", "소프트웨어");
    let _ = wb.set_a1("Dashboard", "B13", "=BI.FILTERED_SUM(SalesData!D2:D7, SalesData!A2:A7, $B$6, SalesData!B2:B7, A13)");
    let _ = wb.set_a1("Dashboard", "A14", "하드웨어");
    let _ = wb.set_a1("Dashboard", "B14", "=BI.FILTERED_SUM(SalesData!D2:D7, SalesData!A2:A7, $B$6, SalesData!B2:B7, A14)");

    if let Some(sh) = wb.sheet_mut("Dashboard") {
        sh.column_mut(0).width_px = 108;
        sh.column_mut(1).width_px = 104;
        let hdr = CellStyle { bold: true, fill_color: Some(0xE8F1FB), ..Default::default() };
        let filter_lbl = CellStyle { bold: true, fill_color: Some(0xE6F4EA), ..Default::default() };
        let num = CellStyle { num_format: "#,##0".into(), ..Default::default() };
        for a1 in ["A8", "B8", "A12", "B12"] {
            if let Some(c) = CellCoord::from_a1(a1) {
                sh.look.styles.set(c, hdr.clone());
            }
        }
        if let Some(c) = CellCoord::from_a1("A6") {
            sh.look.styles.set(c, filter_lbl);
        }
        for a1 in ["B9", "B10", "B13", "B14"] {
            if let Some(c) = CellCoord::from_a1(a1) {
                sh.look.styles.set(c, num.clone());
            }
        }

        // Two charts neatly arranged side-by-side in D6..L19 so both fit completely inside a 1280px window
        let mut ch1 = Chart::new(ChartKind::Column, Area::new(CellCoord::new(7, 0), CellCoord::new(9, 1)), CellCoord::new(5, 3));
        ch1.title = "분기별 매출".into();
        ch1.width = 390;
        ch1.height = 280;
        ch1.labels = true;
        let mut ch2 = Chart::new(ChartKind::Pie, Area::new(CellCoord::new(11, 0), CellCoord::new(13, 1)), CellCoord::new(5, 7));
        ch2.title = "분류별 매출".into();
        ch2.width = 390;
        ch2.height = 280;
        ch2.labels = true;
        sh.look.charts.push(ch1);
        sh.look.charts.push(ch2);
    }

    let mut k1 = KpiCard::new("rev", "총 매출 (필터 반영)", "=BI.FILTERED_SUM(SalesData!D2:D7, SalesData!A2:A7, $B$6)");
    k1.target_formula = Some("=650000".into());
    k1.suffix = "원".into();
    k1.x = 16.0;
    k1.y = 10.0;
    k1.w = 232.0;
    k1.h = 100.0;

    let mut k2 = KpiCard::new("cost", "총 비용 (필터 반영)", "=BI.FILTERED_SUM(SalesData!E2:E7, SalesData!A2:A7, $B$6)");
    k2.accent_rgb = 0xD97706;
    k2.suffix = "원".into();
    k2.x = 262.0;
    k2.y = 10.0;
    k2.w = 232.0;
    k2.h = 100.0;

    let mut k3 = KpiCard::new("cnt", "선택 건수", "=BI.FILTERED_COUNT(SalesData!A2:A7, $B$6)");
    k3.accent_rgb = 0x059669;
    k3.suffix = "건".into();
    k3.x = 508.0;
    k3.y = 10.0;
    k3.w = 232.0;
    k3.h = 100.0;

    let slicer = Slicer {
        id: "region".into(),
        title: "지역 슬라이서".into(),
        source_sheet: "SalesData".into(),
        source_col: 0,
        selected: Vec::new(),
        control_cell: Some("B6".into()),
        target_charts: vec!["분기별 매출".into(), "분류별 매출".into()],
        x: 754.0,
        y: 10.0,
        w: 260.0,
        h: 100.0,
    };

    let spec = DashboardSpec { title: "매출 BI 대시보드".into(), auto_refresh_secs: 60, kpi_cards: vec![k1, k2, k3], slicers: vec![slicer] };
    let _ = save_dashboard(&mut wb, "Dashboard", &spec);
    let _ = refresh_dashboard(&mut wb, "Dashboard");
    wb
}
