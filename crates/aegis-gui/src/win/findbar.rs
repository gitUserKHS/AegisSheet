//! Find and replace in a row above the sheet. It stays open while the sheet is used, marks every
//! match and counts them; two native edit boxes take the typing.

use super::gfx::Font;
use super::inspect::Hit;
use super::menus::*;
use super::sys::{self, window_text};
use super::{key_down, post_command, with, App, Lay};
use aegis_core::CellCoord;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::DefSubclassProc;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const ID_FIND_CLOSE: usize = 770;
pub const ID_REPLACE_ONE: usize = 771;
pub const ID_REPLACE_ALL: usize = 772;

const ROW_H: f32 = 40.0;
/// Matches that are marked and counted
const MOST: usize = 10_000;
/// Sheets with more cells than this are searched on Enter, not on every key
const LIVE_CELLS: usize = 200_000;

pub struct Find {
    replace: bool,
    query: String,
    hits: Vec<CellCoord>,
    /// what `hits` were found in: text, revision and sheet
    key: (String, u64, usize),
    /// where the search began: typing more of the word starts from here again
    origin: CellCoord,
    /// Enter was not pressed yet on a big sheet
    waiting: bool,
}

struct Boxes {
    find: [f32; 4],
    count: [f32; 4],
    prev: [f32; 4],
    next: [f32; 4],
    toggle: [f32; 4],
    with: [f32; 4],
    one: [f32; 4],
    all: [f32; 4],
    close: [f32; 4],
}

fn two_rows(width: f32) -> bool {
    width < 860.0
}

pub fn height(find: Option<&Find>, width: f32) -> f32 {
    match find {
        Some(f) if f.replace && two_rows(width) => 2.0 * ROW_H - 6.0,
        Some(_) => ROW_H,
        None => 0.0,
    }
}

fn boxes(y: f32, width: f32) -> Boxes {
    let row = |x: f32, w: f32, y: f32| [x, y + 6.0, x + w, y + 34.0];
    let field = if width >= 560.0 { 240.0 } else { (width - 236.0).max(90.0) };
    let mut x = 8.0;
    let mut next = |w: f32, gap: f32| {
        let at = x;
        x += w + gap;
        at
    };
    let toggle = row(next(28.0, 4.0), 28.0, y);
    let find = row(next(field, 4.0), field, y);
    let count = row(next(88.0, 2.0), 88.0, y);
    let prev = row(next(28.0, 2.0), 28.0, y);
    let down = row(next(28.0, 14.0), 28.0, y);
    let close = row(width - 36.0, 28.0, y);
    let (wx, wy) = if two_rows(width) { (find[0], y + ROW_H - 6.0) } else { (x, y) };
    let with_w = if two_rows(width) { field } else { 200.0 };
    let with = row(wx, with_w, wy);
    let one = row(with[2] + 6.0, 58.0, wy);
    let all = row(one[2] + 6.0, 86.0, wy);
    Boxes { find, count, prev, next: down, toggle, with, one, all, close }
}

impl Find {
    /// The active cell among the matches (from 1), and how many there are.
    fn place(&self, cursor: CellCoord) -> (Option<usize>, usize) {
        (self.hits.iter().position(|h| *h == cursor).map(|i| i + 1), self.hits.len())
    }

    pub fn marks(&self, at: CellCoord) -> bool {
        self.hits.binary_search(&at).is_ok()
    }

    /// Where the native edit boxes go (the second one only while replacing).
    pub fn edit_boxes(&self, y: f32, width: f32) -> ([f32; 4], Option<[f32; 4]>) {
        let b = boxes(y, width);
        let inner = |r: [f32; 4], left: f32| [r[0] + left, r[1] + 5.0, r[2] - 6.0, r[3] - 4.0];
        (inner(b.find, 28.0), self.replace.then(|| inner(b.with, 8.0)))
    }
}

/// Opens the row (or shows the replace part) and puts the selected text into the box.
pub fn open(a: &mut App, replace: bool) {
    let selected = a.view.shown(a.view.cursor).0;
    let known = a.find.as_ref().map(|f| f.query.clone()).unwrap_or_else(|| a.find_text.clone());
    // what was searched last; a first search starts from the text of the cell
    let text = if known.is_empty() && selected != aegis_core::LOCKED_TEXT { selected.lines().next().unwrap_or("").to_string() } else { known };
    let replace = replace || a.find.as_ref().is_some_and(|f| f.replace);
    a.find = Some(Find { replace, query: String::new(), hits: Vec::new(), key: (String::new(), u64::MAX, 0), origin: a.view.cursor, waiting: false });
    sys::set_window_text(a.find_edit, &text);
    a.layout();
    if let Some(f) = a.find.as_mut() {
        f.query = text;
    }
    sync(a, false);
    a.focus(a.find_edit);
    unsafe {
        SendMessageW(a.find_edit, sys::EM_SETSEL, WPARAM(0), LPARAM(-1));
    }
    a.refresh(false);
}

