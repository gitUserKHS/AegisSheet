//! UI commands, dialogs, BI dashboard canvas rendering and third-party package management for
//! AegisSheet's modular package architecture (WASM/process packages, Economics, DB, BI).

use super::form::{form, run_form_spec, Field};
use super::gfx::{Font, Gfx, TextSpec};
use super::menus::{cmd, Item};
use super::{confirm_discard, console, database_ui, sys, with, App, Lay, TIMER_BI_REFRESH};
use aegis_bi::{DashboardSpec, KpiCard, Slicer};
use aegis_core::present::ChartKind;
use aegis_core::wasm::WasmPolicy;
use aegis_core::{CellCoord, StrongType, Workbook};
use aegis_db::{DbColumnDef, FkAction, ForeignKey, TableDef};
use aegis_io::xlsx::PackageFormulaExport;
use aegis_packages::forms::FormSubmission;
use aegis_packages::manifest::BundleKind;
use aegis_packages::process_pkg;
use aegis_packages::{InstallPolicy, PackageStore};
use aegis_security::KeyStore;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::HFONT;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer, IDYES, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO};

// ---- command ids (1100+ range, collision-free with menus/extra/inspect/assist) -------------------

pub const ID_PKG_MANAGE: usize = 1100;

pub const ID_DB_DEFINE_TABLE: usize = 1101;
pub const ID_DB_CHECK: usize = 1102;
pub const ID_DB_INPUT_FORM: usize = 1103;
pub const ID_DB_SQL_WRITE: usize = 1104;
pub const ID_DB_REPORT: usize = 1105;
pub const ID_DB_TEMPLATE: usize = 1106;
pub const ID_DB_IMPORT: usize = 1107;
pub const ID_DB_EXPORT: usize = 1108;
pub const ID_DB_EDIT_RECORD: usize = 1109;
pub const ID_DB_DELETE_RECORD: usize = 1121;
pub const ID_DB_GROUP_REPORT: usize = 1122;
pub const ID_DB_QUERY: usize = 1123;

pub const ID_BI_NEW_DASHBOARD: usize = 1110;
pub const ID_BI_ADD_KPI: usize = 1111;
pub const ID_BI_ADD_SLICER: usize = 1112;
pub const ID_BI_APPLY_SLICER: usize = 1113;
pub const ID_BI_REFRESH: usize = 1114;
pub const ID_BI_AUTO_REFRESH: usize = 1115;
pub const ID_BI_TEMPLATE: usize = 1116;

pub const ID_BI_REMOVE: usize = 1117;
pub const ID_BI_REMOVE_ITEM: usize = 1118;
pub const ID_BI_RESET_SLICERS: usize = 1119;
pub const ID_DB_UNREGISTER: usize = 1124;

pub const ID_ECON_GUIDE: usize = 1120;

pub const ID_STATA_CONSOLE: usize = 1130;
pub const ID_MATLAB_CONSOLE: usize = 1131;

/// Maps package-specific command IDs to their owning package ID (for menu profile filtering).
pub fn command_package(id: usize) -> Option<&'static str> {
    match id {
        ID_DB_DEFINE_TABLE | ID_DB_UNREGISTER | ID_DB_CHECK | ID_DB_INPUT_FORM | ID_DB_SQL_WRITE | ID_DB_REPORT | ID_DB_TEMPLATE => Some("db"),
        ID_DB_IMPORT | ID_DB_EXPORT | ID_DB_EDIT_RECORD | ID_DB_DELETE_RECORD | ID_DB_GROUP_REPORT | ID_DB_QUERY => Some("db"),
        ID_STATA_CONSOLE => Some("stata"),
        ID_MATLAB_CONSOLE => Some("matlab"),
        ID_BI_NEW_DASHBOARD | ID_BI_ADD_KPI | ID_BI_ADD_SLICER | ID_BI_APPLY_SLICER | ID_BI_REFRESH | ID_BI_AUTO_REFRESH | ID_BI_TEMPLATE => Some("bi"),
        ID_BI_REMOVE | ID_BI_REMOVE_ITEM | ID_BI_RESET_SLICERS => Some("bi"),
        ID_ECON_GUIDE => Some("econ"),
        _ => None,
    }
}

/// Menu items added under "삽입(&I)" (filtered automatically by the active feature profile).
pub fn insert_items() -> Vec<Item> {
    vec![cmd(ID_DB_TEMPLATE, "DB 관계형 예제 통합 문서"), cmd(ID_BI_TEMPLATE, "BI 대시보드 예제 통합 문서")]
}

/// Menu items added under "데이터(&D)" (filtered automatically by the active feature profile).
pub fn data_items() -> Vec<Item> {
    vec![
        Item::Sep,
        Item::Sub(
            "관계형 데이터베이스 (DB)".into(),
            vec![
                cmd(ID_DB_IMPORT, "Access·SQLite 파일 가져오기..."),
                cmd(ID_DB_EXPORT, "SQLite 파일로 내보내기..."),
                Item::Sep,
                cmd(ID_DB_DEFINE_TABLE, "현재 시트를 DB 표로 지정..."),
                cmd(ID_DB_UNREGISTER, "현재 시트의 DB 표 지정 해제..."),
                cmd(ID_DB_CHECK, "관계 무결성 검사 (PK/FK/형식)"),
                cmd(ID_DB_QUERY, "SQL 쿼리 창..."),
                Item::Sep,
                cmd(ID_DB_INPUT_FORM, "레코드 입력 폼 (초안 브랜치)..."),
                cmd(ID_DB_EDIT_RECORD, "선택한 행의 레코드 수정..."),
                cmd(ID_DB_DELETE_RECORD, "선택한 행의 레코드 삭제..."),
                cmd(ID_DB_SQL_WRITE, "SQL 쓰기 — INSERT/UPDATE/DELETE (초안)..."),
                Item::Sep,
                cmd(ID_DB_GROUP_REPORT, "그룹 보고서 (소계·총계)..."),
                cmd(ID_DB_REPORT, "피벗·차트 보고서 생성..."),
            ],
        ),
        Item::Sub(
            "BI 대시보드".into(),
            vec![
                cmd(ID_BI_NEW_DASHBOARD, "현재 시트를 BI 대시보드로 지정"),
                cmd(ID_BI_REMOVE, "BI 지정 해제 및 일반 시트로 전환..."),
                Item::Sep,
                cmd(ID_BI_ADD_KPI, "KPI 카드 추가..."),
                cmd(ID_BI_ADD_SLICER, "슬라이서 추가..."),
                cmd(ID_BI_REMOVE_ITEM, "KPI 카드 또는 슬라이서 삭제..."),
                Item::Sep,
                cmd(ID_BI_APPLY_SLICER, "슬라이서 필터 적용..."),
                cmd(ID_BI_RESET_SLICERS, "현재 시트의 슬라이서 필터 모두 해제"),
                Item::Sep,
                cmd(ID_BI_REFRESH, "모든 대시보드 지금 새로 고침"),
                cmd(ID_BI_AUTO_REFRESH, "자동 새로 고침 간격 설정..."),
            ],
        ),
        cmd(ID_ECON_GUIDE, "계량경제 함수 안내 (ECON.*)..."),
        cmd(ID_STATA_CONSOLE, "Stata 명령 창..."),
        cmd(ID_MATLAB_CONSOLE, "MATLAB 명령 창..."),
    ]
}

