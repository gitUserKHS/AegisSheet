//! The colours of the light and the dark theme, and the same look for the native parts of the
//! app: title bars, pop-up menus, edit boxes and dialogs.
//!
//! Native windows ask for their colours while the app is busy, so the current theme lives in a
//! thread-local of its own instead of in `App`.

use super::sys::{pcwstr, wide};
use std::cell::Cell;
use windows::core::{w, PCSTR, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, SetBkColor, SetTextColor, HBRUSH, HDC};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetClientRect, GetWindowLongW, BS_AUTOCHECKBOX, GWL_STYLE, WM_CTLCOLORBTN, WM_CTLCOLORDLG, WM_CTLCOLOREDIT,
    WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_ERASEBKGND,
};

/// Colours of one theme (0xRRGGBB).
#[derive(Clone, Copy)]
pub struct Palette {
    /// the cells and other surfaces that hold content
    pub bg: u32,
    /// the frame around everything: tab strip and status bar
    pub chrome: u32,
    /// the ribbon, the formula bar, sheet tabs and the inspector
    pub panel: u32,
    pub header: u32,
    pub header_sel: u32,
    pub grid: u32,
    /// borders of boxes and dividers
    pub strong: u32,
    /// a control under the pointer
    pub hover: u32,
    /// a control that is switched on
    pub soft: u32,
    pub sel: u32,
    pub sel_alpha: f32,
    pub sel_border: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub text: u32,
    pub muted: u32,
    /// disabled controls
    pub faint: u32,
    pub red: u32,
}

pub const LIGHT: Palette = Palette {
    bg: 0xFFFFFF,
    chrome: 0xE8EEEC,
    panel: 0xF9FBFA,
    header: 0xF4F7F6,
    header_sel: 0xD5ECE7,
    grid: 0xE1E7E5,
    strong: 0xCBD6D3,
    hover: 0xE5ECEA,
    soft: 0xD5ECE7,
    sel: 0x0B7A6C,
    sel_alpha: 0.10,
    sel_border: 0x0B7A6C,
    accent: 0x0B7A6C,
    on_accent: 0xFFFFFF,
    text: 0x16211F,
    muted: 0x546662,
    faint: 0xA3B1AE,
    red: 0xC62F2F,
};

pub const DARK: Palette = Palette {
    bg: 0x121817,
    chrome: 0x0B100F,
    panel: 0x1A2221,
    header: 0x1A2221,
    header_sel: 0x1B4740,
    grid: 0x263130,
    strong: 0x3A4947,
    hover: 0x293433,
    soft: 0x1B4740,
    sel: 0x2DD4BF,
    sel_alpha: 0.16,
    sel_border: 0x4AD6C3,
    accent: 0x2FB8A5,
    on_accent: 0x04211C,
    text: 0xE8F0EE,
    muted: 0xA6B6B2,
    faint: 0x5E6F6B,
    red: 0xF58080,
};

/// Colours that series, references and branches take in turn, readable on both themes.
pub const REFERENCE_COLORS: [u32; 7] = [0x2F6FDE, 0xC2410C, 0x7C3AED, 0x15803D, 0xBE185D, 0x0E7490, 0x854D0E];
const REFERENCE_DARK: [u32; 7] = [0x7FB0FF, 0xFB9A63, 0xC4A5FD, 0x6FDC95, 0xF78FC0, 0x5CD2EA, 0xE5C45B];

pub fn reference_color(i: usize, dark: bool) -> u32 {
    let list = if dark { &REFERENCE_DARK } else { &REFERENCE_COLORS };
    list[i % list.len()]
}

thread_local! {
    static IS_DARK: Cell<bool> = const { Cell::new(false) };
    /// brushes for dialogs and for edit boxes, made for the current theme
    static BRUSHES: Cell<(isize, isize)> = const { Cell::new((0, 0)) };
}

fn bgr(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        DARK
    } else {
        LIGHT
    }
}

fn now() -> Palette {
    palette(IS_DARK.get())
}

/// Makes `dark` the theme of native windows. `apply` gives it to a window that exists already.
pub fn set(dark: bool) {
    let p = palette(dark);
    IS_DARK.set(dark);
    unsafe {
        let new = (CreateSolidBrush(bgr(p.panel)).0 as isize, CreateSolidBrush(bgr(p.bg)).0 as isize);
        let old = BRUSHES.replace(new);
        for b in [old.0, old.1] {
            if b != 0 {
                let _ = DeleteObject(HBRUSH(b as _));
            }
        }
        prefer_dark_menus(dark);
    }
}

fn windows_build() -> u32 {
    #[repr(C)]
    struct Version {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        text: [u16; 128],
    }
    let mut v = Version { size: std::mem::size_of::<Version>() as u32, major: 0, minor: 0, build: 0, platform: 0, text: [0; 128] };
    unsafe {
        let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else { return 0 };
        let Some(f) = GetProcAddress(ntdll, PCSTR(c"RtlGetVersion".as_ptr() as _)) else { return 0 };
        let f: unsafe extern "system" fn(*mut Version) -> i32 = std::mem::transmute(f);
        f(&mut v);
    }
    v.build
}

