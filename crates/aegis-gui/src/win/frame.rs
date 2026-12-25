//! What surrounds the cells: the name box and the formula bar, the scroll bars, the sheet tabs,
//! the status bar and the explanations that appear under a resting pointer.
//!
//! The name box and the formula bar are drawn while nobody types in them. Their native edit boxes
//! (needed for Korean composition) come in their place for as long as the typing lasts;
//! `place_fields` decides from the state of the app which edit boxes are there.

use super::gfx::{Font, Run, TextSpec};
use super::inspect::{Hit, Tab as PanelTab};
use super::menus::*;
use super::sys::{self, window_text};
use super::{crlf, key_down, post_command, ribbon, theme, App, Drag, Lay, Mode, BAR_H, SB, STATUS_H, TAB_H, TIMER_TIP};
use super::{ID_SHEET_LIST, ID_STATS_MENU, ID_STATUS_DETAILS, ID_XRAY_DETAILS};
use crate::model::{Rect, MAX_COLS, MAX_ROWS};
use crate::refs::{self, Reference};
use aegis_core::{CellCoord, LOCKED_TEXT};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The boxes of the formula bar row.
pub struct BarBoxes {
    pub name: [f32; 4],
    /// the arrow at the end of the name box that lists the names
    pub names: [f32; 4],
    pub cancel: [f32; 4],
    pub ok: [f32; 4],
    pub function: [f32; 4],
    pub field: [f32; 4],
}

/// One scroll bar: the track, the thumb on it and what they stand for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollBar {
    pub track: [f32; 4],
    pub thumb: [f32; 2],
    pub pos: i64,
    pub max: i64,
    pub page: i64,
}