pub fn sheet_menu_items(a: &App) -> Vec<Item> {
    let mut items = Vec::new();
    if a.settings.packages.is_enabled("bi") && a.view.sheet().extensions.contains_key(aegis_bi::BI_EXT_KEY) {
        items.push(cmd(ID_BI_REMOVE, "BI 지정 해제 및 일반 시트로 전환..."));
    }
    if a.settings.packages.is_enabled("db") && aegis_db::load_schema(&a.view.wb).table(&a.view.sheet_name()).is_some() {
        items.push(cmd(ID_DB_UNREGISTER, "DB 표 지정 해제..."));
    }
    items
}

pub fn enable_sheet_commands(a: &App, enable: impl Fn(usize, bool)) {
    let sheet = a.view.sheet_name();
    let spec = aegis_bi::load_dashboard(&a.view.wb, &sheet);
    enable(ID_BI_NEW_DASHBOARD, !a.view.sheet().extensions.contains_key(aegis_bi::BI_EXT_KEY));
    enable(ID_BI_REMOVE, spec.is_some());
    enable(ID_BI_AUTO_REFRESH, spec.is_some());
    enable(ID_BI_APPLY_SLICER, spec.as_ref().is_some_and(|d| !d.slicers.is_empty()));
    enable(ID_BI_REMOVE_ITEM, spec.as_ref().is_some_and(|d| !d.slicers.is_empty() || !d.kpi_cards.is_empty()));
    enable(ID_BI_RESET_SLICERS, spec.is_some_and(|d| d.slicers.iter().any(|s| !s.selected.is_empty())));
    enable(ID_BI_REFRESH, a.view.wb.sheets().iter().any(|s| s.extensions.contains_key(aegis_bi::BI_EXT_KEY)));
    enable(ID_DB_UNREGISTER, aegis_db::load_schema(&a.view.wb).table(&sheet).is_some());
}

/// Dispatches package manager, DB, BI and Economics commands. Returns `true` if handled.
pub fn command(hwnd: HWND, id: usize) -> bool {
    match id {
        ID_PKG_MANAGE => manage_packages(hwnd),
        ID_DB_DEFINE_TABLE => db_define_table(hwnd),
        ID_DB_CHECK => db_check_integrity(hwnd),
        ID_DB_INPUT_FORM => db_input_form(hwnd),
        ID_DB_SQL_WRITE => db_sql_write(hwnd),
        ID_DB_REPORT => db_create_report(hwnd),
        ID_DB_TEMPLATE => {
            if confirm_discard(hwnd) {
                with(|a| {
                    a.open_workbook(aegis_db::db_template(), KeyStore::new(), None);
                    a.say("DB 예제 통합 문서: Customers · Orders (기본 키·외래 키·저장 쿼리)", false);
                });
            }
        }
        ID_BI_NEW_DASHBOARD => {
            with(init_dashboard);
        }
        ID_BI_REMOVE | ID_DB_UNREGISTER => remove_designation(hwnd, id),
        ID_BI_REMOVE_ITEM => remove_item(hwnd),
        ID_BI_RESET_SLICERS => {
            with(|a| edit_sheet(a, "슬라이서 필터 모두 해제", aegis_bi::reset_slicers));
        }
        ID_BI_ADD_KPI => bi_add_kpi(hwnd),
        ID_BI_ADD_SLICER => bi_add_slicer(hwnd),
        ID_BI_APPLY_SLICER => bi_pick_and_apply_slicer(hwnd),
        ID_BI_REFRESH => bi_refresh_all(hwnd),
        ID_BI_AUTO_REFRESH => bi_set_auto_refresh(hwnd),
        ID_BI_TEMPLATE => {
            if confirm_discard(hwnd) {
                with(|a| {
                    a.open_workbook(aegis_bi::bi_template(), KeyStore::new(), None);
                    if let Some(idx) = a.view.wb.sheet_index("Dashboard") {
                        a.view.select_sheet(idx);
                    }
                    a.say("BI 대시보드 예제: KPI 카드 3개 · 지역 슬라이서(클릭하여 필터) · 연동 차트 2개", false);
                    a.refresh(false);
                });
            }
        }
        ID_ECON_GUIDE => econ_guide(hwnd),
        ID_DB_IMPORT => database_ui::import(hwnd),
        ID_DB_EXPORT => database_ui::export(hwnd),
        ID_DB_EDIT_RECORD => database_ui::edit_record(hwnd),
        ID_DB_DELETE_RECORD => database_ui::delete_record(hwnd),
        ID_DB_GROUP_REPORT => database_ui::group_report(hwnd),
        ID_DB_QUERY => console::open(hwnd, console::Lang::Sql),
        ID_STATA_CONSOLE => console::open(hwnd, console::Lang::Stata),
        ID_MATLAB_CONSOLE => console::open(hwnd, console::Lang::Matlab),
        _ => return false,
    }
    true
}

// ---- BI Dashboard Rendering, Hit-Testing & Auto-Refresh Timer ------------------------------------

/// Origin `(ox, oy)` of cell `A1` in window DIPs so BI cards & slicers scroll cleanly with the grid.
fn bi_origin(a: &App, l: &Lay) -> Option<(f32, f32)> {
    Some((l.cells_x + a.col_x(0), l.cells_y + a.row_y(0)?))
}

