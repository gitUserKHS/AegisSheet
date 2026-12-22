//! Native message boxes for short notices and a scrollable dialog for long text.

use super::sys::{clipboard_set, pcwstr, set_window_text, wide, window_text, WM_SETFONT};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_GETFIRSTVISIBLELINE, EM_GETLINECOUNT, EM_LINESCROLL};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;

const COPY: i32 = 100;
const BODY: i32 = 101;
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0);
const EX_STYLE: WINDOW_EX_STYLE = WS_EX_DLGMODALFRAME;

type Buttons = &'static [(i32, &'static str)];
const OK: Buttons = &[(IDOK.0, "확인")];
const YES_NO: Buttons = &[(IDYES.0, "예"), (IDNO.0, "아니요")];
const YES_NO_CANCEL: Buttons = &[(IDYES.0, "예"), (IDNO.0, "아니요"), (IDCANCEL.0, "취소")];
const REPORT: Buttons = &[(COPY, "복사"), (IDCANCEL.0, "닫기")];

// A standard dialog template followed by the empty menu, class and title entries.
#[repr(C, align(4))]
struct Template {
    header: DLGTEMPLATE,
    menu_class_title: [u16; 3],
}

static TEMPLATE: Template =
    Template { header: DLGTEMPLATE { style: STYLE.0, dwExtendedStyle: EX_STYLE.0, cdit: 0, x: 0, y: 0, cx: 280, cy: 160 }, menu_class_title: [0; 3] };

struct Dialog<'a> {
    owner: HWND,
    title: &'a str,
    text: &'a [u16],
    font: HFONT,
    dpi: u32,
    buttons: Buttons,
    default: i32,
    icon: PCWSTR,
    wrap: bool,
    hidden: bool,
}

fn pixels(dips: i32, dpi: u32) -> i32 {
    (dips * dpi as i32 + 48) / 96
}

fn text_for_edit(text: &str) -> Vec<u16> {
    wide(&text.replace('\0', "␀").replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n"))
}

pub(super) unsafe fn work_area(owner: HWND) -> RECT {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() {
        info.rcWork
    } else {
        RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN).max(1), bottom: GetSystemMetrics(SM_CYSCREEN).max(1) }
    }
}

unsafe fn needs_scroll(owner: HWND, text: &mut [u16], font: HFONT, dpi: u32) -> bool {
    if text.len() > 1024 {
        return true;
    }
    let work = work_area(owner);
    let width = pixels(400, dpi).min((work.right - work.left) / 2).max(1);
    let height = pixels(120, dpi).min((work.bottom - work.top) / 3);
    let dc = GetDC(owner);
    if dc.is_invalid() {
        return text.len() > 200 || text.iter().filter(|&&c| c == b'\n' as u16).count() > 5;
    }
    let prev = SelectObject(dc, font);
    let mut rect = RECT { right: width, ..Default::default() };
    let measured = DrawTextW(dc, text, &mut rect, DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX);
    if !prev.is_invalid() {
        SelectObject(dc, prev);
    }
    ReleaseDC(owner, dc);
    measured > height || rect.right > width
}

fn alert_buttons(style: MESSAGEBOX_STYLE) -> Option<(Buttons, i32)> {
    let buttons = match style & MB_TYPEMASK {
        MB_OK => OK,
        MB_YESNO => YES_NO,
        MB_YESNOCANCEL => YES_NO_CANCEL,
        _ => return None,
    };
    let index = ((style & MB_DEFMASK).0 >> 8) as usize;
    Some((buttons, buttons.get(index).unwrap_or(&buttons[0]).0))
}

