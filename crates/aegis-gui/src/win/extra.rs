//! Menu commands for the rest of the workbook engine: Paste Special, fill modes, live pivot
//! tables, column settings and data contracts, exchange rates, the optimizer, input macros, PII
//! scans, key locking, sample workbooks, importing sheets, the live MCP pipe and help lists.

use super::form::{form, Field};
use super::menus::{cmd, popup_here, Item};
use super::{act, ask, confirm_discard, report, sys, with, App};
use crate::files;
use crate::model::PasteMode;
use aegis_core::autofill::FillMode;
use aegis_core::contract::{Contract, ContractReport};
use aegis_core::{samples, CellCoord, StrongType, Unit, Value, Workbook};
use aegis_mcp::{transport, CapabilityToken, Gatekeeper, McpServer};
use aegis_security::keystore::TitleRow;
use aegis_security::{pii, KeyStore};
use std::cell::RefCell;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, SMTO_ABORTIFHUNG, WM_APP};

pub const ID_PASTE_VALUES: usize = 800;
pub const ID_PASTE_FORMULAS: usize = 801;
pub const ID_PASTE_FORMATS: usize = 802;
pub const ID_PASTE_TRANSPOSE: usize = 803;
pub const ID_FILL_SERIES: usize = 805;
pub const ID_FILL_COPY: usize = 806;
pub const ID_FILL_FORMATS: usize = 807;
pub const ID_FILL_NO_FORMATS: usize = 808;
pub const ID_DUP_SHEET: usize = 810;
pub const ID_PIVOT_REFRESH: usize = 811;
pub const ID_SQL_REFRESH: usize = 812;
pub const ID_COL_RENAME: usize = 813;
pub const ID_COL_SETTINGS: usize = 814;
pub const ID_CONTRACT_CHECK: usize = 815;
pub const ID_CONTRACT_QUARANTINE: usize = 816;
pub const ID_FX: usize = 817;
pub const ID_OPTIMIZE: usize = 818;
pub const ID_OPTIMIZE_APPLY: usize = 819;
pub const ID_MACRO_RECORD: usize = 820;
pub const ID_MACRO_PLAY: usize = 821;
pub const ID_PII: usize = 822;
pub const ID_LOCK_ALL: usize = 823;
pub const ID_SAMPLE_DEMO: usize = 824;
pub const ID_SAMPLE_BIG: usize = 825;
pub const ID_IMPORT: usize = 826;
pub const ID_MCP_PIPE: usize = 827;
pub const ID_MCP_CONFIG: usize = 828;
pub const ID_HELP_FUNCS: usize = 829;
pub const ID_HELP_KEYS: usize = 830;
pub const ID_FREEZE_ROW: usize = 831;
pub const ID_FREEZE_COL: usize = 832;
pub const ID_AUTOFIT_ROWS: usize = 833;
pub const ID_ENCRYPT_COL: usize = 834;
pub const ID_DECRYPT_COL: usize = 835;
pub const ID_AUDIT_EXPORT: usize = 836;
pub const ID_WASM_LOAD: usize = 837;
pub const ID_FONT_BIGGER: usize = 838;
pub const ID_FONT_SMALLER: usize = 839;

/// Excel's font size steps for Ctrl+Shift+> / <.
const SIZES: [f32; 16] = [8.0, 9.0, 10.0, 11.0, 12.0, 14.0, 16.0, 18.0, 20.0, 22.0, 24.0, 26.0, 28.0, 36.0, 48.0, 72.0];

fn next_size(pt: f32, up: bool) -> f32 {
    if up {
        SIZES.iter().copied().find(|s| *s > pt + 0.01).unwrap_or(pt)
    } else {
        SIZES.iter().rev().copied().find(|s| *s < pt - 0.01).unwrap_or(pt)
    }
}

/// The window hands its workbook to the MCP pipe (sent from the pipe thread).
pub const WM_LIVE_PULL: u32 = WM_APP + 41;
/// The MCP pipe hands a changed workbook to the window.
pub const WM_LIVE_PUSH: u32 = WM_APP + 42;

pub fn edit_items() -> Vec<Item> {
    vec![
        Item::Sub(
            "선택하여 붙여넣기".into(),
            vec![
                cmd(ID_PASTE_VALUES, "값만\tCtrl+Shift+V"),
                cmd(ID_PASTE_FORMULAS, "수식만"),
                cmd(ID_PASTE_FORMATS, "서식만"),
                cmd(ID_PASTE_TRANSPOSE, "행/열 바꿈"),
            ],
        ),
        Item::Sub(
            "채우기".into(),
            vec![
                cmd(ID_FILL_SERIES, "연속 데이터 채우기"),
                cmd(ID_FILL_COPY, "셀 복사"),
                cmd(ID_FILL_FORMATS, "서식만 채우기"),
                cmd(ID_FILL_NO_FORMATS, "서식 없이 채우기"),
            ],
        ),
    ]
}

pub fn view_items() -> Vec<Item> {
    let mut v = vec![cmd(ID_FREEZE_ROW, "첫 행 고정"), cmd(ID_FREEZE_COL, "첫 열 고정")];
    v.extend(super::screen::view_items());
    v
}

pub fn file_items() -> Vec<Item> {
    vec![
        cmd(ID_IMPORT, "시트 가져오기 (xlsx, csv, jsonl)..."),
        cmd(ID_WASM_LOAD, "WASM 사용자 함수 불러오기..."),
        Item::Sub("예제".into(), vec![cmd(ID_SAMPLE_DEMO, "기능 데모 통합 문서"), cmd(ID_SAMPLE_BIG, "대용량 시트 추가 (200만 행)")]),
    ]
}

pub fn insert_items() -> Vec<Item> {
    vec![cmd(ID_DUP_SHEET, "시트 복제")]
}

pub fn format_items() -> Vec<Item> {
    let mut v = vec![cmd(ID_AUTOFIT_ROWS, "행 높이 자동 맞춤"), cmd(ID_FONT_BIGGER, "글꼴 크게	Ctrl+Shift+>"), cmd(ID_FONT_SMALLER, "글꼴 작게	Ctrl+Shift+<")];
    v.extend(super::screen::format_items());
    v
}

