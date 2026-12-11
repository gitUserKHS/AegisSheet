//! Command ids, the menu bar, context menus and the toolbar buttons. Labels are Korean, as in
//! the C++ app this one replaces.

use super::sys::{pcwstr, wide};
use aegis_core::packages::PackageSet;
use aegis_core::present::ChartKind;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::*;

// ---- command ids ---------------------------------------------------------------------------------

pub const ID_NEW: usize = 100;
pub const ID_OPEN: usize = 101;
pub const ID_SAVE: usize = 102;
pub const ID_SAVE_AS: usize = 103;
pub const ID_EXIT: usize = 104;
pub const ID_UNDO: usize = 110;
pub const ID_REDO: usize = 111;
pub const ID_CUT: usize = 112;
pub const ID_COPY: usize = 113;
pub const ID_PASTE: usize = 114;
pub const ID_DELETE: usize = 115;
pub const ID_SELECT_ALL: usize = 116;
pub const ID_GOTO: usize = 117;
pub const ID_CLEAR_ALL: usize = 118;
pub const ID_ZOOM_IN: usize = 120;
pub const ID_ZOOM_OUT: usize = 121;
pub const ID_ZOOM_100: usize = 122;
pub const ID_FREEZE: usize = 123;
pub const ID_DARK: usize = 124;
pub const ID_NEW_SHEET: usize = 130;
pub const ID_STEM: usize = 131;
pub const ID_RECALC: usize = 132;
pub const ID_UNLOCK: usize = 133;
pub const ID_CHECK_UPDATE: usize = 140;
pub const ID_ABOUT: usize = 141;
pub const ID_AUTO_UPDATE: usize = 142;

// format
pub const ID_BOLD: usize = 200;
pub const ID_ITALIC: usize = 201;
pub const ID_UNDERLINE: usize = 202;
pub const ID_ALIGN_LEFT: usize = 203;
pub const ID_ALIGN_CENTER: usize = 204;
pub const ID_ALIGN_RIGHT: usize = 205;
pub const ID_ALIGN_GENERAL: usize = 206;
pub const ID_WRAP: usize = 207;
pub const ID_MERGE: usize = 208;
pub const ID_UNMERGE: usize = 209;
pub const ID_FILL_COLOR: usize = 210;
pub const ID_FONT_COLOR: usize = 211;
pub const ID_NO_FILL: usize = 212;
pub const ID_AUTO_FONT_COLOR: usize = 213;
/// borders: all, outside, thick, bottom, top, left, right, none
pub const ID_BORDER_BASE: usize = 220;
pub const BORDER_KINDS: [(&str, &str); 8] = [
    ("all", "모든 테두리"),
    ("outside", "바깥쪽 테두리"),
    ("thick", "굵은 바깥쪽 테두리"),
    ("bottom", "아래쪽 테두리"),
    ("top", "위쪽 테두리"),
    ("left", "왼쪽 테두리"),
    ("right", "오른쪽 테두리"),
    ("none", "테두리 없음"),
];
pub const ID_NUMFMT_BASE: usize = 230;
pub const NUMBER_FORMATS: [(&str, &str); 9] = [
    ("일반", ""),
    ("숫자 (1,234.56)", "#,##0.00"),
    ("정수 (1,234)", "#,##0"),
    ("백분율 (12%)", "0%"),
    ("백분율 (12.34%)", "0.00%"),
    ("통화 (₩1,234)", "₩#,##0"),
    ("날짜 (2026-12-10)", "yyyy-mm-dd"),
    ("지수 (1.23E+04)", "0.00E+00"),
    ("텍스트", "@"),
];
pub const ID_NUMFMT_CUSTOM: usize = 240;
pub const ID_DEC_MORE: usize = 241;
pub const ID_DEC_LESS: usize = 242;
pub const ID_FONT_NAME: usize = 243;
pub const ID_FONT_SIZE: usize = 244;
pub const ID_ROW_HEIGHT: usize = 245;
pub const ID_COL_WIDTH: usize = 246;
pub const ID_HIDE_ROWS: usize = 247;
pub const ID_UNHIDE_ROWS: usize = 248;
pub const ID_HIDE_COLS: usize = 249;
pub const ID_UNHIDE_COLS: usize = 250;
pub const ID_AUTOFIT: usize = 251;
pub const ID_CLEAR_FORMATS: usize = 252;
pub const ID_COND_GREATER: usize = 260;
pub const ID_COND_LESS: usize = 261;
pub const ID_COND_EQUAL: usize = 262;
pub const ID_COND_TEXT: usize = 263;
pub const ID_COND_FORMULA: usize = 264;
pub const ID_COND_BAR: usize = 265;
pub const ID_COND_SCALE2: usize = 266;
pub const ID_COND_SCALE3: usize = 267;
pub const ID_COND_CLEAR: usize = 268;
/// toolbar buttons that open a menu
pub const ID_BORDERS_MENU: usize = 290;
pub const ID_NUMFMT_MENU: usize = 291;
pub const ID_CHART_MENU: usize = 292;

