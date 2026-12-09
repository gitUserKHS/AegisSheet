//! The Win32 window: layout, Direct2D painting, mouse and keyboard, the in-cell editor and the
//! formula bar (native EDIT controls, so IME composition such as Korean works as in any text box),
//! menus, files and the update check.
//!
//! The app lives in a thread-local `RefCell`. Win32 calls back into the window procedure while a
//! handler is running (SetWindowText, SetFocus, modal dialogs); those nested calls find the app
//! busy and fall back to the default behaviour. Handlers therefore run dialogs only after letting
//! go of the app (see `command`).

mod gfx;
mod sys;

use crate::files;
use crate::model::{Align, View, MAX_COLS, MAX_ROWS};
use crate::updater;
use aegis_core::{CellCoord, Workbook, LOCKED_TEXT};
use aegis_security::KeyStore;
use gfx::{Font, Gfx, Palette};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use sys::{pcwstr, wide, window_text, EM_SETSEL, WM_SETFONT};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, InvalidateRect, UpdateWindow, ValidateRect, HFONT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::SetScrollInfo;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, SetWindowSubclass, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;

// ---- layout (device-independent pixels) ----------------------------------------------------------

const BAR_H: f32 = 36.0;
const COL_HDR_H: f32 = 24.0;
const ROW_HDR_W: f32 = 56.0;
const TAB_H: f32 = 30.0;
const STATUS_H: f32 = 24.0;
const SB: f32 = 17.0;
const NAME_W: f32 = 96.0;

// ---- menu commands -------------------------------------------------------------------------------

const ID_NEW: usize = 100;
const ID_OPEN: usize = 101;
const ID_SAVE: usize = 102;
const ID_SAVE_AS: usize = 103;
const ID_EXIT: usize = 104;
const ID_UNDO: usize = 110;
const ID_REDO: usize = 111;
const ID_CUT: usize = 112;
const ID_COPY: usize = 113;
const ID_PASTE: usize = 114;
const ID_DELETE: usize = 115;
const ID_SELECT_ALL: usize = 116;
const ID_GOTO: usize = 117;
const ID_ZOOM_IN: usize = 120;
const ID_ZOOM_OUT: usize = 121;
const ID_ZOOM_100: usize = 122;
const ID_FREEZE: usize = 123;
const ID_DARK: usize = 124;
const ID_NEW_SHEET: usize = 130;
const ID_STEM: usize = 131;
const ID_RECALC: usize = 132;
const ID_UNLOCK: usize = 133;
const ID_CHECK_UPDATE: usize = 140;
const ID_ABOUT: usize = 141;

const ID_EDITOR: usize = 900;
const ID_BAR: usize = 901;
const ID_NAMEBOX: usize = 902;
const ID_VSCROLL: usize = 903;
const ID_HSCROLL: usize = 904;

const WM_APP_UPDATE: u32 = WM_APP + 1;
const EN_CHANGE: u32 = 0x0300;
const EN_SETFOCUS: u32 = 0x0100;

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
    ColWidth { col: u32, x0: f32, w0: f32 },
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Lay {
    w: f32,
    h: f32,
    cells_x: f32,
    cells_y: f32,
    cells_w: f32,
    cells_h: f32,
    grid_bottom: f32,
    tabs_w: f32,
}

enum UpdateMsg {
    Checked(Result<updater::Outcome, String>),
    Downloaded(Result<updater::Outcome, String>),
}

