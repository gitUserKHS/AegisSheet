//! Help while typing and after an edit: function name completion and argument hints in the
//! cell editor, the ▾ option button beside pasted or filled cells and the format painter.

use super::gfx::Font;
use super::inspect::{bold, Hit};
use super::menus::{cmd, popup_here, Item};
use super::{act, extra, App, Lay, Mode};
use crate::model::{PasteMode, Rect};
use aegis_core::autofill::FillMode;
use aegis_core::formula::registry::{self, FunctionRegistry};
use aegis_core::CellCoord;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::SendMessageW;

pub const ID_TAG_MENU: usize = 852;
pub const ID_PAINTER: usize = 848;
pub const ID_BORDER_COLOR: usize = 849;
const ID_TAG_PASTE: usize = 870;
const MAX_ITEMS: usize = 10;
const ITEM_H: f32 = 24.0;

/// Function names matching the word before the caret.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggest {
    /// characters: the word runs from `start` to `end` (the caret)
    pub start: usize,
    pub end: usize,
    pub items: Vec<String>,
    pub sel: usize,
}

/// What the ▾ button beside the last paste or fill offers.
#[derive(Clone, Debug, PartialEq)]
pub enum TagKind {
    Paste { at: CellCoord },
    Fill { src: Rect, dst: Rect },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub kind: TagKind,
    pub rect: Rect,
    pub sheet: usize,
    /// The undo stack can stay at capacity while its top entry changes.
    pub revision: u64,
}

/// Visible function names from `reg`, sorted.
pub fn visible_names_in(reg: &FunctionRegistry) -> Vec<String> {
    reg.names(true)
}

fn ident(c: char) -> bool {
    // Korean names count too: `매출SU` is one word, not a start of SUM
    c.is_alphanumeric() || c == '.' || c == '_'
}

/// Characters before `caret` outside string literals and quoted sheet names.
fn in_code(chars: &[char], caret: usize) -> bool {
    let (mut s, mut q) = (false, false);
    for &c in &chars[..caret.min(chars.len())] {
        match c {
            '"' if !q => s = !s,
            '\'' if !s => q = !q,
            _ => {}
        }
    }
    !s && !q
}

/// Names completing the word before the caret of a formula (`=SU|` -> SUM, SUMIF ...)
/// using only visible packages in `reg`.
pub fn completions_in(reg: &FunctionRegistry, text: &str, caret: usize) -> Option<Suggest> {
    let chars: Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    if chars.first() != Some(&'=') || !in_code(&chars, caret) {
        return None;
    }
    let mut start = caret;
    while start > 1 && ident(chars[start - 1]) {
        start -= 1;
    }
    if start == caret || !chars[start].is_ascii_alphabetic() || matches!(chars[start - 1], '!' | ':' | '$' | '[') {
        return None;
    }
    if chars.get(caret).is_some_and(|c| ident(*c) || *c == '(') {
        return None;
    }
    let word: String = chars[start..caret].iter().collect::<String>().to_ascii_uppercase();
    let mut items: Vec<String> = visible_names_in(reg).into_iter().filter(|n| n.starts_with(&word)).collect();
    // the name that is typed out, then what most people look for
    items.sort_by_key(|n| (*n != word, super::pop::common_rank(n)));
    items.truncate(200);
    if items.is_empty() || (items.len() == 1 && items[0] == word) {
        return None;
    }
    Some(Suggest { start, end: caret, items, sel: 0 })
}

#[allow(dead_code)]
pub fn completions(text: &str, caret: usize) -> Option<Suggest> {
    completions_in(&registry::default_registry(), text, caret)
}

/// The innermost function call around the caret and the argument the caret is in.
pub fn call_at(text: &str, caret: usize) -> Option<(String, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut stack: Vec<(String, usize)> = Vec::new();
    let (mut s, mut q) = (false, false);
    for i in 0..caret.min(chars.len()) {
        let c = chars[i];
        if s {
            s = c != '"';
            continue;
        }
        if q {
            q = c != '\'';
            continue;
        }
        match c {
            '"' => s = true,
            '\'' => q = true,
            '(' => {
                let mut j = i;
                while j > 0 && ident(chars[j - 1]) {
                    j -= 1;
                }
                stack.push((chars[j..i].iter().collect::<String>().to_ascii_uppercase(), 0));
            }
            ')' => {
                stack.pop();
            }
            ',' | ';' => {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
            }
            _ => {}
        }
    }
    while stack.last().is_some_and(|f| f.0.is_empty()) {
        stack.pop();
    }
    stack.pop()
}

