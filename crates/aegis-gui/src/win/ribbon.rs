//! The top of the window: the strip with quick access, tabs and the command search, and the
//! ribbon of the chosen tab.
//!
//! The ribbon is one row of buttons described by the tables below. When the window is narrow,
//! `place` first drops the labels and then moves the last buttons into the "⋯" menu, which also
//! holds the whole classic menu of the tab, so no command is ever out of reach.

use super::extra;
use super::gfx::{Dash, Font, Gfx, TextSpec};
use super::inspect::{Hit, ID_INSPECTOR, ID_KPI_BAR, ID_PROFILE_MODE, ID_XRAY_ARROWS};
use super::menus::*;
use super::packages_ui as pkg;
use super::{App, Lay};

pub const STRIP_H: f32 = 38.0;
pub const RIBBON_H: f32 = 46.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Home,
    Insert,
    Formula,
    Data,
    Review,
    View,
    Tools,
}

pub const TABS: [(Tab, &str); 7] =
    [(Tab::Home, "홈"), (Tab::Insert, "삽입"), (Tab::Formula, "수식"), (Tab::Data, "데이터"), (Tab::Review, "검토"), (Tab::View, "보기"), (Tab::Tools, "도구")];

/// Pictures that the icon font does not have.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Art {
    Borders,
    Fill,
    FontColor,
    Wrap,
    Merge,
    SortUp,
    SortDown,
    Columns,
    Pivot,
    Conditional,
    Freeze,
    RowAdd,
    ColAdd,
    RowDelete,
    ColDelete,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Face {
    None,
    Icon(u32),
    Art(Art),
    Text(&'static str),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum How {
    Run,
    /// opens the menu or list of its command under the button
    Menu,
    /// runs its command; the arrow beside it runs another one that opens a menu
    Split(usize),
    /// a box of this width that shows a value and opens a list
    Field(f32),
    Separator,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Button {
    pub id: usize,
    pub face: Face,
    pub label: &'static str,
    pub tip: &'static str,
    pub how: How,
}

const fn run(id: usize, face: Face, label: &'static str, tip: &'static str) -> Button {
    Button { id, face, label, tip, how: How::Run }
}

const fn menu(id: usize, face: Face, label: &'static str, tip: &'static str) -> Button {
    Button { id, face, label, tip, how: How::Menu }
}

const fn split(id: usize, face: Face, label: &'static str, tip: &'static str, list: usize) -> Button {
    Button { id, face, label, tip, how: How::Split(list) }
}

const fn field(id: usize, width: f32, tip: &'static str) -> Button {
    Button { id, face: Face::None, label: "", tip, how: How::Field(width) }
}

const SEP: Button = Button { id: 0, face: Face::None, label: "", tip: "", how: How::Separator };

use Face::{Icon, Text};

const HOME: [Button; 32] = [
    split(ID_PASTE, Icon(0xE77F), "붙여넣기", "붙여넣기 (Ctrl+V)", ID_PASTE_MENU),
    run(ID_CUT, Icon(0xE8C6), "", "잘라내기 (Ctrl+X)"),
    run(ID_COPY, Icon(0xE8C8), "", "복사 (Ctrl+C)"),
    run(super::assist::ID_PAINTER, Icon(0xE771), "", "서식 복사: 이 셀의 모양을 다른 셀에 붙입니다"),
    SEP,
    field(ID_FONT_NAME, 122.0, "글꼴"),
    field(ID_FONT_SIZE, 50.0, "글꼴 크기 (Ctrl+Shift+> / <)"),
    run(ID_BOLD, Icon(0xE8DD), "", "굵게 (Ctrl+B)"),
    run(ID_ITALIC, Icon(0xE8DB), "", "기울임 (Ctrl+I)"),
    run(ID_UNDERLINE, Icon(0xE8DC), "", "밑줄 (Ctrl+U)"),
    split(ID_FONT_LAST, Face::Art(Art::FontColor), "", "글꼴 색", ID_FONT_COLOR),
    split(ID_FILL_LAST, Face::Art(Art::Fill), "", "채우기 색", ID_FILL_COLOR),
    menu(ID_BORDERS_MENU, Face::Art(Art::Borders), "", "테두리"),
    SEP,
    run(ID_ALIGN_LEFT, Icon(0xE8E4), "", "왼쪽 맞춤"),
    run(ID_ALIGN_CENTER, Icon(0xE8E3), "", "가운데 맞춤"),
    run(ID_ALIGN_RIGHT, Icon(0xE8E2), "", "오른쪽 맞춤"),
    run(ID_WRAP, Face::Art(Art::Wrap), "", "자동 줄 바꿈"),
    run(ID_MERGE, Face::Art(Art::Merge), "", "병합하고 가운데 맞춤 (다시 누르면 해제)"),
    SEP,
    field(ID_NUMFMT_MENU, 96.0, "표시 형식"),
    run(ID_NUMFMT_BASE + 3, Text("%"), "", "백분율"),
    run(ID_NUMFMT_BASE + 2, Text(","), "", "천 단위 구분 기호"),
    run(ID_DEC_MORE, Text(".00"), "", "소수 자릿수 늘림"),
    run(ID_DEC_LESS, Text(".0"), "", "소수 자릿수 줄임"),
    SEP,
    menu(ID_COND_MENU, Face::Art(Art::Conditional), "조건부 서식", "값에 따라 셀의 모양을 바꿉니다"),
    split(ID_AUTOSUM_BASE, Text("Σ"), "합계", "자동 합계 (Alt+=)", ID_AUTOSUM_MENU),
    menu(ID_SORT_MENU, Icon(0xE71C), "정렬·필터", "정렬하고 필요한 행만 봅니다"),
    run(ID_FIND, Icon(0xE721), "찾기", "찾기와 바꾸기 (Ctrl+F, Ctrl+H)"),
    menu(ID_FORMAT_MENU, Icon(0xE80A), "셀 크기", "행 높이와 열 너비, 숨기기"),
    run(ID_CLEAR_FORMATS, Icon(0xED60), "서식 지우기", "선택한 셀의 서식을 지웁니다"),
];

const INSERT: [Button; 15] = [
    menu(ID_CHART_MENU, Face::Art(Art::Columns), "차트", "선택한 데이터로 차트를 만듭니다"),
    run(ID_PIVOT, Face::Art(Art::Pivot), "피벗 테이블", "값을 묶어 요약하는 표를 만듭니다"),
    SEP,
    run(ID_NOTE, Icon(0xE90A), "메모", "메모 (Shift+F2)"),
    run(ID_LINK, Icon(0xE71B), "링크", "링크 (Ctrl+K)"),
    SEP,
    run(ID_INSERT_ROWS, Face::Art(Art::RowAdd), "행 삽입", "선택한 행 위에 행을 넣습니다 (Ctrl+Shift++)"),
    run(ID_INSERT_COLS, Face::Art(Art::ColAdd), "열 삽입", "선택한 열 왼쪽에 열을 넣습니다"),
    run(ID_DELETE_ROWS, Face::Art(Art::RowDelete), "행 삭제", "선택한 행을 지웁니다 (Ctrl+-)"),
    run(ID_DELETE_COLS, Face::Art(Art::ColDelete), "열 삭제", "선택한 열을 지웁니다"),
    SEP,
    run(ID_NEW_SHEET, Icon(0xE7C3), "새 시트", "새 시트 (Shift+F11)"),
    run(extra::ID_DUP_SHEET, Icon(0xE8C8), "시트 복제", "지금 시트를 하나 더 만듭니다"),
    SEP,
    run(extra::ID_IMPORT, Icon(0xE896), "시트 가져오기", "xlsx, csv, jsonl 파일의 시트를 이 문서에 넣습니다"),
];

const FORMULA: [Button; 11] = [
    run(ID_FUNCTIONS, Text("fx"), "함수 찾기", "이름이나 설명으로 함수를 찾아 넣습니다 (Shift+F3)"),
    split(ID_AUTOSUM_BASE, Text("Σ"), "합계", "자동 합계 (Alt+=)", ID_AUTOSUM_MENU),
    SEP,
    run(ID_NAME_LIST, Icon(0xE8EC), "이름", "정의한 이름을 찾아 이동합니다"),
    run(ID_DEFINE_NAME, Icon(0xE710), "이름 정의", "셀이나 값에 이름을 붙입니다"),
    SEP,
    run(ID_GRAPH, Icon(0xF003), "수식 그래프", "이 셀이 쓰는 셀과 이 셀을 쓰는 셀을 봅니다"),
    run(ID_XRAY_ARROWS, Icon(0xE72A), "화살표", "수식 X-Ray 화살표와 느린 셀 표시"),
    run(ID_XRAY, Icon(0xE9D9), "X-Ray 보고서", "이 셀의 계산 과정을 글로 봅니다"),
    SEP,
    run(ID_RECALC, Icon(0xE72C), "다시 계산", "다시 계산 (F9)"),
];

const DATA: [Button; 15] = [
    run(ID_SORT_ASC, Face::Art(Art::SortUp), "오름차순", "작은 값부터 정렬"),
    run(ID_SORT_DESC, Face::Art(Art::SortDown), "내림차순", "큰 값부터 정렬"),
    run(ID_FILTER, Icon(0xE71C), "필터", "필터 (Ctrl+Shift+L)"),
    run(ID_FILTER_CLEAR, Icon(0xE711), "필터 해제", "숨긴 행을 모두 다시 보입니다"),
    SEP,
    run(ID_VALIDATION, Icon(0xE9D5), "유효성 검사", "셀에 넣을 수 있는 값을 정합니다"),
    run(extra::ID_COL_SETTINGS, Icon(0xE713), "열 형식", "열의 형식, 단위, 데이터 계약"),
    SEP,
    run(ID_SQL, Icon(0xE756), "SQL", "시트를 SQL로 조회합니다"),
    run(ID_TIDY, Icon(0xE8A9), "정돈된 표", "보고서 모양의 표를 분석하기 좋은 표로 바꿉니다"),
    run(ID_BRIEF, Icon(0xE9F9), "데이터 프로필", "열마다 분포와 빈 값을 요약합니다"),
    SEP,
    run(extra::ID_ENCRYPT_COL, Icon(0xE72E), "열 암호화", "지금 열을 AES-256으로 암호화합니다"),
    run(ID_UNLOCK, Icon(0xE785), "잠금 해제", "암호화된 열을 엽니다"),
    run(extra::ID_PII, Icon(0xEA18), "개인정보 검사", "개인정보로 보이는 열을 찾습니다"),
];

const REVIEW: [Button; 11] = [
    run(ID_REVIEW, Icon(0xE99A), "AI 초안 검토", "AI가 제안한 변경을 보고 승인하거나 거절합니다"),
    run(extra::ID_MCP_PIPE, Icon(0xE71B), "AI 연결", "AI 에이전트가 이 문서에 연결하게 합니다 (MCP)"),
    SEP,
    run(ID_SCENARIO_NEW, Icon(0xEF90), "새 시나리오", "지금 값에서 갈라지는 시나리오를 만듭니다"),
    run(ID_SCENARIO_SWITCH, Icon(0xE8AB), "전환", "다른 시나리오로 바꿉니다"),
    run(ID_SCENARIO_MERGE, Icon(0xE8B0), "병합", "다른 시나리오의 변경을 가져옵니다"),
    SEP,
    run(ID_SHOW_HISTORY, Icon(0xE81C), "변경 기록", "이 셀이 어떻게 바뀌어 왔는지 봅니다"),
    run(extra::ID_AUDIT_EXPORT, Icon(0xE898), "감사 로그", "감사 로그를 파일로 내보냅니다"),
    SEP,
    run(ID_MERGE_FILES, Icon(0xE8E5), "문서 병합", "같은 원본에서 나온 두 문서를 합칩니다"),
];

const VIEW: [Button; 15] = [
    menu(ID_FREEZE_MENU, Face::Art(Art::Freeze), "틀 고정", "스크롤해도 제목 행과 열이 보이게 합니다"),
    SEP,
    run(ID_ZOOM_OUT, Icon(0xE71F), "", "축소 (Ctrl+휠)"),
    run(ID_ZOOM_100, Text("100%"), "", "원래 크기"),
    run(ID_ZOOM_IN, Icon(0xE8A3), "", "확대 (Ctrl+휠)"),
    SEP,
    run(ID_INSPECTOR, Icon(0xE90D), "검사기", "검사기 패널 (Ctrl+Shift+I)"),
    run(ID_KPI_BAR, Icon(0xE9D2), "KPI 바", "선택한 셀의 요약을 표 위에 보입니다"),
    run(ID_PROFILE_MODE, Icon(0xE9D9), "통계 프로파일", "열 머리글에 분포와 이상치를 보입니다"),
    SEP,
    run(ID_NAV_BACK, Icon(0xE72B), "", "뒤로 (Alt+←)"),
    run(ID_NAV_FORWARD, Icon(0xE72A), "", "앞으로 (Alt+→)"),
    SEP,
    run(ID_DARK, Icon(0xE708), "어두운 테마", "밝은 화면과 어두운 화면을 바꿉니다"),
    run(ID_START, Icon(0xE80F), "시작 화면", "최근 문서와 예제"),
];

const TOOLS: [Button; 14] = [
    run(pkg::ID_DB_QUERY, Icon(0xE756), "SQL 창", "데이터베이스 표를 SQL로 다룹니다"),
    run(pkg::ID_DB_IMPORT, Icon(0xE896), "Access 가져오기", "Access(accdb, mdb)와 SQLite 파일을 가져옵니다"),
    menu(ID_DB_MENU, Icon(0xE81E), "데이터베이스", "표 지정, 입력 폼, 보고서"),
    SEP,
    menu(ID_BI_MENU, Icon(0xF0E2), "BI 대시보드", "KPI 카드와 슬라이서"),
    SEP,
    run(pkg::ID_STATA_CONSOLE, Icon(0xE9D2), "Stata", "Stata 명령 창"),
    run(pkg::ID_MATLAB_CONSOLE, Icon(0xE943), "MATLAB", "MATLAB 명령 창"),
    run(pkg::ID_ECON_GUIDE, Icon(0xE82D), "계량경제", "ECON 함수 안내"),
    run(ID_STEM, Icon(0xE8EF), "STEM 모델", "미분 방정식 예제 통합 문서"),
    SEP,
    run(extra::ID_MACRO_PLAY, Icon(0xE768), "매크로 실행", "기록한 입력을 다시 넣습니다"),
    SEP,
    run(ID_SETTINGS_PACKAGES, Icon(0xE713), "기능 패키지", "쓰지 않는 기능을 메뉴에서 숨깁니다"),
];

pub fn buttons(tab: Tab) -> &'static [Button] {
    match tab {
        Tab::Home => &HOME,
        Tab::Insert => &INSERT,
        Tab::Formula => &FORMULA,
        Tab::Data => &DATA,
        Tab::Review => &REVIEW,
        Tab::View => &VIEW,
        Tab::Tools => &TOOLS,
    }
}

/// The classic menus a tab's "⋯" button shows.
pub fn menus_of(tab: Tab) -> &'static [&'static str] {
    match tab {
        Tab::Home => &["편집", "서식"],
        Tab::Insert => &["삽입"],
        Tab::Formula => &["수식"],
        Tab::Data | Tab::Tools => &["데이터"],
        Tab::Review => &["검토"],
        Tab::View => &["보기"],
    }
}

