//! A modal form: several fields (text, password, check box, drop-down, check list) in one
//! window with OK and Cancel. Used for the CSV import options, changing a column key, the
//! cell check list of an AI draft and the chart editor.

use super::sys::{pcwstr, wide, window_text, EM_SETSEL, WM_SETFONT};
use std::cell::RefCell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetSysColorBrush, COLOR_BTNFACE, HFONT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{LVCOLUMNW, LVITEMW};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Debug)]
pub enum Field {
    /// explanatory text (several lines allowed)
    Info(String),
    Text {
        label: String,
        text: String,
        password: bool,
    },
    Check {
        label: String,
        on: bool,
    },
    /// a drop-down list; `sel` is the chosen row
    Choice {
        label: String,
        items: Vec<String>,
        sel: usize,
    },
    /// rows with check boxes
    List {
        label: String,
        items: Vec<(String, bool)>,
    },
}

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_ALL: usize = 3;
const ID_NONE: usize = 4;
const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = 0x1000 + 54;
const LVM_INSERTCOLUMNW: u32 = 0x1000 + 97;
const LVM_INSERTITEMW: u32 = 0x1000 + 77;
const LVM_SETITEMSTATE: u32 = 0x1000 + 43;
const LVM_GETITEMSTATE: u32 = 0x1000 + 44;
const LVM_GETITEMCOUNT: u32 = 0x1000 + 4;
const LVS_EX_CHECKBOXES: usize = 0x4;
const LVS_EX_FULLROWSELECT: usize = 0x20;
const LVIS_STATEIMAGEMASK: u32 = 0xF000;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const CBS_DROPDOWNLIST: u32 = 0x0003;

struct State {
    done: bool,
    ok: bool,
    lists: Vec<HWND>,
}

