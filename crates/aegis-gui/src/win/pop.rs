//! Lists that open over the sheet and are searched by typing: the command search, functions,
//! fonts and sizes, names, sheets, the values of a filter and the colours.
//!
//! All of them are one component. A native edit box (`App::pop_edit`) takes the typing, so
//! Korean is composed as in any text box, and keeps the focus while the list is open; the list
//! itself is drawn. Esc, a click elsewhere or leaving the window closes it.

use super::gfx::{Font, TextSpec};
use super::inspect::Hit;
use super::menus::*;
use super::ribbon::STRIP_H;
use super::sys::{self, window_text};
use super::{ask, key_down, post_command, theme, with, App, Lay, Mode, STATUS_H};
use crate::model::{MAX_COLS, MAX_ROWS};
use crate::search;
use aegis_core::CellCoord;
use std::collections::BTreeSet;
use std::path::Path;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::DefSubclassProc;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Palette,
    Functions,
    Fonts,
    Sizes,
    Names,
    Sheets,
    /// the values of a filter column
    Filter(u32),
    Colors {
        fill: bool,
    },
}

#[derive(Clone, PartialEq, Debug)]
enum Act {
    /// a heading
    None,
    Command(usize),
    Goto(String),
    Sheet(usize),
    Function(String),
    Font(String),
    Size(String),
    Sort(bool),
    Condition,
    ShowAll,
    /// ticks or unticks every value that matches
    Everything,
    Value(usize),
}

#[derive(Clone, Debug)]
struct Row {
    icon: u32,
    label: String,
    /// shown at the right: a shortcut or where the command is
    note: String,
    /// a second line
    detail: String,
    act: Act,
    /// ranks below equal matches of other kinds
    weight: i32,
}

impl Row {
    fn new(icon: u32, label: impl Into<String>, act: Act) -> Row {
        Row { icon, label: label.into(), note: String::new(), detail: String::new(), act, weight: 0 }
    }

    fn note(mut self, note: impl Into<String>) -> Row {
        self.note = note.into();
        self
    }

    fn weight(mut self, w: i32) -> Row {
        self.weight = w;
        self
    }
}

/// A part of the list that can be clicked.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    Row(usize),
    Swatch(usize),
    Apply,
    Cancel,
    /// the surface between them
    Back,
}

pub struct Pop {
    pub kind: Kind,
    /// the command whose button opened the list (a second click on it only closes the list)
    opener: usize,
    anchor: [f32; 4],
    query: String,
    all: Vec<Row>,
    rows: Vec<Row>,
    sel: usize,
    top: usize,
    /// filter values and which of them stay visible
    values: Vec<String>,
    kept: Vec<bool>,
    /// the sheet has more values than the list
    cut: bool,
    /// the arrow keys were used, so Space ticks a value instead of typing one
    moved: bool,
    swatches: Vec<Option<u32>>,
}

const PAD: f32 = 8.0;
const INPUT_H: f32 = 32.0;
const FOOTER_H: f32 = 42.0;
const MORE_COLORS: &str = "다른 색...";
const SWATCH: f32 = 20.0;
const SWATCH_GAP: f32 = 3.0;

/// The colours of the first row and how the five rows under it are mixed.
const THEME_COLORS: [u32; 10] = [0xFFFFFF, 0x1F2937, 0x0B7A6C, 0x2F6FDE, 0x7C3AED, 0xC62F2F, 0xE07A1F, 0xE3B505, 0x3F9142, 0x64748B];
const STANDARD_COLORS: [u32; 10] = [0xC00000, 0xFF0000, 0xFFC000, 0xFFFF00, 0x92D050, 0x00B050, 0x00B0F0, 0x0070C0, 0x002060, 0x7030A0];
/// Share of white (positive) or black (negative) mixed into the first row.
const TINTS: [f32; 5] = [0.8, 0.6, 0.35, -0.25, -0.5];

fn mix(rgb: u32, tint: f32) -> u32 {
    let part = |shift: u32| {
        let c = ((rgb >> shift) & 0xFF) as f32;
        let m = if tint >= 0.0 { c + (255.0 - c) * tint } else { c * (1.0 + tint) };
        (m.round() as u32).min(255) << shift
    };
    part(16) | part(8) | part(0)
}

/// Theme colours with their tints (6 rows of 10), standard colours (1 row), then recent ones.
fn swatches(recent: &[u32]) -> Vec<Option<u32>> {
    let mut v: Vec<Option<u32>> = THEME_COLORS.iter().map(|c| Some(*c)).collect();
    for t in TINTS {
        // white only gets darker and black only gets lighter
        v.extend(THEME_COLORS.iter().enumerate().map(|(i, c)| {
            Some(match (i, t) {
                (0, t) => mix(*c, -(1.0 - t.abs()) * 0.55),
                (1, t) => mix(*c, 0.15 + (t + 0.5) * 0.5),
                (_, t) => mix(*c, t),
            })
        }));
    }
    v.extend(STANDARD_COLORS.iter().map(|c| Some(*c)));
    v.extend(recent.iter().take(10).map(|c| Some(*c)));
    v
}

/// A word of the description counts nearly as much as the name.
fn score_of_detail(query: &str, detail: &str) -> Option<i32> {
    (!detail.is_empty()).then(|| search::score(query, detail)).flatten().map(|s| s * 3 / 4)
}

fn is_address(text: &str) -> bool {
    let addr = text.rsplit_once('!').map_or(text, |s| s.1);
    let valid = |s: &str| CellCoord::from_a1(s).is_some_and(|c| c.row < MAX_ROWS && c.col < MAX_COLS);
    let (a, b) = addr.split_once(':').unwrap_or((addr, addr));
    valid(a) && valid(b)
}

fn command_icon(id: usize) -> u32 {
    use super::ribbon::{buttons, Face, TABS};
    let found = TABS.iter().flat_map(|t| buttons(t.0)).find(|b| b.id == id);
    match found.map(|b| b.face) {
        Some(Face::Icon(code)) => code,
        _ => match id {
            ID_NEW => 0xE7C3,
            ID_OPEN => 0xE8E5,
            ID_SAVE | ID_SAVE_AS => 0xE74E,
            ID_UNDO => 0xE7A7,
            ID_REDO => 0xE7A6,
            ID_FUNCTIONS => 0xE8EF,
            super::extra::ID_HELP_KEYS => 0xE765,
            _ if (ID_CHART_BASE..ID_CHART_BASE + aegis_core::present::ChartKind::ALL.len()).contains(&id) => 0xE9D2,
            _ => 0,
        },
    }
}

