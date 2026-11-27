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
#include <commdlg.h>
#ifdef DrawText
#undef DrawText
#endif
#include <d2d1.h>
#include <dwrite.h>

#include "core/formula.hpp"
#include "core/sql_engine.hpp"
#include "core/workbook.hpp"
#include "gui/dialogs.hpp"
#include "io/xlsx.hpp"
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
#include <functional>
#include <map>
#include <optional>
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
    CMD_FILE_IMPORT_XLSX,
    CMD_FILE_EXPORT_XLSX,

    CMD_EDIT_UNDO = 1101,
    CMD_EDIT_REDO,
    CMD_EDIT_CUT,
    CMD_EDIT_COPY,
    CMD_EDIT_PASTE,
    CMD_EDIT_CLEAR,
    CMD_EDIT_FIND,
    CMD_EDIT_GOTO,
    CMD_EDIT_FILL_DOWN,
    CMD_EDIT_FILL_RIGHT,
    CMD_EDIT_SELECT_ALL,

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
    CMD_SAMPLE_AI_PATCH,

    CMD_HELP_FUNCTIONS = 1701,
    CMD_HELP_SHORTCUTS,
    CMD_HELP_ABOUT,

    CMD_FMT_BOLD = 1801,
    CMD_FMT_ITALIC,
    CMD_FMT_UNDERLINE,
    CMD_FMT_FONT_COLOR,
    CMD_FMT_FILL,
    CMD_FMT_CLEAR,
    CMD_NF_GENERAL,
    CMD_NF_THOUSANDS,
    CMD_NF_DEC2,
    CMD_NF_PERCENT,
    CMD_NF_WON,
    CMD_NF_DATE,
    CMD_NF_CUSTOM,
    CMD_AL_LEFT,
    CMD_AL_CENTER,
    CMD_AL_RIGHT,
    CMD_CF_ADD,
    CMD_CF_CLEAR_SEL,
    CMD_CF_CLEAR_ALL,
    CMD_FILTER_TOGGLE,
    CMD_FILTER_COLUMN,
    CMD_FILTER_CLEAR_CRITERIA,
    CMD_CHART_COLUMN,
    CMD_CHART_BAR,
    CMD_CHART_LINE,
    CMD_CHART_PIE,
    CMD_CHART_DELETE,
    CMD_CHART_TITLE,
    CMD_COL_INSERT,
    CMD_COL_DELETE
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
    HIT_BTN_XLSX,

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

    HIT_FMT_BOLD = 60,
    HIT_FMT_ITALIC,
    HIT_FMT_UNDERLINE,
    HIT_FMT_FONT_COLOR,
    HIT_FMT_FILL,
    HIT_FMT_CLEAR,
    HIT_NF_GENERAL,
    HIT_NF_THOUSANDS,
    HIT_NF_DEC2,
    HIT_NF_PERCENT,
    HIT_NF_WON,
    HIT_NF_DATE,
    HIT_AL_LEFT,
    HIT_AL_CENTER,
    HIT_AL_RIGHT,
    HIT_CF,
    HIT_FILTER_TOGGLE,
    HIT_CHART,
    HIT_COL_INSERT,
    HIT_COL_DELETE,

    HIT_SHEET_BASE = 200,
    HIT_FILTER_BASE = 5000 // + column index: AutoFilter dropdown buttons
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
        safe_release(txt_small_right_);
        for (auto& [_, f] : fmt_cache_) safe_release(f);
        safe_release(dash_stroke_);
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
                font, nullptr, wt, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, sz, L"ko-kr", out);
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
            !mk_fmt(L"Segoe UI", 13.0f, DWRITE_FONT_WEIGHT_SEMI_BOLD, &txt_bold_) ||
            !mk_fmt(L"Segoe UI", 11.5f, DWRITE_FONT_WEIGHT_NORMAL, &txt_small_right_)) {
            return false;
        }
        txt_small_right_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING); // numbers align right like Excel
        {
            float dashes[] = {3.0f, 2.0f};
            d2d_factory_->CreateStrokeStyle(
                D2D1::StrokeStyleProperties(D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_FLAT,
                                            D2D1_LINE_JOIN_MITER, 10.0f, D2D1_DASH_STYLE_CUSTOM, 0.0f),
                dashes, 2, &dash_stroke_);
        }
        dpi_ = static_cast<float>(GetDpiForWindow(hwnd_));
        if (dpi_ <= 0.0f) dpi_ = 96.0f;

        // Create native Win32 dark-themed EDIT controls (gives native Korean IME + caret + copy/paste!)
        HINSTANCE hinst = GetModuleHandleW(nullptr);
        edit_bg_brush_ = CreateSolidBrush(RGB(11, 18, 32));
        recreate_edit_font();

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
        rt_->SetDpi(dpi_, dpi_); // draw in DIPs: crisp and correctly sized on 125%/150%/200% displays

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
        br_dyn_ = mk(0xFFFFFF);
        return br_bg_ && br_text_ && br_accent_ && br_dyn_;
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
        safe_release(br_dyn_);
        safe_release(rt_);
    }

    void resize(UINT w, UINT h) {
        if (rt_ && w > 0 && h > 0) rt_->Resize(D2D1::SizeU(w, h));
        layout_child_controls();
    }

    static constexpr float kToolbarH = 76.0f; // two rows: file/edit tools + formatting tools

    // ---- Cell-text formats keyed by (bold, italic, alignment) ----
    IDWriteTextFormat* cell_format(bool bold, bool italic, int align /*0 left,1 center,2 right*/) {
        const int key = (bold ? 1 : 0) | (italic ? 2 : 0) | (align << 2);
        if (auto it = fmt_cache_.find(key); it != fmt_cache_.end()) return it->second;
        IDWriteTextFormat* f = nullptr;
        if (FAILED(dw_factory_->CreateTextFormat(L"Segoe UI", nullptr, bold ? DWRITE_FONT_WEIGHT_BOLD : DWRITE_FONT_WEIGHT_NORMAL,
                                                 italic ? DWRITE_FONT_STYLE_ITALIC : DWRITE_FONT_STYLE_NORMAL,
                                                 DWRITE_FONT_STRETCH_NORMAL, 11.5f, L"ko-kr", &f)) || !f) {
            return txt_small_;
        }
        f->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        DWRITE_TRIMMING trim{DWRITE_TRIMMING_GRANULARITY_CHARACTER, 0, 0};
        f->SetTrimming(&trim, nullptr);
        f->SetTextAlignment(align == 1 ? DWRITE_TEXT_ALIGNMENT_CENTER : (align == 2 ? DWRITE_TEXT_ALIGNMENT_TRAILING : DWRITE_TEXT_ALIGNMENT_LEADING));
        fmt_cache_[key] = f;
        return f;
    }

    ID2D1SolidColorBrush* dyn_brush(uint32_t rgb) {
        br_dyn_->SetColor(D2D1::ColorF(rgb));
        return br_dyn_;
    }

    static float luminance(uint32_t rgb) {
        return (0.299f * ((rgb >> 16) & 0xFF) + 0.587f * ((rgb >> 8) & 0xFF) + 0.114f * (rgb & 0xFF)) / 255.0f;
    }

    // ---- AutoFilter view: scroll positions are indices into the visible-row list ----
    void refresh_filter_view() {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        const bool on = sh && sh->filter.active && !sh->filter.criteria.empty();
        if (!on) {
            filt_on_ = false;
            filt_rows_.clear();
            return;
        }
        if (!filt_on_ || filt_rev_ != wb_.revision() || filt_sheet_ != active_sheet_) {
            filt_rows_ = wb_.visible_rows(active_sheet_);
            filt_rev_ = wb_.revision();
            filt_sheet_ = active_sheet_;
        }
        filt_on_ = true;
    }
    [[nodiscard]] uint64_t view_to_row(uint64_t v) const {
        if (!filt_on_) return v;
        if (v < filt_rows_.size()) return filt_rows_[static_cast<size_t>(v)];
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        return (sh ? sh->max_row : 0) + (v - filt_rows_.size());
    }
    [[nodiscard]] uint64_t row_to_view(uint64_t r) const {
        if (!filt_on_) return r;
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        const uint64_t mr = sh ? sh->max_row : 0;
        if (r >= mr) return filt_rows_.size() + (r - mr);
        auto it = std::lower_bound(filt_rows_.begin(), filt_rows_.end(), r);
        return static_cast<uint64_t>(it - filt_rows_.begin());
    }
    [[nodiscard]] uint64_t view_total() const {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (filt_on_) return filt_rows_.size() + 50;
        return sh ? std::max<uint64_t>(sh->max_row + 50, 1000) : 1000;
    }

    // ---- DPI helpers: layout constants are in 96-DPI units (DIPs) ----
    [[nodiscard]] float scale() const noexcept { return dpi_ / 96.0f; }
    [[nodiscard]] int px(float dip) const noexcept { return static_cast<int>(std::lround(dip * scale())); }
    [[nodiscard]] float to_dip(int pixels) const noexcept { return static_cast<float>(pixels) / scale(); }

    void recreate_edit_font() {
        if (edit_font_) DeleteObject(edit_font_);
        edit_font_ = CreateFontW(-px(15.0f), 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                                 DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                 CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_SWISS, L"Malgun Gothic");
        if (formula_edit_) SendMessageW(formula_edit_, WM_SETFONT, reinterpret_cast<WPARAM>(edit_font_), TRUE);
        if (sql_edit_) SendMessageW(sql_edit_, WM_SETFONT, reinterpret_cast<WPARAM>(edit_font_), TRUE);
    }

    void on_dpi_changed(UINT new_dpi, const RECT* suggested) {
        dpi_ = static_cast<float>(new_dpi);
        if (suggested) {
            SetWindowPos(hwnd_, nullptr, suggested->left, suggested->top,
                         suggested->right - suggested->left, suggested->bottom - suggested->top,
                         SWP_NOZORDER | SWP_NOACTIVATE);
        }
        if (rt_) rt_->SetDpi(dpi_, dpi_);
        recreate_edit_font();
        layout_child_controls();
    }

    void layout_child_controls() {
        if (!hwnd_) return;
        RECT rc{};
        GetClientRect(hwnd_, &rc);
        const float W = std::max(640.0f, to_dip(rc.right - rc.left));
        const float split_x = inspector_open_ ? std::max(460.0f, W * 0.62f) : W;

        if (formula_edit_) {
            MoveWindow(formula_edit_, px(146), px(kToolbarH + 6), std::max(px(120), px(split_x - 160)), px(22), TRUE);
        }
        if (sql_edit_) {
            if (inspector_open_ && tab_ == InspectorTab::Sql) {
                MoveWindow(sql_edit_, px(split_x + 14), px(kToolbarH + 66), std::max(px(120), px(W - split_x - 28)), px(24), TRUE);
                ShowWindow(sql_edit_, SW_SHOW);
            } else {
                ShowWindow(sql_edit_, SW_HIDE);
            }
        }
    }

    void update_title() {
        if (!hwnd_) return;
        std::string fname = "제목 없음";
        if (!current_file_path_.empty()) {
            std::filesystem::path p(utf8_to_wide(current_file_path_));
            fname = wide_to_utf8(p.filename().wstring());
        }
        std::string title = (dirty_ ? "* " : "") + fname + " - AegisSheet";
        SetWindowTextW(hwnd_, utf8_to_wide(title).c_str());
    }

    bool maybe_prompt_save() {
        if (!dirty_ || smoke_test_) return true;
        int res = aegis::gui::confirm_yes_no_cancel(
            hwnd_, L"저장하지 않은 변경 사항", L"현재 통합 문서의 변경 내용을 저장할까요?");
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
            } else {
                // Raw lossless input (never the rounded display string) so editing cannot drop digits
                auto st = wb_.capture_raw_state(active_sheet_, active_);
                text = st.exists ? st.raw_input : "";
                if (!st.exists) {
                    if (auto anchor = wb_.spill_anchor_of(active_sheet_, active_); anchor && !(*anchor == active_)) {
                        status_msg_ = "동적 배열 결과입니다 - 원본 수식은 " + anchor->to_a1() + " 셀에 있습니다";
                    }
                }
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
            status_msg_ = "새 통합 문서를 만들었습니다";
        }
        sync_formula_bar();
        update_title();
    }

    void reset_view_to_first_sheet() {
        auto names = wb_.sheet_names();
        active_sheet_ = names.empty() ? "Sheet1" : names.front();
        anchor_ = active_ = {0, 0};
        scroll_row_ = 0;
        scroll_col_ = 0;
    }

    static bool has_ext(const std::string& path, const char* ext) {
        std::string low = aegis::ascii_lower(path);
        std::string e(ext);
        return low.size() >= e.size() && low.compare(low.size() - e.size(), e.size(), e) == 0;
    }

    bool open_xlsx_path(const std::string& path) {
        aegis::Workbook loaded;
        auto rep = aegis::io::import_xlsx_file(loaded, path);
        if (!rep.ok) {
            status_msg_ = "Excel 파일을 열지 못했습니다: " + rep.error;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(rep.error).c_str(), L"Excel 열기 오류", MB_ICONERROR);
            return false;
        }
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            keystore_.lock_all();
            keystore_.clear_all_metadata();
            wb_ = std::move(loaded);
            keystore_.attach_to_workbook(wb_);
            wasm_.attach_to_workbook(wb_);
            reset_view_to_first_sheet();
            current_file_path_ = path;
            dirty_ = false;
            status_msg_ = "Excel 파일을 열었습니다: 셀 " + std::to_string(rep.cells) + "개, 수식 " +
                          std::to_string(rep.formulas) + "개" +
                          (rep.formulas_as_values ? (" (지원하지 않는 수식 " + std::to_string(rep.formulas_as_values) + "개는 값으로 가져옴)") : "");
        }
        if (!rep.warnings.empty() && !smoke_test_ && rep.formulas_as_values > 0) {
            std::string all;
            for (const auto& w : rep.warnings) all += "• " + w + "\n";
            MessageBoxW(hwnd_, utf8_to_wide(all).c_str(), L"Excel 가져오기 참고", MB_ICONINFORMATION);
        }
        sync_formula_bar();
        update_title();
        return true;
    }

    bool open_any_path(const std::string& path) {
        if (has_ext(path, ".xlsx") || has_ext(path, ".xlsm")) return open_xlsx_path(path);
        if (has_ext(path, ".csv")) {
            import_csv_path(path);
            return true;
        }
        return open_aegis_path(path);
    }

    bool open_aegis_path(const std::string& path) {
        aegis::Workbook loaded;
        std::string err;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (!aegis::mcp::load_aegis_file(loaded, keystore_, path, err)) {
                status_msg_ = "열기 실패: " + err;
                if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"열기 오류", MB_ICONERROR);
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
            status_msg_ = "열었습니다: " + path + " (암호화된 열은 잠금 해제 전까지 ****로 표시됩니다)";
        }
        sync_formula_bar();
        update_title();
        return true;
    }

    void open_aegis_interactive() {
        if (!maybe_prompt_save()) return;
        auto p = aegis::gui::open_file_dialog(
            hwnd_, L"통합 문서 열기",
            L"지원되는 모든 파일 (*.aegis;*.xlsx;*.csv)\0*.aegis;*.xlsx;*.xlsm;*.csv\0"
            L"AegisSheet 통합 문서 (*.aegis)\0*.aegis\0Excel 통합 문서 (*.xlsx)\0*.xlsx;*.xlsm\0"
            L"CSV (*.csv)\0*.csv\0모든 파일 (*.*)\0*.*\0");
        if (p) open_any_path(*p);
    }

    bool save_to_path(const std::string& path) {
        if (has_ext(path, ".xlsx")) return export_xlsx_to(path, true);
        std::string err;
        bool ok = false;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            ok = aegis::mcp::save_aegis_file(wb_, keystore_, path, err);
        }
        if (!ok) {
            status_msg_ = "저장 실패: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"저장 오류", MB_ICONERROR);
            return false;
        }
        current_file_path_ = path;
        dirty_ = false;
        status_msg_ = "저장했습니다: " + path;
        update_title();
        return true;
    }

    // Writes .xlsx. When it becomes the document's file, later Ctrl+S keeps saving as Excel.
    bool export_xlsx_to(const std::string& path, bool becomes_current) {
        aegis::io::XlsxExportOptions opts;
        bool has_unlocked_enc = false;
        bool has_enc = false;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            for (const auto& n : wb_.sheet_names()) {
                for (const auto& c : wb_.get_sheet(n)->columns) {
                    if (!c.schema.encrypted) continue;
                    has_enc = true;
                    if (wb_.is_key_unlocked(c.schema.key_id)) has_unlocked_enc = true;
                }
            }
        }
        if (has_unlocked_enc && !smoke_test_) {
            int r = MessageBoxW(hwnd_,
                L"잠금 해제된 암호화 열이 있습니다.\n\nExcel 파일에 실제 값(평문)을 포함할까요?\n"
                L"[아니요]를 누르면 해당 셀은 [ENCRYPTED]로 저장됩니다.",
                L"Excel로 내보내기", MB_YESNOCANCEL | MB_ICONWARNING | MB_DEFBUTTON2);
            if (r == IDCANCEL) return false;
            opts.include_decrypted = (r == IDYES);
        }
        aegis::io::XlsxExportReport rep;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            rep = aegis::io::export_xlsx_file(wb_, path, opts);
        }
        if (!rep.ok) {
            status_msg_ = "Excel 저장 실패: " + rep.error;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(rep.error).c_str(), L"Excel 저장 오류", MB_ICONERROR);
            return false;
        }
        if (becomes_current) {
            current_file_path_ = path;
            dirty_ = false;
            update_title();
        }
        status_msg_ = "Excel 파일로 저장했습니다: " + path +
                      (has_enc && !opts.include_decrypted ? " (암호화 열은 [ENCRYPTED]로 기록)" : "") +
                      " - 형식/단위/암호화/기록 등 AegisSheet 전용 정보는 .aegis에만 보존됩니다";
        return true;
    }

    void export_xlsx_interactive() {
        auto p = aegis::gui::save_file_dialog(
            hwnd_, L"Excel 통합 문서로 내보내기",
            L"Excel 통합 문서 (*.xlsx)\0*.xlsx\0모든 파일 (*.*)\0*.*\0", L"xlsx");
        if (p) export_xlsx_to(*p, false);
    }

    void import_xlsx_sheets_interactive() {
        auto p = aegis::gui::open_file_dialog(
            hwnd_, L"Excel 시트 가져오기 (현재 통합 문서에 추가)",
            L"Excel 통합 문서 (*.xlsx)\0*.xlsx;*.xlsm\0모든 파일 (*.*)\0*.*\0");
        if (!p) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto snap = wb_.capture_snapshot();
        auto rep = aegis::io::import_xlsx_file(wb_, *p);
        if (!rep.ok) {
            status_msg_ = "Excel 가져오기 실패: " + rep.error;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(rep.error).c_str(), L"Excel 가져오기 오류", MB_ICONERROR);
            return;
        }
        wb_.push_structural_undo(std::move(snap), "Excel 시트 가져오기");
        if (!rep.sheets.empty()) {
            active_sheet_ = rep.sheets.front();
            anchor_ = active_ = {0, 0};
            scroll_row_ = 0;
            scroll_col_ = 0;
        }
        dirty_ = true;
        status_msg_ = "시트 " + std::to_string(rep.sheets.size()) + "개를 가져왔습니다 (셀 " + std::to_string(rep.cells) + "개)";
        sync_formula_bar();
        update_title();
    }

    bool save_current() {
        if (current_file_path_.empty()) return save_as_interactive();
        return save_to_path(current_file_path_);
    }

    bool save_as_interactive() {
        auto p = aegis::gui::save_file_dialog(
            hwnd_, L"다른 이름으로 저장",
            L"AegisSheet 통합 문서 - 형식/암호화/기록 보존 (*.aegis)\0*.aegis\0Excel 통합 문서 (*.xlsx)\0*.xlsx\0모든 파일 (*.*)\0*.*\0", L"aegis");
        if (!p) return false;
        return save_to_path(*p);
    }

    void import_csv_path(const std::string& path) {
        std::filesystem::path fp(utf8_to_wide(path));
        std::string sheet = wide_to_utf8(fp.stem().wstring());
        if (sheet.empty()) sheet = "Imported";
        if (!smoke_test_) {
            auto chosen = aegis::gui::prompt_text_dialog(
                hwnd_, L"CSV 가져오기", L"가져올 시트 이름:", sheet, false);
            if (!chosen || aegis::trim_sv(*chosen).empty()) return;
            sheet = std::string(aegis::trim_sv(*chosen));
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto snap = wb_.capture_snapshot();
        auto rep = aegis::security::import_csv_file_safe(wb_, sheet, path);
        if (!rep.ok) {
            status_msg_ = "CSV 가져오기 오류: " + rep.error;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(rep.error).c_str(), L"CSV 오류", MB_ICONERROR);
            return;
        }
        wb_.push_structural_undo(std::move(snap), "CSV 가져오기");
        active_sheet_ = sheet;
        anchor_ = active_ = {0, 0};
        scroll_row_ = 0;
        scroll_col_ = 0;
        dirty_ = true;
        status_msg_ = "'" + sheet + "' 시트로 " + std::to_string(rep.rows_loaded) + "행 x " +
                      std::to_string(rep.cols_loaded) + "열을 가져왔습니다" +
                      (rep.neutralized_injections > 0
                           ? (" (수식 주입 " + std::to_string(rep.neutralized_injections) + "건 무력화)")
                           : "");
        sync_formula_bar();
        update_title();
    }

    void import_csv_interactive() {
        auto p = aegis::gui::open_file_dialog(
            hwnd_, L"CSV 파일 가져오기 (안전 파서)",
            L"CSV 파일 (*.csv)\0*.csv\0모든 파일 (*.*)\0*.*\0");
        if (p) import_csv_path(*p);
    }

    void export_csv_interactive() {
        auto p = aegis::gui::save_file_dialog(
            hwnd_, L"현재 시트를 CSV로 내보내기",
            L"CSV 파일 (*.csv)\0*.csv\0모든 파일 (*.*)\0*.*\0", L"csv");
        if (!p) return;
        std::string csv;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            csv = aegis::security::export_csv_safe(wb_, active_sheet_, true, false);
        }
        std::ofstream ofs(std::filesystem::path(utf8_to_wide(*p)), std::ios::binary | std::ios::trunc);
        if (!ofs) {
            status_msg_ = "CSV 내보내기 실패";
            return;
        }
        ofs.write(csv.data(), static_cast<std::streamsize>(csv.size()));
        status_msg_ = "'" + active_sheet_ + "' 시트를 CSV로 내보냈습니다: " + *p;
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
                status_msg_ = "입력 거부 (" + std::string(aegis::to_string(er.value.error())) + "): " + er.error;
                if (!smoke_test_) MessageBeep(MB_ICONWARNING);
                sync_formula_bar();
                return;
            }
            dirty_ = true;
            status_msg_ = active_sheet_ + "!" + active_.to_a1() + " = " + er.value.to_display_string(true);
        }
        move_selection(move_row, move_col, false);
        update_title();
    }

    void move_selection(int dr, int dc, bool extend_sel) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint64_t max_r = sh ? std::max<uint64_t>(sh->max_row + 100, 1000) : 1000;
        uint32_t max_c = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;

        refresh_filter_view();
        if (filt_on_) max_r = view_total();
        int64_t nr = static_cast<int64_t>(row_to_view(active_.row)) + dr; // rows hidden by a filter are skipped
        int64_t nc = static_cast<int64_t>(active_.col) + dc;
        if (nr < 0) nr = 0;
        if (nc < 0) nc = 0;
        if (static_cast<uint64_t>(nr) >= max_r) nr = static_cast<int64_t>(max_r - 1);
        if (static_cast<uint32_t>(nc) >= max_c) nc = static_cast<int64_t>(max_c - 1);

        active_ = {view_to_row(static_cast<uint64_t>(nr)), static_cast<uint32_t>(nc)};
        if (!extend_sel) anchor_ = active_;
        selected_chart_ = -1;

        uint64_t vis_r = std::max<uint64_t>(1, last_vis_rows_);
        const uint64_t av = static_cast<uint64_t>(nr);
        if (av < scroll_row_) scroll_row_ = av;
        if (av >= scroll_row_ + vis_r) scroll_row_ = av - vis_r + 1;
        if (active_.col < scroll_col_) scroll_col_ = active_.col;
        if (active_.col >= scroll_col_ + std::max<uint32_t>(1, last_vis_cols_ - 1)) {
            scroll_col_ = active_.col - std::max<uint32_t>(1, last_vis_cols_ - 1) + 1;
        }
        sync_formula_bar();
    }

    void copy_selection(bool is_cut = false) {
        auto [s, e] = selection_bounds();
        if ((e.row - s.row + 1) * (e.col - s.col + 1) > 200'000) {
            status_msg_ = "복사 범위가 너무 큽니다 (최대 200,000셀)";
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
                        } else {
                            auto st = wb_.capture_raw_state(active_sheet_, {r, c});
                            if (st.exists) oss << st.raw_input; // formulas & exact values, not rounded display
                        }
                    }
                }
            }
        }
        clip_text_ = oss.str();
        clip_origin_ = s;
        clip_is_cut_ = is_cut;
        aegis::gui::clipboard_set_text(hwnd_, clip_text_);
        status_msg_ = s.to_a1() + ":" + e.to_a1() + (is_cut ? " 잘라내기" : " 복사") + " 완료";
    }

    void clear_selection() {
        auto [s, e] = selection_bounds();
        if ((e.row - s.row + 1) * (e.col - s.col + 1) > 200'000) {
            status_msg_ = "한 번에 지울 수 있는 범위는 최대 200,000셀입니다";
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
            status_msg_ = "지우기 실패: " + er.error;
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = s.to_a1() + ":" + e.to_a1() + " 내용을 지웠습니다";
    }

    void cut_selection() {
        copy_selection(true);
        clear_selection();
    }

    // Ctrl+D / Ctrl+R: copy the first row/column of the selection across it (relative refs shift)
    void fill_selection(bool down) {
        auto [s, e] = selection_bounds();
        if (down ? (e.row == s.row) : (e.col == s.col)) {
            status_msg_ = down ? "채울 범위를 아래로 2행 이상 선택하세요 (Ctrl+D)" : "채울 범위를 오른쪽으로 2열 이상 선택하세요 (Ctrl+R)";
            return;
        }
        if ((e.row - s.row + 1) * (e.col - s.col + 1) > 200'000) {
            status_msg_ = "채우기 범위가 너무 큽니다 (최대 200,000셀)";
            return;
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        std::vector<std::pair<aegis::CellCoord, std::string>> edits;
        if (down) {
            for (uint32_t c = s.col; c <= e.col; ++c) {
                auto src = wb_.capture_raw_state(active_sheet_, {s.row, c});
                for (uint64_t r = s.row + 1; r <= e.row; ++r) {
                    std::string v = !src.exists ? "" : (src.is_formula ? aegis::offset_formula(src.raw_input, static_cast<int64_t>(r - s.row), 0) : src.raw_input);
                    edits.emplace_back(aegis::CellCoord{r, c}, std::move(v));
                }
            }
        } else {
            for (uint64_t r = s.row; r <= e.row; ++r) {
                auto src = wb_.capture_raw_state(active_sheet_, {r, s.col});
                for (uint32_t c = s.col + 1; c <= e.col; ++c) {
                    std::string v = !src.exists ? "" : (src.is_formula ? aegis::offset_formula(src.raw_input, 0, static_cast<int64_t>(c - s.col)) : src.raw_input);
                    edits.emplace_back(aegis::CellCoord{r, c}, std::move(v));
                }
            }
        }
        auto er = wb_.set_cells_batch(active_sheet_, edits, "human", down ? "아래로 채우기" : "오른쪽으로 채우기");
        if (!er.ok) {
            status_msg_ = "채우기 실패: " + er.error;
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = std::string(down ? "아래로" : "오른쪽으로") + " 채웠습니다 (" + std::to_string(edits.size()) + "셀)";
    }

    void select_all() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint64_t rows = sh ? std::max<uint64_t>(sh->max_row, 1) : 1;
        uint32_t cols = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 1)) : 1;
        anchor_ = {0, 0};
        active_ = {rows - 1, cols - 1};
        sync_formula_bar();
        status_msg_ = "전체 선택 (" + std::to_string(rows) + "행 x " + std::to_string(cols) + "열)";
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

        // Copied inside AegisSheet: formulas behave like Excel copy/paste (relative refs shift).
        // Cut + paste moves formulas unchanged.
        const bool internal = (*txt == clip_text_) && !clip_text_.empty();
        if (internal && !clip_is_cut_) {
            const int64_t dr = static_cast<int64_t>(active_.row) - static_cast<int64_t>(clip_origin_.row);
            const int64_t dc = static_cast<int64_t>(active_.col) - static_cast<int64_t>(clip_origin_.col);
            for (auto& [coord, val] : edits) {
                if (!val.empty() && val.front() == '=') val = aegis::offset_formula(val, dr, dc);
            }
        }

        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto er = wb_.set_cells_batch(active_sheet_, edits, "human", "붙여넣기 " + active_.to_a1());
        if (!er.ok) {
            status_msg_ = "붙여넣기 거부: " + er.error;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(er.error).c_str(), L"붙여넣기 검증 오류", MB_ICONWARNING);
            return;
        }
        if (internal && clip_is_cut_) clip_text_.clear(); // a cut pastes once
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = active_.to_a1() + "에 " + std::to_string(edits.size()) + "셀을 붙여넣었습니다";
    }

    void ensure_active_sheet_valid() {
        if (!wb_.get_sheet(active_sheet_)) reset_view_to_first_sheet();
    }

    // Engine undo labels are English identifiers; show them in Korean
    static std::string label_ko(const std::string& label) {
        static const std::vector<std::pair<std::string, std::string>> kMap = {
            {"Filter column", "필터 조건"}, {"Turn on filter", "필터 켜기"}, {"Turn off filter", "필터 끄기"},
            {"Insert row", "행 삽입"}, {"Delete row", "행 삭제"}, {"Insert column", "열 삽입"}, {"Delete column", "열 삭제"},
            {"Sort by", "정렬"}, {"Rename sheet", "시트 이름 바꾸기"}, {"Delete sheet", "시트 삭제"}, {"Add column", "열 추가"},
            {"Change column", "열 설정"}, {"Insert chart", "차트 삽입"}, {"Edit chart", "차트 편집"}, {"Delete chart", "차트 삭제"},
            {"Add conditional format", "조건부 서식 추가"}, {"Clear conditional formats", "조건부 서식 지우기"},
            {"Clear formatting", "서식 지우기"}, {"Merge AI draft", "AI 제안 반영"}, {"Edit ", "셀 편집 "}};
        for (const auto& [en, ko] : kMap) {
            if (label.rfind(en, 0) == 0) return ko + label.substr(en.size());
        }
        return label;
    }

    void do_undo() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        std::string label = wb_.undo_label();
        if (wb_.undo("human")) {
            ensure_active_sheet_valid();
            dirty_ = true;
            sync_formula_bar();
            update_title();
            status_msg_ = "실행 취소: " + label_ko(label);
        } else {
            status_msg_ = "실행 취소할 작업이 없습니다";
        }
    }

    void do_redo() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        std::string label = wb_.redo_label();
        if (wb_.redo("human")) {
            ensure_active_sheet_valid();
            dirty_ = true;
            sync_formula_bar();
            update_title();
            status_msg_ = "다시 실행: " + label_ko(label);
        } else {
            status_msg_ = "다시 실행할 작업이 없습니다";
        }
    }

    void find_dialog() {
        auto q = aegis::gui::prompt_text_dialog(hwnd_, L"찾기", L"찾을 텍스트 또는 숫자:", last_find_, false);
        if (!q || q->empty()) return;
        last_find_ = *q;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto hits = wb_.find_cells(active_sheet_, *q, false, 200);
        if (hits.empty()) {
            status_msg_ = "'" + *q + "'을(를) 찾을 수 없습니다";
            return;
        }
        // Pick first match strictly after active_, wrapping around
        aegis::CellCoord target = hits.front();
        for (const auto& h : hits) {
            if (h > active_) { target = h; break; }
        }
        anchor_ = active_ = target;
        move_selection(0, 0, false);
        status_msg_ = "'" + *q + "' 찾음: " + target.to_a1() + " (총 " + std::to_string(hits.size()) + "개)";
    }

    void goto_dialog() {
        auto dest = aegis::gui::prompt_text_dialog(hwnd_, L"이동", L"셀 주소(예: E500000) 또는 행 번호:", active_.to_a1(), false);
        if (!dest || aegis::trim_sv(*dest).empty()) return;
        std::string_view sv = aegis::trim_sv(*dest);
        if (auto coord = aegis::CellCoord::from_a1(sv)) {
            anchor_ = active_ = *coord;
            move_selection(0, 0, false);
            status_msg_ = coord->to_a1() + "(으)로 이동";
            return;
        }
        try {
            uint64_t r1 = std::stoull(std::string(sv));
            if (r1 >= 1) {
                anchor_ = active_ = {r1 - 1, active_.col};
                move_selection(0, 0, false);
                status_msg_ = std::to_string(r1) + "행으로 이동";
            }
        } catch (...) {
            status_msg_ = "올바른 셀 주소가 아닙니다";
        }
    }

    // ------------------------------------------------------------------------
    // Sheet, Column Schema, Row & Security Operations
    // ------------------------------------------------------------------------
    void add_sheet_dialog() {
        std::string suggestion = "Sheet" + std::to_string(wb_.sheet_names().size() + 1);
        auto name = aegis::gui::prompt_text_dialog(hwnd_, L"시트 추가", L"새 시트 이름:", suggestion, false);
        if (!name || aegis::trim_sv(*name).empty()) return;
        std::string sname(aegis::trim_sv(*name));
        std::vector<aegis::ColumnSchema> cols;
        for (uint32_t c = 0; c < 26; ++c) {
            std::string lbl = aegis::CellCoord{0, c}.to_a1();
            lbl.pop_back();
            cols.push_back(aegis::ColumnSchema{lbl, aegis::StrongType::Any, {}, false, "", 110});
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto snap = wb_.capture_snapshot();
        if (!wb_.create_sheet(sname, std::move(cols))) {
            MessageBoxW(hwnd_, L"같은 이름의 시트가 이미 있거나 사용할 수 없는 이름입니다.", L"시트 추가", MB_ICONWARNING);
            return;
        }
        wb_.push_structural_undo(std::move(snap), "시트 추가 '" + sname + "'");
        active_sheet_ = sname;
        anchor_ = active_ = {0, 0};
        scroll_row_ = 0;
        scroll_col_ = 0;
        dirty_ = true;
        sync_formula_bar();
        update_title();
    }

    void rename_sheet_dialog() {
        auto name = aegis::gui::prompt_text_dialog(hwnd_, L"시트 이름 바꾸기", L"'" + utf8_to_wide(active_sheet_) + L"'의 새 이름 (수식 참조도 자동 변경됩니다):", active_sheet_, false);
        if (!name || aegis::trim_sv(*name).empty()) return;
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.rename_sheet(active_sheet_, std::string(aegis::trim_sv(*name)), err)) {
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"시트 이름 바꾸기", MB_ICONWARNING);
            return;
        }
        active_sheet_ = std::string(aegis::trim_sv(*name));
        dirty_ = true;
        update_title();
    }

    void delete_current_sheet() {
        if (!smoke_test_) {
            std::wstring q = L"'" + utf8_to_wide(active_sheet_) + L"' 시트를 삭제할까요?\n이 시트를 참조하는 수식은 #REF!가 됩니다. (Ctrl+Z로 되돌릴 수 있습니다)";
            if (MessageBoxW(hwnd_, q.c_str(), L"시트 삭제", MB_YESNO | MB_ICONQUESTION) != IDYES) return;
        }
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.delete_sheet(active_sheet_, err)) {
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"시트 삭제", MB_ICONWARNING);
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
        aegis::ColumnSchema def{"새 열", aegis::StrongType::Any, {}, false, "", 120};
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
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"열 추가", MB_ICONERROR);
            return;
        }
        if (dlg.schema.encrypted) {
            if (!keystore_.encrypt_existing_column(wb_, active_sheet_, new_idx, dlg.schema.key_id, dlg.passphrase, err)) {
                MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"열 암호화", MB_ICONWARNING);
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
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"열 설정을 적용할 수 없습니다", MB_ICONWARNING);
            return;
        }
        if (dlg.encryption_changed) {
            if (dlg.schema.encrypted) {
                if (!keystore_.encrypt_existing_column(wb_, active_sheet_, col_idx, dlg.schema.key_id, dlg.passphrase, err)) {
                    MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"암호화 실패", MB_ICONWARNING);
                    return;
                }
            } else {
                if (!keystore_.decrypt_column_to_plaintext(wb_, active_sheet_, col_idx, err)) {
                    MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"복호화 실패", MB_ICONWARNING);
                    return;
                }
            }
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "열 설정을 변경했습니다: '" + next.name + "'";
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
            status_msg_ = "이 통합 문서에는 암호화된 열이 없습니다";
            return;
        }

        auto pass = aegis::gui::prompt_text_dialog(
            hwnd_,
            L"암호화 열 잠금 해제",
            L"키 '" + utf8_to_wide(target_key) + L"'의 암호:",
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
            status_msg_ = "'" + target_key + "' 키의 암호가 올바르지 않습니다";
            MessageBoxW(hwnd_, L"암호가 올바르지 않습니다 (AES-GCM 인증 태그 검증 실패).", L"잠금 해제 실패", MB_ICONERROR);
            return;
        }
        // Older files used row-bound AAD: upgrade them now so edits can never orphan ciphertext
        std::string up_err;
        wb_.upgrade_legacy_encryption(up_err);
        sync_formula_bar();
        status_msg_ = "'" + target_key + "' 키 잠금 해제 (사람 화면만 복호화, AI(MCP)에는 계속 가려짐)";
    }

    void lock_all_keys() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        keystore_.lock_all();
        wb_.clear_undo_history();
        sync_formula_bar();
        status_msg_ = "모든 암호화 키를 잠그고 메모리에서 지웠습니다";
    }

    void insert_row_above() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.insert_row(active_sheet_, active_.row, err)) {
            status_msg_ = "행 삽입 실패: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"행 삽입", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = std::to_string(active_.row + 1) + "행에 새 행을 삽입했습니다 (수식 참조 자동 조정)";
    }

    void delete_current_row() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.delete_row(active_sheet_, active_.row, err)) {
            status_msg_ = "행 삭제 실패: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"행 삭제", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = std::to_string(active_.row + 1) + "행을 삭제했습니다 (Ctrl+Z로 되돌리기)";
    }

    void sort_current_col(bool asc) {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.sort_sheet_by_column(active_sheet_, active_.col, asc, err, header_rows_for_sort())) {
            status_msg_ = "정렬할 수 없습니다: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"정렬", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = std::string(asc ? "오름차순" : "내림차순") + "으로 정렬했습니다 (Ctrl+Z로 되돌리기)";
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
        active_sheet_ = "Functions";
        anchor_ = active_ = {0, 5};
        sync_formula_bar();
        status_msg_ = "예제 통합 문서를 불러왔습니다 (Employees!Salary 암호: '" + std::string(kDemoPass) + "')";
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
        std::snprintf(msg, sizeof(msg), "2,000,000행 생성 + AVX2 집계: %.1f ms", ms);
        status_msg_ = msg;
    }

    void simulate_ai_patch() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.get_sheet("Sales")) {
            status_msg_ = "먼저 예제 통합 문서를 불러오세요 (또는 MCP로 AI를 연결)";
            return;
        }
        auto prop = gk_.propose_batch_patch(
            make_agent_token(), "", "Sample AI proposal: update Sales Qty",
            {{"Sales", {0, 2}, "180"}, {"Sales", {2, 2}, "250"}});
        if (prop.ok) {
            inspector_open_ = true;
            tab_ = InspectorTab::AiDiff;
            layout_child_controls();
            status_msg_ = "AI 제안 '" + prop.branch_name + "' 대기 중 (연쇄 수식 영향 " +
                          std::to_string(prop.diff.cascaded_changes.size()) + "건)";
        } else {
            status_msg_ = "AI 제안 차단: " + prop.error;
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
            ? ("SQL 결과 " + std::to_string(sql_result_.rows.size()) + "행")
            : ("SQL 오류: " + sql_result_.error);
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
            status_msg_ = "SQL 결과를 'SqlView' 시트로 만들었습니다";
        }
    }

    void toggle_pipe_server() {
        if (pipe_server_.is_running()) {
            pipe_server_.stop();
            status_msg_ = "MCP 파이프 서버를 중지했습니다";
        } else {
            std::string err;
            if (pipe_server_.start("AegisSheet_Live", err)) {
                status_msg_ = "MCP 파이프 실행 중: " + pipe_server_.full_pipe_path() + " (현재 사용자만 접근 가능)";
            } else {
                status_msg_ = "파이프 오류: " + err;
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
        status_msg_ = "MCP 서버 설정 JSON을 클립보드에 복사했습니다";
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
        constexpr float TOOLBAR_H = kToolbarH;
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
        add_tb(HIT_BTN_NEW, 52, L"새 문서", br_btn_);
        add_tb(HIT_BTN_OPEN, 44, L"열기", br_btn_);
        add_tb(HIT_BTN_SAVE, 44, L"저장", dirty_ ? br_accent_ : br_btn_);
        add_tb(HIT_BTN_XLSX, 92, L"Excel 내보내기", br_btn_);
        add_tb(HIT_BTN_CSV, 88, L"CSV 가져오기", br_btn_);
        add_tb(HIT_BTN_ADD_COL, 52, L"+ 열", br_btn_);
        add_tb(HIT_BTN_SCHEMA, 62, L"열 설정", br_btn_);
        bool any_unlocked = !keystore_.all_key_metadata().empty() &&
                            keystore_.is_unlocked(keystore_.all_key_metadata().begin()->first);
        add_tb(HIT_BTN_LOCK_TOGGLE, 76, any_unlocked ? L"키 잠그기" : L"잠금 해제",
               any_unlocked ? br_amber_ : br_btn_);
        add_tb(HIT_BTN_UNDO, 62, L"실행 취소", wb_.can_undo() ? br_btn_ : br_input_);
        add_tb(HIT_BTN_REDO, 62, L"다시 실행", wb_.can_redo() ? br_btn_ : br_input_);
        add_tb(HIT_BTN_FIND, 44, L"찾기", br_btn_);
        add_tb(HIT_BTN_PIPE, 78, pipe_server_.is_running() ? L"MCP: 켜짐" : L"MCP 파이프",
               pipe_server_.is_running() ? br_green_ : br_btn_);
        add_tb(HIT_BTN_INSP_TOGGLE, 84, inspector_open_ ? L"검사기 숨기기" : L"검사기", br_btn_);

        // Formatting row
        rt_->DrawLine(D2D1::Point2F(0, 39.5f), D2D1::Point2F(W, 39.5f), br_grid_line_, 1.0f);
        const aegis::CellStyle* act_style = wb_.cell_style(active_sheet_, active_);
        const aegis::Sheet* act_sheet = wb_.get_sheet(active_sheet_);
        float fx = 8.0f;
        auto add_fmt = [&](int id, float bw, const std::wstring& lbl, bool on, IDWriteTextFormat* tf = nullptr) {
            if (fx + bw >= W - 4.0f) return;
            D2D1_RECT_F rc = D2D1::RectF(fx, 44.0f, fx + bw, 71.0f);
            rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 4.0f, 4.0f), on ? br_accent_ : br_btn_);
            rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 4.0f, 4.0f), br_grid_line_, 1.0f);
            rt_->DrawText(lbl.c_str(), static_cast<UINT32>(lbl.size()), tf ? tf : cell_format(false, false, 1),
                          D2D1::RectF(fx + 2.0f, 49.0f, fx + bw - 2.0f, 70.0f), br_text_);
            hits_.push_back({rc, id});
            fx += bw + 4.0f;
        };
        auto sep = [&]() { fx += 8.0f; };
        add_fmt(HIT_FMT_BOLD, 28, L"B", act_style && act_style->bold, cell_format(true, false, 1));
        add_fmt(HIT_FMT_ITALIC, 28, L"I", act_style && act_style->italic, cell_format(false, true, 1));
        add_fmt(HIT_FMT_UNDERLINE, 28, L"U", act_style && act_style->underline);
        {
            add_fmt(HIT_FMT_FONT_COLOR, 54, L"글자색", false);
            rt_->FillRectangle(D2D1::RectF(fx - 50.0f, 66.0f, fx - 8.0f, 69.0f), dyn_brush(last_font_color_));
            add_fmt(HIT_FMT_FILL, 54, L"채우기", false);
            rt_->FillRectangle(D2D1::RectF(fx - 50.0f, 66.0f, fx - 8.0f, 69.0f), dyn_brush(last_fill_color_));
        }
        add_fmt(HIT_FMT_CLEAR, 72, L"서식 지우기", false);
        sep();
        const std::string nf = act_style ? act_style->num_format : std::string();
        add_fmt(HIT_NF_GENERAL, 40, L"일반", nf.empty());
        add_fmt(HIT_NF_THOUSANDS, 52, L"#,##0", nf == "#,##0");
        add_fmt(HIT_NF_DEC2, 40, L"0.00", nf == "#,##0.00");
        add_fmt(HIT_NF_PERCENT, 30, L"%", nf == "0.0%");
        add_fmt(HIT_NF_WON, 30, L"₩", nf == "₩#,##0");
        add_fmt(HIT_NF_DATE, 40, L"날짜", nf == "yyyy-mm-dd");
        sep();
        const aegis::HAlign al = act_style ? act_style->align : aegis::HAlign::General;
        add_fmt(HIT_AL_LEFT, 40, L"왼쪽", al == aegis::HAlign::Left);
        add_fmt(HIT_AL_CENTER, 50, L"가운데", al == aegis::HAlign::Center);
        add_fmt(HIT_AL_RIGHT, 50, L"오른쪽", al == aegis::HAlign::Right);
        sep();
        add_fmt(HIT_CF, 84, L"조건부 서식 ▾", false);
        add_fmt(HIT_FILTER_TOGGLE, 50, L"필터", act_sheet && act_sheet->filter.active);
        add_fmt(HIT_CHART, 60, L"차트 ▾", false);
        sep();
        add_fmt(HIT_COL_INSERT, 62, L"열 삽입", false);
        add_fmt(HIT_COL_DELETE, 62, L"열 삭제", false);

        // 2. Formula Bar Background (native EDIT sits at x=146..split_x-14)
        rt_->FillRectangle(D2D1::RectF(0, TOOLBAR_H, W, TOOLBAR_H + FORMULA_H), br_header_);
        std::string coord_lbl = active_sheet_ + "!" + active_.to_a1();
        draw_txt(utf8_to_wide(coord_lbl), D2D1::RectF(10, TOOLBAR_H + 6, 140, TOOLBAR_H + 26), br_sel_border_, txt_bold_);
        D2D1_RECT_F fbox = D2D1::RectF(142, TOOLBAR_H + 3, split_x - 10, TOOLBAR_H + FORMULA_H - 3);
        rt_->FillRoundedRectangle(D2D1::RoundedRect(fbox, 3, 3), br_input_);
        rt_->DrawRoundedRectangle(D2D1::RoundedRect(fbox, 3, 3), br_grid_line_, 1.0f);

        // 3. Virtualized Grid
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        refresh_filter_view();
        uint32_t ncols = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;
        uint64_t total_rows = view_total();
        auto [sel_s, sel_e] = selection_bounds();

        grid_rect_ = D2D1::RectF(0, grid_top, grid_right, grid_bottom);
        rt_->PushAxisAlignedClip(grid_rect_, D2D1_ANTIALIAS_MODE_ALIASED);
        rt_->FillRectangle(D2D1::RectF(0, grid_top, grid_right, grid_top + COL_HDR_H), br_header_);

        auto get_col_w = [&](uint32_t c) -> float {
            if (sh && c < sh->columns.size()) return static_cast<float>(sh->columns[c].schema.width_px);
            return 132.0f;
        };
        // x of a column's left edge (may be negative / off-screen)
        auto col_left = [&](uint32_t c) -> float {
            float x = ROW_HDR_W;
            if (c >= scroll_col_) {
                for (uint32_t k = scroll_col_; k < c; ++k) x += get_col_w(k);
            } else {
                for (uint32_t k = c; k < scroll_col_; ++k) x -= get_col_w(k);
            }
            return x;
        };
        auto row_top = [&](uint64_t r) -> float {
            const double v = static_cast<double>(row_to_view(r)) - static_cast<double>(scroll_row_);
            return grid_top + COL_HDR_H + static_cast<float>(v) * ROW_H;
        };

        std::vector<std::pair<uint32_t, std::pair<float, float>>> vis_col_spans;
        float cx = ROW_HDR_W;
        for (uint32_t c = scroll_col_; c < ncols && cx < grid_right; ++c) {
            float cw = get_col_w(c);
            float x1 = cx + cw;
            vis_col_spans.push_back({c, {cx, x1}});
            col_headers_.push_back({c, D2D1::RectF(cx, grid_top, x1 - 4.0f, grid_top + COL_HDR_H)});
            col_borders_.push_back({c, x1});

            std::string letter = aegis::CellCoord{0, c}.to_a1();
            while (!letter.empty() && letter.back() >= '0' && letter.back() <= '9') letter.pop_back();
            std::string hdr = letter;
            if (sh && c < sh->columns.size()) {
                // Excel-like: plain letters for ordinary columns; name/type/unit/lock only when customised
                const auto& sc = sh->columns[c].schema;
                if (sc.name != letter) hdr += "  " + sc.name;
                std::string extra;
                if (sc.type != aegis::StrongType::Any) extra += std::string(aegis::to_string(sc.type));
                std::string u = sc.unit.to_string();
                if (!u.empty()) extra += (extra.empty() ? "" : "·") + u;
                if (sc.encrypted) extra += (extra.empty() ? "" : "·") + std::string("🔒");
                if (!extra.empty()) hdr += " [" + extra + "]";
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
        const bool has_rules = sh && !sh->cond_rules.empty();

        for (uint64_t vr = 0; vr < vis_rows; ++vr) {
            const uint64_t view = scroll_row_ + vr;
            if (view >= total_rows) break;
            const uint64_t r = view_to_row(view);
            float y0 = grid_top + COL_HDR_H + static_cast<float>(vr) * ROW_H;
            float y1 = y0 + ROW_H;

            bool row_sel = (r >= sel_s.row && r <= sel_e.row);
            rt_->FillRectangle(D2D1::RectF(0, y0, ROW_HDR_W, y1), row_sel ? br_sel_ : br_header_);
            const bool filtered_row = filt_on_ && sh && r > sh->filter.header_row && r < sh->max_row;
            draw_txt(std::to_wstring(r + 1), D2D1::RectF(6, y0 + 5, ROW_HDR_W - 4, y1 - 2), filtered_row ? br_sel_border_ : br_muted_, txt_small_);
            rt_->DrawLine(D2D1::Point2F(0, y1), D2D1::Point2F(grid_right, y1), br_grid_line_, 1.0f);

            for (const auto& [c, span] : vis_col_spans) {
                float x0 = span.first;
                float x1 = span.second;
                aegis::CellValue cv;
                aegis::CellStyle st;
                const bool in_sheet = sh && c < sh->columns.size();
                if (in_sheet) {
                    cv = wb_.get_cell_value(active_sheet_, {r, c}, false);
                    if (const aegis::CellStyle* base = wb_.cell_style(active_sheet_, {r, c})) st = *base;
                    if (has_rules) st = wb_.effective_style(active_sheet_, {r, c}, cv);
                }
                if (st.fill_color) rt_->FillRectangle(D2D1::RectF(x0 + 0.5f, y0 + 0.5f, x1 - 0.5f, y1 - 0.5f), dyn_brush(*st.fill_color));
                if (r >= sel_s.row && r <= sel_e.row && c >= sel_s.col && c <= sel_e.col) {
                    rt_->FillRectangle(D2D1::RectF(x0, y0, x1, y1), br_sel_);
                }
                if (r == active_.row && c == active_.col) {
                    rt_->DrawRectangle(D2D1::RectF(x0 + 1, y0 + 1, x1 - 1, y1 - 1), br_sel_border_, 1.8f);
                }
                if (!in_sheet) continue;
                const std::string disp = st.num_format.empty() ? cv.to_display_string(true) : aegis::format_with_pattern(cv, st.num_format);
                float text_right = std::min(x1, grid_right) - 6.0f;
                const bool filter_hdr = sh->filter.active && r == sh->filter.header_row && c >= sh->filter.c0 && c <= sh->filter.c1;
                if (filter_hdr) {
                    // AutoFilter dropdown button (highlighted when the column has a criterion)
                    const bool on = sh->filter.criteria.count(c) > 0;
                    D2D1_RECT_F b = D2D1::RectF(x1 - 18.0f, y0 + 4.0f, x1 - 3.0f, y1 - 4.0f);
                    rt_->FillRoundedRectangle(D2D1::RoundedRect(b, 2, 2), on ? br_accent_ : br_btn_);
                    draw_txt(L"▾", D2D1::RectF(b.left + 2, b.top - 1, b.right, b.bottom), br_text_, txt_small_);
                    hits_.push_back({b, HIT_FILTER_BASE + static_cast<int>(c)});
                    text_right = std::min(text_right, x1 - 22.0f);
                }
                if (disp.empty()) continue;
                // Text colour: explicit colour > contrast against fill > errors red > theme default
                ID2D1SolidColorBrush* tbr = br_text_;
                if (st.font_color && !(luminance(*st.font_color) < 0.25f && !st.fill_color)) tbr = dyn_brush(*st.font_color);
                else if (st.fill_color) tbr = dyn_brush(luminance(*st.fill_color) > 0.6f ? 0x111827 : 0xF8FAFC);
                else if (cv.is_error()) tbr = br_red_;
                int align = 0;
                if (st.align == aegis::HAlign::Center) align = 1;
                else if (st.align == aegis::HAlign::Right) align = 2;
                else if (st.align == aegis::HAlign::General && (cv.is_numeric() || cv.is_date())) align = 2;
                IDWriteTextFormat* fmt = cell_format(st.bold, st.italic, align);
                const std::wstring wtxt = utf8_to_wide(disp);
                const D2D1_RECT_F trc = D2D1::RectF(x0 + 6, y0 + 4, std::max(x0 + 8.0f, text_right), y1 - 2);
                if (st.underline) {
                    IDWriteTextLayout* layout = nullptr;
                    if (SUCCEEDED(dw_factory_->CreateTextLayout(wtxt.c_str(), static_cast<UINT32>(wtxt.size()), fmt,
                                                                 trc.right - trc.left, trc.bottom - trc.top, &layout)) && layout) {
                        layout->SetUnderline(TRUE, DWRITE_TEXT_RANGE{0, static_cast<UINT32>(wtxt.size())});
                        rt_->DrawTextLayout(D2D1::Point2F(trc.left, trc.top), layout, tbr);
                        layout->Release();
                    }
                } else {
                    rt_->DrawText(wtxt.c_str(), static_cast<UINT32>(wtxt.size()), fmt, trc, tbr);
                }
            }
        }
        rt_->DrawLine(D2D1::Point2F(ROW_HDR_W, grid_top), D2D1::Point2F(ROW_HDR_W, grid_bottom), br_grid_line_, 1.2f);

        // Dynamic-array spill outline around the active cell's block (like Excel's blue frame)
        if (sh) {
            if (auto anchor = wb_.spill_anchor_of(active_sheet_, active_)) {
                if (auto it = sh->spills.find(*anchor); it != sh->spills.end() && !it->second.blocked) {
                    float sx0 = col_left(anchor->col);
                    float sx1 = col_left(anchor->col + it->second.cols);
                    float sy0 = row_top(anchor->row);
                    float sy1 = row_top(anchor->row + it->second.rows);
                    rt_->DrawRectangle(D2D1::RectF(sx0 + 1, sy0 + 1, sx1 - 1, sy1 - 1), br_sel_border_, 1.5f, dash_stroke_);
                }
            }
        }

        // Charts float over the grid
        chart_rects_.clear();
        if (sh) {
            for (size_t i = 0; i < sh->charts.size(); ++i) {
                const aegis::ChartSpec& ch = sh->charts[i];
                float x0 = col_left(ch.anchor.col) + 4.0f;
                float y0 = row_top(ch.anchor.row) + 4.0f;
                float w = static_cast<float>(ch.width_px);
                float h = static_cast<float>(ch.height_px);
                if (static_cast<int>(i) == selected_chart_ && (dragging_chart_ || resizing_chart_)) {
                    if (dragging_chart_) { x0 += chart_drag_dx_; y0 += chart_drag_dy_; }
                    else { w = std::max(200.0f, w + chart_drag_dx_); h = std::max(140.0f, h + chart_drag_dy_); }
                }
                D2D1_RECT_F rc = D2D1::RectF(x0, y0, x0 + w, y0 + h);
                if (rc.right < ROW_HDR_W || rc.bottom < grid_top || rc.left > grid_right || rc.top > grid_bottom) continue;
                draw_chart(ch, wb_.chart_data(active_sheet_, ch), rc, static_cast<int>(i) == selected_chart_);
                chart_rects_.push_back({i, rc});
            }
        }
        rt_->PopAxisAlignedClip();

        // 4. Draggable Vertical & Horizontal Virtualized Scrollbars
        vscroll_track_ = D2D1::RectF(grid_right, grid_top + COL_HDR_H, split_x, grid_bottom);
        (void)total_rows;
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
            float tw = std::max(68.0f, static_cast<float>(aegis::utf8_length(sname)) * 12.0f + 24.0f);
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
            draw_btn(HIT_TAB_HIST, split_x + 10 + tw, ty, tw, 25, L"변경 기록", tab_ == InspectorTab::GitHistory ? br_accent_ : br_btn_);
            draw_btn(HIT_TAB_DIFF, split_x + 14 + tw * 2, ty, tw, 25, L"AI 제안", tab_ == InspectorTab::AiDiff ? br_accent_ : br_btn_);
            draw_btn(HIT_TAB_SQL, split_x + 18 + tw * 3, ty, tw, 25, L"SQL", tab_ == InspectorTab::Sql ? br_accent_ : br_btn_);
            draw_btn(HIT_TAB_AUDIT, split_x + 22 + tw * 4, ty, tw, 25, L"감사 로그", tab_ == InspectorTab::AuditAndMcp ? br_accent_ : br_btn_);

            D2D1_RECT_F insp_body = D2D1::RectF(split_x + 8, ty + 32, W - 8, H - STATUS_H - 6);
            rt_->PushAxisAlignedClip(insp_body, D2D1_ANTIALIAS_MODE_ALIASED);
            render_inspector(insp_body, draw_txt, draw_btn);
            rt_->PopAxisAlignedClip();
        }

        // 7. Bottom Status Bar + Live Selection Stats
        rt_->FillRectangle(D2D1::RectF(0, H - STATUS_H, W, H), br_header_);
        std::string agg_hud;
        uint64_t sel_cells = (sel_e.row - sel_s.row + 1) * (sel_e.col - sel_s.col + 1);
        if (sel_cells > 1 && sel_cells <= 200'000 && sh) {
            double sum = 0.0;
            uint64_t ncount = 0;
            for (uint64_t r = sel_s.row; r <= sel_e.row; ++r) {
                for (uint32_t c = sel_s.col; c <= sel_e.col; ++c) {
                    if (c < sh->columns.size() && !sh->columns[c].schema.encrypted) {
                        aegis::CellValue v = wb_.get_cell_value(active_sheet_, {r, c}, false);
                        if (v.is_numeric()) {
                            sum += *v.as_double();
                            ++ncount;
                        }
                    }
                }
            }
            char buf[128]{};
            if (ncount > 0) {
                std::snprintf(buf, sizeof(buf), "   |   개수: %llu   합계: %.12g   평균: %.10g",
                              static_cast<unsigned long long>(ncount), sum, sum / static_cast<double>(ncount));
            } else {
                std::snprintf(buf, sizeof(buf), "   |   선택: %llu셀", static_cast<unsigned long long>(sel_cells));
            }
            agg_hud = buf;
        }
        if (filt_on_ && sh) {
            const uint64_t data_rows = sh->max_row > sh->filter.header_row + 1 ? sh->max_row - sh->filter.header_row - 1 : 0;
            const uint64_t shown = filt_rows_.size() > sh->filter.header_row + 1 ? filt_rows_.size() - (sh->filter.header_row + 1) : 0;
            agg_hud += "   |   필터: " + std::to_string(data_rows) + "행 중 " + std::to_string(shown) + "행 표시";
        }
        std::string status_line = status_msg_ + agg_hud;
        draw_txt(utf8_to_wide(status_line), D2D1::RectF(10, H - STATUS_H + 5, W - 200, H - 2), br_text_, txt_small_);

        char right_hud[96]{};
        std::snprintf(right_hud, sizeof(right_hud), "%llu행 | %.1f ms | %s",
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
        out_coord = {view_to_row(scroll_row_ + vr), hit_c};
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

        // 3b. Charts: select, drag to move, drag the bottom-right corner to resize
        for (auto it = chart_rects_.rbegin(); it != chart_rects_.rend(); ++it) {
            const D2D1_RECT_F& rc = it->second;
            if (mx >= rc.left && mx <= rc.right && my >= rc.top && my <= rc.bottom) {
                selected_chart_ = static_cast<int>(it->first);
                resizing_chart_ = (mx >= rc.right - 14.0f && my >= rc.bottom - 14.0f);
                dragging_chart_ = !resizing_chart_;
                chart_drag_start_x_ = mx;
                chart_drag_start_y_ = my;
                chart_drag_dx_ = chart_drag_dy_ = 0.0f;
                SetCapture(hwnd_);
                status_msg_ = "차트 선택됨 - 끌어서 이동, 오른쪽 아래 모서리로 크기 조절, Delete로 삭제, 오른쪽 클릭으로 편집";
                return;
            }
        }
        selected_chart_ = -1;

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
        for (const auto& [idx, rc] : chart_rects_) {
            if (mx >= rc.left && mx <= rc.right && my >= rc.top && my <= rc.bottom) {
                selected_chart_ = static_cast<int>(idx);
                retitle_chart();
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
        if (dragging_chart_ || resizing_chart_) {
            chart_drag_dx_ = mx - chart_drag_start_x_;
            chart_drag_dy_ = my - chart_drag_start_y_;
            return;
        }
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
        if (dragging_chart_ || resizing_chart_) {
            ReleaseCapture();
            finish_chart_drag();
        }
        if (resizing_col_ >= 0 || dragging_vscroll_ || dragging_hscroll_ || dragging_sel_) {
            ReleaseCapture();
        }
        resizing_col_ = -1;
        dragging_vscroll_ = false;
        dragging_hscroll_ = false;
        dragging_sel_ = false;
    }

    void on_rbutton_down(float mx, float my, int screen_x, int screen_y) {
        // Right-click on a chart?
        for (auto it = chart_rects_.rbegin(); it != chart_rects_.rend(); ++it) {
            const D2D1_RECT_F& rc = it->second;
            if (mx >= rc.left && mx <= rc.right && my >= rc.top && my <= rc.bottom) {
                selected_chart_ = static_cast<int>(it->first);
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_CHART_TITLE, L"차트 제목 바꾸기...");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_CHART_COLUMN, L"세로 막대형으로");
                AppendMenuW(m, MF_STRING, CMD_CHART_BAR, L"가로 막대형으로");
                AppendMenuW(m, MF_STRING, CMD_CHART_LINE, L"꺾은선형으로");
                AppendMenuW(m, MF_STRING, CMD_CHART_PIE, L"원형으로");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_CHART_DELETE, L"차트 삭제\tDel");
                TrackPopupMenu(m, TPM_RIGHTBUTTON, screen_x, screen_y, 0, hwnd_, nullptr);
                DestroyMenu(m);
                return;
            }
        }
        // Right-click on sheet tab?
        for (const auto& h : hits_) {
            if (h.id >= HIT_SHEET_BASE && h.id < HIT_FILTER_BASE && mx >= h.rect.left && mx <= h.rect.right && my >= h.rect.top && my <= h.rect.bottom) {
                dispatch_hit(h.id);
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_SHEET_ADD, L"시트 추가...");
                AppendMenuW(m, MF_STRING, CMD_SHEET_RENAME, L"이름 바꾸기...");
                AppendMenuW(m, MF_STRING, CMD_SHEET_DELETE, L"삭제");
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
                AppendMenuW(m, MF_STRING, CMD_COL_SCHEMA, L"열 설정 (이름·형식·단위·암호화)...");
                AppendMenuW(m, MF_STRING, CMD_COL_ADD, L"열 추가...");
                AppendMenuW(m, MF_STRING, CMD_COL_INSERT, L"왼쪽에 열 삽입");
                AppendMenuW(m, MF_STRING, CMD_COL_DELETE, L"열 삭제");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_SORT_ASC, L"오름차순 정렬 (가→하, 0→9)");
                AppendMenuW(m, MF_STRING, CMD_SORT_DESC, L"내림차순 정렬");
                AppendMenuW(m, MF_STRING, CMD_FILTER_COLUMN, L"이 열 필터 조건...");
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
            AppendMenuW(m, MF_STRING, CMD_EDIT_CUT, L"잘라내기\tCtrl+X");
            AppendMenuW(m, MF_STRING, CMD_EDIT_COPY, L"복사\tCtrl+C");
            AppendMenuW(m, MF_STRING, CMD_EDIT_PASTE, L"붙여넣기\tCtrl+V");
            AppendMenuW(m, MF_STRING, CMD_EDIT_CLEAR, L"내용 지우기\tDel");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_EDIT_FILL_DOWN, L"아래로 채우기\tCtrl+D");
            AppendMenuW(m, MF_STRING, CMD_EDIT_FILL_RIGHT, L"오른쪽으로 채우기\tCtrl+R");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_ROW_INSERT, L"위에 행 삽입");
            AppendMenuW(m, MF_STRING, CMD_ROW_DELETE, L"행 삭제");
            AppendMenuW(m, MF_STRING, CMD_COL_INSERT, L"왼쪽에 열 삽입");
            AppendMenuW(m, MF_STRING, CMD_COL_DELETE, L"열 삭제");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_FMT_BOLD, L"굵게\tCtrl+B");
            AppendMenuW(m, MF_STRING, CMD_FMT_FILL, L"채우기 색...");
            AppendMenuW(m, MF_STRING, CMD_FMT_CLEAR, L"서식 지우기");
            AppendMenuW(m, MF_STRING, CMD_CF_ADD, L"조건부 서식 - 셀 강조 규칙...");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_COL_SCHEMA, L"열 설정 (이름·형식·단위·암호화)...");
            AppendMenuW(m, MF_STRING, CMD_VIEW_TAB_HISTORY, L"셀 변경 기록 보기");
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
        refresh_filter_view();
        uint64_t max_r = view_total();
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
            if (vk == 'D') { fill_selection(true); return; }
            if (vk == 'R') { fill_selection(false); return; }
            if (vk == 'B') { on_command(CMD_FMT_BOLD); return; }
            if (vk == 'I') { on_command(CMD_FMT_ITALIC); return; }
            if (vk == 'U') { on_command(CMD_FMT_UNDERLINE); return; }
            if (vk == 'L' && shift) { on_command(CMD_FILTER_TOGGLE); return; }
            if (vk == VK_NEXT || vk == VK_PRIOR) { // Ctrl+PgDn / Ctrl+PgUp: next / previous sheet
                auto names = wb_.sheet_names();
                auto it = std::find(names.begin(), names.end(), active_sheet_);
                size_t idx = (it == names.end()) ? 0 : static_cast<size_t>(it - names.begin());
                idx = (vk == VK_NEXT) ? (idx + 1) % names.size() : (idx + names.size() - 1) % names.size();
                active_sheet_ = names[idx];
                anchor_ = active_ = {0, 0};
                scroll_row_ = 0;
                scroll_col_ = 0;
                selected_chart_ = -1;
                sync_formula_bar();
                return;
            }
            if (vk == 'A') { select_all(); return; }
            if (vk == VK_HOME) {
                anchor_ = active_ = {0, 0};
                scroll_row_ = 0;
                scroll_col_ = 0;
                sync_formula_bar();
                return;
            }
        }
        if (vk == VK_F1) { show_shortcuts(); return; }

        if (vk == VK_DELETE) {
            if (selected_chart_ >= 0) on_command(CMD_CHART_DELETE);
            else clear_selection();
            return;
        }
        if (vk == VK_UP) { move_selection(-1, 0, shift); return; }
        if (vk == VK_DOWN) { move_selection(1, 0, shift); return; }
        if (vk == VK_LEFT) { move_selection(0, -1, shift); return; }
        if (vk == VK_RIGHT) { move_selection(0, 1, shift); return; }
        if (vk == VK_TAB) { move_selection(0, shift ? -1 : 1, false); return; }
        if (vk == VK_PRIOR) { move_selection(-20, 0, shift); return; }
        if (vk == VK_NEXT) { move_selection(20, 0, shift); return; }
        if (vk == VK_HOME) {
            active_ = {active_.row, 0};
            if (!shift) anchor_ = active_;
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
            case CMD_FILE_IMPORT_XLSX: import_xlsx_sheets_interactive(); break;
            case CMD_FILE_EXPORT_XLSX: export_xlsx_interactive(); break;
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
            case CMD_FMT_BOLD: toggle_font_flag(0); break;
            case CMD_FMT_ITALIC: toggle_font_flag(1); break;
            case CMD_FMT_UNDERLINE: toggle_font_flag(2); break;
            case CMD_FMT_FONT_COLOR: pick_color(true); break;
            case CMD_FMT_FILL: pick_color(false); break;
            case CMD_FMT_CLEAR: clear_formats(); break;
            case CMD_NF_GENERAL: set_number_format(""); break;
            case CMD_NF_THOUSANDS: set_number_format("#,##0"); break;
            case CMD_NF_DEC2: set_number_format("#,##0.00"); break;
            case CMD_NF_PERCENT: set_number_format("0.0%"); break;
            case CMD_NF_WON: set_number_format("₩#,##0"); break;
            case CMD_NF_DATE: set_number_format("yyyy-mm-dd"); break;
            case CMD_NF_CUSTOM: custom_number_format(); break;
            case CMD_AL_LEFT: set_alignment(aegis::HAlign::Left); break;
            case CMD_AL_CENTER: set_alignment(aegis::HAlign::Center); break;
            case CMD_AL_RIGHT: set_alignment(aegis::HAlign::Right); break;
            case CMD_CF_ADD: add_conditional_format(); break;
            case CMD_CF_CLEAR_SEL: clear_conditional_formats(false); break;
            case CMD_CF_CLEAR_ALL: clear_conditional_formats(true); break;
            case CMD_FILTER_TOGGLE: toggle_filter(); break;
            case CMD_FILTER_COLUMN: filter_column_dialog(active_.col); break;
            case CMD_FILTER_CLEAR_CRITERIA: clear_filter_criteria(); break;
            case CMD_CHART_COLUMN: chart_command(aegis::ChartType::Column); break;
            case CMD_CHART_BAR: chart_command(aegis::ChartType::Bar); break;
            case CMD_CHART_LINE: chart_command(aegis::ChartType::Line); break;
            case CMD_CHART_PIE: chart_command(aegis::ChartType::Pie); break;
            case CMD_CHART_DELETE: delete_selected_chart(); break;
            case CMD_CHART_TITLE: retitle_chart(); break;
            case CMD_COL_INSERT: insert_column_left(); break;
            case CMD_COL_DELETE: delete_current_column(); break;
            case CMD_EDIT_FILL_DOWN: fill_selection(true); break;
            case CMD_EDIT_FILL_RIGHT: fill_selection(false); break;
            case CMD_EDIT_SELECT_ALL: select_all(); break;
            case CMD_HELP_FUNCTIONS: show_function_list(); break;
            case CMD_HELP_SHORTCUTS: show_shortcuts(); break;
            case CMD_HELP_ABOUT: show_about(); break;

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
                    ? "감사 로그 SHA-256 체인 검증 완료"
                    : "경고: 감사 로그 변조가 감지되었습니다!";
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

    // ------------------------------------------------------------------------
    // Formatting
    // ------------------------------------------------------------------------
    void format_selection(const std::function<void(aegis::CellStyle&)>& mutate, const std::string& label) {
        auto [s, e] = selection_bounds();
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.apply_style(active_sheet_, s, e, mutate, label, err)) {
            status_msg_ = "서식 적용 실패: " + err;
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = label + " (" + s.to_a1() + ":" + e.to_a1() + ")";
    }

    void toggle_font_flag(int which) {
        const aegis::CellStyle* cur = wb_.cell_style(active_sheet_, active_);
        const bool on = cur && (which == 0 ? cur->bold : which == 1 ? cur->italic : cur->underline);
        static const char* kNames[] = {"굵게", "기울임꼴", "밑줄"};
        format_selection([which, on](aegis::CellStyle& st) {
            if (which == 0) st.bold = !on;
            else if (which == 1) st.italic = !on;
            else st.underline = !on;
        }, std::string(kNames[which]) + (on ? " 해제" : " 적용"));
    }

    std::optional<uint32_t> choose_color(uint32_t initial) {
        CHOOSECOLORW cc{};
        cc.lStructSize = sizeof(cc);
        cc.hwndOwner = hwnd_;
        cc.lpCustColors = custom_colors_;
        cc.rgbResult = RGB((initial >> 16) & 0xFF, (initial >> 8) & 0xFF, initial & 0xFF);
        cc.Flags = CC_FULLOPEN | CC_RGBINIT;
        if (!ChooseColorW(&cc)) return std::nullopt;
        return (static_cast<uint32_t>(GetRValue(cc.rgbResult)) << 16) | (static_cast<uint32_t>(GetGValue(cc.rgbResult)) << 8) |
               GetBValue(cc.rgbResult);
    }

    void pick_color(bool font) {
        auto c = choose_color(font ? last_font_color_ : last_fill_color_);
        if (!c) return;
        if (font) {
            last_font_color_ = *c;
            format_selection([c](aegis::CellStyle& st) { st.font_color = *c; }, "글꼴 색 적용");
        } else {
            last_fill_color_ = *c;
            format_selection([c](aegis::CellStyle& st) { st.fill_color = *c; }, "채우기 색 적용");
        }
    }

    void clear_formats() {
        auto [s, e] = selection_bounds();
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.clear_formatting(active_sheet_, s, e, err)) {
            status_msg_ = "서식 지우기 실패: " + err;
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = "서식을 지웠습니다 (" + s.to_a1() + ":" + e.to_a1() + ")";
    }

    void set_number_format(const std::string& fmt) {
        format_selection([fmt](aegis::CellStyle& st) { st.num_format = fmt; }, fmt.empty() ? "표시 형식: 일반" : "표시 형식: " + fmt);
    }

    void custom_number_format() {
        const aegis::CellStyle* cur = wb_.cell_style(active_sheet_, active_);
        auto f = aegis::gui::prompt_text_dialog(hwnd_, L"사용자 지정 표시 형식",
                                                L"형식 (예: #,##0\"원\"   0.000   yyyy년 m월 d일 (aaa)   #,##0;[빨강]-#,##0):",
                                                cur ? cur->num_format : std::string("#,##0"), false);
        if (!f) return;
        set_number_format(std::string(aegis::trim_sv(*f)));
    }

    void set_alignment(aegis::HAlign al) {
        format_selection([al](aegis::CellStyle& st) { st.align = al; }, "맞춤 변경");
    }

    void add_conditional_format() {
        auto [s, e] = selection_bounds();
        auto crit = aegis::gui::prompt_text_dialog(
            hwnd_, L"조건부 서식 - 셀 강조 규칙",
            L"강조할 조건 (>=1000, <0, 서울, *역*, 서울|부산, <>):", ">=1000", false);
        if (!crit) return;
        auto color = choose_color(0xFFC7CE);
        if (!color) return;
        aegis::CondRule rule{s, e, std::string(aegis::trim_sv(*crit)), {}};
        rule.style.fill_color = *color;
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.add_cond_rule(active_sheet_, rule, err)) {
            status_msg_ = "조건부 서식 실패: " + err;
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = "조건부 서식 추가: " + s.to_a1() + ":" + e.to_a1() + " 에서 '" + rule.criterion + "'인 셀 강조";
    }

    void clear_conditional_formats(bool whole_sheet) {
        auto [s, e] = selection_bounds();
        if (whole_sheet) {
            s = {0, 0};
            e = {aegis::kWholeColumnLastRow, 16383};
        }
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        wb_.clear_cond_rules(active_sheet_, s, e, err);
        dirty_ = true;
        update_title();
        status_msg_ = whole_sheet ? "시트의 조건부 서식 규칙을 모두 지웠습니다" : "선택 영역의 조건부 서식 규칙을 지웠습니다";
    }

    // ------------------------------------------------------------------------
    // AutoFilter
    // ------------------------------------------------------------------------
    // Contiguous non-empty block around the active cell (Excel's "current region")
    std::pair<aegis::CellCoord, aegis::CellCoord> current_region() const {
        auto [s, e] = selection_bounds();
        if (!(s == e)) return {s, e};
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return {s, e};
        auto filled = [&](uint64_t r, uint32_t c) {
            return c < sh->columns.size() && !wb_.get_cell_value(active_sheet_, {r, c}, false).is_empty();
        };
        uint64_t r0 = s.row, r1 = s.row;
        uint32_t c0 = s.col, c1 = s.col;
        for (bool grew = true; grew;) {
            grew = false;
            auto row_has = [&](uint64_t r) { for (uint32_t c = c0; c <= c1; ++c) if (filled(r, c)) return true; return false; };
            auto col_has = [&](uint32_t c) { for (uint64_t r = r0; r <= r1; ++r) if (filled(r, c)) return true; return false; };
            if (r0 > 0 && row_has(r0 - 1)) { --r0; grew = true; }
            if (r1 + 1 < sh->max_row && r1 - r0 < 100'000 && row_has(r1 + 1)) { ++r1; grew = true; }
            if (c0 > 0 && col_has(c0 - 1)) { --c0; grew = true; }
            if (c1 + 1 < sh->columns.size() && c1 - c0 < 200 && col_has(c1 + 1)) { ++c1; grew = true; }
        }
        return {aegis::CellCoord{r0, c0}, aegis::CellCoord{r1, c1}};
    }

    uint64_t header_rows_for_sort() const {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return 0;
        if (sh->filter.active) return sh->filter.header_row + 1;
        // Excel's "my data has headers" guess: a bold first row, or a text-only first row above numbers
        bool any = false, all_text = true, bold = false, numbers_below = false;
        for (uint32_t c = 0; c < sh->columns.size(); ++c) {
            aegis::CellValue v = wb_.get_cell_value(active_sheet_, {0, c}, false);
            if (const aegis::CellStyle* st = wb_.cell_style(active_sheet_, {0, c}); st && st->bold) bold = true;
            if (v.is_empty()) continue;
            any = true;
            if (!v.is_string()) all_text = false;
            aegis::CellValue below = wb_.get_cell_value(active_sheet_, {1, c}, false);
            if (below.is_numeric() || below.is_date()) numbers_below = true;
        }
        return (any && (bold || (all_text && numbers_below))) ? 1 : 0;
    }

    void toggle_filter() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        if (sh->filter.active) {
            wb_.clear_filter(active_sheet_, err);
            status_msg_ = "필터를 껐습니다";
        } else {
            auto [s, e] = current_region();
            if (s == e) {
                status_msg_ = "필터를 적용할 데이터(머리글 행 포함)를 선택하세요";
                return;
            }
            wb_.set_filter(active_sheet_, s.row, s.col, e.col, err);
            status_msg_ = std::to_string(s.row + 1) + "행을 머리글로 필터를 켰습니다 - 머리글의 ▾ 단추로 조건을 지정하세요";
        }
        scroll_row_ = 0;
        dirty_ = true;
        update_title();
    }

    void filter_column_dialog(uint32_t col) {
        std::string err;
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh || !sh->filter.active) {
            status_msg_ = "먼저 필터를 켜세요 (Ctrl+Shift+L)";
            return;
        }
        if (col < sh->filter.c0 || col > sh->filter.c1) {
            status_msg_ = "필터 범위 밖의 열입니다";
            return;
        }
        // Offer a few distinct values as a hint, like Excel's checklist
        std::vector<std::string> samples;
        for (uint64_t r = sh->filter.header_row + 1; r < sh->max_row && samples.size() < 8; ++r) {
            std::string v = wb_.get_display_value(active_sheet_, {r, col}, false);
            if (!v.empty() && std::find(samples.begin(), samples.end(), v) == samples.end()) samples.push_back(v);
        }
        std::string hint;
        for (size_t i = 0; i < samples.size(); ++i) hint += (i ? ", " : "") + samples[i];
        std::string current;
        if (auto it = sh->filter.criteria.find(col); it != sh->filter.criteria.end()) current = it->second;
        std::wstring label = L"표시할 조건 (비우면 모두 표시). 예: 서울|부산, >=1000, *역*\\n값: " + utf8_to_wide(hint);
        auto crit = aegis::gui::prompt_text_dialog(hwnd_, L"필터 - " + utf8_to_wide(sh->columns[col].schema.name), label, current, false);
        if (!crit) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.set_filter_criterion(active_sheet_, col, std::string(aegis::trim_sv(*crit)), err)) {
            status_msg_ = "필터 실패: " + err;
            return;
        }
        scroll_row_ = 0;
        refresh_filter_view();
        if (!active_.row || wb_.row_hidden(*wb_.get_sheet(active_sheet_), active_.row)) anchor_ = active_ = {sh->filter.header_row, col};
        dirty_ = true;
        update_title();
        status_msg_ = aegis::trim_sv(*crit).empty() ? "필터 조건을 지웠습니다" : "필터 적용: " + std::string(aegis::trim_sv(*crit));
    }

    void clear_filter_criteria() {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh || !sh->filter.active) return;
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const auto header = sh->filter.header_row;
        const auto c0 = sh->filter.c0, c1 = sh->filter.c1;
        wb_.set_filter(active_sheet_, header, c0, c1, err);
        dirty_ = true;
        status_msg_ = "필터 조건을 모두 지웠습니다";
    }

    // ------------------------------------------------------------------------
    // Charts
    // ------------------------------------------------------------------------
    void chart_command(aegis::ChartType type) {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        if (selected_chart_ >= 0 && static_cast<size_t>(selected_chart_) < sh->charts.size()) {
            aegis::ChartSpec ch = sh->charts[static_cast<size_t>(selected_chart_)];
            ch.type = type;
            wb_.update_chart(active_sheet_, static_cast<size_t>(selected_chart_), ch, err);
            dirty_ = true;
            status_msg_ = "차트 종류를 바꿨습니다";
            return;
        }
        auto [s, e] = current_region();
        if (s == e && wb_.get_cell_value(active_sheet_, s, false).is_empty()) {
            status_msg_ = "차트로 만들 데이터를 선택하세요 (첫 행: 계열 이름, 첫 열: 항목)";
            return;
        }
        aegis::ChartSpec ch;
        ch.type = type;
        ch.data_start = s;
        ch.data_end = e;
        ch.anchor = {s.row, e.col + 2};
        auto cd = wb_.chart_data(active_sheet_, ch);
        if (cd.series.size() == 1) ch.title = cd.series[0].name;
        if (!wb_.add_chart(active_sheet_, ch, err)) {
            status_msg_ = "차트 삽입 실패: " + err;
            return;
        }
        selected_chart_ = static_cast<int>(sh->charts.size() - 1);
        dirty_ = true;
        update_title();
        status_msg_ = "차트를 삽입했습니다 (" + s.to_a1() + ":" + e.to_a1() + ") - 데이터를 바꾸면 차트도 바로 바뀝니다";
    }

    void delete_selected_chart() {
        if (selected_chart_ < 0) return;
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (wb_.remove_chart(active_sheet_, static_cast<size_t>(selected_chart_), err)) {
            status_msg_ = "차트를 삭제했습니다 (Ctrl+Z로 되돌리기)";
            dirty_ = true;
            update_title();
        }
        selected_chart_ = -1;
    }

    void retitle_chart() {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh || selected_chart_ < 0 || static_cast<size_t>(selected_chart_) >= sh->charts.size()) return;
        aegis::ChartSpec ch = sh->charts[static_cast<size_t>(selected_chart_)];
        auto t = aegis::gui::prompt_text_dialog(hwnd_, L"차트 제목", L"차트 제목:", ch.title, false);
        if (!t) return;
        ch.title = *t;
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        wb_.update_chart(active_sheet_, static_cast<size_t>(selected_chart_), ch, err);
        dirty_ = true;
        update_title();
    }

    void finish_chart_drag() {
        const bool moved = dragging_chart_;
        const bool resized = resizing_chart_;
        dragging_chart_ = resizing_chart_ = false;
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh || selected_chart_ < 0 || static_cast<size_t>(selected_chart_) >= sh->charts.size()) return;
        if (std::abs(chart_drag_dx_) < 3.0f && std::abs(chart_drag_dy_) < 3.0f) return;
        aegis::ChartSpec ch = sh->charts[static_cast<size_t>(selected_chart_)];
        if (moved) {
            for (const auto& [idx, rc] : chart_rects_) {
                if (static_cast<int>(idx) != selected_chart_) continue;
                aegis::CellCoord hit{};
                if (hit_grid_cell(std::max(rc.left + 2.0f, grid_rect_.left + 66.0f), std::max(rc.top + 2.0f, grid_rect_.top + 34.0f), hit)) {
                    ch.anchor = hit;
                }
            }
        } else if (resized) {
            ch.width_px = static_cast<uint32_t>(std::max(200.0f, static_cast<float>(ch.width_px) + chart_drag_dx_));
            ch.height_px = static_cast<uint32_t>(std::max(140.0f, static_cast<float>(ch.height_px) + chart_drag_dy_));
        }
        chart_drag_dx_ = chart_drag_dy_ = 0.0f;
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        wb_.update_chart(active_sheet_, static_cast<size_t>(selected_chart_), ch, err);
        dirty_ = true;
        update_title();
    }

    void draw_chart(const aegis::ChartSpec& ch, const aegis::ChartData& cd, D2D1_RECT_F rc, bool selected) {
        static const uint32_t kPalette[] = {0x4E79A7, 0xF28E2B, 0xE15759, 0x76B7B2, 0x59A14F, 0xEDC948, 0xB07AA1, 0xFF9DA7};
        rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 6, 6), dyn_brush(0x1B2537));
        rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 6, 6), selected ? br_sel_border_ : br_grid_line_, selected ? 2.0f : 1.0f);
        float top = rc.top + 8.0f;
        if (!ch.title.empty()) {
            draw_text_c(utf8_to_wide(ch.title), D2D1::RectF(rc.left + 8, top, rc.right - 8, top + 20), br_text_, cell_format(true, false, 1));
            top += 24.0f;
        }
        const bool pie = ch.type == aegis::ChartType::Pie;
        const size_t nser = pie ? std::min<size_t>(cd.series.size(), 1) : cd.series.size();
        const size_t ncat = cd.categories.size();
        // Legend
        float legend_h = 20.0f;
        {
            float lx = rc.left + 12.0f;
            const float ly = rc.bottom - legend_h;
            const size_t items = pie ? std::min<size_t>(ncat, 8) : nser;
            for (size_t i = 0; i < items; ++i) {
                std::wstring name = utf8_to_wide(pie ? cd.categories[i] : cd.series[i].name);
                rt_->FillRectangle(D2D1::RectF(lx, ly + 5, lx + 10, ly + 15), dyn_brush(kPalette[i % 8]));
                const float tw = std::min(140.0f, 12.0f + static_cast<float>(name.size()) * 8.0f);
                draw_text_c(name, D2D1::RectF(lx + 14, ly + 1, lx + 14 + tw, ly + 19), br_muted_, txt_small_);
                lx += tw + 22.0f;
                if (lx > rc.right - 40.0f) break;
            }
        }
        if (selected) rt_->FillRectangle(D2D1::RectF(rc.right - 10, rc.bottom - 10, rc.right - 2, rc.bottom - 2), br_sel_border_);
        const D2D1_RECT_F plot = D2D1::RectF(rc.left + (pie ? 12.0f : 58.0f), top + 4.0f, rc.right - 14.0f, rc.bottom - legend_h - (pie ? 6.0f : 26.0f));
        if (plot.right - plot.left < 40 || plot.bottom - plot.top < 30 || nser == 0 || ncat == 0) return;

        if (pie) {
            double total = 0.0;
            for (const auto& v : cd.series[0].values) if (v && *v > 0) total += *v;
            if (total <= 0.0) return;
            const float r = std::min(plot.right - plot.left, plot.bottom - plot.top) / 2.0f - 4.0f;
            const D2D1_POINT_2F c = D2D1::Point2F((plot.left + plot.right) / 2.0f, (plot.top + plot.bottom) / 2.0f);
            double angle = -90.0;
            for (size_t i = 0; i < cd.series[0].values.size(); ++i) {
                const auto& v = cd.series[0].values[i];
                if (!v || *v <= 0) continue;
                const double sweep = *v / total * 360.0;
                const double a0 = angle * 3.14159265358979 / 180.0;
                const double a1 = (angle + sweep) * 3.14159265358979 / 180.0;
                ID2D1PathGeometry* geo = nullptr;
                if (SUCCEEDED(d2d_factory_->CreatePathGeometry(&geo)) && geo) {
                    ID2D1GeometrySink* sink = nullptr;
                    if (SUCCEEDED(geo->Open(&sink)) && sink) {
                        sink->BeginFigure(c, D2D1_FIGURE_BEGIN_FILLED);
                        sink->AddLine(D2D1::Point2F(c.x + r * static_cast<float>(std::cos(a0)), c.y + r * static_cast<float>(std::sin(a0))));
                        if (sweep >= 359.99) {
                            const double am = a0 + 3.14159265358979;
                            sink->AddArc(D2D1::ArcSegment(D2D1::Point2F(c.x + r * static_cast<float>(std::cos(am)), c.y + r * static_cast<float>(std::sin(am))),
                                                          D2D1::SizeF(r, r), 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                        }
                        sink->AddArc(D2D1::ArcSegment(D2D1::Point2F(c.x + r * static_cast<float>(std::cos(a1)), c.y + r * static_cast<float>(std::sin(a1))),
                                                      D2D1::SizeF(r, r), 0, D2D1_SWEEP_DIRECTION_CLOCKWISE,
                                                      (sweep > 180.0 && sweep < 359.99) ? D2D1_ARC_SIZE_LARGE : D2D1_ARC_SIZE_SMALL));
                        sink->EndFigure(D2D1_FIGURE_END_CLOSED);
                        sink->Close();
                        sink->Release();
                    }
                    rt_->FillGeometry(geo, dyn_brush(kPalette[i % 8]));
                    rt_->DrawGeometry(geo, dyn_brush(0x1B2537), 1.5f);
                    geo->Release();
                }
                if (sweep > 18.0) {
                    const double am = (angle + sweep / 2.0) * 3.14159265358979 / 180.0;
                    const float lx = c.x + r * 0.62f * static_cast<float>(std::cos(am));
                    const float ly = c.y + r * 0.62f * static_cast<float>(std::sin(am));
                    wchar_t pct[16];
                    swprintf(pct, 16, L"%.0f%%", sweep / 3.6);
                    draw_text_c(pct, D2D1::RectF(lx - 24, ly - 9, lx + 24, ly + 9), dyn_brush(0xFFFFFF), cell_format(true, false, 1));
                }
                angle += sweep;
            }
            return;
        }

        // Value axis with "nice" ticks
        double vmin = 0.0, vmax = 0.0;
        bool any = false;
        for (size_t s = 0; s < nser; ++s) {
            for (const auto& v : cd.series[s].values) {
                if (!v) continue;
                vmin = any ? std::min(vmin, *v) : std::min(0.0, *v);
                vmax = any ? std::max(vmax, *v) : std::max(0.0, *v);
                any = true;
            }
        }
        if (!any) return;
        if (vmax == vmin) vmax = vmin + 1.0;
        const double raw_step = (vmax - vmin) / 5.0;
        const double mag = std::pow(10.0, std::floor(std::log10(raw_step)));
        const double norm = raw_step / mag;
        const double step = (norm <= 1 ? 1 : norm <= 2 ? 2 : norm <= 5 ? 5 : 10) * mag;
        vmin = std::floor(vmin / step) * step;
        vmax = std::ceil(vmax / step) * step;
        const bool horiz = ch.type == aegis::ChartType::Bar;
        auto vpos = [&](double v) -> float {
            const double t = (v - vmin) / (vmax - vmin);
            return horiz ? plot.left + static_cast<float>(t) * (plot.right - plot.left)
                         : plot.bottom - static_cast<float>(t) * (plot.bottom - plot.top);
        };
        auto label_of = [&](double v) {
            const double a = std::abs(v);
            wchar_t b[32];
            if (a >= 1e8) swprintf(b, 32, L"%.3g억", v / 1e8);
            else if (a >= 1e4) swprintf(b, 32, L"%.3g만", v / 1e4);
            else swprintf(b, 32, L"%.6g", v);
            return std::wstring(b);
        };
        for (double t = vmin; t <= vmax + step * 0.5; t += step) {
            const float p = vpos(t);
            if (horiz) {
                rt_->DrawLine(D2D1::Point2F(p, plot.top), D2D1::Point2F(p, plot.bottom), br_grid_line_, 0.8f);
                draw_text_c(label_of(t), D2D1::RectF(p - 30, plot.bottom + 3, p + 30, plot.bottom + 19), br_muted_, cell_format(false, false, 1));
            } else {
                rt_->DrawLine(D2D1::Point2F(plot.left, p), D2D1::Point2F(plot.right, p), br_grid_line_, 0.8f);
                draw_text_c(label_of(t), D2D1::RectF(rc.left + 2, p - 8, plot.left - 4, p + 8), br_muted_, cell_format(false, false, 2));
            }
        }
        const float span = horiz ? (plot.bottom - plot.top) : (plot.right - plot.left);
        const float group = span / static_cast<float>(ncat);
        // Category labels
        for (size_t i = 0; i < ncat; ++i) {
            const float c0 = (horiz ? plot.top : plot.left) + group * static_cast<float>(i);
            std::wstring lbl = utf8_to_wide(cd.categories[i]);
            if (horiz) draw_text_c(lbl, D2D1::RectF(rc.left + 2, c0 + group / 2 - 8, plot.left - 4, c0 + group / 2 + 8), br_muted_, cell_format(false, false, 2));
            else if (group > 18.0f) draw_text_c(lbl, D2D1::RectF(c0, plot.bottom + 3, c0 + group, plot.bottom + 19), br_muted_, cell_format(false, false, 1));
        }
        const float zero = vpos(0.0);
        if (ch.type == aegis::ChartType::Line) {
            for (size_t s = 0; s < nser; ++s) {
                ID2D1SolidColorBrush* b = dyn_brush(kPalette[s % 8]);
                bool have_prev = false;
                D2D1_POINT_2F prev{};
                for (size_t i = 0; i < ncat; ++i) {
                    const auto& v = cd.series[s].values[i];
                    if (!v) { have_prev = false; continue; }
                    D2D1_POINT_2F p = D2D1::Point2F(plot.left + group * (static_cast<float>(i) + 0.5f), vpos(*v));
                    if (have_prev) rt_->DrawLine(prev, p, b, 2.2f);
                    rt_->FillEllipse(D2D1::Ellipse(p, 3.5f, 3.5f), b);
                    prev = p;
                    have_prev = true;
                }
            }
        } else {
            const float bar = group * 0.75f / static_cast<float>(nser);
            for (size_t s = 0; s < nser; ++s) {
                ID2D1SolidColorBrush* b = dyn_brush(kPalette[s % 8]);
                for (size_t i = 0; i < ncat; ++i) {
                    const auto& v = cd.series[s].values[i];
                    if (!v) continue;
                    const float c0 = (horiz ? plot.top : plot.left) + group * static_cast<float>(i) + group * 0.125f + bar * static_cast<float>(s);
                    const float p = vpos(*v);
                    D2D1_RECT_F br = horiz ? D2D1::RectF(std::min(zero, p), c0, std::max(zero, p), c0 + bar - 1.0f)
                                           : D2D1::RectF(c0, std::min(zero, p), c0 + bar - 1.0f, std::max(zero, p));
                    rt_->FillRectangle(br, b);
                }
            }
        }
        rt_->DrawLine(horiz ? D2D1::Point2F(zero, plot.top) : D2D1::Point2F(plot.left, zero),
                      horiz ? D2D1::Point2F(zero, plot.bottom) : D2D1::Point2F(plot.right, zero), br_muted_, 1.2f);
    }

    void draw_text_c(const std::wstring& w, D2D1_RECT_F rc, ID2D1SolidColorBrush* br, IDWriteTextFormat* fmt) {
        rt_->DrawText(w.c_str(), static_cast<UINT32>(w.size()), fmt, rc, br);
    }

    // ------------------------------------------------------------------------
    // Columns
    // ------------------------------------------------------------------------
    void insert_column_left() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.insert_column(active_sheet_, active_.col, err)) {
            status_msg_ = "열 삽입 실패: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"열 삽입", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "열을 삽입했습니다 (수식 참조 자동 조정, Ctrl+Z로 되돌리기)";
    }

    void delete_current_column() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.delete_column(active_sheet_, active_.col, err)) {
            status_msg_ = "열 삭제 실패: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"열 삭제", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "열을 삭제했습니다 (이 열을 가리키던 수식은 #REF!, Ctrl+Z로 되돌리기)";
    }

    void show_function_list() {
        auto names = aegis::builtin_function_names();
        std::wstring msg = L"사용 가능한 함수 " + std::to_wstring(names.size()) + L"개:\n\n";
        for (size_t i = 0; i < names.size(); ++i) {
            msg += utf8_to_wide(names[i]);
            msg += ((i + 1) % 8 == 0) ? L"\n" : L",  ";
        }
        msg += L"\n\n연산자: + - * / ^ & % = <> < <= > >=\n"
               L"참조: A1, $A$1, A1:C10, A:A(열 전체), 시트!A1, '시트 이름'!A1\n"
               L"예: =VLOOKUP(\"치즈\",A2:C6,3,FALSE)   =SUMIFS(C:C,B:B,\"과일\")   =TEXT(TODAY(),\"yyyy-mm-dd\")";
        MessageBoxW(hwnd_, msg.c_str(), L"함수 목록", MB_ICONINFORMATION);
    }

    void show_shortcuts() {
        MessageBoxW(hwnd_,
            L"Ctrl+N 새 문서   Ctrl+O 열기(.aegis/.xlsx/.csv)   Ctrl+S 저장   Ctrl+Shift+S 다른 이름으로 저장\n"
            L"Ctrl+Z 실행 취소   Ctrl+Y 다시 실행   (정렬·행 삽입/삭제·시트 작업도 되돌릴 수 있습니다)\n"
            L"Ctrl+C / X / V 복사·잘라내기·붙여넣기 (Excel과 호환, 수식 참조 자동 이동)\n"
            L"Ctrl+D 아래로 채우기   Ctrl+R 오른쪽으로 채우기   Ctrl+A 전체 선택\n"
            L"Ctrl+B / I / U 굵게·기울임·밑줄   Ctrl+Shift+L 필터 켜기/끄기   Delete(차트 선택 시) 차트 삭제\n"
            L"Ctrl+F 찾기   Ctrl+G 이동   Ctrl+Home 맨 처음   End 마지막 행\n"
            L"F2 / Enter 셀 편집   Esc 편집 취소   Tab 오른쪽 셀   Shift+화살표 범위 선택   Del 지우기\n"
            L"열 머리글 더블클릭: 이름·형식·단위·AES-256 암호화 설정\n"
            L"열 머리글 오른쪽 클릭: 정렬   셀 오른쪽 클릭: 행 삽입/삭제·채우기",
            L"단축키", MB_ICONINFORMATION);
    }

    void show_about() {
        MessageBoxW(hwnd_,
            L"AegisSheet - 보안·AI 시대를 위한 스프레드시트\n\n"
            L"• Excel(.xlsx) 열기/저장, CSV 가져오기/내보내기\n"
            L"• 90여 개 Excel 호환 함수 (VLOOKUP, XLOOKUP, SUMIFS, TEXT, DATE ...)\n"
            L"• 엄격한 형식·단위 계산, Decimal128 정확 계산, 200만 행 이상 처리\n"
            L"• 열 단위 AES-256-GCM 암호화, 변경 기록, AI 제안 검토(사람 승인)",
            L"AegisSheet 정보", MB_ICONINFORMATION);
    }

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
    IDWriteTextFormat* txt_small_right_ = nullptr;
    std::map<int, IDWriteTextFormat*> fmt_cache_;
    ID2D1SolidColorBrush* br_dyn_ = nullptr;
    ID2D1StrokeStyle* dash_stroke_ = nullptr;
    uint32_t last_font_color_ = 0xC00000;
    uint32_t last_fill_color_ = 0xFFF2CC;
    COLORREF custom_colors_[16] = {};
    bool filt_on_ = false;
    std::vector<uint64_t> filt_rows_;
    uint64_t filt_rev_ = 0;
    std::string filt_sheet_;
    std::vector<std::pair<size_t, D2D1_RECT_F>> chart_rects_;
    int selected_chart_ = -1;
    bool dragging_chart_ = false;
    bool resizing_chart_ = false;
    float chart_drag_start_x_ = 0.0f;
    float chart_drag_start_y_ = 0.0f;
    float chart_drag_dx_ = 0.0f;
    float chart_drag_dy_ = 0.0f;
    float dpi_ = 96.0f;
    std::string clip_text_;
    aegis::CellCoord clip_origin_{0, 0};
    bool clip_is_cut_ = false;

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
    std::string status_msg_ = "준비 | F1: 단축키, 도움말 > 함수 목록, 열 머리글 더블클릭: 형식·단위·암호화";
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
        refresh_filter_view();
        uint64_t total = view_total();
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
            case HIT_BTN_XLSX: export_xlsx_interactive(); break;
            case HIT_FMT_BOLD: on_command(CMD_FMT_BOLD); break;
            case HIT_FMT_ITALIC: on_command(CMD_FMT_ITALIC); break;
            case HIT_FMT_UNDERLINE: on_command(CMD_FMT_UNDERLINE); break;
            case HIT_FMT_FONT_COLOR: on_command(CMD_FMT_FONT_COLOR); break;
            case HIT_FMT_FILL: on_command(CMD_FMT_FILL); break;
            case HIT_FMT_CLEAR: on_command(CMD_FMT_CLEAR); break;
            case HIT_NF_GENERAL: on_command(CMD_NF_GENERAL); break;
            case HIT_NF_THOUSANDS: on_command(CMD_NF_THOUSANDS); break;
            case HIT_NF_DEC2: on_command(CMD_NF_DEC2); break;
            case HIT_NF_PERCENT: on_command(CMD_NF_PERCENT); break;
            case HIT_NF_WON: on_command(CMD_NF_WON); break;
            case HIT_NF_DATE: on_command(CMD_NF_DATE); break;
            case HIT_AL_LEFT: on_command(CMD_AL_LEFT); break;
            case HIT_AL_CENTER: on_command(CMD_AL_CENTER); break;
            case HIT_AL_RIGHT: on_command(CMD_AL_RIGHT); break;
            case HIT_FILTER_TOGGLE: on_command(CMD_FILTER_TOGGLE); break;
            case HIT_COL_INSERT: on_command(CMD_COL_INSERT); break;
            case HIT_COL_DELETE: on_command(CMD_COL_DELETE); break;
            case HIT_CF: {
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_CF_ADD, L"셀 강조 규칙 추가 (예: >=1000, 서울, *역*)...");
                AppendMenuW(m, MF_STRING, CMD_CF_CLEAR_SEL, L"선택 영역의 규칙 지우기");
                AppendMenuW(m, MF_STRING, CMD_CF_CLEAR_ALL, L"시트의 모든 규칙 지우기");
                POINT pt{};
                GetCursorPos(&pt);
                TrackPopupMenu(m, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd_, nullptr);
                DestroyMenu(m);
                break;
            }
            case HIT_CHART: {
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_CHART_COLUMN, L"세로 막대형 차트");
                AppendMenuW(m, MF_STRING, CMD_CHART_BAR, L"가로 막대형 차트");
                AppendMenuW(m, MF_STRING, CMD_CHART_LINE, L"꺾은선형 차트");
                AppendMenuW(m, MF_STRING, CMD_CHART_PIE, L"원형 차트");
                POINT pt{};
                GetCursorPos(&pt);
                TrackPopupMenu(m, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd_, nullptr);
                DestroyMenu(m);
                break;
            }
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
                        status_msg_ = "AI 제안을 승인하고 반영했습니다: " + pending.front().name + " (Ctrl+Z로 되돌리기)";
                    } else {
                        status_msg_ = "승인 실패: " + err;
                    }
                }
                break;
            }
            case HIT_REJECT_DIFF: {
                auto pending = gk_.list_pending_branches();
                if (!pending.empty()) {
                    std::string err;
                    gk_.reject_staging_branch("HumanGUI", pending.front().name, "Rejected in GUI", err);
                    status_msg_ = "AI 제안을 거절했습니다: " + pending.front().name;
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
                        status_msg_ = active_sheet_ + "!" + active_.to_a1() + " 셀을 커밋 #" + std::to_string(cid) + " 시점으로 되돌렸습니다";
                    } else {
                        status_msg_ = "되돌리기 실패: " + err;
                    }
                }
                break;
            }
            case HIT_COPY_MCP_CFG: copy_mcp_config_json(); break;
            case HIT_SHEET_ADD: add_sheet_dialog(); break;
            default:
                if (id >= HIT_FILTER_BASE && id < HIT_FILTER_BASE + 1024) {
                    filter_column_dialog(static_cast<uint32_t>(id - HIT_FILTER_BASE));
                    break;
                }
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
            draw_txt(L"수식 의존성 & 바이트코드 추적: " + utf8_to_wide(insp.center.label()),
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
            draw_txt(L"계산 결과: " + utf8_to_wide(dbg.value.to_display_string(true)),
                     D2D1::RectF(x0, y, x1, y + 20), br_green_, txt_mono_);
            y += 22.0f;
            if (dbg.trace.empty()) {
                draw_txt(L"('='로 시작하는 수식 셀을 선택하면 계산 과정을 단계별로 볼 수 있습니다)",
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
            draw_txt(L"셀 변경 기록 & 되돌리기: " + utf8_to_wide(active_sheet_ + "!" + active_.to_a1()),
                     D2D1::RectF(x0, y, x1, y + 20), br_sel_border_, txt_bold_);
            y += 26.0f;
            auto hist = wb_.versioning().history_for_cell(active_sheet_, active_);
            if (!hist.empty()) {
                if (hist_cursor_ >= hist.size()) hist_cursor_ = hist.size() - 1;
                draw_btn(HIT_HIST_PREV, x0, y, 76, 26, L"< 이전", br_btn_);
                draw_btn(HIT_HIST_NEXT, x0 + 82, y, 76, 26, L"다음 >", br_btn_);
                draw_btn(HIT_HIST_ROLLBACK, x0 + 166, y, 165, 26, L"선택한 시점으로 되돌리기", br_amber_);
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
                draw_txt(L"이 셀의 변경 기록이 아직 없습니다.",
                         D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
                y += 28.0f;
                draw_txt(L"최근 통합 문서 변경:", D2D1::RectF(x0, y, x1, y + 20), br_amber_, txt_bold_);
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
            draw_txt(L"AI 제안 검토 (사람 승인 후 반영)", D2D1::RectF(x0, y, x1, y + 20), br_sel_border_, txt_bold_);
            y += 26.0f;
            auto pending = gk_.list_pending_branches();
            if (pending.empty()) {
                draw_txt(L"대기 중인 AI 제안이 없습니다.", D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
                y += 22.0f;
                draw_txt(L"감사 로그 탭에서 MCP로 AI를 연결하거나 예제 > AI 제안 시뮬레이션을 사용하세요.",
                         D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
                return;
            }
            const auto& br = pending.front();
            auto diff = wb_.versioning().diff_branch(wb_, br.name);
            draw_txt(utf8_to_wide("제안: " + br.name + " (" + br.author + ")"), D2D1::RectF(x0, y, x1, y + 20), br_text_, txt_bold_);
            y += 20.0f;
            draw_txt(utf8_to_wide("설명: " + br.description), D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
            y += 26.0f;

            draw_btn(HIT_APPROVE_DIFF, x0, y, 134, 27, L"승인 후 반영", br_green_);
            draw_btn(HIT_REJECT_DIFF, x0 + 142, y, 90, 27, L"거절", br_red_);
            y += 36.0f;

            draw_txt(L"직접 변경되는 셀:", D2D1::RectF(x0, y, x1, y + 18), br_amber_, txt_bold_);
            y += 20.0f;
            for (const auto& d : diff.direct_changes) {
                if (y + 18 > rc.bottom) break;
                std::string s = "  " + d.sheet + "!" + d.coord.to_a1() + ": " + d.before.raw_input + " -> " + d.after.raw_input;
                draw_txt(utf8_to_wide(s), D2D1::RectF(x0, y, x1, y + 18), br_text_, txt_mono_);
                y += 19.0f;
            }
            y += 6.0f;
            draw_txt(L"연쇄적으로 바뀌는 수식:", D2D1::RectF(x0, y, x1, y + 18), br_sel_border_, txt_bold_);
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
            draw_txt(L"시트 SQL (Enter 또는 실행 클릭)", D2D1::RectF(x0, y, x1, y + 20), br_sel_border_, txt_bold_);
            y += 24.0f;
            // Native sql_edit_ sits at y=108..132
            D2D1_RECT_F sbox = D2D1::RectF(x0, y, x1, y + 28);
            rt_->FillRoundedRectangle(D2D1::RoundedRect(sbox, 3, 3), br_input_);
            rt_->DrawRoundedRectangle(D2D1::RoundedRect(sbox, 3, 3), br_grid_line_, 1.0f);
            y += 34.0f;

            draw_btn(HIT_RUN_SQL, x0, y, 86, 26, L"실행", br_accent_);
            draw_btn(HIT_MAT_SQL, x0 + 94, y, 134, 26, L"결과를 시트로", br_btn_);
            y += 34.0f;

            if (!sql_result_.ok) {
                draw_txt(utf8_to_wide("오류: " + sql_result_.error), D2D1::RectF(x0, y, x1, y + 22), br_red_, txt_small_);
                return;
            }
            if (sql_result_.columns.empty()) {
                draw_txt(L"예: SELECT * FROM Sheet1 LIMIT 25", D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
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
        draw_txt(ok_chain ? L"감사 로그 SHA-256 체인: 검증됨" : L"감사 로그: 변조 감지!",
                 D2D1::RectF(x0, y, x1, y + 20), ok_chain ? br_green_ : br_red_, txt_bold_);
        y += 24.0f;

        std::string pipe_line = pipe_server_.is_running()
            ? ("Pipe: " + pipe_server_.full_pipe_path() + " [" + pipe_server_.applied_sddl() + "]")
            : "MCP 파이프: 중지됨 (도구 모음의 'MCP 파이프' 또는 아래 설정 복사 사용)";
        draw_txt(utf8_to_wide(pipe_line), D2D1::RectF(x0, y, x1, y + 18), br_muted_, txt_small_);
        y += 24.0f;
        draw_btn(HIT_COPY_MCP_CFG, x0, y, 190, 26, L"MCP 설정 복사", br_accent_);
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
    AppendMenuW(file_m, MF_STRING, CMD_FILE_NEW, L"새 통합 문서(&N)\tCtrl+N");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_OPEN, L"열기(&O) - .aegis / .xlsx / .csv...\tCtrl+O");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_SAVE, L"저장(&S)\tCtrl+S");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_SAVE_AS, L"다른 이름으로 저장(&A)...\tCtrl+Shift+S");
    AppendMenuW(file_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(file_m, MF_STRING, CMD_FILE_IMPORT_XLSX, L"Excel 시트 가져오기 (현재 문서에 추가)(&X)...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_EXPORT_XLSX, L"Excel로 내보내기 (.xlsx)(&E)...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_IMPORT_CSV, L"CSV 가져오기(&I)...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_EXPORT_CSV, L"현재 시트를 CSV로 내보내기(&C)...");
    AppendMenuW(file_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(file_m, MF_STRING, CMD_FILE_LOAD_WASM, L"WASM 사용자 함수 불러오기 (.wasm)(&W)...");
    AppendMenuW(file_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(file_m, MF_STRING, CMD_FILE_EXIT, L"끝내기(&X)");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(file_m), L"파일(&F)");

    HMENU edit_m = CreatePopupMenu();
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_UNDO, L"실행 취소(&U)\tCtrl+Z");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_REDO, L"다시 실행(&R)\tCtrl+Y");
    AppendMenuW(edit_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_CUT, L"잘라내기(&T)\tCtrl+X");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_COPY, L"복사(&C)\tCtrl+C");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_PASTE, L"붙여넣기(&P)\tCtrl+V");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_CLEAR, L"내용 지우기(&L)\tDel");
    AppendMenuW(edit_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_FILL_DOWN, L"아래로 채우기(&D)\tCtrl+D");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_FILL_RIGHT, L"오른쪽으로 채우기\tCtrl+R");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_SELECT_ALL, L"전체 선택\tCtrl+A");
    AppendMenuW(edit_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_FIND, L"찾기(&F)...\tCtrl+F");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_GOTO, L"이동(&G)...\tCtrl+G");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(edit_m), L"편집(&E)");

    HMENU sheet_m = CreatePopupMenu();
    AppendMenuW(sheet_m, MF_STRING, CMD_SHEET_ADD, L"시트 추가(&A)...");
    AppendMenuW(sheet_m, MF_STRING, CMD_SHEET_RENAME, L"현재 시트 이름 바꾸기(&R)...");
    AppendMenuW(sheet_m, MF_STRING, CMD_SHEET_DELETE, L"현재 시트 삭제(&D)");
    AppendMenuW(sheet_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sheet_m, MF_STRING, CMD_COL_ADD, L"열 추가 (형식 지정)(&T)...");
    AppendMenuW(sheet_m, MF_STRING, CMD_COL_SCHEMA, L"열 설정 (이름·형식·단위·AES-256 암호화)(&S)...");
    AppendMenuW(sheet_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sheet_m, MF_STRING, CMD_ROW_INSERT, L"위에 행 삽입(&I)");
    AppendMenuW(sheet_m, MF_STRING, CMD_ROW_DELETE, L"현재 행 삭제(&L)");
    AppendMenuW(sheet_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sheet_m, MF_STRING, CMD_SORT_ASC, L"현재 열 기준 오름차순 정렬");
    AppendMenuW(sheet_m, MF_STRING, CMD_SORT_DESC, L"현재 열 기준 내림차순 정렬");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(sheet_m), L"시트(&S)");

    HMENU sec_m = CreatePopupMenu();
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_UNLOCK, L"암호화 열 잠금 해제(&U)...");
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_LOCK_ALL, L"모든 키 잠그기(&L)");
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_VERIFY_AUDIT, L"감사 로그 무결성 검사(&V)");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(sec_m), L"보안(&C)");

    HMENU ai_m = CreatePopupMenu();
    AppendMenuW(ai_m, MF_STRING, CMD_AI_TOGGLE_PIPE, L"MCP 파이프 서버 시작/중지(&N)");
    AppendMenuW(ai_m, MF_STRING, CMD_AI_COPY_MCP_CFG, L"MCP 설정 JSON 복사(&C)");
    AppendMenuW(ai_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(ai_m, MF_STRING, CMD_AI_APPROVE, L"대기 중인 AI 제안 승인(&A)");
    AppendMenuW(ai_m, MF_STRING, CMD_AI_REJECT, L"대기 중인 AI 제안 거절(&R)");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(ai_m), L"AI / MCP(&A)");

    HMENU view_m = CreatePopupMenu();
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TOGGLE_INSP, L"검사기 패널 표시/숨기기(&T)");
    AppendMenuW(view_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_DAG, L"수식 의존성 & 디버거(&D)");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_HISTORY, L"셀 변경 기록(&H)");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_DIFF, L"AI 제안 검토(&I)");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_SQL, L"SQL 작업대(&S)");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TAB_AUDIT, L"감사 로그 & MCP(&A)");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(view_m), L"보기(&V)");

    HMENU samp_m = CreatePopupMenu();
    AppendMenuW(samp_m, MF_STRING, CMD_SAMPLE_SHOWCASE, L"예제 통합 문서 불러오기 (함수·매출·물류·인사)(&S)");
    AppendMenuW(samp_m, MF_STRING, CMD_SAMPLE_2M_ROWS, L"200만 행 SIMD 벤치마크 시트 만들기(&2)");
    AppendMenuW(samp_m, MF_STRING, CMD_SAMPLE_AI_PATCH, L"AI 제안 시뮬레이션(&A)");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(samp_m), L"예제(&M)");

    HMENU fmt_m = CreatePopupMenu();
    AppendMenuW(fmt_m, MF_STRING, CMD_FMT_BOLD, L"굵게(&B)\tCtrl+B");
    AppendMenuW(fmt_m, MF_STRING, CMD_FMT_ITALIC, L"기울임꼴(&I)\tCtrl+I");
    AppendMenuW(fmt_m, MF_STRING, CMD_FMT_UNDERLINE, L"밑줄(&U)\tCtrl+U");
    AppendMenuW(fmt_m, MF_STRING, CMD_FMT_FONT_COLOR, L"글꼴 색...");
    AppendMenuW(fmt_m, MF_STRING, CMD_FMT_FILL, L"채우기 색...");
    AppendMenuW(fmt_m, MF_SEPARATOR, 0, nullptr);
    HMENU nf_m = CreatePopupMenu();
    AppendMenuW(nf_m, MF_STRING, CMD_NF_GENERAL, L"일반");
    AppendMenuW(nf_m, MF_STRING, CMD_NF_THOUSANDS, L"숫자 (#,##0)");
    AppendMenuW(nf_m, MF_STRING, CMD_NF_DEC2, L"소수 둘째 자리 (#,##0.00)");
    AppendMenuW(nf_m, MF_STRING, CMD_NF_PERCENT, L"백분율 (0.0%)");
    AppendMenuW(nf_m, MF_STRING, CMD_NF_WON, L"통화 (₩#,##0)");
    AppendMenuW(nf_m, MF_STRING, CMD_NF_DATE, L"날짜 (yyyy-mm-dd)");
    AppendMenuW(nf_m, MF_STRING, CMD_NF_CUSTOM, L"사용자 지정...");
    AppendMenuW(fmt_m, MF_POPUP, reinterpret_cast<UINT_PTR>(nf_m), L"표시 형식(&N)");
    HMENU al_m = CreatePopupMenu();
    AppendMenuW(al_m, MF_STRING, CMD_AL_LEFT, L"왼쪽");
    AppendMenuW(al_m, MF_STRING, CMD_AL_CENTER, L"가운데");
    AppendMenuW(al_m, MF_STRING, CMD_AL_RIGHT, L"오른쪽");
    AppendMenuW(fmt_m, MF_POPUP, reinterpret_cast<UINT_PTR>(al_m), L"맞춤(&A)");
    AppendMenuW(fmt_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_ADD, L"조건부 서식 - 셀 강조 규칙...");
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_CLEAR_SEL, L"조건부 서식 - 선택 영역 규칙 지우기");
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_CLEAR_ALL, L"조건부 서식 - 시트 규칙 모두 지우기");
    AppendMenuW(fmt_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(fmt_m, MF_STRING, CMD_FMT_CLEAR, L"서식 지우기");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(fmt_m), L"서식(&O)");

    HMENU data_m = CreatePopupMenu();
    AppendMenuW(data_m, MF_STRING, CMD_FILTER_TOGGLE, L"필터 켜기/끄기(&F)\tCtrl+Shift+L");
    AppendMenuW(data_m, MF_STRING, CMD_FILTER_COLUMN, L"현재 열 필터 조건...");
    AppendMenuW(data_m, MF_STRING, CMD_FILTER_CLEAR_CRITERIA, L"필터 조건 모두 지우기");
    AppendMenuW(data_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(data_m, MF_STRING, CMD_SORT_ASC, L"오름차순 정렬");
    AppendMenuW(data_m, MF_STRING, CMD_SORT_DESC, L"내림차순 정렬");
    AppendMenuW(data_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(data_m, MF_STRING, CMD_CHART_COLUMN, L"차트 삽입 - 세로 막대형");
    AppendMenuW(data_m, MF_STRING, CMD_CHART_BAR, L"차트 삽입 - 가로 막대형");
    AppendMenuW(data_m, MF_STRING, CMD_CHART_LINE, L"차트 삽입 - 꺾은선형");
    AppendMenuW(data_m, MF_STRING, CMD_CHART_PIE, L"차트 삽입 - 원형");
    AppendMenuW(data_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(data_m, MF_STRING, CMD_COL_INSERT, L"왼쪽에 열 삽입");
    AppendMenuW(data_m, MF_STRING, CMD_COL_DELETE, L"현재 열 삭제");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(data_m), L"데이터(&D)");

    HMENU help_m = CreatePopupMenu();
    AppendMenuW(help_m, MF_STRING, CMD_HELP_FUNCTIONS, L"함수 목록(&F)");
    AppendMenuW(help_m, MF_STRING, CMD_HELP_SHORTCUTS, L"단축키(&K)\tF1");
    AppendMenuW(help_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(help_m, MF_STRING, CMD_HELP_ABOUT, L"AegisSheet 정보(&A)");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(help_m), L"도움말(&H)");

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
                app->on_lbutton_down(app->to_dip(GET_X_LPARAM(lParam)), app->to_dip(GET_Y_LPARAM(lParam)));
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_LBUTTONDBLCLK:
            if (app) {
                app->on_lbutton_dblclk(app->to_dip(GET_X_LPARAM(lParam)), app->to_dip(GET_Y_LPARAM(lParam)));
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_MOUSEMOVE:
            if (app) {
                app->on_mouse_move(app->to_dip(GET_X_LPARAM(lParam)), app->to_dip(GET_Y_LPARAM(lParam)));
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
                app->on_rbutton_down(app->to_dip(GET_X_LPARAM(lParam)),
                                     app->to_dip(GET_Y_LPARAM(lParam)), pt.x, pt.y);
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
                    if (ext == ".aegis" || ext == ".xlsx" || ext == ".xlsm") {
                        if (app->maybe_prompt_save()) app->open_any_path(u8);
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
        case WM_DPICHANGED:
            if (app) {
                app->on_dpi_changed(HIWORD(wParam), reinterpret_cast<const RECT*>(lParam));
                InvalidateRect(hwnd, nullptr, FALSE);
            }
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
    // Per-monitor DPI awareness: Direct2D renders in DIPs, so text stays sharp at 125-200% scaling
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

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
    const UINT sys_dpi = GetDpiForSystem();
    HWND hwnd = CreateWindowExW(
        0,
        wc.lpszClassName,
        L"AegisSheet",
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT, CW_USEDEFAULT, MulDiv(1400, static_cast<int>(sys_dpi), 96), MulDiv(860, static_cast<int>(sys_dpi), 96),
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
        std::filesystem::path xlsx_path = std::filesystem::temp_directory_path() / L"aegis_gui_smoke.xlsx";
        std::string xlsx_u8 = wide_to_utf8(xlsx_path.wstring());
        if (!app.export_xlsx_to(xlsx_u8, false) || !app.open_any_path(xlsx_u8)) {
            std::filesystem::remove(xlsx_path, ec);
            DestroyWindow(hwnd);
            return 7;
        }
        std::filesystem::remove(xlsx_path, ec);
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
            if (ext == ".aegis" || ext == ".xlsx" || ext == ".xlsm" || ext == ".csv") app.open_any_path(wide_to_utf8(argv[1]));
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