/// Width of a label in the interface font, close enough to lay out buttons without a window.
fn label_width(s: &str) -> f32 {
    s.chars()
        .map(|c| match c {
            ' ' => 3.6,
            '가'..='힣' => 11.6,
            'A'..='Z' => 8.0,
            _ => 6.8,
        })
        .sum()
}

const ICON_W: f32 = 30.0;
const ARROW_W: f32 = 13.0;
const SEP_W: f32 = 11.0;
const EDGE: f32 = 8.0;

/// A button at its place.
#[derive(Clone, Copy, Debug)]
pub struct Placed {
    pub button: &'static Button,
    pub x0: f32,
    pub x1: f32,
    pub label: bool,
}

fn button_width(b: &Button, label: bool) -> f32 {
    let text = if label && !b.label.is_empty() { label_width(b.label) + 7.0 } else { 0.0 };
    match b.how {
        How::Separator => SEP_W,
        How::Field(w) => w + 4.0,
        How::Run => ICON_W + text + if matches!(b.face, Text(t) if t.len() > 3) { 8.0 } else { 0.0 },
        How::Menu | How::Split(_) => ICON_W + text + ARROW_W,
    }
}

/// The buttons of a tab that fit in `width`, and the "⋯" button after them.
pub fn place(tab: Tab, width: f32, shown: &dyn Fn(usize) -> bool) -> (Vec<Placed>, [f32; 2]) {
    let mut list: Vec<(&'static Button, bool)> = Vec::new();
    for b in buttons(tab) {
        let separator = b.how == How::Separator;
        if separator && list.last().is_none_or(|l| l.0.how == How::Separator) || !separator && !shown(b.id) {
            continue;
        }
        list.push((b, !b.label.is_empty()));
    }
    let room = width - 2.0 * EDGE - ICON_W;
    let total = |list: &[(&'static Button, bool)]| list.iter().map(|(b, l)| button_width(b, *l)).sum::<f32>();
    while total(&list) > room {
        match list.iter().rposition(|l| l.1) {
            Some(i) => list[i].1 = false,
            None => {
                if list.pop().is_none() {
                    break;
                }
            }
        }
    }
    while list.last().is_some_and(|l| l.0.how == How::Separator) {
        list.pop();
    }
    let mut x = EDGE;
    let placed: Vec<Placed> = list
        .into_iter()
        .map(|(button, label)| {
            let x0 = x;
            x += button_width(button, label);
            Placed { button, x0, x1: x, label }
        })
        .collect();
    (placed, [width - EDGE - ICON_W, width - EDGE])
}

/// Where the parts of the strip are.
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    /// save, undo, redo
    pub quick: [(usize, f32); 3],
    pub file: [f32; 2],
    pub tabs: Vec<(Tab, f32, f32)>,
    /// the button for the tabs that do not fit
    pub more: Option<[f32; 2]>,
    pub search: [f32; 2],
    /// the search box has room for its text
    pub wide: bool,
    pub inspector: f32,
    pub fold: f32,
}

const SEARCH_KEYS: &str = "Ctrl+Shift+P";
/// The search box has its icon before the text and a margin after the shortcut.
const SEARCH_TEXT: f32 = 28.0;
const SEARCH_END: f32 = 9.0;

/// What the search box says, given its width: a shorter text where the shortcut would cover the
/// long one.
fn search_label(width: f32, measure: impl Fn(&str) -> f32) -> &'static str {
    let long = "명령, 함수, 시트 검색";
    let room = width - SEARCH_TEXT - SEARCH_END - measure(SEARCH_KEYS) - 10.0;
    if measure(long) <= room {
        long
    } else {
        "명령 검색"
    }
}

pub fn strip(width: f32, active: Tab) -> Strip {
    let quick = [(ID_SAVE, 6.0), (ID_UNDO, 36.0), (ID_REDO, 66.0)];
    let file = [106.0, 154.0];
    let fold = width - 36.0;
    let inspector = fold - 32.0;
    let wide = width >= 860.0;
    let search_w = if wide { (width * 0.24).clamp(210.0, 320.0) } else { ICON_W };
    let search = [inspector - 8.0 - search_w, inspector - 8.0];
    let tab_w = |label: &str| label_width(label) + 24.0;
    let end = search[0] - 8.0;
    let mut tabs = Vec::new();
    let mut more = None;
    let mut x = file[1] + 2.0;
    let all: f32 = TABS.iter().map(|t| tab_w(t.1)).sum();
    if x + all <= end {
        for (tab, label) in TABS {
            tabs.push((tab, x, x + tab_w(label)));
            x += tab_w(label);
        }
    } else {
        // the active tab always shows; the others in order while they fit
        let (_, active_label) = TABS[TABS.iter().position(|t| t.0 == active).unwrap_or(0)];
        let mut room = end - x - ICON_W - tab_w(active_label);
        for (tab, label) in TABS {
            if tab == active || room >= tab_w(label) {
                if tab != active {
                    room -= tab_w(label);
                }
                tabs.push((tab, x, x + tab_w(label)));
                x += tab_w(label);
            }
        }
        more = Some([x, x + ICON_W]);
    }
    Strip { quick, file, tabs, more, search, wide, inspector, fold }
}

fn center(b: [f32; 4]) -> (f32, f32) {
    ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0)
}