/// The parameter list of a function from `reg` (works even for hidden packages so typing a
/// hidden function directly still gets argument hints).
pub fn signature_in(reg: &FunctionRegistry, name: &str) -> Option<String> {
    let info = reg.info(name)?;
    if info.params.is_empty() && info.package == "core" {
        return Some(String::new());
    }
    Some(info.params.to_string())
}

#[allow(dead_code)]
pub fn signature(name: &str) -> Option<String> {
    signature_in(&registry::default_registry(), name)
}

/// Which parameter of a signature an argument index lands on (a repeating tail keeps the last).
pub fn param_index(params: &[&str], arg: usize) -> usize {
    if params.last() == Some(&"...") && arg + 1 >= params.len() {
        params.len().saturating_sub(2)
    } else {
        arg.min(params.len().saturating_sub(1))
    }
}

/// The text being typed (in the cell or in the formula bar) and the characters before the caret.
pub(super) fn caret(a: &App) -> (String, usize) {
    let edit = a.typing_in();
    let text = super::window_text(edit);
    let mut start = 0u32;
    let mut end = 0u32;
    unsafe {
        SendMessageW(edit, 0x00B0 /* EM_GETSEL */, WPARAM(&mut start as *mut u32 as usize), LPARAM(&mut end as *mut u32 as isize));
    }
    let n = utf16_to_chars(&text, end as usize);
    (text, n)
}

fn utf16_to_chars(text: &str, units: usize) -> usize {
    let mut used = 0;
    let mut n = 0;
    for c in text.chars() {
        if used >= units {
            break;
        }
        used += c.len_utf16();
        n += 1;
    }
    n
}

/// After the editor text changed: the completion list follows the word being typed.
pub(super) fn update(a: &mut App) {
    if a.mode == Mode::Ready {
        a.suggest = None;
        return;
    }
    let (text, caret) = caret(a);
    let keep = a.suggest.as_ref().and_then(|s| s.items.get(s.sel).cloned());
    a.suggest = completions_in(&a.view.wb.registry, &text, caret).map(|mut s| {
        if let Some(name) = keep {
            s.sel = s.items.iter().position(|n| *n == name).unwrap_or(0);
        }
        s
    });
}

/// Puts the chosen name and an opening bracket in place of the typed word.
pub(super) fn accept(a: &mut App) -> bool {
    let Some(s) = a.suggest.take() else { return false };
    let Some(name) = s.items.get(s.sel) else { return false };
    let text = super::window_text(a.typing_in());
    let chars: Vec<char> = text.chars().collect();
    let mut out: String = chars[..s.start.min(chars.len())].iter().collect();
    out.push_str(name);
    out.push('(');
    let caret = out.chars().count();
    let rest = &chars[s.end.min(chars.len())..];
    // replacing the name of a call keeps its bracket
    out.extend(rest.strip_prefix(&['(']).unwrap_or(rest));
    extra::set_editor_text(a, &out, caret);
    a.suggest = None;
    true
}

/// Keys while the completion list is open: arrows choose, Tab accepts, Esc closes.
pub(super) fn key(a: &mut App, vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_NEXT, VK_PRIOR, VK_TAB, VK_UP};
    let Some(s) = a.suggest.as_mut() else { return false };
    let n = s.items.len();
    match vk {
        VK_DOWN => s.sel = (s.sel + 1) % n,
        VK_UP => s.sel = (s.sel + n - 1) % n,
        VK_NEXT => s.sel = (s.sel + MAX_ITEMS).min(n - 1),
        VK_PRIOR => s.sel = s.sel.saturating_sub(MAX_ITEMS),
        VK_TAB => return accept(a),
        VK_ESCAPE => a.suggest = None,
        _ => return false,
    }
    a.invalidate();
    true
}