// insert, sheets
pub const ID_INSERT_ROWS: usize = 300;
pub const ID_INSERT_COLS: usize = 301;
pub const ID_DELETE_ROWS: usize = 302;
pub const ID_DELETE_COLS: usize = 303;
pub const ID_CHART_BASE: usize = 310;
pub const ID_PIVOT: usize = 320;
pub const ID_NOTE: usize = 321;
pub const ID_LINK: usize = 322;
pub const ID_DELETE_SHEET: usize = 323;
pub const ID_RENAME_SHEET: usize = 324;
pub const ID_SHEET_LEFT: usize = 325;
pub const ID_SHEET_RIGHT: usize = 326;
pub const ID_OPEN_LINK: usize = 327;

// data
pub const ID_SORT_ASC: usize = 400;
pub const ID_SORT_DESC: usize = 401;
pub const ID_FILTER: usize = 402;
pub const ID_FILTER_CLEAR: usize = 403;
pub const ID_VALIDATION: usize = 404;
pub const ID_FILL_DOWN: usize = 405;
pub const ID_FILL_RIGHT: usize = 406;
pub const ID_FIND: usize = 407;
pub const ID_FIND_NEXT: usize = 408;
pub const ID_FIND_PREV: usize = 409;
pub const ID_REPLACE: usize = 410;
pub const ID_SQL: usize = 411;
pub const ID_TIDY: usize = 412;
pub const ID_BRIEF: usize = 413;
pub const ID_XRAY: usize = 414;
pub const ID_DEFINE_NAME: usize = 420;
pub const ID_NAMES: usize = 421;
pub const ID_SCENARIOS: usize = 430;
pub const ID_SCENARIO_NEW: usize = 431;
pub const ID_SCENARIO_SWITCH: usize = 432;
pub const ID_SCENARIO_MERGE: usize = 433;
pub const ID_MERGE_FILES: usize = 434;
pub const ID_REVIEW: usize = 435;

pub const ID_RECENT_BASE: usize = 500;

// chart context menu
pub const ID_CHART_DELETE: usize = 600;
pub const ID_CHART_TITLE: usize = 601;
pub const ID_CHART_LEGEND: usize = 602;
pub const ID_CHART_GRID: usize = 603;
pub const ID_CHART_LABELS: usize = 604;
pub const ID_CHART_SWITCH: usize = 605;
pub const ID_CHART_EDIT: usize = 606;
pub const ID_CHART_KIND_BASE: usize = 610;

// back / forward through the places visited
pub const ID_NAV_BACK: usize = 863;
pub const ID_NAV_FORWARD: usize = 864;
pub const ID_SETTINGS_PACKAGES: usize = 865;

/// Ids of menus built on the fly (filter values, list choices, scenario names)
pub const ID_DYNAMIC_BASE: usize = 2000;

pub fn chart_kind_label(k: ChartKind) -> &'static str {
    match k {
        ChartKind::Column => "세로 막대형",
        ChartKind::Bar => "가로 막대형",
        ChartKind::Line => "꺾은선형",
        ChartKind::Pie => "원형",
        ChartKind::Area => "영역형",
        ChartKind::StackedColumn => "누적 세로 막대형",
        ChartKind::Doughnut => "도넛형",
        ChartKind::Scatter => "분산형",
        ChartKind::ScatterLine => "분산형 (선)",
    }
}