impl Art {
    /// Draws the picture in the middle of a box; `ink` is the text colour, `mark` the colour that
    /// stands out (or the colour a colour button applies).
    fn draw(self, g: &Gfx, bounds: [f32; 4], ink: u32, mark: u32) {
        let (cx, cy) = center(bounds);
        let (cx, cy) = (cx.round(), cy.round());
        let line = |x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32, w: f32| g.line(cx + x0, cy + y0, cx + x1, cy + y1, rgb, w);
        let frame = |x0: f32, y0: f32, x1: f32, y1: f32| g.frame(cx + x0, cy + y0, cx + x1, cy + y1, ink, 1.0);
        let arrow = |x: f32, y0: f32, y1: f32, rgb: u32| {
            let d = if y1 > y0 { -3.0 } else { 3.0 };
            line(x, y0, x, y1, rgb, 1.3);
            line(x - 3.0, y1 + d, x, y1, rgb, 1.3);
            line(x + 3.0, y1 + d, x, y1, rgb, 1.3);
        };
        let letter = |s: &str, x: f32, y: f32, size: f32, rgb: u32| {
            let spec = TextSpec { family: "Segoe UI", size, bold: true, italic: false, underline: false, align: 1, wrap: false };
            g.styled_text(s, &spec, cx + x - 8.0, cy + y - 8.0, cx + x + 8.0, cy + y + 8.0, rgb);
        };
        match self {
            Art::Borders => {
                frame(-6.5, -6.5, 6.5, 6.5);
                g.line_dashed(cx, cy - 6.0, cx, cy + 6.0, ink, 1.0, Dash::Dotted);
                g.line_dashed(cx - 6.0, cy, cx + 6.0, cy, ink, 1.0, Dash::Dotted);
                line(-7.0, 6.5, 7.0, 6.5, ink, 2.0);
            }
            Art::Fill => {
                // a tilted bucket with the colour it pours
                g.polygon(&[(cx - 6.0, cy - 2.0), (cx - 0.5, cy - 7.5), (cx + 5.0, cy - 2.0), (cx - 0.5, cy + 3.5)], ink, 1.4);
                line(-6.0, -2.0, 5.0, -2.0, ink, 1.2);
                line(-0.5, -7.5, -3.0, -10.0, ink, 1.2);
                line(6.6, 0.0, 6.6, 3.0, mark, 2.0);
                g.fill(cx - 8.0, cy + 6.0, cx + 8.0, cy + 9.0, mark, 1.0);
            }
            Art::FontColor => {
                letter("A", 0.0, -2.5, 14.0, ink);
                g.fill(cx - 8.0, cy + 6.0, cx + 8.0, cy + 9.0, mark, 1.0);
            }
            Art::Wrap => {
                line(-7.0, -5.5, 7.0, -5.5, ink, 1.3);
                line(-7.0, 0.0, 4.5, 0.0, ink, 1.3);
                line(4.5, 0.0, 6.5, 1.5, ink, 1.3);
                line(6.5, 1.5, 6.5, 4.0, ink, 1.3);
                line(6.5, 4.0, 4.5, 5.5, ink, 1.3);
                line(4.5, 5.5, 0.0, 5.5, ink, 1.3);
                line(0.0, 5.5, 2.5, 3.0, ink, 1.3);
                line(0.0, 5.5, 2.5, 8.0, ink, 1.3);
                line(-7.0, 5.5, -3.0, 5.5, ink, 1.3);
            }
            Art::Merge => {
                frame(-7.5, -6.5, 7.5, 6.5);
                line(-7.0, -3.0, 7.0, -3.0, ink, 1.0);
                line(-7.0, 3.5, 7.0, 3.5, ink, 1.0);
                line(-5.0, 0.3, 5.0, 0.3, mark, 1.3);
                line(-5.0, 0.3, -3.0, -1.6, mark, 1.3);
                line(-5.0, 0.3, -3.0, 2.2, mark, 1.3);
                line(5.0, 0.3, 3.0, -1.6, mark, 1.3);
                line(5.0, 0.3, 3.0, 2.2, mark, 1.3);
            }
            Art::SortUp | Art::SortDown => {
                let (top, bottom) = if self == Art::SortUp { ("A", "Z") } else { ("Z", "A") };
                letter(top, -4.0, -5.0, 9.5, ink);
                letter(bottom, -4.0, 4.5, 9.5, ink);
                arrow(4.0, -7.0, 7.0, mark);
            }
            Art::Columns => {
                line(-7.5, 7.0, 7.5, 7.0, ink, 1.2);
                g.fill(cx - 6.0, cy, cx - 3.0, cy + 6.0, ink, 1.0);
                g.fill(cx - 1.5, cy - 6.0, cx + 1.5, cy + 6.0, mark, 1.0);
                g.fill(cx + 3.0, cy - 3.0, cx + 6.0, cy + 6.0, ink, 1.0);
            }
            Art::Pivot => {
                frame(-7.5, -6.5, 7.5, 6.5);
                g.fill(cx - 7.0, cy - 6.0, cx + 7.0, cy - 3.0, mark, 0.9);
                g.fill(cx - 7.0, cy - 3.0, cx - 3.5, cy + 6.0, mark, 0.35);
                line(-3.0, -3.0, -3.0, 6.0, ink, 1.0);
                line(-7.0, 1.5, 7.0, 1.5, ink, 1.0);
            }
            Art::Conditional => {
                frame(-7.5, -6.5, 7.5, 6.5);
                g.fill(cx - 6.5, cy - 5.5, cx + 5.0, cy - 2.5, mark, 0.9);
                g.fill(cx - 6.5, cy - 1.5, cx - 1.0, cy + 1.5, mark, 0.55);
                g.fill(cx - 6.5, cy + 2.5, cx + 2.0, cy + 5.5, mark, 0.75);
            }
            Art::Freeze => {
                g.fill(cx - 7.5, cy - 6.5, cx + 7.5, cy - 2.0, mark, 0.45);
                g.fill(cx - 7.5, cy - 2.0, cx - 3.0, cy + 6.5, mark, 0.45);
                frame(-7.5, -6.5, 7.5, 6.5);
                line(-7.0, -2.0, 7.0, -2.0, ink, 1.4);
                line(-3.0, -6.0, -3.0, 6.0, ink, 1.4);
            }
            Art::RowAdd | Art::RowDelete | Art::ColAdd | Art::ColDelete => {
                let row = matches!(self, Art::RowAdd | Art::RowDelete);
                frame(-7.5, -6.5, 7.5, 6.5);
                if row {
                    g.fill(cx - 7.0, cy - 2.2, cx + 7.0, cy + 2.2, mark, 0.4);
                    line(-7.0, -2.2, 7.0, -2.2, ink, 1.0);
                    line(-7.0, 2.2, 7.0, 2.2, ink, 1.0);
                } else {
                    g.fill(cx - 2.5, cy - 6.0, cx + 2.5, cy + 6.0, mark, 0.4);
                    line(-2.5, -6.0, -2.5, 6.0, ink, 1.0);
                    line(2.5, -6.0, 2.5, 6.0, ink, 1.0);
                }
                if matches!(self, Art::RowAdd | Art::ColAdd) {
                    line(-2.5, 0.0, 2.5, 0.0, ink, 1.4);
                    line(0.0, -2.5, 0.0, 2.5, ink, 1.4);
                } else {
                    line(-2.0, -2.0, 2.0, 2.0, ink, 1.4);
                    line(-2.0, 2.0, 2.0, -2.0, ink, 1.4);
                }
            }
        }
    }
}

