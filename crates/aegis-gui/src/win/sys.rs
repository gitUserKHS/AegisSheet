//! Small Win32 helpers: UTF-16 strings, message boxes, file dialogs, a text prompt, the
//! clipboard, HTTPS downloads through WinHTTP and opening files with the shell.

use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

const CF_UNICODETEXT: u32 = 13;
pub const EM_SETSEL: u32 = 0x00B1;
pub const WM_SETFONT: u32 = 0x0030;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn pcwstr(v: &[u16]) -> PCWSTR {
    PCWSTR(v.as_ptr())
}

pub fn window_text(hwnd: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..got])
    }
}

pub fn set_window_text(hwnd: HWND, text: &str) {
    let w = wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, pcwstr(&w));
    }
}

pub fn message(hwnd: HWND, text: &str, caption: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let (t, c) = (wide(text), wide(caption));
    unsafe { MessageBoxW(hwnd, pcwstr(&t), pcwstr(&c), style) }
}

pub fn error(hwnd: HWND, text: &str) {
    message(hwnd, text, "AegisSheet", MB_OK | MB_ICONWARNING);
}

/// Filter entries are (label, "*.a;*.b").
pub fn file_dialog(hwnd: HWND, save: bool, filters: &[(&str, &str)], default_ext: &str, initial: Option<&str>) -> Option<PathBuf> {
    let mut filter: Vec<u16> = Vec::new();
    for (label, pat) in filters {
        filter.extend(label.encode_utf16().chain([0]));
        filter.extend(pat.encode_utf16().chain([0]));
    }
    filter.push(0);
    let mut file = vec![0u16; 4096];
    if let Some(init) = initial {
        for (i, c) in init.encode_utf16().take(4000).enumerate() {
            file[i] = c;
        }
    }
    let ext = wide(default_ext);
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: pcwstr(&filter),
        lpstrFile: windows::core::PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrDefExt: pcwstr(&ext),
        Flags: OFN_EXPLORER | OFN_PATHMUSTEXIST | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST },
        ..Default::default()
    };
    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    if !ok.as_bool() {
        return None;
    }
    let n = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file[..n])))
}

pub fn open_dialog(hwnd: HWND) -> Option<PathBuf> {
    file_dialog(
        hwnd,
        false,
        &[
            ("스프레드시트 (*.aegis; *.xlsx; *.xlsm; *.csv; *.jsonl)", "*.aegis;*.xlsx;*.xlsm;*.csv;*.jsonl;*.ndjson"),
            ("데이터베이스 (*.accdb; *.mdb; *.sqlite; *.db)", "*.accdb;*.mdb;*.sqlite;*.sqlite3;*.db"),
            ("AegisSheet (*.aegis)", "*.aegis"),
            ("Excel (*.xlsx; *.xlsm)", "*.xlsx;*.xlsm"),
            ("CSV (*.csv)", "*.csv"),
            ("모든 파일", "*.*"),
        ],
        "aegis",
        None,
    )
}

pub fn save_dialog(hwnd: HWND, initial: Option<&str>) -> Option<PathBuf> {
    file_dialog(
        hwnd,
        true,
        &[("AegisSheet (*.aegis)", "*.aegis"), ("Excel (*.xlsx)", "*.xlsx"), ("Excel 매크로 사용 (*.xlsm)", "*.xlsm"), ("CSV, 현재 시트 (*.csv)", "*.csv")],
        "aegis",
        initial,
    )
}

// ---- a small modal text prompt ------------------------------------------------------------------

struct Prompt {
    edit: HWND,
    result: Option<String>,
    done: bool,
}

thread_local! {
    static PROMPT: std::cell::RefCell<Option<Prompt>> = const { std::cell::RefCell::new(None) };
}

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_COPY: usize = 3;