// ---- menus ---------------------------------------------------------------------------------------

/// Package ID that owns a menu command (`"core"`, `"stem"`, `"ai"`, `"econ"`, `"db"`, `"bi"`,
/// `"stata"`, `"matlab"`).
/// Used to hide/show menu items according to the active feature profile without blocking calculation.
pub fn command_package(id: usize) -> &'static str {
    if let Some(pkg) = super::packages_ui::command_package(id) {
        return pkg;
    }
    match id {
        ID_STEM => "stem",
        ID_REVIEW | super::extra::ID_MCP_PIPE | super::extra::ID_MCP_CONFIG => "ai",
        _ => "core",
    }
}

/// Drops commands belonging to disabled packages and cleans up redundant separators / empty submenus.
pub fn filter_items(items: Vec<Item>, pkgs: &PackageSet) -> Vec<Item> {
    // database forms and SQL writes make drafts too, so reviewing them stays visible with `db`
    let shown = |id: usize| pkgs.is_enabled(command_package(id)) || (id == ID_REVIEW && pkgs.is_enabled("db"));
    let mut out: Vec<Item> = Vec::new();
    for it in items {
        match it {
            Item::Cmd(id, label) if shown(id) => out.push(Item::Cmd(id, label)),
            Item::Check(id, label, on) if shown(id) => out.push(Item::Check(id, label, on)),
            Item::Cmd(..) | Item::Check(..) => {}
            Item::Grey(label) => out.push(Item::Grey(label)),
            Item::Sub(label, sub) => {
                let kept = filter_items(sub, pkgs);
                if !kept.is_empty() {
                    out.push(Item::Sub(label, kept));
                }
            }
            Item::Sep => {
                if !out.is_empty() && !matches!(out.last(), Some(Item::Sep)) {
                    out.push(Item::Sep);
                }
            }
        }
    }
    while matches!(out.last(), Some(Item::Sep)) {
        out.pop();
    }
    out
}

pub enum Item {
    Cmd(usize, String),
    Check(usize, String, bool),
    Grey(String),
    Sep,
    Sub(String, Vec<Item>),
}

pub fn cmd(id: usize, label: &str) -> Item {
    Item::Cmd(id, label.to_string())
}

fn fill(menu: HMENU, items: &[Item]) -> windows::core::Result<()> {
    unsafe {
        for it in items {
            match it {
                Item::Cmd(id, label) => {
                    let w = wide(label);
                    AppendMenuW(menu, MF_STRING, *id, pcwstr(&w))?;
                }
                Item::Check(id, label, on) => {
                    let w = wide(label);
                    AppendMenuW(menu, MF_STRING | if *on { MF_CHECKED } else { MF_UNCHECKED }, *id, pcwstr(&w))?;
                }
                Item::Grey(label) => {
                    let w = wide(label);
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, pcwstr(&w))?;
                }
                Item::Sep => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?,
                Item::Sub(label, sub) => {
                    let m = CreatePopupMenu()?;
                    fill(m, sub)?;
                    let w = wide(label);
                    AppendMenuW(menu, MF_POPUP, m.0 as usize, pcwstr(&w))?;
                }
            }
        }
    }
    Ok(())
}

/// Shows a context menu at a screen point and returns the chosen command.
pub fn popup(hwnd: HWND, items: &[Item], x: i32, y: i32) -> Option<usize> {
    unsafe {
        let m = CreatePopupMenu().ok()?;
        fill(m, items).ok()?;
        let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, x, y, 0, hwnd, None);
        let _ = DestroyMenu(m);
        let id = r.0 as usize;
        (id != 0).then_some(id)
    }
}

/// `popup` at the mouse pointer.
pub fn popup_here(hwnd: HWND, items: &[Item]) -> Option<usize> {
    let mut pt = POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
    }
    popup(hwnd, items, pt.x, pt.y)
}

