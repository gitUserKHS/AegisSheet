//! Commands of the screen features ported from the 1.x app: the inspector panel and its
//! buttons, the statistics profile mode, the KPI bar, the X-Ray arrows, the Smart Outline, the
//! format painter, border colours, the PII banner, the CSV import options, changing a column
//! key, the AI draft check list and opening the VBA project in Excel; and, new in 2.0.2, back /
//! forward through the places visited and the chart editor.

use super::assist::{self, ID_BORDER_COLOR, ID_PAINTER, ID_TAG_MENU};
use super::extra;
use super::form::{form, Field};
use super::inspect::{self, *};
use super::menus::{self, cmd, Item, ID_CHART_EDIT, ID_NAV_BACK, ID_NAV_FORWARD, ID_SETTINGS_PACKAGES};
use super::{act, ask, sys, with};
use crate::files;
use crate::model::{area_text, parse_area, parse_series_names, parse_size, parse_skip, skip_text, ChartEdit};
use aegis_core::present::ChartKind;
use aegis_core::CellCoord;
use aegis_io::csv;
use aegis_security::keystore::TitleRow;
use std::path::Path;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO};

pub const ID_KEY_CHANGE: usize = 850;
pub const ID_VBA_EXCEL: usize = 851;

pub fn view_items() -> Vec<Item> {
    vec![
        Item::Sep,
        cmd(ID_INSPECTOR, "검사기 패널\tCtrl+Shift+I"),
        cmd(ID_KPI_BAR, "KPI 바"),
        cmd(ID_PROFILE_MODE, "통계 프로파일 모드 (분포·결측·이상치)"),
        cmd(ID_XRAY_ARROWS, "수식 X-Ray 화살표와 병목 셀"),
    ]
}

pub fn format_items() -> Vec<Item> {
    vec![cmd(ID_PAINTER, "서식 복사 (붓)"), cmd(ID_BORDER_COLOR, "테두리 색...")]
}

pub fn data_items() -> Vec<Item> {
    vec![
        Item::Sep,
        Item::Sub(
            "스마트 아웃라인".into(),
            vec![
                cmd(ID_OUTLINE_BY, "현재 열 값으로 묶기"),
                cmd(ID_OUTLINE_COLLAPSE, "모두 접기"),
                cmd(ID_OUTLINE_EXPAND, "모두 펼치기"),
                cmd(ID_OUTLINE_OFF, "아웃라인 끄기"),
            ],
        ),
        cmd(ID_VBA_EXCEL, "Excel에서 VBA 매크로 편집·실행 (복사본)..."),
    ]
}

pub fn security_items() -> Vec<Item> {
    vec![cmd(ID_KEY_CHANGE, "현재 열의 키와 암호 바꾸기...")]
}

/// The check marks of the screen toggles.
pub fn checks(a: &super::App) -> [(usize, bool); 4] {
    [(ID_INSPECTOR, a.ui.inspector), (ID_KPI_BAR, a.ui.kpi), (ID_PROFILE_MODE, a.ui.profile), (ID_XRAY_ARROWS, a.ui.xray)]
}

