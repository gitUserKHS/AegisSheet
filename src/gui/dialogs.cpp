#include "gui/dialogs.hpp"

#include <commdlg.h>

#include <algorithm>
#include <cstring>
#include <vector>

namespace aegis::gui {

std::wstring utf8_to_wide(std::string_view s) {
    if (s.empty()) return {};
    int len = MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), nullptr, 0);
    if (len <= 0) return {};
    std::wstring w(static_cast<size_t>(len), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), w.data(), len);
    return w;
}

std::string wide_to_utf8(std::wstring_view w) {
    if (w.empty()) return {};
    int len = WideCharToMultiByte(CP_UTF8, 0, w.data(), static_cast<int>(w.size()), nullptr, 0, nullptr, nullptr);
    if (len <= 0) return {};
    std::string out(static_cast<size_t>(len), '\0');
    WideCharToMultiByte(CP_UTF8, 0, w.data(), static_cast<int>(w.size()), out.data(), len, nullptr, nullptr);
    return out;
}

std::optional<std::string> open_file_dialog(
    HWND owner,
    const wchar_t* title,
    const wchar_t* filter) {
    wchar_t file_buf[4096]{};
    OPENFILENAMEW ofn{};
    ofn.lStructSize = sizeof(ofn);
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter;
    ofn.lpstrFile = file_buf;
    ofn.nMaxFile = static_cast<DWORD>(sizeof(file_buf) / sizeof(wchar_t));
    ofn.lpstrTitle = title;
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
    if (!GetOpenFileNameW(&ofn)) return std::nullopt;
    return wide_to_utf8(file_buf);
}

std::optional<std::string> save_file_dialog(
    HWND owner,
    const wchar_t* title,
    const wchar_t* filter,
    const wchar_t* default_ext) {
    wchar_t file_buf[4096]{};
    OPENFILENAMEW ofn{};
    ofn.lStructSize = sizeof(ofn);
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter;
    ofn.lpstrFile = file_buf;
    ofn.nMaxFile = static_cast<DWORD>(sizeof(file_buf) / sizeof(wchar_t));
    ofn.lpstrTitle = title;
    ofn.lpstrDefExt = default_ext;
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
    if (!GetSaveFileNameW(&ofn)) return std::nullopt;
    return wide_to_utf8(file_buf);
}

bool clipboard_set_text(HWND owner, std::string_view utf8) {
    std::wstring w = utf8_to_wide(utf8);
    if (!OpenClipboard(owner)) return false;
    EmptyClipboard();
    size_t bytes = (w.size() + 1) * sizeof(wchar_t);
    HGLOBAL hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if (!hmem) {
        CloseClipboard();
        return false;
    }
    void* ptr = GlobalLock(hmem);
    if (!ptr) {
        GlobalFree(hmem);
        CloseClipboard();
        return false;
    }
    std::memcpy(ptr, w.c_str(), bytes);
    GlobalUnlock(hmem);
    SetClipboardData(CF_UNICODETEXT, hmem);
    CloseClipboard();
    return true;
}

std::optional<std::string> clipboard_get_text(HWND owner) {
    if (!IsClipboardFormatAvailable(CF_UNICODETEXT)) return std::nullopt;
    if (!OpenClipboard(owner)) return std::nullopt;
    HANDLE hdata = GetClipboardData(CF_UNICODETEXT);
    if (!hdata) {
        CloseClipboard();
        return std::nullopt;
    }
    const wchar_t* ptr = static_cast<const wchar_t*>(GlobalLock(hdata));
    std::optional<std::string> res;
    if (ptr) {
        res = wide_to_utf8(ptr);
        GlobalUnlock(hdata);
    }
    CloseClipboard();
    return res;
}