pub fn borders_items() -> Vec<Item> {
    let mut v: Vec<Item> = BORDER_KINDS.iter().enumerate().map(|(i, (_, label))| cmd(ID_BORDER_BASE + i, label)).collect();
    v.push(Item::Sep);
    v.push(cmd(super::assist::ID_BORDER_COLOR, "테두리 색..."));
    v
}

pub fn number_items() -> Vec<Item> {
    let mut v: Vec<Item> = NUMBER_FORMATS.iter().enumerate().map(|(i, (label, _))| cmd(ID_NUMFMT_BASE + i, label)).collect();
    v.push(Item::Sep);
    v.push(cmd(ID_DEC_MORE, "자릿수 늘림"));
    v.push(cmd(ID_DEC_LESS, "자릿수 줄임"));
    v.push(cmd(ID_NUMFMT_CUSTOM, "사용자 지정 서식..."));
    v
}

pub fn chart_items(base: usize) -> Vec<Item> {
    ChartKind::ALL.iter().enumerate().map(|(i, k)| cmd(base + i, chart_kind_label(*k))).collect()
}

fn cond_items() -> Vec<Item> {
    vec![
        cmd(ID_COND_GREATER, "보다 큼..."),
        cmd(ID_COND_LESS, "보다 작음..."),
        cmd(ID_COND_EQUAL, "같음..."),
        cmd(ID_COND_TEXT, "다음 텍스트를 포함..."),
        cmd(ID_COND_FORMULA, "수식으로 결정..."),
        Item::Sep,
        cmd(ID_COND_BAR, "데이터 막대"),
        cmd(ID_COND_SCALE2, "색조 (2색)"),
        cmd(ID_COND_SCALE3, "색조 (3색)"),
        Item::Sep,
        cmd(ID_COND_CLEAR, "선택 영역의 규칙 지우기"),
    ]
}

/// Format items shared by the menu bar and the cell context menu.
fn format_items() -> Vec<Item> {
    vec![
        cmd(ID_BOLD, "굵게\tCtrl+B"),
        cmd(ID_ITALIC, "기울임꼴\tCtrl+I"),
        cmd(ID_UNDERLINE, "밑줄\tCtrl+U"),
        cmd(ID_FONT_NAME, "글꼴..."),
        cmd(ID_FONT_SIZE, "글꼴 크기..."),
        cmd(ID_FONT_COLOR, "글꼴 색..."),
        cmd(ID_AUTO_FONT_COLOR, "글꼴 색 자동"),
        Item::Sep,
        cmd(ID_FILL_COLOR, "채우기 색..."),
        cmd(ID_NO_FILL, "채우기 없음"),
        Item::Sub("테두리".into(), borders_items()),
        Item::Sub("표시 형식".into(), number_items()),
        Item::Sub(
            "맞춤".into(),
            vec![
                cmd(ID_ALIGN_GENERAL, "일반 (값에 따라)"),
                cmd(ID_ALIGN_LEFT, "왼쪽"),
                cmd(ID_ALIGN_CENTER, "가운데"),
                cmd(ID_ALIGN_RIGHT, "오른쪽"),
                Item::Sep,
                cmd(ID_WRAP, "텍스트 줄 바꿈"),
            ],
        ),
        cmd(ID_MERGE, "셀 병합"),
        cmd(ID_UNMERGE, "셀 분할"),
        Item::Sep,
        Item::Sub("조건부 서식".into(), cond_items()),
        cmd(ID_CLEAR_FORMATS, "서식 지우기"),
    ]
}