pub fn message(owner: HWND, text: &str, title: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let mut text = text_for_edit(text);
    unsafe {
        if let Some((buttons, default)) = alert_buttons(style) {
            let dpi = GetDpiForWindow(owner).max(96);
            let font = CreateFontW(-pixels(14, dpi), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"));
            // Exclude the trailing NUL from the measured string.
            let len = text.len() - 1;
            let result = if needs_scroll(owner, &mut text[..len], font, dpi) {
                let icon = match style & MB_ICONMASK {
                    MB_ICONWARNING => IDI_WARNING,
                    MB_ICONQUESTION => IDI_QUESTION,
                    MB_ICONINFORMATION => IDI_INFORMATION,
                    MB_ICONERROR => IDI_ERROR,
                    _ => PCWSTR::null(),
                };
                show(&Dialog { owner, title, text: &text, font, dpi, buttons, default, icon, wrap: true, hidden: false })
            } else {
                None
            };
            if !font.is_invalid() {
                let _ = DeleteObject(font);
            }
            if let Some(result) = result {
                return result;
            }
        }
        MessageBoxW(owner, pcwstr(&text), pcwstr(&wide(title)), style)
    }
}

/// Reports preserve table alignment and also offer horizontal scrolling.
pub fn show_text(owner: HWND, title: &str, text: &str, font: HFONT, scale: f32) {
    let text = text_for_edit(text);
    let dpi = (96.0 * scale).round() as u32;
    let _ = unsafe {
        show(&Dialog { owner, title, text: &text, font, dpi, buttons: REPORT, default: IDCANCEL.0, icon: PCWSTR::null(), wrap: false, hidden: false })
    };
}

unsafe fn show(dialog: &Dialog<'_>) -> Option<MESSAGEBOX_RESULT> {
    let inst = GetModuleHandleW(None).ok()?;
    let result = DialogBoxIndirectParamW(inst, &TEMPLATE.header, dialog.owner, Some(dialog_proc), LPARAM(dialog as *const _ as isize));
    (result != -1).then_some(MESSAGEBOX_RESULT(result as i32))
}

unsafe fn populate(hwnd: HWND, dialog: &Dialog<'_>) -> windows::core::Result<HWND> {
    let px = |dips| pixels(dips, dialog.dpi);
    let work = work_area(dialog.owner);
    let mut owner_rect = work;
    let _ = GetWindowRect(dialog.owner, &mut owner_rect);
    let mut frame = RECT::default();
    AdjustWindowRectExForDpi(&mut frame, STYLE, false, EX_STYLE, dialog.dpi)?;
    let (fw, fh) = (frame.right - frame.left, frame.bottom - frame.top);
    let width = px(if dialog.wrap { 620 } else { 740 }).min((work.right - work.left - fw).max(1));
    let height = px(if dialog.wrap { 310 } else { 520 }).min((work.bottom - work.top - fh).max(1));
    let (outer_w, outer_h) = (width + fw, height + fh);
    let x = ((owner_rect.left + owner_rect.right - outer_w) / 2).clamp(work.left, (work.right - outer_w).max(work.left));
    let y = ((owner_rect.top + owner_rect.bottom - outer_h) / 2).clamp(work.top, (work.bottom - outer_h).max(work.top));
    SetWindowPos(hwnd, None, x, y, outer_w, outer_h, SWP_NOACTIVATE | SWP_NOZORDER)?;
    set_window_text(hwnd, dialog.title);

    let inst = GetModuleHandleW(None)?;
    let child = |class, text, style, ex, id, (x, y, w, h)| {
        let control = CreateWindowExW(ex, class, text, WS_CHILD | WS_VISIBLE | style, x, y, w, h, hwnd, HMENU(id as _), inst, None)?;
        SendMessageW(control, WM_SETFONT, WPARAM(dialog.font.0 as usize), LPARAM(1));
        Ok::<_, windows::core::Error>(control)
    };
    let pad = px(12).min(width / 8).min(height / 8);
    let gap = px(8);
    let icon = if dialog.icon.is_null() { None } else { LoadIconW(None, dialog.icon).ok() };
    let mut left = pad;
    if let Some(icon) = icon.filter(|_| width >= px(180)) {
        // SS_ICON: use the same system icon as the short message box.
        let field = child(w!("STATIC"), PCWSTR::null(), WINDOW_STYLE(3), WINDOW_EX_STYLE(0), 0, (pad, pad, px(32), px(32)))?;
        SendMessageW(field, STM_SETICON, WPARAM(icon.0 as usize), LPARAM(0));
        left += px(44);
    }
    let button_h = px(28).min(height / 3);
    let button_y = height - pad - button_h;
    let count = dialog.buttons.len() as i32;
    let button_w = px(88).min(((width - 2 * pad - gap * (count - 1)) / count).max(1));
    let mut x = (width - pad - count * button_w - gap * (count - 1)).max(0);
    let mut default_button = HWND::default();
    for &(id, label) in dialog.buttons {
        let button_style = if id == dialog.default { BS_DEFPUSHBUTTON } else { BS_PUSHBUTTON };
        let button = child(
            w!("BUTTON"),
            pcwstr(&wide(label)),
            WINDOW_STYLE(button_style as u32) | WS_TABSTOP,
            WINDOW_EX_STYLE(0),
            id,
            (x, button_y, button_w, button_h),
        )?;
        if id == dialog.default {
            default_button = button;
        }
        x += button_w + gap;
    }

    let mut edit_style = WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32) | WS_VSCROLL | WS_TABSTOP;
    if !dialog.wrap {
        edit_style |= WINDOW_STYLE(ES_AUTOHSCROLL as u32) | WS_HSCROLL;
    }
    child(w!("EDIT"), pcwstr(dialog.text), edit_style, WS_EX_CLIENTEDGE, BODY, (left, pad, (width - left - pad).max(1), (button_y - gap - pad).max(1)))?;
    SendMessageW(hwnd, DM_SETDEFID, WPARAM(dialog.default as usize), LPARAM(0));
    if dialog.buttons == YES_NO {
        let _ = EnableMenuItem(GetSystemMenu(hwnd, false), SC_CLOSE, MF_BYCOMMAND | MF_GRAYED);
    }
    Ok(default_button)
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if let Some(answer) = super::theme::dialog_message(hwnd, msg, wp) {
        return answer.0;
    }
    if msg == WM_INITDIALOG {
        let dialog = &*(lp.0 as *const Dialog<'_>);
        match populate(hwnd, dialog) {
            Ok(button) if !dialog.hidden => {
                super::theme::apply(hwnd);
                SendMessageW(hwnd, WM_NEXTDLGCTL, WPARAM(button.0 as usize), LPARAM(1));
            }
            Err(_) if !dialog.hidden => {
                let _ = EndDialog(hwnd, -1);
            }
            _ => {}
        }
        return 0;
    }
    let id = match msg {
        WM_CLOSE => IDCANCEL.0,
        WM_COMMAND => (wp.0 & 0xffff) as i32,
        _ => return 0,
    };
    if id == COPY {
        if let Ok(body) = GetDlgItem(hwnd, BODY) {
            let _ = clipboard_set(hwnd, &window_text(body));
        }
        return 1;
    }
    if [IDOK.0, IDCANCEL.0, IDYES.0, IDNO.0].contains(&id) {
        let id = if id == IDCANCEL.0 && GetDlgItem(hwnd, IDCANCEL.0).is_err() { IDOK.0 } else { id };
        if GetDlgItem(hwnd, id).is_ok() {
            let _ = EndDialog(hwnd, id as isize);
        }
        return 1;
    }
    0
}

/// Exercises the actual wrapping edit and default action without showing or activating a window.
pub fn smoke(owner: HWND) -> Result<(), String> {
    unsafe {
        let dpi = GetDpiForWindow(owner).max(96);
        let font = HFONT(GetStockObject(DEFAULT_GUI_FONT).0);
        let mut short = text_for_edit("저장했습니다.");
        let short_len = short.len() - 1;
        let mut wide_line = text_for_edit(&"긴경로와공백없는한글".repeat(48));
        let wide_len = wide_line.len() - 1;
        let text = text_for_edit(&format!("{}\n안내의 마지막 줄", "긴경로와공백없는한글".repeat(4000)));
        let len = text.len() - 1;
        if needs_scroll(owner, &mut short[..short_len], font, dpi) || !needs_scroll(owner, &mut wide_line[..wide_len], font, dpi) {
            return Err("notice text measurement did not distinguish short and overflowing messages".into());
        }
        let (buttons, default) = alert_buttons(MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2).ok_or("missing notice actions")?;
        let dialog = Dialog { owner, title: "알림", text: &text, font, dpi, buttons, default, icon: IDI_WARNING, wrap: true, hidden: true };
        let inst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let hwnd =
            CreateDialogIndirectParamW(inst, &TEMPLATE.header, owner, Some(dialog_proc), LPARAM(&dialog as *const _ as isize)).map_err(|e| e.to_string())?;
        let checked = (|| {
            let mut bounds = RECT::default();
            GetWindowRect(hwnd, &mut bounds).map_err(|e| e.to_string())?;
            let work = work_area(owner);
            if bounds.left < work.left || bounds.top < work.top || bounds.right > work.right || bounds.bottom > work.bottom {
                return Err("long notice extends outside the monitor's work area".into());
            }
            let edit = GetDlgItem(hwnd, BODY).map_err(|e| e.to_string())?;
            let lines = SendMessageW(edit, EM_GETLINECOUNT, WPARAM(0), LPARAM(0)).0;
            let default_id = SendMessageW(hwnd, DM_GETDEFID, WPARAM(0), LPARAM(0)).0 & 0xffff;
            let style = WINDOW_STYLE(GetWindowLongW(edit, GWL_STYLE) as u32);
            if lines <= 2 || default_id != IDNO.0 as isize || !style.contains(WS_VSCROLL) || style.contains(WS_HSCROLL) || IsWindowVisible(hwnd).as_bool() {
                return Err("long notice did not wrap or keep its default action".into());
            }
            if window_text(edit).encode_utf16().ne(text[..len].iter().copied()) {
                return Err("long notice lost part of its original text".into());
            }
            SendMessageW(edit, EM_LINESCROLL, WPARAM(0), LPARAM(lines));
            if SendMessageW(edit, EM_GETFIRSTVISIBLELINE, WPARAM(0), LPARAM(0)).0 <= 0 {
                return Err("long notice could not scroll down".into());
            }
            Ok(())
        })();
        let _ = DestroyWindow(hwnd);
        checked
    }
}