fn toggle(f: impl FnOnce(&mut super::App) -> (bool, &'static str)) {
    with(|a| {
        let (on, what) = f(a);
        a.settings.inspector = a.ui.inspector;
        a.settings.inspector_ratio = a.ui.ratio;
        a.settings.kpi_bar = a.ui.kpi;
        a.layout();
        a.say(format!("{what} {}", if on { "켬" } else { "끔" }), false);
        a.refresh(false);
    });
}

pub fn command(hwnd: HWND, id: usize, at: CellCoord) -> bool {
    match id {
        ID_NAV_BACK | ID_NAV_FORWARD => {
            with(|a| a.navigate(id == ID_NAV_FORWARD));
        }
        ID_SETTINGS_PACKAGES => edit_packages(hwnd),
        ID_CHART_EDIT => edit_chart(hwnd),
        ID_INSPECTOR => toggle(|a| {
            a.ui.inspector = !a.ui.inspector;
            (a.ui.inspector, "검사기 패널")
        }),
        ID_KPI_BAR => toggle(|a| {
            a.ui.kpi = !a.ui.kpi;
            (a.ui.kpi, "KPI 바")
        }),
        ID_PROFILE_MODE => toggle(|a| {
            a.ui.profile = !a.ui.profile;
            (a.ui.profile, "통계 프로파일 모드 (빨간 칸: 이상치)")
        }),
        ID_XRAY_ARROWS => toggle(|a| {
            a.ui.xray = !a.ui.xray;
            (a.ui.xray, "수식 X-Ray 화살표")
        }),
        ID_OUTLINE_BY => act(|a| a.view.outline_by_column()),
        ID_OUTLINE_COLLAPSE | ID_OUTLINE_EXPAND => act(|a| {
            if a.view.outline_here().is_none() {
                return Err("먼저 데이터 > 스마트 아웃라인 > 현재 열 값으로 묶기를 실행하세요".into());
            }
            a.view.outline_all(id == ID_OUTLINE_COLLAPSE);
            Ok(String::new())
        }),
        ID_OUTLINE_OFF => act(|a| {
            a.view.outline = None;
            Ok("아웃라인을 껐습니다".into())
        }),
        ID_PAINTER => act(assist::painter),
        ID_BORDER_COLOR => {
            let cur = with(|a| a.view.border_rgb).flatten().unwrap_or(0);
            let Some(rgb) = sys::choose_color(hwnd, cur) else { return true };
            act(|a| {
                a.view.set_border_color(Some(rgb)).map(|n| format!("테두리 색 #{rgb:06X}: 테두리가 있는 셀 {n}개를 바꿨고, 새 테두리도 이 색으로 그립니다"))
            });
        }
        ID_TAG_MENU => assist::tag_menu(hwnd),
        ID_KEY_CHANGE => change_key(hwnd, at.col),
        ID_VBA_EXCEL => vba_in_excel(hwnd),
        ID_INSP_GOTO => {
            with(inspect::goto_focus);
        }
        ID_INSP_UNFOCUS => {
            with(|a| {
                a.ui.focus = None;
                a.invalidate();
            });
        }
        ID_PII_DISMISS => {
            with(|a| {
                a.ui.pii = None;
                a.layout();
                a.invalidate();
            });
        }
        ID_PII_ENCRYPT => {
            let first = with(|a| a.ui.pii.as_ref().and_then(|v| v.first().cloned())).flatten();
            let Some(c) = first else { return true };
            let ok = with(|a| {
                let Some(i) = a.view.wb.sheet_index(&c.sheet) else { return false };
                a.view.select_sheet(i);
                a.view.set_cursor(CellCoord::new(0, c.col), false);
                a.refresh(true);
                true
            });
            if ok == Some(true) {
                extra::command(hwnd, extra::ID_ENCRYPT_COL, CellCoord::new(0, c.col));
                with(|a| {
                    if a.view.sheet().is_encrypted(c.col) {
                        if let Some(v) = a.ui.pii.as_mut() {
                            v.retain(|p| p != &c);
                        }
                        if a.ui.pii.as_ref().is_some_and(Vec::is_empty) {
                            a.ui.pii = None;
                        }
                        a.layout();
                        a.invalidate();
                    }
                });
            }
        }
        ID_INSP_SQL_RUN => {
            let cur = with(|a| a.ui.sql.as_ref().map(|s| s.0.clone()))
                .flatten()
                .unwrap_or_else(|| format!("SELECT * FROM {} LIMIT 25", sql_name(&with(|a| a.view.sheet_name()).unwrap_or_default())));
            let Some(q) = ask(hwnd, "SQL 쿼리", "SELECT ... FROM 시트이름 (결과는 검사기에 표시)", &cur) else { return true };
            with(|a| {
                let opts = aegis_core::sql::SqlOptions { mask_encrypted: true, ..Default::default() };
                let r = aegis_core::sql::execute(&a.view.wb, &q, &opts);
                a.ui.sql = Some((q, r));
                a.ui.tab = Tab::Sql;
                a.ui.inspector = true;
                a.layout();
                a.refresh(false);
            });
        }
        ID_INSP_SQL_SHEET => {
            let Some(q) = with(|a| a.ui.sql.as_ref().map(|s| s.0.clone())).flatten() else {
                sys::message(hwnd, "먼저 쿼리를 실행하세요.", "SQL", MB_OK | MB_ICONINFORMATION);
                return true;
            };
            act(|a| a.view.run_sql(&q).map(|(t, r)| format!("{}행을 '{t}' 시트에 만들었습니다", r.rows.len())));
        }
        ID_INSP_ROLLBACK => {
            let Some((sheet, at, commit)) = with(|a| {
                let sheet = a.view.sheet_name();
                let hist = a.view.wb.history.cell_history(&sheet, a.view.cursor);
                let c = hist.get(a.ui.hist_sel.min(hist.len().saturating_sub(1)))?.id;
                Some((sheet, a.view.cursor, c))
            })
            .flatten() else {
                return true;
            };
            let q = format!("{sheet}!{}을(를) 커밋 #{commit} 직후의 내용으로 되돌릴까요?", at.to_a1());
            if sys::message(hwnd, &q, "변경 기록", MB_YESNO | MB_ICONQUESTION) == IDYES {
                act(|a| {
                    let author = a.view.author.clone();
                    let mut c = 0;
                    a.view.change_layout(&format!("Roll back {}", at.to_a1()), |wb| {
                        c = wb.rollback_cell(&sheet, at, commit, &author)?;
                        wb.recalc();
                        Ok(())
                    })?;
                    Ok(format!("{}을(를) 되돌렸습니다 (커밋 {c})", at.to_a1()))
                });
            }
        }
        ID_INSP_APPROVE | ID_INSP_APPROVE_ALL | ID_INSP_REJECT => {
            let Some(name) = with(|a| {
                let names = crate::reports::pending_reviews(&a.view.wb);
                names.get(a.ui.draft_sel.min(names.len().saturating_sub(1))).cloned()
            })
            .flatten() else {
                return true;
            };
            match id {
                ID_INSP_APPROVE => approve_draft(hwnd, &name),
                ID_INSP_APPROVE_ALL => act(|a| {
                    let reviewer = a.view.author.clone();
                    let c = a.view.wb.approve_branch(&name, &reviewer, false)?;
                    a.view.wb.recalc();
                    a.view.forget_undo();
                    Ok(format!("{name}을(를) 승인했습니다 (커밋 {c})"))
                }),
                _ => act(|a| {
                    let reviewer = a.view.author.clone();
                    a.view.wb.history.reject_branch(&name, &reviewer, "데스크톱 앱에서 거절")?;
                    a.view.touch();
                    Ok(format!("{name}을(를) 거절했습니다"))
                }),
            }
        }
        _ => return false,
    }
    true
}

/// Approves the cells of draft `name` the user ticks in a check list.
pub fn approve_draft(hwnd: HWND, name: &str) {
    let Some((entries, font, scale)) = with(|a| {
        let d = a.view.wb.diff_branch(name);
        let e: Vec<(aegis_core::history::CellKey, String)> = d
            .direct
            .iter()
            .map(|e| ((e.sheet.clone(), e.at), format!("{}!{}: {} → {}", e.sheet, e.at.to_a1(), shown(&e.before.raw_input), shown(&e.after.raw_input))))
            .collect();
        (e, a.font, a.scale())
    }) else {
        return;
    };
    if entries.is_empty() {
        sys::message(hwnd, "이 초안이 바꾸는 셀이 없습니다.", "AI 초안 승인", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let mut fields = vec![
        Field::Info(format!("초안 '{name}'에서 반영할 셀을 고르세요. 수식이 따라서 바뀌는 셀은 승인한 뒤 다시 계산됩니다.")),
        Field::List { label: format!("바뀌는 셀 {}개", entries.len()), items: entries.iter().map(|e| (e.1.clone(), true)).collect() },
        Field::Check { label: "고르지 않은 셀은 거절 (초안을 닫음)".into(), on: false },
    ];
    if !form(hwnd, "AI 초안 승인", &mut fields, "승인", font, scale) {
        return;
    }
    let picked = fields[1].checked();
    let reject_rest = fields[2].on();
    if picked.is_empty() {
        sys::message(hwnd, "고른 셀이 없습니다.", "AI 초안 승인", MB_OK | MB_ICONINFORMATION);
        return;
    }
    act(|a| {
        let reviewer = a.view.author.clone();
        let c = if picked.len() == entries.len() {
            a.view.wb.approve_branch(name, &reviewer, false)?
        } else {
            let keys: Vec<_> = picked.iter().map(|&i| entries[i].0.clone()).collect();
            a.view.wb.approve_partial(name, &keys, &reviewer, reject_rest)?
        };
        a.view.wb.recalc();
        a.view.forget_undo();
        Ok(format!("{name}: 셀 {}개를 승인했습니다 (커밋 {c})", picked.len()))
    });
}

/// A sheet name as a SQL table name (quoted when it is not a plain word).
fn sql_name(name: &str) -> String {
    if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit()) {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

fn shown(raw: &str) -> String {
    if raw.is_empty() {
        "(빈 칸)".into()
    } else {
        raw.chars().take(40).collect()
    }
}

/// The CSV import options; None when the user cancels.
pub fn csv_options(hwnd: HWND, path: &Path) -> Option<(String, csv::ImportOptions)> {
    let (font, scale) = with(|a| (a.font, a.scale()))?;
    let mut fields = vec![
        Field::Text { label: "가져올 시트 이름".into(), text: files::sheet_name_for(path), password: false },
        Field::Check { label: "첫 행을 머리글(열 이름)로 사용".into(), on: true },
        Field::Check { label: "숫자·날짜 형식 자동 감지".into(), on: true },
        Field::Text { label: "열 형식 지정 (선택, 예: 1=Text, 3=Decimal128)".into(), text: String::new(), password: false },
    ];
    let preview = files::csv_preview(path, 4);
    let mut info = String::from("미리 보기:");
    for (i, row) in preview.iter().enumerate() {
        let cells: Vec<String> = row.iter().take(5).map(|c| c.chars().take(12).map(|ch| if ch < ' ' { ' ' } else { ch }).collect()).collect();
        info.push_str(&format!("\n{}행: {}{}", i + 1, cells.join(" | "), if row.len() > 5 { " | …" } else { "" }));
    }
    fields.push(Field::Info(info));
    loop {
        if !form(hwnd, "CSV 가져오기", &mut fields, "가져오기", font, scale) {
            return None;
        }
        let sheet = fields[0].text().trim().to_string();
        match files::parse_column_types(fields[3].text()) {
            Ok(types) if !sheet.is_empty() => {
                let opts = csv::ImportOptions { has_header: fields[1].on(), infer_types: fields[2].on(), column_types: types, ..Default::default() };
                return Some((sheet, opts));
            }
            Ok(_) => sys::error(hwnd, "시트 이름을 입력하세요."),
            Err(e) => sys::error(hwnd, &e),
        }
    }
}

/// The chart editor: title, type, data range, series names, size and the display options of
/// the selected chart, applied as one undoable step.
fn edit_chart(hwnd: HWND) {
    let Some((i, ch, sheet, font, scale)) =
        with(|a| a.chart_sel.and_then(|i| a.view.look().charts.get(i).cloned().map(|c| (i, c, a.view.sheet_name(), a.font, a.scale())))).flatten()
    else {
        sys::message(hwnd, "고칠 차트를 먼저 누르세요.", "차트 편집", MB_OK | MB_ICONINFORMATION);
        return;
    };
    let kinds: Vec<String> = ChartKind::ALL.iter().map(|k| menus::chart_kind_label(*k).to_string()).collect();
    let text = |label: &str, text: String| Field::Text { label: label.into(), text, password: false };
    let check = |label: &str, on: bool| Field::Check { label: label.into(), on };
    let mut fields = vec![
        text("제목 (비우면 계열 이름)", ch.title.clone()),
        Field::Choice { label: "차트 종류".into(), items: kinds, sel: ChartKind::ALL.iter().position(|k| *k == ch.kind).unwrap_or(0) },
        text("데이터 범위 (첫 행은 계열 이름, 첫 열은 항목 이름; 예: A1:C10, 매출!A1:C10)", area_text(&ch)),
        text("계열 이름 (쉼표로 구분, 비운 자리는 데이터의 머리글)", ch.series_names.join(", ")),
        text("크기 (너비 x 높이, 픽셀)", format!("{} x {}", ch.width, ch.height)),
        check("범례", ch.legend),
        check("눈금선", ch.grid),
        check("데이터 레이블", ch.labels),
        check("행/열 전환 (행마다 계열 하나)", ch.switch_rc),
        text("그리지 않을 열 (예: C, D; 행/열을 전환했으면 행 번호)", skip_text(&ch)),
        text("항목(가로) 축 제목", ch.x_title.clone()),
        text("값(세로) 축 제목", ch.y_title.clone()),
    ];
    loop {
        if !form(hwnd, "차트 편집", &mut fields, "적용", font, scale) {
            return;
        }
        let kind = ChartKind::ALL[fields[1].choice().min(ChartKind::ALL.len() - 1)];
        let parsed = with(|a| parse_area(fields[2].text(), &sheet, &a.view.wb)).unwrap_or_else(|| Err("통합 문서가 없습니다".into())).and_then(|(on, data)| {
            let skip = parse_skip(fields[9].text(), data, fields[8].on() && !kind.is_xy())?;
            Ok((on, data, skip, parse_size(fields[4].text())?))
        });
        match parsed {
            Ok((on, data, skip, (width, height))) => {
                let e = ChartEdit {
                    title: fields[0].text().to_string(),
                    kind,
                    sheet: on,
                    data,
                    skip,
                    series_names: parse_series_names(fields[3].text()),
                    width,
                    height,
                    legend: fields[5].on(),
                    grid: fields[6].on(),
                    labels: fields[7].on(),
                    switch_rc: fields[8].on(),
                    axis_titles: (fields[10].text().to_string(), fields[11].text().to_string()),
                };
                act(|a| a.view.edit_chart(i, e).map(|_| "차트를 고쳤습니다 (Ctrl+Z로 되돌리기)".to_string()));
                return;
            }
            Err(e) => sys::error(hwnd, &e),
        }
    }
}

/// Re-encrypts the current column under a new key and passphrase.
fn change_key(hwnd: HWND, col: u32) {
    let Some((sheet, old, font, scale)) =
        with(|a| (a.view.sheet_name(), a.view.sheet().column(col).filter(|c| c.encrypted).map(|c| c.key_id.clone()), a.font, a.scale()))
    else {
        return;
    };
    let Some(old) = old else {
        sys::message(hwnd, "암호화된 열의 셀을 고른 뒤 다시 실행하세요.", "열 키 바꾸기", MB_OK | MB_ICONINFORMATION);
        return;
    };
    if !extra::open_key(hwnd, &old, false) {
        return;
    }
    let mut fields = vec![
        Field::Info(format!("{sheet}!{} 열을 새 키와 새 암호로 다시 암호화합니다. 이전 암호로는 이 열을 더 열 수 없습니다.", aegis_core::value::col_name(col))),
        Field::Text { label: "새 키 이름".into(), text: format!("{old}-2"), password: false },
        Field::Text { label: "새 암호 (8자 이상)".into(), text: String::new(), password: true },
        Field::Text { label: "새 암호 확인".into(), text: String::new(), password: true },
    ];
    if !form(hwnd, "열 키 바꾸기", &mut fields, "바꾸기", font, scale) {
        return;
    }
    let (new, pass) = (fields[1].text().trim().to_string(), fields[2].text().to_string());
    if pass.chars().count() < 8 || pass != fields[3].text() {
        sys::error(hwnd, "새 암호는 8자 이상이고 두 번 똑같이 입력해야 합니다.");
        return;
    }
    if new.is_empty() || with(|a| a.ks.metadata().contains_key(&new)) != Some(false) {
        sys::error(hwnd, "새 키 이름이 비어 있거나 이미 있는 키입니다.");
        return;
    }
    act(|a| {
        a.ks.create_key(&new, &pass, aegis_security::keystore::DEFAULT_KDF_ITERATIONS)?;
        // a readable title stays readable
        let title = a.view.sheet().readable_title(col).map_or(TitleRow::None, |(row, _)| TitleRow::At(row));
        a.ks.decrypt_column(&mut a.view.wb, &sheet, col)?;
        if let Err(e) = a.ks.encrypt_column_titled(&mut a.view.wb, &sheet, col, &new, title) {
            // never leave the column in plaintext
            a.ks.encrypt_column_titled(&mut a.view.wb, &sheet, col, &old, title)?;
            return Err(e);
        }
        a.view.wb.recalc();
        a.view.forget_undo();
        Ok(format!("{sheet}!{} 열을 키 '{new}'로 다시 암호화했습니다 (.aegis로 저장하세요)", aegis_core::value::col_name(col)))
    });
}

/// Saves a macro-enabled copy and opens it in Excel, which owns running the macros.
fn vba_in_excel(hwnd: HWND) {
    let has = with(|a| a.view.wb.extras.iter().any(|(k, _)| k == "vba_project")).unwrap_or(false);
    if !has {
        sys::message(hwnd, "이 통합 문서에는 VBA 매크로가 없습니다. .xlsm 파일을 열면 매크로가 보존됩니다.", "VBA", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let initial = with(|a| a.view.path.as_ref().map(|p| p.with_extension("copy.xlsm").to_string_lossy().into_owned())).flatten();
    let Some(path) = sys::file_dialog(hwnd, true, &[("Excel 매크로 사용 통합 문서 (*.xlsm)", "*.xlsm")], "xlsm", initial.as_deref()) else { return };
    let path = path.with_extension("xlsm");
    let r = with(|a| files::save(&a.view.wb, &a.ks, &path, &a.view.sheet_name()));
    match r {
        Some(Ok(_)) => {
            let full = std::fs::canonicalize(&path).unwrap_or(path.clone());
            let shown = full.to_string_lossy().trim_start_matches(r"\\?\").to_string();
            let msg = match sys::shell_open(hwnd, "excel.exe", &format!("\"{shown}\"")) {
                Ok(()) => format!("복사본을 Excel에서 엽니다: {shown}"),
                Err(_) => format!("복사본을 저장했습니다: {shown}. Excel에서 열어 Alt+F8로 매크로를 실행하세요."),
            };
            with(|a| a.say(msg, false));
        }
        Some(Err(e)) => sys::error(hwnd, &format!("복사본을 저장하지 못했습니다:\n{e}")),
        None => {}
    }
}

/// Settings → Feature Packages: choose a preset profile or toggle individual built-in packages.
/// Hiding a package only tidies menus and autocomplete; formulas using it still calculate.
fn edit_packages(hwnd: HWND) {
    use aegis_core::packages::{FeatureProfile, BUILTIN_PACKAGES};
    let Some((cur, font, scale)) = with(|a| (a.settings.packages.clone(), a.font, a.scale())) else {
        return;
    };
    let toggleable: Vec<_> = BUILTIN_PACKAGES.iter().filter(|p| !p.always_on).collect();
    let mut profile_items = vec!["개별 체크 선택 유지".to_string()];
    for p in FeatureProfile::ALL {
        profile_items.push(p.label_ko().to_string());
    }
    let mut fields = vec![
        Field::Info("패키지를 끄면 메뉴와 함수 자동 완성에서만 숨겨집니다.\n이미 파일에 있는 수식은 계속 계산되며, 셀 왼쪽 위 주황 표시로 안내됩니다.".into()),
        Field::Choice { label: "빠른 기능 프로필 (선택 시 아래 체크보다 우선)".into(), items: profile_items, sel: 0 },
    ];
    for p in &toggleable {
        fields.push(Field::Check { label: format!("{} — {}", p.label_ko, p.description_ko), on: cur.is_enabled(p.id) });
    }
    if !form(hwnd, "기능 패키지 설정", &mut fields, "적용", font, scale) {
        return;
    }
    let choice = fields[1].choice();
    let next = if choice > 0 && choice <= FeatureProfile::ALL.len() {
        FeatureProfile::ALL[choice - 1].package_set()
    } else {
        let mut p = cur;
        for (i, meta) in toggleable.iter().enumerate() {
            p.set_enabled(meta.id, fields[2 + i].on());
        }
        p
    };
    with(|a| {
        a.settings.packages = next;
        a.apply_packages();
        if !a.smoke {
            a.settings.save();
        }
        let label = a
            .settings
            .packages
            .matching_profile()
            .map(|p| p.label_ko().to_string())
            .unwrap_or_else(|| format!("사용자 지정 ({})", a.settings.packages.to_setting_value()));
        a.say(format!("기능 패키지 적용: {label}"), false);
    });
}

/// After opening or importing: the PII banner lists the columns that look personal.
pub fn check_pii(a: &mut super::App) {
    let found = inspect::scan_pii(&a.view.wb);
    a.ui.pii = (!found.is_empty()).then_some(found);
    a.layout();
}