/// The menu bar; returns it and the (empty) recent-files submenu, which is filled when it opens.
/// Items belonging to disabled packages in `pkgs` are omitted (calculation is never blocked).
pub fn build_menu(pkgs: &PackageSet) -> windows::core::Result<(HMENU, HMENU)> {
    unsafe {
        let bar = CreateMenu()?;
        let recent = CreatePopupMenu()?;
        let sub = |title: &str, items: Vec<Item>| -> windows::core::Result<HMENU> {
            let m = CreatePopupMenu()?;
            let items = filter_items(items, pkgs);
            fill(m, &items)?;
            let w = wide(title);
            AppendMenuW(bar, MF_POPUP, m.0 as usize, pcwstr(&w))?;
            Ok(m)
        };
        let file = sub(
            "파일(&F)",
            vec![
                cmd(ID_NEW, "새로 만들기(&N)\tCtrl+N"),
                cmd(ID_OPEN, "열기(&O)...\tCtrl+O"),
                cmd(ID_SAVE, "저장(&S)\tCtrl+S"),
                cmd(ID_SAVE_AS, "다른 이름으로 저장(&A)...\tCtrl+Shift+S"),
                Item::Sep,
            ],
        )?;
        let w = wide("최근 문서(&R)");
        AppendMenuW(file, MF_POPUP, recent.0 as usize, pcwstr(&w))?;
        let mut tail = vec![Item::Sep];
        tail.extend(super::extra::file_items());
        tail.extend([Item::Sep, cmd(ID_EXIT, "끝내기(&X)")]);
        let tail = filter_items(tail, pkgs);
        fill(file, &tail)?;
        sub(
            "편집(&E)",
            vec![
                cmd(ID_UNDO, "실행 취소(&U)\tCtrl+Z"),
                cmd(ID_REDO, "다시 실행(&R)\tCtrl+Y"),
                Item::Sep,
                cmd(ID_CUT, "잘라내기(&T)\tCtrl+X"),
                cmd(ID_COPY, "복사(&C)\tCtrl+C"),
                cmd(ID_PASTE, "붙여넣기(&P)\tCtrl+V"),
                cmd(ID_DELETE, "내용 지우기(&D)\tDel"),
                cmd(ID_CLEAR_ALL, "모두 지우기 (내용과 서식)"),
                Item::Sep,
                cmd(ID_FILL_DOWN, "아래로 채우기\tCtrl+D"),
                cmd(ID_FILL_RIGHT, "오른쪽으로 채우기\tCtrl+R"),
            ]
            .into_iter()
            .chain(super::extra::edit_items())
            .chain([
                Item::Sep,
                cmd(ID_FIND, "찾기(&F)...\tCtrl+F"),
                cmd(ID_FIND_NEXT, "다음 찾기\tF3"),
                cmd(ID_FIND_PREV, "이전 찾기\tShift+F3"),
                cmd(ID_REPLACE, "바꾸기(&H)...\tCtrl+H"),
                Item::Sep,
                cmd(ID_SELECT_ALL, "모두 선택(&A)\tCtrl+A"),
                cmd(ID_GOTO, "이동(&G)...\tCtrl+G"),
            ])
            .collect(),
        )?;
        sub(
            "보기(&V)",
            vec![
                cmd(ID_NAV_BACK, "뒤로(&B)\tAlt+←"),
                cmd(ID_NAV_FORWARD, "앞으로(&N)\tAlt+→"),
                Item::Sep,
                cmd(ID_ZOOM_IN, "확대(&I)\tCtrl+휠"),
                cmd(ID_ZOOM_OUT, "축소(&O)"),
                cmd(ID_ZOOM_100, "&100%"),
                Item::Sep,
                cmd(ID_FREEZE, "현재 셀에서 틀 고정(&F)"),
            ]
            .into_iter()
            .chain(super::extra::view_items())
            .chain([cmd(ID_DARK, "어두운 테마(&D)")])
            .collect(),
        )?;
        sub(
            "삽입(&I)",
            vec![
                cmd(ID_INSERT_ROWS, "행 삽입"),
                cmd(ID_INSERT_COLS, "열 삽입"),
                cmd(ID_DELETE_ROWS, "행 삭제"),
                cmd(ID_DELETE_COLS, "열 삭제"),
                Item::Sep,
                Item::Sub("차트".into(), chart_items(ID_CHART_BASE)),
                cmd(ID_PIVOT, "피벗 테이블..."),
                Item::Sep,
                cmd(ID_NOTE, "메모...\tShift+F2"),
                cmd(ID_LINK, "링크...\tCtrl+K"),
                Item::Sep,
                cmd(ID_NEW_SHEET, "새 시트(&S)\tShift+F11"),
                cmd(ID_RENAME_SHEET, "시트 이름 바꾸기..."),
                cmd(ID_DELETE_SHEET, "시트 삭제"),
                cmd(ID_SHEET_LEFT, "시트를 왼쪽으로"),
                cmd(ID_SHEET_RIGHT, "시트를 오른쪽으로"),
                super::extra::insert_items().remove(0),
                Item::Sep,
                cmd(ID_STEM, "STEM 모델 통합 문서(&M)"),
            ]
            .into_iter()
            .chain(super::packages_ui::insert_items())
            .collect(),
        )?;
        let mut fmt = format_items();
        fmt.extend([Item::Sep, cmd(ID_ROW_HEIGHT, "행 높이..."), cmd(ID_COL_WIDTH, "열 너비..."), cmd(ID_AUTOFIT, "열 너비 자동 맞춤")]);
        fmt.extend(super::extra::format_items());
        fmt.extend([
            cmd(ID_HIDE_ROWS, "행 숨기기"),
            cmd(ID_UNHIDE_ROWS, "행 숨기기 취소"),
            cmd(ID_HIDE_COLS, "열 숨기기"),
            cmd(ID_UNHIDE_COLS, "열 숨기기 취소"),
        ]);
        sub("서식(&O)", fmt)?;
        sub(
            "수식(&M)",
            vec![
                cmd(ID_DEFINE_NAME, "이름 정의..."),
                cmd(ID_NAMES, "이름 관리자"),
                Item::Sep,
                cmd(ID_XRAY, "수식 X-Ray (현재 셀)"),
                cmd(ID_RECALC, "다시 계산(&R)\tF9"),
            ],
        )?;
        sub(
            "데이터(&D)",
            vec![
                cmd(ID_SORT_ASC, "오름차순 정렬"),
                cmd(ID_SORT_DESC, "내림차순 정렬"),
                cmd(ID_FILTER, "필터\tCtrl+Shift+L"),
                cmd(ID_FILTER_CLEAR, "모든 필터 해제"),
                cmd(ID_VALIDATION, "데이터 유효성 검사..."),
                Item::Sep,
                cmd(ID_SQL, "SQL 쿼리..."),
                cmd(ID_TIDY, "보고서를 정돈된 표로 (Tidy)"),
                cmd(ID_BRIEF, "데이터 프로필 (Brief)"),
            ]
            .into_iter()
            .chain(super::extra::data_items())
            .chain(super::packages_ui::data_items())
            .chain([Item::Sep, cmd(ID_UNLOCK, "암호화된 열 잠금 해제(&U)...")])
            .collect(),
        )?;
        sub(
            "검토(&R)",
            vec![
                cmd(ID_REVIEW, "AI 초안 검토..."),
                Item::Sep,
                cmd(ID_SCENARIOS, "시나리오 목록"),
                cmd(ID_SCENARIO_NEW, "새 시나리오..."),
                cmd(ID_SCENARIO_SWITCH, "시나리오 전환..."),
                cmd(ID_SCENARIO_MERGE, "시나리오 병합..."),
                Item::Sep,
                cmd(ID_MERGE_FILES, "통합 문서 3방향 병합..."),
            ]
            .into_iter()
            .chain(super::extra::review_items())
            .collect(),
        )?;
        sub(
            "설정(&S)",
            vec![
                cmd(ID_SETTINGS_PACKAGES, "기능 패키지(&P)..."),
                cmd(super::packages_ui::ID_PKG_MANAGE, "외부 패키지 설치 및 관리(&E)..."),
                Item::Sep,
                cmd(ID_DARK, "어두운 테마(&D)"),
                cmd(ID_AUTO_UPDATE, "시작할 때 업데이트 확인"),
            ],
        )?;
        sub(
            "도움말(&H)",
            super::extra::help_items()
                .into_iter()
                .chain([cmd(ID_CHECK_UPDATE, "업데이트 확인(&U)..."), Item::Sep, cmd(ID_ABOUT, "AegisSheet 정보(&A)")])
                .collect(),
        )?;
        Ok((bar, recent))
    }
}