/// Every command of the menus with the menu it is in, each once.
fn commands(menus: &[Menu]) -> Vec<Row> {
    fn walk(items: &[Item], path: &str, seen: &mut BTreeSet<usize>, out: &mut Vec<Row>) {
        for it in items {
            match it {
                Item::Cmd(id, label) | Item::Check(id, label, _) if !(ID_RECENT_BASE..ID_RECENT_BASE + 50).contains(id) => {
                    if seen.insert(*id) {
                        let (name, key) = plain_label(label);
                        let mut row = Row::new(command_icon(*id), name, Act::Command(*id));
                        row.note = if key.is_empty() { path.to_string() } else { format!("{path}   {key}") };
                        out.push(row);
                    }
                }
                Item::Sub(label, sub) => walk(sub, &format!("{path} › {}", plain_label(label).0), seen, out),
                _ => {}
            }
        }
    }
    let (mut out, mut seen) = (Vec::new(), BTreeSet::new());
    for m in menus {
        walk(&m.items, m.title, &mut seen, &mut out);
    }
    out
}

impl Pop {
    /// Filters and ranks the rows for what is typed.
    fn search(&mut self, query: &str) {
        self.query = query.to_string();
        let q = query.trim();
        let mut rows: Vec<Row> = Vec::new();
        match self.kind {
            Kind::Colors { .. } => {}
            Kind::Filter(_) => {
                rows.push(Row::new(0, if q.is_empty() { "(모두 선택)" } else { "(찾은 값 모두 선택)" }, Act::Everything));
                rows.extend(self.values.iter().enumerate().filter(|(_, v)| search::score(q, v).is_some()).map(|(i, v)| {
                    let label = if v.is_empty() { "(빈 셀)".to_string() } else { v.replace('\n', " ") };
                    Row::new(0, label, Act::Value(i))
                }));
            }
            Kind::Sizes => rows = self.all.clone(),
            _ if q.is_empty() => {
                rows = self.all.iter().filter(|r| self.kind != Kind::Palette || r.weight >= 0).cloned().collect();
            }
            _ => {
                if matches!(self.kind, Kind::Palette | Kind::Names) && is_address(q) {
                    rows.push(Row::new(0xE72A, format!("{}(으)로 이동", q.to_uppercase()), Act::Goto(q.to_string())));
                }
                let mut hits: Vec<(i32, &Row)> = self
                    .all
                    .iter()
                    .filter(|r| r.act != Act::None)
                    .filter_map(|r| {
                        let own = search::score(q, &r.label);
                        // a word of the menu or of the description helps, but less than the name
                        let around = search::score(q, &format!("{} {} {}", r.label, r.note, r.detail)).map(|s| s / 4);
                        let about = score_of_detail(q, &r.detail);
                        own.max(about).max(around).map(|s| (s + r.weight, r))
                    })
                    .collect();
                hits.sort_by_key(|h| std::cmp::Reverse(h.0));
                rows.extend(hits.into_iter().take(80).map(|h| h.1.clone()));
            }
        }
        self.rows = rows;
        self.sel = match self.kind {
            Kind::Sizes => self.rows.iter().position(|r| r.label == q).unwrap_or(0),
            _ => self.rows.iter().position(|r| r.act != Act::None).unwrap_or(0),
        };
        self.top = 0;
        self.moved = false;
    }

    fn row_h(&self) -> f32 {
        match self.kind {
            Kind::Functions => 44.0,
            Kind::Palette => 32.0,
            Kind::Filter(_) | Kind::Sizes => 26.0,
            _ => 30.0,
        }
    }