unsafe extern "system" fn prompt_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wp.0 & 0xFFFF;
            if id == ID_COPY {
                let text = PROMPT.with(|p| p.borrow().as_ref().map(|p| window_text(p.edit)));
                if let Some(t) = text {
                    let _ = clipboard_set(hwnd, &t);
                }
                return LRESULT(0);
            }
            if id == ID_OK || id == ID_CANCEL {
                PROMPT.with(|p| {
                    if let Some(p) = p.borrow_mut().as_mut() {
                        if id == ID_OK {
                            p.result = Some(window_text(p.edit));
                        }
                        p.done = true;
                    }
                });
                return LRESULT(0);
            }
        }
        WM_CLOSE => {
            PROMPT.with(|p| {
                if let Some(p) = p.borrow_mut().as_mut() {
                    p.done = true;
                }
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Asks for one line of text; `password` hides it. Returns None on Cancel.
pub fn prompt(owner: HWND, title: &str, label: &str, initial: &str, password: bool, font: windows::Win32::Graphics::Gdi::HFONT, scale: f32) -> Option<String> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("AegisPrompt");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(prompt_proc),
            hInstance: inst.into(),
            lpszClassName: class,
            hbrBackground: windows::Win32::Graphics::Gdi::GetSysColorBrush(windows::Win32::Graphics::Gdi::COLOR_BTNFACE),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let px = |v: f32| (v * scale).round() as i32;
        let (w, h) = (px(420.0), px(150.0));
        let mut r = windows::Win32::Foundation::RECT::default();
        let _ = GetWindowRect(owner, &mut r);
        let (x, y) = ((r.left + r.right - w) / 2, (r.top + r.bottom - h) / 2);
        let t = wide(title);
        let dlg = CreateWindowExW(WS_EX_DLGMODALFRAME, class, pcwstr(&t), WS_POPUP | WS_CAPTION | WS_SYSMENU, x, y, w, h, owner, None, inst, None).ok()?;
        let child = |cls: PCWSTR, text: &str, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, x: f32, y: f32, cw: f32, ch: f32, id: usize| {
            let t = wide(text);
            let hwnd = CreateWindowExW(ex, cls, pcwstr(&t), WS_CHILD | WS_VISIBLE | style, px(x), px(y), px(cw), px(ch), dlg, HMENU(id as _), inst, None)
                .unwrap_or_default();
            SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            hwnd
        };
        child(w!("STATIC"), label, WINDOW_STYLE(0), WINDOW_EX_STYLE(0), 14.0, 12.0, 380.0, 20.0, 0);
        let es = WINDOW_STYLE((ES_AUTOHSCROLL | if password { ES_PASSWORD } else { 0 }) as u32) | WS_TABSTOP;
        let edit = child(w!("EDIT"), initial, es, WS_EX_CLIENTEDGE, 14.0, 36.0, 376.0, 26.0, 100);
        child(w!("BUTTON"), "확인", WINDOW_STYLE(BS_DEFPUSHBUTTON as u32) | WS_TABSTOP, WINDOW_EX_STYLE(0), 214.0, 74.0, 84.0, 28.0, ID_OK);
        child(w!("BUTTON"), "취소", WS_TABSTOP, WINDOW_EX_STYLE(0), 306.0, 74.0, 84.0, 28.0, ID_CANCEL);
        PROMPT.with(|p| *p.borrow_mut() = Some(Prompt { edit, result: None, done: false }));
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(dlg, SW_SHOW);
        let _ = SetFocus(edit);
        SendMessageW(edit, EM_SETSEL, WPARAM(0), LPARAM(-1));
        let mut msg = MSG::default();
        while !PROMPT.with(|p| p.borrow().as_ref().is_none_or(|p| p.done)) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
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
        let _ = EnableWindow(owner, true);
        let _ = DestroyWindow(dlg);
        let _ = SetForegroundWindow(owner);
        PROMPT.with(|p| p.borrow_mut().take()).and_then(|p| p.result)
    }
}

// ---- report window ------------------------------------------------------------------------------

/// Shows a long text (a report) in a modal window with a read-only, scrollable box and buttons
/// to copy it or close.
pub fn show_text(owner: HWND, title: &str, text: &str, font: windows::Win32::Graphics::Gdi::HFONT, scale: f32) {
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let class = w!("AegisPrompt");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(prompt_proc),
            hInstance: inst.into(),
            lpszClassName: class,
            hbrBackground: windows::Win32::Graphics::Gdi::GetSysColorBrush(windows::Win32::Graphics::Gdi::COLOR_BTNFACE),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let px = |v: f32| (v * scale).round() as i32;
        let (w, h) = (px(760.0), px(560.0));
        let mut r = windows::Win32::Foundation::RECT::default();
        let _ = GetWindowRect(owner, &mut r);
        let (x, y) = ((r.left + r.right - w) / 2, (r.top + r.bottom - h) / 2);
        let t = wide(title);
        let Ok(dlg) = CreateWindowExW(WS_EX_DLGMODALFRAME, class, pcwstr(&t), WS_POPUP | WS_CAPTION | WS_SYSMENU, x, y, w, h, owner, None, inst, None) else {
            return;
        };
        let child = |cls: PCWSTR, text: &str, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, x: f32, y: f32, cw: f32, ch: f32, id: usize| {
            let t = wide(text);
            let hwnd = CreateWindowExW(ex, cls, pcwstr(&t), WS_CHILD | WS_VISIBLE | style, px(x), px(y), px(cw), px(ch), dlg, HMENU(id as _), inst, None)
                .unwrap_or_default();
            SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            hwnd
        };
        let es = WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | ES_AUTOHSCROLL) as u32) | WS_VSCROLL | WS_HSCROLL | WS_TABSTOP;
        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        let edit = child(w!("EDIT"), &text, es, WS_EX_CLIENTEDGE, 12.0, 12.0, 720.0, 460.0, 100);
        child(w!("BUTTON"), "복사", WS_TABSTOP, WINDOW_EX_STYLE(0), 540.0, 482.0, 90.0, 28.0, ID_COPY);
        child(w!("BUTTON"), "닫기", WINDOW_STYLE(BS_DEFPUSHBUTTON as u32) | WS_TABSTOP, WINDOW_EX_STYLE(0), 642.0, 482.0, 90.0, 28.0, ID_CANCEL);
        PROMPT.with(|p| *p.borrow_mut() = Some(Prompt { edit, result: None, done: false }));
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(dlg, SW_SHOW);
        let _ = SetFocus(edit);
        SendMessageW(edit, EM_SETSEL, WPARAM(0), LPARAM(0));
        let mut msg = MSG::default();
        while !PROMPT.with(|p| p.borrow().as_ref().is_none_or(|p| p.done)) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && (msg.wParam.0 == VK_RETURN.0 as usize || msg.wParam.0 == VK_ESCAPE.0 as usize) {
                SendMessageW(dlg, WM_COMMAND, WPARAM(ID_CANCEL), LPARAM(0));
                continue;
            }
            if !IsDialogMessageW(dlg, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let _ = EnableWindow(owner, true);
        let _ = DestroyWindow(dlg);
        let _ = SetForegroundWindow(owner);
        PROMPT.with(|p| p.borrow_mut().take());
    }
}