type StatsKey = (u64, usize, Rect, usize);
pub type StatsCache = std::cell::RefCell<Option<(StatsKey, Vec<(&'static str, String)>)>>;

const LEAST_THUMB: f32 = 30.0;

/// The thumb of a track from `t0` to `t1`: `pos` of `max` with `page` visible at once.
fn thumb(t0: f32, t1: f32, pos: i64, max: i64, page: i64) -> [f32; 2] {
    let track = (t1 - t0).max(1.0);
    let len = (track * page as f32 / max.max(1) as f32).clamp(LEAST_THUMB.min(track), track);
    let range = (max - page).max(1) as f64;
    let at = t0 + (track - len) * (pos as f64 / range).clamp(0.0, 1.0) as f32;
    [at, at + len]
}

/// The position that puts the thumb's start at `at`.
fn thumb_position(t0: f32, t1: f32, at: f32, max: i64, page: i64) -> i64 {
    let track = (t1 - t0).max(1.0);
    let len = (track * page as f32 / max.max(1) as f32).clamp(LEAST_THUMB.min(track), track);
    if track - len < 1.0 {
        return 0;
    }
    (((at - t0) / (track - len)).clamp(0.0, 1.0) as f64 * (max - page).max(0) as f64).round() as i64
}

/// Reserves space for the list and the add button. Anchors at the active tab, then fits its
/// neighbours without measuring the whole book.
pub fn sheet_tabs(shown: &[usize], active: usize, end: f32, width: impl Fn(usize) -> f32) -> Vec<(usize, f32, f32)> {
    let room = end - TABS_X - 36.0;
    let Some(mut first) = shown.iter().position(|i| *i == active).filter(|_| room >= 32.0) else { return Vec::new() };
    let mut used = width(active).min(room);
    while first > 0 {
        let w = width(shown[first - 1]) + 2.0;
        if used + w > room {
            break;
        }
        first -= 1;
        used += w;
    }
    let mut x = TABS_X;
    let mut tabs = Vec::new();
    for &i in &shown[first..] {
        let w = width(i).min(room);
        if x + w > end - 36.0 + 0.01 {
            break;
        }
        tabs.push((i, x, x + w));
        x += w + 2.0;
    }
    tabs
}

const TABS_X: f32 = 42.0;

/// Thousands separators for a plain number; anything else stays as it is.
pub fn with_separators(number: &str) -> String {
    let (sign, rest) = number.strip_prefix('-').map_or(("", number), |r| ("-", r));
    let (whole, part) = rest.split_once('.').map_or((rest, None), |(w, p)| (w, Some(p)));
    if whole.len() < 4 || !whole.bytes().chain(part.unwrap_or("").bytes()).all(|b| b.is_ascii_digit()) {
        return number.to_string();
    }
    let mut out = String::from(sign);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if let Some(p) = part {
        // a mean of large numbers needs no ten decimals
        out.push('.');
        out.push_str(&p[..p.len().min(4)]);
    }
    out
}

/// Coloured references of a formula as runs of its text.
fn reference_runs(text: &str, dark: bool) -> Vec<Run> {
    let list = &refs::references(text);
    let numbers = refs::colour_numbers(list);
    let units = |from: usize, to: usize| text.chars().skip(from).take(to - from).map(char::len_utf16).sum::<usize>() as u32;
    list.iter().zip(numbers).map(|(r, n)| (units(0, r.start), units(r.start, r.end), theme::reference_color(n, dark))).collect()
}

impl App {
    // ---- the formula bar -----------------------------------------------------------------------

    pub(super) fn bar_boxes(&self, l: &Lay) -> BarBoxes {
        let (y0, y1) = (l.bar_y + 4.0, l.bar_y + BAR_H - 4.0);
        let name_w = if l.w >= 640.0 { 128.0 } else { 92.0 };
        let name = [6.0, y0, 6.0 + name_w, y1];
        let names = [name[2] - 22.0, y0, name[2], y1];
        let x = name[2] + 6.0;
        let cancel = [x, y0, x + 26.0, y1];
        let ok = [x + 27.0, y0, x + 53.0, y1];
        let function = [x + 54.0, y0, x + 82.0, y1];
        let field = [x + 86.0, y0, (l.w - 6.0).max(x + 126.0), y1];
        BarBoxes { name, names, cancel, ok, function, field }
    }

    /// The edit box with the text being typed into the active cell.
    pub(super) fn typing_in(&self) -> HWND {
        if self.bar_editing {
            self.bar
        } else {
            self.editor
        }
    }

    /// The text the formula bar shows.
    fn bar_text(&self) -> String {
        if self.mode == Mode::Ready {
            self.view.input(self.view.cursor)
        } else {
            window_text(self.typing_in()).replace("\r\n", "\n")
        }
    }

    /// Whether the native edit boxes of the search row are in their places.
    pub(super) fn find_is_native(&self) -> bool {
        self.mode == Mode::Ready && self.pop.is_none() && self.start.is_none() && !self.gfx.is_picture()
    }

    /// Puts every edit box except the one in the cell where it belongs now. The ones not in use
    /// shrink to nothing, which keeps their text and their focus.
    pub(super) fn place_fields(&self) {
        let l = self.lay();
        let s = self.scale();
        let put = |hwnd: HWND, r: Option<[f32; 4]>| unsafe {
            let r = r.unwrap_or_default();
            let p = |v: f32| (v * s).round() as i32;
            let _ = MoveWindow(hwnd, p(r[0]), p(r[1]), p(r[2]) - p(r[0]), p(r[3]) - p(r[1]), true);
        };
        let b = self.bar_boxes(&l);
        let free = self.pop.is_none();
        put(self.bar, (self.bar_editing && free).then_some([b.field[0] + 8.0, b.field[1] + 3.0, b.field[2] - 6.0, b.field[3] - 3.0]));
        put(self.namebox, (self.name_editing && free).then_some([b.name[0] + 8.0, b.name[1] + 3.0, b.names[0], b.name[3] - 3.0]));
        put(self.pop_edit, self.pop.as_ref().and_then(|p| p.edit_box(&l)));
        let find = self.find.as_ref().filter(|_| self.find_is_native()).map(|f| f.edit_boxes(l.find_y, l.w));
        put(self.find_edit, find.map(|f| f.0));
        put(self.with_edit, find.and_then(|f| f.1));
    }

    /// Gives the keyboard to an edit box. The self-test never touches the focus.
    pub(super) fn focus(&mut self, hwnd: HWND) {
        if self.name_editing && hwnd != self.namebox {
            self.name_editing = false;
            self.place_fields();
            self.invalidate();
        }
        if !self.smoke {
            unsafe {
                let _ = SetFocus(hwnd);
            }
        }
    }

    /// The keyboard goes to the cell, or to what is being typed in.
    pub(super) fn focus_home(&mut self) {
        let to = if self.pop.is_some() {
            self.pop_edit
        } else if self.mode != Mode::Ready {
            self.typing_in()
        } else {
            self.editor
        };
        self.focus(to);
    }

    /// Types in the formula bar from now on: starts editing the cell, or takes over the text of
    /// the cell editor. `x`: put the caret where the bar was clicked.
    pub(super) fn edit_in_bar(&mut self, x: Option<f32>) {
        if self.bar_editing && self.mode != Mode::Ready {
            return;
        }
        let text = if self.mode == Mode::Ready {
            if !self.begin_edit(Mode::Edit, true) {
                return;
            }
            crlf(&self.view.input(self.view.cursor))
        } else {
            window_text(self.editor)
        };
        self.mode = Mode::Edit;
        self.bar_editing = true;
        self.suggest = None;
        sys::set_window_text(self.bar, &text);
        self.place_editor();
        self.place_fields();
        let l = self.lay();
        let left = self.bar_boxes(&l).field[0] + 8.0;
        let mut at = text.encode_utf16().count();
        if let Some(x) = x {
            let px = ((x - left).max(0.0) * self.scale()) as i32;
            // EM_CHARFROMPOS: the character nearest to a point of the box
            let r = unsafe { SendMessageW(self.bar, 0x00D7, WPARAM(0), LPARAM((px & 0xFFFF) as isize | (4 << 16))) };
            at = at.min((r.0 & 0xFFFF) as usize);
        }
        unsafe {
            SendMessageW(self.bar, sys::EM_SETSEL, WPARAM(at), LPARAM(at as isize));
        }
        self.focus(self.bar);
        self.invalidate();
    }

    /// Types an address or a name into the name box.
    pub(super) fn edit_name(&mut self) {
        self.name_editing = true;
        self.place_fields();
        sys::set_window_text(self.namebox, &self.view.selection().label());
        unsafe {
            SendMessageW(self.namebox, sys::EM_SETSEL, WPARAM(0), LPARAM(-1));
        }
        self.focus(self.namebox);
        self.invalidate();
    }

    /// The references of the formula being typed that are on the sheet on the screen, with the
    /// colour each has in the text.
    pub(super) fn typed_references(&self) -> Vec<(Reference, u32)> {
        if self.mode == Mode::Ready {
            return Vec::new();
        }
        let list = refs::references(&self.bar_text());
        let numbers = refs::colour_numbers(&list);
        let here = self.view.sheet_name();
        list.into_iter()
            .zip(numbers)
            .filter(|(r, _)| r.sheet.as_ref().is_none_or(|s| s.eq_ignore_ascii_case(&here)))
            .map(|(r, n)| (r, theme::reference_color(n, self.settings.dark)))
            .collect()
    }

    pub(super) fn paint_bar(&self, l: &Lay) {
        let (g, p) = (&self.gfx, self.pal);
        let b = self.bar_boxes(l);
        let y1 = l.bar_y + BAR_H;
        g.fill(0.0, l.bar_y, l.w, y1, p.panel, 1.0);
        g.line(0.0, y1 - 0.5, l.w, y1 - 0.5, p.strong, 1.0);
        let field = |r: [f32; 4], hit: Hit, active: bool| {
            g.rounded(r, 5.0, p.bg);
            let hot = self.hover == Some(hit);
            g.rounded_frame(r, 5.0, if active || hot { p.accent } else { p.strong }, if active { 1.5 } else { 1.0 });
            self.ui.hit(r[0], r[1], r[2], r[3], hit);
        };
        field(b.name, Hit::Name, self.name_editing);
        if !self.name_editing || g.is_picture() || self.pop.is_some() {
            g.text(&self.view.selection_label(), Font::Field, b.name[0] + 8.0, b.name[1], b.names[0], b.name[3], p.text);
        }
        self.icon_button(0xE70D, [b.names[0], b.names[1] + 2.0, b.names[2] - 2.0, b.names[3] - 2.0], ID_NAME_LIST, 8.0);
        let typing = self.mode != Mode::Ready;
        for (r, icon, id, color) in [(b.cancel, 0xE711, ID_BAR_CANCEL, p.red), (b.ok, 0xE73E, ID_BAR_OK, p.accent)] {
            if typing {
                self.button_back(r, Hit::Cmd(id), false);
                self.ui.hit(r[0], r[1], r[2], r[3], Hit::Cmd(id));
            }
            g.icon(icon, r, 11.0, if typing { color } else { p.faint });
        }
        self.button_back(b.function, Hit::Cmd(ID_FUNCTIONS), false);
        let fx = TextSpec { family: "Segoe UI", size: 14.0, bold: true, italic: true, underline: false, align: 1, wrap: false };
        g.styled_text("fx", &fx, b.function[0], b.function[1] - 1.0, b.function[2], b.function[3] - 1.0, p.accent);
        self.ui.hit(b.function[0], b.function[1], b.function[2], b.function[3], Hit::Cmd(ID_FUNCTIONS));
        field(b.field, Hit::Bar, self.bar_editing);
        if !self.bar_editing || self.pop.is_some() || g.is_picture() {
            let text = self.bar_text();
            let first = text.lines().next().unwrap_or("");
            let more = text.contains('\n');
            let inside = [b.field[0] + 8.0, b.field[1], b.field[2] - if more { 26.0 } else { 8.0 }, b.field[3]];
            let runs = if text.starts_with('=') { reference_runs(first, self.settings.dark) } else { Vec::new() };
            g.text_runs(first, &runs, Font::Field, inside, if text == LOCKED_TEXT { p.muted } else { p.text });
            if more {
                g.text("↵", Font::UiCenter, b.field[2] - 24.0, b.field[1], b.field[2] - 4.0, b.field[3], p.muted);
            }
        }
    }

    /// The text being typed when the cell editor itself is not on the screen: in a picture, under
    /// an open list or while the formula bar is used. Also outlines the references of a formula.
    pub(super) fn paint_typing(&self, l: &Lay) {
        if self.mode == Mode::Ready {
            return;
        }
        let (g, p) = (&self.gfx, self.pal);
        for (r, color) in self.typed_references() {
            let c = r.cells;
            if let Some((x0, y0, x1, y1)) = self.any_cell_box(l, CellCoord::new(c.r0, c.c0), CellCoord::new(c.r1, c.c1)) {
                g.fill(x0, y0, x1, y1, color, 0.09);
                g.frame(x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0, color, 1.6);
                for (cx, cy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
                    g.fill(cx - 2.5, cy - 2.5, cx + 2.5, cy + 2.5, color, 1.0);
                }
            }
        }
        if !(self.bar_editing || self.pop.is_some() || g.is_picture()) {
            return;
        }
        let Some((x, y, w, h)) = self.cell_rect(self.view.cursor) else { return };
        let text = self.bar_text();
        let lines: Vec<&str> = text.split('\n').collect();
        let need = lines.iter().map(|t| g.measure(t, Font::CellLeft)).fold(0.0, f32::max) + 14.0;
        let w = w.max(need).min(l.cells_x + l.cells_w - x);
        let line_h = 18.0 * self.view.zoom;
        let bottom = y + h + (lines.len() - 1) as f32 * line_h;
        g.fill(x, y, x + w, bottom, p.bg, 1.0);
        g.frame(x + 1.0, y + 1.0, x + w - 1.0, bottom - 1.0, p.sel_border, 2.0);
        for (i, t) in lines.iter().enumerate() {
            let y = y + i as f32 * line_h;
            let runs = if text.starts_with('=') && i == 0 { reference_runs(t, self.settings.dark) } else { Vec::new() };
            g.text_runs(t, &runs, Font::CellLeft, [x + 4.0, y, x + w - 2.0, y + h], p.text);
        }
    }

    // ---- scroll bars ---------------------------------------------------------------------------

    /// Where a scroll bar is. A drag keeps the range it began with, so the thumb stays under the
    /// pointer although the sheet grows while scrolling.
    pub(super) fn scroll_bar(&self, l: &Lay, vertical: bool) -> ScrollBar {
        let v = &self.view;
        let (rows, cols) = v.used_size();
        let (track, pos, page, used, end) = if vertical {
            let page = (l.cells_h / v.default_row_h()).max(1.0) as i64;
            ([l.panel_x - SB, l.cells_y, l.panel_x, l.grid_bottom], v.top as i64, page, rows as i64, MAX_ROWS as i64)
        } else {
            let y = l.grid_bottom + (TAB_H - SB) / 2.0;
            let page = v.visible_cols(l.cells_w).len().max(1) as i64;
            ([l.tabs_w + 6.0, y, (l.panel_x - SB).max(l.tabs_w + 30.0), y + SB], v.left as i64, page, cols as i64, MAX_COLS as i64)
        };
        let (max, page) = match self.drag {
            Drag::Scroll { vertical: d, max, page, .. } if d == vertical => (max, page),
            _ => (used.max(pos + page).saturating_add(page).min(end), page),
        };
        let (t0, t1) = if vertical { (track[1], track[3]) } else { (track[0], track[2]) };
        ScrollBar { track, thumb: thumb(t0 + 2.0, t1 - 2.0, pos, max, page), pos, max, page }
    }

    pub(super) fn paint_scroll_bar(&self, l: &Lay, vertical: bool) {
        let (g, p) = (&self.gfx, self.pal);
        let b = self.scroll_bar(l, vertical);
        let [x0, y0, x1, y1] = b.track;
        if vertical {
            g.fill(x0, l.top, x1, y1, p.panel, 1.0);
            g.line(x0 + 0.5, l.top, x0 + 0.5, y1, p.grid, 1.0);
        }
        let held = matches!(self.drag, Drag::Scroll { vertical: d, .. } if d == vertical);
        let hot = held || self.hover == Some(Hit::Scroll { vertical });
        let inset = if hot { 3.0 } else { 4.5 };
        let (t0, t1) = (b.thumb[0], b.thumb[1]);
        let r = if vertical { [x0 + inset, t0, x1 - inset, t1] } else { [t0, y0 + inset, t1, y1 - inset] };
        g.rounded(
            r,
            (SB / 2.0 - inset).max(1.5),
            if held {
                p.accent
            } else if hot {
                p.muted
            } else {
                p.strong
            },
        );
        self.ui.hit(x0, y0, x1, y1, Hit::Scroll { vertical });
    }

    /// A press on a scroll bar: takes the thumb, or moves a page towards the pointer.
    pub(super) fn press_scroll(&mut self, vertical: bool, x: f32, y: f32) {
        let l = self.lay();
        let b = self.scroll_bar(&l, vertical);
        let at = if vertical { y } else { x };
        if (b.thumb[0]..b.thumb[1]).contains(&at) {
            self.drag = Drag::Scroll { vertical, grab: at - b.thumb[0], max: b.max, page: b.page };
            unsafe { SetCapture(self.hwnd) };
        } else {
            let by = (b.page - 1).max(1) * if at < b.thumb[0] { -1 } else { 1 };
            self.scroll(vertical, by);
        }
        self.invalidate();
    }

    pub(super) fn drag_scroll(&mut self, x: f32, y: f32) {
        let Drag::Scroll { vertical, grab, max, page } = self.drag else { return };
        let l = self.lay();
        let b = self.scroll_bar(&l, vertical);
        let (t0, t1, at) = if vertical { (b.track[1], b.track[3], y) } else { (b.track[0], b.track[2], x) };
        let to = thumb_position(t0 + 2.0, t1 - 2.0, at - grab, max, page);
        self.scroll(vertical, to - b.pos);
    }

    pub(super) fn scroll(&mut self, vertical: bool, by: i64) {
        if by != 0 {
            let (rows, cols) = if vertical { (by, 0) } else { (0, by) };
            self.view.scroll_by(rows, cols);
            self.place_editor();
            self.invalidate();
        }
    }

    // ---- sheet tabs ----------------------------------------------------------------------------

    /// Where the dragged tab would go: (its new position, x of the mark).
    pub(super) fn tab_target(&self) -> Option<(usize, f32)> {
        let Drag::SheetTab { i, x0, x } = self.drag else { return None };
        if (x - x0).abs() < 6.0 {
            return None;
        }
        let hits = self.ui.hits.borrow();
        let tabs: Vec<(usize, f32, f32)> = hits.iter().filter_map(|(r, h)| if let Hit::SheetTab(k) = h { Some((*k, r[0], r[2])) } else { None }).collect();
        let (first, last) = (tabs.first()?, tabs.last()?);
        let mut gap = (last.0 + 1, last.2 + 1.0);
        if x < (first.1 + first.2) / 2.0 {
            gap = (first.0, first.1 - 1.0);
        } else if let Some(t) = tabs.iter().find(|t| x < (t.1 + t.2) / 2.0) {
            gap = (t.0, t.1 - 1.0);
        }
        let to = if gap.0 > i { gap.0 - 1 } else { gap.0 };
        (to != i).then_some((to, gap.1))
    }

    pub(super) fn paint_tabs(&self, l: &Lay) {
        let (g, p, v) = (&self.gfx, self.pal, &self.view);
        let (y0, y1) = (l.grid_bottom, l.grid_bottom + TAB_H);
        g.fill(0.0, y0, l.panel_x, y1, p.panel, 1.0);
        g.line(0.0, y0 + 0.5, l.panel_x, y0 + 0.5, p.strong, 1.0);
        self.icon_button(0xE700, [8.0, y0 + 4.0, 36.0, y1 - 4.0], ID_SHEET_LIST, 13.0);
        let sheets = v.wb.sheets();
        let mark = self.tab_target();
        let tabs = sheet_tabs(&v.shown_sheets(), v.sheet, l.tabs_w, |i| (g.measure(&sheets[i].name, Font::UiBold) + 28.0).clamp(56.0, 220.0));
        for &(i, x0, x1) in &tabs {
            let active = i == v.sheet;
            let hit = Hit::SheetTab(i);
            if active {
                g.fill(x0, y0, x1, y1 - 3.0, p.bg, 1.0);
                g.line(x0 + 0.5, y0, x0 + 0.5, y1 - 3.0, p.strong, 1.0);
                g.line(x1 - 0.5, y0, x1 - 0.5, y1 - 3.0, p.strong, 1.0);
                g.rounded([x0, y1 - 5.0, x1, y1 - 2.0], 1.5, p.accent);
            } else if self.hover == Some(hit) {
                g.rounded([x0 + 1.0, y0 + 4.0, x1 - 1.0, y1 - 4.0], 5.0, p.hover);
            }
            // a hidden sheet opened from the list keeps its tab while it is on the screen
            let color = if sheets[i].look.page.hidden() {
                p.muted
            } else if active {
                p.accent
            } else {
                p.text
            };
            g.text(&sheets[i].name, if active { Font::UiBold } else { Font::UiCenter }, x0 + 8.0, y0, x1 - 8.0, y1 - 2.0, color);
            self.ui.hit(x0, y0, x1, y1, hit);
        }
        if let Some((_, x)) = mark {
            g.rounded([x - 1.5, y0 + 3.0, x + 1.5, y1 - 3.0], 1.5, p.accent);
        }
        let x = tabs.last().map_or(TABS_X, |t| t.2) + 4.0;
        self.icon_button(0xE710, [x, y0 + 4.0, x + 28.0, y1 - 4.0], ID_NEW_SHEET, 11.0);
        self.paint_scroll_bar(l, false);
    }

    // ---- the status bar ------------------------------------------------------------------------

    /// The numbers of the selection. Counting goes through every cell of the sheet, so it is done
    /// once per selection and change.
    pub(super) fn stats(&self) -> Vec<(&'static str, String)> {
        let v = &self.view;
        let key = (v.rev, v.sheet, v.selection(), v.filtered_count());
        if let Some((k, stats)) = self.stats.borrow().as_ref() {
            if *k == key {
                return stats.clone();
            }
        }
        let stats = v.stats();
        *self.stats.borrow_mut() = Some((key, stats.clone()));
        stats
    }

    pub(super) fn paint_status(&self, l: &Lay) {
        let (g, p, v) = (&self.gfx, self.pal, &self.view);
        let (y0, y1) = (l.h - STATUS_H, l.h);
        g.fill(0.0, y0, l.w, y1, p.chrome, 1.0);
        g.line(0.0, y0 + 0.5, l.w, y0 + 0.5, p.strong, 1.0);
        let button = |x0: f32, x1: f32, id: usize| self.button_back([x0, y0 + 3.0, x1, y1 - 2.0], Hit::Cmd(id), false);
        // zoom
        let z = l.w - 110.0;
        let zoom = format!("{}%", (v.zoom * 100.0).round());
        self.icon_button(0xE738, [z, y0 + 3.0, z + 26.0, y1 - 2.0], ID_ZOOM_OUT, 10.0);
        button(z + 28.0, z + 76.0, ID_ZOOM_100);
        g.text(&zoom, Font::UiCenter, z + 28.0, y0, z + 76.0, y1, p.text);
        self.ui.hit(z + 28.0, y0, z + 76.0, y1, Hit::Cmd(ID_ZOOM_100));
        self.icon_button(0xE710, [z + 78.0, y0 + 3.0, z + 104.0, y1 - 2.0], ID_ZOOM_IN, 10.0);
        let mode = match self.mode {
            _ if self.painter.is_some() => "서식 복사",
            Mode::Ready => "준비",
            Mode::Enter => "입력",
            Mode::Edit => "편집",
        };
        let mw = g.measure(mode, Font::UiBold) + 16.0;
        if self.mode != Mode::Ready || self.painter.is_some() {
            g.rounded([6.0, y0 + 4.0, 6.0 + mw, y1 - 3.0], 5.0, p.soft);
        }
        g.text(mode, Font::UiBold, 6.0, y0, 6.0 + mw, y1, if self.mode == Mode::Ready && self.painter.is_none() { p.muted } else { p.accent });
        let mut left = 12.0 + mw;
        if !self.ui.xray_summary.borrow().is_empty() && (l.panel_x == l.w || self.ui.tab != PanelTab::Dag) {
            button(left, left + 58.0, ID_XRAY_DETAILS);
            g.text("X-Ray", Font::UiBold, left, y0, left + 58.0, y1, p.accent);
            self.ui.hit(left, y0, left + 58.0, y1, Hit::Cmd(ID_XRAY_DETAILS));
            left += 64.0;
        }
        g.line(z - 5.5, y0 + 7.0, z - 5.5, y1 - 7.0, p.strong, 1.0);
        let mut right = z - 12.0;
        let message = self.status.as_str();
        // the numbers of the selection: all of them, or as many as fit beside the message
        let stats = self.stats();
        for n in [stats.len(), 3, 1] {
            let text = stats.iter().take(n).map(|(k, x)| format!("{k} {}", with_separators(x))).collect::<Vec<_>>().join("     ");
            let w = g.measure(&text, Font::UiRight) + 16.0;
            if !text.is_empty() && n <= stats.len() && right - w >= left + if message.is_empty() { 0.0 } else { 160.0 } {
                button(right - w, right, ID_STATS_MENU);
                g.text(&text, Font::UiCenter, right - w, y0, right, y1, p.text);
                self.ui.hit(right - w, y0, right, y1, Hit::Cmd(ID_STATS_MENU));
                right -= w + 10.0;
                break;
            }
        }
        if v.filtered_count() > 0 {
            let text = format!("필터로 {}행 숨김", v.filtered_count());
            let w = g.measure(&text, Font::Ui) + 26.0;
            if right - w > left + 60.0 {
                g.icon(0xE71C, [right - w, y0, right - w + 18.0, y1], 11.0, p.accent);
                g.text(&text, Font::Ui, right - w + 20.0, y0, right + 4.0, y1, p.muted);
                right -= w + 10.0;
            }
        }
        if message.is_empty() {
            return;
        }
        if g.measure(message.lines().next().unwrap_or(""), Font::Ui) > right - left - 2.0 || message.contains('\n') {
            button(right - 52.0, right, ID_STATUS_DETAILS);
            g.text("자세히", Font::UiBold, right - 52.0, y0, right, y1, p.accent);
            self.ui.hit(right - 52.0, y0, right, y1, Hit::Cmd(ID_STATUS_DETAILS));
            right -= 58.0;
        }
        if self.status_err {
            g.icon(0xE7BA, [left - 2.0, y0, left + 18.0, y1], 12.0, p.red);
            left += 20.0;
        }
        g.text(message.lines().next().unwrap_or(""), Font::Ui, left, y0, right, y1, if self.status_err { p.red } else { p.text });
    }

    // ---- hover and explanations ----------------------------------------------------------------

    /// What a part of the window does, for the box under the pointer.
    fn explain(&self, hit: Hit) -> Option<String> {
        match hit {
            Hit::Cmd(ID_UNDO) => self.view.undo_label().map(|l| format!("실행 취소: {l} (Ctrl+Z)")).or(Some("실행 취소 (Ctrl+Z)".into())),
            Hit::Cmd(ID_REDO) => self.view.redo_label().map(|l| format!("다시 실행: {l} (Ctrl+Y)")).or(Some("다시 실행 (Ctrl+Y)".into())),
            Hit::Cmd(id) => ribbon::tip(id).map(str::to_string),
            Hit::Name => Some("셀 주소나 이름을 입력해 이동합니다 (Ctrl+G)".into()),
            Hit::Filter(_) => Some("이 열의 필터와 정렬 (Alt+↓)".into()),
            Hit::SheetTab(i) => {
                let name = &self.view.wb.sheets().get(i)?.name;
                (self.gfx.measure(name, Font::UiBold) > 190.0).then(|| name.clone())
            }
            _ => None,
        }
    }

    /// The pointer moved over the window: remembers what is under it and starts the wait for its
    /// explanation.
    pub(super) fn hover_at(&mut self, x: f32, y: f32) {
        let found = self.ui.hit_box_at(x, y);
        let hit = found.map(|f| f.1);
        if hit == self.hover {
            return;
        }
        let open = self.tip.take().is_some();
        self.hover = hit;
        self.invalidate();
        if self.smoke {
            return;
        }
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_TIP);
            if hit.is_some_and(|h| self.pop.is_none() && self.explain(h).is_some()) {
                // moving along a row of buttons shows the next one at once
                SetTimer(self.hwnd, TIMER_TIP, if open { 60 } else { 550 }, None);
            }
            let mut track = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut track);
        }
    }

    pub(super) fn hover_end(&mut self) {
        if self.hover.take().is_some() | self.tip.take().is_some() {
            self.invalidate();
        }
    }

    /// The pointer rested on something: its explanation appears.
    pub(super) fn show_tip(&mut self) {
        let Some(hit) = self.hover else { return };
        let bounds = self.ui.hits.borrow().iter().rev().find(|h| h.1 == hit).map(|h| h.0);
        if let (Some(b), Some(text)) = (bounds, self.explain(hit)) {
            self.tip = Some((text, b));
            self.invalidate();
        }
    }

    pub(super) fn paint_tip(&self, l: &Lay) {
        let Some((text, at)) = &self.tip else { return };
        let (g, p) = (&self.gfx, self.pal);
        let w = (g.measure(text, Font::Ui) + 20.0).min(l.w - 12.0);
        let x = ((at[0] + at[2]) / 2.0 - w / 2.0).clamp(6.0, (l.w - w - 6.0).max(6.0));
        // below the part, or above it at the bottom of the window
        let y = if at[3] + 36.0 < l.h { at[3] + 6.0 } else { at[1] - 32.0 };
        let b = [x, y, x + w, y + 26.0];
        g.rounded([b[0], b[1] + 1.0, b[2], b[3] + 2.0], 6.0, p.strong);
        g.rounded(b, 6.0, p.text);
        g.text(text, Font::UiCenter, x + 6.0, y, x + w - 6.0, y + 26.0, p.bg);
    }
}