/// Fills File > Recent with the given paths.
pub fn fill_recent(menu: HMENU, paths: &[String]) {
    unsafe {
        while GetMenuItemCount(menu) > 0 {
            let _ = DeleteMenu(menu, 0, MF_BYPOSITION);
        }
    }
    let items: Vec<Item> = if paths.is_empty() {
        vec![Item::Grey("(최근 문서 없음)".into())]
    } else {
        paths.iter().enumerate().map(|(i, p)| Item::Cmd(ID_RECENT_BASE + i, format!("&{}  {}", (i + 1) % 10, p.replace('&', "&&")))).collect()
    };
    let _ = fill(menu, &items);
}

pub fn cell_menu(has_note: bool, has_link: bool, list: bool) -> Vec<Item> {
    let mut v = vec![
        cmd(ID_CUT, "잘라내기\tCtrl+X"),
        cmd(ID_COPY, "복사\tCtrl+C"),
        cmd(ID_PASTE, "붙여넣기\tCtrl+V"),
        Item::Sep,
        cmd(ID_INSERT_ROWS, "행 삽입"),
        cmd(ID_INSERT_COLS, "열 삽입"),
        cmd(ID_DELETE_ROWS, "행 삭제"),
        cmd(ID_DELETE_COLS, "열 삭제"),
        cmd(ID_DELETE, "내용 지우기"),
        Item::Sep,
        cmd(ID_SORT_ASC, "오름차순 정렬"),
        cmd(ID_SORT_DESC, "내림차순 정렬"),
        cmd(ID_FILTER, "필터"),
        Item::Sep,
        cmd(ID_NOTE, if has_note { "메모 편집..." } else { "메모 삽입..." }),
        cmd(ID_LINK, if has_link { "링크 편집..." } else { "링크..." }),
    ];
    if has_link {
        v.push(cmd(ID_OPEN_LINK, "링크 열기"));
    }
    if list {
        v.push(cmd(ID_DYNAMIC_BASE - 1, "목록에서 고르기...\tAlt+↓"));
    }
    v.push(Item::Sep);
    v.push(Item::Sub("서식".into(), format_items()));
    v.push(cmd(ID_XRAY, "수식 X-Ray"));
    v
}