pub fn data_items() -> Vec<Item> {
    vec![
        Item::Sep,
        cmd(ID_PIVOT_REFRESH, "피벗 테이블 모두 새로 고침"),
        cmd(ID_SQL_REFRESH, "SQL 시트 모두 새로 고침"),
        Item::Sep,
        cmd(ID_COL_RENAME, "열 이름 바꾸기..."),
        cmd(ID_COL_SETTINGS, "열 형식, 단위, 계약..."),
        cmd(ID_CONTRACT_CHECK, "데이터 계약 검사"),
        cmd(ID_CONTRACT_QUARANTINE, "계약 위반 행 격리"),
        Item::Sep,
        cmd(ID_FX, "환율표..."),
        cmd(ID_OPTIMIZE, "통합 문서 최적화 진단"),
        cmd(ID_OPTIMIZE_APPLY, "통합 문서 최적화 적용"),
        Item::Sep,
        cmd(ID_MACRO_RECORD, "입력 매크로 기록..."),
        cmd(ID_MACRO_PLAY, "입력 매크로 실행..."),
    ]
    .into_iter()
    .chain(super::screen::data_items())
    .chain([
        Item::Sep,
        Item::Sub(
            "보안".into(),
            vec![
                cmd(ID_ENCRYPT_COL, "현재 열 암호화..."),
                cmd(ID_DECRYPT_COL, "현재 열 암호화 해제..."),
                cmd(ID_LOCK_ALL, "모든 키 잠그기"),
                super::screen::security_items().remove(0),
                Item::Sep,
                cmd(ID_PII, "개인정보(PII) 검사"),
                cmd(ID_AUDIT_EXPORT, "감사 로그 내보내기..."),
            ],
        ),
    ])
    .collect()
}

pub fn review_items() -> Vec<Item> {
    vec![Item::Sep, Item::Check(ID_MCP_PIPE, "AI 에이전트 연결 (MCP 파이프)".into(), live_running()), cmd(ID_MCP_CONFIG, "MCP 설정 JSON 복사")]
}

pub fn help_items() -> Vec<Item> {
    vec![cmd(ID_HELP_FUNCS, "함수 목록"), cmd(ID_HELP_KEYS, "바로 가기 키"), Item::Sep]
}

fn fill(a: &mut App, mode: FillMode) -> Result<String, String> {
    a.view.fill_series(mode).map(|n| format!("{n}개 셀을 채웠습니다"))
}

fn contract_text(rep: &ContractReport, moved: bool) -> String {
    let mut out = format!("검사한 행 {}, 통과 {}, 위반 {}\n", rep.checked, rep.passed, rep.quarantined);
    if moved && rep.quarantined > 0 {
        let _ = writeln!(out, "위반 행을 '{}' 시트로 옮겼습니다.", rep.quarantine_sheet);
    }
    for (col, n) in &rep.column_counts {
        let _ = writeln!(out, "  {col}: {n}건");
    }
    for r in rep.rows.iter().take(200) {
        let _ = writeln!(out, "{}행: {}", r.source_row, r.reason);
    }
    if rep.rows.len() > 200 {
        let _ = writeln!(out, "... 외 {}행", rep.rows.len() - 200);
    }
    for w in &rep.warnings {
        let _ = writeln!(out, "경고: {w}");
    }
    out
}

/// `형식=Decimal 단위=kg 필수 고유 최소=0 최대=100 정규식=^[A-Z]+$` (the pattern takes the rest).
fn column_settings_text(a: &App, col: u32) -> String {
    let Some(c) = a.view.sheet().column(col) else { return "형식=Any".into() };
    let mut parts = vec![format!("형식={}", c.ty.as_str())];
    if let Some(u) = &c.unit {
        parts.push(format!("단위={u}"));
    }
    let k = c.contract();
    if k.not_null {
        parts.push("필수".into());
    }
    if k.unique {
        parts.push("고유".into());
    }
    if !k.min.is_empty() {
        parts.push(format!("최소={}", k.min));
    }
    if !k.max.is_empty() {
        parts.push(format!("최대={}", k.max));
    }
    if !k.regex.is_empty() {
        parts.push(format!("정규식={}", k.regex));
    }
    parts.join(" ")
}

