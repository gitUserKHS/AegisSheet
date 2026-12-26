//! The Win32 window: layout, mouse and keyboard, the in-cell editor (a native EDIT control, so IME
//! composition such as Korean works as in any text box), dialogs, files, autosave and the update
//! check. The cells are painted in `paint`, the bars around them in `frame` and `ribbon`, lists
//! that open over the sheet in `pop`; the menus are in `menus`.
//!
//! The app lives in a thread-local `RefCell`. Win32 calls back into the window procedure while a
//! handler is running (SetWindowText, SetFocus, modal dialogs); those nested calls find the app
//! busy and fall back to the default behaviour. Handlers therefore run dialogs only after letting
//! go of the app (see `command`).

mod assist;
mod bench;
mod console;
mod database_ui;
mod extra;
mod findbar;
mod form;
mod frame;
mod gfx;
mod inspect;
mod menus;
mod notice;
mod packages_ui;
mod paint;
mod pop;
mod ribbon;
mod screen;
mod start;
mod sys;
mod theme;

use crate::files;
use crate::model::{Rect, View, MAX_COLS, MAX_ROWS};
use crate::settings::{self, Settings};
use crate::{reports, updater};
use aegis_core::icons::{IconRule, SETS};
use aegis_core::present::{CellStyle, ChartKind, CondKind, CondRule, HAlign};
use aegis_core::{CellCoord, Workbook, LOCKED_TEXT};
use aegis_security::KeyStore;
use gfx::{Font, Gfx, Palette};
use menus::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use sys::{wide, window_text, EM_SETSEL, WM_SETFONT};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, InvalidateRect, UpdateWindow, ValidateRect, HFONT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, SetWindowSubclass, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;

// ---- layout (device-independent pixels) ----------------------------------------------------------

const ID_SHEET_LIST: usize = 908;
const ID_STATUS_DETAILS: usize = 909;
const ID_XRAY_DETAILS: usize = 910;
const ID_STATS_MENU: usize = 911;
const BAR_H: f32 = 34.0;
const COL_HDR_H: f32 = 24.0;
const ROW_HDR_W: f32 = 56.0;
const TAB_H: f32 = 34.0;
const STATUS_H: f32 = 28.0;
/// Thickness of the scroll bars
const SB: f32 = 14.0;

const ID_EDITOR: usize = 900;
const ID_BAR: usize = 901;
const ID_NAMEBOX: usize = 902;
const ID_POP_EDIT: usize = 903;
const ID_FIND_EDIT: usize = 904;
const ID_WITH_EDIT: usize = 905;

const WM_APP_UPDATE: u32 = WM_APP + 1;
/// wparam: the column whose filter button was clicked; lparam 1: ask for a condition
const WM_APP_FILTER: u32 = WM_APP + 2;
/// wparam: the index of the clicked BI slicer card on the active sheet
const WM_APP_SLICER: u32 = WM_APP + 3;
const EN_CHANGE: u32 = 0x0300;
const EM_REPLACESEL: u32 = 0x00C2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_AUTOSAVE: usize = 73;
/// the pointer rests on a button
const TIMER_TIP: usize = 75;
pub(super) const TIMER_BI_REFRESH: usize = 74;
/// The command that shows the list of a list-validated cell
const ID_LIST_PICK: usize = ID_DYNAMIC_BASE - 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Ready,
    /// typing over a cell: arrow keys finish the edit and move
    Enter,
    /// F2 / double-click / formula bar: arrow keys move the caret
    Edit,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    None,
    Cells,
    Rows,
    Cols,
    ColWidth {
        col: u32,
        x0: f32,
        w0: f32,
    },
    RowHeight {
        row: u64,
        y0: f32,
        h0: f32,
    },
    Fill {
        src: Rect,
    },
    Chart {
        i: usize,
        resize: bool,
        x0: f32,
        y0: f32,
    },
    /// picking a reference for the formula being typed with the mouse
    Point,
    /// the divider between the grid and the inspector
    Panel,
    /// the thumb of a scroll bar; the range stays as it was at the press
    Scroll {
        vertical: bool,
        grab: f32,
        max: i64,
        page: i64,
    },
    /// a sheet tab on its way to another place
    SheetTab {
        i: usize,
        x0: f32,
        x: f32,
    },
}