    /// Fixed commands above the search box.
    fn head_rows(&self) -> &'static [(&'static str, u32, Act)] {
        const FILTER: [(&str, u32, Act); 4] = [
            ("오름차순 정렬", 0xE74A, Act::Sort(true)),
            ("내림차순 정렬", 0xE74B, Act::Sort(false)),
            ("조건으로 필터...", 0xE71C, Act::Condition),
            ("이 열의 필터 해제", 0xE711, Act::ShowAll),
        ];
        match self.kind {
            Kind::Filter(_) => &FILTER,
            _ => &[],
        }
    }

    fn width(&self) -> f32 {
        match self.kind {
            Kind::Palette => 620.0,
            Kind::Functions => 470.0,
            Kind::Fonts => 250.0,
            Kind::Sizes => 96.0,
            Kind::Names | Kind::Sheets => 300.0,
            Kind::Filter(_) => 270.0,
            Kind::Colors { .. } => 2.0 * 12.0 + 10.0 * SWATCH + 9.0 * SWATCH_GAP,
        }
    }

    fn head_h(&self) -> f32 {
        let n = self.head_rows().len() as f32;
        if n > 0.0 {
            n * 28.0 + 9.0
        } else {
            0.0
        }
    }

    fn footer_h(&self) -> f32 {
        if matches!(self.kind, Kind::Filter(_)) {
            FOOTER_H
        } else {
            0.0
        }
    }

    /// The box of the whole list in the window.
    fn bounds(&self, l: &Lay) -> [f32; 4] {
        let w = self.width().min(l.w - 16.0);
        let (x, y) = match self.kind {
            Kind::Palette => ((l.w - w) / 2.0, STRIP_H - 2.0),
            _ => (self.anchor[0].min(l.w - w - 8.0).max(8.0), self.anchor[3] + 4.0),
        };
        if let Kind::Colors { .. } = self.kind {
            let recent = self.swatches.len() > 70;
            let h = 12.0 + 28.0 + 8.0 + 20.0 + 6.0 * (SWATCH + SWATCH_GAP) + 26.0 + SWATCH + if recent { 26.0 + SWATCH } else { 0.0 } + 10.0 + 28.0 + 10.0;
            return [x, y, x + w, y + h];
        }
        let fixed = self.head_h() + PAD + INPUT_H + 6.0 + PAD + self.footer_h();
        let below = l.h - STATUS_H - y - 6.0;
        // a list at the bottom of the window (the sheets) opens upwards
        let (up, room) = if below < 220.0 && self.anchor[1] > below { (true, self.anchor[1] - 10.0) } else { (false, below) };
        let most = match self.kind {
            Kind::Palette => 11.0,
            Kind::Functions => 8.0,
            Kind::Sizes => 14.0,
            _ => 12.0,
        };
        let wanted = (self.rows.len().max(1) as f32).min(most);
        let fits = ((room - fixed) / self.row_h()).floor();
        if !up && matches!(self.kind, Kind::Filter(_)) && fits < wanted {
            // too little room under a low title row: the box moves up over it
            let bottom = l.h - STATUS_H - 6.0;
            let count = wanted.min(((bottom - STRIP_H - fixed) / self.row_h()).floor()).max(1.0);
            return [x, bottom - fixed - count * self.row_h(), x + w, bottom];
        }
        let count = wanted.min(fits).max(1.0);
        let h = fixed + count * self.row_h();
        if up {
            [x, self.anchor[1] - 4.0 - h, x + w, self.anchor[1] - 4.0]
        } else {
            [x, y, x + w, y + h]
        }
    }

    fn input(&self, b: [f32; 4]) -> [f32; 4] {
        let y = b[1] + self.head_h() + PAD;
        [b[0] + PAD, y, b[2] - PAD, y + INPUT_H]
    }

    fn list(&self, b: [f32; 4]) -> [f32; 4] {
        [b[0] + 4.0, self.input(b)[3] + 6.0, b[2] - 4.0, b[3] - PAD - self.footer_h()]
    }

    fn page(&self, l: &Lay) -> usize {
        let r = self.list(self.bounds(l));
        (((r[3] - r[1]) / self.row_h()).round() as usize).max(1)
    }

    /// Where the native edit box goes.
    pub fn edit_box(&self, l: &Lay) -> Option<[f32; 4]> {
        if matches!(self.kind, Kind::Colors { .. }) {
            return None;
        }
        let i = self.input(self.bounds(l));
        let left = if self.kind == Kind::Sizes { 8.0 } else { 30.0 };
        Some([i[0] + left, i[1] + 7.0, i[2] - 8.0, i[3] - 6.0])
    }

    fn placeholder(&self) -> &'static str {
        match self.kind {
            Kind::Palette => "명령, 함수, 시트 이름이나 셀 주소",
            Kind::Functions => "함수 이름이나 설명 (예: 평균, 회귀)",
            Kind::Fonts => "글꼴 찾기",
            Kind::Names => "이름이나 셀 주소",
            Kind::Sheets => "시트 찾기",
            Kind::Filter(_) => "값 찾기",
            _ => "",
        }
    }

    fn step(&mut self, by: i64, page: usize) {
        self.moved = true;
        if let Kind::Colors { .. } = self.kind {
            // -1 row is the "none" button, past the last row is "more"
            let last = self.swatches.len() as i64 + 1;
            self.sel = (self.sel as i64 + by).clamp(0, last) as usize;
            return;
        }
        let n = self.rows.len() as i64;
        if n == 0 {
            return;
        }
        let mut to = self.sel as i64;
        loop {
            let next = to + by.signum();
            if by.abs() == 1 {
                to = next.rem_euclid(n);
            } else {
                to = (self.sel as i64 + by).clamp(0, n - 1);
            }
            if self.rows[to as usize].act != Act::None || by.abs() != 1 || to == self.sel as i64 {
                break;
            }
        }
        self.sel = to as usize;
        self.reveal(page);
    }

    fn reveal(&mut self, page: usize) {
        if self.sel < self.top {
            self.top = self.sel;
        } else if self.sel >= self.top + page {
            self.top = self.sel + 1 - page;
        }
    }

    fn matching(&self) -> Vec<usize> {
        self.rows.iter().filter_map(|r| if let Act::Value(i) = r.act { Some(i) } else { None }).collect()
    }

    /// The values the filter keeps; None when it keeps everything.
    fn kept_values(&self) -> Option<BTreeSet<String>> {
        let shown = self.matching();
        let all = self.query.trim().is_empty() && self.kept.iter().all(|k| *k);
        (!all).then(|| shown.into_iter().filter(|i| self.kept[*i]).map(|i| self.values[i].clone()).collect())
    }
}

// ---- opening and closing --------------------------------------------------------------------------

fn palette_rows(a: &App) -> Vec<Row> {
    let menus: Vec<Menu> = menus(&a.settings.packages, &[]).into_iter().map(|m| Menu { items: decorate(a, m.items), ..m }).collect();
    let commands = commands(&menus);
    let mut rows = Vec::new();
    // before anything is typed: what was used last, then frequent commands
    let pick = |ids: &[usize], rows: &mut Vec<Row>| {
        for id in ids {
            if let Some(r) = commands.iter().find(|r| r.act == Act::Command(*id)) {
                if !rows.iter().any(|x: &Row| x.act == r.act) {
                    rows.push(r.clone());
                }
            }
        }
    };
    if !a.recent_commands.is_empty() {
        rows.push(Row::new(0, "최근에 쓴 명령", Act::None));
        pick(&a.recent_commands, &mut rows);
    }
    rows.push(Row::new(0, "자주 쓰는 명령", Act::None));
    pick(&[ID_OPEN, ID_SAVE_AS, ID_FUNCTIONS, ID_FILTER, ID_CHART_BASE, ID_PIVOT, ID_SQL, ID_DARK, super::extra::ID_HELP_KEYS, ID_START], &mut rows);
    let shown: Vec<Act> = rows.iter().map(|r| r.act.clone()).collect();
    // the rest only shows once something is typed
    rows.extend(commands.into_iter().filter(|r| !shown.contains(&r.act)).map(|r| r.weight(-1)));
    rows.extend(sheet_rows(a).into_iter().map(|r| r.note("시트").weight(-10)));
    rows.extend(name_rows(a).into_iter().map(|r| r.weight(-15)));
    rows.extend(a.recent_files().iter().enumerate().map(|(i, p)| {
        let path = Path::new(p);
        let name = path.file_name().map_or_else(|| p.clone(), |n| n.to_string_lossy().into_owned());
        let folder = path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        Row::new(0xE81C, name, Act::Command(ID_RECENT_BASE + i)).note(folder).weight(-20)
    }));
    rows.extend(function_rows(a).into_iter().map(|mut r| {
        r.note = std::mem::take(&mut r.detail);
        let w = r.weight - 60;
        r.weight(w)
    }));
    rows
}

fn sheet_rows(a: &App) -> Vec<Row> {
    let row = |(i, s): (usize, &aegis_core::Sheet)| {
        let row = Row::new(0xE80A, s.name.clone(), Act::Sheet(i));
        if s.look.page.hidden() {
            row.note("숨김")
        } else {
            row
        }
    };
    a.view.wb.sheets().iter().enumerate().map(row).collect()
}

fn name_rows(a: &App) -> Vec<Row> {
    a.view.wb.names().map(|n| Row::new(0xE8EC, n.name.clone(), Act::Goto(n.name.clone())).note(n.formula.clone())).collect()
}