pub fn close(a: &mut App) {
    if let Some(f) = a.find.take() {
        a.find_text = f.query;
        a.layout();
        a.focus_home();
        a.refresh(false);
    }
}

/// Finds the matches again after the text, the sheet or its cells changed. Big sheets are only
/// searched when `force` says so.
pub fn sync(a: &mut App, force: bool) {
    let Some(f) = &a.find else { return };
    let key = (f.query.clone(), a.view.rev, a.view.sheet);
    if key == f.key && !(force && f.waiting) {
        return;
    }
    let big = a.view.sheet().cells().take(LIVE_CELLS + 1).count() > LIVE_CELLS;
    let hits = if big && !force { Vec::new() } else { a.view.find_all(&f.query, MOST) };
    if let Some(f) = a.find.as_mut() {
        (f.hits, f.key, f.waiting) = (hits, key, big && !force);
    }
}

/// The text of the find box changed: go to the first match from where the search began.
pub fn changed(a: &mut App) {
    let text = window_text(a.find_edit);
    let Some(f) = a.find.as_mut() else { return };
    if f.query == text {
        return;
    }
    f.query = text;
    sync(a, false);
    let first = a.find.as_ref().and_then(|f| f.hits.iter().find(|h| **h >= f.origin).or(f.hits.first()).copied());
    if let Some(at) = first {
        a.view.set_cursor(at, false);
        a.refresh(true);
    }
    a.invalidate();
}

/// The next or previous match.
pub fn step(a: &mut App, back: bool) {
    sync(a, true);
    let Some(f) = a.find.as_mut() else { return };
    let here = a.view.cursor;
    let to = if back { f.hits.iter().rev().find(|h| **h < here).or(f.hits.last()) } else { f.hits.iter().find(|h| **h > here).or(f.hits.first()) }.copied();
    match to {
        Some(at) => {
            f.origin = at;
            a.view.set_cursor(at, false);
            a.say("", false);
        }
        None if !f.query.is_empty() => {
            let q = f.query.clone();
            a.say(format!("'{q}'을(를) 찾을 수 없습니다"), false);
        }
        None => {}
    }
    a.refresh(true);
}

/// Replaces in the active cell when it matches, then goes on to the next match.
pub fn replace_one(a: &mut App) {
    let Some(find) = a.find.as_ref().map(|f| f.query.clone()) else { return };
    let with = window_text(a.with_edit);
    match a.view.replace_here(&find, &with) {
        Err(e) => a.done::<()>(Err(e), ""),
        Ok(done) => {
            step(a, false);
            if !done && a.find.as_ref().is_some_and(|f| !f.hits.is_empty()) {
                a.say("바꿀 셀을 찾았습니다. 한 번 더 누르면 바꿉니다", false);
            }
        }
    }
}

pub fn replace_all(a: &mut App) {
    let Some(find) = a.find.as_ref().map(|f| f.query.clone()) else { return };
    if find.is_empty() {
        return a.say("찾을 내용을 먼저 입력하세요", true);
    }
    let with = window_text(a.with_edit);
    let r = a.view.replace_all(&find, &with);
    let msg = r.as_ref().map(|n| format!("셀 {n}개를 바꿨습니다 (Ctrl+Z로 되돌리기)")).unwrap_or_default();
    a.done(r, &msg);
}

/// Shows or hides the replace part.
pub fn toggle_replace(a: &mut App) {
    if let Some(f) = a.find.as_mut() {
        f.replace = !f.replace;
        let to = if f.replace { a.with_edit } else { a.find_edit };
        a.layout();
        a.focus(to);
        a.refresh(false);
    }
}

/// Keys of the two edit boxes; `data` is 1 for the replacement.
pub unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, data: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let (shift, ctrl) = (key_down(VK_SHIFT), key_down(VK_CONTROL));
            let used = with(|a| {
                match vk {
                    VK_RETURN if data == 1 => replace_one(a),
                    VK_RETURN | VK_F3 => step(a, shift),
                    VK_ESCAPE => close(a),
                    VK_TAB if a.find.as_ref().is_some_and(|f| f.replace) => a.focus(if data == 1 { a.find_edit } else { a.with_edit }),
                    VK_TAB => a.focus_home(),
                    VK_H if ctrl => toggle_replace(a),
                    VK_F if ctrl => a.focus(a.find_edit),
                    VK_Z if ctrl && window_text(hwnd).is_empty() => post_command(a.hwnd, ID_UNDO),
                    _ => return false,
                }
                true
            });
            if used == Some(true) {
                return LRESULT(0);
            }
        }
        // the keys above, and Ctrl+F and Ctrl+H, type nothing
        WM_CHAR if matches!(wp.0, 0x0D | 0x09 | 0x1B | 0x06) || (wp.0 == 0x08 && key_down(VK_CONTROL)) => return LRESULT(0),
        WM_GETDLGCODE => return LRESULT(DLGC_WANTALLKEYS as isize),
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

