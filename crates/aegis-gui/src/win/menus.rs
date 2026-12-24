//! Command ids, the menus and the context menus. Every command is in one of the menus of
//! [`menus`]: the ribbon (`ribbon`) shows the frequent ones, its "더보기" button and Alt+letter
//! open the whole menu, and the command search (`pop`) reads the same lists. Labels are Korean.

use super::sys::{pcwstr, wide};
use aegis_core::icons::SETS;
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
pub const ID_INDENT_MORE: usize = 253;
pub const ID_INDENT_LESS: usize = 254;
pub const ID_COND_GREATER: usize = 260;
pub const ID_COND_LESS: usize = 261;
pub const ID_COND_EQUAL: usize = 262;
pub const ID_COND_TEXT: usize = 263;
pub const ID_COND_FORMULA: usize = 264;
pub const ID_COND_BAR: usize = 265;
pub const ID_COND_SCALE2: usize = 266;
pub const ID_COND_SCALE3: usize = 267;
pub const ID_COND_CLEAR: usize = 268;
/// the icon sets of `aegis_core::icons::SETS`
pub const ID_COND_ICONS_BASE: usize = 940;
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
pub const ID_HIDE_SHEET: usize = 871;
pub const ID_SHOW_SHEETS: usize = 872;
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

// the ribbon and the parts of the window around the sheet
pub const ID_PASTE_MENU: usize = 700;
pub const ID_COND_MENU: usize = 701;
pub const ID_SORT_MENU: usize = 702;
pub const ID_AUTOSUM_MENU: usize = 704;
/// AutoSum with the functions of `AUTOSUM`
pub const ID_AUTOSUM_BASE: usize = 705;
pub const AUTOSUM: [(&str, &str); 5] = [("SUM", "합계\tAlt+="), ("AVERAGE", "평균"), ("COUNT", "숫자 개수"), ("MAX", "최대값"), ("MIN", "최소값")];
pub const ID_FREEZE_MENU: usize = 712;
pub const ID_FILL_LAST: usize = 713;
pub const ID_FONT_LAST: usize = 714;
pub const ID_TAB_MENU: usize = 715;
pub const ID_PALETTE: usize = 716;
pub const ID_FUNCTIONS: usize = 717;
pub const ID_RIBBON: usize = 718;
pub const ID_START: usize = 719;
pub const ID_GRAPH: usize = 720;
pub const ID_NAME_LIST: usize = 721;
pub const ID_FILE_MENU: usize = 723;
pub const ID_TABS_MENU: usize = 724;
pub const ID_SELECT_ROW: usize = 725;
pub const ID_SELECT_COL: usize = 726;
pub const ID_TODAY: usize = 727;
pub const ID_NOW: usize = 728;
pub const ID_BAR_OK: usize = 729;
pub const ID_BAR_CANCEL: usize = 730;
pub const ID_CELL_MENU: usize = 731;
pub const ID_FORMAT_MENU: usize = 732;
pub const ID_SHOW_HISTORY: usize = 735;
pub const ID_DB_MENU: usize = 736;
pub const ID_BI_MENU: usize = 737;
/// Alt+letter: the whole menu with this position in `menus`
pub const ID_MENU_BASE: usize = 740;
/// a ribbon tab by its position in `ribbon::TABS`
pub const ID_TAB_BASE: usize = 760;
// 770-772 are in `findbar`, 790 is in `start`
pub const ID_FILL_MORE: usize = 773;
pub const ID_FONT_MORE: usize = 774;
pub const ID_INSERT_MENU: usize = 775;
pub const ID_DELETE_MENU: usize = 776;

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
        ID_DB_MENU => "db",
        ID_BI_MENU => "bi",
        ID_REVIEW | super::extra::ID_MCP_PIPE | super::extra::ID_MCP_CONFIG => "ai",
        _ => "core",
    }
}

/// Whether the feature profile shows a command.
pub fn command_shown(id: usize, pkgs: &PackageSet) -> bool {
    // database forms and SQL writes make drafts too, so reviewing them stays visible with `db`
    pkgs.is_enabled(command_package(id)) || (id == ID_REVIEW && pkgs.is_enabled("db"))
}