/// Paints KPI cards and Slicer cards on a BI dashboard sheet (inside the grid cell clip region).
pub fn paint_bi_dashboard(a: &App, g: &Gfx, l: &Lay) {
    let sheet_name = a.view.sheet_name();
    let Some(spec) = aegis_bi::load_dashboard(&a.view.wb, &sheet_name) else { return };
    let Some((ox, oy)) = bi_origin(a, l) else { return };
    let p = &a.pal;
    let z = a.view.zoom;
    let card_bg = if a.settings.dark { 0x1A2230 } else { 0xFFFFFF };
    let card_shadow = if a.settings.dark { 0x070B12 } else { 0xCBD5E1 };
    let pill_bg = if a.settings.dark { 0x243044 } else { 0xEFF6FF };
    let pos_green = if a.settings.dark { 0x34D399 } else { 0x059669 };
    let hdr_left = TextSpec { family: "Segoe UI", size: (11.5 * z).clamp(9.0, 18.0), bold: true, italic: false, underline: false, align: 0, wrap: false };
    let hdr_right = TextSpec { family: "Segoe UI", size: (11.0 * z).clamp(9.0, 16.0), bold: true, italic: false, underline: false, align: 2, wrap: false };
    let val_spec = TextSpec { family: "Segoe UI", size: (19.0 * z).clamp(11.0, 32.0), bold: true, italic: false, underline: false, align: 0, wrap: false };
    let sel_spec = TextSpec { family: "Segoe UI", size: (12.0 * z).clamp(9.0, 18.0), bold: true, italic: false, underline: false, align: 0, wrap: false };

    for card in &spec.kpi_cards {
        let (x, y, w, h) = (ox + card.x * z, oy + card.y * z, card.w * z, card.h * z);
        if x > l.cells_x + l.cells_w || y > l.cells_y + l.cells_h || x + w < l.cells_x || y + h < l.cells_y {
            continue;
        }
        g.fill(x + 2.0, y + 3.0, x + w + 2.0, y + h + 3.0, card_shadow, 0.45);
        g.fill(x, y, x + w, y + h, card_bg, 1.0);
        g.fill(x, y, x + w, y + 4.0 * z, card.accent_rgb, 1.0);
        g.frame(x + 0.5, y + 0.5, x + w - 0.5, y + h - 0.5, p.strong, 1.0);

        g.text(&card.title, Font::Ui, x + 12.0 * z, y + 10.0 * z, x + w - 12.0 * z, y + 28.0 * z, p.muted);
        let val_text = if card.cached_value.is_empty() { "-" } else { card.cached_value.as_str() };
        g.styled_text(val_text, &val_spec, x + 12.0 * z, y + 30.0 * z, x + w - 12.0 * z, y + 68.0 * z, p.text);
        if let Some(delta) = &card.cached_delta {
            let dc = if delta.starts_with('▲') { pos_green } else { p.red };
            g.text(delta, Font::Ui, x + 12.0 * z, y + 70.0 * z, x + w - 12.0 * z, y + h - 6.0 * z, dc);
        }
    }

    for sl in &spec.slicers {
        let (x, y, w, h) = (ox + sl.x * z, oy + sl.y * z, sl.w * z, sl.h * z);
        if x > l.cells_x + l.cells_w || y > l.cells_y + l.cells_h || x + w < l.cells_x || y + h < l.cells_y {
            continue;
        }
        g.fill(x + 2.0, y + 3.0, x + w + 2.0, y + h + 3.0, card_shadow, 0.45);
        g.fill(x, y, x + w, y + h, card_bg, 1.0);
        g.fill(x, y, x + w, y + 26.0 * z, p.accent, 1.0);
        g.frame(x + 0.5, y + 0.5, x + w - 0.5, y + h - 0.5, p.strong, 1.0);
        g.styled_text(&sl.title, &hdr_left, x + 10.0 * z, y + 2.0 * z, x + w - 68.0 * z, y + 24.0 * z, 0xFFFFFF);
        g.styled_text("필터 ▾", &hdr_right, x + w - 66.0 * z, y + 2.0 * z, x + w - 10.0 * z, y + 24.0 * z, 0xFFFFFF);

        let sel_label = if sl.selected.is_empty() { "전체 표시".to_string() } else { sl.selected.join(", ") };
        g.fill(x + 10.0 * z, y + 34.0 * z, x + w - 10.0 * z, y + 62.0 * z, pill_bg, 1.0);
        g.frame(x + 10.5 * z, y + 34.5 * z, x + w - 10.5 * z, y + 61.5 * z, p.strong, 1.0);
        g.styled_text(&sel_label, &sel_spec, x + 18.0 * z, y + 36.0 * z, x + w - 18.0 * z, y + 60.0 * z, p.text);

        let hint = format!("원본: {} · 연동 차트 {}개", sl.source_sheet, sl.target_charts.len());
        g.text(&hint, Font::Ui, x + 10.0 * z, y + 68.0 * z, x + w - 10.0 * z, y + h - 6.0 * z, p.muted);
    }
}

/// Returns the index of a BI slicer card under `(x, y)` on the current sheet, if any.
pub fn slicer_hit(a: &App, x: f32, y: f32) -> Option<usize> {
    let l = a.lay();
    if x < l.cells_x || x >= l.cells_x + l.cells_w || y < l.cells_y || y >= l.cells_y + l.cells_h {
        return None;
    }
    let (ox, oy) = bi_origin(a, &l)?;
    let spec = aegis_bi::load_dashboard(&a.view.wb, &a.view.sheet_name())?;
    let z = a.view.zoom;
    for (i, sl) in spec.slicers.iter().enumerate().rev() {
        let (sx, sy, sw, sh) = (ox + sl.x * z, oy + sl.y * z, sl.w * z, sl.h * z);
        if x >= sx && x <= sx + sw && y >= sy && y <= sy + sh {
            return Some(i);
        }
    }
    None
}

/// Opens the shared `FormSpec` dialog for the clicked BI slicer and refreshes linked charts/KPIs.
pub fn apply_slicer_by_index(hwnd: HWND, slicer_idx: usize) {
    let Some((sheet, slicer_id, spec, font, scale)) = with(|a| {
        let sheet = a.view.sheet_name();
        let dash = aegis_bi::load_dashboard(&a.view.wb, &sheet)?;
        let sl = dash.slicers.get(slicer_idx)?;
        let fspec = aegis_bi::slicer_form(&a.view.wb, &sheet, &sl.id);
        Some((sheet, sl.id.clone(), fspec, a.font, a.scale()))
    })
    .flatten() else {
        return;
    };
    let spec = match spec {
        Ok(spec) => spec,
        Err(e) => return sys::error(hwnd, &format!("슬라이서 원본을 확인하세요.\n{e}")),
    };
    let Some(sub) = run_form_spec(hwnd, &spec, font, scale) else { return };
    let chosen: Vec<String> =
        sub.values.get("selected").and_then(|v| v.as_arr()).unwrap_or(&[]).iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
    // If every option is checked (or none checked), normalize to empty = All
    let total_opts = with(|a| {
        aegis_bi::load_dashboard(&a.view.wb, &sheet)
            .and_then(|d| d.slicers.into_iter().find(|s| s.id == slicer_id))
            .and_then(|sl| aegis_bi::slicer_options(&a.view.wb, &sl).ok())
            .map(|o| o.len())
            .unwrap_or(0)
    })
    .unwrap_or(0);
    let normalized = if chosen.is_empty() || (total_opts > 0 && chosen.len() >= total_opts) { Vec::new() } else { chosen };
    with(|a| {
        let current = aegis_bi::load_dashboard(&a.view.wb, &sheet);
        if current.as_ref().and_then(|d| d.slicers.get(slicer_idx)).is_some_and(|s| s.selected == normalized) {
            return;
        }
        let desc = if normalized.is_empty() { "전체".to_string() } else { normalized.join(", ") };
        edit_sheet(a, &format!("슬라이서 적용 · {desc}"), |wb, sheet| aegis_bi::apply_slicer(wb, sheet, &slicer_id, normalized).map(|_| ()));
    });
}

/// Keep an independent deadline per dashboard. A manual sheet never joins a timer refresh.
pub fn sync_bi_timer(a: &mut App) {
    let now = std::time::Instant::now();
    let mut previous = std::mem::take(&mut a.bi_schedule);
    for name in aegis_bi::dashboard_sheets(&a.view.wb) {
        let Some(spec) = aegis_bi::load_dashboard(&a.view.wb, &name) else { continue };
        let secs = spec.auto_refresh_secs;
        if secs > 0 {
            let deadline = previous
                .remove(&name)
                .filter(|(interval, _)| *interval == secs)
                .map_or_else(|| now + std::time::Duration::from_secs(secs.into()), |(_, deadline)| deadline);
            a.bi_schedule.insert(name, (secs, deadline));
        }
    }
    if a.smoke || a.hwnd.is_invalid() {
        return;
    }
    unsafe {
        let _ = KillTimer(a.hwnd, TIMER_BI_REFRESH);
        if let Some(next) = a.bi_schedule.values().map(|(_, deadline)| deadline).min() {
            let ms = next.saturating_duration_since(now).as_millis().clamp(10, u32::MAX as u128);
            SetTimer(a.hwnd, TIMER_BI_REFRESH, ms as u32, None);
        }
    }
}