namespace {

HFONT get_ui_font() {
    static HFONT font = CreateFontW(
        -15, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
        DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_SWISS, L"Segoe UI");
    return font;
}

void center_over_owner(HWND dlg, HWND owner, int w, int h) {
    RECT rc{};
    if (owner && GetWindowRect(owner, &rc)) {
        int x = rc.left + ((rc.right - rc.left) - w) / 2;
        int y = rc.top + ((rc.bottom - rc.top) - h) / 2;
        SetWindowPos(dlg, nullptr, x, y, w, h, SWP_NOZORDER);
    } else {
        int sw = GetSystemMetrics(SM_CXSCREEN);
        int sh = GetSystemMetrics(SM_CYSCREEN);
        SetWindowPos(dlg, nullptr, (sw - w) / 2, (sh - h) / 2, w, h, SWP_NOZORDER);
    }
}

struct PromptState {
    bool done = false;
    bool accepted = false;
    HWND edit = nullptr;
    std::string text;
};

LRESULT CALLBACK prompt_wnd_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    auto* st = reinterpret_cast<PromptState*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    switch (msg) {
        case WM_CREATE: {
            auto* cs = reinterpret_cast<CREATESTRUCTW*>(lParam);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(cs->lpCreateParams));
            return 0;
        }
        case WM_COMMAND: {
            int id = LOWORD(wParam);
            if (id == IDOK && st) {
                int len = GetWindowTextLengthW(st->edit);
                std::wstring w(static_cast<size_t>(len + 1), L'\0');
                GetWindowTextW(st->edit, w.data(), len + 1);
                w.resize(static_cast<size_t>(len));
                st->text = wide_to_utf8(w);
                st->accepted = true;
                st->done = true;
                return 0;
            }
            if (id == IDCANCEL && st) {
                st->accepted = false;
                st->done = true;
                return 0;
            }
            break;
        }
        case WM_CLOSE:
            if (st) {
                st->accepted = false;
                st->done = true;
            }
            return 0;
    }
    return DefWindowProcW(hwnd, msg, wParam, lParam);
}

struct ColDlgState {
    bool done = false;
    bool accepted = false;
    bool orig_encrypted = false;
    HWND edit_name = nullptr;
    HWND combo_type = nullptr;
    HWND combo_unit = nullptr;
    HWND chk_enc = nullptr;
    HWND edit_key = nullptr;
    HWND edit_pass = nullptr;
    ColumnDialogResult result{};
};

void sync_enc_controls(ColDlgState* st) {
    BOOL enc = (SendMessageW(st->chk_enc, BM_GETCHECK, 0, 0) == BST_CHECKED) ? TRUE : FALSE;
    EnableWindow(st->edit_key, enc);
    EnableWindow(st->edit_pass, enc && !st->orig_encrypted);
}

LRESULT CALLBACK col_dlg_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    auto* st = reinterpret_cast<ColDlgState*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    switch (msg) {
        case WM_CREATE: {
            auto* cs = reinterpret_cast<CREATESTRUCTW*>(lParam);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(cs->lpCreateParams));
            return 0;
        }
        case WM_COMMAND: {
            int id = LOWORD(wParam);
            if (id == 2004 && st) {
                sync_enc_controls(st);
                return 0;
            }
            if (id == IDOK && st) {
                auto read_win_str = [](HWND h) -> std::string {
                    int len = GetWindowTextLengthW(h);
                    std::wstring w(static_cast<size_t>(len + 1), L'\0');
                    GetWindowTextW(h, w.data(), len + 1);
                    w.resize(static_cast<size_t>(len));
                    return wide_to_utf8(w);
                };

                std::string cname = read_win_str(st->edit_name);
                if (trim_sv(cname).empty()) {
                    MessageBoxW(hwnd, L"Column name cannot be empty.", L"Column Settings", MB_ICONWARNING);
                    return 0;
                }

                int tidx = static_cast<int>(SendMessageW(st->combo_type, CB_GETCURSEL, 0, 0));
                static constexpr StrongType kTypes[] = {
                    StrongType::Any, StrongType::Int64, StrongType::Double,
                    StrongType::Decimal128, StrongType::String, StrongType::IsoDate, StrongType::Bool
                };
                StrongType chosen_type = (tidx >= 0 && tidx < 7) ? kTypes[tidx] : StrongType::Any;

                std::string unit_str = read_win_str(st->combo_unit);
                if (unit_str == "(none)") unit_str.clear();
                Unit parsed_unit{};
                if (!trim_sv(unit_str).empty()) {
                    auto u = Unit::parse(unit_str);
                    if (!u) {
                        MessageBoxW(hwnd,
                            L"Unsupported unit syntax. Examples: kg, g, m, km, s, min, h, m/s, KRW, USD, EUR, KRW/kg, %",
                            L"Invalid Unit", MB_ICONWARNING);
                        return 0;
                    }
                    parsed_unit = *u;
                }

                bool want_enc = (SendMessageW(st->chk_enc, BM_GETCHECK, 0, 0) == BST_CHECKED);
                std::string kid = std::string(trim_sv(read_win_str(st->edit_key)));
                std::string pass = read_win_str(st->edit_pass);

                if (want_enc && kid.empty()) kid = "col-key";
                if (want_enc && !st->orig_encrypted && pass.empty()) {
                    MessageBoxW(hwnd, L"Enter a passphrase to encrypt this column with AES-256-GCM.",
                                L"Passphrase Required", MB_ICONWARNING);
                    return 0;
                }

                st->result.accepted = true;
                st->result.schema.name = cname;
                st->result.schema.type = chosen_type;
                st->result.schema.unit = parsed_unit;
                st->result.schema.encrypted = want_enc;
                st->result.schema.key_id = want_enc ? kid : "";
                st->result.encryption_changed = (want_enc != st->orig_encrypted);
                st->result.passphrase = std::move(pass);
                st->accepted = true;
                st->done = true;
                return 0;
            }
            if (id == IDCANCEL && st) {
                st->accepted = false;
                st->done = true;
                return 0;
            }
            break;
        }
        case WM_CLOSE:
            if (st) {
                st->accepted = false;
                st->done = true;
            }
            return 0;
    }
    return DefWindowProcW(hwnd, msg, wParam, lParam);
}