impl App {
    /// The completion list and the argument hint under the cell or the formula bar being edited.
    pub(super) fn paint_assist(&self, l: &Lay) {
        if self.mode == Mode::Ready || self.pop.is_some() {
            return;
        }
        let (g, p) = (&self.gfx, self.pal);
        let (text, caret) = caret(self);
        let (cx, mut y) = if self.bar_editing {
            let b = self.bar_boxes(l).field;
            (b[0], b[3] + 3.0)
        } else {
            let Some((cx, cy, _, ch)) = self.cell_rect(self.view.cursor) else { return };
            (cx, cy + ch + text.matches('\n').count() as f32 * 18.0 * self.view.zoom + 3.0)
        };
        if let Some((name, arg)) = call_at(&text, caret) {
            let sig = signature_in(&self.view.wb.registry, &name).unwrap_or_else(|| "...".into());
            let params: Vec<&str> = sig.split(", ").collect();
            let cur = param_index(&params, arg);
            let mut pieces = vec![(format!("{name}("), false)];
            for (i, prm) in params.iter().enumerate() {
                pieces.push((if i + 1 < params.len() { format!("{prm}, ") } else { prm.to_string() }, i == cur));
            }
            pieces.push((")".into(), false));
            let widths: Vec<f32> = pieces.iter().map(|(t, b)| g.measure(t, if *b { Font::UiBold } else { Font::Ui }) + if *b { 2.0 } else { 0.0 }).collect();
            let w: f32 = widths.iter().sum::<f32>() + 16.0;
            let x0 = cx.min(l.w - w - 4.0).max(2.0);
            g.floating([x0, y, x0 + w, y + 24.0], 5.0, &p);
            let mut x = x0 + 8.0;
            for ((t, b), wd) in pieces.iter().zip(&widths) {
                if *b {
                    bold(g, t, x, y, x + wd + 4.0, y + 24.0, p.accent);
                } else {
                    g.text(t, Font::Ui, x, y, x + wd + 2.0, y + 24.0, p.muted);
                }
                x += wd;
            }
            y += 28.0;
        }
        let Some(s) = &self.suggest else { return };
        let first = s.sel.saturating_sub(MAX_ITEMS - 1);
        let shown: Vec<(usize, &String)> = s.items.iter().enumerate().skip(first).take(MAX_ITEMS).collect();
        let w = 400.0f32.min(l.w - 12.0);
        let x0 = cx.min(l.w - w - 4.0).max(2.0);
        let about = s.items.get(s.sel).and_then(|n| self.view.wb.registry.info(n)).map(super::pop::about_function);
        let list_h = shown.len() as f32 * ITEM_H + 8.0;
        let h = list_h + if about.is_some() { 26.0 } else { 0.0 };
        g.floating([x0, y, x0 + w, y + h], 7.0, &p);
        for (k, (i, name)) in shown.iter().enumerate() {
            let iy = y + 4.0 + k as f32 * ITEM_H;
            let r = [x0 + 4.0, iy, x0 + w - 4.0, iy + ITEM_H];
            if *i == s.sel {
                g.rounded(r, 4.0, p.soft);
            } else if self.hover == Some(Hit::Suggest(*i)) {
                g.rounded(r, 4.0, p.hover);
            }
            let nw = (g.measure(name, Font::UiBold) + 14.0).min(w * 0.6);
            bold(g, name, x0 + 12.0, iy, x0 + 12.0 + nw, iy + ITEM_H, p.text);
            if let Some(sig) = signature_in(&self.view.wb.registry, name) {
                g.text(&sig, Font::Ui, x0 + 12.0 + nw, iy, x0 + w - 8.0, iy + ITEM_H, p.muted);
            }
            self.ui.hit(r[0], r[1], r[2], r[3], Hit::Suggest(*i));
        }
        if let Some(t) = about {
            let ay = y + list_h;
            g.line(x0 + 8.0, ay, x0 + w - 8.0, ay, p.grid, 1.0);
            let count = format!("{} / {}", s.sel + 1, s.items.len());
            let cw = g.measure(&count, Font::Ui) + 12.0;
            g.text(t.lines().next().unwrap_or(""), Font::Ui, x0 + 12.0, ay, x0 + w - cw - 4.0, ay + 26.0, p.text);
            g.text(&count, Font::UiRight, x0 + w - cw - 4.0, ay, x0 + w - 8.0, ay + 26.0, p.muted);
        }
    }