/// Pop-up menus follow the theme since Windows 10 1809. The switch has no public name: it is
/// the function Explorer itself uses, so an unknown Windows simply keeps light menus.
unsafe fn prefer_dark_menus(dark: bool) {
    if windows_build() < 17763 {
        return;
    }
    let Ok(ux) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
    let by_number = |n: usize| GetProcAddress(ux, PCSTR(n as *const u8));
    if let Some(f) = by_number(135) {
        // SetPreferredAppMode: 2 forces dark, 3 forces light
        let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
        f(if dark { 2 } else { 3 });
    }
    if let Some(f) = by_number(136) {
        let f: unsafe extern "system" fn() = std::mem::transmute(f);
        f();
    }
}

unsafe fn attribute<T>(hwnd: HWND, what: DWMWINDOWATTRIBUTE, value: T) {
    // older versions of Windows refuse the attributes they do not know
    let _ = DwmSetWindowAttribute(hwnd, what, &value as *const T as _, std::mem::size_of::<T>() as u32);
}

unsafe extern "system" fn child_theme(hwnd: HWND, _: LPARAM) -> BOOL {
    let mut buf = [0u16; 32];
    let n = GetClassNameW(hwnd, &mut buf).max(0) as usize;
    let class = String::from_utf16_lossy(&buf[..n]).to_ascii_lowercase();
    let dark = IS_DARK.get();
    let none = PCWSTR::null();
    let (name, parts) = match class.as_str() {
        "button" | "combobox" | "edit" | "syslistview32" | "scrollbar" if !dark => (none, none),
        // a themed check box always writes its label in black
        "button" if GetWindowLongW(hwnd, GWL_STYLE) & 0xF == BS_AUTOCHECKBOX => (w!(""), w!("")),
        "combobox" => (w!("DarkMode_CFD"), none),
        "button" | "edit" | "syslistview32" | "scrollbar" => (w!("DarkMode_Explorer"), none),
        _ => return BOOL(1),
    };
    let _ = SetWindowTheme(hwnd, name, parts);
    if class == "syslistview32" {
        use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
        let p = now();
        // LVM_SETBKCOLOR, LVM_SETTEXTBKCOLOR, LVM_SETTEXTCOLOR
        for (msg, rgb) in [(0x1001, p.bg), (0x1026, p.bg), (0x1024, p.text)] {
            SendMessageW(hwnd, msg, WPARAM(0), LPARAM(bgr(rgb).0 as isize));
        }
    }
    BOOL(1)
}

/// Gives a window and its controls the current theme: title bar, scroll bars, buttons, lists.
pub fn apply(hwnd: HWND) {
    let p = now();
    unsafe {
        attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, BOOL(IS_DARK.get() as i32));
        attribute(hwnd, DWMWA_CAPTION_COLOR, bgr(p.chrome));
        attribute(hwnd, DWMWA_TEXT_COLOR, bgr(p.text));
        let _ = EnumChildWindows(hwnd, Some(child_theme), LPARAM(0));
    }
}

/// The answer to a colour question of a native control; None for other messages.
pub fn control_color(msg: u32, wp: WPARAM) -> Option<LRESULT> {
    let p = now();
    let (panel, field) = BRUSHES.get();
    let dc = HDC(wp.0 as _);
    let (brush, back) = match msg {
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => (field, p.bg),
        WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => (panel, p.panel),
        _ => return None,
    };
    if brush == 0 {
        return None;
    }
    unsafe {
        SetTextColor(dc, bgr(p.text));
        SetBkColor(dc, bgr(back));
    }
    Some(LRESULT(brush))
}

/// `control_color` and the background, for the window procedure of a dialog.
pub fn dialog_message(hwnd: HWND, msg: u32, wp: WPARAM) -> Option<LRESULT> {
    if msg == WM_ERASEBKGND {
        let panel = BRUSHES.get().0;
        if panel == 0 {
            return None;
        }
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut r);
            FillRect(HDC(wp.0 as _), &r, HBRUSH(panel as _));
        }
        return Some(LRESULT(1));
    }
    control_color(msg, wp)
}

/// Shows grey text in an empty edit box (EM_SETCUEBANNER).
pub fn placeholder(edit: HWND, text: &str) {
    let t = wide(text);
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SendMessageW(edit, 0x1501, WPARAM(1), LPARAM(pcwstr(&t).0 as isize));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(rgb: u32) -> f64 {
        let part = |v: u32| {
            let c = v as f64 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part((rgb >> 16) & 0xFF) + 0.7152 * part((rgb >> 8) & 0xFF) + 0.0722 * part(rgb & 0xFF)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_on_every_surface() {
        for p in [LIGHT, DARK] {
            for surface in [p.bg, p.chrome, p.panel, p.header, p.header_sel, p.hover, p.soft] {
                assert!(contrast(p.text, surface) >= 7.0, "text {:06X} on {surface:06X}", p.text);
                assert!(contrast(p.muted, surface) >= 4.5, "muted {:06X} on {surface:06X}: {}", p.muted, contrast(p.muted, surface));
            }
            for surface in [p.bg, p.chrome, p.panel] {
                assert!(contrast(p.red, surface) >= 4.5, "messages on {surface:06X}");
                assert!(contrast(p.sel_border, surface) >= 4.4, "links on {surface:06X}: {}", contrast(p.sel_border, surface));
            }
            assert!(contrast(p.on_accent, p.accent) >= 4.5);
        }
        for i in 0..REFERENCE_COLORS.len() {
            assert!(contrast(reference_color(i, false), LIGHT.bg) >= 4.5, "reference {i} on white");
            assert!(contrast(reference_color(i, true), DARK.bg) >= 4.5, "reference {i} on dark");
        }
    }
}