impl App {
    pub(super) fn shows_command(&self, id: usize) -> bool {
        command_shown(id, &self.settings.packages)
    }

    /// What a box of the ribbon shows for the active cell.
    fn field_text(&self, id: usize) -> String {
        let st = self.view.style(self.view.cursor);
        match id {
            ID_FONT_NAME if st.font_name.is_empty() => "Segoe UI".into(),
            ID_FONT_NAME => st.font_name,
            ID_FONT_SIZE => format!("{}", if st.font_tenths > 0 { st.font_tenths as f32 / 10.0 } else { 10.0 }),
            _ => match NUMBER_FORMATS.iter().find(|f| f.1 == st.num_format) {
                Some((name, _)) => name.split(" (").next().unwrap_or(name).into(),
                None => st.num_format,
            },
        }
    }

    /// The background of a button: on, under the pointer or neither.
    pub(super) fn button_back(&self, bounds: [f32; 4], hit: Hit, on: bool) {
        let hot = self.hover == Some(hit);
        if on || hot {
            self.gfx.rounded(bounds, 5.0, if on { self.pal.soft } else { self.pal.hover });
        }
        if on && hot {
            self.gfx.rounded_frame(bounds, 5.0, self.pal.accent, 1.0);
        }
    }

    /// A small button with only an icon, used around the window. Returns nothing; the click runs `id`.
    pub(super) fn icon_button(&self, code: u32, bounds: [f32; 4], id: usize, size: f32) {
        let (enabled, on) = state(self, id);
        let hit = Hit::Cmd(id);
        if enabled {
            self.button_back(bounds, hit, on == Some(true));
        }
        let p = self.pal;
        self.gfx.icon(
            code,
            bounds,
            size,
            if !enabled {
                p.faint
            } else if on == Some(true) {
                p.accent
            } else {
                p.text
            },
        );
        self.ui.hit(bounds[0], bounds[1], bounds[2], bounds[3], hit);
    }