    /// The ▾ button at the bottom-right corner of the last paste or fill.
    pub(super) fn paint_tag(&self, l: &Lay) {
        let Some(t) = self.live_tag() else { return };
        let (Some(r), Some(c)) = (self.row_y(t.rect.r1), Some(self.col_x(t.rect.c1))) else { return };
        let x = l.cells_x + c + self.view.col_w(t.rect.c1) + 2.0;
        let y = l.cells_y + r + self.view.row_h(t.rect.r1) + 2.0;
        if x > l.cells_x + l.cells_w || y > l.cells_y + l.cells_h {
            return;
        }
        let (g, p) = (&self.gfx, self.pal);
        g.fill(x, y, x + 26.0, y + 18.0, p.bg, 1.0);
        g.frame(x + 0.5, y + 0.5, x + 25.5, y + 17.5, p.strong, 1.0);
        g.frame(x + 4.0, y + 4.0, x + 12.0, y + 14.0, p.muted, 1.0);
        g.icon(0xE70D, [x + 13.0, y, x + 25.0, y + 18.0], 7.0, p.text);
        self.ui.hits.borrow_mut().push(([x, y, x + 26.0, y + 18.0], Hit::OptionTag));
    }

    pub(super) fn live_tag(&self) -> Option<&Tag> {
        self.tag.as_ref().filter(|t| t.revision == self.view.rev && t.sheet == self.view.sheet && self.mode == Mode::Ready)
    }

    /// Remembers the paste or fill that just happened for the ▾ button.
    pub(super) fn set_tag(&mut self, kind: TagKind) {
        let rect = match &kind {
            TagKind::Fill { dst, .. } => *dst,
            TagKind::Paste { .. } => self.view.selection(),
        };
        self.tag = Some(Tag { kind, rect, sheet: self.view.sheet, revision: self.view.rev });
    }
}

/// The menu of the ▾ button: redoes the paste or fill another way.
pub(super) fn tag_menu(hwnd: HWND) {
    let Some(t) = super::with(|a| a.live_tag().cloned()).flatten() else { return };
    let items: Vec<Item> = match t.kind {
        TagKind::Paste { .. } => vec![
            cmd(ID_TAG_PASTE, "원본 서식 유지 (기본)"),
            cmd(extra::ID_PASTE_VALUES, "값만"),
            cmd(extra::ID_PASTE_FORMULAS, "수식만"),
            cmd(extra::ID_PASTE_FORMATS, "서식만"),
            cmd(extra::ID_PASTE_TRANSPOSE, "행/열 바꿈"),
        ],
        TagKind::Fill { .. } => vec![
            cmd(extra::ID_FILL_SERIES, "연속 데이터 채우기"),
            cmd(extra::ID_FILL_COPY, "셀 복사"),
            cmd(extra::ID_FILL_FORMATS, "서식만 채우기"),
            cmd(extra::ID_FILL_NO_FORMATS, "서식 없이 채우기"),
        ],
    };
    let Some(id) = popup_here(hwnd, &items) else { return };
    act(|a| {
        if a.live_tag() != Some(&t) {
            return Err("편집 내용이 바뀌어 옵션을 적용할 수 없습니다".into());
        }
        if a.view.undo()?.is_none() {
            return Err("되돌릴 편집이 없습니다".into());
        }
        let undone = a.view.rev;
        let r = match (&t.kind, id) {
            (TagKind::Paste { at }, _) => {
                a.view.select(*at, CellCoord::new(t.rect.r1, t.rect.c1));
                match id {
                    extra::ID_PASTE_VALUES => a.view.paste_special(PasteMode::Values),
                    extra::ID_PASTE_FORMULAS => a.view.paste_special(PasteMode::Formulas),
                    extra::ID_PASTE_FORMATS => a.view.paste_special(PasteMode::Formats),
                    extra::ID_PASTE_TRANSPOSE => a.view.paste_special(PasteMode::Transpose),
                    _ => a.view.paste_original(),
                }
            }
            (TagKind::Fill { src, dst }, _) => {
                let mode = match id {
                    extra::ID_FILL_SERIES => FillMode::Series,
                    extra::ID_FILL_COPY => FillMode::Copy,
                    extra::ID_FILL_FORMATS => FillMode::Formats,
                    _ => FillMode::WithoutFormats,
                };
                a.view.fill_mode(*src, *dst, mode)
            }
        };
        let n = match r {
            Ok(n) => n,
            Err(e) => {
                // Validation or a transposed range can fail after the original
                // paste was undone. Restore it before reporting the error.
                a.view.redo()?;
                a.tag = Some(Tag { revision: a.view.rev, ..t.clone() });
                return Err(e);
            }
        };
        a.tag = (a.view.rev != undone).then(|| Tag { revision: a.view.rev, ..t.clone() });
        Ok(format!("{n}개 셀을 다시 붙였습니다"))
    });
}

