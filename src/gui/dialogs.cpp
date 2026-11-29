#include "gui/dialogs.hpp"

#include "core/schema_contract.hpp"

#include <commdlg.h>
#include <commctrl.h>

#include <algorithm>
#include <cstring>
#include <cwctype>
#include <set>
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
    bool ok = SetClipboardData(CF_UNICODETEXT, hmem) != nullptr;
    if (!ok) GlobalFree(hmem);
    CloseClipboard();
    return ok;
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

int g_dlg_dpi = 96;

int S(int v) { return MulDiv(v, g_dlg_dpi, 96); }

void set_dialog_dpi(HWND owner) {
    UINT d = owner ? GetDpiForWindow(owner) : GetDpiForSystem();
    g_dlg_dpi = d ? static_cast<int>(d) : 96;
}

HFONT get_ui_font() {
    static HFONT font = nullptr;
    static int font_dpi = 0;
    if (!font || font_dpi != g_dlg_dpi) {
        if (font) DeleteObject(font);
        font = CreateFontW(
            -S(15), 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
            DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_SWISS, L"Malgun Gothic");
        font_dpi = g_dlg_dpi;
    }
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
    HWND edit_pass2 = nullptr;
    HWND chk_not_null = nullptr;
    HWND chk_unique = nullptr;
    HWND edit_regex = nullptr;
    HWND edit_min = nullptr;
    HWND edit_max = nullptr;
    ColumnDialogResult result{};
};

void sync_enc_controls(ColDlgState* st) {
    BOOL enc = (SendMessageW(st->chk_enc, BM_GETCHECK, 0, 0) == BST_CHECKED) ? TRUE : FALSE;
    EnableWindow(st->edit_key, enc);
    EnableWindow(st->edit_pass, enc && !st->orig_encrypted);
    EnableWindow(st->edit_pass2, enc && !st->orig_encrypted);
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
                    MessageBoxW(hwnd, L"열 이름을 입력하세요.", L"열 설정", MB_ICONWARNING);
                    return 0;
                }

                int tidx = static_cast<int>(SendMessageW(st->combo_type, CB_GETCURSEL, 0, 0));
                static constexpr StrongType kTypes[] = {
                    StrongType::Any, StrongType::Int64, StrongType::Double,
                    StrongType::Decimal128, StrongType::String, StrongType::IsoDate, StrongType::Bool
                };
                StrongType chosen_type = (tidx >= 0 && tidx < 7) ? kTypes[tidx] : StrongType::Any;

                std::string unit_str = read_win_str(st->combo_unit);
                if (unit_str == "(none)" || unit_str == "(없음)") unit_str.clear();
                Unit parsed_unit{};
                if (!trim_sv(unit_str).empty()) {
                    auto u = Unit::parse(unit_str);
                    if (!u) {
                        MessageBoxW(hwnd,
                            L"지원하지 않는 단위입니다. 예: kg, g, m, km, s, min, h, m/s, KRW, USD, EUR, KRW/kg, %",
                            L"단위 오류", MB_ICONWARNING);
                        return 0;
                    }
                    parsed_unit = *u;
                }

                bool want_enc = (SendMessageW(st->chk_enc, BM_GETCHECK, 0, 0) == BST_CHECKED);
                std::string kid = std::string(trim_sv(read_win_str(st->edit_key)));
                std::string pass = read_win_str(st->edit_pass);
                std::string pass2 = read_win_str(st->edit_pass2);

                if (want_enc && kid.empty()) kid = "col-key";
                if (want_enc && !st->orig_encrypted) {
                    if (pass.empty()) {
                        MessageBoxW(hwnd, L"AES-256-GCM 암호화에 사용할 암호를 입력하세요.",
                                    L"암호 필요", MB_ICONWARNING);
                        return 0;
                    }
                    if (pass != pass2) {
                        MessageBoxW(hwnd, L"암호와 암호 확인이 일치하지 않습니다.",
                                    L"암호 확인", MB_ICONWARNING);
                        return 0;
                    }
                    if (pass.size() < 8 &&
                        MessageBoxW(hwnd, L"암호가 8자보다 짧습니다. 그래도 사용할까요?",
                                    L"약한 암호", MB_YESNO | MB_ICONWARNING) != IDYES) {
                        return 0;
                    }
                }

                ColumnSchema contract_probe = st->result.schema;
                contract_probe.type = chosen_type;
                contract_probe.unit = parsed_unit;
                contract_probe.not_null = SendMessageW(st->chk_not_null, BM_GETCHECK, 0, 0) == BST_CHECKED;
                contract_probe.unique = SendMessageW(st->chk_unique, BM_GETCHECK, 0, 0) == BST_CHECKED;
                contract_probe.regex_pattern = std::string(trim_sv(read_win_str(st->edit_regex)));
                contract_probe.min_val = std::string(trim_sv(read_win_str(st->edit_min)));
                contract_probe.max_val = std::string(trim_sv(read_win_str(st->edit_max)));
                if (auto why = validate_contract_definition(contract_probe)) {
                    MessageBoxW(hwnd, utf8_to_wide(*why).c_str(), L"데이터 계약 오류", MB_ICONWARNING);
                    return 0;
                }

                st->result.accepted = true;
                st->result.schema.name = cname;
                st->result.schema.type = chosen_type;
                st->result.schema.unit = parsed_unit;
                st->result.schema.not_null = contract_probe.not_null;
                st->result.schema.unique = contract_probe.unique;
                st->result.schema.regex_pattern = contract_probe.regex_pattern;
                st->result.schema.min_val = contract_probe.min_val;
                st->result.schema.max_val = contract_probe.max_val;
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
        wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_BTNFACE + 1);
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
        wc.lpszClassName = L"AegisPromptModalClass";
        RegisterClassExW(&wc);
        registered = true;
    }

    set_dialog_dpi(owner);
    PromptState st;
    HFONT font = get_ui_font();
    // The label may span several lines (branch lists, WASM export names): measure it instead of
    // clipping everything after the first line
    int label_h = 20;
    if (HDC dc = GetDC(nullptr)) {
        HGDIOBJ old = SelectObject(dc, font);
        RECT rc{0, 0, S(416), 0};
        DrawTextW(dc, label.c_str(), static_cast<int>(label.size()), &rc, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        SelectObject(dc, old);
        ReleaseDC(nullptr, dc);
        label_h = std::clamp(MulDiv(rc.bottom, 96, g_dlg_dpi) + 4, 20, 240); // back to 96-DPI units
    }
    const int extra = label_h - 20;
    const int dlg_h = 165 + extra;
    HWND dlg = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        L"AegisPromptModalClass",
        title.c_str(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        0, 0, S(460), S(dlg_h),
        owner, nullptr, hinst, &st);
    if (!dlg) return std::nullopt;

    HWND lbl = CreateWindowExW(0, L"STATIC", label.c_str(), WS_CHILD | WS_VISIBLE | SS_NOPREFIX,
                               S(16), S(14), S(416), S(label_h), dlg, nullptr, hinst, nullptr);
    DWORD edit_style = WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL;
    if (password_mode) edit_style |= ES_PASSWORD;
    st.edit = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", utf8_to_wide(initial).c_str(),
                              edit_style, S(16), S(40 + extra), S(416), S(26), dlg, nullptr, hinst, nullptr);
    HWND ok_btn = CreateWindowExW(0, L"BUTTON", L"확인", WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON,
                                  S(256), S(82 + extra), S(84), S(28), dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDOK)), hinst, nullptr);
    HWND cancel_btn = CreateWindowExW(0, L"BUTTON", L"취소", WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                                      S(348), S(82 + extra), S(84), S(28), dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDCANCEL)), hinst, nullptr);

    SendMessageW(lbl, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    SendMessageW(st.edit, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    SendMessageW(ok_btn, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    SendMessageW(cancel_btn, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);

    center_over_owner(dlg, owner, S(460), S(dlg_h));
    SetFocus(st.edit);
    SendMessageW(st.edit, EM_SETSEL, 0, -1);

    run_modal_loop(dlg, owner, st.done);
    if (!st.accepted) return std::nullopt;
    return st.text;
}

std::optional<std::string> prompt_multiline_dialog(
    HWND owner,
    const std::wstring& title,
    const std::wstring& label,
    const std::string& initial) {
    static bool registered = false;
    HINSTANCE hinst = GetModuleHandleW(nullptr);
    if (!registered) {
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = prompt_wnd_proc;
        wc.hInstance = hinst;
        wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_BTNFACE + 1);
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
        wc.lpszClassName = L"AegisMultiPromptModalClass";
        RegisterClassExW(&wc);
        registered = true;
    }

    set_dialog_dpi(owner);
    PromptState st;
    const int DW = 740, DH = 470;
    HWND dlg = CreateWindowExW(WS_EX_DLGMODALFRAME, L"AegisMultiPromptModalClass", title.c_str(),
                               WS_POPUP | WS_CAPTION | WS_SYSMENU, 0, 0, S(DW), S(DH), owner, nullptr, hinst, &st);
    if (!dlg) return std::nullopt;

    // Edit controls want CRLF line breaks
    std::string crlf;
    for (char c : initial) {
        if (c == '\n') crlf += "\r\n";
        else if (c != '\r') crlf.push_back(c);
    }
    HFONT font = get_ui_font();
    HWND lbl = CreateWindowExW(0, L"STATIC", label.c_str(), WS_CHILD | WS_VISIBLE, S(16), S(12), S(692), S(84), dlg,
                               nullptr, hinst, nullptr);
    st.edit = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", utf8_to_wide(crlf).c_str(),
                              WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WS_VSCROLL | ES_MULTILINE |
                                  ES_AUTOVSCROLL | ES_WANTRETURN,
                              S(16), S(102), S(692), S(270), dlg, nullptr, hinst, nullptr);
    HWND ok_btn = CreateWindowExW(0, L"BUTTON", L"확인", WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                                  S(532), S(384), S(84), S(28), dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDOK)), hinst, nullptr);
    HWND cancel_btn = CreateWindowExW(0, L"BUTTON", L"취소", WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                                      S(624), S(384), S(84), S(28), dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDCANCEL)), hinst, nullptr);
    for (HWND h : {lbl, st.edit, ok_btn, cancel_btn}) SendMessageW(h, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);

    center_over_owner(dlg, owner, S(DW), S(DH));
    SetFocus(st.edit);
    run_modal_loop(dlg, owner, st.done);
    if (!st.accepted) return std::nullopt;
    std::string out;
    for (char c : st.text)
        if (c != '\r') out.push_back(c);
    return out;
}

