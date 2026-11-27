#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef UNICODE
#define UNICODE
#endif
#ifndef _UNICODE
#define _UNICODE
#endif

#include <windows.h>
#include <windowsx.h>
#include <shellapi.h>
#ifdef DrawText
#undef DrawText
#endif
#include <d2d1.h>
#include <dwrite.h>

#include "core/sql_engine.hpp"
#include "core/workbook.hpp"
#include "gui/dialogs.hpp"
#include "mcp/aegis_file.hpp"
#include "mcp/json.hpp"
#include "mcp/mcp_server.hpp"
#include "security/crypto.hpp"
#include "security/gatekeeper.hpp"
#include "security/safe_io.hpp"
#include "security/wasm_sandbox.hpp"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <memory>
#include <sstream>
#include <string>
#include <vector>

namespace {

using aegis::gui::utf8_to_wide;
using aegis::gui::wide_to_utf8;

template <class T>
void safe_release(T*& p) {
    if (p) {
        p->Release();
        p = nullptr;
    }
}

constexpr UINT WM_APP_REFRESH = WM_APP + 42;
constexpr uint8_t kDemoSalt[] = {'A', 'e', 'g', 'i', 's', 'D', 'e', 'm', 'o'};
constexpr const char* kDemoPass = "aegis-demo-secret";

enum MenuCmd {
    CMD_FILE_NEW = 1001,
    CMD_FILE_OPEN,
    CMD_FILE_SAVE,
    CMD_FILE_SAVE_AS,
    CMD_FILE_IMPORT_CSV,
    CMD_FILE_EXPORT_CSV,
    CMD_FILE_LOAD_WASM,
    CMD_FILE_EXIT,

    CMD_EDIT_UNDO = 1101,
    CMD_EDIT_REDO,
    CMD_EDIT_CUT,
    CMD_EDIT_COPY,
    CMD_EDIT_PASTE,
    CMD_EDIT_CLEAR,
    CMD_EDIT_FIND,
    CMD_EDIT_GOTO,

    CMD_SHEET_ADD = 1201,
    CMD_SHEET_RENAME,
    CMD_SHEET_DELETE,
    CMD_COL_ADD,
    CMD_COL_SCHEMA,
    CMD_ROW_INSERT,
    CMD_ROW_DELETE,
    CMD_SORT_ASC,
    CMD_SORT_DESC,

    CMD_SEC_UNLOCK = 1301,
    CMD_SEC_LOCK_ALL,
    CMD_SEC_VERIFY_AUDIT,

    CMD_AI_TOGGLE_PIPE = 1401,
    CMD_AI_COPY_MCP_CFG,
    CMD_AI_APPROVE,
    CMD_AI_REJECT,

    CMD_VIEW_TOGGLE_INSP = 1501,
    CMD_VIEW_TAB_DAG,
    CMD_VIEW_TAB_HISTORY,
    CMD_VIEW_TAB_DIFF,
    CMD_VIEW_TAB_SQL,
    CMD_VIEW_TAB_AUDIT,

    CMD_SAMPLE_SHOWCASE = 1601,
    CMD_SAMPLE_2M_ROWS,
    CMD_SAMPLE_AI_PATCH
};

enum HitId {
    HIT_NONE = 0,
    HIT_BTN_NEW = 1,
    HIT_BTN_OPEN,
    HIT_BTN_SAVE,
    HIT_BTN_CSV,
    HIT_BTN_ADD_COL,
    HIT_BTN_SCHEMA,
    HIT_BTN_LOCK_TOGGLE,
    HIT_BTN_UNDO,
    HIT_BTN_REDO,
    HIT_BTN_FIND,
    HIT_BTN_PIPE,
    HIT_BTN_INSP_TOGGLE,

    HIT_TAB_DAG = 20,
    HIT_TAB_HIST,
    HIT_TAB_DIFF,
    HIT_TAB_SQL,
    HIT_TAB_AUDIT,

    HIT_APPROVE_DIFF = 30,
    HIT_REJECT_DIFF,
    HIT_RUN_SQL,
    HIT_MAT_SQL,
    HIT_HIST_PREV,
    HIT_HIST_NEXT,
    HIT_HIST_ROLLBACK,
    HIT_COPY_MCP_CFG,

    HIT_SHEET_ADD = 50,
    HIT_SHEET_BASE = 200
};

enum class InspectorTab {
    DagAndDebug = 0,
    GitHistory = 1,
    AiDiff = 2,
    Sql = 3,
    AuditAndMcp = 4
};

struct HitZone {
    D2D1_RECT_F rect{};
    int id = 0;
};

class AegisApp {
public:
    AegisApp()
        : wb_(aegis::create_blank_workbook()),
          gk_(wb_, keystore_, wasm_),
          mcp_server_(gk_, make_agent_token()),
          pipe_server_(mcp_server_) {
        std::string werr;
        wasm_.register_module("finance", aegis::security::WasmModuleBuilder::build_tax_calculator(), werr);
        keystore_.attach_to_workbook(wb_);
        active_sheet_ = "Sheet1";
        anchor_ = {0, 0};
        active_ = {0, 0};
        sql_result_.ok = true;
    }

    ~AegisApp() {
        pipe_server_.stop();
        if (formula_orig_proc_ && formula_edit_) {
            SetWindowLongPtrW(formula_edit_, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(formula_orig_proc_));
        }
        if (sql_orig_proc_ && sql_edit_) {
            SetWindowLongPtrW(sql_edit_, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(sql_orig_proc_));
        }
        if (edit_bg_brush_) DeleteObject(edit_bg_brush_);
        if (edit_font_) DeleteObject(edit_font_);
        discard_device_resources();
        safe_release(txt_ui_);
        safe_release(txt_small_);
        safe_release(txt_mono_);
        safe_release(txt_bold_);
        safe_release(dw_factory_);
        safe_release(d2d_factory_);
    }

    static aegis::security::CapabilityToken make_agent_token() {
        aegis::security::CapabilityToken tok;
        tok.session_id = "antigravity-gui";
        tok.max_cells_per_tx = 50;
        tok.allow_wasm = true;
        return tok;
    }

    bool init(HWND hwnd, bool smoke_test) {
        hwnd_ = hwnd;
        smoke_test_ = smoke_test;

        if (FAILED(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, &d2d_factory_))) return false;
        if (FAILED(DWriteCreateFactory(
                DWRITE_FACTORY_TYPE_SHARED,
                __uuidof(IDWriteFactory),
                reinterpret_cast<IUnknown**>(&dw_factory_)))) {
            return false;
        }

        auto mk_fmt = [&](const wchar_t* font, float sz, DWRITE_FONT_WEIGHT wt, IDWriteTextFormat** out) -> bool {
            HRESULT hr = dw_factory_->CreateTextFormat(
                font, nullptr, wt, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, sz, L"en-us", out);
            if (SUCCEEDED(hr) && *out) {
                (*out)->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                DWRITE_TRIMMING trim{DWRITE_TRIMMING_GRANULARITY_CHARACTER, 0, 0};
                (*out)->SetTrimming(&trim, nullptr);
                return true;
            }
            return false;
        };

        if (!mk_fmt(L"Segoe UI", 13.0f, DWRITE_FONT_WEIGHT_NORMAL, &txt_ui_) ||
            !mk_fmt(L"Segoe UI", 11.5f, DWRITE_FONT_WEIGHT_NORMAL, &txt_small_) ||
            !mk_fmt(L"Consolas", 13.0f, DWRITE_FONT_WEIGHT_NORMAL, &txt_mono_) ||
            !mk_fmt(L"Segoe UI", 13.0f, DWRITE_FONT_WEIGHT_SEMI_BOLD, &txt_bold_)) {
            return false;
        }

        // Create native Win32 dark-themed EDIT controls (gives native Korean IME + caret + copy/paste!)
        HINSTANCE hinst = GetModuleHandleW(nullptr);
        edit_bg_brush_ = CreateSolidBrush(RGB(11, 18, 32));
        edit_font_ = CreateFontW(-15, 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                                 DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                 CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_MODERN, L"Consolas");

        formula_edit_ = CreateWindowExW(
            0, L"EDIT", L"",
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL,
            145, 48, 500, 24, hwnd_, reinterpret_cast<HMENU>(static_cast<INT_PTR>(5001)), hinst, nullptr);
        sql_edit_ = CreateWindowExW(
            0, L"EDIT", utf8_to_wide(sql_query_).c_str(),
            WS_CHILD | ES_AUTOHSCROLL,
            900, 108, 300, 24, hwnd_, reinterpret_cast<HMENU>(static_cast<INT_PTR>(5002)), hinst, nullptr);

        if (formula_edit_) {
            SendMessageW(formula_edit_, WM_SETFONT, reinterpret_cast<WPARAM>(edit_font_), TRUE);
            SetWindowLongPtrW(formula_edit_, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(this));
            formula_orig_proc_ = reinterpret_cast<WNDPROC>(
                SetWindowLongPtrW(formula_edit_, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(formula_subclass_proc)));
        }
        if (sql_edit_) {
            SendMessageW(sql_edit_, WM_SETFONT, reinterpret_cast<WPARAM>(edit_font_), TRUE);
            SetWindowLongPtrW(sql_edit_, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(this));
            sql_orig_proc_ = reinterpret_cast<WNDPROC>(
                SetWindowLongPtrW(sql_edit_, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(sql_subclass_proc)));
        }

        mcp_server_.set_on_change_callback([this]() {
            if (hwnd_) PostMessageW(hwnd_, WM_APP_REFRESH, 0, 0);
        });

        if (!ensure_device_resources()) return false;
        layout_child_controls();
        sync_formula_bar();
        update_title();
        return true;
    }

    bool ensure_device_resources() {
        if (rt_) return true;
        RECT rc{};
        GetClientRect(hwnd_, &rc);
        UINT w = static_cast<UINT>(std::max<LONG>(1, rc.right - rc.left));
        UINT h = static_cast<UINT>(std::max<LONG>(1, rc.bottom - rc.top));
        HRESULT hr = d2d_factory_->CreateHwndRenderTarget(
            D2D1::RenderTargetProperties(),
            D2D1::HwndRenderTargetProperties(hwnd_, D2D1::SizeU(w, h)),
            &rt_);
        if (FAILED(hr) || !rt_) return false;

        auto mk = [&](UINT32 rgb, float a = 1.0f) {
            ID2D1SolidColorBrush* b = nullptr;
            rt_->CreateSolidColorBrush(D2D1::ColorF(rgb, a), &b);
            return b;
        };
        br_bg_ = mk(0x0F172A);
        br_panel_ = mk(0x1E293B);
        br_header_ = mk(0x273549);
        br_grid_line_ = mk(0x334155);
        br_sel_ = mk(0x2563EB, 0.24f);
        br_sel_border_ = mk(0x38BDF8);
        br_accent_ = mk(0x2563EB);
        br_green_ = mk(0x10B981);
        br_red_ = mk(0xEF4444);
        br_amber_ = mk(0xF59E0B);
        br_text_ = mk(0xF1F5F9);
        br_muted_ = mk(0x94A3B8);
        br_btn_ = mk(0x334155);
        br_input_ = mk(0x0B1220);
        return br_bg_ && br_text_ && br_accent_;
    }

    void discard_device_resources() {
        safe_release(br_bg_);
        safe_release(br_panel_);
        safe_release(br_header_);
        safe_release(br_grid_line_);
        safe_release(br_sel_);
        safe_release(br_sel_border_);
        safe_release(br_accent_);
        safe_release(br_green_);
        safe_release(br_red_);
        safe_release(br_amber_);
        safe_release(br_text_);
        safe_release(br_muted_);
        safe_release(br_btn_);
        safe_release(br_input_);
        safe_release(rt_);
    }

    void resize(UINT w, UINT h) {
        if (rt_ && w > 0 && h > 0) rt_->Resize(D2D1::SizeU(w, h));
        layout_child_controls();
    }

    void layout_child_controls() {
        if (!hwnd_) return;
        RECT rc{};
        GetClientRect(hwnd_, &rc);
        int W = std::max<int>(640, rc.right - rc.left);
        int split_x = inspector_open_ ? std::max(460, static_cast<int>(W * 0.62)) : W;

        if (formula_edit_) {
            MoveWindow(formula_edit_, 146, 48, std::max(120, split_x - 160), 22, TRUE);
        }
        if (sql_edit_) {
            if (inspector_open_ && tab_ == InspectorTab::Sql) {
                MoveWindow(sql_edit_, split_x + 14, 108, std::max(120, W - split_x - 28), 24, TRUE);
                ShowWindow(sql_edit_, SW_SHOW);
            } else {
                ShowWindow(sql_edit_, SW_HIDE);
            }
        }
    }

    void update_title() {
        if (!hwnd_) return;
        std::string fname = "Untitled";
        if (!current_file_path_.empty()) {
            std::filesystem::path p(utf8_to_wide(current_file_path_));
            fname = wide_to_utf8(p.filename().wstring());
        }
        std::string title = "AegisSheet — [" + fname + (dirty_ ? " *" : "") + "]";
        SetWindowTextW(hwnd_, utf8_to_wide(title).c_str());
    }

    bool maybe_prompt_save() {
        if (!dirty_ || smoke_test_) return true;
        int res = aegis::gui::confirm_yes_no_cancel(
            hwnd_, L"Unsaved Changes", L"Save changes to the current workbook before continuing?");
        if (res == IDCANCEL) return false;
        if (res == IDYES) return save_current();
        return true;
    }