/// Drops commands belonging to disabled packages and cleans up redundant separators / empty submenus.
pub fn filter_items(items: Vec<Item>, pkgs: &PackageSet) -> Vec<Item> {
    let shown = |id: usize| command_shown(id, pkgs);
    let mut out: Vec<Item> = Vec::new();
    for it in items {
        match it {
            Item::Cmd(id, label) if shown(id) => out.push(Item::Cmd(id, label)),
            Item::Check(id, label, on) if shown(id) => out.push(Item::Check(id, label, on)),
            Item::Off(id, label) if shown(id) => out.push(Item::Off(id, label)),
            Item::Cmd(..) | Item::Check(..) | Item::Off(..) => {}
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

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Cmd(usize, String),
    /// a command that cannot run now
    Off(usize, String),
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
                Item::Off(_, label) | Item::Grey(label) => {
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

/// `popup` under the button that was clicked, or at the active cell for a command that came from
/// the keyboard.
pub fn popup_here(hwnd: HWND, items: &[Item]) -> Option<usize> {
    let at = super::with(|a| {
        let s = a.scale();
        let cell = |r: (f32, f32, f32, f32)| [r.0, r.1, r.0 + r.2, r.1 + r.3];
        a.anchor.take().or_else(|| a.cell_rect(a.view.cursor).map(cell)).map(|r| POINT { x: (r[0] * s) as i32, y: ((r[3] + 2.0) * s) as i32 })
    })
    .flatten();
    match at {
        Some(mut pt) => {
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
            }
            popup(hwnd, items, pt.x, pt.y)
        }
        None => popup_at_pointer(hwnd, items),
    }
}

/// `popup` at the mouse pointer.
pub fn popup_at_pointer(hwnd: HWND, items: &[Item]) -> Option<usize> {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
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

fn icon_items() -> Vec<Item> {
    SETS.iter().enumerate().map(|(i, s)| cmd(ID_COND_ICONS_BASE + i, s.label)).collect()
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
        Item::Sub("아이콘 집합".into(), icon_items()),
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
                cmd(ID_INDENT_MORE, "들여쓰기"),
                cmd(ID_INDENT_LESS, "내어쓰기"),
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

/// One menu with everything in it: its name and the letter that opens it with Alt.
pub struct Menu {
    pub title: &'static str,
    pub key: u8,
    pub items: Vec<Item>,
}

fn recent_items(paths: &[String]) -> Vec<Item> {
    if paths.is_empty() {
        return vec![Item::Grey("(최근 문서 없음)".into())];
    }
    paths.iter().enumerate().map(|(i, p)| Item::Cmd(ID_RECENT_BASE + i, format!("&{}  {}", (i + 1) % 10, p.replace('&', "&&")))).collect()
}

pub fn autosum_items() -> Vec<Item> {
    AUTOSUM.iter().enumerate().map(|(i, (_, label))| cmd(ID_AUTOSUM_BASE + i, label)).collect()
}

fn settings_items() -> Vec<Item> {
    vec![
        cmd(ID_SETTINGS_PACKAGES, "기능 패키지(&P)..."),
        cmd(super::packages_ui::ID_PKG_MANAGE, "외부 패키지 설치 및 관리(&E)..."),
        Item::Sep,
        cmd(ID_DARK, "어두운 테마(&D)"),
        cmd(super::start::ID_START_ON_OPEN, "시작할 때 시작 화면 보이기"),
        cmd(ID_AUTO_UPDATE, "시작할 때 업데이트 확인"),
    ]
}

/// Every menu. Items belonging to disabled packages in `pkgs` are omitted (calculation is never
/// blocked); `recent` fills File > Recent.
pub fn menus(pkgs: &PackageSet, recent: &[String]) -> Vec<Menu> {
    let mut out = Vec::new();
    let mut add = |title: &'static str, key: char, items: Vec<Item>| out.push(Menu { title, key: key as u8, items: filter_items(items, pkgs) });
    let help: Vec<Item> =
        super::extra::help_items().into_iter().chain([cmd(ID_CHECK_UPDATE, "업데이트 확인(&U)..."), Item::Sep, cmd(ID_ABOUT, "AegisSheet 정보(&A)")]).collect();
    add(
        "파일",
        'F',
        [
            cmd(ID_NEW, "새로 만들기(&N)\tCtrl+N"),
            cmd(ID_OPEN, "열기(&O)...\tCtrl+O"),
            Item::Sub("최근 문서(&R)".into(), recent_items(recent)),
            cmd(ID_START, "시작 화면(&T)"),
            Item::Sep,
            cmd(ID_SAVE, "저장(&S)\tCtrl+S"),
            cmd(ID_SAVE_AS, "다른 이름으로 저장(&A)...\tCtrl+Shift+S"),
            Item::Sep,
        ]
        .into_iter()
        .chain(super::extra::file_items())
        .chain([Item::Sep, Item::Sub("설정(&E)".into(), settings_items()), Item::Sub("도움말(&H)".into(), help.clone()), Item::Sep, cmd(ID_EXIT, "끝내기(&X)")])
        .collect(),
    );
    add(
        "편집",
        'E',
        [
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
            cmd(ID_TODAY, "오늘 날짜 넣기\tCtrl+;"),
            cmd(ID_NOW, "현재 시각 넣기\tCtrl+Shift+;"),
            Item::Sep,
            cmd(ID_FIND, "찾기(&F)\tCtrl+F"),
            cmd(ID_FIND_NEXT, "다음 찾기\tF3"),
            cmd(ID_FIND_PREV, "이전 찾기"),
            cmd(ID_REPLACE, "바꾸기(&H)\tCtrl+H"),
            Item::Sep,
            cmd(ID_SELECT_ALL, "모두 선택(&A)\tCtrl+A"),
            cmd(ID_SELECT_ROW, "행 전체 선택\tShift+Space"),
            cmd(ID_SELECT_COL, "열 전체 선택\tCtrl+Space"),
            cmd(ID_GOTO, "이동(&G)...\tCtrl+G"),
        ])
        .collect(),
    );
    add(
        "보기",
        'V',
        [
            cmd(ID_PALETTE, "명령 검색(&S)...\tCtrl+Shift+P"),
            cmd(ID_RIBBON, "리본 접기\tCtrl+F1"),
            Item::Sep,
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
    );
    add(
        "삽입",
        'I',
        [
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
            cmd(ID_HIDE_SHEET, "시트 숨기기"),
            cmd(ID_SHOW_SHEETS, "숨긴 시트 모두 표시"),
            cmd(ID_SHEET_LEFT, "시트를 왼쪽으로"),
            cmd(ID_SHEET_RIGHT, "시트를 오른쪽으로"),
            super::extra::insert_items().remove(0),
            Item::Sep,
            cmd(ID_STEM, "STEM 모델 통합 문서(&M)"),
        ]
        .into_iter()
        .chain(super::packages_ui::insert_items())
        .collect(),
    );
    let mut fmt = format_items();
    fmt.extend([Item::Sep, cmd(ID_ROW_HEIGHT, "행 높이..."), cmd(ID_COL_WIDTH, "열 너비..."), cmd(ID_AUTOFIT, "열 너비 자동 맞춤")]);
    fmt.extend(super::extra::format_items());
    fmt.extend([
        cmd(ID_HIDE_ROWS, "행 숨기기\tCtrl+9"),
        cmd(ID_UNHIDE_ROWS, "행 숨기기 취소\tCtrl+Shift+9"),
        cmd(ID_HIDE_COLS, "열 숨기기\tCtrl+0"),
        cmd(ID_UNHIDE_COLS, "열 숨기기 취소"),
    ]);
    add("서식", 'O', fmt);
    add(
        "수식",
        'M',
        vec![
            cmd(ID_FUNCTIONS, "함수 찾기...\tShift+F3"),
            Item::Sub("자동 합계".into(), autosum_items()),
            Item::Sep,
            cmd(ID_DEFINE_NAME, "이름 정의..."),
            cmd(ID_NAMES, "이름 관리자"),
            Item::Sep,
            cmd(ID_XRAY, "수식 X-Ray (현재 셀)"),
            cmd(ID_GRAPH, "수식 그래프"),
            cmd(ID_RECALC, "다시 계산(&R)\tF9"),
        ],
    );
    add(
        "데이터",
        'D',
        [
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
    );
    add(
        "검토",
        'R',
        [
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
    );
    add("설정", 'S', settings_items());
    add("도움말", 'H', help);
    out
}

/// Whether a command can run now, and whether it is switched on (None: it is not a switch).
pub(super) fn state(a: &super::App, id: usize) -> (bool, Option<bool>) {
    use aegis_core::present::HAlign;
    let v = &a.view;
    if let Some(on) = super::packages_ui::sheet_command_enabled(a, id) {
        return (on, None);
    }
    if let Some((_, on)) = super::screen::checks(a).into_iter().find(|c| c.0 == id) {
        return (true, Some(on));
    }
    let look = || v.style(v.cursor);
    let switch = |on: bool| (true, Some(on));
    match id {
        ID_UNDO => (v.can_undo(), None),
        ID_REDO => (v.can_redo(), None),
        ID_NAV_BACK => (v.nav.back_label().is_some(), None),
        ID_NAV_FORWARD => (v.nav.forward_label().is_some(), None),
        ID_DELETE_SHEET => (v.wb.sheets().len() > 1, None),
        // a hidden sheet on the screen can be shown again
        ID_HIDE_SHEET => (v.look().page.hidden() || v.shown_sheets().len() > 1, v.look().page.hidden().then_some(true)),
        ID_SHOW_SHEETS => (v.wb.sheets().iter().any(|s| s.look.page.hidden()), None),
        ID_SHEET_LEFT => (v.shown_sheets().first().is_some_and(|i| *i < v.sheet), None),
        ID_SHEET_RIGHT => (v.shown_sheets().last().is_some_and(|i| *i > v.sheet), None),
        ID_FILTER_CLEAR => (v.look().filter.as_ref().is_some_and(|f| !f.criteria.is_empty() || !f.values.is_empty() || !f.second.is_empty()), None),
        ID_FILTER => switch(v.look().filter.is_some()),
        ID_DARK => switch(a.settings.dark),
        ID_AUTO_UPDATE => switch(a.settings.auto_update),
        super::start::ID_START_ON_OPEN => switch(a.settings.start_screen),
        super::extra::ID_MCP_PIPE => switch(super::extra::live_running()),
        super::assist::ID_PAINTER => switch(a.painter.is_some()),
        ID_BOLD => switch(look().bold),
        ID_ITALIC => switch(look().italic),
        ID_UNDERLINE => switch(look().underline),
        ID_WRAP => switch(look().wrap),
        ID_ALIGN_LEFT => switch(look().align == HAlign::Left),
        ID_ALIGN_CENTER => switch(look().align == HAlign::Center),
        ID_ALIGN_RIGHT => switch(look().align == HAlign::Right),
        ID_MERGE => switch(v.merge_at(v.cursor).is_some()),
        ID_FREEZE_MENU => switch(v.frozen() != (0, 0)),
        ID_FIND => switch(a.find.is_some()),
        _ => (true, None),
    }
}

/// The labels that say what a command would do now.
fn label_now(a: &super::App, id: usize) -> Option<String> {
    let named =
        |verb: &str, what: Option<&str>, key: &str| Some(what.map_or_else(|| format!("{verb}\t{key}"), |w| format!("{verb}: {}\t{key}", w.replace('&', "&&"))));
    match id {
        ID_UNDO => named("실행 취소(&U)", a.view.undo_label(), "Ctrl+Z"),
        ID_REDO => named("다시 실행(&R)", a.view.redo_label(), "Ctrl+Y"),
        ID_NAV_BACK => named("뒤로(&B)", a.view.nav.back_label().as_deref(), "Alt+←"),
        ID_NAV_FORWARD => named("앞으로(&N)", a.view.nav.forward_label().as_deref(), "Alt+→"),
        ID_FREEZE if a.view.frozen() != (0, 0) => Some("틀 고정 취소(&F)".into()),
        ID_RIBBON if a.settings.ribbon_folded => Some("리본 펼치기\tCtrl+F1".into()),
        _ => None,
    }
}

/// Marks what is on, disables what cannot run and names what a command would do.
pub(super) fn decorate(a: &super::App, items: Vec<Item>) -> Vec<Item> {
    items
        .into_iter()
        .map(|it| match it {
            Item::Cmd(id, label) => {
                let label = label_now(a, id).unwrap_or(label);
                match state(a, id) {
                    (false, _) => Item::Off(id, label),
                    (true, Some(on)) => Item::Check(id, label, on),
                    (true, None) => Item::Cmd(id, label),
                }
            }
            Item::Sub(label, sub) => Item::Sub(label, decorate(a, sub)),
            other => other,
        })
        .collect()
}

/// The items of the submenu with this title.
fn submenu(items: Vec<Item>, title: &str) -> Vec<Item> {
    items.into_iter().find_map(|it| if let Item::Sub(t, sub) = it { t.contains(title).then_some(sub) } else { None }).unwrap_or_default()
}

/// The menu a button of the ribbon opens; None when `id` is an ordinary command.
pub(super) fn menu_for(a: &super::App, id: usize) -> Option<Vec<Item>> {
    use super::extra::{ID_AUTOFIT_ROWS, ID_FREEZE_COL, ID_FREEZE_ROW};
    use super::ribbon;
    let pkgs = &a.settings.packages;
    let all = || menus(pkgs, &a.recent_files());
    let items = match id {
        ID_PASTE_MENU => {
            let mut v = vec![cmd(ID_PASTE, "붙여넣기\tCtrl+V"), Item::Sep];
            v.extend(submenu(super::extra::edit_items(), "붙여넣기"));
            v
        }
        ID_BORDERS_MENU => borders_items(),
        ID_NUMFMT_MENU => number_items(),
        ID_CHART_MENU => chart_items(ID_CHART_BASE),
        ID_COND_MENU => cond_items(),
        ID_AUTOSUM_MENU => autosum_items(),
        ID_SORT_MENU => vec![
            cmd(ID_SORT_ASC, "오름차순 정렬"),
            cmd(ID_SORT_DESC, "내림차순 정렬"),
            Item::Sep,
            cmd(ID_FILTER, "필터\tCtrl+Shift+L"),
            cmd(ID_FILTER_CLEAR, "모든 필터 해제"),
        ],
        ID_FREEZE_MENU => vec![cmd(ID_FREEZE, "현재 셀에서 틀 고정"), Item::Sep, cmd(ID_FREEZE_ROW, "첫 행 고정"), cmd(ID_FREEZE_COL, "첫 열 고정")],
        ID_FORMAT_MENU => vec![
            cmd(ID_ROW_HEIGHT, "행 높이..."),
            cmd(ID_COL_WIDTH, "열 너비..."),
            cmd(ID_AUTOFIT_ROWS, "행 높이 자동 맞춤"),
            cmd(ID_AUTOFIT, "열 너비 자동 맞춤"),
            Item::Sep,
            cmd(ID_HIDE_ROWS, "행 숨기기\tCtrl+9"),
            cmd(ID_UNHIDE_ROWS, "행 숨기기 취소\tCtrl+Shift+9"),
            cmd(ID_HIDE_COLS, "열 숨기기\tCtrl+0"),
            cmd(ID_UNHIDE_COLS, "열 숨기기 취소"),
        ],
        ID_INSERT_MENU => vec![cmd(ID_INSERT_ROWS, "행 삽입"), cmd(ID_INSERT_COLS, "열 삽입")],
        ID_DELETE_MENU => vec![cmd(ID_DELETE_ROWS, "행 삭제"), cmd(ID_DELETE_COLS, "열 삭제")],
        ID_DB_MENU => submenu(super::packages_ui::data_items(), "(DB)"),
        ID_BI_MENU => submenu(super::packages_ui::data_items(), "BI"),
        ID_FILE_MENU => all().swap_remove(0).items,
        ID_TABS_MENU => {
            let shown = ribbon::strip(a.lay().w, a.tab).tabs;
            let hidden = |t: &(ribbon::Tab, &str)| !shown.iter().any(|s| s.0 == t.0);
            ribbon::TABS.iter().enumerate().filter(|(_, t)| hidden(t)).map(|(i, t)| cmd(ID_TAB_BASE + i, t.1)).collect()
        }
        ID_TAB_MENU => {
            // what did not fit, then everything the tab stands for
            let (placed, _) = ribbon::place(a.tab, a.lay().w, &|id| a.shows_command(id));
            let mut v = Vec::new();
            for b in ribbon::buttons(a.tab).iter().filter(|b| !placed.iter().any(|p| std::ptr::eq(p.button, *b))) {
                let name = if b.label.is_empty() { b.tip } else { b.label };
                match b.how {
                    ribbon::How::Separator => {}
                    ribbon::How::Menu | ribbon::How::Field(_) => match menu_for(a, b.id) {
                        Some(sub) => v.push(Item::Sub(name.into(), sub)),
                        None => v.push(cmd(b.id, name)),
                    },
                    ribbon::How::Split(list) => {
                        v.push(cmd(b.id, name));
                        if let Some(sub) = menu_for(a, list) {
                            v.push(Item::Sub(format!("{name} 옵션"), sub));
                        }
                    }
                    ribbon::How::Run => v.push(cmd(b.id, name)),
                }
            }
            if !v.is_empty() {
                v.push(Item::Sep);
            }
            let titles = ribbon::menus_of(a.tab);
            for m in all().into_iter().filter(|m| titles.contains(&m.title)) {
                if titles.len() > 1 {
                    v.push(Item::Sub(m.title.into(), m.items));
                } else {
                    v.extend(m.items);
                }
            }
            v
        }
        _ if (ID_MENU_BASE..ID_TAB_BASE).contains(&id) => {
            let mut v = all();
            if id - ID_MENU_BASE >= v.len() {
                return None;
            }
            v.swap_remove(id - ID_MENU_BASE).items
        }
        _ => return None,
    };
    Some(decorate(a, filter_items(items, pkgs)))
}

/// The words of a label: without the letter to press, the dots and the shortcut.
pub fn plain_label(label: &str) -> (String, String) {
    let (name, key) = label.split_once('\t').unwrap_or((label, ""));
    let mut text = name.to_string();
    if let Some(i) = text.find("(&") {
        let end = text[i..].find(')').map_or(text.len(), |k| i + k + 1);
        text.replace_range(i..end, "");
    }
    (text.replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&").trim_end_matches("...").trim().to_string(), key.to_string())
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

pub fn tab_menu(can_delete: bool, hidden: bool, others_hidden: bool) -> Vec<Item> {
    vec![
        cmd(ID_NEW_SHEET, "삽입"),
        cmd(ID_RENAME_SHEET, "이름 바꾸기..."),
        if can_delete { cmd(ID_DELETE_SHEET, "삭제") } else { Item::Grey("삭제".into()) },
        Item::Sep,
        if hidden || can_delete { cmd(ID_HIDE_SHEET, if hidden { "숨기기 취소" } else { "숨기기" }) } else { Item::Grey("숨기기".into()) },
        if hidden || others_hidden { cmd(ID_SHOW_SHEETS, "숨긴 시트 모두 표시") } else { Item::Grey("숨긴 시트 모두 표시".into()) },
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

pub const FONT_SIZES: [&str; 16] = ["8", "9", "10", "11", "12", "14", "16", "18", "20", "22", "24", "26", "28", "36", "48", "72"];

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(items: &[Item], out: &mut Vec<usize>) {
        for it in items {
            match it {
                Item::Cmd(id, _) | Item::Check(id, ..) | Item::Off(id, _) => out.push(*id),
                Item::Sub(_, sub) => ids(sub, out),
                _ => {}
            }
        }
    }

    #[test]
    fn labels_without_their_menu_marks() {
        assert_eq!(plain_label("저장(&S)\tCtrl+S"), ("저장".into(), "Ctrl+S".into()));
        assert_eq!(plain_label("다른 이름으로 저장(&A)...\tCtrl+Shift+S"), ("다른 이름으로 저장".into(), "Ctrl+Shift+S".into()));
        assert_eq!(plain_label("&100%").0, "100%");
        assert_eq!(plain_label("R&&D 표").0, "R&D 표");
        assert_eq!(plain_label("모두 지우기 (내용과 서식)").0, "모두 지우기 (내용과 서식)");
    }

    #[test]
    fn menus_follow_the_profile_and_have_their_own_letters() {
        let all = menus(&aegis_core::packages::FeatureProfile::All.package_set(), &["C:\\a&b.aegis".into()]);
        let mut keys: Vec<u8> = all.iter().map(|m| m.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), all.len());
        let mut full = Vec::new();
        all.iter().for_each(|m| ids(&m.items, &mut full));
        assert!(full.contains(&ID_RECENT_BASE) && full.contains(&super::super::packages_ui::ID_STATA_CONSOLE));
        let mut core = Vec::new();
        menus(&PackageSet::from_ids(["core"]), &[]).iter().for_each(|m| ids(&m.items, &mut core));
        assert!(core.contains(&ID_SAVE) && !core.contains(&super::super::packages_ui::ID_STATA_CONSOLE) && !core.contains(&ID_STEM));
        assert!(core.iter().all(|id| command_package(*id) == "core"));
    }
}