    pub(super) fn paint_strip(&self, l: &Lay) {
        let (g, p) = (&self.gfx, self.pal);
        let s = strip(l.w, self.tab);
        g.fill(0.0, 0.0, l.w, STRIP_H, p.chrome, 1.0);
        let (y0, y1) = (5.0, STRIP_H - 5.0);
        for ((id, x), icon) in s.quick.into_iter().zip([0xE74E, 0xE7A7, 0xE7A6]) {
            self.icon_button(icon, [x, y0, x + 28.0, y1], id, 15.0);
        }
        g.line(100.0, 11.0, 100.0, STRIP_H - 11.0, p.strong, 1.0);
        let tab = |text: &str, x0: f32, x1: f32, hit: Hit, on: bool| {
            let open = on && !self.settings.ribbon_folded;
            if open {
                g.rounded([x0, 5.0, x1, STRIP_H + 8.0], 6.0, p.panel);
            } else if self.hover == Some(hit) {
                g.rounded([x0, y0, x1, y1], 5.0, p.hover);
            }
            g.text(text, if on { Font::UiBold } else { Font::UiCenter }, x0, 4.0, x1, STRIP_H - 1.0, if on { p.accent } else { p.text });
            if on {
                g.rounded([x0 + 14.0, STRIP_H - 5.0, x1 - 14.0, STRIP_H - 3.0], 1.0, p.accent);
            }
            self.ui.hit(x0, 0.0, x1, STRIP_H, hit);
        };
        tab("파일", s.file[0], s.file[1], Hit::Cmd(ID_FILE_MENU), false);
        for &(t, x0, x1) in &s.tabs {
            let label = TABS.iter().find(|x| x.0 == t).map_or("", |x| x.1);
            tab(label, x0, x1, Hit::Ribbon(t), t == self.tab);
        }
        if let Some([x0, x1]) = s.more {
            self.icon_button(0xE712, [x0, y0, x1, y1], ID_TABS_MENU, 14.0);
        }
        // the command search
        let [x0, x1] = s.search;
        let hit = Hit::Cmd(ID_PALETTE);
        if s.wide {
            let bounds = [x0, 6.0, x1, STRIP_H - 6.0];
            let hot = self.hover == Some(hit);
            g.rounded(bounds, 6.0, p.bg);
            g.rounded_frame(bounds, 6.0, if hot { p.accent } else { p.strong }, 1.0);
            g.icon(0xE721, [x0 + 4.0, 6.0, x0 + 26.0, STRIP_H - 6.0], 12.0, p.muted);
            let label = search_label(x1 - x0, |t| g.measure(t, Font::Ui));
            let keys = x1 - SEARCH_END - g.measure(SEARCH_KEYS, Font::Ui).ceil();
            g.text(label, Font::Ui, x0 + SEARCH_TEXT, 6.0, keys - 4.0, STRIP_H - 6.0, p.muted);
            g.text(SEARCH_KEYS, Font::Ui, keys, 6.0, x1, STRIP_H - 6.0, p.muted);
        } else {
            self.button_back([x0, y0, x1, y1], hit, false);
            g.icon(0xE721, [x0, y0, x1, y1], 14.0, p.text);
        }
        self.ui.hit(x0, 4.0, x1, STRIP_H - 4.0, hit);
        self.icon_button(0xE90D, [s.inspector, y0, s.inspector + 28.0, y1], ID_INSPECTOR, 15.0);
        self.icon_button(if self.settings.ribbon_folded { 0xE70D } else { 0xE70E }, [s.fold, y0, s.fold + 28.0, y1], ID_RIBBON, 11.0);
    }