pub fn refresh_due(a: &mut App) {
    let now = std::time::Instant::now();
    let mut changed = false;
    for (name, (secs, deadline)) in &mut a.bi_schedule {
        if now >= *deadline {
            *deadline = now + std::time::Duration::from_secs((*secs).into());
            changed |= aegis_bi::refresh_dashboard(&mut a.view.wb, name).is_ok();
        }
    }
    sync_bi_timer(a);
    if changed {
        a.view.refilter();
        a.refresh(false);
    }
}

/// Asks how to export package formulas when saving `.xlsx`/`.xlsm` for a workbook that uses them.
pub fn choose_xlsx_formula_mode(hwnd: HWND, wb: &Workbook, font: HFONT, scale: f32) -> Option<PackageFormulaExport> {
    let reqs = wb.effective_requires();
    if reqs.is_empty() {
        return Some(PackageFormulaExport::KeepFormula);
    }
    let names: Vec<String> = reqs.iter().map(|r| r.id.clone()).collect();
    let mut fields = vec![
        Field::Info(format!(
            "이 통합 문서에는 패키지 함수({})가 포함되어 있습니다.\nExcel은 패키지 함수를 직접 계산하지 못해 다시 계산할 때 #NAME?이 될 수 있습니다.",
            names.join(", ")
        )),
        Field::Choice {
            label: "Excel(.xlsx) 내보내기 방식".into(),
            items: vec![
                "계산된 값으로 내보내고 수식 원문은 셀 메모에 남기기 (권장)".into(),
                "계산된 값으로 내보내고 수식 원문은 숨은 시트(_AegisFormulas)에 남기기".into(),
                "수식과 캐시 값을 그대로 유지하기".into(),
            ],
            sel: 0,
        },
    ];
    if !form(hwnd, "Excel 패키지 수식 내보내기 옵션", &mut fields, "내보내기", font, scale) {
        return None;
    }
    Some(match fields[1].choice() {
        0 => PackageFormulaExport::ValuesWithNotes,
        1 => PackageFormulaExport::ValuesWithHiddenSheet,
        _ => PackageFormulaExport::KeepFormula,
    })
}

// ---- Third-Party Package Manager (WASM + External Process) ---------------------------------------

fn manage_packages(hwnd: HWND) {
    let Some((font, scale)) = with(|a| (a.font, a.scale())) else { return };
    let store = PackageStore::default_store();
    let installed = store.list_installed();
    let mut info = format!("설치 경로: {}\n", store.root().display());
    if installed.is_empty() {
        info.push_str(
            "설치된 외부 패키지가 없습니다.\n• WASM 패키지: 연료·메모리 제한 샌드박스 실행\n• 외부 프로세스 패키지: 주의 — 사용자 권한으로 실행(샌드박스 아님)",
        );
    } else {
        for p in &installed {
            info.push_str(&format!("\n• {} {} [{}] — {}", p.manifest.id, p.manifest.version, p.manifest.kind.as_str(), p.signature_status.label_ko()));
        }
    }
    let mut actions = vec!["ZIP 꾸러미에서 패키지 설치...".to_string()];
    let mut proc_cmds: Vec<(usize, String, String)> = Vec::new();
    for (idx, p) in installed.iter().enumerate() {
        if p.manifest.kind == BundleKind::Process {
            for c in &p.manifest.commands {
                actions.push(format!("명령 실행: [{}] {}", p.manifest.name, c.label));
                proc_cmds.push((idx, c.id.clone(), c.label.clone()));
            }
        }
    }
    let uninstall_start = actions.len();
    for p in &installed {
        actions.push(format!("제거: {} ({})", p.manifest.name, p.manifest.id));
    }

    let mut fields = vec![Field::Info(info), Field::Choice { label: "작업 선택".into(), items: actions, sel: 0 }];
    if !form(hwnd, "외부 패키지 설치 및 관리", &mut fields, "실행", font, scale) {
        return;
    }
    let pick = fields[1].choice();
    if pick == 0 {
        install_package_zip(hwnd, &store, font, scale);
    } else if pick - 1 < proc_cmds.len() {
        let (pkg_idx, cmd_id, label) = &proc_cmds[pick - 1];
        run_process_package_command(hwnd, &installed[*pkg_idx], cmd_id, label, font, scale);
    } else {
        let rm_idx = pick - uninstall_start;
        if let Some(pkg) = installed.get(rm_idx) {
            match store.uninstall(&pkg.manifest.id) {
                Ok(_) => {
                    let pkg_key = format!("wasm:{}", pkg.manifest.id);
                    aegis_core::formula::registry::unregister_default_package(&pkg_key);
                    with(|a| {
                        a.view.wb.registry.unregister_package(&pkg_key);
                        a.apply_packages();
                        a.say(format!("패키지 '{}'를 제거했습니다", pkg.manifest.id), false);
                    });
                }
                Err(e) => sys::error(hwnd, &format!("패키지 제거 실패:\n{e}")),
            }
        }
    }
}

fn install_package_zip(hwnd: HWND, store: &PackageStore, font: HFONT, scale: f32) {
    let Some(path) = sys::file_dialog(hwnd, false, &[("AegisSheet 패키지 (*.zip)", "*.zip")], "zip", None) else { return };
    let bytes = match aegis_security::fs::read_limited(&path, aegis_packages::store::MAX_PACKAGE_UNPACKED) {
        Ok(b) => b,
        Err(e) => {
            sys::error(hwnd, &format!("패키지 파일을 읽지 못했습니다:\n{e}"));
            return;
        }
    };
    let mut fields = vec![
        Field::Info(format!(
            "선택한 패키지: {}\n\n• WASM 패키지는 연료·메모리 제한 샌드박스에서 격리 실행됩니다.\n• 주의: 외부 프로세스 패키지는 사용자 권한으로 실행됩니다(샌드박스 격리 아님). 신뢰하는 출처만 설치하세요.",
            path.display()
        )),
        Field::Check { label: "신뢰 저장소에 없는 키/미서명 패키지 설치 허용 (위조된 서명은 항상 거부)".into(), on: false },
        Field::Check { label: "외부 프로세스 패키지의 매니페스트 요청 권한에 동의함".into(), on: false },
    ];
    if !form(hwnd, "외부 패키지 설치 확인", &mut fields, "설치", font, scale) {
        return;
    }
    let policy = InstallPolicy { allow_untrusted: fields[1].on(), auto_consent: fields[2].on(), ..Default::default() };
    match store.install_zip(&bytes, &policy) {
        Ok(inst) => {
            if inst.manifest.kind == BundleKind::Wasm {
                if let Ok(prov) = store.load_wasm_provider(&inst, WasmPolicy::default()) {
                    aegis_core::formula::registry::register_default_provider(prov.clone());
                    with(|a| {
                        a.view.wb.registry.register(prov);
                        a.apply_packages();
                    });
                }
            }
            sys::message(hwnd, &format!("패키지 설치 완료:\n{}", inst.security_notice_ko()), "외부 패키지 설치", MB_OK | MB_ICONINFORMATION);
        }
        Err(e) => sys::error(hwnd, &format!("패키지 설치 거부:\n{e}")),
    }
}