/// What the function list begins with.
const COMMON_FUNCTIONS: [&str; 24] = [
    "SUM",
    "AVERAGE",
    "IF",
    "COUNT",
    "COUNTA",
    "MAX",
    "MIN",
    "SUMIF",
    "COUNTIF",
    "AVERAGEIF",
    "SUMIFS",
    "COUNTIFS",
    "VLOOKUP",
    "XLOOKUP",
    "INDEX",
    "MATCH",
    "ROUND",
    "IFERROR",
    "TODAY",
    "TEXT",
    "LEFT",
    "MID",
    "RIGHT",
    "RANK.EQ",
];

/// The place of a function among the common ones; the others share the last place.
pub(super) fn common_rank(name: &str) -> usize {
    COMMON_FUNCTIONS.iter().position(|c| *c == name).unwrap_or(COMMON_FUNCTIONS.len())
}

/// One line about a function: in Korean when there is one, else what its package says.
pub(super) fn about_function(f: &aegis_core::formula::registry::FunctionInfo) -> String {
    if let Some(t) = crate::about::about(&f.name) {
        return t.to_string();
    }
    // some catalogues put the signature into the summary
    let t = f.summary.strip_prefix(f.signature().as_str()).unwrap_or(&f.summary).trim().trim_start_matches('-').trim();
    if t.is_empty() {
        f.category.to_string()
    } else {
        t.to_string()
    }
}

fn function_rows(a: &App) -> Vec<Row> {
    let mut list = a.view.wb.registry.visible_functions();
    let rank = common_rank;
    list.sort_by(|x, y| (rank(&x.name), &x.name).cmp(&(rank(&y.name), &y.name)));
    list.into_iter()
        .map(|f| {
            let mut r = Row::new(0xE8EF, f.name.to_string(), Act::Function(f.name.to_string()));
            r.note = f.params.to_string();
            r.detail = about_function(f);
            // common ones before others that match as well, names kept for old files after them
            r.weight = if rank(&f.name) < COMMON_FUNCTIONS.len() {
                12
            } else if r.detail.contains("이전 이름") {
                -40
            } else {
                0
            };
            r
        })
        .collect()
}

/// Opens a list under the control that was clicked (or a sensible place for a shortcut).
pub fn open(a: &mut App, kind: Kind, opener: usize) {
    close(a, false);
    let l = a.lay();
    let anchor = a.anchor.take().unwrap_or(match kind {
        Kind::Functions => a.bar_boxes(&l).function,
        Kind::Names => a.bar_boxes(&l).name,
        Kind::Sheets => [4.0, l.grid_bottom, 40.0, l.grid_bottom + 4.0],
        _ => a.cell_rect(a.view.cursor).map_or([40.0, 80.0, 60.0, 100.0], |r| [r.0, r.1, r.0 + r.2, r.1 + r.3]),
    });
    let mut p = Pop {
        kind,
        opener,
        anchor,
        query: String::new(),
        all: Vec::new(),
        rows: Vec::new(),
        sel: 0,
        top: 0,
        values: Vec::new(),
        kept: Vec::new(),
        cut: false,
        moved: false,
        swatches: Vec::new(),
    };
    let mut initial = String::new();
    match kind {
        Kind::Palette => p.all = palette_rows(a),
        Kind::Functions => p.all = function_rows(a),
        Kind::Fonts => {
            if a.fonts.is_empty() {
                a.fonts = sys::font_families();
            }
            p.all = a.fonts.iter().map(|f| Row::new(0, f.clone(), Act::Font(f.clone()))).collect();
        }
        Kind::Sizes => {
            p.all = FONT_SIZES.iter().map(|s| Row::new(0, *s, Act::Size(s.to_string()))).collect();
            let t = a.view.style(a.view.cursor).font_tenths;
            initial = format!("{}", if t > 0 { t as f32 / 10.0 } else { 10.0 });
        }
        Kind::Names => {
            p.all = name_rows(a);
            if p.all.is_empty() {
                p.all.push(Row::new(0, "정의한 이름이 없습니다", Act::None));
            }
            p.all.push(Row::new(0xE710, "새 이름 정의...", Act::Command(ID_DEFINE_NAME)));
        }
        Kind::Sheets => p.all = sheet_rows(a),
        Kind::Filter(col) => {
            p.values = a.view.filter_values(col);
            p.cut = p.values.len() >= crate::model::FILTER_VALUES;
            let kept = a.view.look().filter.as_ref().and_then(|f| f.values.get(&col).cloned());
            p.kept = p.values.iter().map(|v| kept.as_ref().is_none_or(|k| k.contains(v))).collect();
        }
        Kind::Colors { .. } => p.swatches = swatches(&a.recent_colors),
    }
    p.search(&initial);
    match kind {
        Kind::Sheets => p.sel = a.view.sheet,
        Kind::Fonts => {
            let now = a.view.style(a.view.cursor).font_name;
            let now = if now.is_empty() { "Segoe UI" } else { &now };
            p.sel = p.rows.iter().position(|r| r.label == now).unwrap_or(0);
        }
        _ => {}
    }
    let page = p.page(&l);
    p.reveal(page);
    if p.sel >= page {
        // the current choice in the middle, with its neighbours
        p.top = (p.sel - page / 2).min(p.rows.len().saturating_sub(page));
    }
    theme::placeholder(a.pop_edit, p.placeholder());
    a.pop = Some(p);
    a.tip = None;
    sys::set_window_text(a.pop_edit, &initial);
    a.place_fields();
    a.place_editor();
    a.focus(a.pop_edit);
    unsafe {
        SendMessageW(a.pop_edit, sys::EM_SETSEL, WPARAM(0), LPARAM(-1));
    }
    a.invalidate();
}

/// Closes the open list; `focus`: the keyboard goes back to the cell or the field being edited.
pub fn close(a: &mut App, focus: bool) {
    if a.pop.take().is_none() {
        return;
    }
    a.place_fields();
    a.place_editor();
    if focus {
        a.focus_home();
    }
    a.invalidate();
}

// ---- choosing -------------------------------------------------------------------------------------