FilterChoice filter_checklist(HWND owner, const std::wstring& title, std::map<std::string, bool>& values) {
    struct State {
        bool done = false;
        FilterChoice result = FilterChoice::Cancel;
        HWND list{}, search{};
        std::map<std::string, bool>* values;
        std::vector<std::pair<const std::string, bool>*> shown; // rows currently in the list view
        std::wstring query;

        void sync() { // list view check boxes -> values
            for (size_t i = 0; i < shown.size(); ++i) shown[i]->second = ListView_GetCheckState(list, static_cast<int>(i)) != 0;
        }
        static std::wstring fold(std::wstring s) {
            for (auto& c : s) c = static_cast<wchar_t>(towlower(c));
            return s;
        }
        void rebuild() {
            SendMessageW(list, WM_SETREDRAW, FALSE, 0);
            ListView_DeleteAllItems(list);
            shown.clear();
            const std::wstring needle = fold(query);
            int i = 0;
            for (auto& entry : *values) {
                auto text = entry.first.empty() ? std::wstring(L"(빈 셀)") : utf8_to_wide(entry.first);
                if (!needle.empty() && fold(text).find(needle) == std::wstring::npos) continue;
                LVITEMW item{};
                item.mask = LVIF_TEXT;
                item.iItem = i;
                item.pszText = text.data();
                ListView_InsertItem(list, &item);
                ListView_SetCheckState(list, i, entry.second);
                shown.push_back(&entry);
                ++i;
            }
            SendMessageW(list, WM_SETREDRAW, TRUE, 0);
            InvalidateRect(list, nullptr, TRUE);
        }
    };
    auto proc = +[](HWND w, UINT m, WPARAM wp, LPARAM lp) -> LRESULT {
        if (m == WM_CREATE) SetWindowLongPtrW(w, GWLP_USERDATA, (LONG_PTR)((CREATESTRUCTW*)lp)->lpCreateParams);
        auto* st = (State*)GetWindowLongPtrW(w, GWLP_USERDATA);
        if (st && m == WM_CLOSE) {
            st->done = true;
            return 0;
        }
        if (st && m == WM_COMMAND) {
            switch (LOWORD(wp)) {
            case 10:
            case 11: // applies to the rows the search currently shows, like Excel
                for (int i = 0; i < ListView_GetItemCount(st->list); ++i)
                    ListView_SetCheckState(st->list, i, LOWORD(wp) == 10);
                return 0;
            case 13:
                if (HIWORD(wp) == EN_CHANGE) {
                    st->sync();
                    int n = GetWindowTextLengthW(st->search);
                    std::wstring q(static_cast<size_t>(n) + 1, L'\0');
                    GetWindowTextW(st->search, q.data(), n + 1);
                    q.resize(static_cast<size_t>(n));
                    st->query = std::move(q);
                    st->rebuild();
                }
                return 0;
            case IDOK: {
                st->sync();
                if (!st->query.empty()) { // searching then applying keeps only the matching checked values
                    std::set<const std::string*> visible;
                    for (auto* p : st->shown) visible.insert(&p->first);
                    for (auto& item : *st->values)
                        if (!visible.contains(&item.first)) item.second = false;
                }
                st->result = FilterChoice::Apply;
                st->done = true;
                return 0;
            }
            case 12:
                st->result = FilterChoice::Custom;
                st->done = true;
                return 0;
            case IDCANCEL:
                st->done = true;
                return 0;
            }
        }
        return DefWindowProcW(w, m, wp, lp);
    };
    auto instance = GetModuleHandleW(nullptr);
    INITCOMMONCONTROLSEX init{sizeof(init), ICC_LISTVIEW_CLASSES};
    InitCommonControlsEx(&init);
    WNDCLASSW wc{};
    wc.lpfnWndProc = proc;
    wc.hInstance = instance;
    wc.lpszClassName = L"AegisFilterChecklist";
    wc.hbrBackground = (HBRUSH)(COLOR_BTNFACE + 1);
    wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    RegisterClassW(&wc);
    State state{};
    state.values = &values;
    set_dialog_dpi(owner);
    HWND dlg = CreateWindowExW(WS_EX_DLGMODALFRAME, wc.lpszClassName, title.c_str(), WS_POPUP | WS_CAPTION | WS_SYSMENU,
                               0, 0, S(400), S(450), owner, nullptr, instance, &state);
    if (!dlg) return FilterChoice::Cancel;
    auto button = [&](int id, const wchar_t* label, int x, int y, int width) {
        auto w = CreateWindowW(L"BUTTON", label, WS_VISIBLE | WS_CHILD | WS_TABSTOP, S(x), S(y), S(width), S(27), dlg,
                               (HMENU)(INT_PTR)id, instance, nullptr);
        SendMessageW(w, WM_SETFONT, (WPARAM)get_ui_font(), TRUE);
    };
    button(10, L"모두 선택", 10, 8, 85);
    button(11, L"모두 해제", 100, 8, 85);
    button(12, L"조건 입력…", 255, 8, 110);
    auto label = CreateWindowW(L"STATIC", L"검색:", WS_VISIBLE | WS_CHILD, S(10), S(46), S(40), S(20), dlg, nullptr, instance, nullptr);
    SendMessageW(label, WM_SETFONT, (WPARAM)get_ui_font(), TRUE);
    state.search = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"", WS_VISIBLE | WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL, S(52),
                                   S(42), S(322), S(25), dlg, (HMENU)(INT_PTR)13, instance, nullptr);
    SendMessageW(state.search, WM_SETFONT, (WPARAM)get_ui_font(), TRUE);
    state.list = CreateWindowExW(WS_EX_CLIENTEDGE, WC_LISTVIEWW, L"",
                                 WS_CHILD | WS_VISIBLE | WS_TABSTOP | LVS_REPORT | LVS_NOCOLUMNHEADER, S(10), S(74),
                                 S(364), S(280), dlg, nullptr, instance, nullptr);
    ListView_SetExtendedListViewStyle(state.list, LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT);
    LVCOLUMNW col{};
    col.mask = LVCF_WIDTH;
    col.cx = S(331);
    ListView_InsertColumn(state.list, 0, &col);
    state.rebuild();
    button(IDOK, L"적용", 195, 367, 85);
    button(IDCANCEL, L"취소", 285, 367, 85);
    center_over_owner(dlg, owner, S(400), S(450));
    SetFocus(state.search);
    run_modal_loop(dlg, owner, state.done);
    return state.result;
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
        wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_BTNFACE + 1);
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
        wc.lpszClassName = L"AegisColSchemaModalClass";
        RegisterClassExW(&wc);
        registered = true;
    }

    set_dialog_dpi(owner);
    ColDlgState st;
    st.orig_encrypted = current.encrypted;
    st.result.schema = current;

    const int DW = 470, DH = 590;
    HWND dlg = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        L"AegisColSchemaModalClass",
        is_new_column ? L"열 추가" : L"열 설정 (이름·형식·단위·보안)",
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        0, 0, S(DW), S(DH),
        owner, nullptr, hinst, &st);
    if (!dlg) return {};

    HFONT font = get_ui_font();
    auto mk_lbl = [&](const wchar_t* text, int y, int w = 120) {
        HWND h = CreateWindowExW(0, L"STATIC", text, WS_CHILD | WS_VISIBLE, S(16), S(y + 4), S(w), S(20), dlg, nullptr, hinst, nullptr);
        SendMessageW(h, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
        return h;
    };

    mk_lbl(L"열 이름:", 18);
    st.edit_name = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", utf8_to_wide(current.name).c_str(),
                                   WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                   S(150), S(18), S(290), S(24), dlg, nullptr, hinst, nullptr);

    mk_lbl(L"데이터 형식:", 54);
    st.combo_type = CreateWindowExW(0, L"COMBOBOX", L"",
                                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST | WS_VSCROLL,
                                    S(150), S(54), S(290), S(200), dlg, nullptr, hinst, nullptr);
    const wchar_t* kTypeNames[] = {L"자동 (Any)", L"정수 (Int64)", L"실수 (Double)", L"정확한 소수 (Decimal128)",
                                   L"텍스트 (String)", L"날짜 (YYYY-MM-DD)", L"논리 (TRUE/FALSE)"};
    for (const wchar_t* tn : kTypeNames) SendMessageW(st.combo_type, CB_ADDSTRING, 0, reinterpret_cast<LPARAM>(tn));
    SendMessageW(st.combo_type, CB_SETCURSEL, static_cast<WPARAM>(current.type), 0);

    mk_lbl(L"단위:", 90);
    st.combo_unit = CreateWindowExW(0, L"COMBOBOX", L"",
                                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWN | WS_VSCROLL,
                                    S(150), S(90), S(290), S(220), dlg, nullptr, hinst, nullptr);
    const wchar_t* kUnits[] = {
        L"(없음)", L"kg", L"g", L"m", L"km", L"cm", L"s", L"ms", L"min", L"h",
        L"m/s", L"N", L"KRW", L"USD", L"EUR", L"JPY", L"KRW/kg", L"USD/h", L"%"
    };
    for (const wchar_t* un : kUnits) SendMessageW(st.combo_unit, CB_ADDSTRING, 0, reinterpret_cast<LPARAM>(un));
    std::string cur_u = current.unit.to_string();
    SetWindowTextW(st.combo_unit, cur_u.empty() ? L"(없음)" : utf8_to_wide(cur_u).c_str());

    st.chk_enc = CreateWindowExW(0, L"BUTTON", L"이 열을 AES-256-GCM으로 암호화",
                                 WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                                 S(16), S(130), S(424), S(24), dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(2004)), hinst, nullptr);
    SendMessageW(st.chk_enc, BM_SETCHECK, current.encrypted ? BST_CHECKED : BST_UNCHECKED, 0);

    mk_lbl(L"키 ID:", 164);
    st.edit_key = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT",
                                  utf8_to_wide(current.key_id.empty() ? "hr-key" : current.key_id).c_str(),
                                  WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                  S(150), S(164), S(290), S(24), dlg, nullptr, hinst, nullptr);

    mk_lbl(L"암호:", 200);
    st.edit_pass = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"",
                                   WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL | ES_PASSWORD,
                                   S(150), S(200), S(290), S(24), dlg, nullptr, hinst, nullptr);
    mk_lbl(L"암호 확인:", 236);
    st.edit_pass2 = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"",
                                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL | ES_PASSWORD,
                                    S(150), S(236), S(290), S(24), dlg, nullptr, hinst, nullptr);
    HWND warn = CreateWindowExW(0, L"STATIC",
                                L"⚠ 암호를 잊으면 암호화된 데이터는 누구도 복구할 수 없습니다.\n   이미 있는 키 ID를 입력하면 그 키의 암호로 확인합니다.",
                                WS_CHILD | WS_VISIBLE, S(16), S(270), S(430), S(40), dlg, nullptr, hinst, nullptr);

    // ---- Data contract (rows that break it are rejected on edit and quarantined on import/paste) ----
    HWND contract_hdr = CreateWindowExW(0, L"STATIC",
                                        L"데이터 계약 (위반 행은 _Quarantine_ 시트로 격리)",
                                        WS_CHILD | WS_VISIBLE, S(16), S(318), S(430), S(40), dlg, nullptr, hinst, nullptr);
    st.chk_not_null = CreateWindowExW(0, L"BUTTON", L"빈 값 금지 (not null)", WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                                      S(16), S(364), S(200), S(24), dlg, nullptr, hinst, nullptr);
    SendMessageW(st.chk_not_null, BM_SETCHECK, current.not_null ? BST_CHECKED : BST_UNCHECKED, 0);
    st.chk_unique = CreateWindowExW(0, L"BUTTON", L"중복 금지 (unique)", WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                                    S(230), S(364), S(210), S(24), dlg, nullptr, hinst, nullptr);
    SendMessageW(st.chk_unique, BM_SETCHECK, current.unique ? BST_CHECKED : BST_UNCHECKED, 0);
    mk_lbl(L"정규식:", 396);
    st.edit_regex = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", utf8_to_wide(current.regex_pattern).c_str(),
                                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                    S(150), S(396), S(290), S(24), dlg, nullptr, hinst, nullptr);
    mk_lbl(L"최소 / 최대:", 432);
    st.edit_min = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", utf8_to_wide(current.min_val).c_str(),
                                  WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                  S(150), S(432), S(140), S(24), dlg, nullptr, hinst, nullptr);
    st.edit_max = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", utf8_to_wide(current.max_val).c_str(),
                                  WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                  S(300), S(432), S(140), S(24), dlg, nullptr, hinst, nullptr);
    HWND contract_hint = CreateWindowExW(0, L"STATIC",
                                         L"예) 정규식 ORD-\\d{6}  ·  숫자 0 ~ 1000000\n     날짜 2020-01-01 ~ 2030-12-31  ·  비우면 제한 없음",
                                         WS_CHILD | WS_VISIBLE, S(16), S(464), S(430), S(40), dlg, nullptr, hinst, nullptr);

    HWND ok_btn = CreateWindowExW(0, L"BUTTON", L"적용", WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON,
                                  S(264), S(510), S(84), S(28), dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDOK)), hinst, nullptr);
    HWND cancel_btn = CreateWindowExW(0, L"BUTTON", L"취소", WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                                      S(356), S(510), S(84), S(28), dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(IDCANCEL)), hinst, nullptr);

    for (HWND h : {st.edit_name, st.combo_type, st.combo_unit, st.chk_enc, st.edit_key, st.edit_pass, st.edit_pass2, warn,
                   contract_hdr, st.chk_not_null, st.chk_unique, st.edit_regex, st.edit_min, st.edit_max, contract_hint,
                   ok_btn, cancel_btn}) {
        SendMessageW(h, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    }
    sync_enc_controls(&st);

    center_over_owner(dlg, owner, S(DW), S(DH));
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

ProposalReviewResult proposal_review_dialog(
    HWND owner,
    const Workbook& wb,
    const StagingBranch& branch) {
    struct ReviewState {
        bool done = false;
        bool updating = false;
        ProposalReviewResult result{};
        const Workbook* wb = nullptr;
        const StagingBranch* branch = nullptr;
        std::vector<FullCellKey> row_keys;
        HWND direct_list = nullptr;
        HWND cascade_list = nullptr;
        HWND cascade_lbl = nullptr;
        HWND range_edit = nullptr;

        void refresh_cascade_preview() {
            if (!wb || !branch || !direct_list || !cascade_list) return;
            std::map<FullCellKey, RawCellState> sub_overlay;
            for (size_t i = 0; i < row_keys.size(); ++i) {
                if (ListView_GetCheckState(direct_list, static_cast<int>(i)) != 0) {
                    if (auto it = branch->overlay.find(row_keys[i]); it != branch->overlay.end()) {
                        sub_overlay.emplace(it->first, it->second);
                    }
                }
            }
            DiffReport sim = wb->versioning().simulate_proposal(*wb, sub_overlay, branch->name + "#preview");

            std::string hdr = "연쇄 재계산 영향 미리보기 (선택된 " + std::to_string(sub_overlay.size()) +
                              "셀 기준 -> 후행 수식 " + std::to_string(sim.cascaded_changes.size()) + "셀 변경" +
                              (sim.has_cycle ? " · ⚠ 순환 참조 감지!" : "") + "):";
            SetWindowTextW(cascade_lbl, utf8_to_wide(hdr).c_str());

            SendMessageW(cascade_list, WM_SETREDRAW, FALSE, 0);
            ListView_DeleteAllItems(cascade_list);
            int idx = 0;
            for (const auto& d : sim.cascaded_changes) {
                std::wstring cell_w = utf8_to_wide(d.sheet + "!" + d.coord.to_a1());
                std::wstring before_w = utf8_to_wide(d.before.value.to_display_string(true));
                std::wstring after_w = utf8_to_wide(d.after.value.to_display_string(true));
                std::wstring delta_w = utf8_to_wide(d.delta_display.value_or(""));

                LVITEMW item{};
                item.mask = LVIF_TEXT;
                item.iItem = idx;
                item.pszText = cell_w.data();
                ListView_InsertItem(cascade_list, &item);
                ListView_SetItemText(cascade_list, idx, 1, before_w.data());
                ListView_SetItemText(cascade_list, idx, 2, after_w.data());
                ListView_SetItemText(cascade_list, idx, 3, delta_w.data());
                ++idx;
            }
            SendMessageW(cascade_list, WM_SETREDRAW, TRUE, 0);
            InvalidateRect(cascade_list, nullptr, TRUE);
        }

        void select_by_range_text(std::string_view spec) {
            std::string_view sv = trim_sv(spec);
            if (sv.empty()) return;
            std::string target_sheet;
            if (auto bang = sv.find('!'); bang != std::string_view::npos) {
                target_sheet = std::string(trim_sv(sv.substr(0, bang)));
                sv = trim_sv(sv.substr(bang + 1));
            }
            std::optional<CellCoord> a, b;
            if (auto colon = sv.find(':'); colon != std::string_view::npos) {
                a = CellCoord::from_a1(trim_sv(sv.substr(0, colon)));
                b = CellCoord::from_a1(trim_sv(sv.substr(colon + 1)));
            } else {
                a = CellCoord::from_a1(sv);
                b = a;
            }
            if (!a || !b) {
                MessageBoxW(GetParent(direct_list), L"유효한 셀/범위를 입력하세요. 예: C1:C5 또는 Sales!C1:E5",
                            L"범위 선택", MB_ICONWARNING);
                return;
            }
            CellBlock blk{{std::min(a->row, b->row), std::min(a->col, b->col)},
                          {std::max(a->row, b->row), std::max(a->col, b->col)}};
            updating = true;
            for (size_t i = 0; i < row_keys.size(); ++i) {
                bool sheet_ok = target_sheet.empty() || ascii_upper(row_keys[i].sheet) == ascii_upper(target_sheet);
                bool hit = sheet_ok && blk.contains(row_keys[i].coord);
                ListView_SetCheckState(direct_list, static_cast<int>(i), hit);
            }
            updating = false;
            refresh_cascade_preview();
        }

        std::vector<FullCellKey> collect_checked() const {
            std::vector<FullCellKey> out;
            for (size_t i = 0; i < row_keys.size(); ++i) {
                if (ListView_GetCheckState(direct_list, static_cast<int>(i)) != 0) {
                    out.push_back(row_keys[i]);
                }
            }
            return out;
        }
    };

    auto proc = +[](HWND w, UINT m, WPARAM wp, LPARAM lp) -> LRESULT {
        if (m == WM_CREATE) {
            SetWindowLongPtrW(w, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(reinterpret_cast<CREATESTRUCTW*>(lp)->lpCreateParams));
        }
        auto* st = reinterpret_cast<ReviewState*>(GetWindowLongPtrW(w, GWLP_USERDATA));
        if (!st) return DefWindowProcW(w, m, wp, lp);

        if (m == WM_CLOSE) {
            st->result.action = ProposalReviewAction::Cancel;
            st->done = true;
            return 0;
        }
        if (m == WM_NOTIFY) {
            auto* nm = reinterpret_cast<NMHDR*>(lp);
            if (nm && nm->hwndFrom == st->direct_list && nm->code == LVN_ITEMCHANGED && !st->updating) {
                auto* lv = reinterpret_cast<NMLISTVIEW*>(lp);
                if ((lv->uChanged & LVIF_STATE) && ((lv->uNewState ^ lv->uOldState) & LVIS_STATEIMAGEMASK)) {
                    st->refresh_cascade_preview();
                }
            }
            return 0;
        }
        if (m == WM_COMMAND) {
            switch (LOWORD(wp)) {
            case 3010: // Select all
            case 3011: // Unselect all
                st->updating = true;
                for (int i = 0; i < ListView_GetItemCount(st->direct_list); ++i) {
                    ListView_SetCheckState(st->direct_list, i, LOWORD(wp) == 3010);
                }
                st->updating = false;
                st->refresh_cascade_preview();
                return 0;
            case 3012: { // Select range
                int len = GetWindowTextLengthW(st->range_edit);
                std::wstring buf(static_cast<size_t>(len + 1), L'\0');
                GetWindowTextW(st->range_edit, buf.data(), len + 1);
                buf.resize(static_cast<size_t>(len));
                st->select_by_range_text(wide_to_utf8(buf));
                return 0;
            }
            case 3020: // Approve selected & reject rest
            case 3021: { // Approve selected & keep rest pending
                auto sel = st->collect_checked();
                if (sel.empty()) {
                    MessageBoxW(w, L"승인할 셀을 하나 이상 선택하세요.", L"부분 승인", MB_ICONWARNING);
                    return 0;
                }
                st->result.selected_keys = std::move(sel);
                st->result.action = (LOWORD(wp) == 3020)
                    ? ProposalReviewAction::ApproveSelectedAndRejectRest
                    : ProposalReviewAction::ApproveSelectedKeepRest;
                st->done = true;
                return 0;
            }
            case 3022: // Reject all
                st->result.action = ProposalReviewAction::RejectAll;
                st->done = true;
                return 0;
            case IDCANCEL:
                st->result.action = ProposalReviewAction::Cancel;
                st->done = true;
                return 0;
            }
        }
        return DefWindowProcW(w, m, wp, lp);
    };

    HINSTANCE hinst = GetModuleHandleW(nullptr);
    INITCOMMONCONTROLSEX init{sizeof(init), ICC_LISTVIEW_CLASSES};
    InitCommonControlsEx(&init);
    static bool registered = false;
    if (!registered) {
        WNDCLASSW wc{};
        wc.lpfnWndProc = proc;
        wc.hInstance = hinst;
        wc.lpszClassName = L"AegisProposalReviewDlg";
        wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_BTNFACE + 1);
        wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
        RegisterClassW(&wc);
        registered = true;
    }

    set_dialog_dpi(owner);
    ReviewState st{};
    st.wb = &wb;
    st.branch = &branch;

    const int DW = 840, DH = 620;
    HWND dlg = CreateWindowExW(
        WS_EX_DLGMODALFRAME, L"AegisProposalReviewDlg",
        L"AI 제안 영향도 미리보기 및 부분 승인 (Dry-Run Diff)",
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        0, 0, S(DW), S(DH), owner, nullptr, hinst, &st);
    if (!dlg) return {};

    HFONT font = get_ui_font();
    auto mk_btn = [&](int id, const wchar_t* label, int x, int y, int bw, int bh = 27) {
        HWND h = CreateWindowExW(0, L"BUTTON", label, WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                                 S(x), S(y), S(bw), S(bh), dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(id)), hinst, nullptr);
        SendMessageW(h, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
        return h;
    };

    std::string meta_line = "제안: " + branch.name + "  |  작성자: " + branch.author +
                            (branch.capability_token_id.empty() ? "" : ("  |  토큰: " + branch.capability_token_id));
    std::string desc_line = "설명: " + branch.description +
                            (branch.rationale.empty() ? "" : ("  (사유: " + branch.rationale + ")"));
    HWND lbl1 = CreateWindowExW(0, L"STATIC", utf8_to_wide(meta_line).c_str(), WS_CHILD | WS_VISIBLE,
                                S(14), S(10), S(800), S(20), dlg, nullptr, hinst, nullptr);
    HWND lbl2 = CreateWindowExW(0, L"STATIC", utf8_to_wide(desc_line).c_str(), WS_CHILD | WS_VISIBLE,
                                S(14), S(32), S(800), S(20), dlg, nullptr, hinst, nullptr);
    SendMessageW(lbl1, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    SendMessageW(lbl2, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);

    mk_btn(3010, L"모두 선택", 14, 58, 84);
    mk_btn(3011, L"모두 해제", 104, 58, 84);
    HWND rlbl = CreateWindowExW(0, L"STATIC", L"범위 선택:", WS_CHILD | WS_VISIBLE,
                                S(204), S(62), S(74), S(20), dlg, nullptr, hinst, nullptr);
    SendMessageW(rlbl, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    st.range_edit = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"", WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                                    S(280), S(59), S(180), S(25), dlg, nullptr, hinst, nullptr);
    SendMessageW(st.range_edit, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    mk_btn(3012, L"범위만 선택", 468, 58, 96);

    HWND dlbl = CreateWindowExW(0, L"STATIC", L"직접 변경 셀 (체크한 셀만 승인·반영됩니다):", WS_CHILD | WS_VISIBLE,
                                S(14), S(92), S(800), S(20), dlg, nullptr, hinst, nullptr);
    SendMessageW(dlbl, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);

    st.direct_list = CreateWindowExW(WS_EX_CLIENTEDGE, WC_LISTVIEWW, L"",
                                     WS_CHILD | WS_VISIBLE | WS_TABSTOP | LVS_REPORT,
                                     S(14), S(114), S(798), S(196), dlg, nullptr, hinst, nullptr);
    ListView_SetExtendedListViewStyle(st.direct_list, LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES);
    SendMessageW(st.direct_list, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);

    auto add_col = [&](HWND lv, int idx, const wchar_t* title, int w) {
        LVCOLUMNW c{};
        c.mask = LVCF_TEXT | LVCF_WIDTH;
        c.pszText = const_cast<wchar_t*>(title);
        c.cx = S(w);
        ListView_InsertColumn(lv, idx, &c);
    };
    add_col(st.direct_list, 0, L"셀", 145);
    add_col(st.direct_list, 1, L"이전 (Before)", 220);
    add_col(st.direct_list, 2, L"제안 (After)", 250);
    add_col(st.direct_list, 3, L"변화량 (Delta)", 160);

    st.cascade_lbl = CreateWindowExW(0, L"STATIC", L"연쇄 재계산 영향 미리보기:", WS_CHILD | WS_VISIBLE,
                                     S(14), S(320), S(800), S(20), dlg, nullptr, hinst, nullptr);
    SendMessageW(st.cascade_lbl, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);

    st.cascade_list = CreateWindowExW(WS_EX_CLIENTEDGE, WC_LISTVIEWW, L"",
                                      WS_CHILD | WS_VISIBLE | WS_TABSTOP | LVS_REPORT,
                                      S(14), S(342), S(798), S(186), dlg, nullptr, hinst, nullptr);
    ListView_SetExtendedListViewStyle(st.cascade_list, LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES);
    SendMessageW(st.cascade_list, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    add_col(st.cascade_list, 0, L"후행 셀", 145);
    add_col(st.cascade_list, 1, L"이전 값", 220);
    add_col(st.cascade_list, 2, L"예상 값", 250);
    add_col(st.cascade_list, 3, L"변화량 (Delta)", 160);

    // Populate direct changes list with full dry-run deltas
    DiffReport full_diff = wb.versioning().simulate_proposal(wb, branch.overlay, branch.name);
    std::map<FullCellKey, DiffEntry> diff_by_key;
    for (const auto& d : full_diff.direct_changes) {
        diff_by_key[FullCellKey{d.sheet, d.coord}] = d;
    }
    st.updating = true;
    int row_idx = 0;
    for (const auto& [k, st_after] : branch.overlay) {
        st.row_keys.push_back(k);
        std::wstring cell_w = utf8_to_wide(k.label());
        std::string before_s, after_s, delta_s;
        if (auto dit = diff_by_key.find(k); dit != diff_by_key.end()) {
            const auto& d = dit->second;
            before_s = d.before.is_formula
                ? (d.before.raw_input + " [" + d.before.value.to_display_string(true) + "]")
                : d.before.raw_input;
            after_s = d.after.is_formula
                ? (d.after.raw_input + " [" + d.after.value.to_display_string(true) + "]")
                : d.after.raw_input;
            delta_s = d.delta_display.value_or("");
        } else {
            RawCellState b = wb.capture_raw_state(k.sheet, k.coord);
            before_s = b.raw_input;
            after_s = st_after.raw_input;
        }
        std::wstring before_w = utf8_to_wide(before_s);
        std::wstring after_w = utf8_to_wide(after_s);
        std::wstring delta_w = utf8_to_wide(delta_s);

        LVITEMW item{};
        item.mask = LVIF_TEXT;
        item.iItem = row_idx;
        item.pszText = cell_w.data();
        ListView_InsertItem(st.direct_list, &item);
        ListView_SetItemText(st.direct_list, row_idx, 1, before_w.data());
        ListView_SetItemText(st.direct_list, row_idx, 2, after_w.data());
        ListView_SetItemText(st.direct_list, row_idx, 3, delta_w.data());
        ListView_SetCheckState(st.direct_list, row_idx, TRUE);
        ++row_idx;
    }
    st.updating = false;
    st.refresh_cascade_preview();

    mk_btn(3020, L"선택 항목 승인 (나머지 거절)", 14, 540, 210, 30);
    mk_btn(3021, L"선택 승인 (나머지 보류)", 232, 540, 175, 30);
    mk_btn(3022, L"전체 거절", 618, 540, 92, 30);
    mk_btn(IDCANCEL, L"닫기", 718, 540, 92, 30);

    center_over_owner(dlg, owner, S(DW), S(DH));
    SetFocus(st.direct_list);
    run_modal_loop(dlg, owner, st.done);
    return st.result;
}

// ============================================================================
// 3-Way Scenario Merge Conflict Resolution Dialog (Ours / Theirs / Manual)
// ============================================================================
namespace {

struct MergeDlgState {
    const ThreeWayDiffReport* diff = nullptr;
    HWND list = nullptr;
    bool accepted = false;
    bool done = false;
    std::vector<MergeResolution> choices;

    void refresh_row(int idx) {
        if (!diff || idx < 0 || static_cast<size_t>(idx) >= diff->conflicts.size()) return;
        const auto& mr = choices[static_cast<size_t>(idx)];
        std::wstring label = L"Ours";
        if (mr.choice == MergeChoice::Theirs) label = L"Theirs";
        else if (mr.choice == MergeChoice::Manual) {
            label = L"Manual: " + utf8_to_wide(mr.manual_input.value_or(""));
        }
        ListView_SetItemText(list, idx, 4, label.data());
    }
};

LRESULT CALLBACK merge_dlg_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    auto* st = reinterpret_cast<MergeDlgState*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    switch (msg) {
        case WM_NCCREATE: {
            auto* cs = reinterpret_cast<CREATESTRUCTW*>(lp);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(cs->lpCreateParams));
            return TRUE;
        }
        case WM_COMMAND: {
            const int id = LOWORD(wp);
            if (!st) break;
            if (id == 4001 || id == 4002 || id == 4003) {
                int sel = ListView_GetNextItem(st->list, -1, LVNI_SELECTED);
                if (sel < 0 || static_cast<size_t>(sel) >= st->choices.size()) return 0;
                const auto& conf = st->diff->conflicts[static_cast<size_t>(sel)];
                if (id == 4001) {
                    st->choices[static_cast<size_t>(sel)] = MergeResolution{MergeChoice::Ours, std::nullopt, std::nullopt};
                } else if (id == 4002) {
                    st->choices[static_cast<size_t>(sel)] = MergeResolution{MergeChoice::Theirs, std::nullopt, std::nullopt};
                } else {
                    if (conf.encrypted) {
                        MessageBoxW(hwnd, L"암호화된 셀은 평문 수동 입력을 허용하지 않습니다. Ours 또는 Theirs를 선택하세요.",
                                    L"보안 정책", MB_ICONWARNING);
                        return 0;
                    }
                    auto inp = prompt_text_dialog(
                        hwnd, L"충돌 수동 병합 값 입력",
                        utf8_to_wide(conf.sheet + "!" + conf.coord.to_a1() +
                                     " (Ours=" + conf.ours.summary_text() + ", Theirs=" + conf.theirs.summary_text() + ")"),
                        conf.ours.raw_input);
                    if (!inp) return 0;
                    st->choices[static_cast<size_t>(sel)] = MergeResolution{MergeChoice::Manual, *inp, std::nullopt};
                }
                st->refresh_row(sel);
                return 0;
            }
            if (id == 4004 || id == 4005) {
                MergeChoice ch = (id == 4004) ? MergeChoice::Ours : MergeChoice::Theirs;
                for (size_t i = 0; i < st->choices.size(); ++i) {
                    st->choices[i] = MergeResolution{ch, std::nullopt, std::nullopt};
                    st->refresh_row(static_cast<int>(i));
                }
                return 0;
            }
            // run_modal_loop destroys the dialog once the owner is enabled again; destroying it
            // here too ran DestroyWindow twice and let another app take the foreground
            if (id == IDOK) {
                st->accepted = true;
                st->done = true;
                return 0;
            }
            if (id == IDCANCEL) {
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
    return DefWindowProcW(hwnd, msg, wp, lp);
}

} // namespace

std::optional<std::map<FullCellKey, MergeResolution>> merge_conflicts_dialog(
    HWND owner,
    const ThreeWayDiffReport& diff) {
    static bool registered = false;
    HINSTANCE hinst = GetModuleHandleW(nullptr);
    if (!registered) {
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = merge_dlg_proc;
        wc.hInstance = hinst;
        wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_BTNFACE + 1);
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
        wc.lpszClassName = L"AegisMergeConflictDlgClass";
        RegisterClassExW(&wc);
        registered = true;
    }

    set_dialog_dpi(owner);
    MergeDlgState st;
    st.diff = &diff;
    st.choices.resize(diff.conflicts.size(), MergeResolution{MergeChoice::Ours, std::nullopt, std::nullopt});

    const int DW = 820, DH = 470;
    std::wstring title = utf8_to_wide("3-Way 병합 충돌 해결 (" + diff.ours_ref + " ← " + diff.theirs_ref + ")");
    HWND dlg = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        L"AegisMergeConflictDlgClass",
        title.c_str(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        0, 0, S(DW), S(DH),
        owner, nullptr, hinst, &st);
    if (!dlg) return std::nullopt;

    HFONT font = get_ui_font();
    std::string hdr_str = "충돌 " + std::to_string(diff.conflicts.size()) +
                          "건 (자동 병합 예정 " + std::to_string(diff.only_theirs_count + diff.auto_combined_count) +
                          "건). 각 충돌 행을 선택한 뒤 Ours / Theirs / Manual 중 하나를 지정하세요.";
    HWND hdr = CreateWindowExW(0, L"STATIC", utf8_to_wide(hdr_str).c_str(), WS_CHILD | WS_VISIBLE,
                               S(14), S(12), S(DW - 28), S(24), dlg, nullptr, hinst, nullptr);
    SendMessageW(hdr, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);

    st.list = CreateWindowExW(
        WS_EX_CLIENTEDGE, WC_LISTVIEWW, L"",
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS,
        S(14), S(42), S(DW - 28), S(320), dlg, nullptr, hinst, nullptr);
    ListView_SetExtendedListViewStyle(st.list, LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES);
    SendMessageW(st.list, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);

    auto add_col = [&](int idx, const wchar_t* text, int w) {
        LVCOLUMNW col{};
        col.mask = LVCF_TEXT | LVCF_WIDTH;
        col.cx = S(w);
        col.pszText = const_cast<LPWSTR>(text);
        ListView_InsertColumn(st.list, idx, &col);
    };
    add_col(0, L"셀", 110);
    add_col(1, L"Base", 145);
    add_col(2, L"Ours (현재)", 165);
    add_col(3, L"Theirs (대상)", 165);
    add_col(4, L"선택 결과", 190);

    for (size_t i = 0; i < diff.conflicts.size(); ++i) {
        const auto& c = diff.conflicts[i];
        std::wstring cell_w = utf8_to_wide(c.sheet + "!" + c.coord.to_a1());
        std::wstring base_w = utf8_to_wide(c.base.summary_text());
        std::wstring ours_w = utf8_to_wide(c.ours.summary_text());
        std::wstring theirs_w = utf8_to_wide(c.theirs.summary_text());
        LVITEMW item{};
        item.mask = LVIF_TEXT;
        item.iItem = static_cast<int>(i);
        item.pszText = cell_w.data();
        ListView_InsertItem(st.list, &item);
        ListView_SetItemText(st.list, static_cast<int>(i), 1, base_w.data());
        ListView_SetItemText(st.list, static_cast<int>(i), 2, ours_w.data());
        ListView_SetItemText(st.list, static_cast<int>(i), 3, theirs_w.data());
        st.refresh_row(static_cast<int>(i));
    }

    auto mk_btn = [&](int id, const wchar_t* text, int x, int y, int w, int h) {
        HWND b = CreateWindowExW(0, L"BUTTON", text, WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON,
                                 S(x), S(y), S(w), S(h), dlg, reinterpret_cast<HMENU>(static_cast<INT_PTR>(id)), hinst, nullptr);
        SendMessageW(b, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
    };
    mk_btn(4001, L"Ours 선택", 14, 376, 95, 28);
    mk_btn(4002, L"Theirs 선택", 116, 376, 100, 28);
    mk_btn(4003, L"수동 입력 (Manual)...", 224, 376, 145, 28);
    mk_btn(4004, L"모두 Ours", 384, 376, 90, 28);
    mk_btn(4005, L"모두 Theirs", 480, 376, 95, 28);
    mk_btn(IDOK, L"병합 적용", 614, 376, 95, 28);
    mk_btn(IDCANCEL, L"취소", 716, 376, 88, 28);

    center_over_owner(dlg, owner, S(DW), S(DH));
    SetFocus(st.list);
    run_modal_loop(dlg, owner, st.done);
    if (!st.accepted) return std::nullopt;

    std::map<FullCellKey, MergeResolution> out;
    for (size_t i = 0; i < diff.conflicts.size(); ++i) {
        const auto& c = diff.conflicts[i];
        out[FullCellKey{c.sheet, c.coord}] = st.choices[i];
    }
    return out;
}

namespace {
struct FormState {
    std::vector<FormField>* fields = nullptr;
    std::vector<HWND> controls;
    int pressed = -1;
    bool done = false;
    int button_count = 0;
};
std::string form_text_of(HWND h) {
    const int len = GetWindowTextLengthW(h);
    std::wstring w(static_cast<size_t>(len + 1), wchar_t{0});
    GetWindowTextW(h, w.data(), len + 1);
    w.resize(static_cast<size_t>(len));
    return wide_to_utf8(w);
}
constexpr int kFormButtonBase = 4000;
constexpr int kFormColorBase = 5000;

std::wstring color_label(uint32_t rgb) {
    wchar_t buf[32];
    swprintf(buf, 32, L"■  #%02X%02X%02X  변경...", (rgb >> 16) & 0xFF, (rgb >> 8) & 0xFF, rgb & 0xFF);
    return buf;
}

LRESULT CALLBACK form_wnd_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    auto* st = reinterpret_cast<FormState*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    switch (msg) {
        case WM_CREATE: {
            auto* cs = reinterpret_cast<CREATESTRUCTW*>(lParam);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(cs->lpCreateParams));
            return 0;
        }
        case WM_COMMAND: {
            if (!st) break;
            const int id = LOWORD(wParam);
            if (id >= kFormColorBase && id < kFormColorBase + 64) {
                const size_t fi = static_cast<size_t>(id - kFormColorBase);
                auto& f = (*st->fields)[fi];
                static COLORREF custom[16]{};
                CHOOSECOLORW cc{};
                cc.lStructSize = sizeof(cc);
                cc.hwndOwner = hwnd;
                cc.lpCustColors = custom;
                cc.rgbResult = RGB((f.color >> 16) & 0xFF, (f.color >> 8) & 0xFF, f.color & 0xFF);
                cc.Flags = CC_FULLOPEN | CC_RGBINIT;
                if (ChooseColorW(&cc)) {
                    f.color = (static_cast<uint32_t>(GetRValue(cc.rgbResult)) << 16) |
                              (static_cast<uint32_t>(GetGValue(cc.rgbResult)) << 8) | GetBValue(cc.rgbResult);
                    SetWindowTextW(st->controls[fi], color_label(f.color).c_str());
                }
                return 0;
            }
            const bool button = id >= kFormButtonBase && id < kFormButtonBase + st->button_count;
            if (button || id == IDOK) {
                for (size_t i = 0; i < st->fields->size(); ++i) {
                    auto& f = (*st->fields)[i];
                    HWND c = st->controls[i];
                    switch (f.kind) {
                        case FormField::Kind::Text: f.text = form_text_of(c); break;
                        case FormField::Kind::Combo: f.selected = static_cast<int>(SendMessageW(c, CB_GETCURSEL, 0, 0)); break;
                        case FormField::Kind::List: f.selected = static_cast<int>(SendMessageW(c, LB_GETCURSEL, 0, 0)); break;
                        case FormField::Kind::Check: f.checked = SendMessageW(c, BM_GETCHECK, 0, 0) == BST_CHECKED; break;
                        default: break;
                    }
                }
                st->pressed = button ? id - kFormButtonBase : 0;
                st->done = true;
                return 0;
            }
            if (id == IDCANCEL) {
                st->pressed = -1;
                st->done = true;
                return 0;
            }
            break;
        }
        case WM_CLOSE:
            if (st) {
                st->pressed = -1;
                st->done = true;
            }
            return 0;
    }
    return DefWindowProcW(hwnd, msg, wParam, lParam);
}
} // namespace

int form_dialog(HWND owner, const std::wstring& title, std::vector<FormField>& fields, const std::vector<std::wstring>& buttons) {
    static bool registered = false;
    HINSTANCE hinst = GetModuleHandleW(nullptr);
    if (!registered) {
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = form_wnd_proc;
        wc.hInstance = hinst;
        wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_BTNFACE + 1);
        wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
        wc.lpszClassName = L"AegisFormModalClass";
        RegisterClassExW(&wc);
        registered = true;
    }
    set_dialog_dpi(owner);
    FormState st;
    st.fields = &fields;
    st.button_count = static_cast<int>(buttons.size());
    const int DW = 600;
    int height = 20;
    for (const auto& f : fields) height += f.kind == FormField::Kind::List ? 176 : f.kind == FormField::Kind::Info ? 44 : 36;
    const int DH = height + 70;
    HWND dlg = CreateWindowExW(WS_EX_DLGMODALFRAME, L"AegisFormModalClass", title.c_str(), WS_POPUP | WS_CAPTION | WS_SYSMENU,
                               0, 0, S(DW), S(DH), owner, nullptr, hinst, &st);
    if (!dlg) return -1;
    HFONT font = get_ui_font();
    auto make = [&](const wchar_t* cls, const std::wstring& text, DWORD style, int x, int y, int w, int h, int id = 0, DWORD ex = 0) {
        HWND c = CreateWindowExW(ex, cls, text.c_str(), WS_CHILD | WS_VISIBLE | style, S(x), S(y), S(w), S(h), dlg,
                                 reinterpret_cast<HMENU>(static_cast<INT_PTR>(id)), hinst, nullptr);
        SendMessageW(c, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
        return c;
    };
    int y = 16;
    HWND first_input = nullptr;
    for (size_t i = 0; i < fields.size(); ++i) {
        auto& f = fields[i];
        HWND c = nullptr;
        switch (f.kind) {
            case FormField::Kind::Info:
                c = make(L"STATIC", f.label, SS_NOPREFIX, 16, y, DW - 48, 40);
                y += 44;
                break;
            case FormField::Kind::Check:
                c = make(L"BUTTON", f.label, BS_AUTOCHECKBOX | WS_TABSTOP, 16, y, DW - 48, 26);
                SendMessageW(c, BM_SETCHECK, f.checked ? BST_CHECKED : BST_UNCHECKED, 0);
                y += 36;
                break;
            default: {
                make(L"STATIC", f.label, SS_NOPREFIX, 16, y + 4, 170, 24);
                if (f.kind == FormField::Kind::Text) {
                    c = make(L"EDIT", utf8_to_wide(f.text), WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL | (f.password ? ES_PASSWORD : 0),
                             190, y, DW - 222, 26, 0, WS_EX_CLIENTEDGE);
                    y += 36;
                } else if (f.kind == FormField::Kind::Combo) {
                    c = make(L"COMBOBOX", L"", CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP, 190, y, DW - 222, 240);
                    for (const auto& o : f.options) SendMessageW(c, CB_ADDSTRING, 0, reinterpret_cast<LPARAM>(o.c_str()));
                    SendMessageW(c, CB_SETCURSEL, static_cast<WPARAM>(std::max(0, f.selected)), 0);
                    y += 36;
                } else if (f.kind == FormField::Kind::Color) {
                    c = make(L"BUTTON", color_label(f.color), WS_TABSTOP, 190, y, 200, 26, kFormColorBase + static_cast<int>(i));
                    y += 36;
                } else { // List
                    c = make(L"LISTBOX", L"", WS_BORDER | WS_VSCROLL | WS_TABSTOP | LBS_NOTIFY, 190, y, DW - 222, 166, 0, WS_EX_CLIENTEDGE);
                    for (const auto& o : f.options) SendMessageW(c, LB_ADDSTRING, 0, reinterpret_cast<LPARAM>(o.c_str()));
                    if (!f.options.empty()) SendMessageW(c, LB_SETCURSEL, static_cast<WPARAM>(std::clamp(f.selected, 0, static_cast<int>(f.options.size()) - 1)), 0);
                    y += 176;
                }
                break;
            }
        }
        if (!first_input && f.kind != FormField::Kind::Info) first_input = c;
        st.controls.push_back(c);
    }
    // Buttons, right-aligned: the given ones, then Cancel
    int bx = DW - 32 - 92;
    make(L"BUTTON", L"취소", WS_TABSTOP, bx, y + 8, 92, 28, IDCANCEL);
    for (int b = static_cast<int>(buttons.size()) - 1; b >= 0; --b) {
        bx -= 98;
        make(L"BUTTON", buttons[static_cast<size_t>(b)], WS_TABSTOP | (b == 0 ? BS_DEFPUSHBUTTON : 0), bx, y + 8, 92, 28, kFormButtonBase + b);
    }
    center_over_owner(dlg, owner, S(DW), S(DH));
    if (first_input) SetFocus(first_input);
    run_modal_loop(dlg, owner, st.done);
    return st.pressed;
}

} // namespace aegis::gui