fn parse_column_settings(text: &str) -> Result<(StrongType, Option<Unit>, Contract), String> {
    let (mut ty, mut unit, mut k) = (StrongType::Any, None, Contract::default());
    let mut rest = text.trim();
    while !rest.is_empty() {
        let (word, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let (key, value) = word.split_once('=').unwrap_or((word, ""));
        match key.to_lowercase().as_str() {
            "형식" | "type" => {
                ty = StrongType::parse(value).ok_or_else(|| format!("형식 '{value}'을(를) 알 수 없습니다 (Int64, Double, Decimal, String, ISO-Date, Bool)"))?
            }
            "단위" | "unit" => {
                unit = if value.is_empty() { None } else { Some(Unit::parse(value).ok_or_else(|| format!("단위 '{value}'을(를) 알 수 없습니다"))?) }
            }
            "필수" | "not_null" => k.not_null = true,
            "고유" | "unique" => k.unique = true,
            "최소" | "min" => k.min = value.to_string(),
            "최대" | "max" => k.max = value.to_string(),
            "정규식" | "regex" => {
                // the pattern may hold spaces: it takes the rest of the line
                let start = rest.find('=').map_or(rest.len(), |i| i + 1);
                k.regex = rest[start..].trim().to_string();
                break;
            }
            other => return Err(format!("'{other}'을(를) 알 수 없습니다 (형식= 단위= 필수 고유 최소= 최대= 정규식=)")),
        }
        rest = tail.trim_start();
    }
    Ok((ty, unit, k))
}

/// Shortcut list for Help.
const KEYS: &str = "\
Ctrl+Shift+P / Alt+Q\t명령, 함수, 시트, 최근 문서 찾기
Ctrl+N / Ctrl+O / Ctrl+S\t새로 만들기 / 열기 / 저장
Ctrl+Shift+S\t다른 이름으로 저장
Ctrl+Z / Ctrl+Y\t실행 취소 / 다시 실행
Ctrl+X / Ctrl+C / Ctrl+V\t잘라내기 / 복사 / 붙여넣기
Ctrl+Shift+V\t값만 붙여넣기
Ctrl+D / Ctrl+R\t아래로 / 오른쪽으로 채우기
Alt+=\t자동 합계
Ctrl+; / Ctrl+Shift+;\t오늘 날짜 / 현재 시각 넣기
Ctrl+F / Ctrl+H\t찾기 / 바꾸기
F3\t다음 찾기
Shift+F3\t함수 찾기
Ctrl+G\t이동 (셀 주소나 이름)
Ctrl+A\t모두 선택
Shift+Space / Ctrl+Space\t행 전체 / 열 전체 선택
Ctrl+Shift++ / Ctrl+-\t행·열 삽입 / 삭제
Ctrl+9 / Ctrl+0\t행 / 열 숨기기 (Shift를 함께 누르면 다시 보이기)
Ctrl+B / Ctrl+I / Ctrl+U\t굵게 / 기울임 / 밑줄
Ctrl+1\t셀 서식
Ctrl+Shift+> / <\t글꼴 크기 키우기 / 줄이기
Ctrl+K\t링크
Shift+F2\t메모
Ctrl+Shift+L\t필터
Alt+↓\t셀의 목록이나 그 열의 필터 열기
F2\t셀 편집
F4\t수식의 참조 고정 바꾸기 (A1, $A$1, A$1, $A1)
Alt+Enter\t셀 안에서 줄 나누기
F9\t다시 계산
Shift+F11\t새 시트
Ctrl+PgUp / PgDn\t이전 / 다음 시트
Alt+← / Alt+→\t뒤로 / 앞으로 (앞서 보던 시트·위치, 마우스 뒤로·앞으로 단추도 됨)
Ctrl+화살표\t데이터 끝으로 이동
Ctrl+휠\t확대 / 축소
Ctrl+Shift+I\t검사기 패널
Ctrl+F1\t리본 접기 / 펴기
Alt+F, E, V, I, O, M, D, R\t파일, 편집, 보기, 삽입, 서식, 수식, 데이터, 검토 메뉴
Shift+F10\t셀 메뉴";

/// Handles the commands of this module; false for any other id.
pub fn command(hwnd: HWND, id: usize, at: CellCoord) -> bool {
    if super::screen::command(hwnd, id, at) {
        return true;
    }
    match id {
        ID_PASTE_VALUES | ID_PASTE_FORMULAS | ID_PASTE_FORMATS | ID_PASTE_TRANSPOSE => {
            let mode = match id {
                ID_PASTE_VALUES => PasteMode::Values,
                ID_PASTE_FORMULAS => PasteMode::Formulas,
                ID_PASTE_FORMATS => PasteMode::Formats,
                _ => PasteMode::Transpose,
            };
            act(|a| a.view.paste_special(mode).map(|n| format!("{n}개 셀에 붙여넣었습니다")));
        }
        ID_FILL_SERIES => act(|a| fill(a, FillMode::Series)),
        ID_FILL_COPY => act(|a| fill(a, FillMode::Copy)),
        ID_FILL_FORMATS => act(|a| fill(a, FillMode::Formats)),
        ID_FILL_NO_FORMATS => act(|a| fill(a, FillMode::WithoutFormats)),
        ID_FREEZE_ROW | ID_FREEZE_COL => act(|a| {
            a.view.freeze_first(id == ID_FREEZE_ROW);
            Ok(if id == ID_FREEZE_ROW { "첫 행을 고정했습니다".into() } else { "첫 열을 고정했습니다".into() })
        }),
        ID_AUTOFIT_ROWS => act(|a| {
            let sel = a.view.selection();
            a.autofit_rows(sel.r0, sel.r1).map(|_| String::new())
        }),
        ID_FONT_BIGGER | ID_FONT_SMALLER => act(|a| {
            let st = a.view.style(a.view.cursor);
            let pt = if st.font_tenths > 0 { st.font_tenths as f32 / 10.0 } else { 10.0 };
            a.apply_font_size(&next_size(pt, id == ID_FONT_BIGGER).to_string())
        }),
        ID_DUP_SHEET => act(|a| a.view.duplicate_sheet().map(|n| format!("'{n}' 시트를 만들었습니다"))),
        ID_PIVOT_REFRESH => act(|a| a.view.refresh_pivots().map(|n| format!("피벗 테이블 {n}개를 새로 고쳤습니다"))),
        ID_SQL_REFRESH => act(|a| a.view.refresh_queries().map(|n| format!("SQL 시트 {n}개를 새로 고쳤습니다"))),
        ID_COL_RENAME => {
            let cur = with(|a| a.view.sheet().column(at.col).map(|c| c.name.clone()).unwrap_or_default()).unwrap_or_default();
            let col = aegis_core::value::col_name(at.col);
            if let Some(name) = ask(hwnd, "열 이름 바꾸기", &format!("{col} 열의 이름 (수식의 Sheet[열] 참조도 바뀝니다)"), &cur) {
                act(|a| a.view.rename_column(at.col, name.trim()).map(|_| format!("{col} 열: {}", name.trim())));
            }
        }
        ID_COL_SETTINGS => {
            let Some(cur) = with(|a| column_settings_text(a, at.col)) else { return true };
            let col = aegis_core::value::col_name(at.col);
            let label = format!("{col} 열: 형식= 단위= 필수 고유 최소= 최대= 정규식=");
            if let Some(t) = ask(hwnd, "열 형식, 단위, 계약", &label, &cur) {
                act(|a| {
                    let (ty, unit, k) = parse_column_settings(&t)?;
                    a.view.set_column_schema(at.col, ty, unit, &k)?;
                    a.view.wb.recalc();
                    Ok(format!("{col} 열 설정을 바꿨습니다"))
                });
            }
        }
        ID_CONTRACT_CHECK | ID_CONTRACT_QUARANTINE => {
            let moving = id == ID_CONTRACT_QUARANTINE;
            match with(|a| {
                let r = a.view.check_contracts(1, moving);
                a.refresh(false);
                r
            }) {
                Some(Ok(rep)) => report(hwnd, "데이터 계약", &contract_text(&rep, moving)),
                Some(Err(e)) => sys::error(hwnd, &e),
                None => {}
            }
        }
        ID_FX => {
            let cur = with(|a| a.view.wb.fx.to_text().trim_end().replace('\n', "; ")).unwrap_or_default();
            let label = "기준일 YYYY-MM-DD; YYYY-MM-DD USD KRW 1350.25; ... (세미콜론으로 구분)";
            if let Some(t) = ask(hwnd, "환율표", label, &cur) {
                act(|a| a.view.set_fx(&t.replace(';', "\n")).map(|n| format!("환율 {n}개를 적용했습니다")));
            }
        }
        ID_OPTIMIZE | ID_OPTIMIZE_APPLY => {
            if id == ID_OPTIMIZE_APPLY {
                let q = "수식, 문자열, 빈 셀을 압축합니다. 모든 값이 그대로일 때만 적용됩니다. 계속할까요?";
                if sys::message(hwnd, q, "통합 문서 최적화", MB_YESNO | MB_ICONQUESTION) != IDYES {
                    return true;
                }
            }
            match with(|a| {
                let r = a.view.optimize(id == ID_OPTIMIZE_APPLY);
                a.refresh(false);
                r
            }) {
                Some(Ok(rep)) => report(hwnd, "통합 문서 최적화", &aegis_core::optimize::report_lines(&rep).join("\n")),
                Some(Err(e)) => sys::error(hwnd, &e),
                None => {}
            }
        }
        ID_MACRO_RECORD => {
            if let Some(name) = ask(hwnd, "입력 매크로 기록", "선택한 셀의 입력을 저장할 이름", "Macro1") {
                act(|a| a.view.record_macro(name.trim()).map(|_| format!("매크로 '{}'을(를) 기록했습니다", name.trim())));
            }
        }
        ID_MACRO_PLAY => {
            let names: Vec<String> = with(|a| aegis_core::pivot::macros(a.view.sheet()).into_keys().collect()).unwrap_or_default();
            if names.is_empty() {
                sys::message(hwnd, "이 시트에 기록된 입력 매크로가 없습니다.", "입력 매크로", MB_OK | MB_ICONINFORMATION);
                return true;
            }
            let items: Vec<Item> = names.iter().enumerate().map(|(i, n)| cmd(menus_dynamic(i), n)).collect();
            if let Some(name) = popup_here(hwnd, &items).and_then(|i| names.get(i - menus_dynamic(0)).cloned()) {
                act(|a| a.view.play_macro(&name).map(|n| format!("'{name}': {n}개 셀")));
            }
        }
        ID_PII => {
            let text = with(|a| {
                let mut out = String::new();
                for sh in a.view.wb.sheets() {
                    for f in pii::scan_sheet(&a.view.wb, &sh.name, &pii::ScanOptions::default()) {
                        let kinds: Vec<String> = f.counts.iter().map(|(k, n)| format!("{} {n}", k.name_ko())).collect();
                        let _ = writeln!(
                            out,
                            "{}!{} ({}): {} - {}/{}셀 ({:.0}%) [{}]",
                            f.sheet,
                            aegis_core::value::col_name(f.col),
                            f.col_name,
                            f.dominant.name_ko(),
                            f.matched,
                            f.scanned,
                            f.ratio * 100.0,
                            kinds.join(", ")
                        );
                    }
                }
                if out.is_empty() {
                    out.push_str("개인정보로 보이는 열이 없습니다.");
                } else {
                    out.push_str("\n데이터 > 열 형식을 열고 암호화하거나, 공유 전에 지우세요.");
                }
                out
            });
            if let Some(t) = text {
                report(hwnd, "개인정보(PII) 검사", &t);
            }
        }
        ID_LOCK_ALL => act(|a| {
            let ids: Vec<String> = a.ks.metadata().keys().filter(|k| a.ks.is_unlocked(k)).cloned().collect();
            if ids.is_empty() {
                return Ok("열려 있는 키가 없습니다".into());
            }
            for k in &ids {
                a.ks.lock(&mut a.view.wb, k)?;
            }
            a.view.wb.recalc();
            // the undo steps and the texts drawn lately may hold the plaintext
            a.view.forget_undo();
            a.gfx.forget_texts();
            Ok(format!("키를 잠갔습니다: {}", ids.join(", ")))
        }),
        ID_SAMPLE_DEMO => {
            if confirm_discard(hwnd) {
                with(|a| {
                    a.open_workbook(samples::demo_workbook(), KeyStore::new(), None);
                    a.say("기능 데모: 차트, 조건부 서식, 단위, 통화", false);
                });
            }
        }
        ID_SAMPLE_BIG => act(|a| {
            let mut name = "Big".to_string();
            let mut i = 2;
            while a.view.wb.sheet(&name).is_some() {
                name = format!("Big{i}");
                i += 1;
            }
            let t = std::time::Instant::now();
            samples::add_big_sheet(&mut a.view.wb, &name, 2_000_000)?;
            a.view.wb.recalc();
            // a 2M-row snapshot per undo step would double the memory
            a.view.forget_undo();
            if let Some(i) = a.view.wb.sheet_index(&name) {
                a.view.select_sheet(i);
            }
            Ok(format!("'{name}' 시트: 200만 행 ({:.1}초)", t.elapsed().as_secs_f64()))
        }),
        ID_IMPORT => {
            let Some(p) = sys::open_dialog(hwnd) else { return true };
            let mut ks = KeyStore::new();
            let loaded = if files::is_csv(&p) && with(|a| a.smoke) == Some(false) {
                match super::screen::csv_options(hwnd, &p) {
                    Some((sheet, opts)) => files::load_csv(&p, &sheet, &opts),
                    None => return true,
                }
            } else {
                files::load(&p, &mut ks)
            };
            match loaded {
                Ok((src, _)) => act(|a| {
                    let mut names = Vec::new();
                    a.view.change_layout("Import sheets", |wb| {
                        for sh in src.sheets() {
                            names.push(wb.adopt_sheet(sh.clone(), false));
                        }
                        wb.recalc();
                        Ok(())
                    })?;
                    if let Some(i) = names.first().and_then(|n| a.view.wb.sheet_index(n)) {
                        a.view.select_sheet(i);
                    }
                    super::screen::check_pii(a);
                    Ok(format!("가져온 시트: {}", names.join(", ")))
                }),
                Err(e) => sys::error(hwnd, &format!("{}을(를) 열지 못했습니다:\n{e}", p.display())),
            }
        }
        ID_ENCRYPT_COL => encrypt_column(hwnd, at.col),
        ID_DECRYPT_COL => decrypt_column(hwnd, at.col),
        ID_AUDIT_EXPORT => {
            let Some(p) = sys::file_dialog(hwnd, true, &[("JSON (*.json)", "*.json"), ("CSV (*.csv)", "*.csv")], "json", None) else { return true };
            let csv = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv"));
            let r = with(|a| if csv { aegis_io::audit::export_csv(&a.view.wb, None) } else { aegis_io::audit::export_json(&a.view.wb, None) });
            if let Some(text) = r {
                match aegis_security::fs::atomic_write(&p, text.as_bytes(), None) {
                    Ok(()) => {
                        with(|a| a.say(format!("감사 로그를 저장했습니다: {}", p.display()), false));
                    }
                    Err(e) => sys::error(hwnd, &e),
                }
            }
        }
        ID_WASM_LOAD => {
            let Some(p) = sys::file_dialog(hwnd, false, &[("WebAssembly (*.wasm)", "*.wasm")], "wasm", None) else { return true };
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let Some(name) = ask(hwnd, "WASM 사용자 함수", "모듈 이름 (=WASM(\"이름\", \"함수\", ...)으로 부릅니다)", &stem) else {
                return true;
            };
            let bytes = match aegis_security::fs::read_limited(&p, 16 << 20) {
                Ok(b) => b,
                Err(e) => {
                    sys::error(hwnd, &e);
                    return true;
                }
            };
            let r = with(|a| -> Result<String, String> {
                let name = name.trim();
                a.view.wb.wasm.register_module(name, &bytes)?;
                let funcs: Vec<String> = a.view.wb.wasm.module(name).map(|m| m.exports.keys().cloned().collect()).unwrap_or_default();
                a.view.wb.recalc();
                a.view.touch();
                a.refresh(false);
                let example = funcs.first().map(|f| format!("=WASM(\"{name}\", \"{f}\", A1)")).unwrap_or_default();
                Ok(format!("모듈 '{name}' ({}바이트, SHA-256 검증 후 파일에 저장)\n\n함수: {}\n\n예: {example}", bytes.len(), funcs.join(", ")))
            });
            match r {
                Some(Ok(t)) => report(hwnd, "WASM 사용자 함수", &t),
                Some(Err(e)) => sys::error(hwnd, &e),
                None => {}
            }
        }
        ID_MCP_PIPE => toggle_live(hwnd),
        ID_MCP_CONFIG => copy_config(hwnd),
        ID_HELP_FUNCS => {
            let names: Vec<String> = with(|a| a.view.wb.registry.names(true)).unwrap_or_default();
            let mut out = format!("활성 함수 {}개\n\n", names.len());
            for row in names.chunks(6) {
                out.push_str(&row.join(", "));
                out.push('\n');
            }
            report(hwnd, "함수 목록", &out);
        }
        ID_HELP_KEYS => report(hwnd, "바로 가기 키", KEYS),
        _ => return false,
    }
    true
}

/// Asks for a passphrase; a new key asks twice.
fn passphrase(hwnd: HWND, key: &str, new: bool) -> Option<String> {
    let (font, scale) = with(|a| (a.font, a.scale()))?;
    let label = if new { format!("새 키 '{key}'의 암호 (8자 이상, 잊으면 복구할 수 없습니다)") } else { format!("키 '{key}'의 암호") };
    let pass = sys::prompt(hwnd, "열 암호화", &label, "", true, font, scale)?;
    if new {
        if pass.chars().count() < 8 {
            sys::error(hwnd, "암호는 8자 이상이어야 합니다.");
            return None;
        }
        let again = sys::prompt(hwnd, "열 암호화", "암호 확인", "", true, font, scale)?;
        if again != pass {
            sys::error(hwnd, "두 암호가 다릅니다.");
            return None;
        }
    }
    Some(pass)
}

/// Makes sure `key` is unlocked (creating it when `create`); false when the user gave up.
pub fn open_key(hwnd: HWND, key: &str, create: bool) -> bool {
    let Some((exists, unlocked)) = with(|a| (a.ks.metadata().contains_key(key), a.ks.is_unlocked(key))) else { return false };
    if unlocked {
        return true;
    }
    if !exists && !create {
        sys::error(hwnd, &format!("키 '{key}'이(가) 이 통합 문서에 없습니다."));
        return false;
    }
    let Some(pass) = passphrase(hwnd, key, !exists) else { return false };
    let r = with(|a| -> Result<(), String> {
        if exists {
            a.ks.unlock(key, &pass)?;
            a.ks.reveal(&mut a.view.wb)?;
            a.view.wb.recalc();
        } else {
            a.ks.create_key(key, &pass, aegis_security::keystore::DEFAULT_KDF_ITERATIONS)?;
        }
        Ok(())
    });
    match r {
        Some(Ok(())) => true,
        Some(Err(e)) => {
            sys::error(hwnd, &format!("키를 열지 못했습니다: {e}"));
            false
        }
        None => false,
    }
}

fn encrypt_column(hwnd: HWND, col: u32) {
    let Some((sheet, encrypted, first)) = with(|a| (a.view.sheet_name(), a.view.sheet().is_encrypted(col), a.ks.metadata().keys().next().cloned())) else {
        return;
    };
    let letter = aegis_core::value::col_name(col);
    if encrypted {
        sys::error(hwnd, &format!("{letter} 열은 이미 암호화되어 있습니다."));
        return;
    }
    let Some((title, font, scale)) = with(|a| (a.view.sheet().sure_title_row(col), a.font, a.scale())) else { return };
    let mut fields = vec![
        Field::Info(format!(
            "{sheet}!{letter} 열을 AES-256-GCM으로 암호화합니다. 제목 행에 적은 행의 셀은 암호화하지 않아서 열 이름으로 계속 찾을 수 있습니다."
        )),
        Field::Text {
            label: "키 이름 (여러 열이 한 키를 같이 쓸 수 있습니다)".into(), text: first.unwrap_or_else(|| "key1".into()), password: false
        },
        Field::Text {
            label: "제목 행 번호 (비우면 제목까지 암호화)".into(), text: title.map_or_else(String::new, |r| (r + 1).to_string()), password: false
        },
    ];
    let (key, title) = loop {
        if !form(hwnd, "열 암호화", &mut fields, "암호화", font, scale) {
            return;
        }
        let row = fields[2].text().trim();
        let title = match row.parse::<u64>() {
            _ if row.is_empty() => TitleRow::None,
            Ok(n @ 1..=1_048_576) => TitleRow::At(n - 1),
            _ => {
                sys::error(hwnd, "제목 행에는 행 번호를 숫자로 적으세요 (예: 1). 제목이 없으면 비워 두세요.");
                continue;
            }
        };
        break (fields[1].text().trim().to_string(), title);
    };
    if key.is_empty() || !open_key(hwnd, &key, true) {
        return;
    }
    act(|a| {
        if let TitleRow::At(row) = title {
            if !matches!(a.view.sheet().value(CellCoord::new(row, col)), Value::Text(t) if !t.trim().is_empty()) {
                return Err(format!("{letter}{}에 제목 글자가 없습니다. 암호화하지 않았습니다.", row + 1));
            }
        }
        let done = a.ks.encrypt_column_titled(&mut a.view.wb, &sheet, col, &key, title)?;
        a.view.wb.recalc();
        // the undo steps hold the plaintext
        a.view.forget_undo();
        let kept = done.title.map_or_else(String::new, |(_, t)| format!(", 제목 '{t}'은(는) 그대로 보입니다"));
        Ok(format!("{sheet}!{letter} 열의 {}개 셀을 키 '{key}'로 암호화했습니다{kept} (.aegis로 저장하세요)", done.cells))
    });
}

fn decrypt_column(hwnd: HWND, col: u32) {
    let Some((sheet, key)) = with(|a| (a.view.sheet_name(), a.view.sheet().column(col).filter(|c| c.encrypted).map(|c| c.key_id.clone()))) else { return };
    let letter = aegis_core::value::col_name(col);
    let Some(key) = key else {
        sys::error(hwnd, &format!("{letter} 열은 암호화되어 있지 않습니다."));
        return;
    };
    let q = format!("{sheet}!{letter} 열을 평문으로 되돌릴까요? 파일에 암호 없이 저장됩니다.");
    if sys::message(hwnd, &q, "열 암호화 해제", MB_YESNO | MB_ICONQUESTION) != IDYES || !open_key(hwnd, &key, false) {
        return;
    }
    act(|a| {
        a.ks.decrypt_column(&mut a.view.wb, &sheet, col)?;
        a.view.wb.recalc();
        a.view.forget_undo();
        Ok(format!("{sheet}!{letter} 열의 암호화를 해제했습니다"))
    });
}

fn menus_dynamic(i: usize) -> usize {
    super::menus::ID_DYNAMIC_BASE + i
}

// ---- live MCP pipe -----------------------------------------------------------------------------

/// The pipe an agent reaches through `aegis-mcp --connect-live <pid>`; it works on this window's
/// workbook: every request first takes the window's current workbook, and every applied change
/// or staged draft comes back to the window (one undo step).
struct Live {
    _server: transport::LocalServer,
    slot: Arc<Mutex<Option<Workbook>>>,
}

thread_local! {
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
}

pub fn pipe_name() -> String {
    format!("AegisSheet_Live_{}", std::process::id())
}

fn send(hwnd: isize, msg: u32) -> bool {
    let mut out = 0usize;
    let r = unsafe { SendMessageTimeoutW(HWND(hwnd as _), msg, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 10_000, Some(&mut out)) };
    r.0 != 0 && out == 1
}

fn start_live(hwnd: HWND) -> Result<String, String> {
    let wb = with(|a| a.ks.locked_copy(&a.view.wb)).ok_or("the window is busy")??;
    let slot: Arc<Mutex<Option<Workbook>>> = Arc::new(Mutex::new(None));
    let mut gk = Gatekeeper::new(wb, KeyStore::new());
    gk.auto_apply = false;
    let token = CapabilityToken { session_id: "gui-live".into(), max_cells_per_tx: 50, ..Default::default() };
    let mut server = McpServer::new(gk, token);
    let h = hwnd.0 as isize;
    let pull = slot.clone();
    server.set_sync_in(move |gk| {
        if send(h, WM_LIVE_PULL) {
            if let Some(wb) = pull.lock().unwrap_or_else(|e| e.into_inner()).take() {
                gk.wb = wb;
            }
        }
    });
    let push = slot.clone();
    server.set_persist(move |gk| {
        *push.lock().unwrap_or_else(|e| e.into_inner()) = Some(gk.wb.clone());
        if send(h, WM_LIVE_PUSH) {
            Ok(())
        } else {
            push.lock().unwrap_or_else(|e| e.into_inner()).take();
            Err("The AegisSheet window is busy (a dialog is open); try again".into())
        }
    });
    let local = transport::start(&pipe_name(), Arc::new(server))?;
    let path = local.path.clone();
    LIVE.with(|l| *l.borrow_mut() = Some(Live { _server: local, slot }));
    Ok(path)
}

fn toggle_live(hwnd: HWND) {
    if LIVE.with(|l| l.borrow_mut().take()).is_some() {
        with(|a| a.say("MCP 파이프를 껐습니다", false));
        return;
    }
    match start_live(hwnd) {
        Ok(path) => {
            with(|a| a.say(format!("MCP 파이프 켜짐: {path} — 에이전트의 편집은 검토할 초안이 됩니다 (검토 > AI 초안 검토)"), false));
        }
        Err(e) => sys::error(hwnd, &format!("MCP 파이프를 켜지 못했습니다: {e}")),
    }
}

pub fn live_running() -> bool {
    LIVE.with(|l| l.borrow().is_some())
}

/// Stops the pipe (the window is closing).
pub fn stop_live() {
    LIVE.with(|l| l.borrow_mut().take());
}

/// WM_LIVE_PULL: the window's workbook for the pipe, with every key locked. 1 when handed over.
pub fn on_pull() -> LRESULT {
    let Some(slot) = LIVE.with(|l| l.borrow().as_ref().map(|l| l.slot.clone())) else { return LRESULT(0) };
    match with(|a| {
        if a.mode != super::Mode::Ready {
            a.commit();
        }
        a.ks.locked_copy(&a.view.wb)
    }) {
        Some(Ok(wb)) => {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(wb);
            LRESULT(1)
        }
        _ => LRESULT(0),
    }
}

/// WM_LIVE_PUSH: the agent changed the workbook. 1 when taken.
pub fn on_push() -> LRESULT {
    let Some(slot) = LIVE.with(|l| l.borrow().as_ref().map(|l| l.slot.clone())) else { return LRESULT(0) };
    let Some(wb) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else { return LRESULT(0) };
    let taken = with(move |a| {
        let r = a.view.change_layout("AI agent", |w| {
            *w = wb;
            // it left with its keys locked
            if a.ks.reveal(w)? > 0 {
                w.recalc();
            }
            Ok(())
        });
        a.view.touch();
        a.done(r, "AI 에이전트가 통합 문서를 바꿨습니다 (검토 > AI 초안 검토)");
    });
    LRESULT(taken.is_some() as isize)
}

fn copy_config(hwnd: HWND) {
    // installed copies use the 1.x name, a cargo build the crate's
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let exe = dir.and_then(|d| ["aegis_mcp_server.exe", "aegis-mcp.exe", "aegis-mcp"].iter().map(|n| d.join(n)).find(|p| p.exists()));
    let srv = exe.map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "aegis-mcp".into());
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let json = format!(
        "{{\n  \"mcpServers\": {{\n    \"aegissheet\": {{\n      \"command\": \"{}\",\n      \"args\": [\"--connect-live\", \"{}\"]\n    }}\n  }}\n}}",
        esc(&srv),
        std::process::id()
    );
    let running = LIVE.with(|l| l.borrow().is_some());
    match sys::clipboard_set(hwnd, &json) {
        Ok(()) => with(|a| {
            a.say(
                if running {
                    "MCP 설정 JSON을 복사했습니다"
                } else {
                    "MCP 설정을 복사했습니다. 검토 > AI 에이전트 연결을 켜면 이 창에 연결됩니다"
                },
                false,
            )
        })
        .unwrap_or(()),
        Err(e) => sys::error(hwnd, &e),
    }
}