fn run(a: &mut App, act: Act) {
    match act {
        Act::None => return,
        Act::Value(i) => {
            if let Some(p) = a.pop.as_mut() {
                if let Some(k) = p.kept.get_mut(i) {
                    *k = !*k;
                }
            }
            return a.invalidate();
        }
        Act::Everything => {
            if let Some(p) = a.pop.as_mut() {
                let shown = p.matching();
                let on = !shown.iter().all(|i| p.kept[*i]);
                shown.into_iter().for_each(|i| p.kept[i] = on);
            }
            return a.invalidate();
        }
        _ => {}
    }
    let kind = a.pop.as_ref().map(|p| p.kind);
    close(a, true);
    let col = if let Some(Kind::Filter(c)) = kind { c } else { 0 };
    let shown = |r: Result<String, String>, a: &mut App| match r {
        Ok(m) => a.done(Ok(()), &m),
        Err(e) => a.done::<()>(Err(e), ""),
    };
    match act {
        Act::Command(id) => {
            a.recent_commands.retain(|c| *c != id);
            if !(ID_RECENT_BASE..ID_RECENT_BASE + 50).contains(&id) {
                a.recent_commands.insert(0, id);
                a.recent_commands.truncate(5);
            }
            a.anchor = None;
            post_command(a.hwnd, id);
        }
        Act::Goto(target) => {
            if a.commit() {
                a.goto(&target);
            }
        }
        Act::Sheet(i) => {
            if a.commit() {
                a.view.select_sheet(i);
                a.chart_sel = None;
                a.refresh(false);
            }
        }
        Act::Function(name) => insert_function(a, &name),
        Act::Font(f) => {
            let r = a.apply_font_name(&f);
            shown(r, a);
        }
        Act::Size(s) => {
            let r = a.apply_font_size(&s);
            shown(r, a);
        }
        Act::Sort(up) => {
            let row = a.view.look().filter.as_ref().map_or(0, |f| f.first_row());
            a.view.set_cursor(CellCoord::new(row, col), false);
            let r = a.view.sort(up);
            a.done(r, "");
        }
        Act::Condition => post_filter_condition(a, col),
        Act::ShowAll => {
            let r = a.view.filter_column(col, None, None);
            a.done(r, "");
        }
        Act::None | Act::Value(_) | Act::Everything => {}
    }
}

fn post_filter_condition(a: &App, col: u32) {
    unsafe {
        let _ = PostMessageW(a.hwnd, super::WM_APP_FILTER, WPARAM(col as usize), LPARAM(1));
    }
}

/// Asks for a condition such as `>=100` (run without holding the app).
pub fn ask_condition(hwnd: HWND, col: u32) {
    let now = with(|a| a.view.look().filter.as_ref().and_then(|f| f.criteria.get(&col).cloned())).flatten().unwrap_or_default();
    if let Some(c) = ask(hwnd, "조건으로 필터", "조건 (예: >=100, <0, 서울, *역*)", &now) {
        super::act(|a| a.view.filter_column(col, Some(c.trim()), None).map(|_| String::new()));
    }
}

/// Puts a function into the formula being typed, or starts a formula with it.
pub fn insert_function(a: &mut App, name: &str) {
    if a.mode == Mode::Ready && !a.begin_edit(Mode::Enter, false) {
        return;
    }
    let edit = a.typing_in();
    let text = window_text(edit);
    let (new, caret) = if text.starts_with('=') {
        let chars: Vec<char> = text.chars().collect();
        let at = super::assist::caret(a).1.min(chars.len()).max(1);
        let mut s: String = chars[..at].iter().collect();
        s.push_str(name);
        s.push('(');
        let caret = s.chars().count();
        s.extend(&chars[at..]);
        (s, caret)
    } else {
        let s = format!("={name}(");
        let n = s.chars().count();
        (s, n)
    };
    super::extra::set_editor_text(a, &new, caret);
    a.suggest = None;
    a.focus_home();
    a.place_editor();
    a.invalidate();
}

/// Applies a colour to the selection and remembers it.
pub fn apply_color(a: &mut App, fill: bool, color: Option<u32>) {
    if let Some(c) = color {
        *(if fill { &mut a.last_fill } else { &mut a.last_font }) = c;
        if !THEME_COLORS.contains(&c) && !STANDARD_COLORS.contains(&c) {
            a.recent_colors.retain(|r| *r != c);
            a.recent_colors.insert(0, c);
            a.recent_colors.truncate(10);
        }
    }
    let r = if fill { a.view.format("Fill colour", |s| s.fill_color = color) } else { a.view.format("Font colour", |s| s.font_color = color) };
    a.done(r, "");
}

fn choose_color(a: &mut App, i: usize) {
    let Some(p) = a.pop.as_ref() else { return };
    let Kind::Colors { fill } = p.kind else { return };
    let picked = if i == 0 { Some(None) } else { p.swatches.get(i - 1).copied() };
    close(a, true);
    match picked {
        Some(c) => apply_color(a, fill, c),
        None => post_command(a.hwnd, if fill { ID_FILL_MORE } else { ID_FONT_MORE }),
    }
}

fn apply_filter(a: &mut App) {
    let Some(p) = a.pop.as_ref() else { return };
    let Kind::Filter(col) = p.kind else { return };
    let kept = p.kept_values();
    let said = if p.cut && kept.is_some() { "고른 값만 보입니다. 목록에 나오지 않은 값은 숨겼습니다" } else { "" };
    if kept.as_ref().is_some_and(BTreeSet::is_empty) {
        return a.say("보일 값을 하나 이상 고르세요", true);
    }
    close(a, true);
    let r = a.view.filter_column(col, None, kept);
    a.done(r, said);
}

/// Enter: the chosen row, or what was typed when it stands for itself.
fn accept(a: &mut App) {
    let Some(p) = a.pop.as_ref() else { return };
    match p.kind {
        Kind::Colors { .. } => return choose_color(a, p.sel),
        Kind::Filter(_) => return apply_filter(a),
        Kind::Sizes if !p.moved && p.query.trim().parse::<f32>().is_ok() => {
            let s = p.query.trim().to_string();
            return run(a, Act::Size(s));
        }
        _ => {}
    }
    let row = p.rows.get(p.sel).map(|r| r.act.clone());
    match row {
        Some(act) if act != Act::None => run(a, act),
        // a font that is not installed here still goes into the file
        _ if p.kind == Kind::Fonts && !p.query.trim().is_empty() => {
            let f = p.query.trim().to_string();
            run(a, Act::Font(f));
        }
        _ => {}
    }
}

/// A click on a part of the open list.
pub fn click(a: &mut App, part: Part) {
    match part {
        Part::Apply => apply_filter(a),
        Part::Cancel => close(a, true),
        Part::Back => {}
        Part::Swatch(i) => choose_color(a, i),
        Part::Row(i) => {
            let Some(p) = a.pop.as_mut() else { return };
            let head = p.head_rows();
            let act = if i < head.len() { head[i].2.clone() } else { p.rows.get(i - head.len()).map_or(Act::None, |r| r.act.clone()) };
            if i >= head.len() && act != Act::None {
                p.sel = i - head.len();
            }
            run(a, act);
        }
    }
}