    void sync_formula_bar() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        std::string text;
        if (sh && active_.col < sh->columns.size()) {
            const auto& col = sh->columns[active_.col];
            if (col.schema.encrypted && !wb_.is_key_unlocked(col.schema.key_id)) {
                text = "****";
            } else if (auto f = col.get_formula(active_.row)) {
                text = *f;
            } else {
                text = wb_.get_display_value(active_sheet_, active_, false);
            }
        }
        if (formula_edit_) {
            SetWindowTextW(formula_edit_, utf8_to_wide(text).c_str());
        }
    }

    // ------------------------------------------------------------------------
    // File Operations (.aegis, .csv, .wasm)
    // ------------------------------------------------------------------------
    void new_blank_workbook() {
        if (!maybe_prompt_save()) return;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            keystore_.lock_all();
            keystore_.clear_all_metadata();
            wb_ = aegis::create_blank_workbook();
            keystore_.attach_to_workbook(wb_);
            wasm_.attach_to_workbook(wb_);
            active_sheet_ = "Sheet1";
            anchor_ = active_ = {0, 0};
            scroll_row_ = 0;
            scroll_col_ = 0;
            current_file_path_.clear();
            dirty_ = false;
            status_msg_ = "Created blank workbook (Sheet1)";
        }
        sync_formula_bar();
        update_title();
    }

    bool open_aegis_path(const std::string& path) {
        aegis::Workbook loaded;
        std::string err;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (!aegis::mcp::load_aegis_file(loaded, keystore_, path, err)) {
                status_msg_ = "Open failed: " + err;
                if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Open Error", MB_ICONERROR);
                return false;
            }
            wb_ = std::move(loaded);
            keystore_.attach_to_workbook(wb_);
            wasm_.attach_to_workbook(wb_);
            auto names = wb_.sheet_names();
            active_sheet_ = names.empty() ? "Sheet1" : names.front();
            anchor_ = active_ = {0, 0};
            scroll_row_ = 0;
            scroll_col_ = 0;
            current_file_path_ = path;
            dirty_ = false;
            status_msg_ = "Opened " + path + " (encrypted columns remain locked until unlocked)";
        }
        sync_formula_bar();
        update_title();
        return true;
    }

    void open_aegis_interactive() {
        if (!maybe_prompt_save()) return;
        auto p = aegis::gui::open_file_dialog(
            hwnd_, L"Open AegisSheet Workbook",
            L"AegisSheet Workbooks (*.aegis)\0*.aegis\0All Files (*.*)\0*.*\0");
        if (p) open_aegis_path(*p);
    }

    bool save_to_path(const std::string& path) {
        std::string err;
        bool ok = false;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            ok = aegis::mcp::save_aegis_file(wb_, keystore_, path, err);
        }
        if (!ok) {
            status_msg_ = "Save failed: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Save Error", MB_ICONERROR);
            return false;
        }
        current_file_path_ = path;
        dirty_ = false;
        status_msg_ = "Saved cleanly to " + path;
        update_title();
        return true;
    }

    bool save_current() {
        if (current_file_path_.empty()) return save_as_interactive();
        return save_to_path(current_file_path_);
    }

    bool save_as_interactive() {
        auto p = aegis::gui::save_file_dialog(
            hwnd_, L"Save AegisSheet Workbook",
            L"AegisSheet Workbooks (*.aegis)\0*.aegis\0All Files (*.*)\0*.*\0", L"aegis");
        if (!p) return false;
        return save_to_path(*p);
    }

    void import_csv_path(const std::string& path) {
        std::filesystem::path fp(utf8_to_wide(path));
        std::string sheet = wide_to_utf8(fp.stem().wstring());
        if (sheet.empty()) sheet = "Imported";
        if (!smoke_test_) {
            auto chosen = aegis::gui::prompt_text_dialog(
                hwnd_, L"Import CSV Into Sheet", L"Target sheet name:", sheet, false);
            if (!chosen || aegis::trim_sv(*chosen).empty()) return;
            sheet = std::string(aegis::trim_sv(*chosen));
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto rep = aegis::security::import_csv_file_safe(wb_, sheet, path);
        if (!rep.ok) {
            status_msg_ = "CSV import error: " + rep.error;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(rep.error).c_str(), L"CSV Error", MB_ICONERROR);
            return;
        }
        active_sheet_ = sheet;
        anchor_ = active_ = {0, 0};
        scroll_row_ = 0;
        scroll_col_ = 0;
        dirty_ = true;
        status_msg_ = "Imported " + std::to_string(rep.rows_loaded) + " rows x " +
                      std::to_string(rep.cols_loaded) + " cols into '" + sheet + "'" +
                      (rep.neutralized_injections > 0
                           ? (" (neutralized " + std::to_string(rep.neutralized_injections) + " formula injections)")
                           : "");
        sync_formula_bar();
        update_title();
    }

    void import_csv_interactive() {
        auto p = aegis::gui::open_file_dialog(
            hwnd_, L"Import CSV File (Safe Parser)",
            L"CSV Files (*.csv)\0*.csv\0All Files (*.*)\0*.*\0");
        if (p) import_csv_path(*p);
    }

    void export_csv_interactive() {
        auto p = aegis::gui::save_file_dialog(
            hwnd_, L"Export Active Sheet to CSV",
            L"CSV Files (*.csv)\0*.csv\0All Files (*.*)\0*.*\0", L"csv");
        if (!p) return;
        std::string csv;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            csv = aegis::security::export_csv_safe(wb_, active_sheet_, true, false);
        }
        std::ofstream ofs(std::filesystem::path(utf8_to_wide(*p)), std::ios::binary | std::ios::trunc);
        if (!ofs) {
            status_msg_ = "Failed to export CSV";
            return;
        }
        ofs.write(csv.data(), static_cast<std::streamsize>(csv.size()));
        status_msg_ = "Exported '" + active_sheet_ + "' to " + *p;
    }

    void load_wasm_interactive() {
        auto p = aegis::gui::open_file_dialog(
            hwnd_, L"Load Sandboxed WebAssembly (.wasm) UDF Module",
            L"WebAssembly Modules (*.wasm)\0*.wasm\0All Files (*.*)\0*.*\0");
        if (!p) return;
        std::filesystem::path fp(utf8_to_wide(*p));
        std::ifstream ifs(fp, std::ios::binary | std::ios::ate);
        if (!ifs) {
            status_msg_ = "Failed to read .wasm file";
            return;
        }
        auto sz = ifs.tellg();
        std::vector<uint8_t> bytes(static_cast<size_t>(std::max<std::streamoff>(0, sz)));
        ifs.seekg(0);
        if (!bytes.empty()) ifs.read(reinterpret_cast<char*>(bytes.data()), sz);

        std::string mod_name = wide_to_utf8(fp.stem().wstring());
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wasm_.register_module(mod_name, bytes, err)) {
            status_msg_ = "WASM blocked: " + err;
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"WASM Security Sandbox", MB_ICONWARNING);
            return;
        }
        status_msg_ = "Registered sandboxed WASM module '" + mod_name + "' (use =WASM(\"" + mod_name + "\", \"fn\", ...))";
    }

    // ------------------------------------------------------------------------
    // Editing, Selection, Clipboard, Undo/Redo
    // ------------------------------------------------------------------------
    std::pair<aegis::CellCoord, aegis::CellCoord> selection_bounds() const noexcept {
        return {
            {std::min(anchor_.row, active_.row), std::min(anchor_.col, active_.col)},
            {std::max(anchor_.row, active_.row), std::max(anchor_.col, active_.col)}
        };
    }

    void commit_formula_bar(int move_row = 0, int move_col = 0) {
        if (!formula_edit_) return;
        int len = GetWindowTextLengthW(formula_edit_);
        std::wstring w(static_cast<size_t>(len + 1), L'\0');
        GetWindowTextW(formula_edit_, w.data(), len + 1);
        w.resize(static_cast<size_t>(len));
        std::string input = wide_to_utf8(w);

        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            auto er = wb_.set_cell(active_sheet_, active_, input, "human", "human");
            if (!er.ok) {
                status_msg_ = "Rejected (" + std::string(aegis::to_string(er.value.error())) + "): " + er.error;
                if (!smoke_test_) MessageBeep(MB_ICONWARNING);
                sync_formula_bar();
                return;
            }
            dirty_ = true;
            status_msg_ = "Updated " + active_sheet_ + "!" + active_.to_a1() +
                          " -> " + er.value.to_display_string(true);
        }
        move_selection(move_row, move_col, false);
        update_title();
    }

    void move_selection(int dr, int dc, bool extend_sel) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint64_t max_r = sh ? std::max<uint64_t>(sh->max_row + 100, 1000) : 1000;
        uint32_t max_c = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;

        int64_t nr = static_cast<int64_t>(active_.row) + dr;
        int64_t nc = static_cast<int64_t>(active_.col) + dc;
        if (nr < 0) nr = 0;
        if (nc < 0) nc = 0;
        if (static_cast<uint64_t>(nr) >= max_r) nr = static_cast<int64_t>(max_r - 1);
        if (static_cast<uint32_t>(nc) >= max_c) nc = static_cast<int64_t>(max_c - 1);

        active_ = {static_cast<uint64_t>(nr), static_cast<uint32_t>(nc)};
        if (!extend_sel) anchor_ = active_;

        uint64_t vis_r = std::max<uint64_t>(1, last_vis_rows_);
        if (active_.row < scroll_row_) scroll_row_ = active_.row;
        if (active_.row >= scroll_row_ + vis_r) scroll_row_ = active_.row - vis_r + 1;
        if (active_.col < scroll_col_) scroll_col_ = active_.col;
        if (active_.col >= scroll_col_ + std::max<uint32_t>(1, last_vis_cols_ - 1)) {
            scroll_col_ = active_.col - std::max<uint32_t>(1, last_vis_cols_ - 1) + 1;
        }
        sync_formula_bar();
    }

    void copy_selection() {
        auto [s, e] = selection_bounds();
        if ((e.row - s.row + 1) * (e.col - s.col + 1) > 10'000) {
            status_msg_ = "Selection too large to copy (>10,000 cells)";
            return;
        }
        std::ostringstream oss;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            for (uint64_t r = s.row; r <= e.row; ++r) {
                if (r > s.row) oss << "\r\n";
                for (uint32_t c = s.col; c <= e.col; ++c) {
                    if (c > s.col) oss << '\t';
                    const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
                    if (sh && c < sh->columns.size()) {
                        const auto& col = sh->columns[c];
                        if (col.schema.encrypted && !wb_.is_key_unlocked(col.schema.key_id)) {
                            oss << "****";
                        } else if (auto f = col.get_formula(r)) {
                            oss << *f;
                        } else {
                            oss << wb_.get_display_value(active_sheet_, {r, c}, false);
                        }
                    }
                }
            }
        }
        aegis::gui::clipboard_set_text(hwnd_, oss.str());
        status_msg_ = "Copied " + s.to_a1() + ":" + e.to_a1() + " to clipboard";
    }

    void clear_selection() {
        auto [s, e] = selection_bounds();
        if ((e.row - s.row + 1) * (e.col - s.col + 1) > 5'000) {
            status_msg_ = "Clear selection guarded above 5,000 cells";
            return;
        }
        std::vector<std::pair<aegis::CellCoord, std::string>> edits;
        for (uint64_t r = s.row; r <= e.row; ++r) {
            for (uint32_t c = s.col; c <= e.col; ++c) {
                edits.emplace_back(aegis::CellCoord{r, c}, "");
            }
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto er = wb_.set_cells_batch(active_sheet_, edits, "human", "Clear " + s.to_a1() + ":" + e.to_a1());
        if (!er.ok) {
            status_msg_ = "Clear failed: " + er.error;
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "Cleared " + s.to_a1() + ":" + e.to_a1();
    }

    void cut_selection() {
        copy_selection();
        clear_selection();
    }

    void paste_clipboard() {
        auto txt = aegis::gui::clipboard_get_text(hwnd_);
        if (!txt || txt->empty()) return;

        std::vector<std::pair<aegis::CellCoord, std::string>> edits;
        std::istringstream lines(*txt);
        std::string line;
        uint64_t r_off = 0;
        while (std::getline(lines, line)) {
            if (!line.empty() && line.back() == '\r') line.pop_back();
            std::istringstream cols(line);
            std::string cell;
            uint32_t c_off = 0;
            while (std::getline(cols, cell, '\t')) {
                edits.emplace_back(aegis::CellCoord{active_.row + r_off, active_.col + c_off}, cell);
                ++c_off;
            }
            if (!line.empty() && line.back() == '\t') {
                edits.emplace_back(aegis::CellCoord{active_.row + r_off, active_.col + c_off}, "");
            }
            ++r_off;
        }
        if (edits.empty()) return;

        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto er = wb_.set_cells_batch(active_sheet_, edits, "human", "Paste TSV at " + active_.to_a1());
        if (!er.ok) {
            status_msg_ = "Paste rejected: " + er.error;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(er.error).c_str(), L"Paste Validation Error", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "Pasted " + std::to_string(edits.size()) + " cell(s) at " + active_.to_a1();
    }

    void do_undo() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (wb_.undo("human")) {
            dirty_ = true;
            sync_formula_bar();
            update_title();
            status_msg_ = "Undo applied";
        } else {
            status_msg_ = "Nothing to undo";
        }
    }

    void do_redo() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (wb_.redo("human")) {
            dirty_ = true;
            sync_formula_bar();
            update_title();
            status_msg_ = "Redo applied";
        } else {
            status_msg_ = "Nothing to redo";
        }
    }

    void find_dialog() {
        auto q = aegis::gui::prompt_text_dialog(hwnd_, L"Find in Sheet", L"Search text or number:", last_find_, false);
        if (!q || q->empty()) return;
        last_find_ = *q;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto hits = wb_.find_cells(active_sheet_, *q, false, 200);
        if (hits.empty()) {
            status_msg_ = "No matches found for '" + *q + "'";
            return;
        }
        // Pick first match strictly after active_, wrapping around
        aegis::CellCoord target = hits.front();
        for (const auto& h : hits) {
            if (h > active_) { target = h; break; }
        }
        anchor_ = active_ = target;
        move_selection(0, 0, false);
        status_msg_ = "Found '" + *q + "' at " + target.to_a1() + " (" + std::to_string(hits.size()) + " match(es))";
    }

    void goto_dialog() {
        auto dest = aegis::gui::prompt_text_dialog(hwnd_, L"Go To Cell or Row", L"Enter A1 coordinate (e.g. E500000) or row number:", active_.to_a1(), false);
        if (!dest || aegis::trim_sv(*dest).empty()) return;
        std::string_view sv = aegis::trim_sv(*dest);
        if (auto coord = aegis::CellCoord::from_a1(sv)) {
            anchor_ = active_ = *coord;
            move_selection(0, 0, false);
            status_msg_ = "Jumped to " + coord->to_a1();
            return;
        }
        try {
            uint64_t r1 = std::stoull(std::string(sv));
            if (r1 >= 1) {
                anchor_ = active_ = {r1 - 1, active_.col};
                move_selection(0, 0, false);
                status_msg_ = "Jumped to row " + std::to_string(r1);
            }
        } catch (...) {
            status_msg_ = "Invalid Go To target";
        }
    }

    // ------------------------------------------------------------------------
    // Sheet, Column Schema, Row & Security Operations
    // ------------------------------------------------------------------------
    void add_sheet_dialog() {
        auto name = aegis::gui::prompt_text_dialog(hwnd_, L"Add Sheet", L"New sheet name:", "", false);
        if (!name || aegis::trim_sv(*name).empty()) return;
        std::string sname(aegis::trim_sv(*name));
        std::vector<aegis::ColumnSchema> cols;
        for (uint32_t c = 0; c < 8; ++c) {
            std::string lbl = aegis::CellCoord{0, c}.to_a1();
            lbl.pop_back();
            cols.push_back(aegis::ColumnSchema{lbl, aegis::StrongType::Any, {}, false, "", 132});
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.create_sheet(sname, std::move(cols))) {
            MessageBoxW(hwnd_, L"Sheet name already exists or is invalid.", L"Add Sheet", MB_ICONWARNING);
            return;
        }
        active_sheet_ = sname;
        anchor_ = active_ = {0, 0};
        scroll_row_ = 0;
        scroll_col_ = 0;
        dirty_ = true;
        sync_formula_bar();
        update_title();
    }

    void rename_sheet_dialog() {
        auto name = aegis::gui::prompt_text_dialog(hwnd_, L"Rename Sheet", L"New name for '" + utf8_to_wide(active_sheet_) + L"':", active_sheet_, false);
        if (!name || aegis::trim_sv(*name).empty()) return;
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.rename_sheet(active_sheet_, std::string(aegis::trim_sv(*name)), err)) {
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Rename Sheet", MB_ICONWARNING);
            return;
        }
        active_sheet_ = std::string(aegis::trim_sv(*name));
        dirty_ = true;
        update_title();
    }

    void delete_current_sheet() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.delete_sheet(active_sheet_, err)) {
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Delete Sheet", MB_ICONWARNING);
            return;
        }
        active_sheet_ = wb_.sheet_names().front();
        anchor_ = active_ = {0, 0};
        scroll_row_ = 0;
        scroll_col_ = 0;
        dirty_ = true;
        sync_formula_bar();
        update_title();
    }

    void add_column_dialog() {
        aegis::ColumnSchema def{"NewCol", aegis::StrongType::Any, {}, false, "", 132};
        auto dlg = aegis::gui::column_schema_dialog(hwnd_, def, true);
        if (!dlg.accepted) return;

        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        uint32_t new_idx = 0;
        if (const auto* sh = wb_.get_sheet(active_sheet_)) {
            new_idx = static_cast<uint32_t>(sh->columns.size());
        }
        aegis::ColumnSchema add_schema = dlg.schema;
        add_schema.encrypted = false;
        add_schema.key_id.clear();
        if (!wb_.add_column(active_sheet_, std::move(add_schema), err)) {
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Add Column", MB_ICONERROR);
            return;
        }
        if (dlg.schema.encrypted) {
            if (!keystore_.encrypt_existing_column(wb_, active_sheet_, new_idx, dlg.schema.key_id, dlg.passphrase, err)) {
                MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Column Encryption", MB_ICONWARNING);
            }
        }
        dirty_ = true;
        update_title();
    }

    void edit_column_schema_dialog(uint32_t col_idx) {
        aegis::ColumnSchema cur;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            const auto* sh = wb_.get_sheet(active_sheet_);
            if (!sh || col_idx >= sh->columns.size()) return;
            cur = sh->columns[col_idx].schema;
        }
        auto dlg = aegis::gui::column_schema_dialog(hwnd_, cur, false);
        if (!dlg.accepted) return;

        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        // Preserve existing column width & encryption state while updating type/unit/name first
        aegis::ColumnSchema next = dlg.schema;
        next.width_px = cur.width_px;
        next.encrypted = cur.encrypted;
        next.key_id = cur.key_id;

        if (!wb_.update_column_schema(active_sheet_, col_idx, next, err)) {
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Schema Validation Failed", MB_ICONWARNING);
            return;
        }
        if (dlg.encryption_changed) {
            if (dlg.schema.encrypted) {
                if (!keystore_.encrypt_existing_column(wb_, active_sheet_, col_idx, dlg.schema.key_id, dlg.passphrase, err)) {
                    MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Encryption Failed", MB_ICONWARNING);
                    return;
                }
            } else {
                if (!keystore_.decrypt_column_to_plaintext(wb_, active_sheet_, col_idx, err)) {
                    MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Decryption Failed", MB_ICONWARNING);
                    return;
                }
            }
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "Updated column schema '" + next.name + "'";
    }

    void unlock_key_dialog() {
        std::string target_key;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            const auto* sh = wb_.get_sheet(active_sheet_);
            if (sh && active_.col < sh->columns.size() && sh->columns[active_.col].schema.encrypted) {
                target_key = sh->columns[active_.col].schema.key_id;
            }
            if (target_key.empty() && !keystore_.all_key_metadata().empty()) {
                target_key = keystore_.all_key_metadata().begin()->first;
            }
        }
        if (target_key.empty()) {
            status_msg_ = "No encrypted columns/keys present in this workbook";
            return;
        }

        auto pass = aegis::gui::prompt_text_dialog(
            hwnd_,
            L"Unlock Encrypted Column Key",
            L"Passphrase for key '" + utf8_to_wide(target_key) + L"':",
            "",
            true);
        if (!pass) return;

        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        bool ok = false;
        if (keystore_.has_metadata(target_key)) {
            ok = keystore_.unlock_with_passphrase_verified(target_key, *pass);
        } else if (target_key == "hr-key") {
            ok = keystore_.unlock_with_passphrase("hr-key", *pass, kDemoSalt, 10000);
        }
        if (!ok) {
            status_msg_ = "Incorrect passphrase for '" + target_key + "'";
            MessageBoxW(hwnd_, L"Incorrect passphrase (AES-GCM tag verification failed).", L"Unlock Failed", MB_ICONERROR);
            return;
        }
        sync_formula_bar();
        status_msg_ = "Unlocked key '" + target_key + "' (Human view decrypted; AI MCP remains redacted)";
    }

    void lock_all_keys() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        keystore_.lock_all();
        wb_.clear_undo_history();
        sync_formula_bar();
        status_msg_ = "Locked all AES-256-GCM keys and scrubbed key memory";
    }

    void insert_row_above() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.insert_row(active_sheet_, active_.row, err)) {
            status_msg_ = "Insert row failed: " + err;
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "Inserted row at " + std::to_string(active_.row + 1);
    }

    void delete_current_row() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.delete_row(active_sheet_, active_.row, err)) {
            status_msg_ = "Delete row failed: " + err;
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "Deleted row " + std::to_string(active_.row + 1);
    }

    void sort_current_col(bool asc) {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.sort_sheet_by_column(active_sheet_, active_.col, asc, err)) {
            status_msg_ = "Sort blocked: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"Sort", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = std::string("Sorted sheet ") + (asc ? "ascending" : "descending");
    }

    // ------------------------------------------------------------------------
    // Samples / Showcase Actions (under Samples menu)
    // ------------------------------------------------------------------------
    void load_showcase_workbook() {
        if (!maybe_prompt_save()) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        keystore_.lock_all();
        keystore_.clear_all_metadata();
        wb_ = aegis::create_demo_workbook();
        keystore_.create_key_with_passphrase("hr-key", kDemoPass, 10000);
        keystore_.attach_to_workbook(wb_);
        keystore_.encrypt_cell(wb_, "Employees", 3, 0, "58000000");
        keystore_.encrypt_cell(wb_, "Employees", 3, 1, "64000000");
        keystore_.lock_all();
        wasm_.attach_to_workbook(wb_);
        active_sheet_ = "Sales";
        anchor_ = active_ = {0, 4};
        scroll_row_ = 0;
        scroll_col_ = 0;
        current_file_path_.clear();
        dirty_ = false;
        run_sql_query_locked();
        sync_formula_bar();
        update_title();
        status_msg_ = "Loaded Showcase (Employees!Salary locked with passphrase '" + std::string(kDemoPass) + "')";
    }

    void load_2m_rows() {
        using clock = std::chrono::steady_clock;
        auto t0 = clock::now();
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            constexpr uint64_t N = 2'000'000;
            wb_.create_or_replace_sheet("BigData_2M", {
                {"Metric", aegis::StrongType::Double, aegis::Unit::parse("KRW").value(), false, "", 140},
                {"Total", aegis::StrongType::Double, aegis::Unit::parse("KRW").value(), false, "", 160},
                {"Avg", aegis::StrongType::Double, aegis::Unit::parse("KRW").value(), false, "", 140},
                {"Min", aegis::StrongType::Double, aegis::Unit::parse("KRW").value(), false, "", 120},
                {"Max", aegis::StrongType::Double, aegis::Unit::parse("KRW").value(), false, "", 120}
            });
            std::vector<double> vals(N);
            for (uint64_t i = 0; i < N; ++i) vals[static_cast<size_t>(i)] = static_cast<double>((i % 1000) + 1) * 1.5;
            wb_.bulk_load_doubles("BigData_2M", 0, 0, vals);
            wb_.set_cell("BigData_2M", {0, 1}, "=SUM(A1:A2000000)", "human", "human", "2M SIMD SUM");
            wb_.set_cell("BigData_2M", {0, 2}, "=AVERAGE(A1:A2000000)", "human", "human", "2M SIMD AVG");
            wb_.set_cell("BigData_2M", {0, 3}, "=MIN(A1:A2000000)", "human", "human", "2M SIMD MIN");
            wb_.set_cell("BigData_2M", {0, 4}, "=MAX(A1:A2000000)", "human", "human", "2M SIMD MAX");
            active_sheet_ = "BigData_2M";
            anchor_ = active_ = {0, 1};
            scroll_row_ = 0;
            scroll_col_ = 0;
            dirty_ = true;
            sync_formula_bar();
            update_title();
        }
        double ms = std::chrono::duration<double, std::milli>(clock::now() - t0).count();
        char msg[128]{};
        std::snprintf(msg, sizeof(msg), "Generated 2,000,000 rows + AVX2 aggregations in %.1f ms", ms);
        status_msg_ = msg;
    }

    void simulate_ai_patch() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.get_sheet("Sales")) {
            status_msg_ = "Load Showcase Workbook first (or connect an external AI via MCP)";
            return;
        }
        auto prop = gk_.propose_batch_patch(
            make_agent_token(), "", "Sample AI proposal: update Sales Qty",
            {{"Sales", {0, 2}, "180"}, {"Sales", {2, 2}, "250"}});
        if (prop.ok) {
            inspector_open_ = true;
            tab_ = InspectorTab::AiDiff;
            layout_child_controls();
            status_msg_ = "Staged '" + prop.branch_name + "' (" +
                          std::to_string(prop.diff.cascaded_changes.size()) + " cascaded formula impacts)";
        } else {
            status_msg_ = "AI patch blocked: " + prop.error;
        }
    }

    void run_sql_query() {
        if (sql_edit_) {
            int len = GetWindowTextLengthW(sql_edit_);
            std::wstring w(static_cast<size_t>(len + 1), L'\0');
            GetWindowTextW(sql_edit_, w.data(), len + 1);
            w.resize(static_cast<size_t>(len));
            sql_query_ = wide_to_utf8(w);
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        run_sql_query_locked();
    }

    void run_sql_query_locked() {
        sql_result_ = aegis::SqlEngine::execute(wb_, sql_query_);
        status_msg_ = sql_result_.ok
            ? ("SQL returned " + std::to_string(sql_result_.rows.size()) + " row(s)")
            : ("SQL error: " + sql_result_.error);
    }

    void materialize_sql() {
        run_sql_query();
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        sql_result_ = aegis::SqlEngine::materialize_query_sheet(wb_, "SqlView", sql_query_);
        if (sql_result_.ok) {
            active_sheet_ = "SqlView";
            anchor_ = active_ = {0, 0};
            scroll_row_ = 0;
            scroll_col_ = 0;
            dirty_ = true;
            sync_formula_bar();
            update_title();
            status_msg_ = "Materialized SQL result into sheet 'SqlView'";
        }
    }

    void toggle_pipe_server() {
        if (pipe_server_.is_running()) {
            pipe_server_.stop();
            status_msg_ = "Stopped Named Pipe MCP server";
        } else {
            std::string err;
            if (pipe_server_.start("AegisSheet_Live", err)) {
                status_msg_ = "MCP Pipe active: " + pipe_server_.full_pipe_path() + " (Current-User DACL)";
            } else {
                status_msg_ = "Pipe error: " + err;
            }
        }
    }

    void copy_mcp_config_json() {
        wchar_t exe_buf[MAX_PATH]{};
        GetModuleFileNameW(nullptr, exe_buf, MAX_PATH);
        std::filesystem::path p(exe_buf);
        std::string srv = wide_to_utf8((p.parent_path() / L"aegis_mcp_server.exe").wstring());

        aegis::mcp::JsonValue root = aegis::mcp::JsonValue::object();
        aegis::mcp::JsonValue servers = aegis::mcp::JsonValue::object();
        aegis::mcp::JsonValue entry = aegis::mcp::JsonValue::object();
        entry["command"] = srv;
        aegis::mcp::JsonArray args;
        args.emplace_back("--stdio");
        if (!current_file_path_.empty()) {
            args.emplace_back("--file");
            args.emplace_back(current_file_path_);
        } else {
            args.emplace_back("--demo");
        }
        args.emplace_back("--max-cells");
        args.emplace_back("50");
        args.emplace_back("--allow-wasm");
        entry["args"] = std::move(args);
        servers["aegissheet"] = std::move(entry);
        root["mcpServers"] = std::move(servers);
        aegis::gui::clipboard_set_text(hwnd_, root.dump(2));
        status_msg_ = "Copied Antigravity MCP server JSON configuration to clipboard";
    }

    void set_inspector(bool open, InspectorTab t) {
        inspector_open_ = open;
        tab_ = t;
        layout_child_controls();
    }

    // ------------------------------------------------------------------------
    // Direct2D Rendering
    // ------------------------------------------------------------------------
    HRESULT render() {
        if (!ensure_device_resources()) return E_FAIL;

        auto t0 = std::chrono::steady_clock::now();
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        hits_.clear();
        col_borders_.clear();
        col_headers_.clear();

        const D2D1_SIZE_F sz = rt_->GetSize();
        const float W = sz.width;
        const float H = sz.height;
        constexpr float TOOLBAR_H = 42.0f;
        constexpr float FORMULA_H = 32.0f;
        constexpr float STATUS_H = 26.0f;
        constexpr float SHEET_TAB_H = 28.0f;
        constexpr float SB_SIZE = 14.0f;
        constexpr float ROW_HDR_W = 64.0f;
        constexpr float COL_HDR_H = 32.0f;
        constexpr float ROW_H = 25.0f;

        const float split_x = inspector_open_ ? std::max(460.0f, W * 0.62f) : W;
        const float grid_top = TOOLBAR_H + FORMULA_H;
        const float grid_bottom = H - STATUS_H - SHEET_TAB_H - SB_SIZE;
        const float grid_right = split_x - SB_SIZE;

        rt_->BeginDraw();
        rt_->Clear(D2D1::ColorF(0x0F172A));

        auto draw_txt = [&](const std::wstring& w, D2D1_RECT_F rc, ID2D1SolidColorBrush* br, IDWriteTextFormat* fmt = nullptr) {
            rt_->DrawText(w.c_str(), static_cast<UINT32>(w.size()), fmt ? fmt : txt_ui_, rc, br);
        };
        auto draw_btn = [&](int id, float x, float y, float bw, float bh, const std::wstring& label, ID2D1SolidColorBrush* fill) {
            D2D1_RECT_F rc = D2D1::RectF(x, y, x + bw, y + bh);
            rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 4.0f, 4.0f), fill);
            rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 4.0f, 4.0f), br_grid_line_, 1.0f);
            draw_txt(label, D2D1::RectF(x + 7.0f, y + 4.0f, x + bw - 5.0f, y + bh - 2.0f), br_text_, txt_small_);
            hits_.push_back({rc, id});
        };

        // 1. Toolbar
        rt_->FillRectangle(D2D1::RectF(0, 0, W, TOOLBAR_H), br_panel_);
        float bx = 8.0f;
        auto add_tb = [&](int id, float bw, const std::wstring& lbl, ID2D1SolidColorBrush* fill) {
            if (bx + bw < W - 4.0f) {
                draw_btn(id, bx, 7.0f, bw, 27.0f, lbl, fill);
                bx += bw + 6.0f;
            }
        };
        add_tb(HIT_BTN_NEW, 48, L"New", br_btn_);
        add_tb(HIT_BTN_OPEN, 54, L"Open", br_btn_);
        add_tb(HIT_BTN_SAVE, 52, L"Save", dirty_ ? br_accent_ : br_btn_);
        add_tb(HIT_BTN_CSV, 82, L"Import CSV", br_btn_);
        add_tb(HIT_BTN_ADD_COL, 56, L"+ Col", br_btn_);
        add_tb(HIT_BTN_SCHEMA, 66, L"Schema", br_btn_);
        bool any_unlocked = !keystore_.all_key_metadata().empty() &&
                            keystore_.is_unlocked(keystore_.all_key_metadata().begin()->first);
        add_tb(HIT_BTN_LOCK_TOGGLE, 92, any_unlocked ? L"Lock Keys" : L"Unlock Key",
               any_unlocked ? br_amber_ : br_btn_);
        add_tb(HIT_BTN_UNDO, 52, L"Undo", wb_.can_undo() ? br_btn_ : br_input_);
        add_tb(HIT_BTN_REDO, 52, L"Redo", wb_.can_redo() ? br_btn_ : br_input_);
        add_tb(HIT_BTN_FIND, 48, L"Find", br_btn_);
        add_tb(HIT_BTN_PIPE, 84, pipe_server_.is_running() ? L"MCP: ON" : L"MCP Pipe",
               pipe_server_.is_running() ? br_green_ : br_btn_);
        add_tb(HIT_BTN_INSP_TOGGLE, 78, inspector_open_ ? L"Hide Insp" : L"Inspector", br_btn_);

        // 2. Formula Bar Background (native EDIT sits at x=146..split_x-14)
        rt_->FillRectangle(D2D1::RectF(0, TOOLBAR_H, W, TOOLBAR_H + FORMULA_H), br_header_);
        std::string coord_lbl = active_sheet_ + "!" + active_.to_a1();
        draw_txt(utf8_to_wide(coord_lbl), D2D1::RectF(10, TOOLBAR_H + 6, 140, TOOLBAR_H + 26), br_sel_border_, txt_bold_);
        D2D1_RECT_F fbox = D2D1::RectF(142, TOOLBAR_H + 3, split_x - 10, TOOLBAR_H + FORMULA_H - 3);
        rt_->FillRoundedRectangle(D2D1::RoundedRect(fbox, 3, 3), br_input_);
        rt_->DrawRoundedRectangle(D2D1::RoundedRect(fbox, 3, 3), br_grid_line_, 1.0f);

        // 3. Virtualized Grid
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint32_t ncols = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;
        uint64_t total_rows = sh ? std::max<uint64_t>(sh->max_row + 50, 1000) : 1000;
        auto [sel_s, sel_e] = selection_bounds();

        grid_rect_ = D2D1::RectF(0, grid_top, grid_right, grid_bottom);
        rt_->PushAxisAlignedClip(grid_rect_, D2D1_ANTIALIAS_MODE_ALIASED);
        rt_->FillRectangle(D2D1::RectF(0, grid_top, grid_right, grid_top + COL_HDR_H), br_header_);

        auto get_col_w = [&](uint32_t c) -> float {
            if (sh && c < sh->columns.size()) return static_cast<float>(sh->columns[c].schema.width_px);
            return 132.0f;
        };

        std::vector<std::pair<uint32_t, std::pair<float, float>>> vis_col_spans;
        float cx = ROW_HDR_W;
        for (uint32_t c = scroll_col_; c < ncols && cx < grid_right; ++c) {
            float cw = get_col_w(c);
            float x1 = cx + cw;
            vis_col_spans.push_back({c, {cx, x1}});
            col_headers_.push_back({c, D2D1::RectF(cx, grid_top, x1 - 4.0f, grid_top + COL_HDR_H)});
            col_borders_.push_back({c, x1});

            std::string hdr = aegis::CellCoord{0, c}.to_a1();
            hdr.pop_back();
            if (sh && c < sh->columns.size()) {
                const auto& sc = sh->columns[c].schema;
                hdr = sc.name + " [" + std::string(aegis::to_string(sc.type));
                std::string u = sc.unit.to_string();
                if (!u.empty()) hdr += "|" + u;
                if (sc.encrypted) hdr += "|ENC";
                hdr += "]";
            }
            bool col_sel = (c >= sel_s.col && c <= sel_e.col);
            if (col_sel) rt_->FillRectangle(D2D1::RectF(cx, grid_top, x1, grid_top + COL_HDR_H), br_sel_);
            draw_txt(utf8_to_wide(hdr), D2D1::RectF(cx + 6, grid_top + 7, x1 - 6, grid_top + COL_HDR_H - 3), br_text_, txt_small_);
            rt_->DrawLine(D2D1::Point2F(x1, grid_top), D2D1::Point2F(x1, grid_bottom), br_grid_line_, 1.0f);
            cx = x1;
        }
        last_vis_cols_ = static_cast<uint32_t>(std::max<size_t>(1, vis_col_spans.size()));

        uint64_t vis_rows = static_cast<uint64_t>(std::max(1.0f, std::ceil((grid_bottom - (grid_top + COL_HDR_H)) / ROW_H)));
        last_vis_rows_ = vis_rows;

        for (uint64_t vr = 0; vr < vis_rows; ++vr) {
            uint64_t r = scroll_row_ + vr;
            if (r >= total_rows) break;
            float y0 = grid_top + COL_HDR_H + static_cast<float>(vr) * ROW_H;
            float y1 = y0 + ROW_H;

            bool row_sel = (r >= sel_s.row && r <= sel_e.row);
            rt_->FillRectangle(D2D1::RectF(0, y0, ROW_HDR_W, y1), row_sel ? br_sel_ : br_header_);
            draw_txt(std::to_wstring(r + 1), D2D1::RectF(6, y0 + 5, ROW_HDR_W - 4, y1 - 2), br_muted_, txt_small_);
            rt_->DrawLine(D2D1::Point2F(0, y1), D2D1::Point2F(grid_right, y1), br_grid_line_, 1.0f);

            for (const auto& [c, span] : vis_col_spans) {
                float x0 = span.first;
                float x1 = span.second;
                if (r >= sel_s.row && r <= sel_e.row && c >= sel_s.col && c <= sel_e.col) {
                    rt_->FillRectangle(D2D1::RectF(x0, y0, x1, y1), br_sel_);
                }
                if (r == active_.row && c == active_.col) {
                    rt_->DrawRectangle(D2D1::RectF(x0 + 1, y0 + 1, x1 - 1, y1 - 1), br_sel_border_, 1.8f);
                }
                if (sh && c < sh->columns.size()) {
                    std::string disp = wb_.get_display_value(active_sheet_, {r, c}, false);
                    if (!disp.empty()) {
                        ID2D1SolidColorBrush* tbr = (!disp.empty() && disp[0] == '#') ? br_red_ : br_text_;
                        draw_txt(utf8_to_wide(disp), D2D1::RectF(x0 + 6, y0 + 4, x1 - 5, y1 - 2), tbr, txt_small_);
                    }
                }
            }
        }
        rt_->DrawLine(D2D1::Point2F(ROW_HDR_W, grid_top), D2D1::Point2F(ROW_HDR_W, grid_bottom), br_grid_line_, 1.2f);
        rt_->PopAxisAlignedClip();

        // 4. Draggable Vertical & Horizontal Virtualized Scrollbars
        vscroll_track_ = D2D1::RectF(grid_right, grid_top + COL_HDR_H, split_x, grid_bottom);
        rt_->FillRectangle(vscroll_track_, br_input_);
        float vsb_h = std::max(1.0f, vscroll_track_.bottom - vscroll_track_.top);
        float vthumb_h = std::max(26.0f, vsb_h * std::min(1.0f, static_cast<float>(vis_rows) / static_cast<float>(total_rows)));
        float vfrac = (total_rows > vis_rows) ? static_cast<float>(scroll_row_) / static_cast<float>(total_rows - vis_rows) : 0.0f;
        float vthumb_y = vscroll_track_.top + vfrac * (vsb_h - vthumb_h);
        vscroll_thumb_ = D2D1::RectF(vscroll_track_.left + 2, vthumb_y, vscroll_track_.right - 2, vthumb_y + vthumb_h);
        rt_->FillRoundedRectangle(D2D1::RoundedRect(vscroll_thumb_, 4, 4), br_muted_);

        hscroll_track_ = D2D1::RectF(ROW_HDR_W, grid_bottom, grid_right, grid_bottom + SB_SIZE);
        rt_->FillRectangle(D2D1::RectF(0, grid_bottom, split_x, grid_bottom + SB_SIZE), br_input_);
        float hsb_w = std::max(1.0f, hscroll_track_.right - hscroll_track_.left);
        float hthumb_w = std::max(30.0f, hsb_w * std::min(1.0f, static_cast<float>(last_vis_cols_) / static_cast<float>(ncols)));
        float hfrac = (ncols > last_vis_cols_) ? static_cast<float>(scroll_col_) / static_cast<float>(ncols - last_vis_cols_) : 0.0f;
        float hthumb_x = hscroll_track_.left + hfrac * (hsb_w - hthumb_w);
        hscroll_thumb_ = D2D1::RectF(hthumb_x, hscroll_track_.top + 2, hthumb_x + hthumb_w, hscroll_track_.bottom - 2);
        rt_->FillRoundedRectangle(D2D1::RoundedRect(hscroll_thumb_, 4, 4), br_muted_);

        // 5. Sheet Tabs Bar
        float tab_top = grid_bottom + SB_SIZE;
        rt_->FillRectangle(D2D1::RectF(0, tab_top, split_x, tab_top + SHEET_TAB_H), br_panel_);
        float sx = 8.0f;
        int s_idx = 0;
        for (const auto& sname : wb_.sheet_names()) {
            float tw = std::max(68.0f, static_cast<float>(sname.size()) * 8.5f + 22.0f);
            bool active = (sname == active_sheet_);
            draw_btn(HIT_SHEET_BASE + s_idx, sx, tab_top + 3, tw, SHEET_TAB_H - 6,
                     utf8_to_wide(sname), active ? br_accent_ : br_btn_);
            sx += tw + 5.0f;
            ++s_idx;
        }
        draw_btn(HIT_SHEET_ADD, sx, tab_top + 3, 28, SHEET_TAB_H - 6, L"+", br_btn_);

        // 6. Collapsible Right Inspector Panel
        if (inspector_open_) {
            rt_->FillRectangle(D2D1::RectF(split_x, TOOLBAR_H, W, H - STATUS_H), br_panel_);
            rt_->DrawLine(D2D1::Point2F(split_x, TOOLBAR_H), D2D1::Point2F(split_x, H - STATUS_H), br_grid_line_, 1.5f);

            float ty = TOOLBAR_H + 4.0f;
            float tw = (W - split_x - 30.0f) / 5.0f;
            draw_btn(HIT_TAB_DAG, split_x + 6, ty, tw, 25, L"DAG", tab_ == InspectorTab::DagAndDebug ? br_accent_ : br_btn_);
            draw_btn(HIT_TAB_HIST, split_x + 10 + tw, ty, tw, 25, L"History", tab_ == InspectorTab::GitHistory ? br_accent_ : br_btn_);
            draw_btn(HIT_TAB_DIFF, split_x + 14 + tw * 2, ty, tw, 25, L"AI Diff", tab_ == InspectorTab::AiDiff ? br_accent_ : br_btn_);
            draw_btn(HIT_TAB_SQL, split_x + 18 + tw * 3, ty, tw, 25, L"SQL", tab_ == InspectorTab::Sql ? br_accent_ : br_btn_);
            draw_btn(HIT_TAB_AUDIT, split_x + 22 + tw * 4, ty, tw, 25, L"Audit", tab_ == InspectorTab::AuditAndMcp ? br_accent_ : br_btn_);

            D2D1_RECT_F insp_body = D2D1::RectF(split_x + 8, ty + 32, W - 8, H - STATUS_H - 6);
            rt_->PushAxisAlignedClip(insp_body, D2D1_ANTIALIAS_MODE_ALIASED);
            render_inspector(insp_body, draw_txt, draw_btn);
            rt_->PopAxisAlignedClip();
        }

        // 7. Bottom Status Bar + Live Selection Stats
        rt_->FillRectangle(D2D1::RectF(0, H - STATUS_H, W, H), br_header_);
        std::string agg_hud;
        uint64_t sel_cells = (sel_e.row - sel_s.row + 1) * (sel_e.col - sel_s.col + 1);
        if (sel_cells > 1 && sel_cells <= 2000 && sh) {
            double sum = 0.0;
            uint64_t ncount = 0;
            for (uint64_t r = sel_s.row; r <= sel_e.row; ++r) {
                for (uint32_t c = sel_s.col; c <= sel_e.col; ++c) {
                    if (c < sh->columns.size() && !sh->columns[c].schema.encrypted) {
                        if (auto d = wb_.get_cell_value(active_sheet_, {r, c}, false).as_double()) {
                            sum += *d;
                            ++ncount;
                        }
                    }
                }
            }
            char buf[128]{};
            if (ncount > 0) {
                std::snprintf(buf, sizeof(buf), " | Count:%llu Sum:%.4g Avg:%.4g",
                              static_cast<unsigned long long>(ncount), sum, sum / static_cast<double>(ncount));
            } else {
                std::snprintf(buf, sizeof(buf), " | Selected:%llu", static_cast<unsigned long long>(sel_cells));
            }
            agg_hud = buf;
        }
        std::string status_line = status_msg_ + agg_hud;
        draw_txt(utf8_to_wide(status_line), D2D1::RectF(10, H - STATUS_H + 5, W - 200, H - 2), br_text_, txt_small_);

        char right_hud[96]{};
        std::snprintf(right_hud, sizeof(right_hud), "Rows:%llu | %.1f ms | %s",
                      static_cast<unsigned long long>(sh ? sh->max_row : 0),
                      last_frame_ms_,
                      aegis::simd::cpu_supports_avx2() ? "AVX2" : "Scalar");
        draw_txt(utf8_to_wide(right_hud), D2D1::RectF(W - 195, H - STATUS_H + 5, W - 8, H - 2), br_muted_, txt_small_);

        HRESULT end_hr = rt_->EndDraw();
        if (end_hr == D2DERR_RECREATE_TARGET) discard_device_resources();
        last_frame_ms_ = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
        return end_hr;
    }

    // ------------------------------------------------------------------------
    // Mouse & Keyboard Handling
    // ------------------------------------------------------------------------
    bool hit_grid_cell(float mx, float my, aegis::CellCoord& out_coord) const {
        if (mx < grid_rect_.left + 64.0f || mx > grid_rect_.right ||
            my < grid_rect_.top + 32.0f || my > grid_rect_.bottom) {
            return false;
        }
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint32_t ncols = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;
        float cx = grid_rect_.left + 64.0f;
        uint32_t hit_c = scroll_col_;
        bool found_c = false;
        for (uint32_t c = scroll_col_; c < ncols; ++c) {
            float cw = (sh && c < sh->columns.size()) ? static_cast<float>(sh->columns[c].schema.width_px) : 132.0f;
            if (mx >= cx && mx < cx + cw) {
                hit_c = c;
                found_c = true;
                break;
            }
            cx += cw;
        }
        if (!found_c) return false;
        uint64_t vr = static_cast<uint64_t>((my - (grid_rect_.top + 32.0f)) / 25.0f);
        out_coord = {scroll_row_ + vr, hit_c};
        return true;
    }

    void on_lbutton_down(float mx, float my) {
        SetFocus(hwnd_);
        // 1. Check column border resize drag
        if (my >= grid_rect_.top && my <= grid_rect_.top + 32.0f) {
            for (const auto& [col_idx, x_border] : col_borders_) {
                if (std::abs(mx - x_border) <= 5.0f) {
                    resizing_col_ = static_cast<int>(col_idx);
                    resize_start_x_ = mx;
                    const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
                    resize_orig_w_ = (sh && col_idx < sh->columns.size()) ? sh->columns[col_idx].schema.width_px : 132;
                    SetCapture(hwnd_);
                    return;
                }
            }
        }

        // 2. Check scrollbar drags
        if (mx >= vscroll_track_.left && mx <= vscroll_track_.right &&
            my >= vscroll_track_.top && my <= vscroll_track_.bottom) {
            dragging_vscroll_ = true;
            SetCapture(hwnd_);
            drag_vscroll_to(my);
            return;
        }
        if (mx >= hscroll_track_.left && mx <= hscroll_track_.right &&
            my >= hscroll_track_.top && my <= hscroll_track_.bottom) {
            dragging_hscroll_ = true;
            SetCapture(hwnd_);
            drag_hscroll_to(mx);
            return;
        }

        // 3. Check clickable buttons/tabs
        for (const auto& h : hits_) {
            if (mx >= h.rect.left && mx <= h.rect.right && my >= h.rect.top && my <= h.rect.bottom) {
                dispatch_hit(h.id);
                return;
            }
        }

        // 4. Click inside grid -> start selection
        aegis::CellCoord hit{};
        if (hit_grid_cell(mx, my, hit)) {
            bool shift = (GetKeyState(VK_SHIFT) < 0);
            active_ = hit;
            if (!shift) anchor_ = hit;
            dragging_sel_ = true;
            SetCapture(hwnd_);
            sync_formula_bar();
        }
    }

    void on_lbutton_dblclk(float mx, float my) {
        for (const auto& ch : col_headers_) {
            if (mx >= ch.second.left && mx <= ch.second.right && my >= ch.second.top && my <= ch.second.bottom) {
                edit_column_schema_dialog(ch.first);
                return;
            }
        }
        aegis::CellCoord hit{};
        if (hit_grid_cell(mx, my, hit)) {
            anchor_ = active_ = hit;
            sync_formula_bar();
            if (formula_edit_) {
                SetFocus(formula_edit_);
                SendMessageW(formula_edit_, EM_SETSEL, 0, -1);
            }
        }
    }

    void on_mouse_move(float mx, float my) {
        if (resizing_col_ >= 0) {
            float dx = mx - resize_start_x_;
            uint32_t nw = static_cast<uint32_t>(std::clamp<int>(static_cast<int>(resize_orig_w_) + static_cast<int>(dx), 52, 600));
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (aegis::Sheet* sh = wb_.get_sheet(active_sheet_); sh && static_cast<size_t>(resizing_col_) < sh->columns.size()) {
                sh->columns[static_cast<size_t>(resizing_col_)].schema.width_px = nw;
                dirty_ = true;
            }
            return;
        }
        if (dragging_vscroll_) { drag_vscroll_to(my); return; }
        if (dragging_hscroll_) { drag_hscroll_to(mx); return; }
        if (dragging_sel_) {
            aegis::CellCoord hit{};
            if (hit_grid_cell(mx, my, hit)) {
                active_ = hit;
                sync_formula_bar();
            }
            return;
        }

        // Update resize cursor when hovering over column divider
        bool on_border = false;
        if (my >= grid_rect_.top && my <= grid_rect_.top + 32.0f) {
            for (const auto& [_, xb] : col_borders_) {
                if (std::abs(mx - xb) <= 5.0f) { on_border = true; break; }
            }
        }
        SetCursor(LoadCursorW(nullptr, MAKEINTRESOURCEW(on_border ? 32644 : 32512)));
    }

    void on_lbutton_up() {
        if (resizing_col_ >= 0 || dragging_vscroll_ || dragging_hscroll_ || dragging_sel_) {
            ReleaseCapture();
        }
        resizing_col_ = -1;
        dragging_vscroll_ = false;
        dragging_hscroll_ = false;
        dragging_sel_ = false;
    }

    void on_rbutton_down(float mx, float my, int screen_x, int screen_y) {
        // Right-click on sheet tab?
        for (const auto& h : hits_) {
            if (h.id >= HIT_SHEET_BASE && mx >= h.rect.left && mx <= h.rect.right && my >= h.rect.top && my <= h.rect.bottom) {
                dispatch_hit(h.id);
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_SHEET_ADD, L"Add Sheet...");
                AppendMenuW(m, MF_STRING, CMD_SHEET_RENAME, L"Rename Sheet...");
                AppendMenuW(m, MF_STRING, CMD_SHEET_DELETE, L"Delete Sheet");
                TrackPopupMenu(m, TPM_RIGHTBUTTON, screen_x, screen_y, 0, hwnd_, nullptr);
                DestroyMenu(m);
                return;
            }
        }

        // Right-click on column header?
        for (const auto& ch : col_headers_) {
            if (mx >= ch.second.left && mx <= ch.second.right && my >= ch.second.top && my <= ch.second.bottom) {
                active_.col = ch.first;
                anchor_.col = ch.first;
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_COL_SCHEMA, L"Column Schema & Encryption...");
                AppendMenuW(m, MF_STRING, CMD_COL_ADD, L"Add New Column...");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_SORT_ASC, L"Sort Ascending (A->Z / 0->9)");
                AppendMenuW(m, MF_STRING, CMD_SORT_DESC, L"Sort Descending");
                TrackPopupMenu(m, TPM_RIGHTBUTTON, screen_x, screen_y, 0, hwnd_, nullptr);
                DestroyMenu(m);
                return;
            }
        }

        aegis::CellCoord hit{};
        if (hit_grid_cell(mx, my, hit)) {
            auto [s, e] = selection_bounds();
            if (hit.row < s.row || hit.row > e.row || hit.col < s.col || hit.col > e.col) {
                anchor_ = active_ = hit;
                sync_formula_bar();
            }
            HMENU m = CreatePopupMenu();
            AppendMenuW(m, MF_STRING, CMD_EDIT_CUT, L"Cut\tCtrl+X");
            AppendMenuW(m, MF_STRING, CMD_EDIT_COPY, L"Copy\tCtrl+C");
            AppendMenuW(m, MF_STRING, CMD_EDIT_PASTE, L"Paste\tCtrl+V");
            AppendMenuW(m, MF_STRING, CMD_EDIT_CLEAR, L"Clear\tDel");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_ROW_INSERT, L"Insert Row Above");
            AppendMenuW(m, MF_STRING, CMD_ROW_DELETE, L"Delete Row");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_COL_SCHEMA, L"Column Schema & Encryption...");
            AppendMenuW(m, MF_STRING, CMD_VIEW_TAB_HISTORY, L"View Cell Git History");
            TrackPopupMenu(m, TPM_RIGHTBUTTON, screen_x, screen_y, 0, hwnd_, nullptr);
            DestroyMenu(m);
        }
    }

    void on_wheel(int delta) {
        if (GetKeyState(VK_SHIFT) < 0) {
            int step = (delta > 0) ? -1 : 1;
            if (step < 0 && scroll_col_ == 0) return;
            scroll_col_ = static_cast<uint32_t>(static_cast<int>(scroll_col_) + step);
            return;
        }
        int step = (delta > 0) ? -5 : 5;
        if (step < 0 && scroll_row_ < static_cast<uint64_t>(-step)) scroll_row_ = 0;
        else scroll_row_ = static_cast<uint64_t>(static_cast<int64_t>(scroll_row_) + step);
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint64_t max_r = sh ? std::max<uint64_t>(sh->max_row + 50, 1000) : 1000;
        if (scroll_row_ >= max_r) scroll_row_ = max_r - 1;
    }

    void on_key_down(WPARAM vk) {
        bool ctrl = (GetKeyState(VK_CONTROL) < 0);
        bool shift = (GetKeyState(VK_SHIFT) < 0);

        if (ctrl) {
            if (vk == 'N') { new_blank_workbook(); return; }
            if (vk == 'O') { open_aegis_interactive(); return; }
            if (vk == 'S') { if (shift) save_as_interactive(); else save_current(); return; }
            if (vk == 'Z') { do_undo(); return; }
            if (vk == 'Y') { do_redo(); return; }
            if (vk == 'C') { copy_selection(); return; }
            if (vk == 'X') { cut_selection(); return; }
            if (vk == 'V') { paste_clipboard(); return; }
            if (vk == 'F') { find_dialog(); return; }
            if (vk == 'G') { goto_dialog(); return; }
        }

        if (vk == VK_DELETE) { clear_selection(); return; }
        if (vk == VK_UP) { move_selection(-1, 0, shift); return; }
        if (vk == VK_DOWN) { move_selection(1, 0, shift); return; }
        if (vk == VK_LEFT) { move_selection(0, -1, shift); return; }
        if (vk == VK_RIGHT) { move_selection(0, 1, shift); return; }
        if (vk == VK_TAB) { move_selection(0, shift ? -1 : 1, false); return; }
        if (vk == VK_PRIOR) { move_selection(-20, 0, shift); return; }
        if (vk == VK_NEXT) { move_selection(20, 0, shift); return; }
        if (vk == VK_HOME) {
            anchor_ = active_ = {0, 0};
            scroll_row_ = 0;
            scroll_col_ = 0;
            sync_formula_bar();
            return;
        }
        if (vk == VK_END) {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            const auto* sh = wb_.get_sheet(active_sheet_);
            uint64_t mr = (sh && sh->max_row > 0) ? sh->max_row - 1 : 0;
            active_ = {mr, active_.col};
            if (!shift) anchor_ = active_;
            move_selection(0, 0, shift);
            return;
        }
        if (vk == VK_F2 || vk == VK_RETURN) {
            if (formula_edit_) {
                SetFocus(formula_edit_);
                int len = GetWindowTextLengthW(formula_edit_);
                SendMessageW(formula_edit_, EM_SETSEL, len, len);
            }
            return;
        }
    }

    void on_char(wchar_t ch) {
        if (ch < 32 || (GetKeyState(VK_CONTROL) < 0)) return;
        if (formula_edit_) {
            std::wstring s(1, ch);
            SetWindowTextW(formula_edit_, s.c_str());
            SetFocus(formula_edit_);
            SendMessageW(formula_edit_, EM_SETSEL, 1, 1);
        }
    }

    void on_command(int id) {
        switch (id) {
            case CMD_FILE_NEW: new_blank_workbook(); break;
            case CMD_FILE_OPEN: open_aegis_interactive(); break;
            case CMD_FILE_SAVE: save_current(); break;
            case CMD_FILE_SAVE_AS: save_as_interactive(); break;
            case CMD_FILE_IMPORT_CSV: import_csv_interactive(); break;
            case CMD_FILE_EXPORT_CSV: export_csv_interactive(); break;
            case CMD_FILE_LOAD_WASM: load_wasm_interactive(); break;
            case CMD_FILE_EXIT: PostMessageW(hwnd_, WM_CLOSE, 0, 0); break;

            case CMD_EDIT_UNDO: do_undo(); break;
            case CMD_EDIT_REDO: do_redo(); break;
            case CMD_EDIT_CUT: cut_selection(); break;
            case CMD_EDIT_COPY: copy_selection(); break;
            case CMD_EDIT_PASTE: paste_clipboard(); break;
            case CMD_EDIT_CLEAR: clear_selection(); break;
            case CMD_EDIT_FIND: find_dialog(); break;
            case CMD_EDIT_GOTO: goto_dialog(); break;

            case CMD_SHEET_ADD: add_sheet_dialog(); break;
            case CMD_SHEET_RENAME: rename_sheet_dialog(); break;
            case CMD_SHEET_DELETE: delete_current_sheet(); break;
            case CMD_COL_ADD: add_column_dialog(); break;
            case CMD_COL_SCHEMA: edit_column_schema_dialog(active_.col); break;
            case CMD_ROW_INSERT: insert_row_above(); break;
            case CMD_ROW_DELETE: delete_current_row(); break;
            case CMD_SORT_ASC: sort_current_col(true); break;
            case CMD_SORT_DESC: sort_current_col(false); break;

            case CMD_SEC_UNLOCK: unlock_key_dialog(); break;
            case CMD_SEC_LOCK_ALL: lock_all_keys(); break;
            case CMD_SEC_VERIFY_AUDIT:
                status_msg_ = gk_.verify_audit_integrity()
                    ? "Audit SHA-256 chain VERIFIED"
                    : "WARNING: Audit chain tamper detected!";
                break;

            case CMD_AI_TOGGLE_PIPE: toggle_pipe_server(); break;
            case CMD_AI_COPY_MCP_CFG: copy_mcp_config_json(); break;
            case CMD_AI_APPROVE: dispatch_hit(HIT_APPROVE_DIFF); break;
            case CMD_AI_REJECT: dispatch_hit(HIT_REJECT_DIFF); break;

            case CMD_VIEW_TOGGLE_INSP: set_inspector(!inspector_open_, tab_); break;
            case CMD_VIEW_TAB_DAG: set_inspector(true, InspectorTab::DagAndDebug); break;
            case CMD_VIEW_TAB_HISTORY: set_inspector(true, InspectorTab::GitHistory); break;
            case CMD_VIEW_TAB_DIFF: set_inspector(true, InspectorTab::AiDiff); break;
            case CMD_VIEW_TAB_SQL: set_inspector(true, InspectorTab::Sql); break;
            case CMD_VIEW_TAB_AUDIT: set_inspector(true, InspectorTab::AuditAndMcp); break;

            case CMD_SAMPLE_SHOWCASE: load_showcase_workbook(); break;
            case CMD_SAMPLE_2M_ROWS: load_2m_rows(); break;
            case CMD_SAMPLE_AI_PATCH: simulate_ai_patch(); break;
            default: break;
        }
    }

    HBRUSH edit_bg_brush() const noexcept { return edit_bg_brush_; }