struct App {
    hwnd: HWND,
    editor: HWND,
    bar: HWND,
    namebox: HWND,
    vscroll: HWND,
    hscroll: HWND,
    gfx: Gfx,
    view: View,
    ks: KeyStore,
    mode: Mode,
    bar_editing: bool,
    status: String,
    status_err: bool,
    dpi: u32,
    font: HFONT,
    drag: Drag,
    pal: Palette,
    dark: bool,
    tabs: Vec<(usize, f32, f32)>,
    plus_tab: (f32, f32),
    update: Arc<Mutex<Option<UpdateMsg>>>,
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
        let grid_bottom = (h - STATUS_H - TAB_H).max(BAR_H + COL_HDR_H + 20.0);
        let cells_y = BAR_H + COL_HDR_H;
        Lay {
            w,
            h,
            cells_x: ROW_HDR_W,
            cells_y,
            cells_w: (w - ROW_HDR_W - SB).max(10.0),
            cells_h: (grid_bottom - cells_y).max(10.0),
            grid_bottom,
            tabs_w: (w * 0.6).max(200.0).min(w - 80.0),
        }
    }

    fn make_font(&mut self) {
        unsafe {
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font);
            }
            let h = -((14.0 * self.view.zoom.min(1.5) * self.scale()).round() as i32);
            self.font = CreateFontW(h, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"));
            for c in [self.editor, self.bar, self.namebox] {
                SendMessageW(c, WM_SETFONT, WPARAM(self.font.0 as usize), LPARAM(1));
            }
        }
    }

    /// Places the child controls; call after a resize, a DPI change or a scroll.
    fn layout(&mut self) {
        let l = self.lay();
        let s = self.scale();
        let p = |v: f32| (v * s).round() as i32;
        unsafe {
            let _ = MoveWindow(self.namebox, p(6.0), p(6.0), p(NAME_W), p(24.0), true);
            let fx = 6.0 + NAME_W + 34.0;
            let _ = MoveWindow(self.bar, p(fx), p(6.0), p((l.w - fx - 6.0).max(40.0)), p(24.0), true);
            let _ = MoveWindow(self.vscroll, p(l.w - SB), p(BAR_H), p(SB), p(l.grid_bottom - BAR_H), true);
            let hy = l.grid_bottom + (TAB_H - SB) / 2.0;
            let _ = MoveWindow(self.hscroll, p(l.tabs_w), p(hy), p((l.w - l.tabs_w - SB).max(20.0)), p(SB), true);
        }
        self.place_editor();
        self.update_scrollbars();
    }

    /// Rectangle of a visible cell in the cell area, in DIPs relative to the window.
    fn cell_rect(&self, at: CellCoord) -> Option<(f32, f32, f32, f32)> {
        let l = self.lay();
        let (_, x, w) = self.view.visible_cols(l.cells_w).into_iter().find(|c| c.0 == at.col)?;
        let (_, y) = self.view.visible_rows(l.cells_h).into_iter().find(|r| r.0 == at.row)?;
        Some((l.cells_x + x, l.cells_y + y, w, self.view.row_h()))
    }

    /// The in-cell editor sits on the active cell while editing; otherwise it is an empty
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
                (_, Some((x, y, w, h))) if !self.bar_editing => {
                    let need = self.gfx.measure(&window_text(self.editor), Font::CellLeft) + 16.0;
                    let l = self.lay();
                    let w = w.max(need).min(l.cells_x + l.cells_w - x).max(w);
                    let _ = MoveWindow(self.editor, (x * s) as i32 + 1, (y * s) as i32 + 1, (w * s) as i32 - 2, (h * s) as i32 - 2, true);
                }
                _ => {
                    let _ = MoveWindow(self.editor, 0, 0, 0, 0, false);
                }
            }
        }
    }

    fn update_scrollbars(&self) {
        let l = self.lay();
        let v = &self.view;
        let (rows, cols) = v.sheet().used_size();
        let page_r = (l.cells_h / v.row_h()).max(1.0) as i32;
        let page_c = v.visible_cols(l.cells_w).len().max(1) as i32;
        let set = |h: HWND, pos: i32, max: i32, page: i32| {
            let si = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: max,
                nPage: page as u32,
                nPos: pos,
                nTrackPos: 0,
            };
            unsafe {
                SetScrollInfo(h, SB_CTL, &si, true);
            }
        };
        let max_r = (rows as i64).max(v.top as i64 + page_r as i64).saturating_add(page_r as i64).min(MAX_ROWS as i64) as i32;
        let max_c = (cols as i64).max(v.left as i64 + page_c as i64).saturating_add(page_c as i64).min(MAX_COLS as i64) as i32;
        set(self.vscroll, v.top as i32, max_r, page_r);
        set(self.hscroll, v.left as i32, max_c, page_c);
    }

    fn update_title(&self) {
        let name = self.view.path.as_ref().and_then(|p| p.file_name()).map_or("Untitled".into(), |n| n.to_string_lossy().into_owned());
        let t = format!("{}{name} - AegisSheet", if self.view.modified { "* " } else { "" });
        sys::set_window_text(self.hwnd, &t);
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    /// After the selection or the data changed: scroll, the name box, the formula bar, the
    /// editor, the scrollbars and the title follow.
    fn refresh(&mut self, follow: bool) {
        if follow {
            let l = self.lay();
            self.view.ensure_visible(l.cells_w, l.cells_h);
        }
        sys::set_window_text(self.namebox, &self.view.selection_label());
        if !self.bar_editing && self.mode == Mode::Ready {
            sys::set_window_text(self.bar, &self.view.input(self.view.cursor));
        }
        self.place_editor();
        self.update_scrollbars();
        self.update_title();
        self.invalidate();
    }

    fn say(&mut self, msg: impl Into<String>, err: bool) {
        self.status = msg.into();
        self.status_err = err;
        self.invalidate();
    }

    // ---- editing -------------------------------------------------------------------------------

    /// Starts editing the active cell. `keep`: start from its content (F2) instead of empty.
    fn begin_edit(&mut self, mode: Mode, keep: bool) -> bool {
        let at = self.view.cursor;
        let input = self.view.input(at);
        if input == LOCKED_TEXT {
            self.say(format!("{} is in a locked encrypted column: Data > Unlock encrypted columns", at.to_a1()), true);
            return false;
        }
        self.mode = mode;
        self.bar_editing = false;
        let text = if keep { input } else { String::new() };
        sys::set_window_text(self.editor, &text);
        sys::set_window_text(self.bar, &text);
        let n = text.encode_utf16().count();
        unsafe {
            SendMessageW(self.editor, EM_SETSEL, WPARAM(n), LPARAM(n as isize));
        }
        self.place_editor();
        self.invalidate();
        true
    }

    /// Writes the edited text into the active cell. On a rejected value the edit stays open.
    fn commit(&mut self) -> bool {
        if self.mode == Mode::Ready {
            return true;
        }
        let text = window_text(if self.bar_editing { self.bar } else { self.editor });
        let at = self.view.cursor;
        match self.view.set_input(at, &text) {
            Ok(_) => {
                self.end_edit();
                self.say("", false);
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
        sys::set_window_text(self.editor, "");
        unsafe {
            let _ = SetFocus(self.editor);
        }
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
        let (ctrl, shift) = (key_down(VK_CONTROL), key_down(VK_SHIFT));
        let l = self.lay();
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
                let n = v.wb.sheets().len();
                let i = if vk == VK_PRIOR { (v.sheet + n - 1) % n } else { (v.sheet + 1) % n };
                v.select_sheet(i);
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
                self.after_change(r);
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
            VK_F9 => {
                self.command_inline(ID_RECALC);
                return true;
            }
            _ if ctrl => {
                let id = match vk.0 as u8 {
                    b'A' => ID_SELECT_ALL,
                    b'C' => ID_COPY,
                    b'X' => ID_CUT,
                    b'V' => ID_PASTE,
                    b'Z' => ID_UNDO,
                    b'Y' => ID_REDO,
                    b'S' if shift => ID_SAVE_AS,
                    b'S' => ID_SAVE,
                    b'O' => ID_OPEN,
                    b'N' => ID_NEW,
                    b'G' => ID_GOTO,
                    _ => return false,
                };
                post_command(self.hwnd, id);
                return true;
            }
            _ => return false,
        }
        self.refresh(true);
        true
    }

    /// Keys while editing in the cell. Returns true when handled.
    fn edit_key(&mut self, vk: VIRTUAL_KEY) -> bool {
        let shift = key_down(VK_SHIFT);
        match vk {
            VK_RETURN if !key_down(VK_MENU) => {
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
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN if self.mode == Mode::Enter => {
                if self.commit() {
                    self.grid_key(vk);
                }
                true
            }
            _ => false,
        }
    }

    fn after_change(&mut self, r: Result<usize, String>) {
        match r {
            Ok(_) => self.say("", false),
            Err(e) => self.say(e, true),
        }
        self.refresh(false);
    }

    // ---- mouse ---------------------------------------------------------------------------------

    fn on_down(&mut self, x: f32, y: f32, double: bool) {
        let l = self.lay();
        if self.mode != Mode::Ready && !self.commit() {
            return;
        }
        unsafe {
            let _ = SetFocus(self.editor);
        }
        let shift = key_down(VK_SHIFT);
        // sheet tabs
        if y >= l.grid_bottom && y < l.grid_bottom + TAB_H && x < l.tabs_w {
            if x >= self.plus_tab.0 && x < self.plus_tab.1 {
                let r = self.view.add_sheet();
                self.after_change(r.map(|_| 0));
            } else if let Some(&(i, _, _)) = self.tabs.iter().find(|t| x >= t.1 && x < t.2) {
                self.view.select_sheet(i);
                self.refresh(false);
            }
            return;
        }
        if y < BAR_H || y >= l.grid_bottom || x >= l.cells_x + l.cells_w {
            return;
        }
        let in_col_hdr = y < l.cells_y;
        let in_row_hdr = x < l.cells_x;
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
        if let Some(at) = self.view.hit(x - l.cells_x, y - l.cells_y, l.cells_w, l.cells_h) {
            if double && at == self.view.cursor {
                self.begin_edit(Mode::Edit, true);
                return;
            }
            self.view.set_cursor(at, shift);
            self.drag = Drag::Cells;
            unsafe { SetCapture(self.hwnd) };
            self.refresh(true);
        }
    }

    /// The column whose right edge is under `x` in the header (for resizing).
    fn col_border(&self, x: f32) -> Option<(u32, f32)> {
        let l = self.lay();
        self.view.visible_cols(l.cells_w).into_iter().find(|&(_, cx, w)| (l.cells_x + cx + w - x).abs() <= 4.0).map(|(c, _, w)| (c, w))
    }

    fn on_move(&mut self, x: f32, y: f32) {
        let l = self.lay();
        match self.drag {
            Drag::None => {}
            Drag::ColWidth { col, x0, w0 } => {
                self.view.set_col_w(col, (w0 + x - x0).max(8.0));
                self.update_title();
                self.place_editor();
                self.invalidate();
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

    fn on_up(&mut self) {
        if self.drag != Drag::None {
            self.drag = Drag::None;
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    fn on_wheel(&mut self, delta: i32) {
        let steps = delta as f32 / 120.0;
        if key_down(VK_CONTROL) {
            self.set_zoom(self.view.zoom + steps * 0.1);
            return;
        }
        if key_down(VK_SHIFT) {
            self.view.scroll_by(0, -(steps * 3.0).round() as i64);
        } else {
            self.view.scroll_by(-(steps * 3.0).round() as i64, 0);
        }
        self.place_editor();
        self.update_scrollbars();
        self.invalidate();
    }

    fn on_scroll(&mut self, bar: HWND, code: u32) {
        let vertical = bar == self.vscroll;
        let l = self.lay();
        let page = if vertical { self.view.page_rows(l.cells_h) } else { (self.view.visible_cols(l.cells_w).len() as i64 - 1).max(1) };
        let cur = if vertical { self.view.top as i64 } else { self.view.left as i64 };
        let target = match SCROLLBAR_COMMAND(code as i32) {
            SB_LINEUP => cur - 1,
            SB_LINEDOWN => cur + 1,
            SB_PAGEUP => cur - page,
            SB_PAGEDOWN => cur + page,
            SB_TOP => 0,
            SB_THUMBTRACK | SB_THUMBPOSITION => {
                let mut si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_TRACKPOS, ..Default::default() };
                unsafe {
                    let _ = GetScrollInfo(bar, SB_CTL, &mut si);
                }
                si.nTrackPos as i64
            }
            _ => return,
        };
        if vertical {
            self.view.scroll_by(target - cur, 0);
        } else {
            self.view.scroll_by(0, target - cur);
        }
        self.place_editor();
        self.update_scrollbars();
        self.invalidate();
    }

    fn set_zoom(&mut self, z: f32) {
        self.view.zoom = (z * 10.0).round().clamp(5.0, 30.0) / 10.0;
        let _ = self.gfx.make_formats(self.view.zoom);
        self.make_font();
        self.refresh(true);
        self.say(format!("Zoom {}%", (self.view.zoom * 100.0).round()), false);
    }

    /// Fits a column to the widest value among its first 5,000 used rows.
    fn autofit(&mut self, col: u32) {
        let (rows, _) = self.view.sheet().used_size();
        let mut w: f32 = 40.0;
        for r in 0..rows.min(5000) {
            let (text, _) = self.view.shown(CellCoord::new(r, col));
            if !text.is_empty() {
                w = w.max(self.gfx.measure(&text, Font::CellLeft) + 14.0);
            }
        }
        self.view.set_col_w(col, w.min(800.0 * self.view.zoom));
        self.refresh(false);
    }

    // ---- painting ------------------------------------------------------------------------------

    fn paint(&mut self) -> windows::core::Result<()> {
        self.gfx.begin(self.hwnd)?;
        let l = self.lay();
        let p = self.pal;
        let g = &self.gfx;
        let v = &self.view;
        g.clear(p.bg);

        // formula bar strip
        g.fill(0.0, 0.0, l.w, BAR_H, p.panel, 1.0);
        let fx = 6.0 + NAME_W;
        g.text("fx", Font::UiCenter, fx + 4.0, 6.0, fx + 30.0, 30.0, if self.mode == Mode::Ready { p.muted } else { p.accent });
        g.line(0.0, BAR_H - 0.5, l.w, BAR_H - 0.5, p.strong, 1.0);

        let cols = v.visible_cols(l.cells_w);
        let rows = v.visible_rows(l.cells_h);
        let rh = v.row_h();
        let sel = v.selection();
        let (fr, fc) = v.frozen();

        // column headers
        g.fill(0.0, BAR_H, l.w - SB, l.cells_y, p.header, 1.0);
        for &(c, x, w) in &cols {
            let x0 = l.cells_x + x;
            let on = c >= sel.c0 && c <= sel.c1;
            if on {
                g.fill(x0, BAR_H, x0 + w, l.cells_y, p.header_sel, 1.0);
                g.line(x0, l.cells_y - 1.0, x0 + w, l.cells_y - 1.0, p.sel_border, 2.0);
            }
            let sch = v.sheet().column(c);
            let mut label = aegis_core::value::col_name(c);
            if let Some(cs) = sch {
                if cs.name != label && !cs.name.is_empty() {
                    label = format!("{label} · {}", cs.name);
                }
                if cs.encrypted {
                    label.push_str(" 🔒");
                }
            }
            g.text(&label, Font::Header, x0 + 2.0, BAR_H, x0 + w - 2.0, l.cells_y, if on { p.text } else { p.muted });
            g.line(x0 + w - 0.5, BAR_H + 4.0, x0 + w - 0.5, l.cells_y, p.strong, 1.0);
        }
        // row headers
        g.fill(0.0, l.cells_y, l.cells_x, l.grid_bottom, p.header, 1.0);
        for &(r, y) in &rows {
            let y0 = l.cells_y + y;
            let on = r >= sel.r0 && r <= sel.r1;
            if on {
                g.fill(0.0, y0, l.cells_x, y0 + rh, p.header_sel, 1.0);
                g.line(l.cells_x - 1.0, y0, l.cells_x - 1.0, y0 + rh, p.sel_border, 2.0);
            }
            g.text(&(r + 1).to_string(), Font::Header, 2.0, y0, l.cells_x - 6.0, y0 + rh, if on { p.text } else { p.muted });
            g.line(4.0, y0 + rh - 0.5, l.cells_x, y0 + rh - 0.5, p.strong, 1.0);
        }
        g.line(l.cells_x - 0.5, BAR_H, l.cells_x - 0.5, l.grid_bottom, p.strong, 1.0);
        g.line(0.0, l.cells_y - 0.5, l.w - SB, l.cells_y - 0.5, p.strong, 1.0);

        // cells
        let (cx1, cy1) = (l.cells_x + l.cells_w, l.cells_y + l.cells_h);
        g.push_clip(l.cells_x, l.cells_y, cx1, cy1);
        for &(_, x, w) in &cols {
            let x0 = l.cells_x + x;
            g.line(x0 + w - 0.5, l.cells_y, x0 + w - 0.5, cy1, p.grid, 1.0);
        }
        for &(r, y) in &rows {
            let y0 = l.cells_y + y;
            g.line(l.cells_x, y0 + rh - 0.5, cx1, y0 + rh - 0.5, p.grid, 1.0);
            for &(c, x, w) in &cols {
                let at = CellCoord::new(r, c);
                let x0 = l.cells_x + x;
                if sel.contains(at) && at != v.cursor {
                    g.fill(x0, y0, x0 + w, y0 + rh, p.sel, p.sel_alpha);
                }
                if self.mode != Mode::Ready && at == v.cursor {
                    continue;
                }
                let (text, align) = v.shown(at);
                if text.is_empty() {
                    continue;
                }
                let (font, color) = match align {
                    Align::Left => (Font::CellLeft, p.text),
                    Align::Center => (Font::CellCenter, if v.is_error(at) { p.red } else { p.text }),
                    Align::Right => (Font::CellRight, p.text),
                };
                let color = if text == LOCKED_TEXT { p.muted } else { color };
                g.text(&text, font, x0 + 4.0, y0, x0 + w - 4.0, y0 + rh, color);
            }
        }
        // frozen pane dividers
        if fc > 0 {
            if let Some(&(_, x, w)) = cols.iter().find(|c| c.0 == fc - 1) {
                g.line(l.cells_x + x + w, l.cells_y, l.cells_x + x + w, cy1, p.strong, 2.0);
            }
        }
        if fr > 0 {
            if let Some(&(_, y)) = rows.iter().find(|r| r.0 == fr - 1) {
                g.line(l.cells_x, l.cells_y + y + rh, cx1, l.cells_y + y + rh, p.strong, 2.0);
            }
        }
        // selection outline (clipped to what is on screen)
        let in_c: Vec<_> = cols.iter().filter(|c| c.0 >= sel.c0 && c.0 <= sel.c1).collect();
        let in_r: Vec<_> = rows.iter().filter(|r| r.0 >= sel.r0 && r.0 <= sel.r1).collect();
        if let (Some(c0), Some(c1), Some(r0), Some(r1)) = (in_c.first(), in_c.last(), in_r.first(), in_r.last()) {
            let (x0, x1) = (l.cells_x + c0.1, l.cells_x + c1.1 + c1.2);
            let (y0, y1) = (l.cells_y + r0.1, l.cells_y + r1.1 + rh);
            g.frame(x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0, p.sel_border, 2.0);
            if sel.cell_count() > 1 {
                if let Some((ax, ay, aw, ah)) = self.cell_rect(v.cursor) {
                    g.frame(ax + 1.5, ay + 1.5, ax + aw - 1.5, ay + ah - 1.5, p.sel_border, 1.0);
                }
            }
            // fill handle
            if self.mode == Mode::Ready {
                g.fill(x1 - 4.0, y1 - 4.0, x1 + 2.0, y1 + 2.0, p.sel_border, 1.0);
            }
        }
        g.pop_clip();
        // corner box
        g.fill(0.0, BAR_H, l.cells_x, l.cells_y, p.header, 1.0);
        g.line(l.cells_x - 0.5, BAR_H, l.cells_x - 0.5, l.cells_y, p.strong, 1.0);

        // sheet tabs
        let ty = l.grid_bottom;
        g.fill(0.0, ty, l.w, ty + TAB_H, p.panel, 1.0);
        g.line(0.0, ty + 0.5, l.w, ty + 0.5, p.strong, 1.0);
        let mut x = 8.0;
        let mut tabs = Vec::new();
        for (i, s) in v.wb.sheets().iter().enumerate() {
            let w = (self.gfx.measure(&s.name, Font::UiBold) + 26.0).clamp(60.0, 220.0);
            if x + w > l.tabs_w - 36.0 {
                break;
            }
            let active = i == v.sheet;
            if active {
                g.fill(x, ty + 1.0, x + w, ty + TAB_H - 3.0, p.bg, 1.0);
                g.fill(x, ty + TAB_H - 5.0, x + w, ty + TAB_H - 3.0, p.sel_border, 1.0);
            }
            g.text(
                &s.name,
                if active { Font::UiBold } else { Font::UiCenter },
                x + 6.0,
                ty + 1.0,
                x + w - 6.0,
                ty + TAB_H - 4.0,
                if active { p.sel_border } else { p.text },
            );
            g.line(x + w + 0.5, ty + 7.0, x + w + 0.5, ty + TAB_H - 7.0, p.strong, 1.0);
            tabs.push((i, x, x + w));
            x += w + 2.0;
        }
        let plus = (x + 4.0, x + 30.0);
        g.text("+", Font::UiBold, plus.0, ty + 1.0, plus.1, ty + TAB_H - 3.0, p.muted);

        // status bar
        let sy = l.h - STATUS_H;
        g.fill(0.0, sy, l.w, l.h, p.panel, 1.0);
        g.line(0.0, sy + 0.5, l.w, sy + 0.5, p.strong, 1.0);
        let mode = match self.mode {
            Mode::Ready => "Ready",
            Mode::Enter => "Enter",
            Mode::Edit => "Edit",
        };
        g.text(mode, Font::Ui, 10.0, sy, 70.0, l.h, p.muted);
        let right = format!("{}    {}%", v.stats().unwrap_or_default(), (v.zoom * 100.0).round());
        let rw = self.gfx.measure(&right, Font::UiRight) + 20.0;
        g.text(&self.status, Font::Ui, 70.0, sy, (l.w - rw).max(80.0), l.h, if self.status_err { p.red } else { p.text });
        g.text(&right, Font::UiRight, l.w - rw, sy, l.w - 10.0, l.h, p.text);
        self.gfx.end()?;
        self.tabs = tabs;
        self.plus_tab = plus;
        Ok(())
    }

    // ---- commands that need no dialog ----------------------------------------------------------

    /// Runs a command that shows no dialog. Returns false for the dialog commands.
    fn command_inline(&mut self, id: usize) -> bool {
        match id {
            ID_UNDO | ID_REDO => {
                if self.mode != Mode::Ready {
                    self.cancel_edit();
                }
                let r = if id == ID_UNDO { self.view.undo() } else { self.view.redo() };
                match r {
                    Ok(Some(label)) => self.say(format!("{} {label}", if id == ID_UNDO { "Undid" } else { "Redid" }), false),
                    Ok(None) => self.say(if id == ID_UNDO { "Nothing to undo" } else { "Nothing to redo" }, false),
                    Err(e) => self.say(e, true),
                }
                self.refresh(true);
            }
            ID_COPY | ID_CUT => {
                let text = self.view.copy();
                if let Err(e) = sys::clipboard_set(self.hwnd, &text) {
                    self.say(e, true);
                } else if id == ID_CUT {
                    let r = self.view.clear_selection();
                    self.after_change(r);
                } else {
                    self.say(format!("Copied {}", self.view.selection().label()), false);
                }
            }
            ID_PASTE => {
                if let Some(text) = sys::clipboard_get(self.hwnd) {
                    let r = self.view.paste(&text);
                    self.after_change(r);
                    self.refresh(true);
                }
            }
            ID_DELETE => {
                let r = self.view.clear_selection();
                self.after_change(r);
            }
            ID_SELECT_ALL => {
                self.view.select_all();
                self.refresh(false);
            }
            ID_GOTO => unsafe {
                let _ = SetFocus(self.namebox);
                SendMessageW(self.namebox, EM_SETSEL, WPARAM(0), LPARAM(-1));
            },
            ID_ZOOM_IN => self.set_zoom(self.view.zoom + 0.1),
            ID_ZOOM_OUT => self.set_zoom(self.view.zoom - 0.1),
            ID_ZOOM_100 => self.set_zoom(1.0),
            ID_FREEZE => {
                let name = self.view.sheet_name();
                let at = self.view.cursor;
                if let Some(sh) = self.view.wb.sheet_mut(&name) {
                    if sh.frozen_rows > 0 || sh.frozen_cols > 0 {
                        sh.frozen_rows = 0;
                        sh.frozen_cols = 0;
                    } else {
                        sh.frozen_rows = at.row.min(50);
                        sh.frozen_cols = at.col.min(20);
                    }
                }
                self.view.modified = true;
                self.refresh(true);
            }
            ID_DARK => {
                self.dark = !self.dark;
                self.pal = if self.dark { gfx::DARK } else { gfx::LIGHT };
                self.invalidate();
            }
            ID_NEW_SHEET => {
                let r = self.view.add_sheet();
                self.after_change(r.map(|_| 0));
            }
            ID_RECALC => {
                let n = self.view.wb.recalc();
                self.say(format!("Recalculated {n} formula(s)"), false);
                self.refresh(false);
            }
            _ => return false,
        }
        true
    }

    fn goto(&mut self, text: &str) {
        let text = text.trim();
        let (sheet, addr) = match text.rsplit_once('!') {
            Some((s, a)) => (Some(s.trim_matches('\'')), a),
            None => (None, text),
        };
        if let Some(s) = sheet {
            match self.view.wb.sheet_index(s) {
                Some(i) => self.view.select_sheet(i),
                None => return self.say(format!("No sheet named '{s}'"), true),
            }
        }
        let (a, b) = addr.split_once(':').unwrap_or((addr, addr));
        match (CellCoord::from_a1(a), CellCoord::from_a1(b)) {
            (Some(a), Some(b)) => {
                self.view.select(a, b);
                self.say("", false);
            }
            _ => self.say(format!("'{text}' is not a cell address"), true),
        }
        self.refresh(true);
    }

    fn open_workbook(&mut self, wb: Workbook, ks: KeyStore, path: Option<PathBuf>) {
        let zoom = self.view.zoom;
        self.view = View::new(wb);
        self.view.zoom = zoom;
        self.view.path = path;
        self.ks = ks;
        self.mode = Mode::Ready;
        self.refresh(false);
    }
}

impl View {
    fn selection_label(&self) -> String {
        let sel = self.selection();
        if sel.cell_count() == 1 {
            self.cursor.to_a1()
        } else if sel.r0 == 0 && sel.r1 == MAX_ROWS - 1 && sel.c0 == 0 && sel.c1 == MAX_COLS - 1 {
            "All".into()
        } else {
            format!("{}R x {}C", sel.rows(), sel.cols())
        }
    }
}

fn post_command(hwnd: HWND, id: usize) {
    unsafe {
        let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(id), LPARAM(0));
    }
}

// ---- commands with dialogs (run without holding the app) ------------------------------------------

/// Offers to save unsaved changes. False: the user cancelled.
fn confirm_discard(hwnd: HWND) -> bool {
    let Some((modified, name)) = with(|a| {
        if a.mode != Mode::Ready {
            a.commit();
        }
        (a.view.modified, a.view.path.as_ref().and_then(|p| p.file_name()).map_or("Untitled".into(), |n| n.to_string_lossy().into_owned()))
    }) else {
        return false;
    };
    if !modified {
        return true;
    }
    match sys::message(hwnd, &format!("Save changes to {name}?"), "AegisSheet", MB_YESNOCANCEL | MB_ICONQUESTION) {
        IDYES => save(hwnd, false),
        IDNO => true,
        _ => false,
    }
}

fn save(hwnd: HWND, ask: bool) -> bool {
    let Some((path, sheet)) = with(|a| {
        if a.mode != Mode::Ready {
            a.commit();
        }
        (a.view.path.clone(), a.view.sheet_name())
    }) else {
        return false;
    };
    let path = match path {
        Some(p) if !ask => p,
        p => {
            let initial = p.as_ref().map(|p| p.with_extension("aegis").to_string_lossy().into_owned());
            match sys::save_dialog(hwnd, initial.as_deref()) {
                Some(p) => p,
                None => return false,
            }
        }
    };
    let r = with(|a| {
        files::save(&a.view.wb, &a.ks, &path, &sheet).map(|note| (note, a)).map(|(note, a)| {
            a.view.mark_saved(path.clone());
            a.say(format!("{}: {note}", path.display()), false);
            a.update_title();
        })
    });
    match r {
        Some(Ok(())) => true,
        Some(Err(e)) => {
            sys::error(hwnd, &format!("Could not save {}:\n{e}", path.display()));
            false
        }
        None => false,
    }
}

fn open_path(hwnd: HWND, path: &Path) {
    let mut ks = KeyStore::new();
    match files::load(path, &mut ks) {
        Ok((wb, notes)) => {
            with(|a| {
                a.open_workbook(wb, ks, Some(path.to_path_buf()));
                let note = notes.first().cloned().unwrap_or_else(|| format!("Opened {}", path.display()));
                a.say(note, false);
            });
        }
        Err(e) => sys::error(hwnd, &format!("Could not open {}:\n{e}", path.display())),
    }
}

fn unlock(hwnd: HWND) {
    let Some((ids, font, scale)) = with(|a| (a.ks.metadata().keys().cloned().collect::<Vec<_>>(), a.font, a.scale())) else { return };
    if ids.is_empty() {
        sys::message(hwnd, "This workbook has no encrypted columns.", "AegisSheet", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let label = format!("Passphrase for key(s): {}", ids.join(", "));
    let Some(pass) = sys::prompt(hwnd, "Unlock encrypted columns", &label, "", true, font, scale) else { return };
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
        a.say(format!("Unlocked key(s): {}", opened.join(", ")), false);
        a.refresh(false);
        Ok(())
    });
    if let Some(Err(e)) = r {
        sys::error(hwnd, &format!("Could not unlock: {e}"));
    }
}

fn start_update_check(hwnd: HWND, download: bool) {
    let Some(slot) = with(|a| {
        a.say(if download { "Downloading the update..." } else { "Checking for updates..." }, false);
        a.update.clone()
    }) else {
        return;
    };
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("AegisSheet").join("updates");
        let r = updater::check(env!("CARGO_PKG_VERSION"), &dir, download, sys::is_installed_copy(), &sys::https_get);
        let msg = if download { UpdateMsg::Downloaded(r) } else { UpdateMsg::Checked(r) };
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
        UpdateMsg::Checked(Err(e)) | UpdateMsg::Downloaded(Err(e)) => {
            with(|a| a.say(format!("Update check failed: {e}"), true));
        }
        UpdateMsg::Checked(Ok(o)) if !o.update_available => {
            with(|a| a.say(format!("AegisSheet {} is up to date (latest release {})", env!("CARGO_PKG_VERSION"), o.latest), false));
        }
        UpdateMsg::Checked(Ok(o)) => {
            with(|a| a.say(format!("Version {} is available: {}", o.latest, o.html_url), false));
            let notes: String = o.notes.chars().take(600).collect();
            let q = format!(
                "AegisSheet {} is available (you have {}).\n{}\n\n{notes}\n\nDownload and verify it now?",
                o.latest,
                env!("CARGO_PKG_VERSION"),
                o.html_url
            );
            if sys::message(hwnd, &q, "Update", MB_YESNO | MB_ICONINFORMATION) == IDYES {
                start_update_check(hwnd, true);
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
            with(|a| a.say(format!("Verified {} (SHA-256 {}...)", path.display(), &o.sha256[..12]), false));
            let what = if o.is_installer { "Run the installer now? AegisSheet closes while it installs." } else { "Show the downloaded ZIP in Explorer?" };
            if sys::message(hwnd, &format!("Version {} was downloaded and its SHA-256 checked.\n\n{what}", o.latest), "Update", MB_YESNO | MB_ICONINFORMATION)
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

fn command(hwnd: HWND, id: usize) {
    if with(|a| {
        if a.mode != Mode::Ready && !matches!(id, ID_UNDO | ID_REDO | ID_ZOOM_IN | ID_ZOOM_OUT | ID_ZOOM_100 | ID_DARK) && !a.commit() {
            return true;
        }
        a.command_inline(id)
    }) == Some(true)
    {
        return;
    }
    match id {
        ID_NEW => {
            if confirm_discard(hwnd) {
                with(|a| {
                    a.open_workbook(Workbook::new(), KeyStore::new(), None);
                    a.say("New workbook", false);
                });
            }
        }
        ID_STEM => {
            if confirm_discard(hwnd) {
                with(|a| {
                    a.open_workbook(Workbook::stem_template(), KeyStore::new(), None);
                    a.say("STEM model: Lotka-Volterra predator-prey (Control, Formula, Buffer, Dashboard)", false);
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
        ID_SAVE => {
            let native = with(|a| a.view.path.as_ref().is_some_and(|p| files::is_native(p))).unwrap_or(true);
            save(hwnd, false);
            if !native {
                with(|a| a.say(format!("{} (only .aegis keeps history, branches and encryption)", a.status), false));
            }
        }
        ID_SAVE_AS => {
            save(hwnd, true);
        }
        ID_EXIT => unsafe {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        ID_UNLOCK => unlock(hwnd),
        ID_CHECK_UPDATE => start_update_check(hwnd, false),
        ID_ABOUT => {
            let text = format!(
                "AegisSheet {} (Rust)\n\nSpreadsheet with exact Decimal128 arithmetic, units, a STEM toolkit (ODE, Monte Carlo, optimisation, linear algebra), column encryption and an audited edit history.\n\nMIT License",
                env!("CARGO_PKG_VERSION")
            );
            sys::message(hwnd, &text, "About AegisSheet", MB_OK | MB_ICONINFORMATION);
        }
        _ => {}
    }
}

// ---- window procedures ------------------------------------------------------------------------------

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let dip = |lp: LPARAM| with(|a| (lo(lp.0) as f32 / a.scale(), hi(lp.0) as f32 / a.scale()));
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
        WM_MOUSEMOVE => {
            if let Some((x, y)) = dip(lp) {
                with(|a| a.on_move(x, y));
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            with(|a| a.on_up());
            return LRESULT(0);
        }
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            let resize = with(|a| {
                let (x, y) = (pt.x as f32 / a.scale(), pt.y as f32 / a.scale());
                matches!(a.drag, Drag::ColWidth { .. }) || ((BAR_H..BAR_H + COL_HDR_H).contains(&y) && a.col_border(x).is_some())
            });
            if resize == Some(true) {
                SetCursor(LoadCursorW(None, IDC_SIZEWE).unwrap_or_default());
                return LRESULT(1);
            }
        }
        WM_MOUSEWHEEL => {
            with(|a| a.on_wheel(hi(wp.0 as isize)));
            return LRESULT(0);
        }
        WM_VSCROLL | WM_HSCROLL => {
            with(|a| a.on_scroll(HWND(lp.0 as _), (wp.0 & 0xFFFF) as u32));
            return LRESULT(0);
        }
        WM_COMMAND => {
            let id = wp.0 & 0xFFFF;
            let code = ((wp.0 >> 16) & 0xFFFF) as u32;
            if lp.0 != 0 {
                // notifications from the child edit boxes
                match (id, code) {
                    (ID_EDITOR, EN_CHANGE) => {
                        with(|a| {
                            if a.mode != Mode::Ready && !a.bar_editing {
                                sys::set_window_text(a.bar, &window_text(a.editor));
                                a.place_editor();
                            }
                        });
                    }
                    (ID_BAR, EN_SETFOCUS) => {
                        with(|a| {
                            if !a.bar_editing && a.view.input(a.view.cursor) != LOCKED_TEXT {
                                a.mode = Mode::Edit;
                                a.bar_editing = true;
                                a.place_editor();
                                a.invalidate();
                            }
                        });
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            command(hwnd, id);
            return LRESULT(0);
        }
        WM_INITMENUPOPUP => {
            let menu = HMENU(wp.0 as _);
            with(|a| {
                let en = |id: usize, on: bool| {
                    let _ = EnableMenuItem(menu, id as u32, if on { MF_ENABLED } else { MF_GRAYED });
                };
                en(ID_UNDO, a.view.can_undo());
                en(ID_REDO, a.view.can_redo());
                for (id, verb, label, key) in [(ID_UNDO, "&Undo", a.view.undo_label(), "Ctrl+Z"), (ID_REDO, "&Redo", a.view.redo_label(), "Ctrl+Y")] {
                    let text = wide(&match label {
                        Some(l) => format!("{verb} {l}\t{key}"),
                        None => format!("{verb}\t{key}"),
                    });
                    let _ = ModifyMenuW(menu, id as u32, MF_BYCOMMAND | MF_STRING | if label.is_some() { MF_ENABLED } else { MF_GRAYED }, id, pcwstr(&text));
                }
                let _ = CheckMenuItem(menu, ID_DARK as u32, if a.dark { MF_CHECKED.0 } else { MF_UNCHECKED.0 });
                let frozen = a.view.frozen() != (0, 0);
                let label = wide(if frozen { "Unfreeze Panes" } else { "&Freeze Panes at Active Cell" });
                let _ = ModifyMenuW(menu, ID_FREEZE as u32, MF_BYCOMMAND | MF_STRING, ID_FREEZE, pcwstr(&label));
            });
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
            with(|a| {
                let _ = SetFocus(a.editor);
            });
            return LRESULT(0);
        }
        WM_CLOSE => {
            if confirm_discard(hwnd) {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Keyboard for the in-cell editor (which holds the focus whenever the grid is active).
unsafe extern "system" fn editor_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let handled = with(|a| if a.mode == Mode::Ready { a.grid_key(vk) } else { a.edit_key(vk) });
            if handled == Some(true) {
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            let ch = wp.0 as u32;
            let mode = with(|a| a.mode);
            if matches!(ch, 0x0D | 0x09 | 0x1B | 0x0A) || (mode == Some(Mode::Ready) && ch < 0x20) {
                return LRESULT(0); // handled on key-down; no beep
            }
            if mode == Some(Mode::Ready) && with(|a| a.begin_edit(Mode::Enter, false)) != Some(true) {
                return LRESULT(0);
            }
        }
        WM_IME_STARTCOMPOSITION => {
            if with(|a| a.mode) == Some(Mode::Ready) && with(|a| a.begin_edit(Mode::Enter, false)) != Some(true) {
                return LRESULT(0);
            }
        }
        WM_GETDLGCODE => return LRESULT(DLGC_WANTALLKEYS as isize),
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// Enter / Escape / Tab in the formula bar and the name box.
unsafe extern "system" fn field_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            if matches!(vk, VK_RETURN | VK_ESCAPE | VK_TAB) {
                with(|a| {
                    if id == ID_NAMEBOX {
                        if vk == VK_RETURN {
                            a.goto(&window_text(a.namebox));
                        }
                        let _ = SetFocus(a.editor);
                        a.refresh(false);
                    } else if vk == VK_ESCAPE {
                        a.cancel_edit();
                    } else if a.mode != Mode::Ready && a.commit() {
                        if vk == VK_RETURN {
                            a.view.step_within(1, 0);
                        } else {
                            a.view.step_within(0, 1);
                        }
                        a.refresh(true);
                    } else if a.mode == Mode::Ready {
                        let _ = SetFocus(a.editor);
                    }
                });
                return LRESULT(0);
            }
        }
        WM_CHAR if matches!(wp.0 as u32, 0x0D | 0x09 | 0x1B) => return LRESULT(0),
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

fn build_menu() -> windows::core::Result<HMENU> {
    unsafe {
        let bar = CreateMenu()?;
        let add = |menu: HMENU, items: &[(usize, &str)]| -> windows::core::Result<()> {
            for &(id, label) in items {
                if id == 0 {
                    AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
                } else {
                    let w = wide(label);
                    AppendMenuW(menu, MF_STRING, id, pcwstr(&w))?;
                }
            }
            Ok(())
        };
        let sub = |title: &str, items: &[(usize, &str)]| -> windows::core::Result<()> {
            let m = CreatePopupMenu()?;
            add(m, items)?;
            let w = wide(title);
            AppendMenuW(bar, MF_POPUP, m.0 as usize, pcwstr(&w))
        };
        sub(
            "&File",
            &[
                (ID_NEW, "&New\tCtrl+N"),
                (ID_OPEN, "&Open...\tCtrl+O"),
                (ID_SAVE, "&Save\tCtrl+S"),
                (ID_SAVE_AS, "Save &As...\tCtrl+Shift+S"),
                (0, ""),
                (ID_EXIT, "E&xit"),
            ],
        )?;
        sub(
            "&Edit",
            &[
                (ID_UNDO, "&Undo\tCtrl+Z"),
                (ID_REDO, "&Redo\tCtrl+Y"),
                (0, ""),
                (ID_CUT, "Cu&t\tCtrl+X"),
                (ID_COPY, "&Copy\tCtrl+C"),
                (ID_PASTE, "&Paste\tCtrl+V"),
                (ID_DELETE, "&Delete\tDel"),
                (0, ""),
                (ID_SELECT_ALL, "Select &All\tCtrl+A"),
                (ID_GOTO, "&Go To...\tCtrl+G"),
            ],
        )?;
        sub(
            "&View",
            &[
                (ID_ZOOM_IN, "Zoom &In\tCtrl+Wheel"),
                (ID_ZOOM_OUT, "Zoom &Out"),
                (ID_ZOOM_100, "&100%"),
                (0, ""),
                (ID_FREEZE, "&Freeze Panes at Active Cell"),
                (ID_DARK, "&Dark Theme"),
            ],
        )?;
        sub("&Insert", &[(ID_NEW_SHEET, "New &Sheet"), (ID_STEM, "STEM &Model Workbook")])?;
        sub("&Data", &[(ID_RECALC, "&Recalculate\tF9"), (ID_UNLOCK, "&Unlock Encrypted Columns...")])?;
        sub("&Help", &[(ID_CHECK_UPDATE, "Check for &Updates..."), (0, ""), (ID_ABOUT, "&About AegisSheet")])?;
        Ok(bar)
    }
}

/// Creates the window and runs the message loop. `--smoke-test` paints once and exits 0.
pub fn run() -> i32 {
    let code = run_app();
    // release Direct2D, DirectWrite and the window state before the process exits
    drop(APP.with(|a| a.borrow_mut().take()));
    code
}

fn run_app() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let smoke = args.iter().any(|a| a == "--smoke-test");
    let file = args.iter().find(|a| !a.starts_with("--")).map(PathBuf::from);
    match create(smoke) {
        Ok(hwnd) => {
            if let Some(f) = file {
                open_path(hwnd, &f);
            }
            if smoke {
                let ok = with(|a| {
                    a.view.wb = Workbook::stem_template();
                    a.view.wb.recalc();
                    a.refresh(false);
                    a.paint().is_ok() && a.paint().is_ok()
                });
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return if ok == Some(true) { 0 } else { 3 };
            }
            let mut msg = MSG::default();
            unsafe {
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            0
        }
        Err(e) => {
            sys::error(HWND::default(), &format!("AegisSheet could not start: {e}"));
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
        let menu = build_menu()?;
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
            menu,
            inst,
            None,
        )?;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let s = dpi as f32 / 96.0;
        if !smoke {
            // 1280 x 800 DIPs, not pixels
            let _ = SetWindowPos(hwnd, None, 0, 0, (1280.0 * s) as i32, (800.0 * s) as i32, SWP_NOMOVE | SWP_NOZORDER);
        }
        let child = |class: PCWSTR, ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, id: usize| {
            CreateWindowExW(ex, class, PCWSTR::null(), WS_CHILD | WS_VISIBLE | style, 0, 0, 10, 10, hwnd, HMENU(id as _), inst, None)
        };
        let es = WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        let editor = child(w!("EDIT"), WINDOW_EX_STYLE(0), es, ID_EDITOR)?;
        let bar = child(w!("EDIT"), WS_EX_CLIENTEDGE, es, ID_BAR)?;
        let namebox = child(w!("EDIT"), WS_EX_CLIENTEDGE, es, ID_NAMEBOX)?;
        let vscroll = child(w!("SCROLLBAR"), WINDOW_EX_STYLE(0), WINDOW_STYLE(SBS_VERT as u32), ID_VSCROLL)?;
        let hscroll = child(w!("SCROLLBAR"), WINDOW_EX_STYLE(0), WINDOW_STYLE(SBS_HORZ as u32), ID_HSCROLL)?;
        let _ = SetWindowSubclass(editor, Some(editor_proc), ID_EDITOR, 0);
        let _ = SetWindowSubclass(bar, Some(field_proc), ID_BAR, 0);
        let _ = SetWindowSubclass(namebox, Some(field_proc), ID_NAMEBOX, 0);
        DragAcceptFiles(hwnd, true);

        let view = View::new(Workbook::new());
        let gfx = Gfx::new(dpi as f32, view.zoom)?;
        let mut app = App {
            hwnd,
            editor,
            bar,
            namebox,
            vscroll,
            hscroll,
            gfx,
            view,
            ks: KeyStore::new(),
            mode: Mode::Ready,
            bar_editing: false,
            status: String::new(),
            status_err: false,
            dpi,
            font: HFONT::default(),
            drag: Drag::None,
            pal: gfx::LIGHT,
            dark: false,
            tabs: Vec::new(),
            plus_tab: (0.0, 0.0),
            update: Arc::new(Mutex::new(None)),
        };
        app.make_font();
        APP.with(|a| *a.borrow_mut() = Some(app));
        with(|a| {
            a.layout();
            a.refresh(false);
            a.say("Ready. Type in any cell; formulas start with '='.", false);
        });
        if !smoke {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = UpdateWindow(hwnd);
        }
        let _ = SetFocus(editor);
        Ok(hwnd)
    }
}