    pub(super) fn paint_ribbon(&self, l: &Lay) {
        if self.settings.ribbon_folded {
            return;
        }
        let (g, p) = (&self.gfx, self.pal);
        let (y0, y1) = (STRIP_H, STRIP_H + RIBBON_H);
        g.fill(0.0, y0, l.w, y1, p.panel, 1.0);
        let (b0, b1) = (y0 + 8.0, y1 - 8.0);
        let (placed, more) = place(self.tab, l.w, &|id| self.shows_command(id));
        for b in &placed {
            let (button, x0, x1) = (b.button, b.x0, b.x1);
            let (enabled, on) = state(self, button.id);
            let on = on == Some(true);
            let ink = if enabled { p.text } else { p.faint };
            match button.how {
                How::Separator => {
                    let x = ((x0 + x1) / 2.0).round() + 0.5;
                    g.line(x, b0 + 4.0, x, b1 - 4.0, p.strong, 1.0);
                    continue;
                }
                How::Field(w) => {
                    let bounds = [x0, b0 + 1.0, x0 + w, b1 - 1.0];
                    let hot = self.hover == Some(Hit::Cmd(button.id));
                    g.rounded(bounds, 5.0, p.bg);
                    g.rounded_frame(bounds, 5.0, if hot { p.accent } else { p.strong }, 1.0);
                    g.text(&self.field_text(button.id), Font::Ui, x0 + 8.0, b0, x0 + w - 18.0, b1, p.text);
                    g.icon(0xE70D, [x0 + w - 19.0, b0, x0 + w - 3.0, b1], 8.0, p.muted);
                    self.ui.hit(x0, b0, x0 + w, b1, Hit::Cmd(button.id));
                    continue;
                }
                _ => {}
            }
            let split = match button.how {
                How::Split(list) => Some(list),
                _ => None,
            };
            let arrow = if button.how == How::Run { x1 } else { x1 - ARROW_W - 1.0 };
            let main = [x0, b0, if split.is_some() { arrow } else { x1 }, b1];
            if enabled {
                self.button_back(main, Hit::Cmd(button.id), on);
            }
            let wide = matches!(button.face, Text(t) if t.len() > 3);
            let face = [x0, b0, x0 + ICON_W + if wide { 8.0 } else { 0.0 }, b1];
            match button.face {
                Icon(code) => g.icon(code, face, 15.0, if on { p.accent } else { ink }),
                Text(t) => {
                    let italic = t == "fx";
                    let size = match t {
                        "Σ" => 17.0,
                        "fx" | "%" => 14.0,
                        "," => 18.0,
                        _ => 11.5,
                    };
                    let spec = TextSpec { family: "Segoe UI", size, bold: true, italic, underline: false, align: 1, wrap: false };
                    let up = if t == "," { 5.0 } else { 0.0 };
                    g.styled_text(t, &spec, face[0], face[1] - up, face[2], face[3] - up, ink);
                }
                Face::Art(art) => {
                    let mark = match art {
                        Art::FontColor => self.last_font,
                        Art::Fill => self.last_fill,
                        _ if enabled => p.accent,
                        _ => p.faint,
                    };
                    art.draw(g, face, ink, mark);
                }
                Face::None => {}
            }
            if b.label && !button.label.is_empty() {
                g.text(button.label, Font::Ui, x0 + ICON_W - 1.0, b0, x1 + 4.0, b1, ink);
            }
            self.ui.hit(main[0], b0, main[2], b1, Hit::Cmd(button.id));
            match button.how {
                How::Split(list) => {
                    let part = [arrow, b0, x1 - 1.0, b1];
                    self.button_back(part, Hit::Cmd(list), false);
                    g.icon(0xE70D, part, 7.0, p.muted);
                    self.ui.hit(arrow, b0, x1, b1, Hit::Cmd(list));
                }
                How::Menu => g.icon(0xE70D, [arrow - 2.0, b0, x1 - 2.0, b1], 7.0, p.muted),
                _ => {}
            }
        }
        self.icon_button(0xE712, [more[0], b0, more[1], b1], ID_TAB_MENU, 14.0);
        g.line(0.0, y1 - 0.5, l.w, y1 - 0.5, p.grid, 1.0);
    }
}