/// Alt with a letter opens a menu, as the menu bar did. True when the key was used.
pub(super) fn alt_key(a: &mut App, vk: u16) -> bool {
    if key_down(VK_CONTROL) {
        return false;
    }
    if vk == u16::from(b'Q') {
        post_command(a.hwnd, ID_PALETTE);
        return true;
    }
    let menus = menus(&a.settings.packages, &[]);
    match menus.iter().position(|m| m.key as u32 == vk as u32) {
        Some(i) => {
            post_command(a.hwnd, ID_MENU_BASE + i);
            true
        }
        None => false,
    }
}

/// Where the menu opened with Alt drops from: its tab of the ribbon, or the file button.
pub(super) fn menu_anchor(a: &App, i: usize) -> [f32; 4] {
    use ribbon::{Tab, STRIP_H};
    let s = ribbon::strip(a.lay().w, a.tab);
    let tab = match i {
        2 => Some(Tab::View),
        3 => Some(Tab::Insert),
        1 | 4 => Some(Tab::Home),
        5 => Some(Tab::Formula),
        6 => Some(Tab::Data),
        7 => Some(Tab::Review),
        _ => None,
    };
    let [x0, x1] = tab.and_then(|t| s.tabs.iter().find(|x| x.0 == t)).map_or(s.file, |t| [t.1, t.2]);
    [x0, 0.0, x1, STRIP_H - 2.0]
}