thread_local! {
    static FORM: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn set_checked(list: HWND, i: usize, on: bool) {
    let item = LVITEMW {
        stateMask: windows::Win32::UI::Controls::LIST_VIEW_ITEM_STATE_FLAGS(LVIS_STATEIMAGEMASK),
        state: windows::Win32::UI::Controls::LIST_VIEW_ITEM_STATE_FLAGS(if on { 2 << 12 } else { 1 << 12 }),
        ..Default::default()
    };
    unsafe {
        SendMessageW(list, LVM_SETITEMSTATE, WPARAM(i), LPARAM(&item as *const _ as isize));
    }
}

fn is_checked(list: HWND, i: usize) -> bool {
    let st = unsafe { SendMessageW(list, LVM_GETITEMSTATE, WPARAM(i), LPARAM(LVIS_STATEIMAGEMASK as isize)) };
    (st.0 as u32 >> 12) == 2
}

unsafe extern "system" fn form_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wp.0 & 0xFFFF;
            match id {
                ID_OK | ID_CANCEL => {
                    FORM.with(|f| {
                        if let Some(f) = f.borrow_mut().as_mut() {
                            f.ok = id == ID_OK;
                            f.done = true;
                        }
                    });
                    return LRESULT(0);
                }
                ID_ALL | ID_NONE => {
                    let lists = FORM.with(|f| f.borrow().as_ref().map(|f| f.lists.clone()).unwrap_or_default());
                    for l in lists {
                        let n = SendMessageW(l, LVM_GETITEMCOUNT, WPARAM(0), LPARAM(0)).0 as usize;
                        for i in 0..n {
                            set_checked(l, i, id == ID_ALL);
                        }
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        WM_CLOSE => {
            FORM.with(|f| {
                if let Some(f) = f.borrow_mut().as_mut() {
                    f.done = true;
                }
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn label_lines(s: &str) -> f32 {
    s.lines().map(|l| (l.chars().count() as f32 / 52.0).ceil().max(1.0)).sum::<f32>().max(1.0)
}

/// Shows the form; true on OK, with the fields holding what was entered.
pub fn form(owner: HWND, title: &str, fields: &mut [Field], ok_label: &str, font: HFONT, scale: f32) -> bool {
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return false };
        let class = w!("AegisForm");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(form_proc),
            hInstance: inst.into(),
            lpszClassName: class,
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let px = |v: f32| (v * scale).round() as i32;
        let compact = fields.len() > 7;
        let field_step = if compact { 46.0 } else { 56.0 };
        let check_step = if compact { 24.0 } else { 28.0 };
        let list_h = if compact { 160.0 } else { 230.0 };
        // height of the content
        let mut h = 14.0;
        for f in fields.iter() {
            h += match f {
                Field::Info(t) => label_lines(t) * 19.0 + 6.0,
                Field::Text { .. } | Field::Choice { .. } => field_step,
                Field::Check { .. } => check_step,
                Field::List { .. } => 24.0 + list_h + 8.0,
            };
        }
        let has_list = fields.iter().any(|f| matches!(f, Field::List { .. }));
        let (w, total) = (520.0, h + 54.0 + 32.0);
        let mut r = RECT::default();
        let _ = GetWindowRect(owner, &mut r);
        let screen_h = GetSystemMetrics(SM_CYSCREEN).max(600);
        let (dw, dh) = (px(w), px(total).min(screen_h - 48));
        let (x, y) = (((r.left + r.right - dw) / 2).max(16), ((r.top + r.bottom - dh) / 2).clamp(16, (screen_h - dh - 16).max(16)));
        let t = wide(title);
        let Ok(dlg) = CreateWindowExW(WS_EX_DLGMODALFRAME, class, pcwstr(&t), WS_POPUP | WS_CAPTION | WS_SYSMENU, x, y, dw, dh, owner, None, inst, None) else {
            return false;
        };
        let child = |cls: PCWSTR, text: &str, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, x: f32, y: f32, cw: f32, ch: f32, id: usize| {
            let t = wide(text);
            let hwnd = CreateWindowExW(ex, cls, pcwstr(&t), WS_CHILD | WS_VISIBLE | style, px(x), px(y), px(cw), px(ch), dlg, HMENU(id as _), inst, None)
                .unwrap_or_default();
            SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            hwnd
        };
        let mut handles = Vec::new();
        let mut lists = Vec::new();
        let mut first_input = None;
        let mut y = 14.0;
        let cw = w - 40.0;
        for (i, f) in fields.iter().enumerate() {
            let id = 100 + i;
            match f {
                Field::Info(text) => {
                    let lh = label_lines(text) * 19.0;
                    child(w!("STATIC"), &text.replace('\n', "\r\n"), WINDOW_STYLE(0), WINDOW_EX_STYLE(0), 14.0, y, cw, lh, 0);
                    handles.push(HWND::default());
                    y += lh + 6.0;
                }
                Field::Text { label, text, password } => {
                    child(w!("STATIC"), label, WINDOW_STYLE(0), WINDOW_EX_STYLE(0), 14.0, y, cw, 18.0, 0);
                    let es = WINDOW_STYLE((ES_AUTOHSCROLL | if *password { ES_PASSWORD } else { 0 }) as u32) | WS_TABSTOP;
                    let e = child(w!("EDIT"), text, es, WS_EX_CLIENTEDGE, 14.0, y + 19.0, cw, 24.0, id);
                    first_input.get_or_insert(e);
                    handles.push(e);
                    y += field_step;
                }
                Field::Choice { label, items, sel } => {
                    child(w!("STATIC"), label, WINDOW_STYLE(0), WINDOW_EX_STYLE(0), 14.0, y, cw, 18.0, 0);
                    // the height includes the opened list
                    let c =
                        child(w!("COMBOBOX"), "", WINDOW_STYLE(CBS_DROPDOWNLIST) | WS_VSCROLL | WS_TABSTOP, WINDOW_EX_STYLE(0), 14.0, y + 19.0, cw, 240.0, id);
                    for it in items {
                        let t = wide(it);
                        SendMessageW(c, CB_ADDSTRING, WPARAM(0), LPARAM(t.as_ptr() as isize));
                    }
                    SendMessageW(c, CB_SETCURSEL, WPARAM(*sel), LPARAM(0));
                    first_input.get_or_insert(c);
                    handles.push(c);
                    y += field_step;
                }
                Field::Check { label, on } => {
                    let b = child(w!("BUTTON"), label, WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP, WINDOW_EX_STYLE(0), 14.0, y, cw, 22.0, id);
                    SendMessageW(b, BM_SETCHECK, WPARAM(*on as usize), LPARAM(0));
                    first_input.get_or_insert(b);
                    handles.push(b);
                    y += check_step;
                }
                Field::List { label, items } => {
                    child(w!("STATIC"), label, WINDOW_STYLE(0), WINDOW_EX_STYLE(0), 14.0, y, cw, 20.0, 0);
                    let style = WINDOW_STYLE((0x0001 /* LVS_REPORT */ | 0x4000 /* LVS_NOCOLUMNHEADER */ | 0x0004/* LVS_SINGLESEL */) as u32) | WS_TABSTOP;
                    let l = child(w!("SysListView32"), "", style, WS_EX_CLIENTEDGE, 14.0, y + 24.0, cw, list_h, id);
                    SendMessageW(l, LVM_SETEXTENDEDLISTVIEWSTYLE, WPARAM(0), LPARAM((LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT) as isize));
                    let col = LVCOLUMNW { mask: windows::Win32::UI::Controls::LVCF_WIDTH, cx: px(cw - 26.0), ..Default::default() };
                    SendMessageW(l, LVM_INSERTCOLUMNW, WPARAM(0), LPARAM(&col as *const _ as isize));
                    for (k, (text, on)) in items.iter().enumerate() {
                        let mut t = wide(text);
                        let item = LVITEMW {
                            mask: windows::Win32::UI::Controls::LVIF_TEXT,
                            iItem: k as i32,
                            pszText: windows::core::PWSTR(t.as_mut_ptr()),
                            ..Default::default()
                        };
                        SendMessageW(l, LVM_INSERTITEMW, WPARAM(0), LPARAM(&item as *const _ as isize));
                        set_checked(l, k, *on);
                    }
                    first_input.get_or_insert(l);
                    lists.push(l);
                    handles.push(l);
                    y += 24.0 + list_h + 8.0;
                }
            }
        }
        let by = y + 10.0;
        if has_list {
            child(w!("BUTTON"), "모두 선택", WS_TABSTOP, WINDOW_EX_STYLE(0), 14.0, by, 96.0, 28.0, ID_ALL);
            child(w!("BUTTON"), "모두 해제", WS_TABSTOP, WINDOW_EX_STYLE(0), 116.0, by, 96.0, 28.0, ID_NONE);
        }
        child(w!("BUTTON"), ok_label, WINDOW_STYLE(BS_DEFPUSHBUTTON as u32) | WS_TABSTOP, WINDOW_EX_STYLE(0), w - 40.0 - 176.0 + 14.0, by, 84.0, 28.0, ID_OK);
        child(w!("BUTTON"), "취소", WS_TABSTOP, WINDOW_EX_STYLE(0), w - 40.0 - 84.0 + 14.0, by, 84.0, 28.0, ID_CANCEL);
        FORM.with(|f| *f.borrow_mut() = Some(State { done: false, ok: false, lists }));
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(dlg, SW_SHOW);
        if let Some(e) = first_input {
            let _ = SetFocus(e);
            SendMessageW(e, EM_SETSEL, WPARAM(0), LPARAM(-1));
        }
        let mut msg = MSG::default();
        while !FORM.with(|f| f.borrow().as_ref().is_none_or(|f| f.done)) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && (msg.wParam.0 == VK_RETURN.0 as usize || msg.wParam.0 == VK_ESCAPE.0 as usize) {
                let id = if msg.wParam.0 == VK_RETURN.0 as usize { ID_OK } else { ID_CANCEL };
                SendMessageW(dlg, WM_COMMAND, WPARAM(id), LPARAM(0));
                continue;
            }
            if !IsDialogMessageW(dlg, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let ok = FORM.with(|f| f.borrow().as_ref().is_some_and(|f| f.ok));
        if ok {
            for (f, h) in fields.iter_mut().zip(&handles) {
                match f {
                    Field::Text { text, .. } => *text = window_text(*h),
                    Field::Check { on, .. } => *on = SendMessageW(*h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1,
                    Field::Choice { sel, items, .. } => {
                        let i = SendMessageW(*h, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                        if (0..items.len() as isize).contains(&i) {
                            *sel = i as usize;
                        }
                    }
                    Field::List { items, .. } => {
                        for (k, it) in items.iter_mut().enumerate() {
                            it.1 = is_checked(*h, k);
                        }
                    }
                    Field::Info(_) => {}
                }
            }
        }
        let _ = EnableWindow(owner, true);
        let _ = DestroyWindow(dlg);
        let _ = SetForegroundWindow(owner);
        FORM.with(|f| f.borrow_mut().take());
        ok
    }
}

/// The text of a `Text` field, the state of a `Check`, the row of a `Choice`, the ticked rows
/// of a `List`.
impl Field {
    pub fn text(&self) -> &str {
        match self {
            Field::Text { text, .. } => text,
            _ => "",
        }
    }

    pub fn on(&self) -> bool {
        matches!(self, Field::Check { on: true, .. })
    }

    pub fn choice(&self) -> usize {
        match self {
            Field::Choice { sel, .. } => *sel,
            _ => 0,
        }
    }

    pub fn checked(&self) -> Vec<usize> {
        match self {
            Field::List { items, .. } => items.iter().enumerate().filter(|(_, i)| i.1).map(|(k, _)| k).collect(),
            _ => Vec::new(),
        }
    }
}

/// Renders a shared declarative [`aegis_packages::forms::FormSpec`] (used by third-party process
/// packages, DB input forms and BI slicers) with the app's native modal form, keeping scaling and
/// focus consistent and preventing extensions from opening their own windows.
pub fn run_form_spec(owner: HWND, spec: &aegis_packages::forms::FormSpec, font: HFONT, scale: f32) -> Option<aegis_packages::forms::FormSubmission> {
    use aegis_core::json::Json;
    use aegis_packages::forms::{FormField, FormSubmission};
    let mut keys: Vec<Option<String>> = Vec::with_capacity(spec.fields.len());
    let mut fields: Vec<Field> = Vec::with_capacity(spec.fields.len());
    for f in &spec.fields {
        match f {
            FormField::Info { text } => {
                keys.push(None);
                fields.push(Field::Info(text.clone()));
            }
            FormField::Text { key, label, default, password } => {
                keys.push(Some(key.clone()));
                fields.push(Field::Text { label: label.clone(), text: default.clone(), password: *password });
            }
            FormField::Check { key, label, default } => {
                keys.push(Some(key.clone()));
                fields.push(Field::Check { label: label.clone(), on: *default });
            }
            FormField::Choice { key, label, items, default } => {
                keys.push(Some(key.clone()));
                fields.push(Field::Choice { label: label.clone(), items: items.clone(), sel: (*default).min(items.len().saturating_sub(1)) });
            }
            FormField::List { key, label, items } => {
                keys.push(Some(key.clone()));
                fields.push(Field::List { label: label.clone(), items: items.clone() });
            }
        }
    }
    let ok_label = if spec.ok_label.trim().is_empty() { "확인" } else { spec.ok_label.as_str() };
    if !form(owner, &spec.title, &mut fields, ok_label, font, scale) {
        return None;
    }
    let mut values = std::collections::BTreeMap::new();
    for (key_opt, field) in keys.into_iter().zip(fields.iter()) {
        let Some(key) = key_opt else { continue };
        let val = match field {
            Field::Text { text, .. } => Json::Str(text.clone()),
            Field::Check { on, .. } => Json::Bool(*on),
            Field::Choice { items, sel, .. } => Json::Str(items.get(*sel).cloned().unwrap_or_default()),
            Field::List { items, .. } => Json::Arr(items.iter().filter(|(_, on)| *on).map(|(s, _)| Json::Str(s.clone())).collect()),
            Field::Info(_) => continue,
        };
        values.insert(key, val);
    }
    Some(FormSubmission { values })
}