// ---- colours and fonts --------------------------------------------------------------------------

thread_local! {
    static CUSTOM_COLORS: std::cell::RefCell<[windows::Win32::Foundation::COLORREF; 16]> =
        const { std::cell::RefCell::new([windows::Win32::Foundation::COLORREF(0x00FF_FFFF); 16]) };
}

/// The Windows colour dialog. Colours are 0xRRGGBB.
pub fn choose_color(owner: HWND, initial: u32) -> Option<u32> {
    use windows::Win32::UI::Controls::Dialogs::{ChooseColorW, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW};
    let bgr = |c: u32| ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF);
    CUSTOM_COLORS.with(|cc| {
        let mut custom = cc.borrow_mut();
        let mut d = CHOOSECOLORW {
            lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: owner,
            rgbResult: windows::Win32::Foundation::COLORREF(bgr(initial)),
            lpCustColors: custom.as_mut_ptr(),
            Flags: CC_RGBINIT | CC_FULLOPEN,
            ..Default::default()
        };
        unsafe { ChooseColorW(&mut d).as_bool().then(|| bgr(d.rgbResult.0)) }
    })
}

unsafe extern "system" fn font_proc(
    lf: *const windows::Win32::Graphics::Gdi::LOGFONTW,
    _tm: *const windows::Win32::Graphics::Gdi::TEXTMETRICW,
    _ty: u32,
    lp: LPARAM,
) -> i32 {
    let names = &mut *(lp.0 as *mut Vec<String>);
    let face = &(*lf).lfFaceName;
    let n = face.iter().position(|c| *c == 0).unwrap_or(face.len());
    let name = String::from_utf16_lossy(&face[..n]);
    if !name.starts_with('@') && !name.is_empty() {
        names.push(name);
    }
    1
}