/// Uses the bars of the `--smoke-test` scene as the mouse and keyboard would.
pub fn smoke(a: &mut App) -> Result<(), String> {
    let paint = |a: &mut App| a.paint().map_err(|e| e.to_string());
    let spot = |a: &App, hit: Hit| {
        let hits = a.ui.hits.borrow();
        hits.iter().find(|h| h.1 == hit).map(|(r, _)| ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)).ok_or(format!("{hit:?} is not on the screen"))
    };
    a.chart_sel = None;
    a.view.set_cursor(CellCoord::new(6, 1), false);
    a.refresh(true);
    paint(a)?;
    // typing in the formula bar, with a click on a cell putting its reference in
    let (x, y) = spot(a, Hit::Bar)?;
    a.on_down(x, y, false);
    if !a.bar_editing || window_text(a.bar) != "=SUM(B2:B5)" {
        return Err(format!("the formula bar shows '{}'", window_text(a.bar)));
    }
    super::extra::set_editor_text(a, "=SUM(B2:B5, )", 12);
    paint(a)?;
    let r = a.cell_rect(CellCoord::new(2, 2)).ok_or("C3 is not on the screen")?;
    a.on_down(r.0 + 5.0, r.1 + 5.0, false);
    a.on_up(r.0 + 5.0, r.1 + 5.0);
    if window_text(a.bar) != "=SUM(B2:B5, C3)" {
        return Err(format!("a click into the formula gave '{}'", window_text(a.bar)));
    }
    paint(a)?;
    a.cancel_edit();
    // Σ under a column proposes its range, and the next click replaces it
    a.view.set_cursor(CellCoord::new(5, 2), false);
    a.command_inline(ID_AUTOSUM_BASE);
    if window_text(a.editor) != "=SUM(C2:C5)" {
        return Err(format!("the sum of column C is '{}'", window_text(a.editor)));
    }
    let r = a.cell_rect(CellCoord::new(1, 1)).ok_or("B2 is not on the screen")?;
    a.on_down(r.0 + 5.0, r.1 + 5.0, false);
    a.on_up(r.0 + 5.0, r.1 + 5.0);
    if window_text(a.editor) != "=SUM(B2)" {
        return Err(format!("picking another range gave '{}'", window_text(a.editor)));
    }
    a.cancel_edit();
    // the thumb of the scroll bar follows the pointer and comes back
    a.view.set_cursor(CellCoord::new(0, 0), false);
    a.refresh(true);
    paint(a)?;
    let l = a.lay();
    let b = a.scroll_bar(&l, true);
    let (x, y) = (b.track[0] + 5.0, b.thumb[0] + 4.0);
    a.on_down(x, y, false);
    a.on_move(x, y + 60.0);
    if a.view.top == 0 {
        return Err("dragging the scroll bar did not scroll".into());
    }
    paint(a)?;
    a.on_move(x, y - 200.0);
    a.on_up(x, y - 200.0);
    if a.view.top != 0 || a.drag != Drag::None {
        return Err("the scroll bar did not come back to the top".into());
    }
    // a sheet tab dragged to the front, and undone
    let last = a.view.sheet;
    let name = a.view.sheet_name();
    let (x, y) = spot(a, Hit::SheetTab(last))?;
    a.on_down(x, y, false);
    a.on_move(TABS_X, y);
    paint(a)?;
    a.on_up(TABS_X, y);
    if a.view.sheet_name() != name || a.view.sheet == last {
        return Err("the dragged sheet did not move".into());
    }
    let now = a.view.sheet;
    a.view.move_sheet(now, last)?;
    a.refresh(false);
    // every tab of the ribbon, open and folded, at several widths
    for (tab, _) in super::ribbon::TABS {
        a.tab = tab;
        paint(a)?;
    }
    a.tab = super::ribbon::Tab::Home;
    a.command_inline(ID_RIBBON);
    if a.lay().bar_y != super::ribbon::STRIP_H {
        return Err("the ribbon did not fold".into());
    }
    paint(a)?;
    a.command_inline(ID_RIBBON);
    // the start screen covers the sheet and goes away with a command that is about the sheet
    super::start::toggle(a);
    paint(a)?;
    if a.ui.hits.borrow().iter().any(|h| matches!(h.1, Hit::Bar | Hit::SheetTab(_))) {
        return Err("the sheet can be clicked through the start screen".into());
    }
    super::start::toggle(a);
    // what a button says after the pointer has rested on it
    paint(a)?;
    let (x, y) = spot(a, Hit::Cmd(ID_UNDO))?;
    a.hover_at(x, y);
    a.show_tip();
    if a.tip.as_ref().is_none_or(|t| !t.0.contains("Ctrl+Z")) {
        return Err(format!("the explanation of undo is {:?}", a.tip));
    }
    paint(a)?;
    a.hover_end();
    paint(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_active_sheet_always_has_a_tab() {
        let all: Vec<usize> = (0..100).collect();
        for end in [200.0, 270.0, 460.0, 760.0, 1280.0] {
            for active in [0, 5, 99] {
                let tabs = sheet_tabs(&all, active, end, |i| if i % 2 == 0 { 64.0 } else { 220.0 });
                assert!(tabs.iter().any(|t| t.0 == active), "{active} at {end}");
                assert!(tabs.last().unwrap().2 + 32.0 <= end + 0.01, "room for the add button at {end}");
            }
        }
        let tabs = sheet_tabs(&[0, 2, 5], 2, 760.0, |_| 64.0);
        assert_eq!(tabs.iter().map(|t| t.0).collect::<Vec<_>>(), [0, 2, 5], "hidden sheets have no tab");
    }

    #[test]
    fn long_numbers_get_separators() {
        for (from, to) in
            [("999", "999"), ("39065182", "39,065,182"), ("-1302172.733333333", "-1,302,172.7333"), ("12.345678", "12.345678"), ("2026-01-05", "2026-01-05")]
        {
            assert_eq!(with_separators(from), to);
        }
    }

    #[test]
    fn a_thumb_goes_where_it_is_dragged() {
        for (max, page) in [(60, 20), (1_048_576, 25), (30, 30)] {
            for pos in [0, (max - page) / 3, max - page] {
                let t = thumb(100.0, 700.0, pos, max, page);
                assert!(t[0] >= 100.0 && t[1] <= 700.01 && t[1] - t[0] >= LEAST_THUMB - 0.01);
                let back = thumb_position(100.0, 700.0, t[0], max, page);
                assert!((back - pos).abs() <= max / 5000 + 1, "{pos} of {max} came back as {back}");
            }
        }
        assert_eq!(thumb_position(0.0, 100.0, -50.0, 100, 10), 0);
        assert_eq!(thumb_position(0.0, 100.0, 500.0, 100, 10), 90);
    }
}