void run_modal_loop(HWND dlg, HWND owner, bool& done_flag) {
    if (owner) EnableWindow(owner, FALSE);
    ShowWindow(dlg, SW_SHOW);
    UpdateWindow(dlg);

    MSG msg{};
    while (!done_flag && GetMessageW(&msg, nullptr, 0, 0) > 0) {
        if (!IsDialogMessageW(dlg, &msg)) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if (owner) {
        EnableWindow(owner, TRUE);
        SetForegroundWindow(owner);
        SetFocus(owner);
    }
    DestroyWindow(dlg);
}

} // namespace

std::optional<std::string> prompt_text_dialog(
    HWND owner,
    const std::wstring& title,
    const std::wstring& label,
    const std::string& initial,
    bool password_mode) {
    static bool registered = false;
    HINSTANCE hinst = GetModuleHandleW(nullptr);
    if (!registered) {
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = prompt_wnd_proc;
        wc.hInstance = hinst;
        wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_WINDOW + 1);
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
        wc.lpszClassName = L"AegisPromptModalClass";
        RegisterClassExW(&wc);
        registered = true;
    }

    PromptState st;
    HWND dlg = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        L"AegisPromptModalClass",
        title.c_str(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        0, 0, 420, 155,
        owner, nullptr, hinst, &st);
    if (!dlg) return std::nullopt;

    HFONT font = get_ui_font();
    HWND lbl = CreateWindowExW(0, L"STATIC", label.c_str(), WS_CHILD | WS_VISIBLE,
                               16, 14, 376, 20, dlg, nullptr, hinst, nullptr);
    DWORD edit_style = WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL;
    if (password_mode) edit_style |= ES_PASSWORD;
    st.edit = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", utf8_to_wide(initial).c_str(),
                              edit_style, 16, 40, 376, 26, dlg, nullptr, hinst, nullptr);
    HWND ok_btn = CreateWindowExW(0, L"BUTTON", L"OK", WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON,
                                  216, 82, 84, 28, dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDOK)), hinst, nullptr);
    HWND cancel_btn = CreateWindowExW(0, L"BUTTON", L"Cancel", WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                                      308, 82, 84, 28, dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDCANCEL)), hinst, nullptr);

    SendMessageW(lbl, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    SendMessageW(st.edit, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    SendMessageW(ok_btn, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    SendMessageW(cancel_btn, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);

    center_over_owner(dlg, owner, 420, 160);
    SetFocus(st.edit);
    SendMessageW(st.edit, EM_SETSEL, 0, -1);

    run_modal_loop(dlg, owner, st.done);
    if (!st.accepted) return std::nullopt;
    return st.text;
}

ColumnDialogResult column_schema_dialog(
    HWND owner,
    const ColumnSchema& current,
    bool is_new_column) {
    static bool registered = false;
    HINSTANCE hinst = GetModuleHandleW(nullptr);
    if (!registered) {
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = col_dlg_proc;
        wc.hInstance = hinst;
        wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_WINDOW + 1);
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
        wc.lpszClassName = L"AegisColSchemaModalClass";
        RegisterClassExW(&wc);
        registered = true;
    }

    ColDlgState st;
    st.orig_encrypted = current.encrypted;
    st.result.schema = current;

    HWND dlg = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        L"AegisColSchemaModalClass",
        is_new_column ? L"Add Typed Column" : L"Column Schema & Security",
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        0, 0, 440, 310,
        owner, nullptr, hinst, &st);
    if (!dlg) return {};

    HFONT font = get_ui_font();
    auto mk_lbl = [&](const wchar_t* text, int y) {
        HWND h = CreateWindowExW(0, L"STATIC", text, WS_CHILD | WS_VISIBLE, 16, y + 4, 120, 20, dlg, nullptr, hinst, nullptr);
        SendMessageW(h, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    };

    mk_lbl(L"Column Name:", 18);
    st.edit_name = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", utf8_to_wide(current.name).c_str(),
                                   WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                   140, 18, 270, 24, dlg, nullptr, hinst, nullptr);

    mk_lbl(L"Strong Type:", 54);
    st.combo_type = CreateWindowExW(0, L"COMBOBOX", L"",
                                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST | WS_VSCROLL,
                                    140, 54, 270, 200, dlg, nullptr, hinst, nullptr);
    const wchar_t* kTypeNames[] = {L"Any", L"Int64", L"Double", L"Decimal128", L"String", L"ISO-Date", L"Bool"};
    for (const wchar_t* tn : kTypeNames) SendMessageW(st.combo_type, CB_ADDSTRING, 0, reinterpret_cast<LPARAM>(tn));
    SendMessageW(st.combo_type, CB_SETCURSEL, static_cast<WPARAM>(current.type), 0);

    mk_lbl(L"Unit:", 90);
    st.combo_unit = CreateWindowExW(0, L"COMBOBOX", L"",
                                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWN | WS_VSCROLL,
                                    140, 90, 270, 220, dlg, nullptr, hinst, nullptr);
    const wchar_t* kUnits[] = {
        L"(none)", L"kg", L"g", L"m", L"km", L"cm", L"s", L"ms", L"min", L"h",
        L"m/s", L"N", L"KRW", L"USD", L"EUR", L"JPY", L"KRW/kg", L"USD/h", L"%"
    };
    for (const wchar_t* un : kUnits) SendMessageW(st.combo_unit, CB_ADDSTRING, 0, reinterpret_cast<LPARAM>(un));
    std::string cur_u = current.unit.to_string();
    SetWindowTextW(st.combo_unit, utf8_to_wide(cur_u.empty() ? "(none)" : cur_u).c_str());

    st.chk_enc = CreateWindowExW(0, L"BUTTON", L"Encrypt Column with AES-256-GCM",
                                 WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                                 16, 130, 394, 24, dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(2004)), hinst, nullptr);
    SendMessageW(st.chk_enc, BM_SETCHECK, current.encrypted ? BST_CHECKED : BST_UNCHECKED, 0);

    mk_lbl(L"Key ID:", 164);
    st.edit_key = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT",
                                  utf8_to_wide(current.key_id.empty() ? "hr-key" : current.key_id).c_str(),
                                  WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                  140, 164, 270, 24, dlg, nullptr, hinst, nullptr);

    mk_lbl(L"Passphrase:", 200);
    st.edit_pass = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"",
                                   WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL | ES_PASSWORD,
                                   140, 200, 270, 24, dlg, nullptr, hinst, nullptr);

    HWND ok_btn = CreateWindowExW(0, L"BUTTON", L"Apply", WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON,
                                  234, 244, 84, 28, dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDOK)), hinst, nullptr);
    HWND cancel_btn = CreateWindowExW(0, L"BUTTON", L"Cancel", WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                                      326, 244, 84, 28, dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDCANCEL)), hinst, nullptr);

    for (HWND h : {st.edit_name, st.combo_type, st.combo_unit, st.chk_enc, st.edit_key, st.edit_pass, ok_btn, cancel_btn}) {
        SendMessageW(h, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    }
    sync_enc_controls(&st);

    center_over_owner(dlg, owner, 440, 320);
    SetFocus(st.edit_name);
    SendMessageW(st.edit_name, EM_SETSEL, 0, -1);

    run_modal_loop(dlg, owner, st.done);
    if (!st.accepted) return {};
    return st.result;
}

int confirm_yes_no_cancel(
    HWND owner,
    const std::wstring& title,
    const std::wstring& message) {
    return MessageBoxW(owner, message.c_str(), title.c_str(), MB_YESNOCANCEL | MB_ICONQUESTION);
}

} // namespace aegis::gui