/// `--smoke-test`: an agent on another thread proposes a draft through the pipe; it must reach
/// this window's workbook as a pending review.
pub fn smoke_live(hwnd: HWND) -> Result<(), String> {
    use aegis_core::json::Json;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE};
    start_live(hwnd)?;
    let sheet = with(|a| a.view.sheet_name()).ok_or("the window is busy")?;
    let patch = Json::Obj(vec![("sheet".into(), Json::str(sheet)), ("cell".into(), Json::str("Z1")), ("value".into(), Json::str("42"))]);
    let args = Json::Obj(vec![
        ("branch_name".into(), Json::str("smoke")),
        ("description".into(), Json::str("smoke test")),
        ("patches".into(), Json::Arr(vec![patch])),
    ]);
    let params = Json::Obj(vec![("name".into(), Json::str("propose_batch_patch")), ("arguments".into(), args)]);
    let req = Json::Obj(vec![
        ("jsonrpc".into(), Json::str("2.0")),
        ("id".into(), Json::Int(1)),
        ("method".into(), Json::str("tools/call")),
        ("params".into(), params),
    ])
    .dump();
    let (name, pid) = (pipe_name(), std::process::id());
    let agent = std::thread::spawn(move || transport::roundtrip(&name, &req, pid));
    let start = std::time::Instant::now();
    while !agent.is_finished() {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if start.elapsed().as_secs() > 30 {
            stop_live();
            return Err("the MCP pipe did not answer".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let reply = agent.join().map_err(|_| "the agent thread failed")??;
    stop_live();
    let drafts = with(|a| crate::reports::pending_reviews(&a.view.wb)).unwrap_or_default();
    if !reply.contains("\"isError\":false") || drafts.is_empty() {
        return Err(format!("live MCP draft did not reach the window: {reply}"));
    }
    Ok(())
}

// ---- formula entry: F4 and pointing ---------------------------------------------------------

fn ref_char(c: char) -> bool {
    // a Korean letter makes it a name such as `매출A1`, not a reference
    c.is_alphanumeric() || c == '$' || c == '_'
}

/// `$A$1` → (column absolute, letters, row absolute, digits).
fn split_ref(t: &str) -> Option<(bool, String, bool, String)> {
    let mut it = t.chars().peekable();
    let ca = it.next_if_eq(&'$').is_some();
    let mut letters = String::new();
    while let Some(c) = it.next_if(|c| c.is_ascii_alphabetic()) {
        letters.push(c);
    }
    let ra = it.next_if_eq(&'$').is_some();
    let digits: String = it.by_ref().take_while(|c| c.is_ascii_digit()).collect();
    let rest: String = t.chars().skip(ca as usize + letters.len() + ra as usize + digits.len()).collect();
    if letters.is_empty() || letters.len() > 3 || digits.is_empty() || digits.starts_with('0') || !rest.is_empty() {
        return None;
    }
    Some((ca, letters, ra, digits))
}

/// F4 at char position `caret`: `A1` → `$A$1` → `A$1` → `$A1` → `A1`; both ends of a range
/// change together. Returns the new text and caret (in chars).
pub fn cycle_ref(text: &str, caret: usize) -> Option<(String, usize)> {
    let ch: Vec<char> = text.chars().collect();
    if !text.starts_with('=') {
        return None;
    }
    let caret = caret.min(ch.len());
    let (mut a, mut b) = (caret, caret);
    while a > 0 && ref_char(ch[a - 1]) {
        a -= 1;
    }
    while b < ch.len() && ref_char(ch[b]) {
        b += 1;
    }
    let token = |a: usize, b: usize| ch[a..b].iter().collect::<String>();
    let (ca, _, ra, _) = split_ref(&token(a, b))?;
    if ch.get(b) == Some(&'(') {
        return None;
    }
    let next = match (ca, ra) {
        (false, false) => (true, true),
        (true, true) => (false, true),
        (false, true) => (true, false),
        (true, false) => (false, false),
    };
    // the other end of a range
    let mut spans = vec![(a, b)];
    if a >= 2 && ch[a - 1] == ':' {
        let e = a - 1;
        let mut s = e;
        while s > 0 && ref_char(ch[s - 1]) {
            s -= 1;
        }
        if split_ref(&token(s, e)).is_some() {
            spans.insert(0, (s, e));
        }
    } else if b + 1 < ch.len() && ch[b] == ':' {
        let s = b + 1;
        let mut e = s;
        while e < ch.len() && ref_char(ch[e]) {
            e += 1;
        }
        if split_ref(&token(s, e)).is_some() {
            spans.push((s, e));
        }
    }
    let mut out = String::new();
    let mut last = 0;
    let mut new_caret = 0;
    for (s, e) in spans {
        out.extend(&ch[last..s]);
        let (_, l, _, d) = split_ref(&token(s, e))?;
        out.push_str(&format!("{}{l}{}{d}", if next.0 { "$" } else { "" }, if next.1 { "$" } else { "" }));
        last = e;
        if s == a {
            new_caret = out.chars().count();
        }
    }
    out.extend(&ch[last..]);
    Some((out, new_caret))
}

/// A formula that ends where a reference may follow (`=`, `(`, `,`, an operator).
pub fn wants_ref(text: &str) -> bool {
    text.starts_with('=') && text.trim_end().chars().last().is_some_and(|c| "=(,+-*/^&<>:;".contains(c))
}

/// The reference being picked with the arrow keys while a formula is typed.
#[derive(Clone, Debug)]
pub struct Point {
    prefix: String,
    /// what follows the reference in the formula
    suffix: String,
    anchor: CellCoord,
    end: CellCoord,
}

impl Point {
    fn reference(&self) -> String {
        let (a, e) = (self.anchor, self.end);
        if a == e {
            return e.to_a1();
        }
        let (r0, r1, c0, c1) = (a.row.min(e.row), a.row.max(e.row), a.col.min(e.col), a.col.max(e.col));
        format!("{}:{}", CellCoord::new(r0, c0).to_a1(), CellCoord::new(r1, c1).to_a1())
    }

    /// The formula still is what picking this reference made of it.
    fn made(&self, text: &str) -> bool {
        text.strip_prefix(&self.prefix).and_then(|t| t.strip_suffix(&self.suffix)).is_some_and(|r| r == self.reference())
    }

    /// The cell the reference ends at.
    pub fn end(&self) -> CellCoord {
        self.end
    }
}

/// F4 while a formula is typed.
pub fn f4(a: &mut App) -> bool {
    let (text, caret) = super::assist::caret(a);
    let Some((new, caret)) = cycle_ref(&text, caret) else { return false };
    set_editor_text(a, &new, caret);
    true
}

/// Replaces the text being typed and puts the caret after `caret_chars` characters.
pub fn set_editor_text(a: &mut App, text: &str, caret_chars: usize) {
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
    let edit = a.typing_in();
    sys::set_window_text(edit, text);
    let n: usize = text.chars().take(caret_chars).map(char::len_utf16).sum();
    unsafe {
        SendMessageW(edit, super::EM_SETSEL, WPARAM(n), LPARAM(n as isize));
    }
    a.place_editor();
    a.invalidate();
}

/// Where a reference would go: the one being picked, or a new one at the caret.
fn pointing(a: &App) -> Option<(Point, bool)> {
    let (text, caret) = super::assist::caret(a);
    if let Some(p) = a.point.as_ref().filter(|p| p.made(&text)) {
        return Some((p.clone(), true));
    }
    let at = text.char_indices().nth(caret).map_or(text.len(), |c| c.0);
    let (prefix, suffix) = text.split_at(at);
    let cell = a.view.cursor;
    // a name or number right after the caret would run into the reference
    let free = suffix.chars().next().is_none_or(|c| !c.is_alphanumeric() && !"$'_".contains(c));
    (wants_ref(prefix) && free).then(|| (Point { prefix: prefix.into(), suffix: suffix.into(), anchor: cell, end: cell }, false))
}

/// The range between the brackets of `=NAME(A1:A9)` is a reference being picked: the next click
/// or arrow key replaces it.
pub fn pick_argument(a: &mut App, function: &str) {
    let (text, _) = super::assist::caret(a);
    let prefix = format!("={function}(");
    let Some(range) = text.strip_prefix(&prefix).and_then(|t| t.strip_suffix(')')) else { return };
    let (from, to) = range.split_once(':').unwrap_or((range, range));
    if let (Some(anchor), Some(end)) = (CellCoord::from_a1(from), CellCoord::from_a1(to)) {
        a.point = Some(Point { prefix, suffix: ")".into(), anchor, end });
    }
}

/// Arrow keys while a formula waits for a reference: pick a cell (Shift: a range) next to the
/// active cell, as in Excel. False when the key should move out of the cell instead.
pub fn point_key(a: &mut App, dr: i64, dc: i64, shift: bool) -> bool {
    let Some((mut p, _)) = pointing(a) else { return false };
    let step = |v: u64, d: i64, max: u64| (v as i64 + d).clamp(0, max as i64 - 1) as u64;
    p.end = CellCoord::new(step(p.end.row, dr, crate::model::MAX_ROWS), step(p.end.col as u64, dc, crate::model::MAX_COLS as u64) as u32);
    if !shift {
        p.anchor = p.end;
    }
    put_ref(a, p);
    true
}

/// A click on a cell (`extend`: a drag or Shift+click) while a formula waits for a reference
/// puts that cell or range into the formula, as in Excel.
pub fn click_ref(a: &mut App, at: CellCoord, extend: bool) -> bool {
    let Some((mut p, picking)) = pointing(a) else { return false };
    if !(extend && picking) {
        p.anchor = at;
    }
    p.end = at;
    put_ref(a, p);
    true
}

fn put_ref(a: &mut App, p: Point) {
    let r = p.reference();
    let caret = p.prefix.chars().count() + r.chars().count();
    set_editor_text(a, &format!("{}{r}{}", p.prefix, p.suffix), caret);
    a.say(format!("참조: {r} (Shift+방향키나 끌기로 범위)"), false);
    a.point = Some(p);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f4_cycles_references() {
        let step = |t: &str, c: usize| cycle_ref(t, c).map(|(s, _)| s);
        assert_eq!(step("=A1+B2", 3).as_deref(), Some("=$A$1+B2"));
        assert_eq!(step("=$A$1+B2", 5).as_deref(), Some("=A$1+B2"));
        assert_eq!(step("=A$1", 4).as_deref(), Some("=$A1"));
        assert_eq!(step("=$A1", 4).as_deref(), Some("=A1"));
        assert_eq!(step("=SUM(A2:A10)", 7).as_deref(), Some("=SUM($A$2:$A$10)"));
        assert_eq!(step("=SUM(A2:A10)", 11).as_deref(), Some("=SUM($A$2:$A$10)"));
        assert_eq!(step("=SUM(A1)", 3), None, "a function name is not a reference");
        assert_eq!(step("A1", 1), None);
        let (t, c) = cycle_ref("=A1*2", 3).unwrap();
        assert_eq!((t.as_str(), c), ("=$A$1*2", 5));
        assert!(wants_ref("=SUM(") && wants_ref("=A1+") && !wants_ref("=A1") && !wants_ref("text,"));
    }

    #[test]
    fn font_steps() {
        assert_eq!(next_size(10.0, true), 11.0);
        assert_eq!(next_size(10.5, false), 10.0);
        assert_eq!(next_size(72.0, true), 72.0);
        assert_eq!(next_size(8.0, false), 8.0);
    }

    #[test]
    fn column_settings_parse() {
        let (ty, unit, k) = parse_column_settings("형식=Decimal 단위=kg 필수 최소=0 최대=100 정규식=^[A-Z ]+$").unwrap();
        assert_eq!(ty, StrongType::Decimal128);
        assert!(unit.is_some());
        assert!(k.not_null && !k.unique);
        assert_eq!((k.min.as_str(), k.max.as_str(), k.regex.as_str()), ("0", "100", "^[A-Z ]+$"));
        assert!(parse_column_settings("모름=1").is_err());
        assert_eq!(parse_column_settings("").unwrap().0, StrongType::Any);
    }
}