/// Whether a click on `id` is the second click on the button that opened the list.
pub fn opened_by(a: &App, id: usize) -> bool {
    a.pop.as_ref().is_some_and(|p| p.opener == id)
}

pub fn wheel(a: &mut App, delta: i32) {
    let l = a.lay();
    if let Some(p) = a.pop.as_mut() {
        let page = p.page(&l);
        let last = p.rows.len().saturating_sub(page) as i64;
        p.top = (p.top as i64 - (delta / 40) as i64).clamp(0, last) as usize;
        a.invalidate();
    }
}

/// The text of the search box changed.
pub fn changed(a: &mut App) {
    let text = window_text(a.pop_edit);
    let l = a.lay();
    if let Some(p) = a.pop.as_mut() {
        if p.query != text {
            p.search(&text);
            let page = p.page(&l);
            p.reveal(page);
            // the box moves when a list that opens upwards gets shorter
            a.place_fields();
            a.invalidate();
        }
    }
}

fn key(a: &mut App, vk: VIRTUAL_KEY) -> bool {
    let l = a.lay();
    let Some(p) = a.pop.as_mut() else { return false };
    let page = p.page(&l);
    let colors = matches!(p.kind, Kind::Colors { .. });
    match vk {
        VK_ESCAPE => {
            close(a, true);
            return true;
        }
        VK_RETURN => {
            accept(a);
            return true;
        }
        VK_DOWN => p.step(if colors && p.sel > 0 { 10 } else { 1 }, page),
        VK_UP => p.step(if colors && p.sel > 10 { -10 } else { -1 }, page),
        VK_LEFT if colors => p.step(-1, page),
        VK_RIGHT if colors => p.step(1, page),
        VK_NEXT => p.step(page as i64, page),
        VK_PRIOR => p.step(-(page as i64), page),
        VK_TAB => p.step(if key_down(VK_SHIFT) { -1 } else { 1 }, page),
        VK_SPACE if p.moved && matches!(p.kind, Kind::Filter(_)) => {
            let act = p.rows.get(p.sel).map_or(Act::None, |r| r.act.clone());
            run(a, act);
            return true;
        }
        _ => return false,
    }
    a.invalidate();
    true
}