/// What a right-click landed on.
enum Ctx {
    Cell { note: bool, link: bool, list: bool },
    Rows,
    Cols,
    Tab { can_delete: bool, hidden: bool, others_hidden: bool },
    Chart { legend: bool, grid: bool, labels: bool },
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Lay {
    w: f32,
    h: f32,
    /// the formula bar, and the search row under it
    bar_y: f32,
    find_y: f32,
    /// top of the column headers (below the KPI bar and the PII banner)
    top: f32,
    kpi_y: f32,
    banner_y: f32,
    /// left edge of the inspector panel (the window width when it is closed)
    panel_x: f32,
    cells_x: f32,
    cells_y: f32,
    cells_w: f32,
    cells_h: f32,
    grid_bottom: f32,
    tabs_w: f32,
}

enum UpdateMsg {
    Checked(Result<updater::Outcome, String>, bool),
    Downloaded(Result<updater::Outcome, String>),
}

struct App {
    hwnd: HWND,
    editor: HWND,
    bar: HWND,
    namebox: HWND,
    /// the search box of the open list, and the two boxes of the search row
    pop_edit: HWND,
    find_edit: HWND,
    with_edit: HWND,
    gfx: Gfx,
    view: View,
    ks: KeyStore,
    mode: Mode,
    /// typing in the formula bar instead of in the cell
    bar_editing: bool,
    /// typing in the name box
    name_editing: bool,
    status: String,
    status_err: bool,
    dpi: u32,
    font: HFONT,
    editor_font: HFONT,
    drag: Drag,
    /// pointer movement of the chart being dragged
    drag_delta: (f32, f32),
    /// turns of the wheel down, sideways and to zoom that are not a whole step yet
    turns: [crate::model::Turns; 3],
    pal: Palette,
    settings: Settings,
    smoke: bool,
    /// the open tab of the ribbon
    tab: ribbon::Tab,
    /// what is under the pointer, and its explanation once the pointer has rested there
    hover: Option<inspect::Hit>,
    tip: Option<(String, [f32; 4])>,
    /// the list that is open over the sheet
    pop: Option<pop::Pop>,
    /// the button a list or menu opens under
    anchor: Option<[f32; 4]>,
    find: Option<findbar::Find>,
    start: Option<start::Start>,
    /// installed fonts, read when they are first shown
    fonts: Vec<String>,
    recent_colors: Vec<u32>,
    recent_commands: Vec<usize>,
    /// the numbers of the selection in the status bar and what they were counted for
    stats: frame::StatsCache,
    chart_sel: Option<usize>,
    fill_to: Option<Rect>,
    find_text: String,
    last_fill: u32,
    /// the reference being picked with the arrow keys in a formula
    point: Option<extra::Point>,
    last_font: u32,
    /// this window's autosave copy and its side file
    recovery: Option<(PathBuf, PathBuf)>,
    update: Arc<Mutex<Option<UpdateMsg>>>,
    /// inspector, KPI bar, profile mode, X-Ray and the PII banner
    ui: inspect::Ui,
    /// function names offered while typing a formula
    suggest: Option<assist::Suggest>,
    /// the formats the painter brush carries
    painter: Option<crate::model::Formats>,
    /// the ▾ button beside the last paste or fill
    tag: Option<assist::Tag>,
    /// the Stata / MATLAB / SQL command window
    consoles: console::Consoles,
    bi_schedule: std::collections::BTreeMap<String, (u32, std::time::Instant)>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static MISSED_PAINT: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` on the app unless it is busy (a nested Win32 callback) or not created yet.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let r = APP.with(|a| {
        let mut b = a.try_borrow_mut().ok()?;
        Some(f(b.as_mut()?))
    });
    if r.is_some() && MISSED_PAINT.with(|m| m.replace(false)) {
        APP.with(|a| {
            if let Ok(b) = a.try_borrow() {
                if let Some(app) = b.as_ref() {
                    unsafe {
                        let _ = InvalidateRect(app.hwnd, None, false);
                    }
                }
            }
        });
    }
    r
}

fn lo(v: isize) -> i32 {
    (v & 0xFFFF) as i16 as i32
}

fn hi(v: isize) -> i32 {
    ((v >> 16) & 0xFFFF) as i16 as i32
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(vk.0 as i32) < 0 }
}

impl App {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    fn lay(&self) -> Lay {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let s = self.scale();
        let (w, h) = ((rc.right - rc.left) as f32 / s, (rc.bottom - rc.top) as f32 / s);
        let bar_y = ribbon::STRIP_H + if self.settings.ribbon_folded { 0.0 } else { ribbon::RIBBON_H };
        let find_y = bar_y + BAR_H;
        let kpi_y = find_y + findbar::height(self.find.as_ref(), w);
        let banner_y = kpi_y + if self.ui.kpi { inspect::KPI_H } else { 0.0 };
        let top = banner_y + if self.ui.pii.is_some() { inspect::BANNER_H } else { 0.0 };
        let hdr_h = if self.ui.profile { inspect::PROFILE_HDR_H } else { COL_HDR_H };
        let panel_x = if self.ui.inspector && w >= 760.0 { (w * self.ui.ratio).clamp(460.0, w - 300.0) } else { w };
        let grid_bottom = (h - STATUS_H - TAB_H).max(top + hdr_h + 20.0);
        let cells_y = top + hdr_h;
        Lay {
            w,
            h,
            bar_y,
            find_y,
            top,
            kpi_y,
            banner_y,
            panel_x,
            cells_x: ROW_HDR_W,
            cells_y,
            cells_w: (panel_x - ROW_HDR_W - SB).max(10.0),
            cells_h: (grid_bottom - cells_y).max(10.0),
            grid_bottom,
            tabs_w: (panel_x * 0.7).max(200.0).min(panel_x - 90.0),
        }
    }

    fn make_font(&mut self) {
        unsafe {
            // Sheet zoom applies to the cell editor only. The other boxes
            // and dialogs have a fixed height in device-independent pixels.
            let make = |size: f32| CreateFontW(-((size * self.scale()).round() as i32), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"));
            let ui = make(14.0);
            let editor = make(13.0 * self.view.zoom);
            for c in [self.bar, self.namebox, self.pop_edit, self.find_edit, self.with_edit] {
                SendMessageW(c, WM_SETFONT, WPARAM(ui.0 as usize), LPARAM(1));
            }
            SendMessageW(self.editor, WM_SETFONT, WPARAM(editor.0 as usize), LPARAM(1));
            for old in [self.font, self.editor_font] {
                if !old.is_invalid() {
                    let _ = DeleteObject(old);
                }
            }
            self.font = ui;
            self.editor_font = editor;
        }
    }

    /// Places the edit boxes; call after a resize, a DPI change or when a bar comes or goes.
    fn layout(&mut self) {
        self.place_editor();
        self.place_fields();
    }

    /// Rectangle of a visible cell (a merged block: the whole block) in DIPs relative to the window.
    fn cell_rect(&self, at: CellCoord) -> Option<(f32, f32, f32, f32)> {
        let l = self.lay();
        let (_, x, w) = self.view.visible_cols(l.cells_w).into_iter().find(|c| c.0 == at.col)?;
        let (_, y, h) = self.view.visible_rows(l.cells_h).into_iter().find(|r| r.0 == at.row)?;
        if let Some(m) = self.view.merge_at(at) {
            let w2: f32 = (m.c0..=m.c1).map(|c| self.view.col_w(c)).sum();
            let h2: f32 = (m.r0..=m.r1.min(m.r0 + 500)).map(|r| self.view.row_h(r)).sum();
            return Some((l.cells_x + x, l.cells_y + y, w2.max(w), h2.max(h)));
        }
        Some((l.cells_x + x, l.cells_y + y, w, h))
    }

    /// The in-cell editor sits on the active cell while editing there; otherwise it is an empty
    /// zero-size box that keeps the keyboard focus (and places IME windows at the cell).
    fn place_editor(&self) {
        let r = self.cell_rect(self.view.cursor);
        let s = self.scale();
        unsafe {
            match (self.mode, r) {
                (Mode::Ready, Some((x, y, _, _))) => {
                    let _ = MoveWindow(self.editor, (x * s) as i32, (y * s) as i32, 0, 0, false);
                }
                (Mode::Ready, None) => {
                    let _ = MoveWindow(self.editor, 0, 0, 0, 0, false);
                }
                (_, Some((x, y, w, h))) if !self.bar_editing && self.pop.is_none() => {
                    let text = window_text(self.editor);
                    let need = text.split('\n').map(|line| self.gfx.measure(line.trim_end_matches('\r'), Font::CellLeft)).fold(0.0, f32::max) + 16.0;
                    let l = self.lay();
                    let w = w.max(need).min(l.cells_x + l.cells_w - x).max(2.0);
                    let lines = text.matches('\n').count() as f32;
                    let h = (h + lines * 18.0 * self.view.zoom).min(l.cells_y + l.cells_h - y).max(2.0);
                    let _ = MoveWindow(self.editor, (x * s) as i32 + 1, (y * s) as i32 + 1, (w * s) as i32 - 2, (h * s) as i32 - 2, true);
                }
                _ => {
                    let _ = MoveWindow(self.editor, 0, 0, 0, 0, false);
                }
            }
        }
    }

    fn update_title(&self) {
        let name = self.view.path.as_ref().and_then(|p| p.file_name()).map_or("제목 없음".into(), |n| n.to_string_lossy().into_owned());
        let t = format!("{}{name} - AegisSheet", if self.view.modified { "* " } else { "" });
        sys::set_window_text(self.hwnd, &t);
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    /// After the selection or the data changed: scroll, the name box, the formula bar, the
    /// editor, the search row and the title follow.
    fn refresh(&mut self, follow: bool) {
        // every sheet switch and long jump becomes a place to go back to
        self.view.note_place();
        if follow {
            let l = self.lay();
            self.view.ensure_visible(l.cells_w, l.cells_h);
        }
        if self.chart_sel.is_some_and(|i| i >= self.view.look().charts.len()) {
            self.chart_sel = None;
        }
        if !self.name_editing {
            sys::set_window_text(self.namebox, &self.view.selection_label());
        }
        if !self.bar_editing && self.mode == Mode::Ready {
            sys::set_window_text(self.bar, &crlf(&self.view.input(self.view.cursor)));
            let sh = self.view.sheet_name();
            if let Some(msg) = self.view.wb.missing_package_notice_for_cell(&sh, self.view.cursor) {
                self.status = msg;
                self.status_err = false;
            } else {
                let hidden = self.view.wb.hidden_packages_for_cell(&sh, self.view.cursor);
                if !hidden.is_empty() {
                    let labels: Vec<String> = hidden.iter().map(|id| aegis_core::packages::package_label(id)).collect();
                    self.status = format!("꺼진 패키지의 함수 ({}) — 계산은 계속 동작합니다 (설정 → 기능 패키지에서 켤 수 있습니다)", labels.join(", "));
                    self.status_err = false;
                } else if self.status.starts_with("패키지 필요:") || self.status.starts_with("꺼진 패키지의 함수") {
                    self.status.clear();
                    self.status_err = false;
                }
            }
        }
        findbar::sync(self, false);
        self.place_editor();
        self.update_title();
        self.invalidate();
    }

    fn say(&mut self, msg: impl Into<String>, err: bool) {
        self.status = msg.into();
        self.status_err = err;
        self.invalidate();
    }

    /// Shows the outcome of an edit in the status bar and repaints.
    fn done<T>(&mut self, r: Result<T, String>, ok: &str) {
        match r {
            Ok(_) => self.say(ok, false),
            Err(e) => self.say(e, true),
        }
        self.refresh(false);
    }

    // ---- editing -------------------------------------------------------------------------------

    /// Starts editing the active cell. `keep`: start from its content (F2) instead of empty.
    fn begin_edit(&mut self, mode: Mode, keep: bool) -> bool {
        let at = self.view.cursor;
        let input = self.view.input(at);
        if input == LOCKED_TEXT {
            self.say(format!("{}은(는) 잠긴 암호화 열에 있습니다: 데이터 > 암호화된 열 잠금 해제", at.to_a1()), true);
            return false;
        }
        self.chart_sel = None;
        self.mode = mode;
        self.bar_editing = false;
        self.start = None;
        self.point = None;
        self.suggest = None;
        let text = if keep { crlf(&input) } else { String::new() };
        sys::set_window_text(self.editor, &text);
        sys::set_window_text(self.bar, &text);
        let n = text.encode_utf16().count();
        unsafe {
            SendMessageW(self.editor, EM_SETSEL, WPARAM(n), LPARAM(n as isize));
        }
        self.layout();
        self.invalidate();
        true
    }

    /// Writes the edited text into the active cell. On a rejected value the edit stays open.
    fn commit(&mut self) -> bool {
        if self.mode == Mode::Ready {
            return true;
        }
        let text = window_text(self.typing_in()).replace("\r\n", "\n");
        let at = self.view.cursor;
        match self.view.set_input(at, &text) {
            Ok(_) => {
                self.end_edit();
                let hidden = self.view.wb.hidden_packages_for_cell(&self.view.sheet_name(), at);
                if hidden.is_empty() {
                    self.say("", false);
                } else {
                    let labels: Vec<String> = hidden.iter().map(|id| aegis_core::packages::package_label(id)).collect();
                    self.say(format!("꺼진 패키지의 함수 ({}) — 계산은 계속 동작합니다 (설정 → 기능 패키지에서 켤 수 있습니다)", labels.join(", ")), false);
                }
                true
            }
            Err(e) => {
                self.say(e, true);
                false
            }
        }
    }

    fn end_edit(&mut self) {
        self.mode = Mode::Ready;
        self.bar_editing = false;
        self.suggest = None;
        sys::set_window_text(self.editor, "");
        self.place_fields();
        self.focus_home();
        self.refresh(true);
    }

    fn cancel_edit(&mut self) {
        if self.mode != Mode::Ready {
            self.end_edit();
            self.say("", false);
        }
    }

    // ---- keyboard on the grid ------------------------------------------------------------------

    /// Navigation and shortcuts while no cell is being edited. Returns true when handled.
    fn grid_key(&mut self, vk: VIRTUAL_KEY) -> bool {
        let (ctrl, shift, alt) = (key_down(VK_CONTROL), key_down(VK_SHIFT), key_down(VK_MENU));
        let l = self.lay();
        if !ctrl && !alt && start::key(self, vk) {
            return true;
        }
        if self.chart_sel.is_some() && matches!(vk, VK_DELETE | VK_BACK) {
            post_command(self.hwnd, ID_CHART_DELETE);
            return true;
        }
        if vk == VK_ESCAPE && self.chart_sel.is_some() {
            self.chart_sel = None;
            self.invalidate();
            return true;
        }
        if vk == VK_ESCAPE && self.painter.take().is_some() {
            self.say("서식 복사를 취소했습니다", false);
            return true;
        }
        if vk == VK_ESCAPE && self.find.is_some() {
            findbar::close(self);
            return true;
        }
        let id = match vk {
            VK_APPS => Some(ID_CELL_MENU),
            VK_F10 if shift => Some(ID_CELL_MENU),
            VK_OEM_PLUS if alt => Some(ID_AUTOSUM_BASE),
            VK_LEFT if alt => Some(ID_NAV_BACK),
            VK_RIGHT if alt => Some(ID_NAV_FORWARD),
            VK_DOWN if alt => Some(ID_LIST_PICK),
            VK_F1 if ctrl => Some(ID_RIBBON),
            VK_F3 => Some(if shift { ID_FUNCTIONS } else { ID_FIND_NEXT }),
            VK_F2 if shift => Some(ID_NOTE),
            VK_F11 if shift => Some(ID_NEW_SHEET),
            VK_F9 => Some(ID_RECALC),
            VK_SPACE if ctrl && shift => Some(ID_SELECT_ALL),
            VK_SPACE if ctrl => Some(ID_SELECT_COL),
            VK_SPACE if shift => Some(ID_SELECT_ROW),
            _ if ctrl => match vk.0 as u8 {
                b'A' => Some(ID_SELECT_ALL),
                b'C' => Some(ID_COPY),
                b'X' => Some(ID_CUT),
                b'V' if shift => Some(extra::ID_PASTE_VALUES),
                b'V' => Some(ID_PASTE),
                b'Z' => Some(ID_UNDO),
                b'Y' => Some(ID_REDO),
                b'S' if shift => Some(ID_SAVE_AS),
                b'S' => Some(ID_SAVE),
                b'O' => Some(ID_OPEN),
                b'N' => Some(ID_NEW),
                b'G' => Some(ID_GOTO),
                b'P' if shift => Some(ID_PALETTE),
                b'1' if shift => Some(ID_NUMFMT_BASE + 1),
                b'1' => Some(ID_MENU_BASE + 4),
                b'5' if shift => Some(ID_NUMFMT_BASE + 3),
                b'9' => Some(if shift { ID_UNHIDE_ROWS } else { ID_HIDE_ROWS }),
                b'0' => Some(if shift { ID_UNHIDE_COLS } else { ID_HIDE_COLS }),
                b'B' | b'2' => Some(ID_BOLD),
                b'I' if shift => Some(inspect::ID_INSPECTOR),
                b'I' | b'3' => Some(ID_ITALIC),
                b'U' | b'4' => Some(ID_UNDERLINE),
                b'F' => Some(ID_FIND),
                b'H' => Some(ID_REPLACE),
                b'D' => Some(ID_FILL_DOWN),
                b'R' => Some(ID_FILL_RIGHT),
                b'K' => Some(ID_LINK),
                b'L' if shift => Some(ID_FILTER),
                // VK_OEM_PERIOD / VK_OEM_COMMA: '>' and '<' with Shift
                0xBE if shift => Some(extra::ID_FONT_BIGGER),
                0xBC if shift => Some(extra::ID_FONT_SMALLER),
                // VK_OEM_1, VK_OEM_PLUS and VK_OEM_MINUS: ';', '=' and '-'
                0xBA => Some(if shift { ID_NOW } else { ID_TODAY }),
                0xBB if shift => Some(ID_INSERT_MENU),
                0xBD if !shift => Some(ID_DELETE_MENU),
                _ => None,
            },
            _ => None,
        };
        if let Some(id) = id {
            post_command(self.hwnd, id);
            return true;
        }
        let v = &mut self.view;
        match vk {
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN => {
                let (dr, dc) = match vk {
                    VK_LEFT => (0, -1),
                    VK_RIGHT => (0, 1),
                    VK_UP => (-1, 0),
                    _ => (1, 0),
                };
                if ctrl {
                    v.jump(dr, dc, shift);
                } else {
                    v.move_by(dr, dc, shift);
                }
            }
            VK_TAB => v.step_within(0, if shift { -1 } else { 1 }),
            VK_RETURN => v.step_within(if shift { -1 } else { 1 }, 0),
            VK_PRIOR | VK_NEXT if ctrl => {
                let tabs = v.shown_sheets();
                let (n, at) = (tabs.len(), tabs.iter().position(|i| *i == v.sheet).unwrap_or(0));
                v.select_sheet(tabs[if vk == VK_PRIOR { at + n - 1 } else { at + 1 } % n]);
                self.chart_sel = None;
                self.refresh(false);
                return true;
            }
            VK_PRIOR | VK_NEXT => {
                let n = v.page_rows(l.cells_h);
                let n = if vk == VK_PRIOR { -n } else { n };
                v.scroll_by(n, 0);
                v.move_by(n, 0, shift);
            }
            VK_HOME if ctrl => v.set_cursor(CellCoord::new(0, 0), shift),
            VK_HOME => {
                let r = v.cursor.row;
                v.set_cursor(CellCoord::new(r, 0), shift);
            }
            VK_END if ctrl => {
                let c = v.last_cell();
                v.set_cursor(c, shift);
            }
            VK_DELETE => {
                let r = v.clear_selection();
                self.done(r, "");
                return true;
            }
            VK_BACK => {
                if self.begin_edit(Mode::Enter, false) {
                    self.refresh(true);
                }
                return true;
            }
            VK_F2 => {
                self.begin_edit(Mode::Edit, true);
                return true;
            }
            _ => return false,
        }
        self.chart_sel = None;
        self.refresh(true);
        true
    }

    /// Keys while editing in the cell. Returns true when handled.
    fn edit_key(&mut self, vk: VIRTUAL_KEY) -> bool {
        let shift = key_down(VK_SHIFT);
        if vk == VK_S && key_down(VK_CONTROL) && !key_down(VK_MENU) {
            post_command(self.hwnd, if shift { ID_SAVE_AS } else { ID_SAVE });
            return true;
        }
        if assist::key(self, vk) {
            return true;
        }
        match vk {
            VK_RETURN if key_down(VK_MENU) => {
                // Alt+Enter: a line break inside the cell
                let target = self.typing_in();
                let crlf = wide("\r\n");
                unsafe {
                    SendMessageW(target, EM_REPLACESEL, WPARAM(1), LPARAM(crlf.as_ptr() as isize));
                }
                true
            }
            VK_RETURN => {
                if self.commit() {
                    self.view.step_within(if shift { -1 } else { 1 }, 0);
                    self.refresh(true);
                }
                true
            }
            VK_TAB => {
                if self.commit() {
                    self.view.step_within(0, if shift { -1 } else { 1 });
                    self.refresh(true);
                }
                true
            }
            VK_ESCAPE => {
                self.cancel_edit();
                true
            }
            VK_F2 => {
                self.mode = if self.mode == Mode::Enter { Mode::Edit } else { Mode::Enter };
                self.invalidate();
                true
            }
            VK_F4 => extra::f4(self),
            VK_F3 if shift => {
                post_command(self.hwnd, ID_FUNCTIONS);
                true
            }
            VK_OEM_1 if key_down(VK_CONTROL) => {
                post_command(self.hwnd, if shift { ID_NOW } else { ID_TODAY });
                true
            }
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN if self.mode == Mode::Enter => {
                let (dr, dc) = match vk {
                    VK_LEFT => (0, -1),
                    VK_RIGHT => (0, 1),
                    VK_UP => (-1, 0),
                    _ => (1, 0),
                };
                if extra::point_key(self, dr, dc, shift) {
                    return true;
                }
                if self.commit() {
                    self.grid_key(vk);
                }
                true
            }
            _ => false,
        }
    }

    // ---- mouse ---------------------------------------------------------------------------------

    /// The bottom-right corner of the selection (the fill handle) is under the point.
    fn on_fill_handle(&self, x: f32, y: f32) -> bool {
        if self.mode != Mode::Ready || self.chart_sel.is_some() {
            return false;
        }
        let l = self.lay();
        let sel = self.view.selection();
        let cols = self.view.visible_cols(l.cells_w);
        let rows = self.view.visible_rows(l.cells_h);
        let (Some(c), Some(r)) = (cols.iter().find(|c| c.0 == sel.c1), rows.iter().find(|r| r.0 == sel.r1)) else { return false };
        let (hx, hy) = (l.cells_x + c.1 + c.2, l.cells_y + r.1 + r.2);
        (x - hx).abs() <= 5.0 && (y - hy).abs() <= 5.0
    }

    /// The row whose bottom edge is under `y` in the row headers (for resizing).
    fn row_border(&self, y: f32) -> Option<(u64, f32)> {
        let l = self.lay();
        self.view.visible_rows(l.cells_h).into_iter().find(|&(_, ry, h)| (l.cells_y + ry + h - y).abs() <= 3.0).map(|(r, _, h)| (r, h))
    }

    /// The column whose right edge is under `x` in the header (for resizing).
    fn col_border(&self, x: f32) -> Option<(u32, f32)> {
        let l = self.lay();
        self.view.visible_cols(l.cells_w).into_iter().find(|&(_, cx, w)| (l.cells_x + cx + w - x).abs() <= 4.0).map(|(c, _, w)| (c, w))
    }

    fn on_down(&mut self, x: f32, y: f32, double: bool) {
        use inspect::Hit;
        let l = self.lay();
        self.tip = None;
        let found = self.ui.hit_box_at(x, y);
        let hit = found.map(|f| f.1);
        let open = self.pop.as_ref().map(|p| p.kind);
        if open.is_some() {
            if let Some(Hit::Pop(part)) = hit {
                return pop::click(self, part);
            }
            // a click elsewhere closes the list; on its own button it does no more than that
            let opener = match hit {
                Some(Hit::Cmd(id)) => pop::opened_by(self, id),
                Some(Hit::Filter(c)) => open == Some(pop::Kind::Filter(c)),
                _ => false,
            };
            pop::close(self, true);
            if opener {
                return;
            }
        }
        // what never ends the typing in a cell by itself: commands decide that in `command`
        match (hit, found) {
            (Some(Hit::Shield), _) => return,
            (Some(Hit::Cmd(id)), Some((bounds, _))) => {
                self.anchor = Some(bounds);
                return post_command(self.hwnd, id);
            }
            (Some(Hit::Ribbon(tab)), Some((bounds, _))) => return self.pick_tab(tab, bounds, double),
            (Some(Hit::Name), _) => return self.edit_name(),
            (Some(Hit::Bar), _) => return self.edit_in_bar(Some(x)),
            (Some(Hit::Scroll { vertical }), _) => return self.press_scroll(vertical, x, y),
            (Some(Hit::Suggest(_)), _) => {
                inspect::on_down(self, x, y, double);
                return;
            }
            _ => {}
        }
        // a click on a cell while a formula waits for a reference puts the reference in
        let in_cells = x >= l.cells_x && x < l.cells_x + l.cells_w && y >= l.cells_y && y < l.cells_y + l.cells_h;
        if self.mode != Mode::Ready && in_cells && !double {
            if let Some(at) = self.view.hit(x - l.cells_x, y - l.cells_y, l.cells_w, l.cells_h) {
                if extra::click_ref(self, at, key_down(VK_SHIFT)) {
                    self.suggest = None;
                    self.drag = Drag::Point;
                    unsafe { SetCapture(self.hwnd) };
                    self.place_editor();
                    self.invalidate();
                    return;
                }
            }
        }
        if self.mode != Mode::Ready && !self.commit() {
            return;
        }
        self.focus(self.editor);
        if let (Some(Hit::Filter(col)), Some((bounds, _))) = (hit, found) {
            return self.post_filter(col, bounds);
        }
        if let Some(Hit::SheetTab(i)) = hit {
            self.view.select_sheet(i);
            self.chart_sel = None;
            self.refresh(false);
            if double {
                post_command(self.hwnd, ID_RENAME_SHEET);
            } else {
                self.drag = Drag::SheetTab { i, x0: x, x };
                unsafe { SetCapture(self.hwnd) };
            }
            return;
        }
        if inspect::on_down(self, x, y, double) {
            return;
        }
        let shift = key_down(VK_SHIFT);
        if y < l.top || y >= l.grid_bottom || x >= l.cells_x + l.cells_w {
            return;
        }
        let in_col_hdr = y < l.cells_y;
        let in_row_hdr = x < l.cells_x;
        // BI slicer cards float above charts and cells; hit-test them first to match paint Z-order
        if !in_col_hdr && !in_row_hdr && self.mode == Mode::Ready && !double {
            if let Some(si) = packages_ui::slicer_hit(self, x, y) {
                unsafe {
                    let _ = PostMessageW(self.hwnd, WM_APP_SLICER, WPARAM(si), LPARAM(0));
                }
                return;
            }
        }
        // charts float over the cells
        if !in_col_hdr && !in_row_hdr {
            if let Some((i, resize)) = self.chart_at(x, y) {
                self.chart_sel = Some(i);
                if double {
                    post_command(self.hwnd, ID_CHART_EDIT);
                    return;
                }
                self.drag = Drag::Chart { i, resize, x0: x, y0: y };
                self.drag_delta = (0.0, 0.0);
                unsafe { SetCapture(self.hwnd) };
                self.invalidate();
                return;
            }
        }
        if self.chart_sel.take().is_some() {
            self.invalidate();
        }
        if in_col_hdr && in_row_hdr {
            self.view.select_all();
            self.refresh(false);
            return;
        }
        if in_col_hdr {
            if let Some((col, w)) = self.col_border(x) {
                if double {
                    self.autofit(col);
                } else {
                    self.drag = Drag::ColWidth { col, x0: x, w0: w };
                    unsafe { SetCapture(self.hwnd) };
                }
                return;
            }
            if let Some(at) = self.view.hit(x - l.cells_x, 0.0, l.cells_w, l.cells_h) {
                let top = self.view.top;
                if shift {
                    self.view.set_cursor(CellCoord::new(MAX_ROWS - 1, at.col), true);
                } else {
                    self.view.select(CellCoord::new(0, at.col), CellCoord::new(MAX_ROWS - 1, at.col));
                }
                self.view.top = top;
                self.drag = Drag::Cols;
                unsafe { SetCapture(self.hwnd) };
                self.refresh(false);
            }
            return;
        }
        if in_row_hdr {
            if let Some((row, h)) = self.row_border(y) {
                if double {
                    let r = self.autofit_rows(row, row);
                    self.done(r, "");
                } else {
                    self.drag = Drag::RowHeight { row, y0: y, h0: h };
                    unsafe { SetCapture(self.hwnd) };
                }
                return;
            }
            if let Some(at) = self.view.hit(0.0, y - l.cells_y, l.cells_w, l.cells_h) {
                let left = self.view.left;
                if shift {
                    self.view.set_cursor(CellCoord::new(at.row, MAX_COLS - 1), true);
                } else {
                    self.view.select(CellCoord::new(at.row, 0), CellCoord::new(at.row, MAX_COLS - 1));
                }
                self.view.left = left;
                self.drag = Drag::Rows;
                unsafe { SetCapture(self.hwnd) };
                self.refresh(false);
            }
            return;
        }
        if self.on_fill_handle(x, y) {
            if double {
                return self.fill_to_neighbour();
            }
            self.drag = Drag::Fill { src: self.view.selection() };
            self.fill_to = None;
            unsafe { SetCapture(self.hwnd) };
            return;
        }
        // the list button beside the active cell
        if let Some((ax, ay, aw, ah)) = self.cell_rect(self.view.cursor) {
            if self.view.list_choices(self.view.cursor).is_some()
                && x >= ax + aw
                && x < ax + aw + paint::CELL_BUTTON_W + 1.0
                && y >= ay
                && y < ay + ah.min(22.0)
            {
                post_command(self.hwnd, ID_LIST_PICK);
                return;
            }
        }
        if let Some(at) = self.view.hit(x - l.cells_x, y - l.cells_y, l.cells_w, l.cells_h) {
            // a filter button on the title row
            if self.filter_button(at) {
                if let Some((cx, _, cw, _)) = self.cell_rect(at) {
                    if x >= cx + cw - paint::CELL_BUTTON_W - 3.0 {
                        if open == Some(pop::Kind::Filter(at.col)) {
                            return;
                        }
                        return self.open_filter_at(at);
                    }
                }
            }
            if double && (at == self.view.cursor || self.view.merge_at(at).is_some_and(|m| m.contains(self.view.cursor))) {
                self.begin_edit(Mode::Edit, true);
                return;
            }
            self.view.set_cursor(at, shift);
            if key_down(VK_CONTROL) && self.view.look().links.contains_key(&self.view.cursor) {
                post_command(self.hwnd, ID_OPEN_LINK);
            }
            self.drag = Drag::Cells;
            unsafe { SetCapture(self.hwnd) };
            self.refresh(true);
            self.show_cell_info();
        }
    }

    /// Opens the filter of a column under its button.
    fn post_filter(&mut self, col: u32, button: [f32; 4]) {
        self.anchor = Some(button);
        unsafe {
            let _ = PostMessageW(self.hwnd, WM_APP_FILTER, WPARAM(col as usize), LPARAM(0));
        }
    }

    /// Opens the filter of a cell's column, wherever its button is.
    fn open_filter_at(&mut self, at: CellCoord) {
        let in_header = self.ui.hits.borrow().iter().find(|h| h.1 == inspect::Hit::Filter(at.col)).map(|h| h.0);
        let left = self.lay().cells_x;
        let in_cell = || self.cell_rect(at).map(|r| [(r.0 + r.2 - paint::CELL_BUTTON_W - 2.0).max(left), r.1, r.0 + r.2, r.1 + r.3]);
        if let Some(b) = in_header.or_else(in_cell) {
            self.post_filter(at.col, b);
        }
    }

    /// A click on a tab of the ribbon. A double click folds the ribbon; on a folded one a tab opens
    /// everything it has as a menu.
    fn pick_tab(&mut self, tab: ribbon::Tab, bounds: [f32; 4], double: bool) {
        let again = self.tab == tab;
        self.tab = tab;
        self.start = None;
        if self.settings.ribbon_folded {
            self.anchor = Some(bounds);
            post_command(self.hwnd, ID_TAB_MENU);
        } else if double && again {
            post_command(self.hwnd, ID_RIBBON);
        }
        self.place_fields();
        self.invalidate();
    }

    /// A double click on the fill handle: fills down as far as the column beside goes.
    fn fill_to_neighbour(&mut self) {
        let src = self.view.selection();
        match self.view.fill_extent() {
            Some(dst) => {
                let r = self.view.fill(src, dst);
                if r.is_ok() {
                    self.set_tag(assist::TagKind::Fill { src, dst });
                    self.view.select(CellCoord::new(dst.r0, dst.c0), CellCoord::new(dst.r1, dst.c1));
                }
                let msg = format!("{}행까지 채웠습니다", dst.r1 + 1);
                self.done(r, &msg);
            }
            None => self.say("옆 열에 이어진 데이터가 없어 채우지 않았습니다", false),
        }
    }

    /// A note or link of the active cell in the status bar.
    fn show_cell_info(&mut self) {
        let at = self.view.cursor;
        let look = self.view.look();
        let msg = if let Some(n) = look.notes.get(&at) {
            Some(format!("메모: {n}"))
        } else {
            look.links.get(&at).map(|u| format!("링크: {u}  (Ctrl+클릭으로 열기)"))
        };
        if let Some(m) = msg {
            self.say(m, false);
        }
    }

    fn on_move(&mut self, x: f32, y: f32) {
        let l = self.lay();
        match self.drag {
            Drag::None => {
                self.hover_at(x, y);
            }
            Drag::Scroll { .. } => self.drag_scroll(x, y),
            Drag::SheetTab { i, x0, .. } => {
                self.drag = Drag::SheetTab { i, x0, x };
                self.invalidate();
            }
            Drag::ColWidth { col, x0, w0 } => {
                self.view.set_col_w(col, (w0 + x - x0).max(8.0));
                self.update_title();
                self.place_editor();
                self.invalidate();
            }
            Drag::RowHeight { row, y0, h0 } => {
                self.view.set_row_h(row, (h0 + y - y0).max(4.0));
                self.update_title();
                self.place_editor();
                self.invalidate();
            }
            Drag::Chart { x0, y0, .. } => {
                self.drag_delta = (x - x0, y - y0);
                self.invalidate();
            }
            Drag::Panel => inspect::drag_divider(self, x),
            Drag::Point => {
                let cx = (x - l.cells_x).clamp(0.0, l.cells_w - 1.0);
                let cy = (y - l.cells_y).clamp(0.0, l.cells_h - 1.0);
                if let Some(at) = self.view.hit(cx, cy, l.cells_w, l.cells_h) {
                    if self.point.as_ref().is_some_and(|p| p.end() != at) && extra::click_ref(self, at, true) {
                        self.place_editor();
                        self.invalidate();
                    }
                }
            }
            Drag::Fill { src } => {
                let cx = (x - l.cells_x).clamp(0.0, l.cells_w - 1.0);
                let cy = (y - l.cells_y).clamp(0.0, l.cells_h - 1.0);
                if let Some(at) = self.view.hit(cx, cy, l.cells_w, l.cells_h) {
                    let down = at.row.saturating_sub(src.r1) as i64 - src.r0.saturating_sub(at.row) as i64;
                    let right = at.col.saturating_sub(src.c1) as i64 - src.c0.saturating_sub(at.col) as i64;
                    let t = if down.abs() >= right.abs() {
                        Rect { r0: src.r0.min(at.row), r1: src.r1.max(at.row), ..src }
                    } else {
                        Rect { c0: src.c0.min(at.col), c1: src.c1.max(at.col), ..src }
                    };
                    let t = (t != src).then_some(t);
                    if t != self.fill_to {
                        self.fill_to = t;
                        self.invalidate();
                    }
                }
            }
            Drag::Cells | Drag::Rows | Drag::Cols => {
                // scroll when the pointer leaves the cell area
                let (mut dr, mut dc) = (0, 0);
                if y > l.cells_y + l.cells_h {
                    dr = 1;
                } else if y < l.cells_y && self.drag != Drag::Cols {
                    dr = -1;
                }
                if x > l.cells_x + l.cells_w {
                    dc = 1;
                } else if x < l.cells_x && self.drag != Drag::Rows {
                    dc = -1;
                }
                if dr != 0 || dc != 0 {
                    self.view.scroll_by(dr, dc);
                }
                let cx = (x - l.cells_x).clamp(0.0, l.cells_w - 1.0);
                let cy = (y - l.cells_y).clamp(0.0, l.cells_h - 1.0);
                if let Some(at) = self.view.hit(cx, cy, l.cells_w, l.cells_h) {
                    let to = match self.drag {
                        Drag::Rows => CellCoord::new(at.row, MAX_COLS - 1),
                        Drag::Cols => CellCoord::new(MAX_ROWS - 1, at.col),
                        _ => at,
                    };
                    if to != self.view.corner {
                        let (top, left) = (self.view.top, self.view.left);
                        self.view.set_cursor(to, true);
                        if self.drag != Drag::Cells {
                            (self.view.top, self.view.left) = (top, left);
                        }
                        self.refresh(self.drag == Drag::Cells);
                    }
                }
                if dr != 0 || dc != 0 {
                    self.refresh(false);
                }
            }
        }
    }

    fn on_up(&mut self, x: f32, y: f32) {
        let target = self.tab_target();
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        if drag == Drag::None {
            return;
        }
        unsafe {
            let _ = ReleaseCapture();
        }
        match drag {
            Drag::Fill { src } => {
                if let Some(dst) = self.fill_to.take() {
                    let r = self.view.fill(src, dst);
                    if r.is_ok() {
                        self.set_tag(assist::TagKind::Fill { src, dst });
                    }
                    self.done(r, "");
                } else {
                    self.invalidate();
                }
            }
            Drag::Cells if self.painter.is_some() => {
                let f = self.painter.take().unwrap_or_default();
                let r = self.view.apply_formats(&f);
                let msg = r.as_ref().map(|n| format!("서식을 셀 {n}개에 붙였습니다")).unwrap_or_default();
                self.done(r, &msg);
            }
            Drag::Panel => {
                self.settings.inspector_ratio = self.ui.ratio;
                self.layout();
                self.invalidate();
            }
            Drag::Chart { i, resize, x0, y0 } => {
                let (dx, dy) = (x - x0, y - y0);
                self.drag_delta = (0.0, 0.0);
                if dx.abs() < 2.0 && dy.abs() < 2.0 {
                    self.invalidate();
                    return;
                }
                let z = self.view.zoom;
                let r = if resize {
                    let Some(ch) = self.view.look().charts.get(i) else { return };
                    let (w, h) = (((ch.width as f32 * z + dx) / z).max(120.0) as u32, ((ch.height as f32 * z + dy) / z).max(90.0) as u32);
                    self.view.update_chart(i, "Resize chart", |c| (c.width, c.height) = (w, h))
                } else {
                    let l = self.lay();
                    let Some((cx, cy, _, _)) = self.chart_rect(i) else { return };
                    let (nx, ny) = (cx + dx - l.cells_x, cy + dy - l.cells_y);
                    match self.view.hit(nx.clamp(0.0, l.cells_w - 1.0), ny.clamp(0.0, l.cells_h - 1.0), l.cells_w, l.cells_h) {
                        Some(at) => self.view.update_chart(i, "Move chart", |c| c.anchor = at),
                        None => Ok(()),
                    }
                };
                self.done(r, "");
            }
            Drag::RowHeight { .. } | Drag::ColWidth { .. } => self.refresh(false),
            Drag::SheetTab { i, .. } => {
                if let Some((to, _)) = target {
                    let r = self.view.move_sheet(i, to);
                    self.done(r, "");
                } else {
                    self.invalidate();
                }
            }
            Drag::Scroll { .. } => self.invalidate(),
            _ => {}
        }
    }

    fn on_wheel(&mut self, x: f32, y: f32, delta: i32) {
        self.hover_end();
        if self.pop.is_some() {
            return pop::wheel(self, delta);
        }
        if self.start.is_some() {
            return;
        }
        if inspect::on_wheel(self, x, y, delta) {
            return;
        }
        let steps = delta as f32 / 120.0;
        if key_down(VK_CONTROL) {
            let tenths = self.turns[2].lines(steps);
            if tenths != 0 {
                self.set_zoom(self.view.zoom + tenths as f32 * 0.1);
            }
            return;
        }
        self.wheel_lines(!key_down(VK_SHIFT), -steps * 3.0);
    }

    fn wheel_lines(&mut self, vertical: bool, lines: f32) {
        let n = self.turns[usize::from(!vertical)].lines(lines);
        self.scroll(vertical, n);
    }

    /// Right-click: selects what is under the pointer and says which menu to show.
    fn on_right(&mut self, x: f32, y: f32) -> Option<Ctx> {
        let l = self.lay();
        self.tip = None;
        pop::close(self, true);
        if self.start.is_some() || (self.mode != Mode::Ready && !self.commit()) {
            return None;
        }
        if let Some(inspect::Hit::SheetTab(i)) = self.ui.hit_at(x, y) {
            self.view.select_sheet(i);
            self.chart_sel = None;
            self.refresh(false);
            let v = &self.view;
            let others = v.wb.sheets().iter().enumerate().any(|(i, s)| i != v.sheet && s.look.page.hidden());
            return Some(Ctx::Tab { can_delete: v.wb.sheets().len() > 1, hidden: v.look().page.hidden(), others_hidden: others });
        }
        if y < l.top || y >= l.grid_bottom || x >= l.cells_x + l.cells_w {
            return None;
        }
        let (in_col_hdr, in_row_hdr) = (y < l.cells_y, x < l.cells_x);
        if !in_col_hdr && !in_row_hdr {
            if let Some((i, _)) = self.chart_at(x, y) {
                self.chart_sel = Some(i);
                self.invalidate();
                let ch = &self.view.look().charts[i];
                return Some(Ctx::Chart { legend: ch.legend, grid: ch.grid, labels: ch.labels });
            }
        }
        self.chart_sel = None;
        let sel = self.view.selection();
        if in_col_hdr && !in_row_hdr {
            let at = self.view.hit(x - l.cells_x, 0.0, l.cells_w, l.cells_h)?;
            if !(sel.c0..=sel.c1).contains(&at.col) || sel.rows() < MAX_ROWS {
                let top = self.view.top;
                self.view.select(CellCoord::new(0, at.col), CellCoord::new(MAX_ROWS - 1, at.col));
                self.view.top = top;
            }
            self.refresh(false);
            return Some(Ctx::Cols);
        }
        if in_row_hdr && !in_col_hdr {
            let at = self.view.hit(0.0, y - l.cells_y, l.cells_w, l.cells_h)?;
            if !(sel.r0..=sel.r1).contains(&at.row) || sel.cols() < MAX_COLS {
                let left = self.view.left;
                self.view.select(CellCoord::new(at.row, 0), CellCoord::new(at.row, MAX_COLS - 1));
                self.view.left = left;
            }
            self.refresh(false);
            return Some(Ctx::Rows);
        }
        let at = self.view.hit(x - l.cells_x, y - l.cells_y, l.cells_w, l.cells_h)?;
        if !sel.contains(at) {
            self.view.set_cursor(at, false);
            self.refresh(false);
        }
        Some(self.cell_context())
    }

    /// What the context menu of the active cell offers.
    fn cell_context(&self) -> Ctx {
        let c = self.view.cursor;
        let look = self.view.look();
        Ctx::Cell { note: look.notes.contains_key(&c), link: look.links.contains_key(&c), list: self.view.list_choices(c).is_some() }
    }

    fn set_zoom(&mut self, z: f32) {
        self.view.zoom = (z * 10.0).round().clamp(5.0, 30.0) / 10.0;
        let _ = self.gfx.make_formats(self.view.zoom);
        self.make_font();
        self.refresh(true);
        self.say(format!("확대/축소 {}%", (self.view.zoom * 100.0).round()), false);
    }

    /// Measure populated cells at 100% so the stored height is zoom-independent.
    fn autofit_rows(&mut self, first: u64, last: u64) -> Result<(), String> {
        let v = &self.view;
        let mut heights = std::collections::BTreeMap::<u64, u32>::new();
        for (at, _) in v.sheet().cells().filter(|(at, _)| (first..=last).contains(&at.row)) {
            if v.col_hidden(at.col) {
                continue;
            }
            let st = v.style(*at);
            let text = v.shown(*at).0;
            if text.is_empty() {
                continue;
            }
            let mut width = v.col_w(at.col);
            if let Some(m) = v.merge_at(*at) {
                if m.start() != *at || m.r0 != m.r1 {
                    continue;
                }
                width = (m.c0..=m.c1.min(MAX_COLS - 1)).map(|c| v.col_w(c)).sum();
            }
            let size = if st.font_tenths > 0 { st.font_tenths as f32 / 10.0 * 4.0 / 3.0 } else { 13.0 };
            let spec = gfx::TextSpec { family: &st.font_name, size, bold: st.bold, italic: st.italic, underline: st.underline, align: 0, wrap: st.wrap };
            let padding = if self.filter_button(*at) { paint::CELL_BUTTON_W + 6.0 } else { 8.0 };
            let h = (self.gfx.text_height(&text, &spec, width / v.zoom - padding) + 5.0).ceil().min(2000.0) as u32;
            if h > crate::model::ROW_H as u32 {
                let entry = heights.entry(at.row).or_default();
                *entry = (*entry).max(h);
            }
        }
        self.view.change_look("Autofit row height", |look| {
            look.row_heights.retain(|r, _| !(first..=last).contains(r));
            look.row_heights.extend(heights);
            Ok(())
        })
    }

    /// Fits a column to the widest value among its first 5,000 used rows.
    fn autofit(&mut self, col: u32) {
        let (rows, _) = self.view.sheet().used_size();
        let mut w: f32 = 40.0;
        let icons = self.view.look().cond_rules.iter().any(|r| r.icons.is_some() && (r.area.c0..=r.area.c1).contains(&col));
        for r in 0..rows.min(5000) {
            let at = CellCoord::new(r, col);
            let (text, _) = self.view.shown(at);
            if !text.is_empty() {
                let st = self.view.style(at);
                let beside = (st.indent as f32 * paint::INDENT + if icons { 17.0 } else { 0.0 }) * self.view.zoom;
                let wd = if st.font_name.is_empty() && st.font_tenths == 0 && !st.bold && !st.italic {
                    self.gfx.measure(&text, Font::CellLeft)
                } else {
                    let size = if st.font_tenths > 0 { st.font_tenths as f32 / 10.0 * 4.0 / 3.0 } else { 13.0 } * self.view.zoom;
                    let spec = gfx::TextSpec { family: &st.font_name, size, bold: st.bold, italic: st.italic, underline: false, align: 0, wrap: false };
                    self.gfx.measure_styled(&text, &spec)
                };
                let pad = if self.filter_button(at) { paint::CELL_BUTTON_W + 10.0 } else { 14.0 };
                w = w.max(wd + pad + beside);
            }
        }
        self.view.set_col_w(col, w.min(800.0 * self.view.zoom));
        self.refresh(false);
    }

    // ---- commands that need no dialog ----------------------------------------------------------

    fn set_theme(&mut self, dark: bool) {
        self.settings.dark = dark;
        self.pal = theme::palette(dark);
        theme::set(dark);
        theme::apply(self.hwnd);
        console::apply_theme();
        if !self.smoke {
            self.settings.save();
        }
        self.invalidate();
    }

    /// Runs a command that shows no dialog. Returns false for the dialog commands.
    fn command_inline(&mut self, id: usize) -> bool {
        let v = &mut self.view;
        let r: Result<(), String> = match id {
            ID_UNDO | ID_REDO => {
                if self.mode != Mode::Ready {
                    self.cancel_edit();
                }
                let r = if id == ID_UNDO { self.view.undo() } else { self.view.redo() };
                packages_ui::sync_bi_timer(self);
                match r {
                    Ok(Some(label)) => self.say(format!("{}: {label}", if id == ID_UNDO { "실행 취소" } else { "다시 실행" }), false),
                    Ok(None) => self.say(if id == ID_UNDO { "실행 취소할 작업이 없습니다" } else { "다시 실행할 작업이 없습니다" }, false),
                    Err(e) => self.say(e, true),
                }
                self.refresh(true);
                return true;
            }
            ID_COPY | ID_CUT => {
                self.tag = None;
                if let Err(e) = v.copy().and_then(|text| sys::clipboard_set(self.hwnd, &text)) {
                    self.say(e, true);
                } else if id == ID_CUT {
                    let r = self.view.clear_selection();
                    self.done(r, "");
                } else {
                    self.say(format!("{} 복사함", self.view.selection().label()), false);
                }
                return true;
            }
            ID_PASTE => {
                if let Some(text) = sys::clipboard_get(self.hwnd) {
                    let s = self.view.selection();
                    let own = self.view.clip_is_own(&text);
                    let r = self.view.paste(&text);
                    if r.is_ok() && own {
                        self.set_tag(assist::TagKind::Paste { at: CellCoord::new(s.r0, s.c0) });
                    }
                    self.done(r, "");
                    self.refresh(true);
                }
                return true;
            }
            ID_DELETE if self.chart_sel.is_some() => {
                let i = self.chart_sel.take().unwrap_or(0);
                v.remove_chart(i)
            }
            ID_DELETE => v.clear_selection().map(|_| ()),
            ID_CLEAR_ALL => v.clear_all().map(|_| ()),
            ID_SELECT_ALL => {
                v.select_all();
                Ok(())
            }
            ID_GOTO => {
                self.edit_name();
                return true;
            }
            ID_BAR_OK => {
                self.commit();
                return true;
            }
            ID_BAR_CANCEL => {
                self.cancel_edit();
                return true;
            }
            ID_SELECT_ROW | ID_SELECT_COL => {
                let s = v.selection();
                let (top, left) = (v.top, v.left);
                if id == ID_SELECT_ROW {
                    v.select(CellCoord::new(s.r0, 0), CellCoord::new(s.r1, MAX_COLS - 1));
                } else {
                    v.select(CellCoord::new(0, s.c0), CellCoord::new(MAX_ROWS - 1, s.c1));
                }
                (v.top, v.left) = (top, left);
                self.refresh(false);
                return true;
            }
            ID_TODAY | ID_NOW => {
                self.insert_now(id == ID_TODAY);
                return true;
            }
            _ if (ID_AUTOSUM_BASE..ID_AUTOSUM_BASE + AUTOSUM.len()).contains(&id) => {
                self.autosum(AUTOSUM[id - ID_AUTOSUM_BASE].0);
                return true;
            }
            ID_INSERT_MENU | ID_DELETE_MENU if v.selection().rows() == MAX_ROWS || v.selection().cols() == MAX_COLS => {
                match (id == ID_INSERT_MENU, v.selection().cols() == MAX_COLS) {
                    (true, true) => v.insert_rows(),
                    (true, false) => v.insert_cols(),
                    (false, true) => v.delete_rows(),
                    (false, false) => v.delete_cols(),
                }
            }
            ID_RIBBON => {
                self.settings.ribbon_folded = !self.settings.ribbon_folded;
                self.layout();
                self.refresh(false);
                return true;
            }
            _ if (ID_TAB_BASE..ID_TAB_BASE + ribbon::TABS.len()).contains(&id) => {
                self.tab = ribbon::TABS[id - ID_TAB_BASE].0;
                self.invalidate();
                return true;
            }
            ID_START => {
                start::toggle(self);
                return true;
            }
            start::ID_START_ON_OPEN => {
                self.settings.start_screen = !self.settings.start_screen;
                if !self.smoke {
                    self.settings.save();
                }
                self.invalidate();
                return true;
            }
            ID_SHOW_HISTORY | ID_GRAPH => {
                self.ui.inspector = true;
                self.ui.tab = if id == ID_GRAPH { inspect::Tab::Dag } else { inspect::Tab::History };
                self.ui.scroll.set(0.0);
                self.layout();
                self.refresh(false);
                if self.lay().panel_x >= self.lay().w {
                    self.say("창이 좁아 검사기를 보일 수 없습니다. 창을 넓혀 주세요", true);
                }
                return true;
            }
            // lists over the sheet
            ID_PALETTE => {
                pop::open(self, pop::Kind::Palette, id);
                return true;
            }
            ID_FUNCTIONS => {
                pop::open(self, pop::Kind::Functions, id);
                return true;
            }
            ID_NAME_LIST => {
                pop::open(self, pop::Kind::Names, id);
                return true;
            }
            ID_SHEET_LIST => {
                pop::open(self, pop::Kind::Sheets, id);
                return true;
            }
            ID_FONT_NAME => {
                pop::open(self, pop::Kind::Fonts, id);
                return true;
            }
            ID_FONT_SIZE => {
                pop::open(self, pop::Kind::Sizes, id);
                return true;
            }
            ID_FILL_COLOR | ID_FONT_COLOR => {
                pop::open(self, pop::Kind::Colors { fill: id == ID_FILL_COLOR }, id);
                return true;
            }
            ID_FILL_LAST | ID_FONT_LAST => {
                let fill = id == ID_FILL_LAST;
                pop::apply_color(self, fill, Some(if fill { self.last_fill } else { self.last_font }));
                return true;
            }
            // the search row
            ID_FIND | ID_REPLACE => {
                if self.find.is_some() && id == ID_REPLACE {
                    findbar::toggle_replace(self);
                } else {
                    findbar::open(self, id == ID_REPLACE);
                }
                return true;
            }
            findbar::ID_FIND_CLOSE => {
                findbar::close(self);
                return true;
            }
            findbar::ID_REPLACE_ONE => {
                findbar::replace_one(self);
                return true;
            }
            findbar::ID_REPLACE_ALL => {
                findbar::replace_all(self);
                return true;
            }
            ID_FIND_NEXT | ID_FIND_PREV if self.find.is_some() => {
                findbar::step(self, id == ID_FIND_PREV);
                return true;
            }
            ID_FIND_NEXT | ID_FIND_PREV if self.find_text.is_empty() => {
                findbar::open(self, false);
                return true;
            }
            ID_ZOOM_IN => {
                self.set_zoom(self.view.zoom + 0.1);
                return true;
            }
            ID_ZOOM_OUT => {
                self.set_zoom(self.view.zoom - 0.1);
                return true;
            }
            ID_ZOOM_100 => {
                self.set_zoom(1.0);
                return true;
            }
            ID_FREEZE => {
                let name = v.sheet_name();
                let at = v.cursor;
                if let Some(sh) = v.wb.sheet_mut(&name) {
                    if sh.frozen_rows > 0 || sh.frozen_cols > 0 {
                        sh.frozen_rows = 0;
                        sh.frozen_cols = 0;
                    } else {
                        sh.frozen_rows = at.row.min(50);
                        sh.frozen_cols = at.col.min(20);
                    }
                }
                v.modified = true;
                self.refresh(true);
                return true;
            }
            ID_DARK => {
                self.set_theme(!self.settings.dark);
                return true;
            }
            ID_AUTO_UPDATE => {
                self.settings.auto_update = !self.settings.auto_update;
                if !self.smoke {
                    self.settings.save();
                }
                self.say(
                    if self.settings.auto_update {
                        "시작할 때 업데이트를 확인합니다"
                    } else {
                        "시작할 때 업데이트를 확인하지 않습니다"
                    },
                    false,
                );
                return true;
            }
            ID_NEW_SHEET => v.add_sheet().map(|_| ()),
            ID_RECALC => {
                v.wb.restart_iterations();
                let n = v.wb.recalc();
                self.say(format!("수식 {n}개를 다시 계산했습니다"), false);
                self.refresh(false);
                return true;
            }
            // formatting
            ID_BOLD => v.toggle("Bold", |s| s.bold, |s, on| s.bold = on),
            ID_ITALIC => v.toggle("Italic", |s| s.italic, |s, on| s.italic = on),
            ID_UNDERLINE => v.toggle("Underline", |s| s.underline, |s, on| s.underline = on),
            ID_WRAP => v.toggle("Wrap text", |s| s.wrap, |s, on| s.wrap = on),
            ID_ALIGN_LEFT | ID_ALIGN_CENTER | ID_ALIGN_RIGHT | ID_ALIGN_GENERAL => {
                let a = match id {
                    ID_ALIGN_LEFT => HAlign::Left,
                    ID_ALIGN_CENTER => HAlign::Center,
                    ID_ALIGN_RIGHT => HAlign::Right,
                    _ => HAlign::General,
                };
                // a second click on the same alignment goes back to general
                let a = if a != HAlign::General && v.style(v.cursor).align == a { HAlign::General } else { a };
                v.format("Align", |s| s.align = a)
            }
            ID_INDENT_MORE => v.format("Indent", |s| {
                if s.align == HAlign::General {
                    s.align = HAlign::Left;
                }
                s.indent = (s.indent + 1).min(15);
            }),
            ID_INDENT_LESS => v.format("Indent", |s| s.indent = s.indent.saturating_sub(1)),
            ID_MERGE => {
                if v.merge_at(v.cursor).is_some() {
                    v.unmerge_selection().map(|_| ())
                } else {
                    v.merge_selection()
                }
            }
            ID_UNMERGE => v.unmerge_selection().map(|_| ()),
            ID_NO_FILL => v.format("No fill", |s| s.fill_color = None),
            ID_AUTO_FONT_COLOR => v.format("Automatic font colour", |s| s.font_color = None),
            _ if (ID_BORDER_BASE..ID_BORDER_BASE + BORDER_KINDS.len()).contains(&id) => v.set_borders(BORDER_KINDS[id - ID_BORDER_BASE].0),
            _ if (ID_NUMFMT_BASE..ID_NUMFMT_BASE + NUMBER_FORMATS.len()).contains(&id) => {
                let f = NUMBER_FORMATS[id - ID_NUMFMT_BASE].1;
                v.format("Number format", |s| s.num_format = f.to_string())
            }
            ID_DEC_MORE | ID_DEC_LESS => v.step_decimals(id == ID_DEC_MORE),
            ID_HIDE_ROWS | ID_UNHIDE_ROWS => v.set_rows_hidden(id == ID_HIDE_ROWS),
            ID_HIDE_COLS | ID_UNHIDE_COLS => v.set_cols_hidden(id == ID_HIDE_COLS),
            ID_AUTOFIT => {
                let sel = v.selection();
                for c in sel.c0..=sel.c1.min(sel.c0 + 200) {
                    self.autofit(c);
                }
                return true;
            }
            ID_CLEAR_FORMATS => v.clear_formats(),
            ID_COND_BAR => v.add_cond_rule(CondRule {
                kind: CondKind::DataBar,
                ..CondRule::highlight(v.selection().area(), "", CellStyle { fill_color: Some(0x638EC6), ..Default::default() })
            }),
            ID_COND_SCALE2 | ID_COND_SCALE3 => {
                let three = id == ID_COND_SCALE3;
                v.add_cond_rule(CondRule {
                    kind: CondKind::ColorScale,
                    low_color: if three { 0xF8696B } else { 0xFCFCFF },
                    mid_color: three.then_some(0xFFEB84),
                    ..CondRule::highlight(v.selection().area(), "", CellStyle { fill_color: Some(0x63BE7B), ..Default::default() })
                })
            }
            _ if (ID_COND_ICONS_BASE..ID_COND_ICONS_BASE + SETS.len()).contains(&id) => {
                v.add_cond_rule(CondRule::icons(v.selection().area(), IconRule::new(&SETS[id - ID_COND_ICONS_BASE])))
            }
            ID_COND_CLEAR => v.clear_cond_rules().map(|n| self.status = format!("규칙 {n}개를 지웠습니다")),
            // rows, columns, sheets
            ID_INSERT_ROWS => v.insert_rows(),
            ID_INSERT_COLS => v.insert_cols(),
            ID_DELETE_ROWS => v.delete_rows(),
            ID_DELETE_COLS => v.delete_cols(),
            ID_DELETE_SHEET => {
                let i = v.sheet;
                v.delete_sheet(i)
            }
            ID_HIDE_SHEET => {
                let hide = !v.look().page.hidden();
                let name = v.sheet_name();
                v.hide_sheet(hide).map(|_| {
                    self.status = if hide {
                        format!("'{name}' 시트를 숨겼습니다: 시트 목록(☰)이나 탭 메뉴에서 다시 볼 수 있습니다")
                    } else {
                        format!("'{name}' 시트를 표시했습니다")
                    };
                })
            }
            ID_SHOW_SHEETS => v
                .show_all_sheets()
                .map(|n| self.status = if n > 0 { format!("시트 {n}개를 표시했습니다") } else { "숨긴 시트가 없습니다".into() }),
            ID_SHEET_LEFT | ID_SHEET_RIGHT => {
                let i = v.sheet;
                let tabs = v.shown_sheets();
                let to = if id == ID_SHEET_LEFT { tabs.iter().rev().find(|t| **t < i) } else { tabs.iter().find(|t| **t > i) }.copied();
                match to {
                    Some(t) => v.move_sheet(i, t),
                    None => Ok(()),
                }
            }
            _ if (ID_CHART_BASE..ID_CHART_BASE + ChartKind::ALL.len()).contains(&id) => match v.add_chart(ChartKind::ALL[id - ID_CHART_BASE]) {
                Ok(i) => {
                    self.chart_sel = Some(i);
                    Ok(())
                }
                Err(e) => Err(e),
            },
            // data
            ID_SORT_ASC | ID_SORT_DESC => v.sort(id == ID_SORT_ASC).map(|_| ()),
            ID_FILTER => v.toggle_filter().map(|on| {
                let in_names = v.look().filter.as_ref().is_some_and(|f| f.names_as_titles);
                self.status = match (on, in_names) {
                    (true, true) => "필터를 켰습니다: 열 머리글의 ▾를 누르세요",
                    (true, false) => "필터를 켰습니다: 제목 칸의 ▾를 누르세요",
                    _ => "필터를 껐습니다",
                }
                .into();
            }),
            ID_FILTER_CLEAR => v.clear_filters(),
            ID_FILL_DOWN | ID_FILL_RIGHT => v.fill_down_right(id == ID_FILL_DOWN).map(|_| ()),
            ID_FIND_NEXT | ID_FIND_PREV => {
                match v.find(&self.find_text, id == ID_FIND_PREV) {
                    Some(at) => {
                        v.set_cursor(at, false);
                        self.status = String::new();
                    }
                    None => self.status = format!("'{}'을(를) 찾을 수 없습니다", self.find_text),
                }
                self.refresh(true);
                return true;
            }
            ID_TIDY => v.tidy().map(|res| {
                let derived =
                    if res.derived_columns.is_empty() { String::new() } else { format!(". 옮기지 않은 계산 열: {}", res.derived_columns.join(", ")) };
                self.status = format!(
                    "{} ({}행)과 {}을(를) 만들었습니다. 합계 {}{}{derived}",
                    res.tidy_sheet,
                    res.tidy_rows_written,
                    res.digest_sheet,
                    res.tidy_grand_total,
                    if !res.left_out_columns.is_empty() {
                        format!(" (빠진 열: {})", res.left_out_columns.join(", "))
                    } else if res.raw_subtotal_grand_total.is_none() {
                        " (비교할 합계 행 없음)".into()
                    } else if res.totals_match_exact {
                        " (보고서 합계와 일치)".to_string()
                    } else {
                        " (보고서 합계와 다름: 요약 시트를 확인하세요)".into()
                    }
                )
            }),
            ID_OPEN_LINK => {
                if let Some(url) = v.look().links.get(&v.cursor).cloned() {
                    if aegis_core::present::link_allowed(&url) {
                        if let Err(e) = sys::shell_open(self.hwnd, &url, "") {
                            self.say(e, true);
                        }
                    }
                }
                return true;
            }
            // charts
            ID_CHART_DELETE => match self.chart_sel.take() {
                Some(i) => v.remove_chart(i),
                None => Ok(()),
            },
            ID_CHART_LEGEND | ID_CHART_GRID | ID_CHART_LABELS | ID_CHART_SWITCH => match self.chart_sel {
                Some(i) => v.update_chart(i, "Chart option", |c| match id {
                    ID_CHART_LEGEND => c.legend = !c.legend,
                    ID_CHART_GRID => c.grid = !c.grid,
                    ID_CHART_LABELS => c.labels = !c.labels,
                    _ => {
                        c.switch_rc = !c.switch_rc;
                        // these are about the other direction
                        c.titles = None;
                        c.skip.clear();
                        c.colors.clear();
                    }
                }),
                None => Ok(()),
            },
            _ if (ID_CHART_KIND_BASE..ID_CHART_KIND_BASE + ChartKind::ALL.len()).contains(&id) => match self.chart_sel {
                Some(i) => v.update_chart(i, "Chart type", |c| c.kind = ChartKind::ALL[id - ID_CHART_KIND_BASE]),
                None => Ok(()),
            },
            _ => return false,
        };
        if id == ID_DELETE_SHEET {
            packages_ui::sync_bi_timer(self);
        }
        let ok = std::mem::take(&mut self.status);
        self.done(r, &ok);
        true
    }

    /// Back (`forward` false) or forward to a place visited before, like a web browser.
    pub(super) fn navigate(&mut self, forward: bool) {
        if self.mode != Mode::Ready {
            return;
        }
        // a jump made since the last refresh counts too
        self.view.note_place();
        let (verb, none) = if forward { ("앞으로", "앞으로 갈 곳이 없습니다") } else { ("뒤로", "뒤로 갈 곳이 없습니다") };
        match self.view.go(forward) {
            Some(label) => self.say(format!("{verb}: {label}"), false),
            None => self.say(none, false),
        }
        self.chart_sel = None;
        self.refresh(false);
    }

    /// Starts a formula with `text` in the active cell; the caret goes after `caret` characters.
    fn begin_formula(&mut self, text: &str, caret: usize) -> bool {
        let ok = self.mode != Mode::Ready || self.begin_edit(Mode::Enter, false);
        if ok {
            extra::set_editor_text(self, text, caret);
            self.focus_home();
        }
        ok
    }

    /// Σ: totals under a selected block, or a formula over the numbers beside the active cell
    /// that waits for Enter (a click or the arrow keys pick another range).
    fn autosum(&mut self, function: &str) {
        match self.view.autosum(function) {
            Ok(Some(formula)) => {
                let caret = formula.chars().count() - 1;
                if self.begin_formula(&formula, caret) {
                    extra::pick_argument(self, function);
                    self.say("Enter로 넣습니다. 다른 범위를 끌어 바꿀 수 있습니다", false);
                }
            }
            Ok(None) => {
                self.say("합계를 넣었습니다", false);
                self.refresh(false);
            }
            Err(e) => self.say(e, true),
        }
    }

    /// Today's date or the time now, as a value that stays as it is: no formula.
    fn insert_now(&mut self, date: bool) {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let text = if date { format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay) } else { format!("{:02}:{:02}", t.wHour, t.wMinute) };
        if self.mode == Mode::Ready {
            let r = self.view.set_input(self.view.cursor, &text);
            self.done(r, "");
        } else {
            let w = wide(&text);
            unsafe {
                SendMessageW(self.typing_in(), EM_REPLACESEL, WPARAM(1), LPARAM(w.as_ptr() as isize));
            }
            self.place_editor();
            self.invalidate();
        }
    }

    /// The files of File > Recent. Pictures and the self-test show made-up ones.
    fn recent_files(&self) -> Vec<String> {
        if self.smoke {
            ["2026년 예산.aegis", "지역별 매출.xlsx", "재고 관리.aegis", "실험 결과.csv"].iter().map(|n| format!("C:\\문서\\{n}")).collect()
        } else {
            settings::recent()
        }
    }

    fn goto(&mut self, text: &str) {
        let mut target = text.trim().to_string();
        let mut seen = BTreeSet::new();
        loop {
            let Some(name) = self.view.wb.names().find(|n| n.name.eq_ignore_ascii_case(&target)) else { break };
            if !seen.insert(name.name.clone()) {
                return self.say(format!("'{text}' 이름이 순환 참조를 포함합니다"), true);
            }
            target = name.formula.trim().to_string();
        }
        let (sheet, addr) = match target.rsplit_once('!') {
            Some((s, a)) => {
                let s = s.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')).unwrap_or(s).replace("''", "'");
                let Some(i) = self.view.wb.sheet_index(&s) else {
                    return self.say(format!("'{s}' 시트가 없습니다"), true);
                };
                (i, a)
            }
            None => (self.view.sheet, target.as_str()),
        };
        let (a, b) = addr.split_once(':').unwrap_or((addr, addr));
        let valid = |s: &str| CellCoord::from_a1(s).filter(|c| c.row < MAX_ROWS && c.col < MAX_COLS);
        let (Some(a), Some(b)) = (valid(a), valid(b)) else {
            return self.say(format!("'{text}'은(는) 유효한 셀 주소나 범위가 아닙니다 (A1~XFD1048576)"), true);
        };
        self.chart_sel = None;
        self.view.select_sheet(sheet);
        self.view.select(a, b);
        self.say("", false);
        self.refresh(true);
    }

    fn apply_packages(&mut self) {
        let extra: Vec<String> =
            self.view.wb.registry.packages().into_iter().filter(|p| p.starts_with("wasm:") || p.starts_with("proc:")).map(str::to_string).collect();
        let vis = Some(self.settings.packages.to_visible_set(extra));
        self.view.wb.registry.set_visible_packages(vis.clone());
        aegis_core::formula::registry::set_default_visible_packages(vis);
        self.view.forget_painted();
        self.invalidate();
    }

    fn open_workbook(&mut self, mut wb: Workbook, ks: KeyStore, path: Option<PathBuf>) {
        let extra: Vec<String> = wb.registry.packages().into_iter().filter(|p| p.starts_with("wasm:") || p.starts_with("proc:")).map(str::to_string).collect();
        wb.registry.set_visible_packages(Some(self.settings.packages.to_visible_set(extra)));
        let zoom = self.view.zoom;
        self.view = View::new(wb);
        self.view.zoom = zoom;
        self.view.path = path;
        self.ks = ks;
        self.mode = Mode::Ready;
        self.chart_sel = None;
        self.fill_to = None;
        self.bar_editing = false;
        self.suggest = None;
        self.point = None;
        self.painter = None;
        self.tag = None;
        self.status.clear();
        self.status_err = false;
        self.hover = None;
        self.tip = None;
        self.pop = None;
        self.start = None;
        // A new View can reuse the old sheet name. Drop all
        // document-specific results, hit targets and caches on replacement.
        let mut ui = inspect::Ui::new(self.ui.inspector, self.ui.ratio, self.ui.kpi);
        ui.profile = self.ui.profile;
        ui.xray = self.ui.xray;
        self.ui = ui;
        self.layout();
        self.drop_recovery();
        self.consoles.forget();
        console::reload(self);
        if let Some(cc) = aegis_bi::load_dashboard(&self.view.wb, &self.view.sheet_name())
            .and_then(|d| d.slicers.into_iter().find_map(|s| s.control_cell))
            .and_then(|a1| CellCoord::from_a1(&a1))
        {
            self.view.set_cursor(cc, false);
        }
        self.bi_schedule.clear();
        packages_ui::sync_bi_timer(self);
        self.refresh(false);
    }

    // ---- autosave ------------------------------------------------------------------------------

    /// Copies an unsaved workbook to the recovery folder (every few minutes).
    fn autosave(&mut self) {
        if self.smoke || !self.view.modified {
            return;
        }
        let cells: usize = self.view.wb.sheets().iter().map(|s| s.cells().count()).sum();
        if cells > settings::AUTOSAVE_MAX_CELLS {
            return;
        }
        let (copy, side) = settings::recovery_paths(std::process::id());
        let _ = std::fs::create_dir_all(settings::recovery_dir());
        if files::save(&self.view.wb, &self.ks, &copy, &self.view.sheet_name()).is_ok() {
            settings::write_recovery_note(&side, self.view.path.as_deref());
            self.recovery = Some((copy, side));
        }
    }

    fn drop_recovery(&mut self) {
        if let Some((c, s)) = self.recovery.take() {
            settings::remove_copy(&c, &s);
        }
    }
}

impl View {
    fn selection_label(&self) -> String {
        let sel = self.selection();
        if sel.cell_count() == 1 || self.merge_at(self.cursor).is_some_and(|m| Rect::from_area(m) == sel) {
            self.cursor.to_a1()
        } else if sel.r0 == 0 && sel.r1 == MAX_ROWS - 1 && sel.c0 == 0 && sel.c1 == MAX_COLS - 1 {
            "전체".into()
        } else {
            format!("{}R x {}C", sel.rows(), sel.cols())
        }
    }
}

/// Runs a command with the menus and dialogs it needs (without holding the app).
fn command(hwnd: HWND, id: usize) {
    run_command(hwnd, id);
    // the button that was clicked matters for this command only
    with(|a| a.anchor = None);
}

fn post_command(hwnd: HWND, id: usize) {
    unsafe {
        let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(id), LPARAM(0));
    }
}

// ---- commands with dialogs (run without holding the app) ------------------------------------------

/// One line of text from the user.
fn ask(hwnd: HWND, title: &str, label: &str, initial: &str) -> Option<String> {
    let (font, scale) = with(|a| (a.font, a.scale()))?;
    sys::prompt(hwnd, title, label, initial, false, font, scale)
}

fn report(hwnd: HWND, title: &str, text: &str) {
    if let Some((font, scale)) = with(|a| (a.font, a.scale())) {
        sys::show_text(hwnd, title, text, font, scale);
    }
}

/// Runs `f` on the app and shows its result in the status bar.
fn act(f: impl FnOnce(&mut App) -> Result<String, String>) {
    with(|a| {
        let r = f(a);
        match r {
            Ok(msg) => a.done(Ok(()), &msg),
            Err(e) => a.done::<()>(Err(e), ""),
        }
    });
}

/// Asks for the fields of a pivot table over the current region.
fn pivot_dialog(hwnd: HWND) {
    use aegis_packages::forms::{FormField, FormSpec};
    let Some((titles, font, scale)) = with(|a| (a.view.region_titles(), a.font, a.scale())) else { return };
    let text = |key: &str, label: &str, default: String| FormField::Text { key: key.into(), label: label.into(), default, password: false };
    let names: Vec<&str> = titles.iter().map(String::as_str).filter(|t| !t.is_empty()).collect();
    let spec = FormSpec {
        title: "피벗 테이블".into(),
        ok_label: "만들기".into(),
        fields: vec![
            FormField::Info { text: format!("표의 열: {}", names.join(", ").chars().take(300).collect::<String>()) },
            text("rows", "행 (여러 개는 쉼표로)", names.first().map_or(String::new(), |t| t.to_string())),
            text("cols", "열 (없어도 됩니다)", String::new()),
            text("values", "값 (예: 합계:매출, 평균:수량)", names.last().map_or(String::new(), |t| t.to_string())),
            text("filters", "필터 (예: 제품=사과)", String::new()),
            FormField::Check { key: "tabular".into(), label: "행 필드마다 열을 따로 두기".into(), default: false },
        ],
    };
    let Some(sub) = form::run_form_spec(hwnd, &spec, font, scale) else { return };
    act(|a| {
        let get = |k: &str| sub.str_of(k).unwrap_or("");
        let plan = aegis_core::pivot::PivotPlan {
            rows: get("rows"),
            cols: get("cols"),
            values: get("values"),
            filters: get("filters"),
            tabular: sub.bool_of("tabular").unwrap_or(false),
        };
        a.view.pivot_plan(plan).map(|name| format!("{name}에 피벗 테이블을 만들었습니다 (데이터 > 피벗 테이블 모두 새로 고침)"))
    });
}

/// Offers to save unsaved changes. False: the user cancelled.
fn confirm_discard(hwnd: HWND) -> bool {
    if with(App::commit) != Some(true) {
        return false;
    }
    let Some((modified, name)) =
        with(|a| (a.view.modified, a.view.path.as_ref().and_then(|p| p.file_name()).map_or("제목 없음".into(), |n| n.to_string_lossy().into_owned())))
    else {
        return false;
    };
    if !modified {
        return true;
    }
    match sys::message(hwnd, &format!("{name}의 변경 내용을 저장할까요?"), "AegisSheet", MB_YESNOCANCEL | MB_ICONQUESTION) {
        IDYES => save(hwnd, false),
        IDNO => true,
        _ => false,
    }
}

fn save(hwnd: HWND, ask_path: bool) -> bool {
    if with(App::commit) != Some(true) {
        return false;
    }
    let Some((path, sheet, multiple, encrypted)) =
        with(|a| (a.view.path.clone(), a.view.sheet_name(), a.view.wb.sheets().len() > 1, files::has_encrypted(&a.view.wb)))
    else {
        return false;
    };
    let path = match path {
        Some(p) if !ask_path && files::can_save_in_place(&p, multiple, encrypted) => p,
        p => {
            let initial = p.as_ref().map(|p| p.with_extension("aegis").to_string_lossy().into_owned());
            match sys::save_dialog(hwnd, initial.as_deref()) {
                Some(p) => p,
                None => return false,
            }
        }
    };
    // A CSV export cannot satisfy a pending save-before-close for a multi-sheet workbook.
    let partial = multiple && files::is_csv(&path);
    if partial
        && sys::message(
            hwnd,
            &format!("CSV에는 현재 시트 ‘{sheet}’만 내보냅니다. 다른 시트를 보존하려면 통합 문서를 따로 저장해야 합니다. 계속할까요?"),
            "CSV 내보내기",
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) != IDYES
    {
        return false;
    }
    // nor can a file without the values of the encrypted columns
    let hides = encrypted && !files::is_native(&path);
    if hides
        && sys::message(
            hwnd,
            "이 파일에는 암호화한 열의 값과 그 열을 읽는 수식의 결과가 들어가지 않습니다. 값을 보존하려면 .aegis로 저장해야 합니다. 계속할까요?",
            "암호화한 열 내보내기",
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) != IDYES
    {
        return false;
    }
    let partial = partial || hides;
    let pkg_mode = if !with(|a| a.smoke).unwrap_or(true)
        && matches!(path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str(), "xlsx" | "xlsm")
    {
        let Some((wb_clone, font, scale)) = with(|a| (a.view.wb.clone(), a.font, a.scale())) else { return false };
        match packages_ui::choose_xlsx_formula_mode(hwnd, &wb_clone, font, scale) {
            Some(m) => m,
            None => return false,
        }
    } else {
        aegis_io::xlsx::PackageFormulaExport::KeepFormula
    };
    let r = with(|a| {
        files::save_with_options(&a.view.wb, &a.ks, &path, &sheet, pkg_mode).map(|note| {
            if !partial {
                a.view.mark_saved(path.clone());
                a.drop_recovery();
            }
            if !a.smoke {
                settings::add_recent(&path);
            }
            let suffix = if files::is_native(&path) || partial { "" } else { " · 기록, 분기, 암호화는 .aegis에만 남습니다" };
            a.say(format!("{note}{suffix}  ·  {}", path.display()), false);
            a.update_title();
        })
    });
    match r {
        Some(Ok(())) => !partial,
        Some(Err(e)) => {
            sys::error(hwnd, &format!("{}을(를) 저장하지 못했습니다:\n{e}", path.display()));
            false
        }
        None => false,
    }
}

fn open_path(hwnd: HWND, path: &Path) {
    let mut ks = KeyStore::new();
    let smoke = with(|a| a.smoke).unwrap_or(true);
    let loaded = if files::is_csv(path) && !smoke {
        match screen::csv_options(hwnd, path) {
            Some((sheet, opts)) => files::load_csv(path, &sheet, &opts),
            None => return,
        }
    } else {
        files::load(path, &mut ks)
    };
    let database = files::is_database(path);
    let imported = database || files::is_csv(path) || path.extension().is_some_and(|e| ["xlsx", "xlsm"].iter().any(|x| e.eq_ignore_ascii_case(x)));
    match loaded {
        Ok((wb, notes)) => {
            with(|a| {
                // a database is imported into a new, unsaved workbook
                a.open_workbook(wb, ks, (!database).then(|| path.to_path_buf()));
                if database {
                    a.view.touch();
                    a.update_title();
                }
                a.ui.pii = None;
                if imported {
                    screen::check_pii(a);
                }
                if !a.smoke {
                    settings::add_recent(path);
                }
                let note = notes.first().cloned().unwrap_or_else(|| format!("{}을(를) 열었습니다", path.display()));
                a.say(note, false);
            });
        }
        Err(e) => sys::error(hwnd, &format!("{}을(를) 열지 못했습니다:\n{e}", path.display())),
    }
}

fn unlock(hwnd: HWND) {
    let Some((ids, font, scale)) = with(|a| (a.ks.metadata().keys().cloned().collect::<Vec<_>>(), a.font, a.scale())) else { return };
    if ids.is_empty() {
        sys::message(hwnd, "이 통합 문서에는 암호화된 열이 없습니다.", "AegisSheet", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let label = format!("키의 암호: {}", ids.join(", "));
    let Some(pass) = sys::prompt(hwnd, "암호화된 열 잠금 해제", &label, "", true, font, scale) else { return };
    let r = with(|a| {
        let mut opened = Vec::new();
        let mut last_err = String::new();
        for id in &ids {
            match a.ks.unlock(id, &pass) {
                Ok(()) => opened.push(id.clone()),
                Err(e) => last_err = e,
            }
        }
        if opened.is_empty() {
            return Err(last_err);
        }
        a.ks.reveal(&mut a.view.wb)?;
        a.view.wb.recalc();
        a.say(format!("잠금 해제한 키: {}", opened.join(", ")), false);
        a.refresh(false);
        Ok(())
    });
    if let Some(Err(e)) = r {
        sys::error(hwnd, &format!("잠금을 해제하지 못했습니다: {e}"));
    }
}

fn start_update_check(hwnd: HWND, download: bool, quiet: bool) {
    let Some(slot) = with(|a| {
        if !quiet {
            a.say(if download { "업데이트를 내려받는 중..." } else { "업데이트를 확인하는 중..." }, false);
        }
        a.update.clone()
    }) else {
        return;
    };
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let dir = settings::dir().join("updates");
        let r = updater::check(env!("CARGO_PKG_VERSION"), &dir, download, sys::is_installed_copy(), &sys::https_get);
        let msg = if download { UpdateMsg::Downloaded(r) } else { UpdateMsg::Checked(r, quiet) };
        if let Ok(mut s) = slot.lock() {
            *s = Some(msg);
        }
        unsafe {
            let _ = PostMessageW(HWND(target as _), WM_APP_UPDATE, WPARAM(0), LPARAM(0));
        }
    });
}

fn on_update_result(hwnd: HWND) {
    let Some(msg) = with(|a| a.update.lock().ok().and_then(|mut s| s.take())).flatten() else { return };
    match msg {
        UpdateMsg::Checked(Err(_), true) => {}
        UpdateMsg::Checked(Err(e), false) | UpdateMsg::Downloaded(Err(e)) => {
            with(|a| a.say(format!("업데이트 확인 실패: {e}"), true));
        }
        UpdateMsg::Checked(Ok(o), quiet) if !o.update_available => {
            if !quiet {
                with(|a| a.say(format!("AegisSheet {}은(는) 최신 버전입니다 (최신 릴리스 {})", env!("CARGO_PKG_VERSION"), o.latest), false));
            }
        }
        UpdateMsg::Checked(Ok(o), _) => {
            with(|a| a.say(format!("새 버전 {}이(가) 있습니다: {}", o.latest, o.html_url), false));
            let notes: String = o.notes.chars().take(600).collect();
            let q = format!(
                "AegisSheet {}이(가) 나왔습니다 (현재 {}).\n{}\n\n{notes}\n\n지금 내려받아 확인할까요?",
                o.latest,
                env!("CARGO_PKG_VERSION"),
                o.html_url
            );
            if sys::message(hwnd, &q, "업데이트", MB_YESNO | MB_ICONINFORMATION) == IDYES {
                start_update_check(hwnd, true, false);
            }
        }
        UpdateMsg::Downloaded(Ok(o)) => {
            let path = match updater::reverify(&o) {
                Ok(p) => p,
                Err(e) => {
                    with(|a| a.say(e, true));
                    return;
                }
            };
            with(|a| a.say(format!("{} 확인 완료 (SHA-256 {}...)", path.display(), &o.sha256[..12]), false));
            let what = if o.is_installer {
                "지금 설치할까요? 설치하는 동안 AegisSheet가 닫힙니다."
            } else {
                "내려받은 ZIP을 탐색기에서 보여 줄까요?"
            };
            if sys::message(hwnd, &format!("버전 {}을(를) 내려받았고 SHA-256을 확인했습니다.\n\n{what}", o.latest), "업데이트", MB_YESNO | MB_ICONINFORMATION)
                != IDYES
            {
                return;
            }
            let p = path.to_string_lossy().into_owned();
            let r = if o.is_installer {
                if !confirm_discard(hwnd) {
                    return;
                }
                sys::shell_open(hwnd, &p, "/SP- /SILENT /CLOSEAPPLICATIONS /AUTOUPDATE").map(|_| true)
            } else {
                sys::shell_open(hwnd, "explorer.exe", &format!("/select,\"{p}\"")).map(|_| false)
            };
            match r {
                Ok(true) => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                Ok(false) => {}
                Err(e) => sys::error(hwnd, &e),
            }
        }
    }
}

/// Copies an earlier window left in the recovery folder can be reopened.
fn offer_recovery(hwnd: HWND) {
    let alive = |pid: u32| unsafe {
        use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let mut code = 0u32;
                let running = GetExitCodeProcess(h, &mut code).is_ok() && code == 259;
                let _ = CloseHandle(h);
                running
            }
            Err(_) => false,
        }
    };
    for left in settings::leftovers_in(&settings::recovery_dir(), std::process::id(), &alive) {
        let orig = left.original.as_ref().map_or("(저장하지 않은 새 문서)".to_string(), |p| p.display().to_string());
        let q =
            format!("정상적으로 종료되지 않은 문서의 자동 저장 사본이 있습니다.\n\n원래 파일: {orig}\n\n복구해서 열까요? (아니요를 누르면 사본을 삭제합니다)");
        match sys::message(hwnd, &q, "문서 복구", MB_YESNOCANCEL | MB_ICONQUESTION) {
            IDYES => {
                let mut ks = KeyStore::new();
                match files::load(&left.copy, &mut ks) {
                    Ok((wb, _)) => {
                        with(|a| {
                            a.open_workbook(wb, ks, left.original.clone());
                            a.view.touch();
                            a.say("자동 저장 사본에서 복구했습니다. 저장하면 원래 파일에 씁니다.", false);
                            a.update_title();
                        });
                        settings::remove_copy(&left.copy, &left.side);
                        return;
                    }
                    Err(e) => sys::error(hwnd, &format!("복구하지 못했습니다: {e}")),
                }
            }
            IDNO => settings::remove_copy(&left.copy, &left.side),
            _ => {}
        }
    }
}

fn context_menu(hwnd: HWND, ctx: Ctx, at_pointer: bool) {
    let items = match ctx {
        Ctx::Cell { note, link, list } => cell_menu(note, link, list),
        Ctx::Rows => header_menu(true),
        Ctx::Cols => header_menu(false),
        Ctx::Tab { can_delete, hidden, others_hidden } => {
            let mut items = tab_menu(can_delete, hidden, others_hidden);
            let actions = with(|a| packages_ui::sheet_menu_items(a)).unwrap_or_default();
            if !actions.is_empty() {
                items.push(Item::Sep);
                items.extend(actions);
            }
            items
        }
        Ctx::Chart { legend, grid, labels } => chart_menu(legend, grid, labels),
    };
    let items = with(|a| decorate(a, items)).unwrap_or_default();
    let chosen = if at_pointer { popup_at_pointer(hwnd, &items) } else { popup_here(hwnd, &items) };
    if let Some(id) = chosen {
        command(hwnd, id);
    }
}

/// Picks a scenario branch name from a menu.
fn pick_scenario(hwnd: HWND, skip_active: bool) -> Option<String> {
    let (names, active) =
        with(|a| (a.view.wb.history.scenarios().map(|b| b.name.clone()).collect::<Vec<_>>(), a.view.wb.history.active_scenario().to_string()))?;
    let names: Vec<String> = names.into_iter().filter(|n| !(skip_active && *n == active)).collect();
    if names.is_empty() {
        sys::message(hwnd, "다른 시나리오가 없습니다. 검토 > 새 시나리오로 만드세요.", "시나리오", MB_OK | MB_ICONINFORMATION);
        return None;
    }
    let items: Vec<Item> = names.iter().enumerate().map(|(i, n)| Item::Check(ID_DYNAMIC_BASE + i, n.clone(), *n == active)).collect();
    let id = popup_here(hwnd, &items)?;
    names.get(id - ID_DYNAMIC_BASE).cloned()
}

fn conflict_choice(hwnd: HWND, n: usize) -> Option<aegis_core::history::MergeChoice> {
    let q = format!("충돌하는 셀이 {n}개 있습니다.\n\n예: 지금 값을 유지\n아니요: 가져오는 값을 사용\n취소: 병합하지 않음");
    match sys::message(hwnd, &q, "병합 충돌", MB_YESNOCANCEL | MB_ICONQUESTION) {
        IDYES => Some(aegis_core::history::MergeChoice::Ours),
        IDNO => Some(aegis_core::history::MergeChoice::Theirs),
        _ => None,
    }
}

/// Commands that leave the text being typed alone.
fn keeps_typing(id: usize) -> bool {
    matches!(
        id,
        ID_STATUS_DETAILS
            | ID_UNDO
            | ID_REDO
            | ID_ZOOM_IN
            | ID_ZOOM_OUT
            | ID_ZOOM_100
            | ID_DARK
            | ID_PALETTE
            | ID_FUNCTIONS
            | ID_BAR_OK
            | ID_BAR_CANCEL
            | ID_RIBBON
            | ID_TODAY
            | ID_NOW
    ) || (ID_TAB_BASE..ID_TAB_BASE + ribbon::TABS.len()).contains(&id)
}

fn run_command(hwnd: HWND, id: usize) {
    enum Next {
        Done,
        Menu(Vec<Item>),
        Cell(Ctx),
        Dialog,
    }
    let next = with(|a| {
        if a.start.is_some() && !start::keeps(id) {
            a.start = None;
            a.layout();
            a.invalidate();
        }
        if a.mode != Mode::Ready && !keeps_typing(id) && !a.commit() {
            return Next::Done;
        }
        if let Some(i) = id.checked_sub(ID_MENU_BASE).filter(|_| id < ID_TAB_BASE) {
            a.anchor = Some(frame::menu_anchor(a, i));
        }
        // whole rows or columns need no question which of them is meant
        if matches!(id, ID_INSERT_MENU | ID_DELETE_MENU) && a.command_inline(id) {
            return Next::Done;
        }
        if id == ID_CELL_MENU {
            return Next::Cell(a.cell_context());
        }
        if let Some(items) = menu_for(a, id) {
            return Next::Menu(items);
        }
        if a.command_inline(id) {
            Next::Done
        } else {
            Next::Dialog
        }
    });
    match next {
        Some(Next::Dialog) => {}
        Some(Next::Menu(items)) => {
            if let Some(chosen) = popup_here(hwnd, &items) {
                command(hwnd, chosen);
            }
            return;
        }
        Some(Next::Cell(ctx)) => return context_menu(hwnd, ctx, false),
        _ => return,
    }
    let cur = with(|a| (a.view.cursor, a.view.style(a.view.cursor), a.view.sheet_name())).map(|c| (c.0, c.1, c.2));
    let Some((at, style, sheet)) = cur else { return };
    if extra::command(hwnd, id, at) {
        return;
    }
    if packages_ui::command(hwnd, id) {
        return;
    }
    match id {
        ID_NEW => {
            if confirm_discard(hwnd) {
                with(|a| {
                    a.open_workbook(Workbook::new(), KeyStore::new(), None);
                    a.say("새 통합 문서", false);
                });
            }
        }
        ID_STEM => {
            if confirm_discard(hwnd) {
                with(|a| {
                    a.open_workbook(aegis_stem_fns::stem_template(), KeyStore::new(), None);
                    a.say("STEM 모델: 로트카-볼테라 포식자-피식자 (Control, Formula, Buffer, Dashboard)", false);
                });
            }
        }
        ID_OPEN => {
            if confirm_discard(hwnd) {
                if let Some(p) = sys::open_dialog(hwnd) {
                    open_path(hwnd, &p);
                }
            }
        }
        _ if (ID_RECENT_BASE..ID_RECENT_BASE + settings::MAX_RECENT).contains(&id) => {
            let Some(p) = with(|a| a.recent_files().get(id - ID_RECENT_BASE).map(PathBuf::from)).flatten() else { return };
            if !p.exists() {
                sys::message(hwnd, &format!("파일을 찾을 수 없습니다:\n{}", p.display()), "최근 문서", MB_OK | MB_ICONWARNING);
                return;
            }
            if confirm_discard(hwnd) {
                open_path(hwnd, &p);
            }
        }
        ID_SAVE | ID_SAVE_AS => {
            save(hwnd, id == ID_SAVE_AS);
        }
        ID_EXIT => unsafe {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        ID_UNLOCK => unlock(hwnd),
        ID_CHECK_UPDATE => start_update_check(hwnd, false, false),
        ID_ABOUT => {
            let text = format!(
                "AegisSheet {} (Rust)\n\n정확한 Decimal128 계산, 단위, STEM 도구(ODE, 몬테카를로, 최적화, 선형대수), 열 암호화와 감사 가능한 편집 기록을 갖춘 스프레드시트.\n\nMIT License",
                env!("CARGO_PKG_VERSION")
            );
            sys::message(hwnd, &text, "AegisSheet 정보", MB_OK | MB_ICONINFORMATION);
        }
        ID_XRAY_DETAILS => {
            if let Some(text) = with(|a| a.ui.xray_summary.borrow().join("\n")) {
                sys::message(hwnd, &text, "수식 X-Ray", MB_OK | MB_ICONINFORMATION);
            }
        }
        ID_STATUS_DETAILS => {
            if let Some((text, err)) = with(|a| (a.status.clone(), a.status_err)) {
                sys::message(hwnd, &text, "상태 메시지", MB_OK | if err { MB_ICONWARNING } else { MB_ICONINFORMATION });
            }
        }
        ID_STATS_MENU => {
            let Some(stats) = with(|a| a.stats()) else { return };
            let items: Vec<Item> = stats.iter().enumerate().map(|(i, (k, x))| cmd(ID_DYNAMIC_BASE + i, &format!("{k} 복사\t{x}"))).collect();
            if let Some((k, x)) = popup_here(hwnd, &items).and_then(|i| stats.get(i - ID_DYNAMIC_BASE)) {
                let r = sys::clipboard_set(hwnd, x);
                with(|a| match r {
                    Ok(()) => a.say(format!("{k} {x} 복사함"), false),
                    Err(e) => a.say(e, true),
                });
            }
        }
        // any colour, chosen in the Windows dialog
        ID_FILL_MORE | ID_FONT_MORE => {
            let fill = id == ID_FILL_MORE;
            let init = if fill { style.fill_color.unwrap_or(0xFFFF00) } else { style.font_color.unwrap_or(0) };
            if let Some(c) = sys::choose_color(hwnd, init) {
                with(|a| pop::apply_color(a, fill, Some(c)));
            }
        }
        ID_ITERATE => {
            let it = with(|a| a.view.wb.iteration()).unwrap_or_default();
            let shown = format!("{}, {}", it.count, it.delta);
            let label = format!("최대 횟수, 변화 한도 (예: 100, 0.001. 비우면 끕니다. 지금은 {})", if it.on { "켜짐" } else { "꺼짐" });
            if let Some(s) = ask(hwnd, "반복 계산 (순환 참조)", &label, &shown) {
                act(|a| a.view.set_iteration(&s));
            }
        }
        ID_NUMFMT_CUSTOM => {
            if let Some(f) = ask(hwnd, "사용자 지정 서식", "서식 (예: #,##0.00, 0.0%, yyyy-mm-dd, \"₩\"#,##0)", &style.num_format) {
                act(|a| a.view.format("Number format", |s| s.num_format = f.trim().to_string()).map(|_| String::new()));
            }
        }
        ID_ROW_HEIGHT => {
            let cur = with(|a| a.view.look().row_height(at.row)).unwrap_or(25);
            if let Some(s) = ask(hwnd, "행 높이", "높이 (픽셀, 2~2000)", &cur.to_string()) {
                act(|a| {
                    let h: f32 = s.trim().parse().map_err(|_| format!("'{s}'은(는) 숫자가 아닙니다"))?;
                    let sel = a.view.selection();
                    let z = a.view.zoom;
                    for r in sel.r0..=sel.r1.min(sel.r0 + 10_000) {
                        a.view.set_row_h(r, h * z);
                    }
                    Ok(String::new())
                });
            }
        }
        ID_COL_WIDTH => {
            let cur = with(|a| (a.view.col_w(at.col) / a.view.zoom).round()).unwrap_or(110.0);
            if let Some(s) = ask(hwnd, "열 너비", "너비 (픽셀, 8~2000)", &cur.to_string()) {
                act(|a| {
                    let w: f32 = s.trim().parse().map_err(|_| format!("'{s}'은(는) 숫자가 아닙니다"))?;
                    let sel = a.view.selection();
                    let z = a.view.zoom;
                    for c in sel.c0..=sel.c1.min(sel.c0 + 1000) {
                        a.view.set_col_w(c, w * z);
                    }
                    Ok(String::new())
                });
            }
        }
        ID_COND_GREATER | ID_COND_LESS | ID_COND_EQUAL | ID_COND_TEXT | ID_COND_FORMULA => {
            let (title, label) = match id {
                ID_COND_GREATER => ("보다 큼", "이 값보다 큰 셀을 강조"),
                ID_COND_LESS => ("보다 작음", "이 값보다 작은 셀을 강조"),
                ID_COND_EQUAL => ("같음", "이 값과 같은 셀을 강조"),
                ID_COND_TEXT => ("텍스트 포함", "이 텍스트를 포함한 셀을 강조"),
                _ => ("수식", "첫 셀 기준 수식 (예: =A1>B1)"),
            };
            if let Some(x) = ask(hwnd, title, label, if id == ID_COND_FORMULA { "=" } else { "" }) {
                let x = x.trim().to_string();
                if x.is_empty() {
                    return;
                }
                let crit = match id {
                    ID_COND_GREATER => format!(">{x}"),
                    ID_COND_LESS => format!("<{x}"),
                    ID_COND_EQUAL => x.clone(),
                    ID_COND_TEXT => format!("*{x}*"),
                    _ => x.clone(),
                };
                let look = CellStyle { fill_color: Some(0xFFC7CE), font_color: Some(0x9C0006), ..Default::default() };
                act(|a| {
                    let mut rule = CondRule::highlight(a.view.selection().area(), &crit, look);
                    if id == ID_COND_FORMULA {
                        rule.kind = CondKind::Formula;
                    }
                    a.view.add_cond_rule(rule).map(|_| String::new())
                });
            }
        }
        ID_PIVOT => pivot_dialog(hwnd),
        ID_NOTE => {
            let cur = with(|a| a.view.look().notes.get(&at).cloned().unwrap_or_default()).unwrap_or_default();
            if let Some(t) = ask(hwnd, "메모", &format!("{}의 메모 (비우면 삭제)", at.to_a1()), &cur) {
                act(|a| a.view.set_note(at, &t).map(|_| String::new()));
            }
        }
        ID_LINK => {
            let cur = with(|a| a.view.look().links.get(&at).cloned().unwrap_or_default()).unwrap_or_default();
            if let Some(t) =
                ask(hwnd, "링크", &format!("{}의 링크 (https://, mailto:; 비우면 삭제)", at.to_a1()), if cur.is_empty() { "https://" } else { &cur })
            {
                let t = if t.trim() == "https://" { String::new() } else { t };
                act(|a| a.view.set_link(at, &t).map(|_| String::new()));
            }
        }
        ID_RENAME_SHEET => {
            if let Some(n) = ask(hwnd, "시트 이름 바꾸기", "새 이름 (31자 이하, [ ] : * ? / \\ 제외)", &sheet) {
                act(|a| {
                    let i = a.view.sheet;
                    a.view.rename_sheet(i, &n)?;
                    packages_ui::sync_bi_timer(a);
                    Ok(String::new())
                });
            }
        }
        ID_VALIDATION => {
            let cur = with(|a| a.view.look().validation_at(at).map(|v| v.spec()).unwrap_or_default()).unwrap_or_default();
            if let Some(s) = ask(hwnd, "데이터 유효성 검사", "목록 a,b,c / 범위 1~100 / 정수 1~10 (비우면 해제)", &cur) {
                act(|a| a.view.set_validation(&s).map(|_| if s.trim().is_empty() { "유효성 검사를 해제했습니다".into() } else { String::new() }));
            }
        }
        ID_LIST_PICK => {
            let Some(choices) = with(|a| a.view.list_choices(at)).flatten() else {
                with(|a| {
                    if a.view.filter_opens_at(at) {
                        a.open_filter_at(at);
                    }
                });
                return;
            };
            let items: Vec<Item> = choices.iter().enumerate().map(|(i, c)| cmd(ID_DYNAMIC_BASE + i, &c.replace('&', "&&"))).collect();
            with(|a| a.anchor = None);
            let pick = popup_here(hwnd, &items);
            if let Some(c) = pick.and_then(|p| choices.get(p - ID_DYNAMIC_BASE)) {
                act(|a| a.view.set_input(at, c).map(|_| String::new()));
            }
        }
        ID_SQL => {
            let Some(q) = ask(hwnd, "SQL 쿼리", "SELECT ... FROM 시트이름 (결과는 새 시트에)", "SELECT * FROM ") else { return };
            let r = with(|a| {
                let r = a.view.run_sql(&q);
                a.refresh(false);
                r
            });
            match r {
                Some(Ok((target, res))) => report(hwnd, &format!("SQL 결과 → {target}"), &reports::sql_table(&res, 200)),
                Some(Err(e)) => sys::error(hwnd, &format!("쿼리 실패:\n{e}")),
                None => {}
            }
        }
        ID_BRIEF => match with(|a| reports::brief(&a.view.wb, &a.view.sheet_name())) {
            Some(Ok(t)) => report(hwnd, &format!("데이터 프로필 — {sheet}"), &t),
            Some(Err(e)) => sys::error(hwnd, &e),
            None => {}
        },
        ID_XRAY => match with(|a| reports::xray(&a.view.wb, &a.view.sheet_name(), a.view.cursor)) {
            Some(Ok(t)) => report(hwnd, &format!("수식 X-Ray — {sheet}!{}", at.to_a1()), &t),
            Some(Err(e)) => sys::error(hwnd, &e),
            None => {}
        },
        ID_NAMES => {
            if let Some(t) = with(|a| reports::names(&a.view.wb)) {
                report(hwnd, "이름 관리자", &t);
            }
        }
        ID_DEFINE_NAME => {
            let sel = with(|a| a.view.selection().label()).unwrap_or_default();
            let init = format!("이름={}!{}", sys_quote(&sheet), sel);
            if let Some(s) = ask(hwnd, "이름 정의", "이름=수식 (예: rate=0.05; 수식을 비우면 삭제)", &init) {
                let (n, f) = s.split_once('=').map(|(n, f)| (n.trim().to_string(), f.trim().to_string())).unwrap_or((s.trim().to_string(), String::new()));
                act(|a| {
                    a.view.define_name(&n, &f).map(|_| {
                        if f.is_empty() {
                            format!("이름 {n}을(를) 지웠습니다")
                        } else {
                            format!("이름 {n}을(를) 정의했습니다")
                        }
                    })
                });
            }
        }
        ID_SCENARIOS => {
            if let Some(t) = with(|a| reports::scenarios(&a.view.wb)) {
                report(hwnd, "시나리오", &t);
            }
        }
        ID_SCENARIO_NEW => {
            if let Some(n) = ask(hwnd, "새 시나리오", "이름 (영문, 숫자, _ - / .)", "") {
                act(|a| {
                    // a branch keeps ciphertext only: what was typed since the last save too
                    a.ks.seal(&mut a.view.wb)?;
                    a.view.wb.create_scenario(n.trim(), "")?;
                    a.view.forget_undo();
                    Ok(format!("시나리오 {}을(를) 만들었습니다 (지금 값에서 갈라짐)", n.trim()))
                });
            }
        }
        ID_SCENARIO_SWITCH => {
            if let Some(n) = pick_scenario(hwnd, false) {
                act(|a| {
                    a.ks.seal(&mut a.view.wb)?;
                    a.view.wb.checkout_scenario(&n)?;
                    a.ks.reveal(&mut a.view.wb)?;
                    a.view.wb.recalc();
                    a.view.forget_undo();
                    Ok(format!("시나리오 {n}(으)로 전환했습니다"))
                });
            }
        }
        ID_SCENARIO_MERGE => {
            let Some(src) = pick_scenario(hwnd, true) else { return };
            let author = with(|a| a.view.author.clone()).unwrap_or_default();
            let mut choice = None;
            loop {
                if let Some(Err(e)) = with(|a| a.ks.seal(&mut a.view.wb)) {
                    sys::error(hwnd, &format!("병합하지 못했습니다: {e}"));
                    break;
                }
                let Some(res) = with(|a| a.view.wb.merge_scenario(&src, &Default::default(), &author, choice)) else { return };
                if res.ok {
                    act(|a| {
                        a.ks.reveal(&mut a.view.wb)?;
                        a.view.wb.recalc();
                        a.view.forget_undo();
                        Ok(format!("{src}을(를) 병합했습니다: 자동 {}개, 충돌 해결 {}개", res.auto_merged, res.resolved_conflicts))
                    });
                    break;
                }
                if res.unresolved.is_empty() || choice.is_some() {
                    sys::error(hwnd, &format!("병합하지 못했습니다: {}", res.error));
                    break;
                }
                choice = conflict_choice(hwnd, res.unresolved.len());
                if choice.is_none() {
                    break;
                }
            }
        }
        ID_MERGE_FILES => {
            sys::message(
                hwnd,
                "3방향 병합: 먼저 공통 원본(base) .aegis 파일을, 이어서 가져올(theirs) .aegis 파일을 고르세요.",
                "통합 문서 병합",
                MB_OK | MB_ICONINFORMATION,
            );
            let Some(base_p) = sys::open_dialog(hwnd) else { return };
            let Some(theirs_p) = sys::open_dialog(hwnd) else { return };
            let load = |p: &Path| files::load(p, &mut KeyStore::new()).map(|r| r.0);
            let (base, theirs) = match (load(&base_p), load(&theirs_p)) {
                (Ok(b), Ok(t)) => (b, t),
                (Err(e), _) | (_, Err(e)) => return sys::error(hwnd, &e),
            };
            let author = with(|a| a.view.author.clone()).unwrap_or_default();
            let mut choice = None;
            loop {
                let Some(res) = with(|a| a.view.wb.merge_workbooks(&base, &theirs, &Default::default(), &author, choice)) else { return };
                if res.ok {
                    act(|a| {
                        a.view.wb.recalc();
                        a.view.forget_undo();
                        Ok(format!("병합했습니다: 자동 {}개, 충돌 해결 {}개", res.auto_merged, res.resolved_conflicts))
                    });
                    break;
                }
                if res.unresolved.is_empty() || choice.is_some() {
                    sys::error(hwnd, &format!("병합하지 못했습니다: {}", res.error));
                    break;
                }
                choice = conflict_choice(hwnd, res.unresolved.len());
                if choice.is_none() {
                    break;
                }
            }
        }
        ID_REVIEW => {
            let names = with(|a| reports::pending_reviews(&a.view.wb)).unwrap_or_default();
            if names.is_empty() {
                sys::message(hwnd, "검토를 기다리는 AI 초안이 없습니다.", "AI 초안 검토", MB_OK | MB_ICONINFORMATION);
                return;
            }
            let items: Vec<Item> = names.iter().enumerate().map(|(i, n)| cmd(ID_DYNAMIC_BASE + i, n)).collect();
            let Some(name) = popup_here(hwnd, &items).and_then(|i| names.get(i - ID_DYNAMIC_BASE).cloned()) else { return };
            match with(|a| reports::review(&a.view.wb, &name)) {
                Some(Ok(t)) => report(hwnd, &format!("AI 초안 — {name}"), &t),
                Some(Err(e)) => return sys::error(hwnd, &e),
                None => return,
            }
            let q = format!("초안 '{name}'을(를) 어떻게 할까요?\n\n예: 승인하고 반영 (전체 또는 고른 셀)\n아니요: 거절\n취소: 나중에");
            match sys::message(hwnd, &q, "AI 초안 검토", MB_YESNOCANCEL | MB_ICONQUESTION) {
                IDYES => screen::approve_draft(hwnd, &name),
                IDNO => act(|a| {
                    let reviewer = a.view.author.clone();
                    a.view.wb.history.reject_branch(&name, &reviewer, "데스크톱 앱에서 거절")?;
                    a.view.touch();
                    Ok(format!("{name}을(를) 거절했습니다"))
                }),
                _ => {}
            }
        }
        ID_CHART_TITLE => {
            let Some(i) = with(|a| a.chart_sel).flatten() else { return };
            let cur = with(|a| a.view.look().charts.get(i).map(|c| c.title.clone()).unwrap_or_default()).unwrap_or_default();
            if let Some(t) = ask(hwnd, "차트 제목", "제목 (비우면 계열 이름)", &cur) {
                act(|a| a.view.update_chart(i, "Chart title", |c| c.title = t.trim().to_string()).map(|_| String::new()));
            }
        }
        _ => {}
    }
}

fn sys_quote(sheet: &str) -> String {
    if sheet.chars().all(|c| c.is_alphanumeric() || c == '_') {
        sheet.to_string()
    } else {
        format!("'{}'", sheet.replace('\'', "''"))
    }
}

impl App {
    fn apply_font_size(&mut self, s: &str) -> Result<String, String> {
        let pt: f32 = s.trim().parse().map_err(|_| format!("'{s}'은(는) 숫자가 아닙니다"))?;
        if !(1.0..=409.0).contains(&pt) {
            return Err("글꼴 크기는 1~409pt입니다".into());
        }
        let tenths = (pt * 10.0).round() as u16;
        self.view.format("Font size", |st| st.font_tenths = tenths).map(|_| String::new())
    }

    fn apply_font_name(&mut self, name: &str) -> Result<String, String> {
        let name = name.trim().to_string();
        let name = if name.eq_ignore_ascii_case("Segoe UI") { String::new() } else { name };
        self.view.format("Font", |st| st.font_name = name.clone()).map(|_| String::new())
    }
}

// ---- window procedures ------------------------------------------------------------------------------

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let dip = |lp: LPARAM| with(|a| (lo(lp.0) as f32 / a.scale(), hi(lp.0) as f32 / a.scale()));
    if let Some(answer) = theme::control_color(msg, wp) {
        return answer;
    }
    match msg {
        WM_PAINT => {
            let ok = with(|a| {
                let r = a.paint();
                let _ = ValidateRect(hwnd, None);
                r
            });
            match ok {
                Some(_) => return LRESULT(0),
                None => MISSED_PAINT.with(|m| m.set(true)),
            }
        }
        WM_GETMINMAXINFO => {
            let size = &mut (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize;
            let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            size.x = size.x.max((380.0 * scale).ceil() as i32);
            size.y = size.y.max((420.0 * scale).ceil() as i32);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            with(|a| {
                a.gfx.resize(lo(lp.0) as u32 & 0xFFFF, hi(lp.0) as u32 & 0xFFFF);
                a.layout();
                a.invalidate();
            });
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            with(|a| {
                a.dpi = (wp.0 & 0xFFFF) as u32;
                a.gfx.set_dpi(a.dpi as f32);
                a.make_font();
                a.layout();
                a.invalidate();
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if let Some((x, y)) = dip(lp) {
                with(|a| a.on_down(x, y, msg == WM_LBUTTONDBLCLK));
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            if let Some((x, y)) = dip(lp) {
                if let Some(ctx) = with(|a| a.on_right(x, y)).flatten() {
                    context_menu(hwnd, ctx, true);
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if let Some((x, y)) = dip(lp) {
                with(|a| a.on_move(x, y));
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if let Some((x, y)) = dip(lp) {
                with(|a| a.on_up(x, y));
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with(|a| a.hover_end());
            return LRESULT(0);
        }
        // another window or a menu took the mouse during a drag
        WM_CAPTURECHANGED => {
            with(|a| {
                if a.drag != Drag::None {
                    a.drag = Drag::None;
                    a.fill_to = None;
                    a.invalidate();
                }
            });
            return LRESULT(0);
        }
        // Alt or F10 alone would wait for a menu bar that is not there
        WM_SYSCOMMAND if (wp.0 & 0xFFF0) as u32 == SC_KEYMENU && lp.0 == 0 => return LRESULT(0),
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            let shape = with(|a| {
                let (x, y) = (pt.x as f32 / a.scale(), pt.y as f32 / a.scale());
                let l = a.lay();
                match a.drag {
                    Drag::ColWidth { .. } => return Some(IDC_SIZEWE),
                    Drag::RowHeight { .. } => return Some(IDC_SIZENS),
                    Drag::Fill { .. } => return Some(IDC_CROSS),
                    Drag::Chart { resize: true, .. } => return Some(IDC_SIZENWSE),
                    Drag::Chart { .. } => return Some(IDC_SIZEALL),
                    Drag::Panel => return Some(IDC_SIZEWE),
                    Drag::SheetTab { .. } if a.tab_target().is_some() => return Some(IDC_SIZEALL),
                    _ => {}
                }
                use inspect::Hit;
                match a.ui.hit_at(x, y) {
                    Some(Hit::Divider) => return Some(IDC_SIZEWE),
                    Some(Hit::Name | Hit::Bar) => return Some(IDC_IBEAM),
                    // what looks like text, not like a button
                    Some(Hit::HistRow(_) | Hit::DraftRow(_) | Hit::DagNode(_)) => return Some(IDC_HAND),
                    Some(_) => return Some(IDC_ARROW),
                    None => {}
                }
                if (l.top..l.cells_y).contains(&y) && a.col_border(x).is_some() {
                    Some(IDC_SIZEWE)
                } else if x < l.cells_x && y > l.cells_y && a.row_border(y).is_some() {
                    Some(IDC_SIZENS)
                } else if a.on_fill_handle(x, y) {
                    Some(IDC_CROSS)
                } else if x > l.cells_x && y > l.cells_y {
                    a.chart_at(x, y).map(|(_, r)| if r { IDC_SIZENWSE } else { IDC_SIZEALL })
                } else {
                    None
                }
            })
            .flatten();
            if let Some(c) = shape {
                SetCursor(LoadCursorW(None, c).unwrap_or_default());
                return LRESULT(1);
            }
        }
        // WM_APPCOMMAND: the mouse's back/forward buttons and a keyboard's browser keys
        0x0319 => {
            let cmd = ((lp.0 as u32) >> 16) & 0x0FFF;
            if cmd == 1 || cmd == 2 {
                with(|a| a.navigate(cmd == 2));
                return LRESULT(1);
            }
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT { x: lo(lp.0), y: hi(lp.0) };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            with(|a| a.on_wheel(pt.x as f32 / a.scale(), pt.y as f32 / a.scale(), hi(wp.0 as isize)));
            return LRESULT(0);
        }
        // a wheel that tilts, or two fingers sideways on a touch pad
        WM_MOUSEHWHEEL => {
            with(|a| {
                if a.pop.is_none() && a.start.is_none() {
                    a.wheel_lines(false, hi(wp.0 as isize) as f32 / 40.0);
                }
            });
            return LRESULT(1);
        }
        WM_TIMER if wp.0 == TIMER_TIP => {
            let _ = KillTimer(hwnd, TIMER_TIP);
            with(|a| a.show_tip());
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_AUTOSAVE => {
            with(|a| a.autosave());
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_BI_REFRESH => {
            with(packages_ui::refresh_due);
            return LRESULT(0);
        }
        WM_COMMAND => {
            let id = wp.0 & 0xFFFF;
            let code = ((wp.0 >> 16) & 0xFFFF) as u32;
            if lp.0 != 0 {
                // notifications from the child controls
                match (id, code) {
                    (ID_EDITOR | ID_BAR, EN_CHANGE) => {
                        with(|a| {
                            if a.mode != Mode::Ready && a.bar_editing == (id == ID_BAR) {
                                assist::update(a);
                                a.place_editor();
                                a.invalidate();
                            }
                        });
                    }
                    (ID_POP_EDIT, EN_CHANGE) => {
                        with(pop::changed);
                    }
                    (ID_FIND_EDIT, EN_CHANGE) => {
                        with(findbar::changed);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            command(hwnd, id);
            return LRESULT(0);
        }
        WM_APP_FILTER => {
            let col = wp.0 as u32;
            if lp.0 == 1 {
                pop::ask_condition(hwnd, col);
            } else {
                with(|a| pop::open(a, pop::Kind::Filter(col), 0));
            }
            return LRESULT(0);
        }
        WM_APP_SLICER => {
            packages_ui::apply_slicer_by_index(hwnd, wp.0);
            return LRESULT(0);
        }
        WM_DROPFILES => {
            let drop = HDROP(wp.0 as _);
            let mut buf = vec![0u16; 4096];
            let n = DragQueryFileW(drop, 0, Some(&mut buf)) as usize;
            DragFinish(drop);
            if n > 0 && confirm_discard(hwnd) {
                open_path(hwnd, Path::new(&String::from_utf16_lossy(&buf[..n])));
            }
            return LRESULT(0);
        }
        WM_APP_UPDATE => {
            on_update_result(hwnd);
            return LRESULT(0);
        }
        WM_SETFOCUS => {
            with(|a| a.focus_home());
            return LRESULT(0);
        }
        WM_CLOSE => {
            if confirm_discard(hwnd) {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        extra::WM_LIVE_PULL => return extra::on_pull(),
        extra::WM_LIVE_PUSH => return extra::on_push(),
        WM_DESTROY => {
            extra::stop_live();
            with(|a| {
                // closed normally: the autosave copy is not needed
                a.drop_recovery();
                if !a.smoke {
                    a.settings.zoom = a.view.zoom;
                    a.settings.inspector = a.ui.inspector;
                    a.settings.inspector_ratio = a.ui.ratio;
                    a.settings.kpi_bar = a.ui.kpi;
                    a.settings.save();
                }
            });
            let _ = KillTimer(hwnd, TIMER_AUTOSAVE);
            let _ = KillTimer(hwnd, TIMER_BI_REFRESH);
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Keyboard for the in-cell editor (which holds the focus whenever the grid is active).
unsafe extern "system" fn editor_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    thread_local! {
        /// the key was a shortcut, so the character it makes (Shift+Space, Ctrl+Space) is not typed
        static TAKEN: Cell<bool> = const { Cell::new(false) };
    }
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let handled = with(|a| if a.mode == Mode::Ready { a.grid_key(vk) } else { a.edit_key(vk) }) == Some(true);
            TAKEN.set(handled);
            if handled {
                return LRESULT(0);
            }
        }
        WM_CHAR if TAKEN.replace(false) => return LRESULT(0),
        WM_CHAR => {
            let ch = wp.0 as u32;
            let mode = with(|a| a.mode);
            if matches!(ch, 0x0D | 0x09 | 0x1B | 0x0A | 0x13) || (mode == Some(Mode::Ready) && ch < 0x20) {
                return LRESULT(0); // handled on key-down; no beep
            }
            // typing ends the reference being picked
            with(|a| a.point = None);
            if mode == Some(Mode::Ready) && with(|a| a.begin_edit(Mode::Enter, false)) != Some(true) {
                return LRESULT(0);
            }
        }
        WM_IME_STARTCOMPOSITION => {
            if with(|a| a.mode) == Some(Mode::Ready) && with(|a| a.begin_edit(Mode::Enter, false)) != Some(true) {
                return LRESULT(0);
            }
        }
        // Alt+Enter was handled on key-down; Alt with a letter that opens no menu would only beep
        WM_SYSCHAR if wp.0 != 0x20 => return LRESULT(0),
        // the menu of an empty edit box: the grid shows the menu of the cell instead
        WM_CONTEXTMENU if with(|a| a.mode) == Some(Mode::Ready) => return LRESULT(0),
        WM_KEYUP | WM_LBUTTONUP => {
            TAKEN.set(false);
            // the argument hint follows the caret
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            with(|a| {
                if a.mode != Mode::Ready {
                    a.invalidate();
                }
            });
            return r;
        }
        WM_GETDLGCODE => return LRESULT(DLGC_WANTALLKEYS as isize),
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// Cell text for the edit controls, which break lines with CR LF.
fn crlf(text: &str) -> String {
    if text.contains('\n') {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

/// Enter, Tab and Escape in the name box.
unsafe extern "system" fn name_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN if matches!(VIRTUAL_KEY(wp.0 as u16), VK_RETURN | VK_ESCAPE | VK_TAB) => {
            with(|a| {
                let target = window_text(a.namebox);
                a.focus_home();
                if wp.0 == VK_RETURN.0 as usize && a.commit() {
                    a.goto(&target);
                }
                a.refresh(false);
            });
            return LRESULT(0);
        }
        WM_KILLFOCUS => {
            with(|a| {
                a.name_editing = false;
                a.place_fields();
                a.refresh(false);
            });
        }
        WM_CHAR if matches!(wp.0 as u32, 0x0D | 0x09 | 0x1B) => return LRESULT(0),
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// Creates the window and runs the message loop. `--smoke-test` exercises the formats, a merge,
/// a filter and a chart, paints them without showing the window and exits 0.
pub fn run() -> i32 {
    let code = run_app();
    // release Direct2D, DirectWrite and the window state before the process exits
    drop(APP.with(|a| a.borrow_mut().take()));
    code
}

/// What `--smoke-test` draws: every kind of format, a merged block, a filter, notes, a link,
/// a data bar and one chart of each kind.
fn smoke_scene(a: &mut App) -> Result<(), String> {
    a.ui.pii = None;
    a.view = View::new(aegis_stem_fns::stem_template());
    a.view.wb.recalc();
    let at = |s: &str| CellCoord::from_a1(s).ok_or("bad address");
    let i = a.view.wb.sheets().len();
    a.view.add_sheet()?;
    a.view.select_sheet(i);
    let rows = [["지역", "매출", "비용"], ["서울", "120", "80"], ["부산", "90", "70"], ["대구", "60", "65"], ["광주", "75", "50"]];
    let mut edits = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        for (c, x) in row.iter().enumerate() {
            edits.push((CellCoord::new(r as u64, c as u32), x.to_string()));
        }
    }
    edits.push((at("B7")?, "=SUM(B2:B5)".into()));
    a.view.apply(edits, "smoke")?;
    a.view.select(at("A1")?, at("C1")?);
    a.view.format("smoke", |s| {
        s.bold = true;
        s.fill_color = Some(0xDDEBF7);
        s.font_name = "Malgun Gothic".into();
        s.font_tenths = 120;
        s.underline = true;
    })?;
    a.view.set_borders("all")?;
    a.view.select(at("B2")?, at("B5")?);
    a.view.add_cond_rule(CondRule {
        kind: CondKind::DataBar,
        ..CondRule::highlight(a.view.selection().area(), "", CellStyle { fill_color: Some(0x638EC6), ..Default::default() })
    })?;
    // every icon set is drawn once
    for set in SETS {
        a.view.add_cond_rule(CondRule::icons(a.view.selection().area(), IconRule::new(set)))?;
    }
    a.view.select(at("C2")?, at("C5")?);
    a.view.format("smoke", |s| {
        s.num_format = "#,##0.00".into();
        s.align = HAlign::Center;
        s.wrap = true;
        s.pens[3] = aegis_core::present::Pen { pattern: 3, rgb: Some(0xFF0000) };
        s.borders = aegis_core::present::BORDER_BOTTOM;
    })?;
    a.view.set_note(at("A2")?, "수도")?;
    a.view.set_link(at("A3")?, "https://example.com")?;
    a.view.select(at("E1")?, at("F2")?);
    a.view.merge_selection()?;
    a.view.set_input(at("E1")?, "병합")?;
    a.view.set_cursor(at("A1")?, false);
    a.view.toggle_filter()?;
    a.view.set_cursor(at("A1")?, false);
    for (k, (r, c)) in ChartKind::ALL.into_iter().zip([(0, 4), (0, 7), (9, 0), (9, 4), (9, 7), (18, 0), (18, 4), (18, 7), (27, 0)]) {
        let i = a.view.add_chart(k)?;
        a.view.update_chart(i, "smoke", |ch| {
            (ch.anchor, ch.width, ch.height, ch.labels) = (CellCoord::new(r, c), 320, 215, true);
            ch.title = menus::chart_kind_label(k).to_string();
        })?;
    }
    a.chart_sel = Some(0);
    a.view.select(at("D3")?, at("D3")?);
    a.view.set_validation("예,아니요")?;
    smoke_screen(a, &at)?;
    a.refresh(false);
    a.paint().map_err(|e| e.to_string())?;
    a.set_theme(true);
    a.paint().map_err(|e| e.to_string())
}

/// The screen features of the 1.x app in the smoke scene: every inspector tab, the KPI bar,
/// the profile header, outliers, the outline, X-Ray arrows, the PII banner, the painter, the
/// ▾ option button, completion and argument hints while typing and an AI draft.
fn smoke_screen(a: &mut App, at: &dyn Fn(&str) -> Result<CellCoord, &'static str>) -> Result<(), String> {
    let sheet = a.view.sheet_name();
    // a value far from the rest, for the outlier marks
    a.view.apply(vec![(at("B6")?, "990".into()), (at("A6")?, "서울".into()), (at("C7")?, "=B7*2".into())], "smoke")?;
    let mut overlay = std::collections::BTreeMap::new();
    let target = at("C3")?;
    overlay.insert((sheet.clone(), target), a.view.wb.validate_patch(&sheet, target, "72")?);
    a.view.wb.history.create_staging(aegis_core::history::StagingBranch {
        name: "draft/screen".into(),
        author: "agent:smoke".into(),
        description: "비용 조정".into(),
        overlay,
        ..Default::default()
    })?;
    a.view.wb.recalc();
    a.view.touch();
    a.ui.kpi = true;
    a.ui.profile = true;
    a.ui.xray = true;
    a.ui.inspector = true;
    a.ui.pii = Some(vec![inspect::PiiCol { sheet: sheet.clone(), col: 0, name: "지역".into(), kind: "주소".into() }]);
    a.view.set_cursor(at("A2")?, false);
    a.view.outline_by_column()?;
    if !a.view.outline_toggle(1) {
        return Err("the outline did not fold its first group".into());
    }
    a.layout();
    // the option button after a paste of our own copy
    a.view.select(at("B2")?, at("C3")?);
    let clip = a.view.copy()?;
    a.view.select(at("H2")?, at("H2")?);
    a.view.paste(&clip)?;
    a.set_tag(assist::TagKind::Paste { at: at("H2")? });
    if a.live_tag().is_none() {
        return Err("no option button after the paste".into());
    }
    a.view.set_cursor(at("B7")?, false);
    a.painter = Some(a.view.copy_formats());
    let q = format!("SELECT * FROM \"{sheet}\" LIMIT 5");
    let res = aegis_core::sql::execute(&a.view.wb, &q, &aegis_core::sql::SqlOptions { mask_encrypted: true, ..Default::default() });
    if let Err(e) = &res {
        return Err(format!("smoke SQL failed: {e}"));
    }
    a.ui.sql = Some((q, res));
    for tab in [inspect::Tab::History, inspect::Tab::Drafts, inspect::Tab::Sql, inspect::Tab::Audit, inspect::Tab::Dag] {
        a.ui.tab = tab;
        a.paint().map_err(|e| e.to_string())?;
    }
    // a graph node: double-click moves there, a click highlights and previews it
    let node = |a: &App, cell: CellCoord| inspect::node_of(a, &(sheet.clone(), cell)).ok_or(format!("{} is not in the formula graph", cell.to_a1()));
    let i = node(a, at("C7")?)?;
    inspect::pick_node(a, i, true);
    if a.view.cursor != at("C7")? {
        return Err(format!("double-clicking the dependent moved to {}", a.view.cursor.to_a1()));
    }
    a.view.set_cursor(at("B7")?, false);
    a.refresh(false);
    let i = node(a, at("B2")?)?;
    inspect::pick_node(a, i, false);
    if a.live_focus().map(|f| f.key.1) != Some(at("B2")?) {
        return Err("clicking a precedent did not highlight it".into());
    }
    // typing a formula: the completion list and the argument hint
    a.begin_edit(Mode::Enter, false);
    extra::set_editor_text(a, "=SU", 3);
    assist::update(a);
    if a.suggest.as_ref().is_none_or(|s| !s.items.iter().any(|n| n == "SUM")) {
        return Err("no completion for =SU".into());
    }
    a.paint().map_err(|e| e.to_string())?;
    if let Some(s) = a.suggest.as_mut() {
        s.sel = s.items.iter().position(|n| *n == "SUMIF").unwrap_or(0);
    }
    assist::accept(a);
    if window_text(a.editor) != "=SUMIF(" {
        return Err(format!("completion gave {}", window_text(a.editor)));
    }
    extra::set_editor_text(a, "=SUMIF(A2:A6, ", 14);
    if !extra::click_ref(a, at("A2")?, false) || window_text(a.editor) != "=SUMIF(A2:A6, A2" {
        return Err(format!("clicking a cell gave {}", window_text(a.editor)));
    }
    a.paint().map_err(|e| e.to_string())?;
    a.cancel_edit();
    a.painter = None;
    // back and forward: a long jump is a place of its own, a short move is not
    a.view.set_cursor(at("B7")?, false);
    a.refresh(false);
    a.view.set_cursor(at("Z400")?, false);
    a.refresh(true);
    a.view.set_cursor(at("Z401")?, false);
    a.refresh(true);
    a.navigate(false);
    if a.view.cursor != at("B7")? {
        return Err(format!("back went to {}", a.view.cursor.to_a1()));
    }
    a.navigate(true);
    if a.view.cursor != at("Z401")? {
        return Err(format!("forward went to {}", a.view.cursor.to_a1()));
    }
    a.navigate(false);
    // the chart editor's change
    let ch = a.view.look().charts.first().cloned().ok_or("no chart")?;
    let e = crate::model::ChartEdit {
        title: ch.title.clone(),
        kind: ch.kind,
        sheet: ch.sheet.clone(),
        data: crate::model::parse_area(&crate::model::area_text(&ch), &a.view.sheet_name(), &a.view.wb)?.1,
        skip: ch.skip.clone(),
        series_names: crate::model::parse_series_names("수량"),
        width: ch.width,
        height: ch.height,
        legend: true,
        grid: ch.grid,
        labels: ch.labels,
        switch_rc: ch.switch_rc,
        axis_titles: ("월".into(), "수량".into()),
    };
    a.view.edit_chart(0, e)?;
    a.view.set_cursor(at("B7")?, false);
    smoke_packages(a)?;
    Ok(())
}

/// Verifies feature profile hiding (without blocking evaluation), DB integrity checking, and BI
/// dashboard rendering + reactive slicer updates in the hidden smoke window.
/// Stata, MATLAB and SQL through the command window on a small sheet.
fn smoke_scripts(a: &mut App) -> Result<(), String> {
    console::smoke(a)?;
    for (i, row) in [["x", "y"], ["1", "3"], ["2", "5"], ["3", "7"]].iter().enumerate() {
        for (j, text) in row.iter().enumerate() {
            a.view.set_input(CellCoord::new(i as u64, j as u32), text)?;
        }
    }
    let sheet = a.view.sheet_name();
    console::execute(a, console::Lang::Stata, "regress y x", &[], false);
    a.consoles.lang = console::Lang::Stata;
    let log = a.consoles.shown();
    if !log.contains("Number of obs") || log.contains("오류") {
        return Err(format!("Stata smoke failed: {log}"));
    }
    console::execute(a, console::Lang::Matlab, &format!("writematrix(2 * readmatrix('{sheet}!A2:B4'), '{sheet}!D2')"), &[], false);
    if a.view.wb.value_a1(&sheet, "E4").display() != "14" {
        return Err("MATLAB smoke did not write its result".into());
    }
    a.view.undo()?;
    if !a.view.wb.value_a1(&sheet, "E4").is_empty() {
        return Err("a script run was not undone".into());
    }
    let def = aegis_db::TableDef {
        sheet: sheet.clone(),
        columns: ["x", "y"]
            .iter()
            .map(|n| aegis_db::DbColumnDef {
                name: n.to_string(),
                ty: aegis_core::StrongType::Any,
                not_null: false,
                unique: false,
                default_value: String::new(),
                auto_number: false,
            })
            .collect(),
        primary_key: vec!["x".into()],
        foreign_keys: Vec::new(),
    };
    aegis_db::define_table(&mut a.view.wb, def)?;
    console::execute(a, console::Lang::Sql, &format!("SELECT SUM(y) AS total FROM {sheet}"), &[], true);
    if a.view.wb.value_a1("Query", "A2").display() != "15" {
        a.consoles.lang = console::Lang::Sql;
        return Err(format!("SQL smoke failed: {}", a.consoles.shown()));
    }
    let file = std::env::temp_dir().join(format!("aegis-smoke-{}.sqlite", std::process::id()));
    let result = aegis_db::export_sqlite(&a.view.wb, &file).and_then(|_| files::load(&file, &mut KeyStore::new()));
    let _ = std::fs::remove_file(&file);
    let (back, _) = result?;
    if back.value_a1(&sheet, "B4").display() != "7" {
        return Err("the SQLite round trip lost a value".into());
    }
    a.consoles.forget();
    Ok(())
}

fn smoke_packages(a: &mut App) -> Result<(), String> {
    let saved_pkgs = a.settings.packages.clone();

    // 1. Feature profile: Basic hides STEM/Econ from autocomplete, yet evaluation still works
    a.settings.packages = aegis_core::packages::FeatureProfile::Basic.package_set();
    a.apply_packages();
    a.begin_edit(Mode::Enter, false);
    extra::set_editor_text(a, "=ECON.", 6);
    assist::update(a);
    if a.suggest.as_ref().is_some_and(|s| s.items.iter().any(|n| n == "ECON.ARIMA")) {
        return Err("Basic profile failed to hide ECON.ARIMA from autocomplete".into());
    }
    a.cancel_edit();
    let econ_val = a.view.wb.evaluate(&a.view.sheet_name(), "=ECON.LAG({10;20;30}, 1)")?;
    if econ_val.is_error() {
        return Err("Basic profile blocked ECON.LAG evaluation".into());
    }
    a.settings.packages = saved_pkgs;
    a.apply_packages();

    // the command window: built hidden, a script is run through it
    let saved_view = std::mem::replace(&mut a.view, View::new(Workbook::new()));
    let scripts = smoke_scripts(a);
    a.view = saved_view;
    a.refresh(false);
    scripts?;

    // 2. DB template integrity check
    let db_wb = aegis_db::db_template();
    let db_rep = aegis_db::check_integrity(&db_wb, None);
    if !db_rep.ok || db_rep.tables_checked != 2 {
        return Err(format!("DB smoke template failed integrity check: {db_rep:?}"));
    }

    // 3. BI dashboard template: paint KPI cards & slicers, verify scroll-aware hit-test, then apply slicer filter
    let mut bi_wb = aegis_bi::bi_template();
    let before = aegis_bi::load_dashboard(&bi_wb, "Dashboard").and_then(|d| d.kpi_cards.first().map(|c| c.cached_value.clone())).unwrap_or_default();
    if before != "730,000원" {
        return Err(format!("BI smoke expected 730,000원, got '{before}'"));
    }
    let saved_view = std::mem::replace(&mut a.view, View::new(bi_wb.clone()));
    let saved_inspector = a.ui.inspector;
    a.ui.inspector = false;
    if let Some(i) = a.view.wb.sheet_index("Dashboard") {
        a.view.select_sheet(i);
    }
    a.refresh(false);
    a.paint().map_err(|e| e.to_string())?;
    let l = a.lay();
    let z = a.view.zoom;
    let hit_at_origin = packages_ui::slicer_hit(a, l.cells_x + 800.0 * z, l.cells_y + 50.0 * z);
    if hit_at_origin != Some(0) {
        a.ui.inspector = saved_inspector;
        a.view = saved_view;
        return Err(format!("BI slicer hit-test expected Some(0), got {hit_at_origin:?}"));
    }
    a.view.top = 20;
    let hit_scrolled = packages_ui::slicer_hit(a, l.cells_x + 800.0 * z, l.cells_y + 50.0 * z);
    a.view.top = 0;
    if hit_scrolled.is_some() {
        a.ui.inspector = saved_inspector;
        a.view = saved_view;
        return Err(format!("BI slicer stayed fixed after vertical scroll: {hit_scrolled:?}"));
    }
    aegis_bi::apply_slicer(&mut bi_wb, "Dashboard", "region", vec!["서울".into()])?;
    let after = aegis_bi::load_dashboard(&bi_wb, "Dashboard").and_then(|d| d.kpi_cards.first().map(|c| c.cached_value.clone())).unwrap_or_default();
    if after != "320,000원" {
        a.ui.inspector = saved_inspector;
        a.view = saved_view;
        return Err(format!("BI slicer expected 320,000원, got '{after}'"));
    }
    a.view = View::new(bi_wb);
    if let Some(i) = a.view.wb.sheet_index("SalesData") {
        a.view.select_sheet(i);
        if (1..=6).filter(|&r| a.view.row_hidden(r)).count() != 4 {
            a.ui.inspector = saved_inspector;
            a.view = saved_view;
            return Err("BI slicer did not filter the source sheet".into());
        }
    }
    if let Some(i) = a.view.wb.sheet_index("Dashboard") {
        a.view.select_sheet(i);
    }
    a.refresh(false);
    let paint_res = a.paint().map_err(|e| e.to_string()).and_then(|_| packages_ui::smoke_sheet_commands(a));

    // Restore original smoke scene for snapshot
    a.ui.inspector = saved_inspector;
    a.view = saved_view;
    packages_ui::sync_bi_timer(a);
    a.refresh(false);
    paint_res
}

/// Exercise the same edit, navigation and panel paths as the main window
/// without touching the OS clipboard, activating a window or sending input.
fn smoke_workspace(a: &mut App) -> Result<(), String> {
    form::smoke(a.hwnd, a.font, a.scale())?;
    a.view.wb.load_name("alpha", "beta", "")?;
    a.view.wb.load_name("beta", "alpha", "")?;
    a.goto("alpha");
    if !a.status_err || !a.status.contains("순환") {
        return Err("name cycle was not rejected".into());
    }
    a.view.add_sheet()?;
    a.goto("Sheet1!XFE1");
    if !a.status_err || a.view.sheet != 1 {
        return Err("bad address changed sheet".into());
    }
    a.goto("Sheet1!XFD1048576");
    if a.view.cursor != CellCoord::new(MAX_ROWS - 1, MAX_COLS - 1) || a.cell_rect(a.view.cursor).is_none() {
        return Err("last grid cell was not revealed".into());
    }
    a.goto("A1");
    a.view.set_input(CellCoord::default(), "첫 줄\n둘째 줄\n셋째 줄")?;
    a.autofit_rows(0, 0)?;
    if a.view.row_h(0) <= a.view.default_row_h() {
        return Err("multiline autofit failed".into());
    }
    a.view.undo()?;
    if a.view.row_h(0) != a.view.default_row_h() {
        return Err("autofit undo failed".into());
    }
    a.view.set_validation("예,아니요")?;
    a.begin_edit(Mode::Enter, false);
    sys::set_window_text(a.editor, "거부");
    if a.commit() || a.mode == Mode::Ready || window_text(a.editor) != "거부" {
        return Err("invalid input did not stay editable".into());
    }
    a.cancel_edit();
    a.ui.inspector = true;
    a.ui.tab = inspect::Tab::Sql;
    a.ui.sql = Some(("긴 쿼리 ".repeat(500), Err("잘못된 쿼리".into())));
    a.layout();
    a.paint().map_err(|e| e.to_string())?;
    let l = a.lay();
    if l.panel_x < l.w {
        let x = l.w - 30.0;
        inspect::on_wheel(a, x, l.top + 80.0, -120000);
        if a.ui.scroll.get() <= 0.0 || a.ui.scroll.get() != a.ui.scroll_max.get() {
            return Err("inspector did not stop at the last line".into());
        }
        a.ui.sql = None;
        a.paint().map_err(|e| e.to_string())?;
        if a.ui.scroll.get() > a.ui.scroll_max.get() || !matches!(a.ui.hit_at(x, l.top + 12.0), Some(inspect::Hit::Tab(_))) {
            return Err("hidden controls captured a panel tab".into());
        }
    }
    a.ui.pii = Some(vec![]);
    a.ui.sql = Some(("old".into(), Err("old".into())));
    a.open_workbook(Workbook::new(), KeyStore::new(), None);
    if a.ui.sql.is_some() || a.ui.pii.is_some() || a.ui.scroll.get() != 0.0 {
        return Err("new document retained previous inspector state".into());
    }
    Ok(())
}

/// Opens a part of the screen for `--snapshot --show=<part>`; `text` is typed into it.
fn show_part(a: &mut App, part: &str, text: Option<&str>) -> Result<(), String> {
    use pop::Kind;
    a.chart_sel = None;
    let list = match part {
        "palette" => Some((Kind::Palette, ID_PALETTE)),
        "functions" => Some((Kind::Functions, ID_FUNCTIONS)),
        "names" => Some((Kind::Names, ID_NAME_LIST)),
        "sheets" => Some((Kind::Sheets, ID_SHEET_LIST)),
        "fonts" => Some((Kind::Fonts, ID_FONT_NAME)),
        "sizes" => Some((Kind::Sizes, ID_FONT_SIZE)),
        "fill" => Some((Kind::Colors { fill: true }, ID_FILL_COLOR)),
        "font-color" => Some((Kind::Colors { fill: false }, ID_FONT_COLOR)),
        "filter" => Some((Kind::Filter(0), 0)),
        _ => None,
    };
    if let Some((kind, id)) = list {
        if let Kind::Filter(col) = kind {
            if a.view.look().filter.is_none() {
                let _ = a.view.toggle_filter();
            }
            // the buttons are only known once they are drawn
            let _ = a.paint();
            let row = a.view.look().filter.as_ref().map_or(0, |f| f.header_row);
            a.open_filter_at(CellCoord::new(row, col));
        } else {
            a.anchor = a.ui.hits.borrow().iter().find(|h| h.1 == inspect::Hit::Cmd(id)).map(|h| h.0);
        }
        pop::open(a, kind, id);
        if let Some(t) = text {
            sys::set_window_text(a.pop_edit, t);
            pop::changed(a);
        }
        return Ok(());
    }
    match part {
        "find" | "replace" => {
            findbar::open(a, part == "replace");
            sys::set_window_text(a.find_edit, text.unwrap_or("0"));
            findbar::changed(a);
        }
        "start" => start::toggle(a),
        "edit" | "bar" => {
            let text = text.unwrap_or("=SUMIF(B2:B5, ");
            if !a.begin_formula(text, text.chars().count()) {
                return Err(a.status.clone());
            }
            if part == "bar" {
                a.edit_in_bar(None);
            }
            assist::update(a);
        }
        "tip" => {
            let b = a.ui.hits.borrow().iter().find(|h| h.1 == inspect::Hit::Cmd(ID_MERGE)).map(|h| h.0).ok_or("no such button")?;
            a.hover_at((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
            a.show_tip();
        }
        "panel" | "xray" => {
            (a.ui.inspector, a.ui.tab) = (true, inspect::Tab::Dag);
            a.ui.xray = part == "xray";
        }
        "numbers" => (a.ui.kpi, a.ui.profile) = (true, true),
        _ => return Err(format!("unknown part '{part}'")),
    }
    Ok(())
}

fn run_app() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // --snapshot <file.png> [workbook.aegis] [--sheet <name>] [--dark] [--width=N] [--tab=N] [--fold]
    // [--select=A1:C5] [--show=<part>] [--type=<text>]: offscreen PNG render, no window shown
    let snapshot = args.iter().position(|a| a == "--snapshot").and_then(|i| args.get(i + 1)).map(PathBuf::from);
    let snap_sheet = args.iter().position(|a| a == "--sheet").and_then(|i| args.get(i + 1)).cloned();
    let snap_dark = args.iter().any(|a| a == "--dark");
    // --paint-times <workbook> [--sheet <name>]: how long frames take, in a hidden window
    let times = args.iter().any(|a| a == "--paint-times");
    let smoke = snapshot.is_some() || times || args.iter().any(|a| a == "--smoke-test");
    let file = args
        .iter()
        .find(|a| !a.starts_with("--") && Some(PathBuf::from(a.as_str())) != snapshot && snap_sheet.as_deref() != Some(a.as_str()))
        .map(PathBuf::from);
    match create(smoke) {
        Ok(hwnd) => {
            if smoke {
                let r = with(|a| {
                    if let Some(png) = &snapshot {
                        let mut rc = RECT::default();
                        unsafe {
                            let _ = GetClientRect(a.hwnd, &mut rc);
                        }
                        if let Some(f) = &file {
                            let mut ks = KeyStore::new();
                            let (wb, _) = files::load(f, &mut ks)?;
                            a.open_workbook(wb, ks, Some(f.clone()));
                            if let Some(sh) = &snap_sheet {
                                if let Some(idx) = a.view.wb.sheet_index(sh) {
                                    a.view.select_sheet(idx);
                                }
                            }
                            a.set_theme(snap_dark);
                            a.refresh(false);
                        } else {
                            smoke_scene(a)?;
                            // the dark frame was drawn last; draw the light one into the picture unless --dark
                            a.set_theme(snap_dark);
                        }
                        // An optional logical window width supports repeatable narrow-layout snapshots.
                        let width = args.iter().find_map(|arg| arg.strip_prefix("--width=")?.parse::<u32>().ok());
                        if let Some(width) = width {
                            unsafe {
                                SetWindowPos(
                                    a.hwnd,
                                    None,
                                    0,
                                    0,
                                    (width.clamp(380, 3840) as f32 * a.scale()) as i32,
                                    (800.0 * a.scale()) as i32,
                                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                                )
                                .map_err(|e| e.to_string())?;
                                let _ = GetClientRect(a.hwnd, &mut rc);
                            }
                            a.layout();
                        }
                        a.gfx.draw_to_bitmap(rc.right as u32, rc.bottom as u32).map_err(|e| e.to_string())?;
                        let option = |name: &str| args.iter().find_map(|arg| arg.strip_prefix(name));
                        if let Some(tab) = option("--tab=").and_then(|t| ribbon::TABS.get(t.parse::<usize>().ok()?)) {
                            a.tab = tab.0;
                        }
                        a.settings.ribbon_folded = args.iter().any(|arg| arg == "--fold");
                        if let Some(cells) = option("--select=") {
                            a.goto(cells);
                        }
                        a.layout();
                        a.paint().map_err(|e| e.to_string())?;
                        if let Some(part) = option("--show=") {
                            show_part(a, part, option("--type="))?;
                            a.layout();
                            a.paint().map_err(|e| e.to_string())?;
                        }
                        return a.gfx.save_png(png).map_err(|e| e.to_string());
                    }
                    if let (true, Some(f)) = (times, &file) {
                        return bench::run(a, f, snap_sheet.as_deref());
                    }
                    smoke_workspace(a)?;
                    smoke_scene(a)?;
                    pop::smoke(a)?;
                    findbar::smoke(a)?;
                    frame::smoke(a)
                });
                let r = match r {
                    Some(Ok(())) if snapshot.is_none() && !times => Some(notice::smoke(hwnd).and_then(|()| extra::smoke_live(hwnd))),
                    r => r,
                };
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return match r {
                    Some(Ok(())) => 0,
                    Some(Err(e)) => {
                        eprintln!("smoke test failed: {e}");
                        3
                    }
                    None => 3,
                };
            }
            match file {
                Some(f) => open_path(hwnd, &f),
                None => {
                    offer_recovery(hwnd);
                    with(|a| {
                        if a.settings.start_screen && !a.view.modified {
                            start::toggle(a);
                        }
                    });
                }
            }
            if with(|a| a.settings.auto_update) == Some(true) {
                start_update_check(hwnd, false, true);
            }
            let mut msg = MSG::default();
            unsafe {
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if console::pre_translate(&msg) {
                        continue;
                    }
                    // Alt with a letter opens a menu from anywhere in the window
                    if msg.message == WM_SYSKEYDOWN && GetAncestor(msg.hwnd, GA_ROOT) == hwnd && with(|a| frame::alt_key(a, msg.wParam.0 as u16)) == Some(true)
                    {
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            0
        }
        Err(e) => {
            sys::error(HWND::default(), &format!("AegisSheet을(를) 시작하지 못했습니다: {e}"));
            2
        }
    }
}

fn create(smoke: bool) -> windows::core::Result<HWND> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let inst = GetModuleHandleW(None)?;
        let class = w!("AegisSheetRust");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(inst, PCWSTR(1 as _)).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let settings = if smoke { Settings::default() } else { Settings::load() };
        theme::set(settings.dark);
        let hwnd = CreateWindowExW(
            WS_EX_ACCEPTFILES,
            class,
            w!("AegisSheet"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            800,
            None,
            None,
            inst,
            None,
        )?;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let s = dpi as f32 / 96.0;
        if !smoke || dpi != 96 {
            // Keep hidden test scenes large enough for the inspector at high DPI.
            let _ = SetWindowPos(hwnd, None, 0, 0, (1280.0 * s) as i32, (800.0 * s) as i32, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        let child = |class: PCWSTR, ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, id: usize| {
            CreateWindowExW(ex, class, PCWSTR::null(), WS_CHILD | WS_VISIBLE | style, 0, 0, 10, 10, hwnd, HMENU(id as _), inst, None)
        };
        let es = WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        // the cell editor and the formula bar take Alt+Enter line breaks
        let ml = WINDOW_STYLE((ES_MULTILINE | ES_AUTOHSCROLL | ES_AUTOVSCROLL) as u32);
        let editor = child(w!("EDIT"), WINDOW_EX_STYLE(0), ml, ID_EDITOR)?;
        let bar = child(w!("EDIT"), WINDOW_EX_STYLE(0), ml, ID_BAR)?;
        let namebox = child(w!("EDIT"), WINDOW_EX_STYLE(0), es, ID_NAMEBOX)?;
        let pop_edit = child(w!("EDIT"), WINDOW_EX_STYLE(0), es, ID_POP_EDIT)?;
        let find_edit = child(w!("EDIT"), WINDOW_EX_STYLE(0), es, ID_FIND_EDIT)?;
        let with_edit = child(w!("EDIT"), WINDOW_EX_STYLE(0), es, ID_WITH_EDIT)?;
        theme::placeholder(find_edit, "찾을 내용");
        theme::placeholder(with_edit, "바꿀 내용");
        theme::apply(hwnd);
        let _ = SetWindowSubclass(editor, Some(editor_proc), ID_EDITOR, 0);
        let _ = SetWindowSubclass(bar, Some(editor_proc), ID_BAR, 0);
        let _ = SetWindowSubclass(namebox, Some(name_proc), ID_NAMEBOX, 0);
        let _ = SetWindowSubclass(pop_edit, Some(pop::edit_proc), ID_POP_EDIT, 0);
        let _ = SetWindowSubclass(find_edit, Some(findbar::edit_proc), ID_FIND_EDIT, 0);
        let _ = SetWindowSubclass(with_edit, Some(findbar::edit_proc), ID_WITH_EDIT, 1);
        DragAcceptFiles(hwnd, true);

        let mut wb = Workbook::new();
        let extra = aegis_core::formula::registry::default_third_party_package_ids();
        let vis = Some(settings.packages.to_visible_set(extra));
        wb.registry.set_visible_packages(vis.clone());
        aegis_core::formula::registry::set_default_visible_packages(vis);
        let mut view = View::new(wb);
        view.zoom = settings.zoom;
        let gfx = Gfx::new(dpi as f32, view.zoom)?;
        let ui = inspect::Ui::new(settings.inspector, settings.inspector_ratio, settings.kpi_bar);
        let mut app = App {
            hwnd,
            editor,
            bar,
            namebox,
            pop_edit,
            find_edit,
            with_edit,
            gfx,
            view,
            ks: KeyStore::new(),
            mode: Mode::Ready,
            bar_editing: false,
            name_editing: false,
            status: String::new(),
            status_err: false,
            dpi,
            font: HFONT::default(),
            editor_font: HFONT::default(),
            drag: Drag::None,
            drag_delta: (0.0, 0.0),
            turns: Default::default(),
            pal: theme::palette(settings.dark),
            settings,
            smoke,
            tab: ribbon::Tab::Home,
            hover: None,
            tip: None,
            pop: None,
            anchor: None,
            find: None,
            start: None,
            fonts: Vec::new(),
            recent_colors: Vec::new(),
            recent_commands: Vec::new(),
            stats: Default::default(),
            chart_sel: None,
            fill_to: None,
            find_text: String::new(),
            last_fill: 0xFFFF00,
            point: None,
            last_font: 0xC00000,
            recovery: None,
            update: Arc::new(Mutex::new(None)),
            ui,
            suggest: None,
            painter: None,
            tag: None,
            consoles: console::Consoles::default(),
            bi_schedule: Default::default(),
        };
        app.make_font();
        APP.with(|a| *a.borrow_mut() = Some(app));
        with(|a| {
            a.layout();
            packages_ui::sync_bi_timer(a);
            a.refresh(false);
            a.say("셀에 바로 입력하거나 =로 수식을 시작하세요.", false);
        });
        if !smoke {
            SetTimer(hwnd, TIMER_AUTOSAVE, settings::AUTOSAVE_MINUTES * 60 * 1000, None);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = UpdateWindow(hwnd);
        }
        if !smoke {
            let _ = SetFocus(editor);
        }
        Ok(hwnd)
    }
}