/// Starts or cancels the format painter.
pub(super) fn painter(a: &mut App) -> Result<String, String> {
    if a.painter.take().is_some() {
        return Ok("서식 복사를 취소했습니다".into());
    }
    let f = a.view.copy_formats();
    a.painter = Some(f);
    Ok(format!("서식 복사: {}의 서식을 붙일 셀을 고르세요 (Esc 취소)", a.view.selection().label()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_words() {
        let reg = aegis_stem_fns::registry_with_stem();
        let s = completions_in(&reg, "=SU", 3).unwrap();
        assert_eq!((s.start, s.end), (1, 3));
        assert!(s.items.iter().any(|x| x == "SUM") && s.items.iter().any(|x| x == "SUMIF"));
        assert!(s.items.iter().all(|n| n.starts_with("SU")));
        assert_eq!(s.items[0], "SUM");
        assert!(completions_in(&reg, "=A1+vl", 6).unwrap().items.iter().any(|x| x == "VLOOKUP"));
        assert!(completions_in(&reg, "SU", 2).is_none(), "not a formula");
        assert!(completions_in(&reg, "=\"SU", 4).is_none(), "inside a string");
        assert!(completions_in(&reg, "=Sheet1!SU", 10).is_none(), "a sheet reference");
        assert!(completions_in(&reg, "=SUM", 4).is_some(), "SUM still offers SUMIF");
        assert!(completions_in(&reg, "=SUMPRODUCT", 11).is_none(), "an exact single match");
        assert!(completions_in(&reg, "=SU(", 3).is_none(), "already followed by a bracket");
        assert!(completions_in(&reg, "=MMU", 4).unwrap().items.iter().any(|x| x == "MMULT"), "STEM names too");
    }

    #[test]
    fn hints_follow_the_caret() {
        let reg = aegis_stem_fns::registry_with_stem();
        assert_eq!(call_at("=VLOOKUP(A1, B:C, ", 18), Some(("VLOOKUP".into(), 2)));
        assert_eq!(call_at("=SUM(A1, MAX(1,", 15), Some(("MAX".into(), 1)));
        assert_eq!(call_at("=SUM(A1, MAX(1,2), ", 19), Some(("SUM".into(), 2)));
        assert_eq!(call_at("=IF(\"a,b\", ", 11), Some(("IF".into(), 1)));
        assert_eq!(call_at("=(1+2", 5), None);
        assert_eq!(call_at("=SUM(1)", 7), None);
        assert!(signature_in(&reg, "VLOOKUP").unwrap().contains("범위"));
        assert_eq!(signature_in(&reg, "MMULT").as_deref(), Some("A, B"));
        let p: Vec<&str> = "숫자1, [숫자2], ...".split(", ").collect();
        assert_eq!((param_index(&p, 0), param_index(&p, 1), param_index(&p, 5)), (0, 1, 1));
    }
}