/// Font families installed on this PC, sorted, without vertical (@) variants.
pub fn font_families() -> Vec<String> {
    use windows::Win32::Graphics::Gdi::{EnumFontFamiliesExW, GetDC, ReleaseDC, DEFAULT_CHARSET, LOGFONTW};
    let mut names: Vec<String> = Vec::new();
    unsafe {
        let dc = GetDC(None);
        let lf = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
        EnumFontFamiliesExW(dc, &lf, Some(font_proc), LPARAM(&mut names as *mut Vec<String> as isize), 0);
        ReleaseDC(None, dc);
    }
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

pub const CB_ADDSTRING: u32 = 0x0143;
pub const CB_GETCURSEL: u32 = 0x0147;
pub const CB_GETLBTEXT: u32 = 0x0148;
pub const CB_GETLBTEXTLEN: u32 = 0x0149;
pub const CBN_SELCHANGE: u32 = 1;

pub fn combo_add(combo: HWND, item: &str) {
    let w = wide(item);
    unsafe {
        SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
    }
}

/// The text of the list item picked in a combo box.
pub fn combo_selected(combo: HWND) -> Option<String> {
    unsafe {
        let i = SendMessageW(combo, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
        if i < 0 {
            return None;
        }
        let n = SendMessageW(combo, CB_GETLBTEXTLEN, WPARAM(i as usize), LPARAM(0)).0.max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        SendMessageW(combo, CB_GETLBTEXT, WPARAM(i as usize), LPARAM(buf.as_mut_ptr() as isize));
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

// ---- clipboard ----------------------------------------------------------------------------------

pub fn clipboard_set(hwnd: HWND, text: &str) -> Result<(), String> {
    let data: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        OpenClipboard(hwnd).map_err(|e| format!("clipboard: {e}"))?;
        let res = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|e| e.to_string())?;
            let mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2).map_err(|e| e.to_string())?;
            let p = GlobalLock(mem) as *mut u16;
            if p.is_null() {
                let _ = GlobalFree(mem);
                return Err("GlobalLock failed".into());
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(mem);
            if SetClipboardData(CF_UNICODETEXT, HANDLE(mem.0)).is_err() {
                let _ = GlobalFree(mem);
                return Err("SetClipboardData failed".into());
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

pub fn clipboard_get(hwnd: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(hwnd).ok()?;
        let out = (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut n = 0;
            while *p.add(n) != 0 && n < 64 << 20 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(HGLOBAL(h.0));
            Some(s)
        })();
        let _ = CloseClipboard();
        out
    }
}

// ---- shell ----------------------------------------------------------------------------------------

pub fn shell_open(hwnd: HWND, file: &str, params: &str) -> Result<(), String> {
    let (f, p) = (wide(file), wide(params));
    let r = unsafe { ShellExecuteW(hwnd, w!("open"), pcwstr(&f), if params.is_empty() { PCWSTR::null() } else { pcwstr(&p) }, PCWSTR::null(), SW_SHOWNORMAL) };
    if r.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("could not open {file}"))
    }
}

/// True when an Inno Setup uninstaller sits beside the executable (an installed copy).
pub fn is_installed_copy() -> bool {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("unins000.exe").exists())).unwrap_or(false)
}