private:
    HWND hwnd_ = nullptr;
    HWND formula_edit_ = nullptr;
    HWND sql_edit_ = nullptr;
    WNDPROC formula_orig_proc_ = nullptr;
    WNDPROC sql_orig_proc_ = nullptr;
    HBRUSH edit_bg_brush_ = nullptr;
    HFONT edit_font_ = nullptr;
    bool smoke_test_ = false;

    ID2D1Factory* d2d_factory_ = nullptr;
    IDWriteFactory* dw_factory_ = nullptr;
    ID2D1HwndRenderTarget* rt_ = nullptr;
    IDWriteTextFormat* txt_ui_ = nullptr;
    IDWriteTextFormat* txt_small_ = nullptr;
    IDWriteTextFormat* txt_mono_ = nullptr;
    IDWriteTextFormat* txt_bold_ = nullptr;

    ID2D1SolidColorBrush* br_bg_ = nullptr;
    ID2D1SolidColorBrush* br_panel_ = nullptr;
    ID2D1SolidColorBrush* br_header_ = nullptr;
    ID2D1SolidColorBrush* br_grid_line_ = nullptr;
    ID2D1SolidColorBrush* br_sel_ = nullptr;
    ID2D1SolidColorBrush* br_sel_border_ = nullptr;
    ID2D1SolidColorBrush* br_accent_ = nullptr;
    ID2D1SolidColorBrush* br_green_ = nullptr;
    ID2D1SolidColorBrush* br_red_ = nullptr;
    ID2D1SolidColorBrush* br_amber_ = nullptr;
    ID2D1SolidColorBrush* br_text_ = nullptr;
    ID2D1SolidColorBrush* br_muted_ = nullptr;
    ID2D1SolidColorBrush* br_btn_ = nullptr;
    ID2D1SolidColorBrush* br_input_ = nullptr;

    aegis::Workbook wb_;
    aegis::security::CryptoKeyStore keystore_;
    aegis::security::WasmSandbox wasm_;
    aegis::security::SecurityGatekeeper gk_;
    aegis::mcp::McpServer mcp_server_;
    aegis::mcp::NamedPipeMcpServer pipe_server_;

    std::string current_file_path_;
    bool dirty_ = false;
    std::string active_sheet_;
    aegis::CellCoord anchor_{0, 0};
    aegis::CellCoord active_{0, 0};
    uint64_t scroll_row_ = 0;
    uint32_t scroll_col_ = 0;
    uint64_t last_vis_rows_ = 20;
    uint32_t last_vis_cols_ = 6;
    bool inspector_open_ = true;
    InspectorTab tab_ = InspectorTab::DagAndDebug;
    size_t hist_cursor_ = 0;
    std::string last_find_;
    std::string sql_query_ = "SELECT * FROM Sheet1 LIMIT 25";
    aegis::SqlResult sql_result_;
    std::string status_msg_ = "Ready | Double-click column header for Strong Types/Units/AES-256-GCM";
    double last_frame_ms_ = 0.0;

    D2D1_RECT_F grid_rect_{};
    D2D1_RECT_F vscroll_track_{};
    D2D1_RECT_F vscroll_thumb_{};
    D2D1_RECT_F hscroll_track_{};
    D2D1_RECT_F hscroll_thumb_{};
    std::vector<HitZone> hits_;
    std::vector<std::pair<uint32_t, float>> col_borders_;
    std::vector<std::pair<uint32_t, D2D1_RECT_F>> col_headers_;

    bool dragging_sel_ = false;
    bool dragging_vscroll_ = false;
    bool dragging_hscroll_ = false;
    int resizing_col_ = -1;
    float resize_start_x_ = 0.0f;
    uint32_t resize_orig_w_ = 132;

    static LRESULT CALLBACK formula_subclass_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
        auto* app = reinterpret_cast<AegisApp*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (msg == WM_KEYDOWN && app) {
            bool shift = (GetKeyState(VK_SHIFT) < 0);
            if (wParam == VK_RETURN) {
                app->commit_formula_bar(shift ? -1 : 1, 0);
                SetFocus(app->hwnd_);
                InvalidateRect(app->hwnd_, nullptr, FALSE);
                return 0;
            }
            if (wParam == VK_TAB) {
                app->commit_formula_bar(0, shift ? -1 : 1);
                SetFocus(app->hwnd_);
                InvalidateRect(app->hwnd_, nullptr, FALSE);
                return 0;
            }
            if (wParam == VK_ESCAPE) {
                app->sync_formula_bar();
                SetFocus(app->hwnd_);
                InvalidateRect(app->hwnd_, nullptr, FALSE);
                return 0;
            }
        }
        if (msg == WM_CHAR && (wParam == L'\r' || wParam == L'\t' || wParam == 27)) {
            return 0; // suppress system beep
        }
        return CallWindowProcW(app ? app->formula_orig_proc_ : DefWindowProcW, hwnd, msg, wParam, lParam);
    }

    static LRESULT CALLBACK sql_subclass_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
        auto* app = reinterpret_cast<AegisApp*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (msg == WM_KEYDOWN && app && wParam == VK_RETURN) {
            app->run_sql_query();
            InvalidateRect(app->hwnd_, nullptr, FALSE);
            return 0;
        }
        if (msg == WM_CHAR && wParam == L'\r') return 0;
        return CallWindowProcW(app ? app->sql_orig_proc_ : DefWindowProcW, hwnd, msg, wParam, lParam);
    }

    void drag_vscroll_to(float my) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint64_t total = sh ? std::max<uint64_t>(sh->max_row + 50, 1000) : 1000;
        uint64_t max_scroll = (total > last_vis_rows_) ? (total - last_vis_rows_) : 0;
        float h = std::max(1.0f, vscroll_track_.bottom - vscroll_track_.top);
        float frac = std::clamp((my - vscroll_track_.top) / h, 0.0f, 1.0f);
        scroll_row_ = static_cast<uint64_t>(static_cast<double>(frac) * static_cast<double>(max_scroll));
    }

    void drag_hscroll_to(float mx) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint32_t ncols = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;
        uint32_t max_scroll = (ncols > last_vis_cols_) ? (ncols - last_vis_cols_) : 0;
        float w = std::max(1.0f, hscroll_track_.right - hscroll_track_.left);
        float frac = std::clamp((mx - hscroll_track_.left) / w, 0.0f, 1.0f);
        scroll_col_ = static_cast<uint32_t>(frac * static_cast<float>(max_scroll));
    }

    void dispatch_hit(int id) {
        switch (id) {
            case HIT_BTN_NEW: new_blank_workbook(); break;
            case HIT_BTN_OPEN: open_aegis_interactive(); break;
            case HIT_BTN_SAVE: save_current(); break;
            case HIT_BTN_CSV: import_csv_interactive(); break;
            case HIT_BTN_ADD_COL: add_column_dialog(); break;
            case HIT_BTN_SCHEMA: edit_column_schema_dialog(active_.col); break;
            case HIT_BTN_LOCK_TOGGLE: {
                bool any_u = !keystore_.all_key_metadata().empty() &&
                             keystore_.is_unlocked(keystore_.all_key_metadata().begin()->first);
                if (any_u) lock_all_keys();
                else unlock_key_dialog();
                break;
            }
            case HIT_BTN_UNDO: do_undo(); break;
            case HIT_BTN_REDO: do_redo(); break;
            case HIT_BTN_FIND: find_dialog(); break;
            case HIT_BTN_PIPE: toggle_pipe_server(); break;
            case HIT_BTN_INSP_TOGGLE: set_inspector(!inspector_open_, tab_); break;

            case HIT_TAB_DAG: set_inspector(true, InspectorTab::DagAndDebug); break;
            case HIT_TAB_HIST: set_inspector(true, InspectorTab::GitHistory); hist_cursor_ = 0; break;
            case HIT_TAB_DIFF: set_inspector(true, InspectorTab::AiDiff); break;
            case HIT_TAB_SQL: set_inspector(true, InspectorTab::Sql); break;
            case HIT_TAB_AUDIT: set_inspector(true, InspectorTab::AuditAndMcp); break;

            case HIT_APPROVE_DIFF: {
                auto pending = gk_.list_pending_branches();
                if (!pending.empty()) {
                    std::string err;
                    if (gk_.approve_staging_branch("HumanGUI", pending.front().name, err)) {
                        dirty_ = true;
                        sync_formula_bar();
                        update_title();
                        status_msg_ = "Approved & merged " + pending.front().name;
                    } else {
                        status_msg_ = "Approve failed: " + err;
                    }
                }
                break;
            }
            case HIT_REJECT_DIFF: {
                auto pending = gk_.list_pending_branches();
                if (!pending.empty()) {
                    std::string err;
                    gk_.reject_staging_branch("HumanGUI", pending.front().name, "Rejected in GUI", err);
                    status_msg_ = "Rejected " + pending.front().name;
                }
                break;
            }
            case HIT_RUN_SQL: run_sql_query(); break;
            case HIT_MAT_SQL: materialize_sql(); break;
            case HIT_HIST_PREV: ++hist_cursor_; break;
            case HIT_HIST_NEXT: if (hist_cursor_ > 0) --hist_cursor_; break;
            case HIT_HIST_ROLLBACK: {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                auto hist = wb_.versioning().history_for_cell(active_sheet_, active_);
                if (!hist.empty()) {
                    size_t idx = hist.size() - 1 - std::min(hist_cursor_, hist.size() - 1);
                    uint64_t cid = hist[idx].id;
                    std::string err;
                    if (wb_.versioning().rollback_cell(wb_, active_sheet_, active_, cid, "human_rollback", err)) {
                        dirty_ = true;
                        sync_formula_bar();
                        update_title();
                        status_msg_ = "Rolled back " + active_sheet_ + "!" + active_.to_a1() + " to commit #" + std::to_string(cid);
                    } else {
                        status_msg_ = "Rollback failed: " + err;
                    }
                }
                break;
            }
            case HIT_COPY_MCP_CFG: copy_mcp_config_json(); break;
            case HIT_SHEET_ADD: add_sheet_dialog(); break;
            default:
                if (id >= HIT_SHEET_BASE) {
                    auto names = wb_.sheet_names();
                    size_t idx = static_cast<size_t>(id - HIT_SHEET_BASE);
                    if (idx < names.size()) {
                        active_sheet_ = names[idx];
                        anchor_ = active_ = {0, 0};
                        scroll_row_ = 0;
                        scroll_col_ = 0;
                        sync_formula_bar();
                    }
                }
                break;
        }
    }

    template <class DrawTxt, class DrawBtn>
    void render_inspector(D2D1_RECT_F rc, DrawTxt& draw_txt, DrawBtn& draw_btn) {
        float x0 = rc.left + 4.0f;
        float x1 = rc.right - 4.0f;
        float y = rc.top + 4.0f;

        if (tab_ == InspectorTab::DagAndDebug) {
            auto insp = wb_.inspect_dag(active_sheet_, active_, 2);
            draw_txt(L"DAG & Bytecode Trace: " + utf8_to_wide(insp.center.label()),
                     D2D1::RectF(x0, y, x1, y + 20), br_sel_border_, txt_bold_);
            y += 24.0f;

            float g_h = 175.0f;
            D2D1_RECT_F gbox = D2D1::RectF(x0, y, x1, y + g_h);
            rt_->FillRoundedRectangle(D2D1::RoundedRect(gbox, 5, 5), br_input_);
            rt_->DrawRoundedRectangle(D2D1::RoundedRect(gbox, 5, 5), br_grid_line_, 1.0f);

            std::vector<aegis::FullCellKey> upstream, downstream;
            for (const auto& e : insp.edges) {
                if (e.to == insp.center) upstream.push_back(e.from);
                if (e.from == insp.center) downstream.push_back(e.to);
            }
            auto dedup = [](std::vector<aegis::FullCellKey>& v) {
                std::sort(v.begin(), v.end());
                v.erase(std::unique(v.begin(), v.end()), v.end());
                if (v.size() > 4) v.resize(4);
            };
            dedup(upstream);
            dedup(downstream);

            float cx = (x0 + x1) * 0.5f;
            float cy = y + g_h * 0.5f;
            float nw = 90.0f, nh = 24.0f;
            auto draw_node = [&](float nx, float ny, const std::string& lbl, ID2D1SolidColorBrush* border) {
                D2D1_RECT_F nr = D2D1::RectF(nx - nw * 0.5f, ny - nh * 0.5f, nx + nw * 0.5f, ny + nh * 0.5f);
                rt_->FillRoundedRectangle(D2D1::RoundedRect(nr, 4, 4), br_header_);
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(nr, 4, 4), border, 1.5f);
                draw_txt(utf8_to_wide(lbl), D2D1::RectF(nr.left + 5, nr.top + 4, nr.right - 4, nr.bottom - 2), br_text_, txt_small_);
            };

            for (size_t i = 0; i < upstream.size(); ++i) {
                float ny = y + 26.0f + static_cast<float>(i) * 36.0f;
                float nx = x0 + 54.0f;
                rt_->DrawLine(D2D1::Point2F(nx + nw * 0.5f, ny), D2D1::Point2F(cx - nw * 0.5f, cy), br_amber_, 1.4f);
                draw_node(nx, ny, upstream[i].label(), br_amber_);
            }
            for (size_t i = 0; i < downstream.size(); ++i) {
                float ny = y + 26.0f + static_cast<float>(i) * 36.0f;
                float nx = x1 - 54.0f;
                rt_->DrawLine(D2D1::Point2F(cx + nw * 0.5f, cy), D2D1::Point2F(nx - nw * 0.5f, ny), br_green_, 1.4f);
                draw_node(nx, ny, downstream[i].label(), br_green_);
            }
            draw_node(cx, cy, insp.center.label(), insp.has_cycle ? br_red_ : br_sel_border_);

            y += g_h + 10.0f;
            auto dbg = wb_.debug_formula_cell(active_sheet_, active_);
            draw_txt(L"Evaluated Value: " + utf8_to_wide(dbg.value.to_display_string(true)),
                     D2D1::RectF(x0, y, x1, y + 20), br_green_, txt_mono_);
            y += 22.0f;
            if (dbg.trace.empty()) {
                draw_txt(L"(Select a cell containing a '=' formula to step-debug its bytecode VM)",
                         D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
            } else {
                for (const auto& st : dbg.trace) {
                    if (y + 19 > rc.bottom) break;
                    std::string line = "[" + std::to_string(st.pc) + "] " + st.opcode + "  " +
                                       st.detail + " | top=" + st.stack_top;
                    draw_txt(utf8_to_wide(line), D2D1::RectF(x0, y, x1, y + 18), br_text_, txt_mono_);
                    y += 19.0f;
                }
            }
            return;
        }

        if (tab_ == InspectorTab::GitHistory) {
            draw_txt(L"Git Cell History & Time-Travel Rollback: " + utf8_to_wide(active_sheet_ + "!" + active_.to_a1()),
                     D2D1::RectF(x0, y, x1, y + 20), br_sel_border_, txt_bold_);
            y += 26.0f;
            auto hist = wb_.versioning().history_for_cell(active_sheet_, active_);
            if (!hist.empty()) {
                if (hist_cursor_ >= hist.size()) hist_cursor_ = hist.size() - 1;
                draw_btn(HIT_HIST_PREV, x0, y, 76, 26, L"< Older", br_btn_);
                draw_btn(HIT_HIST_NEXT, x0 + 82, y, 76, 26, L"Newer >", br_btn_);
                draw_btn(HIT_HIST_ROLLBACK, x0 + 166, y, 165, 26, L"Rollback Cell to Selected", br_amber_);
                y += 34.0f;

                size_t sel_idx = hist.size() - 1 - hist_cursor_;
                for (size_t i = hist.size(); i > 0; --i) {
                    if (y + 20 > rc.bottom) break;
                    size_t idx = i - 1;
                    const auto& c = hist[idx];
                    bool is_sel = (idx == sel_idx);
                    std::string change_desc;
                    for (const auto& ch : c.changes) {
                        if (ch.sheet == active_sheet_ && ch.coord == active_) {
                            change_desc = ch.before.raw_input + " -> " + ch.after.raw_input;
                            break;
                        }
                    }
                    std::string line = (is_sel ? "> " : "  ") + std::string("#") + std::to_string(c.id) +
                                       " [" + c.hash.substr(0, 8) + "] " + c.author + ": " + change_desc;
                    draw_txt(utf8_to_wide(line), D2D1::RectF(x0, y, x1, y + 18),
                             is_sel ? br_sel_border_ : br_text_, txt_mono_);
                    y += 20.0f;
                }
            } else {
                draw_txt(L"No commit history for this cell yet. Edit cells to build Git history.",
                         D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
                y += 28.0f;
                draw_txt(L"Recent Workbook Commits:", D2D1::RectF(x0, y, x1, y + 20), br_amber_, txt_bold_);
                y += 22.0f;
                const auto& commits = wb_.versioning().commits();
                for (size_t i = commits.size(); i > 0; --i) {
                    if (y + 19 > rc.bottom) break;
                    const auto& c = commits[i - 1];
                    std::string line = "#" + std::to_string(c.id) + " [" + c.hash.substr(0, 8) + "] " +
                                       c.author + ": " + c.message;
                    draw_txt(utf8_to_wide(line), D2D1::RectF(x0, y, x1, y + 18), br_text_, txt_small_);
                    y += 19.0f;
                }
            }
            return;
        }

        if (tab_ == InspectorTab::AiDiff) {
            draw_txt(L"Human-in-the-Loop AI Staging Branches", D2D1::RectF(x0, y, x1, y + 20), br_sel_border_, txt_bold_);
            y += 26.0f;
            auto pending = gk_.list_pending_branches();
            if (pending.empty()) {
                draw_txt(L"No pending AI staging branches.", D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
                y += 22.0f;
                draw_txt(L"Connect an AI agent via MCP (Audit tab) or use Samples -> Simulate AI Proposal.",
                         D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
                return;
            }
            const auto& br = pending.front();
            auto diff = wb_.versioning().diff_branch(wb_, br.name);
            draw_txt(utf8_to_wide("Branch: " + br.name + " (" + br.author + ")"), D2D1::RectF(x0, y, x1, y + 20), br_text_, txt_bold_);
            y += 20.0f;
            draw_txt(utf8_to_wide("Desc: " + br.description), D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
            y += 26.0f;

            draw_btn(HIT_APPROVE_DIFF, x0, y, 134, 27, L"Approve & Merge", br_green_);
            draw_btn(HIT_REJECT_DIFF, x0 + 142, y, 90, 27, L"Reject", br_red_);
            y += 36.0f;

            draw_txt(L"Direct Cell Edits:", D2D1::RectF(x0, y, x1, y + 18), br_amber_, txt_bold_);
            y += 20.0f;
            for (const auto& d : diff.direct_changes) {
                if (y + 18 > rc.bottom) break;
                std::string s = "  " + d.sheet + "!" + d.coord.to_a1() + ": " + d.before.raw_input + " -> " + d.after.raw_input;
                draw_txt(utf8_to_wide(s), D2D1::RectF(x0, y, x1, y + 18), br_text_, txt_mono_);
                y += 19.0f;
            }
            y += 6.0f;
            draw_txt(L"Cascaded Formula Impacts:", D2D1::RectF(x0, y, x1, y + 18), br_sel_border_, txt_bold_);
            y += 20.0f;
            for (const auto& d : diff.cascaded_changes) {
                if (y + 18 > rc.bottom) break;
                std::string s = "  " + d.sheet + "!" + d.coord.to_a1() + ": " +
                                d.before.value.to_display_string(true) + " -> " + d.after.value.to_display_string(true);
                draw_txt(utf8_to_wide(s), D2D1::RectF(x0, y, x1, y + 18), br_green_, txt_mono_);
                y += 19.0f;
            }
            return;
        }

        if (tab_ == InspectorTab::Sql) {
            draw_txt(L"Native Sheet SQL Engine (Press Enter or click Run SQL)", D2D1::RectF(x0, y, x1, y + 20), br_sel_border_, txt_bold_);
            y += 24.0f;
            // Native sql_edit_ sits at y=108..132
            D2D1_RECT_F sbox = D2D1::RectF(x0, y, x1, y + 28);
            rt_->FillRoundedRectangle(D2D1::RoundedRect(sbox, 3, 3), br_input_);
            rt_->DrawRoundedRectangle(D2D1::RoundedRect(sbox, 3, 3), br_grid_line_, 1.0f);
            y += 34.0f;

            draw_btn(HIT_RUN_SQL, x0, y, 86, 26, L"Run SQL", br_accent_);
            draw_btn(HIT_MAT_SQL, x0 + 94, y, 134, 26, L"Materialize Sheet", br_btn_);
            y += 34.0f;

            if (!sql_result_.ok) {
                draw_txt(utf8_to_wide("Error: " + sql_result_.error), D2D1::RectF(x0, y, x1, y + 22), br_red_, txt_small_);
                return;
            }
            if (sql_result_.columns.empty()) {
                draw_txt(L"Example: SELECT * FROM Sheet1 LIMIT 25", D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
                return;
            }
            std::string hdr;
            for (size_t c = 0; c < sql_result_.columns.size(); ++c) {
                if (c > 0) hdr += " | ";
                hdr += sql_result_.columns[c].name;
            }
            draw_txt(utf8_to_wide(hdr), D2D1::RectF(x0, y, x1, y + 18), br_sel_border_, txt_mono_);
            y += 22.0f;
            for (const auto& r : sql_result_.rows) {
                if (y + 18 > rc.bottom) break;
                std::string row_s;
                for (size_t c = 0; c < r.size(); ++c) {
                    if (c > 0) row_s += " | ";
                    row_s += r[c].to_display_string(true);
                }
                draw_txt(utf8_to_wide(row_s), D2D1::RectF(x0, y, x1, y + 18), br_text_, txt_mono_);
                y += 19.0f;
            }
            return;
        }

        // Audit & MCP Tab
        bool ok_chain = gk_.verify_audit_integrity();
        draw_txt(ok_chain ? L"Audit Log SHA-256 Chain: VERIFIED" : L"Audit Log: TAMPER DETECTED!",
                 D2D1::RectF(x0, y, x1, y + 20), ok_chain ? br_green_ : br_red_, txt_bold_);
        y += 24.0f;

        std::string pipe_line = pipe_server_.is_running()
            ? ("Pipe: " + pipe_server_.full_pipe_path() + " [" + pipe_server_.applied_sddl() + "]")
            : "Named Pipe MCP: Stopped (use 'MCP Pipe' button or copy stdio config below)";
        draw_txt(utf8_to_wide(pipe_line), D2D1::RectF(x0, y, x1, y + 18), br_muted_, txt_small_);
        y += 24.0f;
        draw_btn(HIT_COPY_MCP_CFG, x0, y, 190, 26, L"Copy Antigravity MCP Config", br_accent_);
        y += 34.0f;

        auto entries = gk_.audit_entries();
        size_t start = entries.size() > 25 ? entries.size() - 25 : 0;
        for (size_t i = entries.size(); i > start; --i) {
            if (y + 18 > rc.bottom) break;
            const auto& e = entries[i - 1];
            std::string line = "#" + std::to_string(e.seq) + " [" + (e.allowed ? "ALLOW" : "BLOCK") + "] " +
                               e.actor + " " + e.tool + " -> " + e.details;
            draw_txt(utf8_to_wide(line), D2D1::RectF(x0, y, x1, y + 18),
                     e.allowed ? br_text_ : br_red_, txt_small_);
            y += 19.0f;
        }
    }
};

HMENU build_main_menu() {
    HMENU bar = CreateMenu();

    HMENU file_m = CreatePopupMenu();
    AppendMenuW(file_m, MF_STRING, CMD_FILE_NEW, L"&New Blank Workbook\tCtrl+N");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_OPEN, L"&Open (.aegis)...\tCtrl+O");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_SAVE, L"&Save\tCtrl+S");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_SAVE_AS, L"Save &As...\tCtrl+Shift+S");
    AppendMenuW(file_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(file_m, MF_STRING, CMD_FILE_IMPORT_CSV, L"&Import CSV...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_EXPORT_CSV, L"&Export Active Sheet CSV...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_LOAD_WASM, L"Load &WASM UDF (.wasm)...");
    AppendMenuW(file_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(file_m, MF_STRING, CMD_FILE_EXIT, L"E&xit");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(file_m), L"&File");

    HMENU edit_m = CreatePopupMenu();
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_UNDO, L"&Undo\tCtrl+Z");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_REDO, L"&Redo\tCtrl+Y");
    AppendMenuW(edit_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_CUT, L"Cu&t\tCtrl+X");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_COPY, L"&Copy\tCtrl+C");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_PASTE, L"&Paste\tCtrl+V");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_CLEAR, L"C&lear\tDel");
    AppendMenuW(edit_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_FIND, L"&Find...\tCtrl+F");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_GOTO, L"&Go To...\tCtrl+G");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(edit_m), L"&Edit");

    HMENU sheet_m = CreatePopupMenu();
    AppendMenuW(sheet_m, MF_STRING, CMD_SHEET_ADD, L"&Add Sheet...");
    AppendMenuW(sheet_m, MF_STRING, CMD_SHEET_RENAME, L"&Rename Current Sheet...");
    AppendMenuW(sheet_m, MF_STRING, CMD_SHEET_DELETE, L"&Delete Current Sheet");
    AppendMenuW(sheet_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sheet_m, MF_STRING, CMD_COL_ADD, L"Add &Typed Column...");
    AppendMenuW(sheet_m, MF_STRING, CMD_COL_SCHEMA, L"Column &Schema & AES-256 Encryption...");
    AppendMenuW(sheet_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sheet_m, MF_STRING, CMD_ROW_INSERT, L"&Insert Row Above");
    AppendMenuW(sheet_m, MF_STRING, CMD_ROW_DELETE, L"De&lete Current Row");
    AppendMenuW(sheet_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sheet_m, MF_STRING, CMD_SORT_ASC, L"Sort Column &Ascending");
    AppendMenuW(sheet_m, MF_STRING, CMD_SORT_DESC, L"Sort Column &Descending");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(sheet_m), L"&Sheet");

    HMENU sec_m = CreatePopupMenu();
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_UNLOCK, L"&Unlock Encrypted Key...");
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_LOCK_ALL, L"&Lock All Keys");
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_VERIFY_AUDIT, L"&Verify SHA-256 Audit Chain");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(sec_m), L"Se&curity");

    HMENU ai_m = CreatePopupMenu();
    AppendMenuW(ai_m, MF_STRING, CMD_AI_TOGGLE_PIPE, L"Start/Stop &Named Pipe MCP Server");
    AppendMenuW(ai_m, MF_STRING, CMD_AI_COPY_MCP_CFG, L"&Copy Antigravity MCP Config JSON");
    AppendMenuW(ai_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(ai_m, MF_STRING, CMD_AI_APPROVE, L"&Approve Pending AI Branch");
    AppendMenuW(ai_m, MF_STRING, CMD_AI_REJECT, L"&Reject Pending AI Branch");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(ai_m), L"&AI / MCP");

    HMENU view_m = CreatePopupMenu();
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TOGGLE_INSP, L"&Toggle Inspector Panel");
    AppendMenuW(view_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_DAG, L"&DAG & Bytecode Debugger");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_HISTORY, L"&Git History & Rollback");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_DIFF, L"AI &Diff (HITL)");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_SQL, L"&SQL Workbench");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_AUDIT, L"&Audit & MCP");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(view_m), L"&View");

    HMENU samp_m = CreatePopupMenu();
    AppendMenuW(samp_m, MF_STRING, CMD_SAMPLE_SHOWCASE, L"Load &Showcase Workbook (Sales / Logistics / HR)");
    AppendMenuW(samp_m, MF_STRING, CMD_SAMPLE_2M_ROWS, L"Generate &2,000,000-Row SIMD Benchmark Sheet");
    AppendMenuW(samp_m, MF_STRING, CMD_SAMPLE_AI_PATCH, L"Simulate &AI Patch Proposal");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(samp_m), L"S&amples");

    return bar;
}