fn run_process_package_command(hwnd: HWND, pkg: &aegis_packages::store::InstalledPackage, cmd_id: &str, label: &str, font: HFONT, scale: f32) {
    let confirm = sys::message(
        hwnd,
        &format!("{}\n\n'{}' 명령을 실행하시겠습니까?", pkg.security_notice_ko(), label),
        "외부 패키지 실행 확인",
        MB_YESNO | MB_ICONWARNING,
    );
    if confirm != IDYES {
        return;
    }
    let host = match process_pkg::load_process_host(pkg) {
        Ok(h) => h,
        Err(e) => {
            sys::error(hwnd, &format!("외부 패키지 시작 실패:\n{e}"));
            return;
        }
    };
    let submission = match host.describe_form(cmd_id) {
        Ok(spec) if !spec.fields.is_empty() => match run_form_spec(hwnd, &spec, font, scale) {
            Some(s) => s,
            None => return,
        },
        _ => FormSubmission::default(),
    };
    let res = with(|a| {
        let sh = a.view.sheet_name();
        let outcome = host.run_command(&mut a.view.wb, cmd_id, &submission, Some(&sh)).map_err(|e| e.to_string())?;
        a.view.touch();
        a.refresh(false);
        Ok::<_, String>(outcome)
    });
    match res {
        Some(Ok(out)) => {
            let extra = out.staged_branch.as_deref().map(|b| format!(" (초안 브랜치 '{b}'에 {}셀 반영 대기)", out.patch_count)).unwrap_or_default();
            with(|a| a.say(format!("{}{}", out.message, extra), false));
        }
        Some(Err(e)) => sys::error(hwnd, &format!("외부 패키지 명령 실패:\n{e}")),
        None => {}
    }
}

// ---- DB Commands ---------------------------------------------------------------------------------

fn db_define_table(hwnd: HWND) {
    let Some((sheet, headers, font, scale)) = with(|a| {
        let sh = a.view.sheet();
        let (_, cols) = sh.used_size();
        let names = sh.schema_header();
        let hdrs: Vec<String> = (0..cols.max(1))
            .map(|c| {
                let s = match &names {
                    Some(n) => n.get(c as usize).cloned().unwrap_or_default(),
                    None => sh.value(CellCoord::new(0, c)).display(),
                };
                if s.is_empty() {
                    aegis_core::value::col_name(c)
                } else {
                    s
                }
            })
            .collect();
        (a.view.sheet_name(), hdrs, a.font, a.scale())
    }) else {
        return;
    };
    let mut fields = vec![
        Field::Info(format!("'{sheet}' 시트를 관계형 DB 표로 등록합니다.\n감지된 열: {}", headers.join(", "))),
        Field::Text {
            label: "기본 키(PK) 열 이름 (복합 키는 쉼표로 구분)".into(), text: headers.first().cloned().unwrap_or_default(), password: false
        },
        Field::Text { label: "외래 키(FK, 선택 — 형식: 열=대상시트.대상열)".into(), text: String::new(), password: false },
    ];
    if !form(hwnd, "시트를 DB 표로 지정", &mut fields, "등록", font, scale) {
        return;
    }
    let pk: Vec<String> = fields[1].text().split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    let mut fks = Vec::new();
    let fk_raw = fields[2].text().trim();
    if let Some((lhs, rhs)) = fk_raw.split_once('=') {
        if let Some((ref_sheet, ref_col)) = rhs.trim().split_once('.') {
            fks.push(ForeignKey {
                name: format!("fk_{}_{}", sheet.to_ascii_lowercase(), lhs.trim().to_ascii_lowercase()),
                columns: vec![lhs.trim().to_string()],
                ref_sheet: ref_sheet.trim().to_string(),
                ref_columns: vec![ref_col.trim().to_string()],
                on_delete: FkAction::Restrict,
                on_update: FkAction::Restrict,
            });
        }
    }
    let columns: Vec<DbColumnDef> = headers
        .iter()
        .map(|h| {
            let is_pk = pk.iter().any(|p| p.eq_ignore_ascii_case(h));
            DbColumnDef { name: h.clone(), ty: StrongType::Any, not_null: is_pk, unique: is_pk && pk.len() == 1, default_value: String::new() }
        })
        .collect();
    let def = TableDef { sheet: sheet.clone(), columns, primary_key: pk, foreign_keys: fks };
    with(|a| edit_sheet(a, "DB 표 지정", |wb, _| aegis_db::define_table(wb, def)));
}

fn db_check_integrity(hwnd: HWND) {
    let Some(rep) = with(|a| aegis_db::check_integrity(&a.view.wb, None)) else { return };
    if rep.tables_checked == 0 {
        sys::message(
            hwnd,
            "DB 표로 지정된 시트가 없습니다. 먼저 '데이터 → 관계형 데이터베이스 (DB) → 현재 시트를 DB 표로 지정'을 실행하세요.",
            "DB 무결성 검사",
            MB_OK | MB_ICONINFORMATION,
        );
        return;
    }
    if rep.ok {
        sys::message(
            hwnd,
            &format!("무결성 검사 통과!\n검사한 표: {}개, 행: {}행, 위반: 0건", rep.tables_checked, rep.rows_checked),
            "DB 무결성 검사",
            MB_OK | MB_ICONINFORMATION,
        );
    } else {
        let mut msg = format!("무결성 위반 {}건 발견 (표 {}개, {}행 검사):\n", rep.violations.len(), rep.tables_checked, rep.rows_checked);
        for v in rep.violations.iter().take(12) {
            msg.push_str(&format!("\n• [{}] {} {}행: {}", v.constraint, v.table, v.row, v.message));
        }
        sys::message(hwnd, &msg, "DB 무결성 검사", MB_OK | MB_ICONWARNING);
    }
}

fn db_input_form(hwnd: HWND) {
    let Some((sheet, spec_res, font, scale)) = with(|a| {
        let sheet = a.view.sheet_name();
        let spec = aegis_db::record_input_form(&a.view.wb, &sheet);
        (sheet, spec, a.font, a.scale())
    }) else {
        return;
    };
    let spec = match spec_res {
        Ok(s) => s,
        Err(e) => {
            sys::error(hwnd, &format!("입력 폼을 열 수 없습니다:\n{e}"));
            return;
        }
    };
    let Some(sub) = run_form_spec(hwnd, &spec, font, scale) else { return };
    with(|a| match aegis_db::stage_form_insert(&mut a.view.wb, &sheet, &sub, "user") {
        Ok(out) => {
            a.view.touch();
            a.say(format!("DB 입력 초안 '{}' 생성 ({}셀) — 검토 → AI 초안 검토에서 승인하세요", out.branch_name, out.staged_cells), false);
            a.refresh(false);
        }
        Err(e) => a.say(format!("DB 입력 검증 실패: {e}"), true),
    });
}