/// Header context menu (`rows`: row headers, else column headers).
pub fn header_menu(rows: bool) -> Vec<Item> {
    if rows {
        vec![
            cmd(ID_INSERT_ROWS, "행 삽입"),
            cmd(ID_DELETE_ROWS, "행 삭제"),
            Item::Sep,
            cmd(ID_ROW_HEIGHT, "행 높이..."),
            cmd(ID_HIDE_ROWS, "숨기기"),
            cmd(ID_UNHIDE_ROWS, "숨기기 취소"),
            Item::Sep,
            cmd(ID_CLEAR_FORMATS, "서식 지우기"),
        ]
    } else {
        vec![
            cmd(ID_INSERT_COLS, "열 삽입"),
            cmd(ID_DELETE_COLS, "열 삭제"),
            Item::Sep,
            cmd(ID_COL_WIDTH, "열 너비..."),
            cmd(ID_AUTOFIT, "열 너비 자동 맞춤"),
            cmd(ID_HIDE_COLS, "숨기기"),
            cmd(ID_UNHIDE_COLS, "숨기기 취소"),
            Item::Sep,
            cmd(ID_SORT_ASC, "오름차순 정렬"),
            cmd(ID_SORT_DESC, "내림차순 정렬"),
            cmd(ID_CLEAR_FORMATS, "서식 지우기"),
        ]
    }
}

pub fn tab_menu(can_delete: bool) -> Vec<Item> {
    vec![
        cmd(ID_NEW_SHEET, "삽입"),
        cmd(ID_RENAME_SHEET, "이름 바꾸기..."),
        if can_delete { cmd(ID_DELETE_SHEET, "삭제") } else { Item::Grey("삭제".into()) },
        Item::Sep,
        cmd(ID_SHEET_LEFT, "왼쪽으로 이동"),
        cmd(ID_SHEET_RIGHT, "오른쪽으로 이동"),
    ]
}