/// Keys of the search box.
pub unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    thread_local! {
        /// the key was used, so the character it makes is not typed
        static TAKEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    match msg {
        WM_KEYDOWN => {
            let used = with(|a| key(a, VIRTUAL_KEY(wp.0 as u16))) == Some(true);
            TAKEN.set(used);
            if used {
                return LRESULT(0);
            }
        }
        WM_CHAR if TAKEN.get() || matches!(wp.0, 0x0D | 0x09 | 0x1B) => return LRESULT(0),
        WM_KILLFOCUS => {
            // closing puts the focus elsewhere itself, and the app is busy then
            with(|a| close(a, false));
        }
        WM_GETDLGCODE => return LRESULT(DLGC_WANTALLKEYS as isize),
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

// ---- painting -------------------------------------------------------------------------------------

impl App {
    pub(super) fn paint_pop(&self, l: &Lay) {
        let Some(pop) = &self.pop else { return };
        let (g, p) = (&self.gfx, self.pal);
        let b = pop.bounds(l);
        g.floating(b, 9.0, &p);
        self.ui.hit(b[0], b[1], b[2], b[3], Hit::Pop(Part::Back));
        if let Kind::Colors { fill } = pop.kind {
            return self.paint_colors(pop, b, fill);
        }
        let head = pop.head_rows();
        for (i, (label, icon, _)) in head.iter().enumerate() {
            let y = b[1] + 5.0 + i as f32 * 28.0;
            let r = [b[0] + 5.0, y, b[2] - 5.0, y + 28.0];
            self.button_back(r, Hit::Pop(Part::Row(i)), false);
            g.icon(*icon, [r[0] + 4.0, y, r[0] + 26.0, y + 28.0], 13.0, p.muted);
            g.text(label, Font::Ui, r[0] + 32.0, y, r[2] - 6.0, y + 28.0, p.text);
            self.ui.hit(r[0], r[1], r[2], r[3], Hit::Pop(Part::Row(i)));
        }
        if !head.is_empty() {
            let y = b[1] + pop.head_h() + 2.5;
            g.line(b[0] + 10.0, y, b[2] - 10.0, y, p.grid, 1.0);
        }
        let input = pop.input(b);
        g.rounded(input, 6.0, p.bg);
        g.rounded_frame(input, 6.0, p.accent, 1.2);
        if pop.kind != Kind::Sizes {
            g.icon(0xE721, [input[0] + 6.0, input[1], input[0] + 26.0, input[3]], 13.0, p.muted);
        }
        if let Some(e) = pop.edit_box(l).filter(|_| g.is_picture()) {
            let empty = pop.query.is_empty();
            g.text(if empty { pop.placeholder() } else { &pop.query }, Font::Field, e[0], e[1] - 2.0, e[2], e[3] + 1.0, if empty { p.muted } else { p.text });
        }
        let list = pop.list(b);
        let h = pop.row_h();
        let page = pop.page(l);
        if pop.rows.is_empty() {
            g.text("찾는 것이 없습니다", Font::Ui, list[0] + 12.0, list[1], list[2], list[1] + h, p.muted);
        }
        let scrolls = pop.rows.len() > page;
        let right = if scrolls { list[2] - 10.0 } else { list[2] };
        for (k, row) in pop.rows.iter().enumerate().skip(pop.top).take(page) {
            let y = list[1] + (k - pop.top) as f32 * h;
            let r = [list[0], y, right, y + h];
            if row.act == Act::None {
                g.text(&row.label, Font::Ui, r[0] + 10.0, y + 4.0, r[2], y + h, p.muted);
                continue;
            }
            let part = Hit::Pop(Part::Row(k + head.len()));
            if k == pop.sel && (pop.moved || !matches!(pop.kind, Kind::Filter(_))) {
                g.rounded(r, 5.0, p.soft);
            } else if self.hover == Some(part) {
                g.rounded(r, 5.0, p.hover);
            }
            self.ui.hit(r[0], r[1], r[2], r[3], part);
            self.paint_pop_row(pop, row, r);
        }
        if scrolls {
            let track = list[3] - list[1];
            let bar = (track * page as f32 / pop.rows.len() as f32).max(24.0);
            let y = list[1] + (track - bar) * pop.top as f32 / (pop.rows.len() - page).max(1) as f32;
            g.rounded([list[2] - 6.0, y, list[2] - 2.0, y + bar], 2.0, p.strong);
        }
        if pop.footer_h() > 0.0 {
            let y = b[3] - FOOTER_H;
            g.line(b[0] + 10.0, y + 0.5, b[2] - 10.0, y + 0.5, p.grid, 1.0);
            let note = if pop.cut {
                "처음 10,000개만 표시".to_string()
            } else {
                let n = pop.kept.iter().filter(|k| **k).count();
                format!("{n} / {}개", pop.kept.len())
            };
            g.text(&note, Font::Ui, b[0] + 14.0, y, b[2] - 140.0, b[3], p.muted);
            for (x, w, label, part, primary) in [(b[2] - 136.0, 62.0, "적용", Part::Apply, true), (b[2] - 70.0, 60.0, "취소", Part::Cancel, false)] {
                self.push_button([x, y + 8.0, x + w, y + 34.0], label, Hit::Pop(part), primary);
            }
        }
    }

    fn paint_pop_row(&self, pop: &Pop, row: &Row, r: [f32; 4]) {
        let (g, p) = (&self.gfx, self.pal);
        let [x0, y0, x1, y1] = r;
        match pop.kind {
            Kind::Filter(_) => {
                let on = match row.act {
                    Act::Value(i) => pop.kept[i],
                    _ => pop.matching().iter().all(|i| pop.kept[*i]),
                };
                let cy = (y0 + y1) / 2.0;
                let tick = [x0 + 10.0, cy - 7.5, x0 + 25.0, cy + 7.5];
                g.rounded(tick, 3.5, if on { p.accent } else { p.bg });
                if on {
                    g.icon(0xE73E, tick, 10.0, p.on_accent);
                } else {
                    g.rounded_frame(tick, 3.5, p.muted, 1.0);
                }
                g.text(&row.label, Font::Ui, x0 + 34.0, y0, x1 - 6.0, y1, p.text);
            }
            Kind::Fonts => {
                // icon fonts draw boxes for letters
                let family = if g.has_letters(&row.label) { row.label.as_str() } else { "Segoe UI" };
                let spec = TextSpec { family, size: 14.0, bold: false, italic: false, underline: false, align: 0, wrap: false };
                g.styled_text(&row.label, &spec, x0 + 12.0, y0, x1 - 6.0, y1, p.text);
            }
            Kind::Sizes => g.text(&row.label, Font::Ui, x0 + 12.0, y0, x1 - 4.0, y1, p.text),
            Kind::Functions => {
                super::inspect::bold(g, &row.label, x0 + 12.0, y0 + 4.0, x1 - 6.0, y0 + 23.0, p.text);
                let w = g.measure(&row.label, Font::UiBold) + 18.0;
                g.text(&format!("({})", row.note), Font::Ui, x0 + 12.0 + w, y0 + 4.0, x1 - 6.0, y0 + 23.0, p.muted);
                g.text(&row.detail, Font::Ui, x0 + 12.0, y0 + 22.0, x1 - 6.0, y1 - 3.0, p.muted);
            }
            Kind::Palette | Kind::Names | Kind::Sheets | Kind::Colors { .. } => {
                let current = matches!(row.act, Act::Sheet(i) if i == self.view.sheet && pop.kind == Kind::Sheets);
                if row.icon != 0 {
                    g.icon(if current { 0xE73E } else { row.icon }, [x0 + 6.0, y0, x0 + 30.0, y1], 13.0, if current { p.accent } else { p.muted });
                }
                let nw = g.measure(&row.note, Font::Ui) + 6.0;
                let room = x1 - x0 - 50.0;
                let lw = (g.measure(&row.label, Font::Ui) + 10.0).min(room);
                g.text(&row.label, Font::Ui, x0 + 36.0, y0, x0 + 36.0 + lw, y1, p.text);
                let left = (x1 - 10.0 - nw).max(x0 + 44.0 + lw);
                g.text(&row.note, if left > x1 - 10.0 - nw { Font::Ui } else { Font::UiRight }, left, y0, x1 - 10.0, y1, p.muted);
            }
        }
    }

    fn paint_colors(&self, pop: &Pop, b: [f32; 4], fill: bool) {
        let (g, p) = (&self.gfx, self.pal);
        let (x0, x1) = (b[0] + 12.0, b[2] - 12.0);
        let mut y = b[1] + 12.0;
        let line = |y: f32, label: &str, i: usize, icon: u32| {
            let r = [x0 - 4.0, y, x1 + 4.0, y + 28.0];
            let hit = Hit::Pop(Part::Swatch(i));
            self.button_back(r, hit, pop.sel == i && pop.moved);
            g.icon(icon, [r[0] + 3.0, y, r[0] + 25.0, y + 28.0], 13.0, p.muted);
            g.text(label, Font::Ui, r[0] + 30.0, y, r[2], y + 28.0, p.text);
            self.ui.hit(r[0], r[1], r[2], r[3], hit);
        };
        line(y, if fill { "채우기 없음" } else { "자동 (기본 글꼴 색)" }, 0, 0xE711);
        y += 36.0;
        g.text("테마 색", Font::Ui, x0, y, x1, y + 16.0, p.muted);
        y += 20.0;
        for (i, c) in pop.swatches.iter().enumerate() {
            if i == 60 || i == 70 {
                y += SWATCH + SWATCH_GAP + 3.0;
                g.text(if i == 60 { "표준 색" } else { "최근에 쓴 색" }, Font::Ui, x0, y - 1.0, x1, y + 17.0, p.muted);
                y += 20.0;
            } else if i > 0 && i % 10 == 0 {
                y += SWATCH + SWATCH_GAP;
            }
            let x = x0 + (i % 10) as f32 * (SWATCH + SWATCH_GAP);
            let r = [x, y, x + SWATCH, y + SWATCH];
            let hit = Hit::Pop(Part::Swatch(i + 1));
            g.rounded(r, 4.0, c.unwrap_or(p.bg));
            g.rounded_frame(r, 4.0, p.strong, 1.0);
            if self.hover == Some(hit) || (pop.moved && pop.sel == i + 1) {
                g.rounded_frame([x - 2.0, y - 2.0, x + SWATCH + 2.0, y + SWATCH + 2.0], 5.5, p.accent, 2.0);
            }
            self.ui.hit(r[0] - 1.5, r[1] - 1.5, r[2] + 1.5, r[3] + 1.5, hit);
        }
        line(b[3] - 38.0, MORE_COLORS, pop.swatches.len() + 1, 0xE790);
    }

    /// A button with a label: filled when it is the one to press.
    pub(super) fn push_button(&self, r: [f32; 4], label: &str, hit: Hit, primary: bool) {
        let (g, p) = (&self.gfx, self.pal);
        let hot = self.hover == Some(hit);
        if primary {
            g.rounded(r, 5.0, p.accent);
            if hot {
                g.rounded_frame(r, 5.0, p.text, 1.0);
            }
        } else {
            g.rounded(r, 5.0, if hot { p.hover } else { p.bg });
            g.rounded_frame(r, 5.0, p.strong, 1.0);
        }
        g.text(label, Font::UiCenter, r[0], r[1], r[2], r[3], if primary { p.on_accent } else { p.text });
        self.ui.hit(r[0], r[1], r[2], r[3], hit);
    }
}

/// Opens the lists of `--smoke-test` one after another, types into them and chooses.
pub fn smoke(a: &mut App) -> Result<(), String> {
    let paint = |a: &mut App| a.paint().map_err(|e| e.to_string());
    let find = |a: &App, label: &str| a.pop.as_ref().and_then(|p| p.rows.iter().position(|r| r.label == label)).ok_or(format!("'{label}' is not in the list"));
    open(a, Kind::Palette, ID_PALETTE);
    paint(a)?;
    sys::set_window_text(a.pop_edit, "ㅈㄹ");
    changed(a);
    find(a, "오름차순 정렬")?;
    sys::set_window_text(a.pop_edit, "b7");
    changed(a);
    accept(a);
    if a.pop.is_some() || a.view.cursor != CellCoord::new(6, 1) {
        return Err(format!("the search did not go to B7 but to {}", a.view.cursor.to_a1()));
    }
    open(a, Kind::Functions, ID_FUNCTIONS);
    sys::set_window_text(a.pop_edit, "평균");
    changed(a);
    if a.pop.as_ref().and_then(|p| p.rows.first()).is_none_or(|r| r.label != "AVERAGE") {
        return Err("'평균' does not find AVERAGE first".into());
    }
    paint(a)?;
    sys::set_window_text(a.pop_edit, "sumifs");
    changed(a);
    paint(a)?;
    accept(a);
    if window_text(a.editor) != "=SUMIFS(" {
        return Err(format!("choosing a function gave '{}'", window_text(a.editor)));
    }
    a.cancel_edit();
    for kind in [Kind::Fonts, Kind::Sizes, Kind::Names, Kind::Sheets, Kind::Colors { fill: true }] {
        open(a, kind, 0);
        paint(a)?;
        key(a, VK_DOWN);
        paint(a)?;
        close(a, true);
    }
    // the values of the filter over A1:C7
    a.view.outline = None;
    open(a, Kind::Filter(0), 0);
    let i = find(a, "부산")?;
    let head = a.pop.as_ref().map_or(0, |p| p.head_rows().len());
    click(a, Part::Row(i + head));
    paint(a)?;
    click(a, Part::Apply);
    if !a.view.row_hidden(2) || a.view.row_hidden(1) {
        return Err("unticking a value did not hide its row".into());
    }
    a.view.undo()?;
    if a.view.row_hidden(2) {
        return Err("undo did not take the filter back".into());
    }
    // a CSV file has its titles in the headers: the button is there and the first row is filtered
    let mut wb = aegis_core::Workbook::new();
    aegis_io::csv::import(&mut wb, "Sheet1", "지역,매출\n서울,3\n부산,5\n".as_bytes(), &Default::default())?;
    let kept = std::mem::replace(&mut a.view, crate::model::View::new(wb));
    let r = smoke_named(a);
    a.view = kept;
    r
}

fn smoke_named(a: &mut App) -> Result<(), String> {
    let paint = |a: &mut App| a.paint().map_err(|e| e.to_string());
    a.view.toggle_filter()?;
    paint(a)?;
    let b = a.ui.hits.borrow().iter().find(|h| h.1 == Hit::Filter(0)).map(|h| h.0).ok_or("no filter button in the column header")?;
    if a.filter_button(CellCoord::new(0, 0)) || a.ui.hit_at((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0) != Some(Hit::Filter(0)) {
        return Err("the filter button is not in the column header alone".into());
    }
    open(a, Kind::Filter(0), 0);
    let i = a.pop.as_ref().and_then(|p| p.rows.iter().position(|r| r.label == "서울")).ok_or("the list has no first record")?;
    let head = a.pop.as_ref().map_or(0, |p| p.head_rows().len());
    click(a, Part::Row(i + head));
    click(a, Part::Apply);
    paint(a)?;
    if !a.view.row_hidden(0) || a.view.row_hidden(1) {
        return Err("the first record of a CSV sheet was not filtered".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_come_in_rows_of_ten() {
        let s = swatches(&[0x123456]);
        assert_eq!(s.len(), 71);
        assert_eq!((s[0], s[60], s[70]), (Some(0xFFFFFF), Some(0xC00000), Some(0x123456)));
        assert_eq!(mix(0x000000, 0.5), 0x808080);
        assert_eq!(mix(0xFFFFFF, -0.5), 0x808080);
        // white must not repeat itself down its column
        let whites: BTreeSet<_> = (0..6).map(|r| s[r * 10]).collect();
        assert_eq!(whites.len(), 6);
    }

    #[test]
    fn addresses() {
        assert!(is_address("b7") && is_address("A1:C3") && is_address("Sheet2!B3"));
        assert!(!is_address("b") && !is_address("SUM1A") && !is_address("ZZZZ1"));
    }

    #[test]
    fn commands_are_listed_once_with_their_menu() {
        let all = menus(&aegis_core::packages::FeatureProfile::All.package_set(), &[]);
        let rows = commands(&all);
        let mut seen = BTreeSet::new();
        for r in &rows {
            let Act::Command(id) = r.act else { panic!("not a command") };
            assert!(seen.insert(id), "{} is listed twice", r.label);
            assert!(!r.label.contains('&') || r.label.contains("&&") || r.label.contains(" & "), "{}", r.label);
        }
        let save = rows.iter().find(|r| r.act == Act::Command(ID_SAVE)).unwrap();
        assert_eq!((save.label.as_str(), save.note.as_str()), ("저장", "파일   Ctrl+S"));
        assert!(rows.iter().any(|r| r.note.contains("데이터 › 관계형 데이터베이스 (DB)")));
    }
}