fn db_sql_write(hwnd: HWND) {
    let Some((sheet, font, scale)) = with(|a| (a.view.sheet_name(), a.font, a.scale())) else { return };
    let mut fields = vec![
        Field::Info("INSERT / UPDATE / DELETE SQL을 실행해 무결성 검사 후 초안 브랜치(draft/db-...)로 생성합니다.".into()),
        Field::Text { label: "SQL 쓰기 문".into(), text: format!("INSERT INTO {sheet} (...) VALUES (...)"), password: false },
    ];
    if !form(hwnd, "DB SQL 쓰기 (초안 브랜치)", &mut fields, "초안 생성", font, scale) {
        return;
    }
    let sql = fields[1].text().trim().to_string();
    if sql.is_empty() {
        return;
    }
    with(|a| match aegis_db::stage_sql_write(&mut a.view.wb, &sql, "user") {
        Ok(out) => {
            a.view.touch();
            a.say(format!("DB 쓰기 초안 '{}' 생성 ({}행, {}셀) — 검토 메뉴에서 승인하세요", out.branch_name, out.affected_rows, out.staged_cells), false);
            a.refresh(false);
        }
        Err(e) => a.say(format!("DB SQL 쓰기 실패: {e}"), true),
    });
}

fn db_create_report(hwnd: HWND) {
    let Some((sheet, font, scale)) = with(|a| (a.view.sheet_name(), a.font, a.scale())) else { return };
    let mut fields = vec![
        Field::Text { label: "원본 DB 표 시트".into(), text: sheet.clone(), password: false },
        Field::Text { label: "묶음 기준 열 (예: B 또는 2)".into(), text: "B".into(), password: false },
        Field::Text { label: "합계 값 열 (예: C 또는 3)".into(), text: "C".into(), password: false },
        Field::Text { label: "보고서 시트 이름".into(), text: format!("{sheet}_Report"), password: false },
    ];
    if !form(hwnd, "DB 피벗·차트 보고서 생성", &mut fields, "생성", font, scale) {
        return;
    }
    let parse_col = |s: &str| -> Option<u32> {
        let s = s.trim();
        if let Ok(n) = s.parse::<u32>() {
            n.checked_sub(1)
        } else {
            CellCoord::from_a1(&format!("{s}1")).map(|c| c.col)
        }
    };
    let (Some(gc), Some(vc)) = (parse_col(fields[1].text()), parse_col(fields[2].text())) else {
        sys::error(hwnd, "열 이름(A, B, ...) 또는 1부터 시작하는 열 번호를 입력하세요.");
        return;
    };
    let (src, dst) = (fields[0].text().trim().to_string(), fields[3].text().trim().to_string());
    with(|a| match aegis_db::create_report(&mut a.view.wb, &src, gc, vc, &dst, ChartKind::Column) {
        Ok(msg) => {
            if let Some(i) = a.view.wb.sheet_index(&dst) {
                a.view.select_sheet(i);
            }
            a.view.touch();
            a.say(msg, false);
            a.refresh(false);
        }
        Err(e) => a.say(format!("보고서 생성 실패: {e}"), true),
    });
}

// ---- BI Commands ---------------------------------------------------------------------------------

/// Package changes, including their side effects on other sheets, form one undo step.
fn edit_sheet(a: &mut App, label: &str, edit: impl FnOnce(&mut Workbook, &str) -> Result<(), String>) {
    let sheet = a.view.sheet_name();
    let result = a.view.change_layout(label, |wb| edit(wb, &sheet));
    if result.is_ok() {
        sync_bi_timer(a);
    }
    a.done(result, &format!("{label} 완료 · Ctrl+Z로 실행 취소"));
}

fn init_dashboard(a: &mut App) {
    if a.view.sheet().extensions.contains_key(aegis_bi::BI_EXT_KEY) {
        a.say("이미 BI 대시보드로 지정된 시트입니다.", false);
        return;
    }
    edit_sheet(a, "BI 대시보드 지정", |wb, sheet| {
        aegis_bi::save_dashboard(wb, sheet, &DashboardSpec { title: format!("{sheet} 대시보드"), ..Default::default() })
    });
}

fn remove_designation(hwnd: HWND, id: usize) {
    let Some((sheet, dash)) = with(|a| {
        let sheet = a.view.sheet_name();
        let dash = aegis_bi::load_dashboard(&a.view.wb, &sheet);
        (sheet, dash)
    }) else {
        return;
    };
    let (title, question) = if id == ID_BI_REMOVE {
        let Some(d) = dash else { return };
        ("BI 대시보드 지정 해제", format!("'{sheet}' 시트를 일반 시트로 전환할까요?\n\nKPI 카드 {}개와 슬라이서 {}개를 제거하고 자동 새로 고침을 끕니다. 슬라이서 필터는 전체 보기로 돌아갑니다.\n셀, 수식, 서식과 일반 차트는 유지합니다.", d.kpi_cards.len(), d.slicers.len()))
    } else {
        (
            "DB 표 지정 해제",
            format!(
                "'{sheet}' 시트의 DB 표 지정을 해제할까요?\n\n기본 키와 외래 키 등 이 표의 정의를 제거합니다. 시트와 머리글, 데이터, 저장 쿼리는 유지합니다."
            ),
        )
    };
    if sys::message(hwnd, &question, title, MB_YESNO | MB_ICONWARNING) == IDYES {
        with(|a| {
            if id == ID_BI_REMOVE {
                edit_sheet(a, title, aegis_bi::remove_dashboard);
            } else {
                edit_sheet(a, title, aegis_db::unregister_table);
            }
        });
    }
}

fn remove_item(hwnd: HWND) {
    let Some((Some(spec), font, scale)) = with(|a| (aegis_bi::load_dashboard(&a.view.wb, &a.view.sheet_name()), a.font, a.scale())) else { return };
    let items: Vec<_> = spec
        .kpi_cards
        .iter()
        .map(|c| format!("KPI · {} ({})", c.title, c.id))
        .chain(spec.slicers.iter().map(|s| format!("슬라이서 · {} ({}!{})", s.title, s.source_sheet, aegis_core::value::col_name(s.source_col))))
        .collect();
    if items.is_empty() {
        return;
    }
    let mut fields = vec![
        Field::Choice { label: "삭제할 항목".into(), items, sel: 0 },
        Field::Info("슬라이서를 삭제하면 해당 필터가 해제됩니다. Ctrl+Z로 되돌릴 수 있습니다.".into()),
    ];
    if !form(hwnd, "대시보드 항목 삭제", &mut fields, "삭제", font, scale) {
        return;
    }
    let idx = fields[0].choice();
    with(|a| {
        if idx < spec.kpi_cards.len() {
            edit_sheet(a, "KPI 카드 삭제", |wb, sheet| {
                let mut current = aegis_bi::load_dashboard(wb, sheet).ok_or("대시보드를 찾을 수 없습니다.")?;
                if idx >= current.kpi_cards.len() {
                    return Err("카드를 찾을 수 없습니다.".into());
                }
                current.kpi_cards.remove(idx);
                aegis_bi::save_dashboard(wb, sheet, &current)
            });
        } else {
            edit_sheet(a, "슬라이서 삭제", |wb, sheet| aegis_bi::remove_slicer(wb, sheet, idx - spec.kpi_cards.len()));
        }
    });
}