pub fn chart_menu(legend: bool, grid: bool, labels: bool) -> Vec<Item> {
    vec![
        cmd(ID_CHART_EDIT, "차트 편집 (데이터 범위·계열·크기)...\t두 번 클릭"),
        Item::Sep,
        Item::Sub("차트 종류".into(), chart_items(ID_CHART_KIND_BASE)),
        cmd(ID_CHART_TITLE, "제목..."),
        Item::Check(ID_CHART_LEGEND, "범례".into(), legend),
        Item::Check(ID_CHART_GRID, "눈금선".into(), grid),
        Item::Check(ID_CHART_LABELS, "데이터 레이블".into(), labels),
        cmd(ID_CHART_SWITCH, "행/열 전환"),
        Item::Sep,
        cmd(ID_CHART_DELETE, "차트 삭제\tDel"),
    ]
}

// ---- toolbar -------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    Text(&'static str),
    Bold,
    Italic,
    Underline,
    AlignLeft,
    AlignCenter,
    AlignRight,
    Borders,
    FillColor,
    FontColor,
    Chart,
    Painter,
    Sep,
}

/// (command, glyph, tooltip shown in the status bar)
pub const TOOLS: [(usize, Glyph, &str); 29] = [
    (ID_NAV_BACK, Glyph::Text("←"), "뒤로: 앞서 보던 시트·위치로 (Alt+←, 마우스 뒤로 단추)"),
    (ID_NAV_FORWARD, Glyph::Text("→"), "앞으로 (Alt+→, 마우스 앞으로 단추)"),
    (0, Glyph::Sep, ""),
    (ID_BOLD, Glyph::Bold, "굵게 (Ctrl+B)"),
    (ID_ITALIC, Glyph::Italic, "기울임꼴 (Ctrl+I)"),
    (ID_UNDERLINE, Glyph::Underline, "밑줄 (Ctrl+U)"),
    (ID_FONT_COLOR, Glyph::FontColor, "글꼴 색"),
    (ID_FILL_COLOR, Glyph::FillColor, "채우기 색"),
    (ID_BORDERS_MENU, Glyph::Borders, "테두리"),
    (super::assist::ID_PAINTER, Glyph::Painter, "서식 복사: 이 셀의 서식을 다음에 고르는 셀에 붙입니다 (Esc 취소)"),
    (0, Glyph::Sep, ""),
    (ID_ALIGN_LEFT, Glyph::AlignLeft, "왼쪽 맞춤"),
    (ID_ALIGN_CENTER, Glyph::AlignCenter, "가운데 맞춤"),
    (ID_ALIGN_RIGHT, Glyph::AlignRight, "오른쪽 맞춤"),
    (ID_WRAP, Glyph::Text("ab↵"), "텍스트 줄 바꿈"),
    (ID_MERGE, Glyph::Text("⇔"), "셀 병합 (다시 누르면 분할)"),
    (0, Glyph::Sep, ""),
    (ID_NUMFMT_MENU, Glyph::Text("#▾"), "표시 형식"),
    (ID_NUMFMT_BASE + 4, Glyph::Text("%"), "백분율"),
    (ID_NUMFMT_BASE + 1, Glyph::Text(","), "쉼표 스타일"),
    (ID_DEC_MORE, Glyph::Text(".0+"), "자릿수 늘림"),
    (ID_DEC_LESS, Glyph::Text(".0−"), "자릿수 줄임"),
    (0, Glyph::Sep, ""),
    (ID_SORT_ASC, Glyph::Text("A↓"), "오름차순 정렬"),
    (ID_SORT_DESC, Glyph::Text("Z↓"), "내림차순 정렬"),
    (ID_FILTER, Glyph::Text("▽"), "필터 (Ctrl+Shift+L)"),
    (0, Glyph::Sep, ""),
    (ID_CHART_MENU, Glyph::Chart, "차트 삽입"),
    (ID_SQL, Glyph::Text("SQL"), "SQL 쿼리"),
];

pub const FONT_SIZES: [&str; 16] = ["8", "9", "10", "11", "12", "14", "16", "18", "20", "22", "24", "26", "28", "36", "48", "72"];