LRESULT CALLBACK wnd_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    auto* app = reinterpret_cast<AegisApp*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    switch (msg) {
        case WM_CREATE: {
            auto* cs = reinterpret_cast<CREATESTRUCTW*>(lParam);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(cs->lpCreateParams));
            return 0;
        }
        case WM_SIZE:
            if (app) app->resize(LOWORD(lParam), HIWORD(lParam));
            return 0;
        case WM_CTLCOLOREDIT:
            if (app) {
                HDC hdc = reinterpret_cast<HDC>(wParam);
                SetTextColor(hdc, RGB(241, 245, 249));
                SetBkColor(hdc, RGB(11, 18, 32));
                return reinterpret_cast<LRESULT>(app->edit_bg_brush());
            }
            break;
        case WM_PAINT: {
            PAINTSTRUCT ps;
            BeginPaint(hwnd, &ps);
            if (app) app->render();
            EndPaint(hwnd, &ps);
            return 0;
        }
        case WM_COMMAND:
            if (app && HIWORD(wParam) == 0 && lParam == 0) {
                app->on_command(LOWORD(wParam));
                InvalidateRect(hwnd, nullptr, FALSE);
                return 0;
            }
            break;
        case WM_LBUTTONDOWN:
            if (app) {
                app->on_lbutton_down(static_cast<float>(GET_X_LPARAM(lParam)), static_cast<float>(GET_Y_LPARAM(lParam)));
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_LBUTTONDBLCLK:
            if (app) {
                app->on_lbutton_dblclk(static_cast<float>(GET_X_LPARAM(lParam)), static_cast<float>(GET_Y_LPARAM(lParam)));
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_MOUSEMOVE:
            if (app) {
                app->on_mouse_move(static_cast<float>(GET_X_LPARAM(lParam)), static_cast<float>(GET_Y_LPARAM(lParam)));
                if (wParam & MK_LBUTTON) InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_LBUTTONUP:
            if (app) {
                app->on_lbutton_up();
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_RBUTTONDOWN:
            if (app) {
                POINT pt{GET_X_LPARAM(lParam), GET_Y_LPARAM(lParam)};
                ClientToScreen(hwnd, &pt);
                app->on_rbutton_down(static_cast<float>(GET_X_LPARAM(lParam)),
                                     static_cast<float>(GET_Y_LPARAM(lParam)), pt.x, pt.y);
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_MOUSEWHEEL:
            if (app) {
                app->on_wheel(GET_WHEEL_DELTA_WPARAM(wParam));
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_KEYDOWN:
            if (app) {
                app->on_key_down(wParam);
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_CHAR:
            if (app) {
                app->on_char(static_cast<wchar_t>(wParam));
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_DROPFILES:
            if (app) {
                HDROP hd = reinterpret_cast<HDROP>(wParam);
                wchar_t fpath[MAX_PATH]{};
                if (DragQueryFileW(hd, 0, fpath, MAX_PATH)) {
                    std::filesystem::path p(fpath);
                    std::string ext = aegis::ascii_lower(wide_to_utf8(p.extension().wstring()));
                    std::string u8 = wide_to_utf8(fpath);
                    if (ext == ".aegis") {
                        if (app->maybe_prompt_save()) app->open_aegis_path(u8);
                    } else if (ext == ".csv") {
                        app->import_csv_path(u8);
                    }
                }
                DragFinish(hd);
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_APP_REFRESH:
            InvalidateRect(hwnd, nullptr, FALSE);
            return 0;
        case WM_CLOSE:
            if (app && !app->maybe_prompt_save()) return 0;
            DestroyWindow(hwnd);
            return 0;
        case WM_DESTROY:
            PostQuitMessage(0);
            return 0;
    }
    return DefWindowProcW(hwnd, msg, wParam, lParam);
}

} // namespace

int WINAPI wWinMain(HINSTANCE hInstance, HINSTANCE, PWSTR lpCmdLine, int nCmdShow) {
    bool smoke_test = (lpCmdLine && std::wcsstr(lpCmdLine, L"--smoke-test") != nullptr);

    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.style = CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS;
    wc.lpfnWndProc = wnd_proc;
    wc.hInstance = hInstance;
    wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
    wc.lpszClassName = L"AegisSheetMainWindow";
    if (!RegisterClassExW(&wc)) return 1;

    HMENU menu = build_main_menu();
    AegisApp app;
    HWND hwnd = CreateWindowExW(
        0,
        wc.lpszClassName,
        L"AegisSheet",
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT, CW_USEDEFAULT, 1400, 860,
        nullptr, menu, hInstance, &app);
    if (!hwnd) return 2;

    if (!app.init(hwnd, smoke_test)) {
        DestroyWindow(hwnd);
        return 3;
    }
    DragAcceptFiles(hwnd, TRUE);

    if (smoke_test) {
        // Test blank workbook, save/reload .aegis roundtrip, showcase, 2M rows, AI staging, and all 5 tabs
        std::filesystem::path tmp_path = std::filesystem::temp_directory_path() / L"aegis_gui_smoke.aegis";
        std::string tmp_u8 = wide_to_utf8(tmp_path.wstring());
        if (!app.save_to_path(tmp_u8)) {
            DestroyWindow(hwnd);
            return 4;
        }
        if (!app.open_aegis_path(tmp_u8)) {
            std::error_code ec;
            std::filesystem::remove(tmp_path, ec);
            DestroyWindow(hwnd);
            return 5;
        }
        std::error_code ec;
        std::filesystem::remove(tmp_path, ec);

        app.load_showcase_workbook();
        app.simulate_ai_patch();
        app.load_2m_rows();
        for (int t = 0; t < 5; ++t) {
            app.set_inspector(true, static_cast<InspectorTab>(t));
            if (FAILED(app.render())) {
                DestroyWindow(hwnd);
                return 6;
            }
        }
        DestroyWindow(hwnd);
        return 0;
    }

    // Open file passed on command line if not --smoke-test
    int argc = 0;
    LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (argv) {
        if (argc >= 2 && argv[1][0] != L'-') {
            std::filesystem::path fp(argv[1]);
            std::string ext = aegis::ascii_lower(wide_to_utf8(fp.extension().wstring()));
            if (ext == ".aegis") app.open_aegis_path(wide_to_utf8(argv[1]));
            else if (ext == ".csv") app.import_csv_path(wide_to_utf8(argv[1]));
        }
        LocalFree(argv);
    }

    ShowWindow(hwnd, nCmdShow);
    UpdateWindow(hwnd);

    MSG msg{};
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return static_cast<int>(msg.wParam);
}