// Choose an unused ID and a vacant slot even after deletion or loading a template.
fn card_slot(spec: &DashboardSpec, slicer: bool) -> Result<(String, f32, f32), String> {
    let prefix = if slicer { "slicer" } else { "kpi" };
    let width = if slicer { 260.0 } else { 232.0 };
    let mut number = 1;
    let id = loop {
        let id = format!("{prefix}_{number}");
        if !spec.kpi_cards.iter().any(|c| c.id == id) && !spec.slicers.iter().any(|s| s.id == id) {
            break id;
        }
        number += 1;
    };
    for slot in 0..=4 * (spec.kpi_cards.len() + spec.slicers.len() + 1) {
        let x = 16.0 + (slot % 4) as f32 * (width + 14.0);
        let y = 10.0 + (slot / 4) as f32 * 114.0;
        let occupied = |cx, cy, w: f32, h: f32| x < cx + w && x + width > cx && y < cy + h && y + 100.0 > cy;
        if !spec.kpi_cards.iter().any(|c| occupied(c.x, c.y, c.w, c.h)) && !spec.slicers.iter().any(|s| occupied(s.x, s.y, s.w, s.h)) {
            return Ok((id, x, y));
        }
    }
    Err("빈자리가 없습니다. 기존 카드를 정리한 뒤 다시 시도하세요.".into())
}

fn bi_add_kpi(hwnd: HWND) {
    let Some((font, scale)) = with(|a| (a.font, a.scale())) else { return };
    let mut fields = vec![
        Field::Text { label: "KPI 카드 제목".into(), text: "총 매출".into(), password: false },
        Field::Text { label: "수식 (예: =SUM(SalesData!D2:D10))".into(), text: "=SUM(A1:A10)".into(), password: false },
        Field::Text { label: "목표 수식 (선택, 예: =500000)".into(), text: String::new(), password: false },
        Field::Text { label: "단위 접미사 (선택, 예: 원, %, 건)".into(), text: String::new(), password: false },
    ];
    if !form(hwnd, "BI KPI 카드 추가", &mut fields, "추가", font, scale) {
        return;
    }
    let title = fields[0].text().trim().to_string();
    let formula = fields[1].text().trim().to_string();
    let target = fields[2].text().trim().to_string();
    let suffix = fields[3].text().trim().to_string();
    if formula.is_empty() {
        return sys::error(hwnd, "KPI 수식을 입력하세요.");
    }
    with(|a| {
        edit_sheet(a, "KPI 카드 추가", |wb, sheet| {
            wb.evaluate(sheet, &formula).map_err(|e| format!("KPI 수식 오류 · {e}"))?;
            if !target.is_empty() {
                wb.evaluate(sheet, &target).map_err(|e| format!("목표 수식 오류 · {e}"))?;
            }
            let mut spec =
                aegis_bi::load_dashboard(wb, sheet).unwrap_or_else(|| DashboardSpec { title: format!("{sheet} 대시보드"), ..Default::default() });
            let (id, x, y) = card_slot(&spec, false)?;
            let mut card = KpiCard::new(id, if title.is_empty() { "KPI".into() } else { title }, formula);
            if !target.is_empty() {
                card.target_formula = Some(target);
            }
            card.suffix = suffix;
            card.x = x;
            card.y = y;
            card.w = 232.0;
            card.h = 100.0;
            spec.kpi_cards.push(card);
            aegis_bi::save_dashboard(wb, sheet, &spec)?;
            aegis_bi::refresh_dashboard(wb, sheet).map(|_| ())
        })
    });
}

fn bi_add_slicer(hwnd: HWND) {
    let Some((sheet, sheets, font, scale)) = with(|a| {
        let list: Vec<String> = a.view.wb.sheets().iter().map(|s| s.name.clone()).collect();
        (a.view.sheet_name(), list, a.font, a.scale())
    }) else {
        return;
    };
    let mut fields = vec![
        Field::Text { label: "슬라이서 제목".into(), text: "지역 필터".into(), password: false },
        Field::Choice { label: "원본 데이터 시트".into(), items: sheets.clone(), sel: 0 },
        Field::Text { label: "원본 열 (예: A)".into(), text: "A".into(), password: false },
        Field::Text { label: "제어 셀 (선택, 현재 시트의 빈 셀 주소)".into(), text: String::new(), password: false },
    ];
    if !form(hwnd, "BI 슬라이서 추가", &mut fields, "추가", font, scale) {
        return;
    }
    let src_sheet = sheets.get(fields[1].choice()).cloned().unwrap_or_else(|| sheet.clone());
    let Some(col) = aegis_core::value::col_index(fields[2].text().trim()).filter(|&c| c < super::MAX_COLS) else {
        sys::error(hwnd, "유효한 열 이름(A, B, ...)을 입력하세요.");
        return;
    };
    let cc = fields[3].text().trim();
    with(|a| {
        edit_sheet(a, "슬라이서 추가", |wb, sheet| {
            let mut spec =
                aegis_bi::load_dashboard(wb, sheet).unwrap_or_else(|| DashboardSpec { title: format!("{sheet} 대시보드"), ..Default::default() });
            let control_cell = validate_control(wb, sheet, cc)?;
            if spec.slicers.iter().any(|s| s.source_sheet.eq_ignore_ascii_case(&src_sheet) && s.source_col == col) {
                return Err("이 원본 열에 연결된 슬라이서가 이미 있습니다.".into());
            }
            let (id, x, y) = card_slot(&spec, true)?;
            let title = fields[0].text().trim();
            let slicer = Slicer {
                id,
                title: if title.is_empty() { format!("{} 열 필터", aegis_core::value::col_name(col)) } else { title.to_string() },
                source_sheet: src_sheet,
                source_col: col,
                selected: Vec::new(),
                control_cell,
                target_charts: Vec::new(),
                x,
                y,
                w: 260.0,
                h: 100.0,
            };
            let options = aegis_bi::slicer_options(wb, &slicer).map_err(|_| "일반 데이터 열을 선택하세요. 암호화 열은 사용할 수 없습니다.")?;
            if options.is_empty() {
                return Err("원본 열의 첫 행은 머리글입니다. 두 번째 행부터 값이 있는 열을 선택하세요.".into());
            }
            spec.slicers.push(slicer);
            aegis_bi::save_dashboard(wb, sheet, &spec)?;
            aegis_bi::refresh_dashboard(wb, sheet).map(|_| ())
        })
    });
}