// ---- HTTPS GET through WinHTTP ------------------------------------------------------------------

struct Inet(*mut core::ffi::c_void);

impl Drop for Inet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// GETs an HTTPS URL on the trusted release hosts, following redirects that stay on them.
pub fn https_get(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    use crate::updater::is_trusted_release_url;
    if !is_trusted_release_url(url) {
        return Err(format!("untrusted URL: {url}"));
    }
    let wurl: Vec<u16> = url.encode_utf16().collect();
    let mut host = vec![0u16; 256];
    let mut path = vec![0u16; 2048];
    let mut uc = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: windows::core::PWSTR(host.as_mut_ptr()),
        dwHostNameLength: host.len() as u32,
        lpszUrlPath: windows::core::PWSTR(path.as_mut_ptr()),
        dwUrlPathLength: path.len() as u32,
        ..Default::default()
    };
    unsafe {
        WinHttpCrackUrl(&wurl, 0, &mut uc).map_err(|_| "bad URL".to_string())?;
        if uc.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
            return Err("Only HTTPS URLs are permitted".into());
        }
        let ua = wide(&format!("AegisSheet/{}", env!("CARGO_PKG_VERSION")));
        let session = Inet(WinHttpOpen(pcwstr(&ua), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let _ = WinHttpSetTimeouts(session.0, 8000, 8000, 15000, 60000);
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes();
        let _ = WinHttpSetOption(Some(session.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&policy));
        let conn = Inet(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), uc.nPort, 0));
        if conn.0.is_null() {
            return Err("WinHttpConnect failed".into());
        }
        let req = Inet(WinHttpOpenRequest(conn.0, w!("GET"), PCWSTR(path.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if req.0.is_null() {
            return Err("WinHttpOpenRequest failed".into());
        }
        if url.starts_with("https://api.github.com/") {
            let hdr: Vec<u16> = "Accept: application/vnd.github+json\r\n".encode_utf16().collect();
            let _ = WinHttpAddRequestHeaders(req.0, &hdr, WINHTTP_ADDREQ_FLAG_ADD);
        }
        WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(|_| "Network request failed (offline or GitHub unreachable)".to_string())?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| "Network request failed (offline or GitHub unreachable)".to_string())?;
        let mut status = 0u32;
        let mut len = 4u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as _),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(|_| "no HTTP status".to_string())?;
        if status != 200 {
            return Err(format!("HTTP status {status}"));
        }
        // the final URL after redirects must still be a trusted release host
        let mut flen = 0u32;
        let _ = WinHttpQueryOption(req.0, WINHTTP_OPTION_URL, None, &mut flen);
        if flen > 2 {
            let mut buf = vec![0u16; flen as usize / 2 + 1];
            if WinHttpQueryOption(req.0, WINHTTP_OPTION_URL, Some(buf.as_mut_ptr() as _), &mut flen).is_ok() {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let final_url = String::from_utf16_lossy(&buf[..n]);
                if !is_trusted_release_url(&final_url) {
                    return Err("Redirected URL left trusted GitHub release hosts".into());
                }
            }
        }
        let mut out = Vec::new();
        loop {
            let mut avail = 0u32;
            WinHttpQueryDataAvailable(req.0, &mut avail).map_err(|_| "download interrupted".to_string())?;
            if avail == 0 {
                break;
            }
            if out.len() + avail as usize > max_bytes {
                return Err("Download exceeded maximum allowed size".into());
            }
            let old = out.len();
            out.resize(old + avail as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(req.0, out[old..].as_mut_ptr() as _, avail, &mut read).map_err(|_| "download interrupted".to_string())?;
            out.truncate(old + read as usize);
        }
        Ok(out)
    }
}