/// The explanation shown when the pointer rests on a command.
pub fn tip(id: usize) -> Option<&'static str> {
    let all = TABS.iter().flat_map(|t| buttons(t.0));
    let fixed = match id {
        ID_SAVE => "저장 (Ctrl+S)",
        ID_UNDO => "실행 취소 (Ctrl+Z)",
        ID_REDO => "다시 실행 (Ctrl+Y)",
        ID_FILE_MENU => "새로 만들기, 열기, 저장, 설정, 도움말 (Alt+F)",
        ID_TABS_MENU => "다른 탭",
        ID_TAB_MENU => "이 탭의 모든 명령",
        ID_PALETTE => "명령, 함수, 시트, 최근 문서를 한곳에서 찾습니다 (Ctrl+Shift+P)",
        ID_RIBBON => "리본을 접거나 폅니다 (Ctrl+F1)",
        ID_FONT_COLOR => "글꼴 색 고르기",
        ID_FILL_COLOR => "채우기 색 고르기",
        ID_PASTE_MENU => "값만, 수식만, 서식만 붙여넣기",
        ID_AUTOSUM_MENU => "평균, 개수, 최대값, 최소값",
        ID_BAR_OK => "입력 (Enter)",
        ID_BAR_CANCEL => "취소 (Esc)",
        super::ID_SHEET_LIST => "시트 찾기",
        super::ID_STATUS_DETAILS => "메시지 전체 보기",
        super::ID_XRAY_DETAILS => "수식 X-Ray 요약",
        super::ID_STATS_MENU => "누르면 값을 복사할 수 있습니다",
        _ => return all.into_iter().find(|b| b.id == id).map(|b| b.tip),
    };
    Some(fixed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::packages::PackageSet;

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
    fn buttons_never_overlap_and_the_menu_button_stays() {
        for (tab, _) in TABS {
            for width in [380.0, 520.0, 760.0, 1000.0, 1280.0, 1920.0] {
                let (placed, more) = place(tab, width, &|_| true);
                assert!(placed.windows(2).all(|w| w[0].x1 <= w[1].x0 + 0.01));
                assert!(placed.last().is_none_or(|b| b.x1 <= more[0] + 0.01), "{tab:?} at {width}");
                assert!(more[1] <= width && !placed.is_empty());
                if width >= 1920.0 {
                    assert!(placed.iter().all(|b| b.label || b.button.label.is_empty()), "{tab:?} has room for its labels");
                    assert_eq!(placed.len(), buttons(tab).len());
                }
            }
        }
    }

    #[test]
    fn strip_keeps_the_active_tab_and_the_search() {
        for width in [380.0, 460.0, 700.0, 860.0, 1280.0, 2560.0] {
            for (active, _) in TABS {
                let s = strip(width, active);
                assert!(s.tabs.iter().any(|t| t.0 == active), "{active:?} at {width}");
                assert!(s.tabs.windows(2).all(|w| w[0].2 <= w[1].1));
                let end = s.more.map_or(s.tabs.last().unwrap().2, |m| m[1]);
                assert!(end <= s.search[0], "{active:?} at {width}: {end} > {}", s.search[0]);
                assert!(s.search[1] <= s.inspector && s.inspector + 28.0 <= s.fold && s.fold + 28.0 <= width);
                assert_eq!(s.more.is_none(), s.tabs.len() == TABS.len());
            }
        }
    }

    #[test]
    fn the_shortcut_never_covers_the_search_text() {
        let mut said = Vec::new();
        for width in (600..2000).step_by(10) {
            let s = strip(width as f32, Tab::Home);
            if s.wide {
                let room = s.search[1] - s.search[0];
                let label = search_label(room, label_width);
                assert!(SEARCH_TEXT + label_width(label) + label_width(SEARCH_KEYS) + SEARCH_END < room, "{label} at {width}");
                said.push(label);
            }
        }
        said.dedup();
        assert_eq!(said, ["명령 검색", "명령, 함수, 시트 검색"], "the long text returns once there is room");
    }

    #[test]
    fn every_button_says_what_it_does_and_is_in_a_menu() {
        let mut known = Vec::new();
        menus(&aegis_core::packages::FeatureProfile::All.package_set(), &[]).iter().for_each(|m| ids(&m.items, &mut known));
        for (tab, _) in TABS {
            for b in buttons(tab).iter().filter(|b| b.how != How::Separator) {
                assert!(!b.tip.is_empty(), "{} has no explanation", b.id);
                // a button that opens a list is a way to several commands; the rest are commands
                let lists = [ID_FONT_NAME, ID_FONT_SIZE, ID_FONT_LAST, ID_FILL_LAST, ID_NAME_LIST, ID_SHOW_HISTORY];
                if b.how == How::Run && !lists.contains(&b.id) {
                    assert!(known.contains(&b.id) || (ID_NUMFMT_BASE..ID_NUMFMT_BASE + 9).contains(&b.id), "{} ({}) is in no menu", b.tip, b.id);
                }
            }
        }
    }

    #[test]
    fn hidden_packages_leave_no_buttons_behind() {
        let core = PackageSet::from_ids(["core"]);
        let (placed, _) = place(Tab::Tools, 1280.0, &|id| command_shown(id, &core));
        let left: Vec<usize> = placed.iter().map(|b| b.button.id).filter(|id| *id != 0).collect();
        assert_eq!(left, [extra::ID_MACRO_PLAY, ID_SETTINGS_PACKAGES]);
        assert!(placed.first().is_some_and(|b| b.button.how != How::Separator));
    }
}