fn validate_control(wb: &Workbook, sheet: &str, text: &str) -> Result<Option<String>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    let at =
        CellCoord::from_a1(text).filter(|at| at.col < super::MAX_COLS && at.row < super::MAX_ROWS).ok_or("제어 셀 주소는 A1부터 XFD1048576까지 입력하세요.")?;
    let sh = wb.sheet(sheet).ok_or("대시보드 시트를 찾을 수 없습니다.")?;
    if sh.is_encrypted(at.col) || sh.cell(at).is_some() || !sh.value(at).is_empty() {
        return Err("제어 셀은 암호화되지 않은 빈 셀을 선택하세요.".into());
    }
    if sh.column(at.col).is_some_and(|c| !matches!(c.ty, StrongType::Any | StrongType::String)) {
        return Err("제어 셀은 일반 또는 텍스트 열에 지정하세요.".into());
    }
    Ok(Some(at.to_a1()))
}

fn bi_pick_and_apply_slicer(hwnd: HWND) {
    let Some((names, font, scale)) = with(|a| {
        let sheet = a.view.sheet_name();
        let names: Vec<String> = aegis_bi::load_dashboard(&a.view.wb, &sheet)
            .map(|d| d.slicers.iter().map(|s| format!("{} ({})", s.title, s.source_sheet)).collect())
            .unwrap_or_default();
        (names, a.font, a.scale())
    }) else {
        return;
    };
    if names.is_empty() {
        sys::message(hwnd, "현재 시트에 BI 슬라이서가 없습니다.", "BI 슬라이서", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let idx = if names.len() == 1 {
        0
    } else {
        let mut fields = vec![Field::Choice { label: "적용할 슬라이서".into(), items: names, sel: 0 }];
        if !form(hwnd, "슬라이서 선택", &mut fields, "다음", font, scale) {
            return;
        }
        fields[0].choice()
    };
    apply_slicer_by_index(hwnd, idx);
}

fn bi_refresh_all(hwnd: HWND) {
    let _ = hwnd;
    with(|a| {
        let rep = aegis_bi::refresh_all_dashboards(&mut a.view.wb);
        a.view.refilter();
        a.say(
            format!("BI 대시보드 새로 고침: 대시보드 {}개 · 슬라이서 {}개 · KPI {}개 갱신", rep.dashboards_refreshed, rep.slicers_applied, rep.kpis_updated),
            false,
        );
        a.refresh(false);
    });
}

fn bi_set_auto_refresh(hwnd: HWND) {
    let Some((Some(cur_secs), font, scale)) = with(|a| {
        let secs = aegis_bi::load_dashboard(&a.view.wb, &a.view.sheet_name()).map(|d| d.auto_refresh_secs);
        (secs, a.font, a.scale())
    }) else {
        return;
    };
    let mut fields = vec![
        Field::Info("0은 수동 새로 고침입니다. 자동 간격은 1~86,400초로 설정하세요.".into()),
        Field::Text { label: "자동 새로 고침 간격 (초)".into(), text: cur_secs.to_string(), password: false },
    ];
    if !form(hwnd, "BI 자동 새로 고침 설정", &mut fields, "적용", font, scale) {
        return;
    }
    let Some(secs) = fields[1].text().trim().parse::<u32>().ok().filter(|&n| n <= 86_400) else {
        return sys::error(hwnd, "0부터 86,400까지 정수로 입력하세요.");
    };
    if secs == cur_secs {
        return;
    }
    let label = if secs == 0 { "자동 새로 고침 끄기".into() } else { format!("자동 새로 고침 간격 {secs}초로 설정") };
    with(|a| {
        edit_sheet(a, &label, |wb, sheet| {
            let mut spec = aegis_bi::load_dashboard(wb, sheet).ok_or("BI 대시보드를 먼저 지정하세요.")?;
            spec.auto_refresh_secs = secs;
            aegis_bi::save_dashboard(wb, sheet, &spec)
        })
    });
}

/// Exercise the same mutations as the BI and DB menus in the hidden window.
pub fn smoke_sheet_commands(a: &mut App) -> Result<(), String> {
    use super::menus::{ID_REDO, ID_UNDO};
    use aegis_io::aegis::{load_bytes, to_bytes, Version};
    let sheet = a.view.sheet_name();
    let spec = aegis_bi::load_dashboard(&a.view.wb, &sheet).ok_or("missing smoke dashboard")?;
    let (_, _, y) = card_slot(&spec, false)?;
    if y < 110.0 || validate_control(&a.view.wb, &sheet, "B6").is_ok() || validate_control(&a.view.wb, &sheet, "XFE1").is_ok() {
        return Err("dashboard layout or control cell validation failed".into());
    }
    sync_bi_timer(a);
    if !a.bi_schedule.contains_key(&sheet) {
        return Err("missing automatic BI refresh".into());
    }
    edit_sheet(a, "BI 대시보드 지정 해제", aegis_bi::remove_dashboard);
    if a.status_err || !a.bi_schedule.is_empty() || a.view.sheet().look.charts.len() != 2 || a.view.wb.value_a1(&sheet, "B9").display() != "395000" {
        return Err(format!("BI unassignment did not preserve the ordinary sheet: {}", a.status));
    }
    a.command_inline(ID_UNDO);
    if !a.bi_schedule.contains_key(&sheet)
        || aegis_bi::load_dashboard(&a.view.wb, &sheet) != Some(spec)
        || a.view.wb.value_a1(&sheet, "B9").display() != "180000"
    {
        return Err("undo did not restore the dashboard and its selected region".into());
    }
    a.command_inline(ID_REDO);
    let mut ks = KeyStore::new();
    let bytes = to_bytes(&a.view.wb, &ks, Version::V3)?;
    let (saved, _) = load_bytes(&bytes, &mut ks)?;
    if !aegis_bi::dashboard_sheets(&saved).is_empty() || saved.sheet("SalesData").is_none_or(|s| s.look.filter.is_some()) {
        return Err("removed BI state returned on reload".into());
    }
    init_dashboard(a);
    init_dashboard(a);
    a.command_inline(ID_UNDO);
    if !aegis_bi::dashboard_sheets(&a.view.wb).is_empty() {
        return Err("BI assignment was not a single undoable action".into());
    }
    a.view = super::View::new(aegis_db::db_template());
    let index = a.view.wb.sheet_index("Orders").ok_or("missing orders sheet")?;
    a.view.select_sheet(index);
    edit_sheet(a, "DB 표 지정 해제", aegis_db::unregister_table);
    if a.status_err || aegis_db::load_schema(&a.view.wb).table("Orders").is_some() {
        return Err("DB unassignment failed".into());
    }
    a.command_inline(ID_UNDO);
    if aegis_db::load_schema(&a.view.wb).table("Orders").is_none() || !aegis_db::check_integrity(&a.view.wb, None).ok {
        return Err("undo did not restore DB relationships".into());
    }
    Ok(())
}

// ---- Econometrics Guide --------------------------------------------------------------------------

fn econ_guide(hwnd: HWND) {
    let mut msg = String::from("계량경제학(Economics) 내장 함수 11종:\n");
    for f in aegis_econ::provider().functions() {
        msg.push_str(&format!("\n• {} — {}", f.signature(), f.summary));
    }
    msg.push_str("\n\n수식 입력줄에서 `=ECON.`을 입력하면 자동 완성과 인수 안내를 바로 볼 수 있습니다.");
    sys::message(hwnd, &msg, "계량경제 함수 안내 (ECON.*)", MB_OK | MB_ICONINFORMATION);
}