impl App {
    pub(super) fn paint_find(&self, l: &Lay) {
        let Some(f) = &self.find else { return };
        let (g, p) = (&self.gfx, self.pal);
        let y1 = l.find_y + height(Some(f), l.w);
        g.fill(0.0, l.find_y, l.w, y1, p.panel, 1.0);
        g.line(0.0, y1 - 0.5, l.w, y1 - 0.5, p.strong, 1.0);
        self.ui.hit(0.0, l.find_y, l.w, y1, Hit::Shield);
        let b = boxes(l.find_y, l.w);
        self.icon_button(if f.replace { 0xE70E } else { 0xE70D }, b.toggle, ID_REPLACE, 10.0);
        let (find, with) = f.edit_boxes(l.find_y, l.w);
        let field = |r: [f32; 4], inner: [f32; 4], text: &str, hint: &str| {
            g.rounded(r, 6.0, p.bg);
            g.rounded_frame(r, 6.0, p.strong, 1.0);
            self.ui.hit(r[0], r[1], r[2], r[3], Hit::Cmd(ID_FIND));
            if !self.find_is_native() {
                g.text(
                    if text.is_empty() { hint } else { text },
                    Font::Field,
                    inner[0],
                    inner[1] - 1.0,
                    inner[2],
                    inner[3],
                    if text.is_empty() { p.muted } else { p.text },
                );
            }
        };
        field(b.find, find, &f.query, "찾을 내용");
        g.icon(0xE721, [b.find[0] + 5.0, b.find[1], b.find[0] + 25.0, b.find[3]], 12.0, p.muted);
        let (at, n) = f.place(self.view.cursor);
        let (count, color) = match (at, n) {
            _ if f.query.is_empty() => (String::new(), p.muted),
            _ if f.waiting => ("Enter로 찾기".into(), p.muted),
            (_, 0) => ("없음".into(), p.red),
            (Some(i), n) => (format!("{i} / {n}{}", if n == MOST { "+" } else { "" }), p.muted),
            (None, n) => (format!("{n}{}개", if n == MOST { "+" } else { "" }), p.muted),
        };
        g.text(&count, Font::UiCenter, b.count[0], b.count[1], b.count[2], b.count[3], color);
        self.icon_button(0xE70E, b.prev, ID_FIND_PREV, 11.0);
        self.icon_button(0xE70D, b.next, ID_FIND_NEXT, 11.0);
        if let Some(inner) = with {
            field(b.with, inner, &window_text(self.with_edit), "바꿀 내용");
            self.push_button(b.one, "바꾸기", Hit::Cmd(ID_REPLACE_ONE), false);
            self.push_button(b.all, "모두 바꾸기", Hit::Cmd(ID_REPLACE_ALL), false);
        }
        self.icon_button(0xE711, b.close, ID_FIND_CLOSE, 11.0);
    }
}

/// Finds and replaces in the scene of `--smoke-test`.
pub fn smoke(a: &mut App) -> Result<(), String> {
    let paint = |a: &mut App| a.paint().map_err(|e| e.to_string());
    let home = a.view.cursor;
    a.view.set_cursor(CellCoord::new(0, 0), false);
    a.find_text.clear();
    open(a, true);
    sys::set_window_text(a.find_edit, "부산");
    changed(a);
    if a.view.cursor != CellCoord::new(2, 0) || a.find.as_ref().is_none_or(|f| f.hits.len() != 1) {
        return Err(format!("the find box went to {}", a.view.cursor.to_a1()));
    }
    paint(a)?;
    sys::set_window_text(a.with_edit, "인천");
    replace_one(a);
    if a.view.input(CellCoord::new(2, 0)) != "인천" || a.find.as_ref().is_none_or(|f| !f.hits.is_empty()) {
        return Err("replacing one match failed".into());
    }
    paint(a)?;
    a.view.undo()?;
    toggle_replace(a);
    paint(a)?;
    close(a);
    a.view.set_cursor(home, false);
    a.refresh(false);
    paint(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_fit_at_every_width() {
        let wide = Find { replace: true, query: String::new(), hits: vec![], key: Default::default(), origin: CellCoord::default(), waiting: false };
        for width in [380.0, 480.0, 560.0, 859.0, 860.0, 1280.0] {
            let b = boxes(0.0, width);
            let row = [b.toggle, b.find, b.count, b.prev, b.next];
            assert!(row.windows(2).all(|w| w[0][2] <= w[1][0]), "{width}");
            assert!(b.next[2] <= b.close[0], "{width}: {} > {}", b.next[2], b.close[0]);
            assert!(b.with[2] <= b.one[0] && b.one[2] <= b.all[0] && b.all[2] <= width, "{width}");
            if two_rows(width) {
                assert!(b.with[1] > b.find[3] - 0.01 && b.with[3] <= height(Some(&wide), width));
            } else {
                assert!(b.next[2] <= b.with[0] && b.all[2] <= b.close[0], "{width}");
            }
        }
    }
}
