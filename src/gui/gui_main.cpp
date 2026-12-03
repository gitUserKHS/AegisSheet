#include "core/autofill.hpp"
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
#include <imm.h>
#include <windowsx.h>
#include <shellapi.h>
#include <commdlg.h>
#include <commctrl.h>
#ifdef DrawText
#undef DrawText
#endif
#include <d2d1.h>
#include <dwrite.h>

#include "core/formula.hpp"
#include "core/optimizer.hpp"
#include "core/profiler.hpp"
#include "core/sql_engine.hpp"
#include "core/tidy_engine.hpp"
#include "core/workbook.hpp"
#include "gui/dialogs.hpp"
#include "gui/func_signatures.hpp"
#include "gui/updater.hpp"
#include "io/jsonl.hpp"
#include "io/xlsx.hpp"
#include "mcp/aegis_file.hpp"
#include "mcp/json.hpp"
#include "mcp/mcp_server.hpp"
#include "security/crypto.hpp"
#include "security/gatekeeper.hpp"
#include "security/pii_scanner.hpp"
#include "security/safe_io.hpp"
#include "security/wasm_sandbox.hpp"
#include "security/platform_io.hpp"

#include <algorithm>
#include <atomic>
#include <thread>
#include <cctype>
#include <charconv>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <functional>
#include <map>
#include <mutex>
#include <optional>
#include <fstream>
#include <memory>
#include <set>
#include <utility>
#include <sstream>
#include <string>
#include <unordered_set>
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
constexpr UINT WM_APP_UPDATE_RESULT = WM_APP + 78;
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
    CMD_AI_AUTO, CMD_EDIT_REPLACE,

    CMD_FREEZE_TOP = 1480, CMD_FREEZE_CELL, CMD_UNFREEZE,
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
    CMD_CF_ADD, CMD_CF_FORMULA, CMD_CF_BAR, CMD_CF_SCALE, CMD_CF_SCALE3, CMD_MERGE, CMD_UNMERGE, CMD_BORDERS, CMD_BORDER_COLOR, CMD_BORDER_CLEAR, CMD_VBA_EXCEL, CMD_PIVOT_CREATE, CMD_PIVOT_REFRESH, CMD_MACRO_RECORD, CMD_MACRO_RUN,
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
    CMD_COL_DELETE,
    CMD_FMT_WRAP,
    CMD_ROW_HEIGHT,
    CMD_ROW_AUTOFIT,
    CMD_VALIDATION,
    CMD_VALIDATION_CLEAR,
    CMD_PASTE_ALL,
    CMD_PASTE_VALUES,
    CMD_PASTE_FORMULAS,
    CMD_PASTE_FORMATS,
    CMD_PASTE_TRANSPOSE,
    CMD_VIEW_XRAY,
    CMD_FX_RATES,
    CMD_CONTRACT_CHECK,
    CMD_SEC_SCAN_PII,
    CMD_SEC_EXPORT_AUDIT,
    CMD_AI_REVIEW,
    CMD_DATA_OPTIMIZE,
    CMD_DATA_TIDY,
    CMD_DATA_DIGEST,
    CMD_DATA_OUTLINE_TOGGLE,
    CMD_DATA_OUTLINE_COLLAPSE,
    CMD_DATA_OUTLINE_EXPAND,
    CMD_VIEW_PROFILE,
    CMD_VIEW_OUTLIERS,
    CMD_VIEW_KPI_BAR,
    CMD_FILE_IMPORT_JSONL,
    CMD_FILE_WASM_MANAGER,
    CMD_DATA_SQL_REFRESH,
    CMD_SCENARIO_CREATE,
    CMD_SCENARIO_CHECKOUT,
    CMD_SCENARIO_MERGE,
    CMD_SHEET_DUPLICATE,
    CMD_SHEET_MOVE_LEFT,
    CMD_SHEET_MOVE_RIGHT,
    CMD_ZOOM_IN,
    CMD_ZOOM_OUT,
    CMD_ZOOM_RESET,
    CMD_FREEZE_FIRST_COL,
    CMD_ROW_HIDE,
    CMD_ROW_UNHIDE,
    CMD_COL_HIDE,
    CMD_COL_UNHIDE,
    CMD_BORDER_ALL,
    CMD_BORDER_OUTSIDE,
    CMD_BORDER_TOP,
    CMD_BORDER_BOTTOM,
    CMD_BORDER_LEFT,
    CMD_BORDER_RIGHT,
    CMD_BORDER_NONE,
    CMD_NOTE_EDIT,
    CMD_NOTE_DELETE,
    CMD_LINK_EDIT,
    CMD_LINK_OPEN,
    CMD_LINK_REMOVE,
    CMD_FMT_PAINTER,
    CMD_NAME_MANAGER,
    CMD_NAME_DEFINE,
    CMD_SCENARIO_DELETE,
    CMD_KEY_CHANGE,
    CMD_THEME_TOGGLE,
    CMD_HELP_CHECK_UPDATE,
    CMD_HELP_AUTO_UPDATE,
    CMD_CHART_AREA,
    CMD_CHART_STACKED_COL,
    CMD_CHART_DOUGHNUT,
    CMD_CHART_RANGE,
    CMD_CHART_TOGGLE_LABELS,
    CMD_CHART_TOGGLE_LEGEND,
    CMD_CHART_TOGGLE_GRID,
    CMD_CHART_SWITCH_RC,
    CMD_FONT_GROW,        // Ctrl+Shift+> : next font size up
    CMD_FONT_SHRINK,      // Ctrl+Shift+< : next font size down
    CMD_FONT_SIZE_CUSTOM, // type a size
    CMD_FONT_FACE_BASE = 3500, // + index into font_menu_items_ (font box list)
    CMD_FONT_SIZE_BASE = 3600, // + index into kFontSizes (size box list)
    CMD_FORMAT_FONT = 2900,
    CMD_RECENT_BASE = 3000, // + index into the recent-files list
    CMD_TB_BASE = 3100      // + hit id: toolbar buttons that did not fit (the » menu)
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
    HIT_REVIEW_DIFF,
    HIT_RUN_SQL,
    HIT_MAT_SQL,
    HIT_HIST_PREV,
    HIT_HIST_NEXT,
    HIT_HIST_ROLLBACK,
    HIT_COPY_MCP_CFG,
    HIT_EXPORT_AUDIT,
    HIT_PII_ENCRYPT_ALL,
    HIT_PII_DISMISS,
    HIT_UPDATE_INSTALL,
    HIT_UPDATE_NOTES,
    HIT_UPDATE_DISMISS,

    HIT_SHEET_ADD = 50,
    HIT_SELECT_ALL,
    HIT_NAME_BOX,
    HIT_TAB_PREV,
    HIT_TAB_NEXT,
    HIT_STATUS_AGG,
    HIT_TB_MORE,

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
    HIT_FMT_WRAP,
    HIT_VALIDATION_DROPDOWN,
    HIT_FMT_PAINTER,
    HIT_BORDERS,
    HIT_DEC_INC,
    HIT_DEC_DEC,

    HIT_FX_BTN = 120,
    HIT_ZOOM_OUT,
    HIT_ZOOM_RESET,
    HIT_ZOOM_IN,
    HIT_THEME_TOGGLE,
    HIT_FONT_NAME,   // font box on the formatting row
    HIT_FONT_SIZE,   // font size box
    HIT_FONT_GROW,   // 가+
    HIT_FONT_SHRINK, // 가-

    HIT_SHEET_BASE = 200,
    HIT_FILTER_BASE = 5000, // + column index: AutoFilter dropdown buttons
    HIT_OUTLINE_BASE = 10000 // + group index: Smart Outline fold/expand toggles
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
        wasm_.register_udf("CALC_TAX", "finance", "calc_tax", aegis::security::WasmAbi::Float64, werr,
                           "Built-in tax calculation: amount * rate");
        wasm_.register_module("decimal_fin", aegis::security::WasmModuleBuilder::build_decimal_fee_calculator(), werr);
        wasm_.register_udf("DEC_FEE", "decimal_fin", "dec_fee", aegis::security::WasmAbi::Decimal128Scaled, werr,
                           "Exact Decimal128 fixed-scale fee calculator");
        keystore_.attach_to_workbook(wb_);
        active_sheet_ = "Sheet1";
        anchor_ = {0, 0};
        active_ = {0, 0};
        sql_result_.ok = true;
    }

    ~AegisApp() {
        stop_background_tasks();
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
        safe_release(txt_btn_);
        safe_release(txt_hdr_);
        safe_release(txt_row_hdr_);
        safe_release(txt_fx_);
        safe_release(txt_tab_bold_);
        safe_release(txt_kpi_lbl_);
        safe_release(txt_kpi_val_);
        safe_release(txt_chart_title_);
        safe_release(txt_chart_axis_c_);
        safe_release(txt_chart_axis_r_);
        safe_release(txt_chart_axis_l_);
        safe_release(txt_chart_val_);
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

        if (!mk_fmt(L"Malgun Gothic", 12.0f, DWRITE_FONT_WEIGHT_NORMAL, &txt_ui_) ||
            !mk_fmt(L"Malgun Gothic", 11.5f, DWRITE_FONT_WEIGHT_NORMAL, &txt_small_) ||
            !mk_fmt(L"Consolas", 12.0f, DWRITE_FONT_WEIGHT_NORMAL, &txt_mono_) ||
            !mk_fmt(L"Malgun Gothic", 12.0f, DWRITE_FONT_WEIGHT_SEMI_BOLD, &txt_bold_) ||
            !mk_fmt(L"Malgun Gothic", 11.0f, DWRITE_FONT_WEIGHT_NORMAL, &txt_small_right_) ||
            !mk_fmt(L"Malgun Gothic", 11.5f, DWRITE_FONT_WEIGHT_MEDIUM, &txt_btn_) ||
            !mk_fmt(L"Malgun Gothic", 11.5f, DWRITE_FONT_WEIGHT_SEMI_BOLD, &txt_hdr_) ||
            !mk_fmt(L"Malgun Gothic", 11.0f, DWRITE_FONT_WEIGHT_NORMAL, &txt_row_hdr_) ||
            !mk_fmt(L"Malgun Gothic", 11.5f, DWRITE_FONT_WEIGHT_SEMI_BOLD, &txt_tab_bold_) ||
            !mk_fmt(L"Malgun Gothic", 10.5f, DWRITE_FONT_WEIGHT_NORMAL, &txt_kpi_lbl_) ||
            !mk_fmt(L"Malgun Gothic", 11.0f, DWRITE_FONT_WEIGHT_SEMI_BOLD, &txt_kpi_val_) ||
            !mk_fmt(L"Malgun Gothic", 13.5f, DWRITE_FONT_WEIGHT_BOLD, &txt_chart_title_) ||
            !mk_fmt(L"Malgun Gothic", 10.5f, DWRITE_FONT_WEIGHT_NORMAL, &txt_chart_axis_c_) ||
            !mk_fmt(L"Malgun Gothic", 10.5f, DWRITE_FONT_WEIGHT_NORMAL, &txt_chart_axis_r_) ||
            !mk_fmt(L"Malgun Gothic", 10.5f, DWRITE_FONT_WEIGHT_NORMAL, &txt_chart_axis_l_) ||
            !mk_fmt(L"Malgun Gothic", 10.0f, DWRITE_FONT_WEIGHT_SEMI_BOLD, &txt_chart_val_)) {
            return false;
        }
        dw_factory_->CreateTextFormat(L"Cambria", nullptr, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_ITALIC,
                                      DWRITE_FONT_STRETCH_NORMAL, 13.0f, L"en-us", &txt_fx_);
        if (txt_fx_) {
            txt_fx_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            txt_fx_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
        txt_small_right_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING); // numbers align right like Excel
        txt_small_right_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_btn_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        txt_btn_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_hdr_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        txt_hdr_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_row_hdr_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        txt_row_hdr_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_tab_bold_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        txt_tab_bold_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_kpi_lbl_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_kpi_val_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_chart_title_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        txt_chart_title_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_chart_axis_c_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        txt_chart_axis_c_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_chart_axis_r_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        txt_chart_axis_r_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_chart_axis_l_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        txt_chart_axis_l_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        txt_chart_val_->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        txt_chart_val_->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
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
        edit_bg_brush_ = CreateSolidBrush(light_theme_ ? RGB(255, 255, 255) : RGB(11, 18, 32));
        recreate_edit_font();

        formula_edit_ = CreateWindowExW(
            0, L"EDIT", L"",
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL | ES_MULTILINE | ES_AUTOVSCROLL, // multi-line: Alt+Enter line breaks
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

        mcp_server_.set_on_change_callback([this](bool applied) {
            if (hwnd_) PostMessageW(hwnd_, WM_APP_REFRESH, applied, 0);
        });

        load_settings(); // theme & auto-update preference
        if (HMENU m = GetMenu(hwnd_)) {
            CheckMenuItem(m, CMD_HELP_AUTO_UPDATE, MF_BYCOMMAND | (auto_update_ ? MF_CHECKED : MF_UNCHECKED));
        }
        {
            std::lock_guard<std::mutex> lk(update_state_->mu);
            update_state_->hwnd = hwnd_;
            update_state_->alive.store(true);
        }
        apply_window_theme();
        refresh_edit_brush();
        if (!ensure_device_resources()) return false;
        layout_child_controls();
        sync_formula_bar();
        update_title();
        scan_pii_for_sheet(active_sheet_);
        if (!smoke_test_ && auto_update_ && GetEnvironmentVariableW(L"AEGIS_NO_AUTO_UPDATE", nullptr, 0) == 0) {
            SetTimer(hwnd_, 75, 2500, nullptr); // background update check 2.5s after launch
        }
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
        const bool L = light_theme_; // crisp modern Excel light theme by default; sleek carbon slate in dark mode
        br_bg_ = mk(L ? 0xFFFFFF : 0x10151D);
        br_panel_ = mk(L ? 0xF3F5F8 : 0x161D28);
        br_header_ = mk(L ? 0xF7F9FB : 0x1B2331);
        br_hdr_hover_ = mk(L ? 0xE7EDF3 : 0x243043);
        br_grid_line_ = mk(L ? 0xE2E7EE : 0x232E40);
        br_grid_strong_ = mk(L ? 0xCBD5E1 : 0x334155);
        br_sel_ = mk(L ? 0x107C41 : 0x10B981, L ? 0.11f : 0.18f);
        br_sel_border_ = mk(L ? 0x107C41 : 0x34D399);
        br_accent_ = mk(L ? 0x0F766E : 0x0D9488);
        br_toggle_bg_ = mk(L ? 0xDCFCE7 : 0x0B3B31);
        br_toggle_border_ = mk(L ? 0x107C41 : 0x34D399);
        br_toggle_txt_ = mk(L ? 0x065F46 : 0x6EE7B7);
        br_green_ = mk(L ? 0x059669 : 0x10B981);
        br_red_ = mk(L ? 0xDC2626 : 0xF87171);
        br_amber_ = mk(L ? 0xD97706 : 0xFBBF24);
        br_text_ = mk(L ? 0x111827 : 0xF1F5F9);
        br_muted_ = mk(L ? 0x64748B : 0x94A3B8);
        br_btn_ = mk(L ? 0xFFFFFF : 0x1E293B);
        br_btn_hover_ = mk(L ? 0xE5EAF1 : 0x29374D);
        br_on_accent_ = mk(0xFFFFFF);
        br_input_ = mk(L ? 0xFFFFFF : 0x0C1118);
        br_card_ = mk(L ? 0xFFFFFF : 0x161E2B);
        br_scroll_thumb_ = mk(L ? 0x64748B : 0x94A3B8, L ? 0.40f : 0.35f);
        br_scroll_hover_ = mk(L ? 0x475569 : 0xCBD5E1, L ? 0.72f : 0.65f);
        br_dyn_ = mk(0xFFFFFF);
        return br_bg_ && br_text_ && br_accent_ && br_dyn_ && br_btn_hover_ && br_on_accent_ &&
               br_hdr_hover_ && br_grid_strong_ && br_toggle_bg_ && br_card_ && br_scroll_thumb_;
    }

    void discard_device_resources() {
        safe_release(br_bg_);
        safe_release(br_panel_);
        safe_release(br_header_);
        safe_release(br_hdr_hover_);
        safe_release(br_grid_line_);
        safe_release(br_grid_strong_);
        safe_release(br_sel_);
        safe_release(br_sel_border_);
        safe_release(br_accent_);
        safe_release(br_toggle_bg_);
        safe_release(br_toggle_border_);
        safe_release(br_toggle_txt_);
        safe_release(br_green_);
        safe_release(br_red_);
        safe_release(br_amber_);
        safe_release(br_text_);
        safe_release(br_muted_);
        safe_release(br_btn_);
        safe_release(br_btn_hover_);
        safe_release(br_on_accent_);
        safe_release(br_input_);
        safe_release(br_card_);
        safe_release(br_scroll_thumb_);
        safe_release(br_scroll_hover_);
        safe_release(br_dyn_);
        safe_release(rt_);
    }

    void resize(UINT w, UINT h) {
        if (rt_ && w > 0 && h > 0) rt_->Resize(D2D1::SizeU(w, h));
        layout_child_controls();
    }

    static constexpr float kToolbarH = 76.0f; // two rows: file/edit tools + formatting tools

    // ---- Cell-text formats keyed by (bold, italic, alignment) ----
    IDWriteTextFormat* cell_format(bool bold, bool italic, int align, bool wrap = false, const std::string& family = {}, int tenths = 0) {
        const auto key = std::make_tuple(family, tenths, (bold ? 1 : 0) | (italic ? 2 : 0) | (align << 2) | (wrap ? 16 : 0));
        if (auto it = fmt_cache_.find(key); it != fmt_cache_.end()) return it->second;
        IDWriteTextFormat* f = nullptr;
        if (FAILED(dw_factory_->CreateTextFormat(family.empty() ? L"Malgun Gothic" : utf8_to_wide(family).c_str(), nullptr, bold ? DWRITE_FONT_WEIGHT_BOLD : DWRITE_FONT_WEIGHT_NORMAL,
                                                 italic ? DWRITE_FONT_STYLE_ITALIC : DWRITE_FONT_STYLE_NORMAL,
                                                 DWRITE_FONT_STRETCH_NORMAL, (tenths ? tenths / 7.5f : 11.5f) * zoom_, L"ko-kr", &f)) || !f) {
            return txt_small_;
        }
        f->SetWordWrapping(wrap ? DWRITE_WORD_WRAPPING_WRAP : DWRITE_WORD_WRAPPING_NO_WRAP);
        DWRITE_TRIMMING trim{DWRITE_TRIMMING_GRANULARITY_CHARACTER, 0, 0};
        f->SetTrimming(&trim, nullptr);
        f->SetTextAlignment(align == 1 ? DWRITE_TEXT_ALIGNMENT_CENTER : (align == 2 ? DWRITE_TEXT_ALIGNMENT_TRAILING : DWRITE_TEXT_ALIGNMENT_LEADING));
        f->SetParagraphAlignment(wrap ? DWRITE_PARAGRAPH_ALIGNMENT_NEAR : DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        fmt_cache_[key] = f;
        return f;
    }

    float measure_text_w(const std::wstring& s, IDWriteTextFormat* fmt, float max_w = 1000.0f) {
        if (s.empty() || !dw_factory_ || !fmt) return 0.0f;
        IDWriteTextLayout* layout = nullptr;
        float w = 0.0f;
        if (SUCCEEDED(dw_factory_->CreateTextLayout(s.c_str(), static_cast<UINT32>(s.size()), fmt, max_w, 40.0f, &layout)) && layout) {
            DWRITE_TEXT_METRICS m{};
            if (SUCCEEDED(layout->GetMetrics(&m))) w = m.widthIncludingTrailingWhitespace;
            layout->Release();
        }
        return w;
    }

    static std::string format_number_commas(const std::string& num_str) {
        if (num_str.empty()) return num_str;
        if (num_str.find('e') != std::string::npos || num_str.find('E') != std::string::npos) return num_str;
        size_t start = (num_str[0] == '-' || num_str[0] == '+') ? 1 : 0;
        size_t dot = num_str.find('.', start);
        size_t int_end = (dot == std::string::npos) ? num_str.size() : dot;
        if (int_end <= start + 3) return num_str;
        std::string out = num_str.substr(0, start);
        const size_t digits = int_end - start;
        for (size_t i = 0; i < digits; ++i) {
            if (i > 0 && (digits - i) % 3 == 0) out.push_back(',');
            out.push_back(num_str[start + i]);
        }
        if (dot != std::string::npos) out += num_str.substr(dot);
        return out;
    }

    static std::string format_double_pretty(double v, const std::string& num_fmt = {}, const std::string& unit = {}) {
        if (!std::isfinite(v)) return "";
        if (std::abs(v) < 1e-12) v = 0.0;
        if (!num_fmt.empty()) {
            std::string f = aegis::format_with_pattern(aegis::CellValue::from_double(v), num_fmt);
            if (!f.empty()) return f;
        }
        char buf[64]{};
        if (std::abs(v - std::round(v)) < 1e-9 && std::abs(v) < 1e15) {
            std::snprintf(buf, sizeof(buf), "%.0f", std::round(v));
        } else {
            std::snprintf(buf, sizeof(buf), "%.10g", v);
        }
        std::string s = format_number_commas(buf);
        if (!unit.empty()) s += " " + unit;
        return s;
    }

    static float snap_half(float v) noexcept { return std::floor(v) + 0.5f; }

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
        // Rows hidden by hand use the same row map as rows a filter hides
        const bool on = sh && ((sh->filter.active && !sh->filter.criteria.empty()) || !sh->hidden_rows.empty());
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
    [[nodiscard]] bool outline_active() const noexcept {
        // A stale outline (the sheet changed since it was built) maps rows wrongly, so it is
        // ignored until refresh_outline_if_stale() rebuilds it on the next paint
        return !filt_on_ && smart_outline_.active && smart_outline_.sheet == active_sheet_ &&
               smart_outline_rev_ == wb_.revision();
    }
    // Regroups after edits, keeping the folded state of groups whose label is unchanged
    void refresh_outline_if_stale() {
        if (!smart_outline_.active || smart_outline_rev_ == wb_.revision()) return;
        std::set<std::string> folded;
        for (const auto& g : smart_outline_.groups)
            if (g.collapsed) folded.insert(g.label);
        auto ol = aegis::ScientificProfiler::build_smart_outline(
            wb_, smart_outline_.sheet, smart_outline_.group_col, smart_outline_.header_rows, false);
        if (!ol.active) {
            smart_outline_ = {};
            return;
        }
        for (auto& g : ol.groups) g.collapsed = folded.count(g.label) > 0;
        smart_outline_ = std::move(ol);
        smart_outline_rev_ = wb_.revision();
    }
    [[nodiscard]] uint64_t view_to_row(uint64_t v) const {
        if (filt_on_) {
            if (v < filt_rows_.size()) return filt_rows_[static_cast<size_t>(v)];
            const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
            return (sh ? wb_.view_row_bound(*sh) : 0) + (v - filt_rows_.size());
        }
        if (outline_active()) {
            return smart_outline_.map_view_row(v).sheet_row;
        }
        return v;
    }
    [[nodiscard]] uint64_t row_to_view(uint64_t r) const {
        if (filt_on_) {
            const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
            const uint64_t mr = sh ? wb_.view_row_bound(*sh) : 0;
            if (r >= mr) return filt_rows_.size() + (r - mr);
            auto it = std::lower_bound(filt_rows_.begin(), filt_rows_.end(), r);
            return static_cast<uint64_t>(it - filt_rows_.begin());
        }
        if (outline_active()) {
            if (r < smart_outline_.header_rows) return r;
            uint64_t cur_v = smart_outline_.header_rows;
            for (const auto& g : smart_outline_.groups) {
                if (r <= g.end_row) {
                    return g.collapsed ? cur_v : (cur_v + (r - g.start_row));
                }
                cur_v += g.collapsed ? 1ULL : g.count;
            }
            if (!smart_outline_.groups.empty()) {
                return cur_v + (r - (smart_outline_.groups.back().end_row + 1));
            }
        }
        return r;
    }
    [[nodiscard]] uint64_t view_total() const {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (filt_on_) return filt_rows_.size() + 50;
        if (outline_active() && sh) return std::max<uint64_t>(smart_outline_.visible_row_count(sh->max_row) + 50, 100);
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
        if (suggestions_) SendMessageW(suggestions_, WM_SETFONT, reinterpret_cast<WPARAM>(edit_font_), TRUE); // the old font was deleted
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

    // Grid / inspector divider; the ratio is changed by dragging the divider
    [[nodiscard]] float split_x_for(float W) const {
        if (!inspector_open_) return W;
        return std::clamp(W * inspector_ratio_, 460.0f, std::max(460.0f, W - 300.0f));
    }

    void layout_child_controls() {
        if (!hwnd_) return;
        RECT rc{};
        GetClientRect(hwnd_, &rc);
        const float W = std::max(640.0f, to_dip(rc.right - rc.left));
        const float split_x = split_x_for(W);

        if (inline_) inline_layout();
        else if (formula_edit_) {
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
        const std::string& br = wb_.versioning().active_scenario_branch();
        std::string br_tag = (br.empty() || br == "main") ? "" : (" [branch: " + br + "]");
        std::string title = (dirty_ ? "* " : "") + fname + br_tag + " - AegisSheet";
        SetWindowTextW(hwnd_, utf8_to_wide(title).c_str());
    }

    bool maybe_prompt_save() {
        if (!commit_pending_edit()) return false; // fix the rejected entry first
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
            for (size_t p = text.find('\n'); p != std::string::npos; p = text.find('\n', p + 2)) text.insert(p, 1, '\r');
            edit_initial_text_ = utf8_to_wide(text);
            SetWindowTextW(formula_edit_, edit_initial_text_.c_str());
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
        aegis::io::XlsxImportReport rep;
        run_busy(L"Excel 파일을 읽는 중...", [&] { rep = aegis::io::import_xlsx_file(loaded, path); });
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
            add_recent(path);
            status_msg_ = "Excel 파일을 열었습니다: 셀 " + std::to_string(rep.cells) + "개, 수식 " +
                          std::to_string(rep.formulas) + "개" +
                          (rep.formulas_as_values ? (" (지원하지 않는 수식 " + std::to_string(rep.formulas_as_values) + "개는 값으로 가져옴)") : "");
        }
        if (!rep.warnings.empty() && !smoke_test_) {
            std::string all;
            for (const auto& w : rep.warnings) all += "• " + w + "\n";
            MessageBoxW(hwnd_, utf8_to_wide(all).c_str(), L"Excel 가져오기 참고", MB_ICONINFORMATION);
        }
        sync_formula_bar();
        update_title();
        scan_pii_for_sheet(active_sheet_);
        return true;
    }

    bool open_any_path(const std::string& path) {
        if (has_ext(path, ".xlsx") || has_ext(path, ".xlsm")) return open_xlsx_path(path);
        if (has_ext(path, ".csv")) {
            import_csv_path(path);
            return true;
        }
        if (has_ext(path, ".jsonl") || has_ext(path, ".ndjson")) {
            import_jsonl_path(path, true);
            return true;
        }
        return open_aegis_path(path);
    }

    bool open_aegis_path(const std::string& path) {
        aegis::Workbook loaded;
        std::string err;
        bool loaded_ok = false;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            run_busy(L"통합 문서를 여는 중...", [&] { loaded_ok = aegis::mcp::load_aegis_file(loaded, keystore_, path, err, &wasm_); });
            if (!loaded_ok) {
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
            if (path.find("recovery-") == std::string::npos) add_recent(path);
        }
        sync_formula_bar();
        update_title();
        scan_pii_for_sheet(active_sheet_);
        return true;
    }

    void open_aegis_interactive() {
        if (!maybe_prompt_save()) return;
        auto p = aegis::gui::open_file_dialog(
            hwnd_, L"통합 문서 열기",
            L"지원되는 모든 파일 (*.aegis;*.xlsx;*.csv;*.jsonl;*.ndjson)\0*.aegis;*.xlsx;*.xlsm;*.csv;*.jsonl;*.ndjson\0"
            L"AegisSheet 통합 문서 (*.aegis)\0*.aegis\0Excel 통합 문서 (*.xlsx)\0*.xlsx;*.xlsm\0"
            L"CSV (*.csv)\0*.csv\0JSONL / NDJSON (*.jsonl;*.ndjson)\0*.jsonl;*.ndjson\0모든 파일 (*.*)\0*.*\0");
        if (p) open_any_path(*p);
    }

    bool save_to_path(const std::string& path) {
        if (has_ext(path, ".xlsx") || has_ext(path, ".xlsm")) return export_xlsx_to(path, true);
        std::string err;
        bool ok = false;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            run_busy(L"저장하는 중...", [&] { ok = aegis::mcp::save_aegis_file(wb_, keystore_, path, err, nullptr, &wasm_); });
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
        add_recent(path);
        drop_recovery();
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
            run_busy(L"Excel 파일로 내보내는 중...", [&] { rep = aegis::io::export_xlsx_file(wb_, path, opts); });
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
        if (!rep.warnings.empty() && !smoke_test_) {
            std::string details;
            for (const auto& warning : rep.warnings) details += "• " + warning + "\n";
            MessageBoxW(hwnd_, utf8_to_wide(details).c_str(), L"Excel 내보내기 참고", MB_ICONINFORMATION);
        }
        return true;
    }

    void export_xlsx_interactive() {
        auto p = aegis::gui::save_file_dialog(
            hwnd_, L"Excel 통합 문서로 내보내기",
            L"Excel 통합 문서 (*.xlsx)\0*.xlsx\0Excel 매크로 통합 문서 (*.xlsm)\0*.xlsm\0모든 파일 (*.*)\0*.*\0", L"xlsx");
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
        scan_pii_for_sheet(active_sheet_);
    }

    // An entry still being typed (in-cell or formula bar) belongs to the document: commit it before
    // saving or closing. false when the entry was rejected and the editor reopened for a fix.
    bool commit_pending_edit() {
        if (!formula_edit_) return true;
        const bool had_ime = ime_mirror_ || ime_active_;
        if (had_ime) finalize_ime_if_active();
        const bool editing = had_ime || inline_ || GetFocus() == formula_edit_;
        if (!editing || !editor_has_pending_changes()) {
            if (inline_) finish_editor();
            return true;
        }
        finish_editor();
        commit_formula_bar(0, 0);
        if (editor_reopened_) return false;
        SetFocus(hwnd_);
        return true;
    }

    bool save_current() {
        if (!commit_pending_edit()) return false;
        if (current_file_path_.empty()) return save_as_interactive();
        return save_to_path(current_file_path_);
    }

    bool save_as_interactive() {
        auto p = aegis::gui::save_file_dialog(
            hwnd_, L"다른 이름으로 저장",
            L"AegisSheet 통합 문서 - 형식/암호화/기록 보존 (*.aegis)\0*.aegis\0Excel 통합 문서 (*.xlsx)\0*.xlsx\0Excel 매크로 통합 문서 (*.xlsm)\0*.xlsm\0모든 파일 (*.*)\0*.*\0", L"aegis");
        if (!p) return false;
        return save_to_path(*p);
    }

    void import_csv_path(const std::string& path) {
        std::filesystem::path fp(utf8_to_wide(path));
        std::string sheet = wide_to_utf8(fp.stem().wstring());
        if (sheet.empty()) sheet = "Imported";
        aegis::security::CsvImportOptions opts;
        if (!smoke_test_) {
            using Field = aegis::gui::FormField;
            std::vector<Field> fields = {
                {Field::Kind::Text, L"가져올 시트 이름", sheet},
                {Field::Kind::Check, L"첫 행을 머리글로 사용", {}, {}, 0, true},
                {Field::Kind::Text, L"열 형식 지정 (선택)"},
                {Field::Kind::Info, L"열 번호로 지정합니다. 예: 1=Text, 3=Decimal128\n빈 칸이면 형식을 자동으로 감지합니다."}
            };
            const auto rows = aegis::security::preview_csv_file(path);
            for (size_t row = 0; row < rows.size(); ++row) {
                std::wstring sample = std::to_wstring(row + 1) + L"행: ";
                for (size_t col = 0; col < std::min<size_t>(rows[row].size(), 5); ++col) {
                    if (col > 0) sample += L" | ";
                    auto value = aegis::utf8_to_u32(rows[row][col]);
                    const bool clipped = value.size() > 12;
                    value.resize(std::min<size_t>(value.size(), 12));
                    for (auto& ch : value) {
                        if (ch < U' ') ch = U' ';
                    }
                    sample += utf8_to_wide(aegis::u32_to_utf8(value));
                    if (clipped) sample += L"…";
                }
                if (rows[row].size() > 5) sample += L" | …";
                fields.push_back({Field::Kind::Info, std::move(sample)});
            }
            for (;;) {
                if (aegis::gui::form_dialog(hwnd_, L"CSV 가져오기", fields) < 0) return;
                sheet = std::string(aegis::trim_sv(fields[0].text));
                opts.has_header = fields[1].checked;
                opts.column_types.clear();
                auto types = aegis::trim_sv(fields[2].text);
                bool valid = !sheet.empty();
                while (valid && !types.empty()) {
                    const size_t comma = types.find(',');
                    const auto entry = types.substr(0, comma);
                    const size_t equal = entry.find('=');
                    if (equal == std::string_view::npos) { valid = false; break; }
                    const auto index = aegis::trim_sv(entry.substr(0, equal));
                    unsigned col = 0;
                    const auto [end, ec] = std::from_chars(index.data(), index.data() + index.size(), col);
                    const auto type = aegis::parse_strong_type(entry.substr(equal + 1));
                    valid = ec == std::errc{} && end == index.data() + index.size() &&
                            col > 0 && col <= opts.max_columns && type.has_value() &&
                            opts.column_types.emplace(col - 1, *type).second;
                    if (comma == std::string_view::npos) break;
                    types = aegis::trim_sv(types.substr(comma + 1));
                    if (types.empty()) valid = false;
                }
                if (valid) break;
                MessageBoxW(hwnd_, L"시트 이름과 열 형식을 확인하세요. 예: 1=Text, 3=Decimal128",
                            L"CSV 가져오기", MB_ICONWARNING);
            }
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto snap = wb_.capture_snapshot();
        auto rep = aegis::security::import_csv_file_safe(wb_, sheet, path, opts);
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
                           ? (" (수식처럼 보이는 값 " + std::to_string(rep.neutralized_injections) + "건은 텍스트로 저장)")
                           : "") +
                      (rep.converted_from_ansi ? " · CP949 등 시스템 인코딩을 UTF-8로 변환" : "") +
                      (rep.rows_quarantined > 0
                           ? (" · 계약 위반 " + std::to_string(rep.rows_quarantined) + "행은 '" + rep.quarantine_sheet + "' 시트로 격리")
                           : "");
        sync_formula_bar();
        update_title();
        scan_pii_for_sheet(sheet);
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
        ofs.write("\xEF\xBB\xBF", 3); // UTF-8 BOM: Korean Excel opens the file with the right encoding
        ofs.write(csv.data(), static_cast<std::streamsize>(csv.size()));
        status_msg_ = "'" + active_sheet_ + "' 시트를 CSV로 내보냈습니다: " + *p;
    }

    void import_jsonl_path(const std::string& path, bool flatten_nested) {
        std::filesystem::path fp(utf8_to_wide(path));
        std::string sheet = wide_to_utf8(fp.stem().wstring());
        if (sheet.empty()) sheet = "JsonlData";
        aegis::io::JsonlImportOptions opts;
        opts.flatten_nested = flatten_nested;
        aegis::io::JsonlImportReport rep;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            auto snap = wb_.capture_snapshot();
            rep = aegis::io::import_jsonl_file(wb_, sheet, path, opts);
            if (rep.ok) wb_.push_structural_undo(std::move(snap), "JSONL 가져오기");
            if (!rep.ok) {
                status_msg_ = "JSONL 가져오기 실패: " + rep.error;
                if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(rep.error).c_str(), L"JSONL 가져오기 오류", MB_ICONERROR);
                return;
            }
            active_sheet_ = rep.sheet;
            anchor_ = active_ = {0, 0};
            scroll_row_ = 0;
            scroll_col_ = 0;
            dirty_ = true;
            status_msg_ = "JSONL 스트리밍 로드 완료: " + std::to_string(rep.rows_loaded) + "행, " +
                          std::to_string(rep.cols_created) + "열, 건너뜀 " +
                          std::to_string(rep.malformed_lines_skipped) + "행 (" +
                          std::to_string(static_cast<int>(rep.elapsed_ms)) + "ms)";
        }
        sync_formula_bar();
        update_title();
        if (!rep.warnings.empty() && !smoke_test_) {
            std::string details = status_msg_ + "\n\n";
            for (const auto& warning : rep.warnings) details += "• " + warning + "\n";
            MessageBoxW(hwnd_, utf8_to_wide(details).c_str(), L"JSONL 가져오기 참고", MB_ICONINFORMATION);
        }
        scan_pii_for_sheet(active_sheet_);
    }

    void import_jsonl_interactive() {
        auto p = aegis::gui::open_file_dialog(
            hwnd_, L"JSONL / NDJSON 스트리밍 가져오기",
            L"JSON Lines (*.jsonl;*.ndjson)\0*.jsonl;*.ndjson\0모든 파일 (*.*)\0*.*\0");
        if (!p) return;
        int ans = MessageBoxW(
            hwnd_,
            L"중첩 JSON 객체 키를 점 표기법(예: user.id)으로 평탄화할까요?\n\n"
            L"예(Y): 중첩 키 평탄화 (user.id)\n"
            L"아니오(N): 원본 JSON 텍스트 열 유지",
            L"JSONL 평탄화 옵션",
            MB_YESNOCANCEL | MB_ICONQUESTION);
        if (ans == IDCANCEL) return;
        import_jsonl_path(*p, ans == IDYES);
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
        std::string sha;
        std::vector<std::string> exports;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (!wasm_.register_module(mod_name, bytes, err)) {
                status_msg_ = "WASM blocked: " + err;
                MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"WASM Security Sandbox", MB_ICONWARNING);
                return;
            }
            if (const auto* m = wasm_.get_module(mod_name)) {
                sha = m->sha256_hex;
                for (const auto& [ek, _] : m->exported_funcs) exports.push_back(ek);
            }
            dirty_ = true;
        }
        if (!exports.empty()) {
            const std::string default_fn = exports.front();
            auto udf_in = aegis::gui::prompt_text_dialog(
                hwnd_,
                L"WASM UDF 등록 (=WASM.<이름>)",
                utf8_to_wide("모듈 '" + mod_name + "' 등록 완료 (SHA-256: " + sha.substr(0, 16) + "...)\n"
                             "내보낸 함수 '" + default_fn + "'을 수식에서 호출할 UDF 이름을 입력하세요 (예: MY_FUNC):"),
                aegis::ascii_upper(default_fn));
            if (udf_in && !aegis::trim_sv(*udf_in).empty()) {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                aegis::security::WasmAbi abi = aegis::security::WasmAbi::Float64;
                if (const auto* m = wasm_.get_module(mod_name)) {
                    auto fit = m->exported_funcs.find(default_fn);
                    if (fit != m->exported_funcs.end() && fit->second < m->funcs.size()) {
                        const auto& ft = m->types[m->funcs[fit->second].type_idx];
                        bool all_i64 = !ft.results.empty() && ft.results[0] == 0x7E;
                        for (uint8_t pt : ft.params) if (pt != 0x7E) all_i64 = false;
                        if (all_i64) abi = aegis::security::WasmAbi::Decimal128Scaled;
                    }
                }
                if (wasm_.register_udf(*udf_in, mod_name, default_fn, abi, err)) {
                    wb_.rebuild_dag_and_recalc_all();
                    status_msg_ = "WASM UDF 등록됨: =WASM." + aegis::ascii_upper(*udf_in) + "(...) [ABI=" +
                                  std::string(aegis::security::to_string(abi)) + ", SHA256=" + sha.substr(0, 12) + "...]";
                    update_title();
                    return;
                }
            }
        }
        status_msg_ = "WASM 모듈 등록됨: '" + mod_name + "' (SHA256=" + sha.substr(0, 12) + "...)";
        update_title();
    }

    void manage_wasm_udfs_interactive() {
        std::ostringstream oss;
        oss << "=== 등록된 WASM 샌드박스 모듈 (Policy: Fuel=" << wasm_.policy().default_fuel_limit
            << ", Mem=" << wasm_.policy().max_memory_pages << " pages, Depth=" << wasm_.policy().max_call_depth
            << ", NoImports) ===\n";
        auto mods = wasm_.list_modules();
        if (mods.empty()) {
            oss << "  (없음)\n";
        } else {
            for (const auto& mname : mods) {
                const auto* m = wasm_.get_module(mname);
                if (!m) continue;
                oss << "  - " << m->name << " | SHA-256: " << m->sha256_hex.substr(0, 16) << "... | exports: ";
                bool first = true;
                for (const auto& [ek, _] : m->exported_funcs) {
                    if (!first) oss << ", ";
                    oss << ek;
                    first = false;
                }
                oss << "\n";
            }
        }
        oss << "\n=== 등록된 수식 UDF (=WASM.<이름>(...)) ===\n";
        auto udfs = wasm_.list_udfs();
        if (udfs.empty()) {
            oss << "  (없음)\n";
        } else {
            for (const auto& u : udfs) {
                oss << "  - =WASM." << u.udf_name << "(...) -> " << u.module_name << "::" << u.export_func
                    << " [" << aegis::security::to_string(u.abi) << "]\n";
            }
        }
        oss << "\n새 .wasm 모듈을 추가로 등록하시겠습니까?";
        int ans = MessageBoxW(hwnd_, utf8_to_wide(oss.str()).c_str(), L"WASM UDF 관리자", MB_YESNO | MB_ICONINFORMATION);
        if (ans == IDYES) load_wasm_interactive();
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
        // The editor is multi-line (Alt+Enter); cells store LF line breaks
        for (size_t p = input.find("\r\n"); p != std::string::npos; p = input.find("\r\n", p)) input.erase(p, 1);
        editor_reopened_ = false;

        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (auto why = wb_.check_validation(active_sheet_, active_, input)) {
                status_msg_ = "입력 제한: " + *why;
                const int answer = smoke_test_ ? IDCANCEL
                                               : MessageBoxW(hwnd_, utf8_to_wide(*why + "\n\n다시 입력하려면 [다시 시도]를 누르세요.").c_str(),
                                                             L"데이터 유효성 검사", MB_RETRYCANCEL | MB_ICONSTOP);
                if (answer == IDRETRY) { // reopen the editor with what was typed
                    start_inline();
                    SetWindowTextW(formula_edit_, w.c_str());
                    SendMessageW(formula_edit_, EM_SETSEL, 0, -1);
                    editing_changed_ = true;
                    editor_reopened_ = true;
                } else {
                    sync_formula_bar();
                }
                return;
            }
            aegis::EditResult er;
            if (input.find('\n') != std::string::npos && !input.starts_with("=")) {
                // A line break turns on wrap text and grows the row, in the same undo step
                const aegis::CellStyle* cur = wb_.cell_style(active_sheet_, active_);
                aegis::CellStyle st = cur ? *cur : aegis::CellStyle{};
                std::vector<std::pair<uint64_t, uint32_t>> heights;
                st.wrap = true;
                const auto* sh = wb_.get_sheet(active_sheet_);
                const float need = needed_height(input, st, col_width(active_.col));
                if (sh && need > sh->row_height(active_.row)) heights.emplace_back(active_.row, static_cast<uint32_t>(need));
                aegis::CellStyles styles;
                if (!cur || !cur->wrap) styles[active_] = st;
                er = wb_.set_cells_batch(active_sheet_, {{active_, input}}, "human", "셀 편집 " + active_.to_a1(), styles, heights);
            } else {
                er = wb_.set_cell(active_sheet_, active_, input, "human", "human");
            }
            if (!er.ok) {
                status_msg_ = "입력 거부" + (er.value.is_error() ? " (" + std::string(aegis::to_string(er.value.error())) + ")" : std::string()) +
                              ": " + er.error + " — 입력한 내용을 고친 뒤 Enter, 취소하려면 Esc";
                if (!smoke_test_) MessageBeep(MB_ICONWARNING);
                // Keep what was typed: a missing ')' or a unit typo is fixed, not retyped
                start_inline();
                SetWindowTextW(formula_edit_, w.c_str());
                SendMessageW(formula_edit_, EM_SETSEL, len, len);
                editing_changed_ = true;
                editor_reopened_ = true;
                return;
            }
            dirty_ = true;
            status_msg_ = active_sheet_ + "!" + active_.to_a1() + " = " + er.value.to_display_string(true);
        }
        move_selection(move_row, move_col, false);
        update_title();
    }

    void move_selection(int dr, int dc, bool extend_sel) {
        tag_revision_ = 0;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint64_t max_r = sh ? std::max<uint64_t>(sh->max_row + 100, 1000) : 1000;
        uint32_t max_c = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;

        refresh_filter_view();
        if (filt_on_) max_r = view_total();
        // Like Excel, Shift+arrow moves the far corner of the selection and the active cell (the
        // typing target, shown in the name box) stays where the selection started.
        aegis::CellCoord& mv = extend_sel ? anchor_ : active_;
        if (sh)
            if (const auto* m = sh->merge_at(mv)) {
                if (dc > 0) mv.col = m->end.col;
                if (dr > 0) mv.row = m->end.row;
            }
        int64_t nr = static_cast<int64_t>(row_to_view(mv.row)) + dr; // rows hidden by a filter are skipped
        int64_t nc = static_cast<int64_t>(mv.col) + dc;
        if (sh && dc != 0)
            while (nc > 0 && nc < static_cast<int64_t>(max_c) - 1 && sh->hidden_cols.count(static_cast<uint32_t>(nc))) nc += dc > 0 ? 1 : -1;
        if (nr < 0) nr = 0;
        if (nc < 0) nc = 0;
        if (static_cast<uint64_t>(nr) >= max_r) nr = static_cast<int64_t>(max_r - 1);
        if (static_cast<uint32_t>(nc) >= max_c) nc = static_cast<int64_t>(max_c - 1);

        mv = {view_to_row(static_cast<uint64_t>(nr)), static_cast<uint32_t>(nc)};
        if (sh) if (auto* m = sh->merge_at(mv)) mv = m->start;
        if (!extend_sel) anchor_ = active_;
        selected_chart_ = -1;

        uint64_t vis_r = std::max<uint64_t>(1, last_vis_rows_);
        const uint64_t av = static_cast<uint64_t>(nr);
        if (av >= pinned_rows() && av < scroll_row_+pinned_rows()) scroll_row_ = av-pinned_rows();
        if (av >= scroll_row_ + vis_r) scroll_row_ = av - vis_r + 1;
        if (mv.col >= pinned_cols() && mv.col < scroll_col_+pinned_cols()) scroll_col_ = mv.col-pinned_cols();
        if (mv.col >= scroll_col_ + std::max<uint32_t>(1, last_vis_cols_ - 1)) {
            scroll_col_ = mv.col - std::max<uint32_t>(1, last_vis_cols_ - 1) + 1;
        }
        sync_formula_bar();
    }

    using Coord = aegis::CellCoord;
    using Edits = std::vector<std::pair<Coord, std::string>>;
    aegis::FillCell capture(Coord coord) {
        auto state = wb_.capture_raw_state(active_sheet_, coord);
        auto* style = wb_.cell_style(active_sheet_, coord);
        auto value = wb_.get_cell_value(active_sheet_, coord);
        auto* sheet = wb_.get_sheet(active_sheet_);
        if (sheet && coord.col < sheet->columns.size()) {
            const auto& schema = sheet->columns[coord.col].schema;
            if (schema.encrypted && !wb_.is_key_unlocked(schema.key_id)) return {coord, "****", "****", false, {}};
        }
        auto raw = state.exists ? state.raw_input : value.to_raw_string();
        return {coord, raw, aegis::cell_input_text(value), state.is_formula, style ? *style : aegis::CellStyle{}};
    }
    bool bounded(Coord s, Coord e) {
        if ((row_to_view(e.row) - row_to_view(s.row) + 1) * (e.col - s.col + 1) <= 200000) return true;
        status_msg_ = "한 번에 최대 200,000셀까지 편집할 수 있습니다";
        return false;
    }
    bool apply_edits(const Edits& edits, const aegis::CellStyles& styles, const std::string& label) {
        if (edits.empty() && styles.empty()) return false;
        auto result = wb_.set_cells_batch(active_sheet_, edits, "human", label, styles);
        if (!result.ok) {
            status_msg_ = label + " 실패: " + result.error;
            return false;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = label;
        return true;
    }
    bool copy_selection(bool cut = false) {
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        refresh_filter_view();
        auto [s, e] = selection_bounds();
        if (!bounded(s, e)) return false;
        std::vector<std::vector<aegis::FillCell>> rows;
        std::ostringstream output;
        for (auto i = row_to_view(s.row); view_to_row(i) <= e.row; ++i) {
            if (!rows.empty()) output << "\r\n";
            auto& row = rows.emplace_back();
            for (auto c = s.col; c <= e.col; ++c) {
                if (!row.empty()) output << '\t';
                row.push_back(capture({view_to_row(i), c}));
                output << row.back().raw;
            }
        }
        if (rows.empty() || !aegis::gui::clipboard_set_text(hwnd_, output.str())) return false;
        clip_cells_ = std::move(rows);
        clip_sequence_ = GetClipboardSequenceNumber();
        clip_is_cut_ = cut;
        status_msg_ = cut ? "잘라내기" : "복사 완료";
        return true;
    }
    void clear_selection() {
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        refresh_filter_view();
        Edits edits;
        for (const auto& [s, e] : all_selections()) {
            if (!bounded(s, e)) return;
            for (auto i = row_to_view(s.row); view_to_row(i) <= e.row; ++i)
                for (auto c = s.col; c <= e.col; ++c)
                    edits.emplace_back(Coord{view_to_row(i), c}, "");
        }
        apply_edits(edits, {}, "내용 지우기");
    }
    void cut_selection() {
        if (copy_selection(true)) clear_selection();
    }

    // Evaluate a line of seeds independently for each selected column or row.
    bool fill_range(Coord s, Coord e, Coord tip, bool vertical, aegis::FillMode mode, std::string* preview = nullptr) {
        refresh_filter_view();
        auto lo = vertical ? int64_t(row_to_view(s.row)) : int64_t(s.col);
        auto hi = vertical ? int64_t(row_to_view(e.row)) : int64_t(e.col);
        auto stop = vertical ? int64_t(row_to_view(tip.row)) : int64_t(tip.col);
        auto first = vertical ? s.col : row_to_view(s.row);
        auto last = vertical ? e.col : row_to_view(e.row);
        if ((std::max(hi, stop) - std::min(lo, stop) + 1) * (last - first + 1) > 200000) {
            status_msg_ = "채우기 한도는 200,000셀입니다";
            return false;
        }
        if (stop == hi) return false;
        bool shrink = stop >= lo && stop < hi;
        auto coord = [&](int64_t i, uint64_t lane) -> Coord {
            return vertical ? Coord{view_to_row(i), uint32_t(lane)} : Coord{view_to_row(lane), uint32_t(i)};
        };
        Edits edits;
        aegis::CellStyles styles;
        for (auto lane = preview ? last : first; lane <= last; ++lane) {
            std::vector<aegis::FillCell> seeds;
            if (!shrink)
                for (auto i = lo; i <= hi; ++i)
                    seeds.push_back(capture(coord(i, lane)));
            auto begin = stop < lo ? stop : shrink ? stop + 1 : hi + 1;
            auto end = stop < lo ? lo - 1 : shrink ? hi : stop;
            if (preview) begin = end = stop;
            for (auto i = begin; i <= end; ++i) {
                auto dest = coord(i, lane);
                auto value = shrink ? "" : aegis::fill_value(seeds, i - lo, dest, mode);
                if (preview) {
                    *preview = shrink ? "내용 지우기" : value;
                    return true;
                }
                if (mode != aegis::FillMode::Formats || shrink) edits.emplace_back(dest, value);
                if (!shrink && mode != aegis::FillMode::WithoutFormats)
                    styles[dest] = seeds[aegis::cycle_index(i - lo, seeds.size())].style;
            }
        }
        return apply_edits(edits, styles, shrink ? "채우기 영역 줄이기" : "자동 채우기");
    }
    void fill_selection(bool down) {
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        auto [s, e] = selection_bounds();
        auto seed_end = e;
        if (down)
            seed_end.row = s.row;
        else
            seed_end.col = s.col;
        fill_range(s, seed_end, e, down, aegis::FillMode::Copy);
    }
    void select_all() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint64_t rows = sh ? std::max<uint64_t>(sh->max_row, 1) : 1;
        uint32_t cols = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 1)) : 1;
        active_ = {0, 0};
        anchor_ = {rows - 1, cols - 1};
        sync_formula_bar();
        status_msg_ = "전체 선택 ("+ std::to_string(rows) + "행 x " + std::to_string(cols) + "열)";
    }

    enum class PasteMode { All, Values, Formulas, Formats, Transpose };
    enum class TagKind { Fill, Paste };
    TagKind tag_kind_ = TagKind::Fill;
    PasteMode paste_mode_ = PasteMode::All;
    Coord paste_origin_{};
    static const char* paste_label(PasteMode mode) {
        switch (mode) {
            case PasteMode::Values: return "값만 붙여넣기";
            case PasteMode::Formulas: return "수식만 붙여넣기";
            case PasteMode::Formats: return "서식만 붙여넣기";
            case PasteMode::Transpose: return "행/열 바꿔 붙여넣기";
            default: return "붙여넣기";
        }
    }
    static HMENU build_paste_special_menu() {
        HMENU m = CreatePopupMenu();
        AppendMenuW(m, MF_STRING, CMD_PASTE_ALL, L"모두 (원본 서식 유지)");
        AppendMenuW(m, MF_STRING, CMD_PASTE_VALUES, L"값만\tCtrl+Shift+V");
        AppendMenuW(m, MF_STRING, CMD_PASTE_FORMULAS, L"수식만 (서식 제외)");
        AppendMenuW(m, MF_STRING, CMD_PASTE_FORMATS, L"서식만");
        AppendMenuW(m, MF_STRING, CMD_PASTE_TRANSPOSE, L"행/열 바꿈");
        return m;
    }
    void paste_clipboard(bool values_only = false) { paste_with(values_only ? PasteMode::Values : PasteMode::All); }

    // Pastes at the top-left of the selection, then selects the pasted block and offers the ▾ options tag
    bool paste_with(PasteMode mode, std::optional<Coord> at = std::nullopt) {
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        refresh_filter_view();
        const bool internal = !clip_cells_.empty() && clip_sequence_ == GetClipboardSequenceNumber();
        const bool cut = internal && clip_is_cut_;
        const Coord origin = at ? *at : selection_bounds().first;
        const bool transpose = mode == PasteMode::Transpose;
        std::vector<std::vector<aegis::FillCell>> grid;
        if (internal) {
            grid = clip_cells_;
        } else {
            if (mode == PasteMode::Formats) {
                status_msg_ = "서식만 붙여넣기는 AegisSheet 안에서 복사한 셀에만 쓸 수 있습니다";
                return false;
            }
            auto text = aegis::gui::clipboard_get_text(hwnd_);
            if (!text || text->empty()) return false;
            std::istringstream input(*text);
            std::string line;
            size_t cells = 0;
            while (std::getline(input, line)) {
                if (!line.empty() && line.back() == '\r') line.pop_back();
                auto& row = grid.emplace_back();
                size_t pos = 0;
                do {
                    auto tab = line.find('\t', pos);
                    auto value = line.substr(pos, tab - pos);
                    row.push_back({{}, value, value, false, {}});
                    if (++cells > 200000) {
                        status_msg_ = "붙여넣기 한도는 200,000셀입니다";
                        return false;
                    }
                    if (tab == std::string::npos) break;
                    pos = tab + 1;
                } while (true);
            }
        }
        if (grid.empty()) return false;
        Edits edits;
        aegis::CellStyles styles;
        const auto first = row_to_view(origin.row);
        uint64_t max_i = 0;
        uint32_t max_j = 0;
        for (size_t i = 0; i < grid.size(); ++i) {
            for (size_t j = 0; j < grid[i].size(); ++j) {
                const auto& source = grid[i][j];
                const size_t di = transpose ? j : i, dj = transpose ? i : j;
                const Coord dest{view_to_row(first + di), static_cast<uint32_t>(origin.col + dj)};
                max_i = std::max<uint64_t>(max_i, di);
                max_j = std::max<uint32_t>(max_j, static_cast<uint32_t>(dj));
                if (internal && mode != PasteMode::Values && mode != PasteMode::Formulas) styles[dest] = source.style;
                if (mode == PasteMode::Formats) continue;
                auto raw = mode == PasteMode::Values ? source.value : source.raw;
                if (mode != PasteMode::Values && source.formula && !cut)
                    raw = aegis::offset_formula(raw, int64_t(dest.row) - int64_t(source.origin.row),
                                                int64_t(dest.col) - source.origin.col);
                edits.emplace_back(dest, raw);
            }
        }
        // Rows that break a column contract are not pasted: they go to _Quarantine_<Sheet>
        std::vector<aegis::QuarantineRow> quarantined;
        std::vector<std::string> q_headers;
        if (mode != PasteMode::Formats) quarantine_paste(edits, styles, quarantined, q_headers);
        auto record_quarantine = [&]() {
            if (quarantined.empty()) return;
            std::string qerr;
            if (wb_.write_quarantine(active_sheet_, q_headers, quarantined, false, qerr)) {
                dirty_ = true;
                status_msg_ += " · 계약 위반 " + std::to_string(quarantined.size()) + "행은 '" +
                               aegis::quarantine_sheet_name(active_sheet_) + "' 시트로 격리";
            }
        };
        if (edits.empty() && styles.empty() && !quarantined.empty()) {
            status_msg_ = "붙여넣은 행이 모두 열 계약을 위반했습니다";
            record_quarantine();
            update_title();
            return false;
        }
        if (!apply_edits(edits, styles, paste_label(mode))) return false;
        record_quarantine();
        if (mode != PasteMode::Formats && edits.size() >= 3) {
            std::vector<uint32_t> touched_cols;
            touched_cols.reserve(edits.size());
            for (const auto& [coord, _] : edits) touched_cols.push_back(coord.col);
            scan_pii_for_sheet(active_sheet_, &touched_cols);
        }
        // Select the pasted block with the active cell at its top-left, like Excel
        active_ = origin;
        anchor_ = {view_to_row(first + max_i), origin.col + max_j};
        sync_formula_bar();
        if (cut) {
            clip_cells_.clear();
        } else {
            tag_kind_ = TagKind::Paste;
            tag_revision_ = wb_.revision();
            tag_sheet_ = active_sheet_;
            paste_mode_ = mode;
            paste_origin_ = origin;
        }
        return true;
    }
    void paste_options() {
        HMENU menu = build_paste_special_menu();
        const int checked[] = {CMD_PASTE_ALL, CMD_PASTE_VALUES, CMD_PASTE_FORMULAS, CMD_PASTE_FORMATS, CMD_PASTE_TRANSPOSE};
        CheckMenuItem(menu, checked[static_cast<int>(paste_mode_)], MF_BYCOMMAND | MF_CHECKED);
        POINT p{};
        GetCursorPos(&p);
        const int choice = TrackPopupMenu(menu, TPM_RETURNCMD, p.x, p.y, 0, hwnd_, nullptr);
        DestroyMenu(menu);
        if (!choice) return;
        const auto mode = static_cast<PasteMode>(std::find(std::begin(checked), std::end(checked), choice) - std::begin(checked));
        if (mode == paste_mode_ || tag_sheet_ != active_sheet_ || tag_revision_ != wb_.revision() ||
            wb_.undo_label() != paste_label(paste_mode_))
            return;
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        if (!wb_.undo("human")) return;
        const Coord origin = paste_origin_;
        if (!paste_with(mode, origin)) {
            wb_.redo("human"); // keep the previous paste if the new kind cannot be applied
            tag_revision_ = wb_.revision();
        }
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
            selected_chart_ = -1; // the chart it pointed at may be gone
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
            selected_chart_ = -1;
            dirty_ = true;
            sync_formula_bar();
            update_title();
            status_msg_ = "다시 실행: " + label_ko(label);
        } else {
            status_msg_ = "다시 실행할 작업이 없습니다";
        }
    }

    HWND search_window_ = nullptr;
    FINDREPLACEW search_{};
    wchar_t find_buffer_[512]{}, replace_buffer_[512]{};
    bool search_replaces_ = false;
    void find_dialog(bool replace = false) {
        if (search_window_) {
            if (replace == search_replaces_) {
                SetForegroundWindow(search_window_);
                return;
            }
            SendMessageW(search_window_, WM_CLOSE, 0, 0);
        }
        search_ = {};
        search_.lStructSize = sizeof(search_);
        search_.hwndOwner = hwnd_;
        search_.lpstrFindWhat = find_buffer_;
        search_.wFindWhatLen = 512;
        search_.lpstrReplaceWith = replace_buffer_;
        search_.wReplaceWithLen = 512;
        search_.Flags = FR_DOWN | FR_HIDEWHOLEWORD;
        search_replaces_ = replace;
        search_window_ = replace ? ReplaceTextW(&search_) : FindTextW(&search_);
    }
    void search_action(const FINDREPLACEW& request) {
        if (request.Flags & FR_DIALOGTERM) {
            search_window_ = nullptr;
            return;
        }
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        auto* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        bool sensitive = (request.Flags & FR_MATCHCASE) != 0;
        auto normalize = [&](std::string s) { return sensitive ? s : aegis::ascii_lower(s); };
        auto needle = normalize(wide_to_utf8(find_buffer_));
        auto replacement = wide_to_utf8(replace_buffer_);
        if (needle.empty()) return;
        Edits edits;
        std::vector<Coord> hits;
        for (uint32_t c = 0; c < sh->columns.size(); ++c) {
            const auto& column = sh->columns[c];
            if (column.schema.encrypted && !wb_.is_key_unlocked(column.schema.key_id)) continue;
            for (auto r : column.occupied_rows()) {
                Coord coord{r, c};
                if (wb_.row_hidden(*sh, r)) continue;
                auto state = wb_.capture_raw_state(active_sheet_, coord);
                auto raw = state.raw_input, key = normalize(raw);
                auto pos = key.find(needle);
                if (pos == std::string::npos &&
                    (search_replaces_ ||
                     normalize(wb_.get_display_value(active_sheet_, coord, false)).find(needle) == std::string::npos))
                    continue;
                hits.push_back(coord);
                if (!(request.Flags & FR_REPLACEALL) && (!(request.Flags & FR_REPLACE) || coord != active_)) continue;
                if (edits.size() >= 200000) {
                    status_msg_ = "한 번에 최대 200,000셀까지 바꿀 수 있습니다";
                    return;
                }
                std::string result;
                size_t from = 0;
                while (pos != std::string::npos) {
                    result.append(raw, from, pos - from);
                    result += replacement;
                    from = pos + needle.size();
                    pos = key.find(needle, from);
                }
                edits.emplace_back(coord, result + raw.substr(from));
            }
        }
        if (!edits.empty() && !apply_edits(edits, {}, "바꾸기 " + std::to_string(edits.size()) + "셀")) return;
        if (request.Flags & FR_REPLACEALL) {
            if (edits.empty()) status_msg_ = "바꿀 셀이 없습니다";
            return;
        }
        if (hits.empty()) {
            status_msg_ = "찾는 내용이 없습니다";
            return;
        }
        std::sort(hits.begin(), hits.end());
        if (request.Flags & FR_DOWN) {
            auto it = std::upper_bound(hits.begin(), hits.end(), active_);
            active_ = it == hits.end() ? hits.front() : *it;
        } else {
            auto it = std::lower_bound(hits.begin(), hits.end(), active_);
            active_ = it == hits.begin() ? hits.back() : *std::prev(it);
        }
        move_selection(0, 0, false);
        status_msg_ = "찾은 셀 " + active_.to_a1();
    }

    void goto_dialog() {
        auto dest = aegis::gui::prompt_text_dialog(hwnd_, L"이동",
            L"셀 주소, 범위 또는 이름 (예: G500, Sheet2!B3, A1:C20, 매출):", active_.to_a1(), false);
        if (!dest || aegis::trim_sv(*dest).empty()) return;
        std::string target(aegis::trim_sv(*dest));
        // A defined name goes to the range it stands for
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (const auto* d = wb_.find_name(target)) target = std::string(aegis::trim_sv(d->formula));
        }
        if (!target.empty() && target.front() == '=') target.erase(0, 1);
        std::string sheet = active_sheet_;
        if (auto bang = target.rfind('!'); bang != std::string::npos) {
            sheet = target.substr(0, bang);
            if (sheet.size() >= 2 && sheet.front() == '\'' && sheet.back() == '\'') sheet = sheet.substr(1, sheet.size() - 2);
            target = target.substr(bang + 1);
        }
        target.erase(std::remove(target.begin(), target.end(), '$'), target.end());
        std::string first = target, last = target;
        if (auto colon = target.find(':'); colon != std::string::npos) {
            first = target.substr(0, colon);
            last = target.substr(colon + 1);
        }
        auto a = aegis::CellCoord::from_a1(first);
        auto b = aegis::CellCoord::from_a1(last);
        if (a && b) {
            if (sheet != active_sheet_) {
                auto names = wb_.sheet_names();
                auto it = std::find_if(names.begin(), names.end(), [&](const std::string& n) { return aegis::ascii_lower(n) == aegis::ascii_lower(sheet); });
                if (it == names.end()) {
                    status_msg_ = "시트를 찾을 수 없습니다: " + sheet;
                    return;
                }
                dispatch_hit(HIT_SHEET_BASE + static_cast<int>(it - names.begin()));
            }
            anchor_ = *b;
            active_ = *a;
            move_selection(0, 0, true);
            status_msg_ = (a == b ? a->to_a1() : a->to_a1() + ":" + b->to_a1()) + "(으)로 이동했습니다";
            return;
        }
        std::string_view sv = target;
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
                bool enc_ok = false;
            run_busy(L"열을 암호화하는 중...", [&] {
                enc_ok = keystore_.encrypt_existing_column(wb_, active_sheet_, col_idx, dlg.schema.key_id, dlg.passphrase, err);
            });
            if (!enc_ok) {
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
        const bool contract_changed = next.not_null != cur.not_null || next.unique != cur.unique ||
                                      next.regex_pattern != cur.regex_pattern || next.min_val != cur.min_val ||
                                      next.max_val != cur.max_val;
        if (contract_changed && next.has_contract()) contract_check_dialog(true);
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
            // PBKDF2 with hundreds of thousands of rounds takes a moment: keep the window alive
            run_busy(L"암호를 확인하는 중...", [&] { ok = keystore_.unlock_with_passphrase_verified(target_key, *pass); });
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
        const uint64_t rev_before = wb_.revision();
        wb_.upgrade_legacy_encryption(up_err);
        if (wb_.revision() != rev_before) { // ciphertext was rewritten: the file must be saved again
            dirty_ = true;
            update_title();
        }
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

    // Inserts as many rows as the selection spans, above it
    void insert_row_above() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        refresh_filter_view();
        auto [s, e] = selection_bounds();
        const uint64_t count = std::min<uint64_t>(selected_visible_rows().size(), 10000);
        if (!wb_.insert_rows(active_sheet_, s.row, count, err)) {
            status_msg_ = "행 삽입 실패: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"행 삽입", MB_ICONWARNING);
            return;
        }
        (void)e;
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = std::to_string(s.row + 1) + "행 위에 새 행 " + std::to_string(count) + "개를 삽입했습니다 (수식 참조 자동 조정)";
    }

    // Deletes every visible row of the selection (rows hidden by a filter are kept, like Excel)
    void delete_current_row() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        refresh_filter_view();
        auto rows = selected_visible_rows();
        if (rows.empty()) return;
        if (rows.size() > 100000) {
            status_msg_ = "한 번에 최대 100,000행까지 삭제할 수 있습니다";
            return;
        }
        const uint64_t top = rows.front();
        if (!wb_.delete_rows(active_sheet_, rows, err)) {
            status_msg_ = "행 삭제 실패: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"행 삭제", MB_ICONWARNING);
            return;
        }
        anchor_ = active_ = {top, active_.col};
        dirty_ = true;
        refresh_filter_view();
        sync_formula_bar();
        update_title();
        status_msg_ = std::to_string(rows.size()) + "개 행을 삭제했습니다 (Ctrl+Z로 되돌리기)";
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
        keystore_.create_key_with_passphrase("hr-key", kDemoPass, aegis::security::CryptoKeyStore::kMinKdfIterations);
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

    void agent_applied() { dirty_ = true; update_title(); if (GetFocus() != formula_edit_) sync_formula_bar(); status_msg_ = "AI 변경을 자동 적용했습니다"; }

    void simulate_ai_patch() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.get_sheet("Sales")) {
            status_msg_ = "먼저 예제 통합 문서를 불러오세요 (또는 MCP로 AI를 연결)";
            return;
        }
        auto prop = gk_.propose_batch_patch(
            make_agent_token(), "", "Sample AI proposal: update Sales Qty",
            {{"Sales", {0, 2}, "180"}, {"Sales", {2, 2}, "250"}});
        if (prop.applied) { dirty_ = true; sync_formula_bar(); update_title(); status_msg_ = "AI 변경을 자동 적용했습니다"; return; }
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
        auto snap = wb_.capture_snapshot();
        sql_result_ = aegis::SqlEngine::bind_query_sheet(wb_, "SqlView", sql_query_);
        if (sql_result_.ok) {
            wb_.push_structural_undo(std::move(snap), "SQL 결과 시트 만들기");
            active_sheet_ = "SqlView";
            anchor_ = active_ = {0, 0};
            scroll_row_ = 0;
            scroll_col_ = 0;
            dirty_ = true;
            sync_formula_bar();
            update_title();
            status_msg_ = "SQL 결과를 동적 바인딩 시트 'SqlView'로 생성했습니다 (데이터 > SQL 뷰 새로 고침 지원)";
        }
    }

    void refresh_sql_views_interactive() {
        aegis::SqlRefreshReport rep;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            auto snap = wb_.capture_snapshot();
            rep = aegis::SqlEngine::refresh_all_bound_views(wb_);
            if (rep.refreshed_sheets > 0) {
                wb_.push_structural_undo(std::move(snap), "SQL 뷰 새로 고침");
                dirty_ = true;
            }
        }
        sync_formula_bar();
        update_title();
        if (rep.refreshed_sheets == 0 && rep.failed_sheets == 0) {
            status_msg_ = "새로 고칠 동적 SQL 바인딩 시트가 없습니다";
        } else {
            status_msg_ = "SQL 동적 뷰 새로 고침 완료: " + std::to_string(rep.refreshed_sheets) + "개 성공" +
                          (rep.failed_sheets > 0 ? (", " + std::to_string(rep.failed_sheets) + "개 실패") : "");
        }
    }

    void create_scenario_branch_interactive() {
        auto bname = aegis::gui::prompt_text_dialog(
            hwnd_, L"시나리오 브랜치 만들기",
            utf8_to_wide("현재 브랜치 '" + wb_.versioning().active_scenario_branch() +
                         "'에서 분기할 새 시나리오 브랜치 이름 (예: scenario_optimistic):"),
            "scenario_optimistic");
        if (!bname || aegis::trim_sv(*bname).empty()) return;
        std::string err;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (!wb_.versioning().create_scenario_branch(wb_, std::string(aegis::trim_sv(*bname)), "GUI scenario branch", err)) {
                status_msg_ = "브랜치 생성 실패: " + err;
                MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"시나리오 브랜치", MB_ICONWARNING);
                return;
            }
            if (!wb_.versioning().checkout_scenario_branch(wb_, std::string(aegis::trim_sv(*bname)), err)) {
                status_msg_ = "브랜치 전환 실패: " + err;
                return;
            }
            dirty_ = true;
            status_msg_ = "시나리오 브랜치 '" + wb_.versioning().active_scenario_branch() + "' 생성 및 전환 완료";
        }
        sync_formula_bar();
        update_title();
    }

    void checkout_scenario_branch_interactive() {
        std::string list_hint = "사용 가능한 브랜치: ";
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            auto list = wb_.versioning().list_scenario_branches();
            if (list.empty()) {
                MessageBoxW(hwnd_, L"전환할 시나리오 브랜치가 없습니다. 먼저 시나리오 브랜치를 만드세요.",
                            L"시나리오 브랜치", MB_ICONINFORMATION);
                return;
            }
            for (size_t i = 0; i < list.size(); ++i) {
                if (i > 0) list_hint += ", ";
                list_hint += list[i].name;
                if (list[i].name == wb_.versioning().active_scenario_branch()) list_hint += " (현재)";
            }
        }
        std::optional<std::string> target = pick_scenario_branch(L"시나리오 브랜치 전환 (Checkout)", L"전환할 브랜치", false);
        if (!target || aegis::trim_sv(*target).empty()) return;
        std::string err;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (!wb_.versioning().checkout_scenario_branch(wb_, std::string(aegis::trim_sv(*target)), err)) {
                status_msg_ = "브랜치 전환 실패: " + err;
                MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"시나리오 브랜치", MB_ICONWARNING);
                return;
            }
            auto names = wb_.sheet_names();
            if (!wb_.get_sheet(active_sheet_) && !names.empty()) active_sheet_ = names.front();
            anchor_ = active_ = {0, 0};
            scroll_row_ = scroll_col_ = 0;
            dirty_ = true; // the cells and the active branch changed
            status_msg_ = "시나리오 브랜치 '" + wb_.versioning().active_scenario_branch() + "'로 전환했습니다";
        }
        sync_formula_bar();
        update_title();
    }

    // Lists the scenario branches (optionally without the active one) and returns the chosen name
    std::optional<std::string> pick_scenario_branch(const std::wstring& title, const std::wstring& label, bool skip_active) {
        std::vector<std::string> names;
        std::string active;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            active = wb_.versioning().active_scenario_branch();
            for (const auto& b : wb_.versioning().list_scenario_branches())
                if (!(skip_active && b.name == active)) names.push_back(b.name);
        }
        if (names.empty()) {
            MessageBoxW(hwnd_, L"선택할 시나리오 브랜치가 없습니다.", title.c_str(), MB_ICONINFORMATION);
            return std::nullopt;
        }
        using F = aegis::gui::FormField;
        std::vector<F> form(1);
        form[0].kind = F::Kind::List;
        form[0].label = label;
        for (const auto& n : names) form[0].options.push_back(utf8_to_wide(n + (n == active ? "  (현재)" : "")));
        if (aegis::gui::form_dialog(hwnd_, title, form, {L"선택"}) != 0 || form[0].selected < 0) return std::nullopt;
        return names[static_cast<size_t>(form[0].selected)];
    }

    void delete_scenario_branch_interactive() {
        auto name = pick_scenario_branch(L"시나리오 브랜치 삭제", L"삭제할 브랜치", true);
        if (!name) return;
        const std::wstring q = L"시나리오 브랜치 '" + utf8_to_wide(*name) + L"'을(를) 삭제할까요? 되돌릴 수 없습니다.";
        if (MessageBoxW(hwnd_, q.c_str(), L"시나리오 브랜치 삭제", MB_YESNO | MB_ICONWARNING) != IDYES) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        std::string err;
        if (wb_.versioning().delete_scenario_branch(*name, err)) {
            dirty_ = true;
            update_title();
            status_msg_ = "시나리오 브랜치를 삭제했습니다: " + *name;
        } else {
            status_msg_ = "삭제하지 못했습니다: " + err;
        }
    }

    // ---- Name Manager ----
    void name_manager_dialog() {
        for (;;) {
            std::vector<aegis::DefinedName> names;
            {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                names = wb_.defined_names();
            }
            using F = aegis::gui::FormField;
            std::vector<F> form(2);
            form[0].kind = F::Kind::Info;
            form[0].label = L"이름은 수식에서 셀 주소 대신 쓸 수 있습니다 (=SUM(매출)*세율). "
                            L"=LAMBDA(x, ...)로 정의하면 함수처럼 부를 수 있습니다 (=부가세(100)).";
            form[1].kind = F::Kind::List;
            form[1].label = L"정의된 이름";
            for (const auto& d : names) form[1].options.push_back(utf8_to_wide(d.name + "   " + d.formula));
            const int pressed = aegis::gui::form_dialog(hwnd_, L"이름 관리자", form, {L"새로 만들기", L"편집", L"삭제"});
            if (pressed < 0) return;
            const bool have = form[1].selected >= 0 && static_cast<size_t>(form[1].selected) < names.size();
            if (pressed == 0) {
                auto [s, e] = selection_bounds();
                define_name_dialog("", "=" + sheet_prefix(active_sheet_) + "$" + absolute_part(s) + (s == e ? "" : ":$" + absolute_part(e)), "");
            } else if (pressed == 1 && have) {
                const auto& d = names[static_cast<size_t>(form[1].selected)];
                define_name_dialog(d.name, d.formula, d.comment);
            } else if (pressed == 2 && have) {
                const auto& d = names[static_cast<size_t>(form[1].selected)];
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                std::string err;
                if (wb_.remove_name(d.name, err)) {
                    dirty_ = true;
                    update_title();
                    status_msg_ = "이름을 삭제했습니다: " + d.name;
                }
            }
        }
    }
    static std::string absolute_part(aegis::CellCoord c) {
        std::string a1 = c.to_a1();
        size_t digit = a1.find_first_of("0123456789");
        return a1.substr(0, digit) + "$" + a1.substr(digit);
    }
    void define_name_dialog(const std::string& name, const std::string& formula, const std::string& comment) {
        using F = aegis::gui::FormField;
        std::vector<F> form(3);
        form[0].kind = F::Kind::Text;
        form[0].label = L"이름";
        form[0].text = name;
        form[1].kind = F::Kind::Text;
        form[1].label = L"참조 대상 / 수식";
        form[1].text = formula;
        form[2].kind = F::Kind::Text;
        form[2].label = L"설명 (선택)";
        form[2].text = comment;
        if (aegis::gui::form_dialog(hwnd_, name.empty() ? L"새 이름" : L"이름 편집", form, {L"저장"}) != 0) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        std::string err;
        const std::string new_name(aegis::trim_sv(form[0].text));
        if (!name.empty() && aegis::ascii_lower(name) != aegis::ascii_lower(new_name)) wb_.remove_name(name, err);
        if (!wb_.define_name(new_name, form[1].text, err, form[2].text)) {
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"이름 정의", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = "이름을 정의했습니다: " + new_name;
    }

    // ---- Changing the passphrase of an encrypted column: decrypt and encrypt again under a new key ----
    void change_column_key_dialog() {
        std::string old_key;
        uint32_t col = active_.col;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
            if (!sh || col >= sh->columns.size() || !sh->columns[col].schema.encrypted) {
                MessageBoxW(hwnd_, L"암호화된 열의 셀을 선택한 뒤 다시 실행하세요.", L"열 암호 변경", MB_ICONINFORMATION);
                return;
            }
            old_key = sh->columns[col].schema.key_id;
            if (!keystore_.is_unlocked(old_key)) {
                MessageBoxW(hwnd_, L"먼저 이 열의 키를 잠금 해제하세요 (보안 > 암호화 열 잠금 해제).", L"열 암호 변경", MB_ICONINFORMATION);
                return;
            }
        }
        using F = aegis::gui::FormField;
        std::vector<F> form(4);
        form[0].kind = F::Kind::Info;
        form[0].label = L"새 암호로 열을 다시 암호화합니다. 새 키 이름으로 저장되며, 이전 암호로는 더 이상 열 수 없습니다.";
        form[1].kind = F::Kind::Text;
        form[1].label = L"새 키 이름";
        form[1].text = old_key + "-2";
        form[2].kind = F::Kind::Text;
        form[2].label = L"새 암호";
        form[2].password = true;
        form[3].kind = F::Kind::Text;
        form[3].label = L"새 암호 확인";
        form[3].password = true;
        if (aegis::gui::form_dialog(hwnd_, L"열 암호 변경", form, {L"변경"}) != 0) return;
        if (form[2].text.size() < 8 || form[2].text != form[3].text) {
            MessageBoxW(hwnd_, L"새 암호는 8자 이상이어야 하고 두 번 같게 입력해야 합니다.", L"열 암호 변경", MB_ICONWARNING);
            return;
        }
        const std::string new_key(aegis::trim_sv(form[1].text));
        std::string err;
        bool ok = false;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex()); // held by this thread for the whole job
        if (new_key.empty() || keystore_.has_metadata(new_key)) {
            MessageBoxW(hwnd_, L"새 키 이름이 비어 있거나 이미 있는 키입니다. 다른 이름을 입력하세요.", L"열 암호 변경", MB_ICONWARNING);
            return;
        }
        run_busy(L"열을 새 암호로 다시 암호화하는 중...", [&] {
            if (!keystore_.decrypt_column_to_plaintext(wb_, active_sheet_, col, err)) return;
            ok = keystore_.encrypt_existing_column(wb_, active_sheet_, col, new_key, form[2].text, err);
            if (!ok) { // put the old key back so the column never stays in plaintext
                std::string undo_err;
                keystore_.encrypt_existing_column(wb_, active_sheet_, col, old_key, "", undo_err);
            }
        });
        aegis::security::secure_zero_memory(form[2].text.data(), form[2].text.size());
        aegis::security::secure_zero_memory(form[3].text.data(), form[3].text.size());
        if (!ok) {
            MessageBoxW(hwnd_, utf8_to_wide("암호를 변경하지 못했습니다: " + err).c_str(), L"열 암호 변경", MB_ICONERROR);
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = "열을 새 키 '" + new_key + "'로 다시 암호화했습니다";
    }

    void merge_scenario_branch_interactive() {
        std::string active_br;
        std::string list_hint = "병합 가능한 시나리오 브랜치: ";
        std::string default_src;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            active_br = wb_.versioning().active_scenario_branch();
            auto list = wb_.versioning().list_scenario_branches();
            size_t count = 0;
            for (const auto& b : list) {
                if (b.name == active_br) continue;
                if (count > 0) list_hint += ", ";
                list_hint += b.name;
                if (default_src.empty()) default_src = b.name;
                ++count;
            }
            if (count == 0) {
                MessageBoxW(hwnd_, L"병합할 다른 시나리오 브랜치가 없습니다.", L"3-Way 병합", MB_ICONINFORMATION);
                return;
            }
        }
        std::optional<std::string> src = pick_scenario_branch(L"시나리오 3-Way 병합",
                                                              utf8_to_wide("'" + active_br + "'로 병합할 브랜치"), true);
        if (!src || aegis::trim_sv(*src).empty()) return;
        const std::string src_name(aegis::trim_sv(*src));

        aegis::ThreeWayDiffReport diff;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            diff = wb_.versioning().diff_scenario_branches(wb_, active_br, src_name);
        }
        if (!diff.ok) {
            MessageBoxW(hwnd_, utf8_to_wide(diff.error).c_str(), L"3-Way 병합 오류", MB_ICONWARNING);
            return;
        }
        std::map<aegis::FullCellKey, aegis::MergeResolution> resolutions;
        if (!diff.conflicts.empty()) {
            auto chosen = aegis::gui::merge_conflicts_dialog(hwnd_, diff);
            if (!chosen) {
                status_msg_ = "3-Way 병합이 취소되었습니다";
                return;
            }
            resolutions = std::move(*chosen);
        }
        aegis::MergeResult mres;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            mres = wb_.versioning().merge_scenario_branch(wb_, src_name, resolutions, "human");
            if (!mres.ok) {
                status_msg_ = "병합 실패: " + mres.error;
                MessageBoxW(hwnd_, utf8_to_wide(mres.error).c_str(), L"3-Way 병합 오류", MB_ICONWARNING);
                return;
            }
            dirty_ = true;
            status_msg_ = "'" + src_name + "' -> '" + active_br + "' 3-Way 병합 완료 (자동 " +
                          std::to_string(mres.auto_merged_count) + "건, 충돌 해결 " +
                          std::to_string(mres.resolved_conflict_count) + "건)";
        }
        sync_formula_bar();
        update_title();
    }

    void toggle_pipe_server() {
        if (pipe_server_.is_running()) {
            pipe_server_.stop();
            status_msg_ = "MCP 파이프 서버를 중지했습니다";
        } else {
            std::string err;
            if (pipe_server_.start("AegisSheet_Live_" + std::to_string(GetCurrentProcessId()), err)) {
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
        const std::string lower_cur = aegis::ascii_lower(current_file_path_);
        const bool file_supported = lower_cur.ends_with(".aegis") || lower_cur.ends_with(".xlsx") || lower_cur.ends_with(".xlsm");
        bool live = pipe_server_.is_running() || current_file_path_.empty() || !file_supported;
        if (live) {
            args.emplace_back("--connect-live");
            args.emplace_back(std::to_string(GetCurrentProcessId()));
        } else {
            args.emplace_back("--stdio");
            if (gk_.auto_apply()) args.emplace_back("--auto-approve");
            args.emplace_back("--file"); args.emplace_back(current_file_path_);
            args.emplace_back("--max-cells"); args.emplace_back("50");
            args.emplace_back("--allow-wasm");
        }
        entry["args"] = std::move(args);
        servers["aegissheet"] = std::move(entry);
        root["mcpServers"] = std::move(servers);
        aegis::gui::clipboard_set_text(hwnd_, root.dump(2));
        status_msg_ = live && !pipe_server_.is_running() ? "라이브 설정을 복사했습니다. 이 창에서 MCP 파이프를 켜면 연결됩니다" : "MCP 서버 설정 JSON을 복사했습니다";
    }

    void set_inspector(bool open, InspectorTab t) {
        const bool changed = inspector_open_ != open;
        inspector_open_ = open;
        tab_ = t;
        layout_child_controls();
        if (changed) save_settings();
    }

    // ------------------------------------------------------------------------
    // Direct2D Rendering
    // ------------------------------------------------------------------------
    HRESULT render() {
        if (busy_) return S_OK; // a worker thread owns the workbook right now
        if (!ensure_device_resources()) return E_FAIL;

        auto t0 = std::chrono::steady_clock::now();
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        refresh_outline_if_stale();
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
        const float COL_HDR_H = col_hdr_h();
        constexpr float ROW_H = 25.0f;

        const float split_x = split_x_for(W);
        split_x_ = split_x;
        const float KPI_BAR_H = kpi_bar_visible_ ? 26.0f : 0.0f;
        const bool show_update_banner = update_banner_visible();
        const float UPDATE_BANNER_H = show_update_banner ? 34.0f : 0.0f;
        const bool show_pii_banner = pii_banner_visible();
        const float PII_BANNER_H = show_pii_banner ? 34.0f : 0.0f;
        const float grid_top = TOOLBAR_H + FORMULA_H + KPI_BAR_H + UPDATE_BANNER_H + PII_BANNER_H;
        const float grid_bottom = H - STATUS_H - SHEET_TAB_H - SB_SIZE;
        const float grid_right = split_x - SB_SIZE;

        rt_->BeginDraw();
        rt_->Clear(D2D1::ColorF(light_theme_ ? 0xFFFFFF : 0x10151D));

        auto draw_txt = [&](const std::wstring& w, D2D1_RECT_F rc, ID2D1SolidColorBrush* br, IDWriteTextFormat* fmt = nullptr) {
            rt_->DrawText(w.c_str(), static_cast<UINT32>(w.size()), fmt ? fmt : txt_ui_, rc, br);
        };
        auto draw_btn = [&](int id, float x, float y, float bw, float bh, const std::wstring& label, ID2D1SolidColorBrush* fill) {
            D2D1_RECT_F rc = D2D1::RectF(x, y, x + bw, y + bh);
            const bool is_accent = (fill == br_accent_ || fill == br_green_ || fill == br_red_ || fill == br_amber_);
            const bool is_disabled = (fill == br_input_);
            const bool hovered = (id != 0 && id == hover_hit_ && !is_disabled);
            ID2D1SolidColorBrush* eff_fill = (hovered && !is_accent) ? br_btn_hover_ : fill;
            ID2D1SolidColorBrush* eff_border = hovered ? br_sel_border_ : (is_accent ? fill : br_grid_strong_);
            ID2D1SolidColorBrush* eff_txt = is_accent ? br_on_accent_ : (is_disabled ? br_muted_ : br_text_);
            rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), eff_fill);
            rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), eff_border, hovered ? 1.2f : 1.0f);
            draw_txt(label, D2D1::RectF(x + 3.0f, y, x + bw - 3.0f, y + bh), eff_txt, txt_btn_);
            hits_.push_back({rc, id});
        };
        // Fluent flat toolbar button: clean ghost surface at rest, crisp pill on hover or active/accent state
        auto draw_tb_btn = [&](int id, float x, float y, float bw, float bh, const std::wstring& label,
                               ID2D1SolidColorBrush* accent_fill, bool disabled = false) {
            D2D1_RECT_F rc = D2D1::RectF(x, y, x + bw, y + bh);
            const bool is_accent = (accent_fill != nullptr && !disabled);
            const bool hovered = (id != 0 && id == hover_hit_ && !disabled);
            if (is_accent) {
                rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), accent_fill);
                if (hovered) rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), br_on_accent_, 1.0f);
            } else if (hovered) {
                rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), br_btn_hover_);
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), br_grid_strong_, 1.0f);
            }
            ID2D1SolidColorBrush* eff_txt = is_accent ? br_on_accent_ : (disabled ? br_muted_ : br_text_);
            draw_txt(label, D2D1::RectF(x + 3.0f, y, x + bw - 3.0f, y + bh), eff_txt, txt_btn_);
            hits_.push_back({rc, id});
        };

        // 1. Modern Fluent Two-Row Ribbon Toolbar (TOOLBAR_H = 76 DIPs)
        rt_->FillRectangle(D2D1::RectF(0, 0, W, TOOLBAR_H), br_panel_);
        float bx = 8.0f;
        tb_overflow_.clear();
        auto add_tb = [&](int id, float bw, const std::wstring& lbl, ID2D1SolidColorBrush* accent = nullptr, bool disabled = false) {
            if (bx + bw < W - 40.0f) {
                draw_tb_btn(id, bx, 5.0f, bw, 28.0f, lbl, accent, disabled);
                bx += bw + 3.0f;
            } else {
                tb_overflow_.push_back({id, lbl}); // reachable from the » button
            }
        };
        auto tb_sep = [&]() {
            if (bx + 6.0f < W - 40.0f) {
                const float sx = snap_half(bx + 3.0f);
                rt_->DrawLine(D2D1::Point2F(sx, 10.0f), D2D1::Point2F(sx, 28.0f), br_grid_strong_, 1.0f);
            }
            bx += 8.0f;
        };
        add_tb(HIT_BTN_NEW, 54, L"새 문서");
        add_tb(HIT_BTN_OPEN, 44, L"열기");
        add_tb(HIT_BTN_SAVE, 48, L"저장", dirty_ ? br_accent_ : nullptr);
        add_tb(HIT_BTN_XLSX, 94, L"Excel 내보내기");
        add_tb(HIT_BTN_CSV, 88, L"CSV 가져오기");
        tb_sep();
        add_tb(HIT_BTN_UNDO, 64, L"실행 취소", nullptr, !wb_.can_undo());
        add_tb(HIT_BTN_REDO, 64, L"다시 실행", nullptr, !wb_.can_redo());
        add_tb(HIT_BTN_FIND, 44, L"찾기");
        tb_sep();
        add_tb(HIT_BTN_ADD_COL, 48, L"+ 열");
        add_tb(HIT_BTN_SCHEMA, 58, L"열 설정");
        bool any_unlocked = !keystore_.all_key_metadata().empty() &&
                            keystore_.is_unlocked(keystore_.all_key_metadata().begin()->first);
        add_tb(HIT_BTN_LOCK_TOGGLE, 74, any_unlocked ? L"키 잠그기" : L"잠금 해제",
               any_unlocked ? br_amber_ : nullptr);
        tb_sep();
        add_tb(HIT_BTN_PIPE, 80, pipe_server_.is_running() ? L"● MCP 켜짐" : L"MCP 파이프",
               pipe_server_.is_running() ? br_green_ : nullptr);
        add_tb(HIT_BTN_INSP_TOGGLE, 86, inspector_open_ ? L"검사기 숨기기" : L"검사기 보기");

        // Formatting row (clean ribbon strip with soft emerald toggle pills)
        rt_->DrawLine(D2D1::Point2F(0, snap_half(38.0f)), D2D1::Point2F(W, snap_half(38.0f)), br_grid_line_, 1.0f);
        const aegis::CellStyle* act_style = wb_.cell_style(active_sheet_, active_);
        const aegis::Sheet* act_sheet = wb_.get_sheet(active_sheet_);
        float fx = 8.0f;
        auto add_fmt = [&](int id, float bw, const std::wstring& lbl, bool on, IDWriteTextFormat* tf = nullptr, float y_nudge = 0.0f) {
            if (fx + bw >= W - 40.0f) {
                tb_overflow_.push_back({id, lbl});
                return;
            }
            const bool hovered = (id != 0 && id == hover_hit_);
            D2D1_RECT_F rc = D2D1::RectF(fx, 43.0f, fx + bw, 70.0f);
            if (on) {
                rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), br_toggle_bg_);
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), br_toggle_border_, 1.0f);
            } else if (hovered) {
                rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), br_btn_hover_);
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 5.0f, 5.0f), br_grid_strong_, 1.0f);
            }
            ID2D1SolidColorBrush* tbr = on ? br_toggle_txt_ : br_text_;
            D2D1_RECT_F trc = D2D1::RectF(fx + 2.0f, 43.0f + y_nudge, fx + bw - 2.0f, 70.0f + y_nudge);
            rt_->DrawText(lbl.c_str(), static_cast<UINT32>(lbl.size()), tf ? tf : txt_btn_, trc, tbr);
            hits_.push_back({rc, id});
            fx += bw + 3.0f;
        };
        auto sep = [&]() {
            if (fx + 5.0f < W - 40.0f) {
                const float sx = snap_half(fx + 2.0f);
                rt_->DrawLine(D2D1::Point2F(sx, 48.0f), D2D1::Point2F(sx, 65.0f), br_grid_strong_, 1.0f);
            }
            fx += 7.0f;
        };
        // Font box and size box, like Excel's Home tab: they show the active cell's font and size and
        // open a list on click (the font list draws each name in its own face)
        auto add_box = [&](int id, float bw, const std::wstring& lbl) {
            if (fx + bw >= W - 40.0f) {
                tb_overflow_.push_back({id, lbl});
                return;
            }
            const bool hovered = (id == hover_hit_);
            const D2D1_RECT_F rc = D2D1::RectF(fx, 45.0f, fx + bw, 68.0f);
            rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 4.0f, 4.0f), hovered ? br_btn_hover_ : br_input_);
            rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 4.0f, 4.0f), hovered ? br_sel_border_ : br_grid_strong_, 1.0f);
            draw_txt(lbl, D2D1::RectF(rc.left + 6.0f, rc.top, rc.right - 16.0f, rc.bottom), br_text_, txt_small_);
            draw_txt(L"▾", D2D1::RectF(rc.right - 15.0f, rc.top, rc.right - 2.0f, rc.bottom), br_muted_, txt_btn_);
            hits_.push_back({rc, id});
            fx += bw + 3.0f;
        };
        add_box(HIT_FONT_NAME, 118, font_display_name(act_style ? act_style->font_name : std::string()));
        add_box(HIT_FONT_SIZE, 46, font_size_label(act_style ? act_style->font_tenths : 0));
        add_fmt(HIT_FONT_GROW, 30, L"가+", false);
        add_fmt(HIT_FONT_SHRINK, 30, L"가-", false);
        sep();
        add_fmt(HIT_FMT_BOLD, 28, L"B", act_style && act_style->bold, txt_hdr_);
        add_fmt(HIT_FMT_ITALIC, 28, L"I", act_style && act_style->italic, txt_fx_ ? txt_fx_ : txt_btn_);
        {
            const bool u_on = act_style && act_style->underline;
            const float ux0 = fx;
            add_fmt(HIT_FMT_UNDERLINE, 28, L"U", u_on, nullptr, -1.0f);
            if (ux0 + 28.0f < W - 40.0f) {
                rt_->DrawLine(D2D1::Point2F(ux0 + 9.0f, 64.5f), D2D1::Point2F(ux0 + 19.0f, 64.5f),
                              u_on ? br_toggle_txt_ : br_text_, 1.2f);
            }
        }
        {
            const float fcx = fx;
            add_fmt(HIT_FMT_FONT_COLOR, 52, L"글자색", false, nullptr, -2.5f);
            if (fcx + 52.0f < W - 40.0f) {
                D2D1_RECT_F sw = D2D1::RectF(fcx + 8.0f, 64.5f, fcx + 44.0f, 68.0f);
                rt_->FillRoundedRectangle(D2D1::RoundedRect(sw, 1.5f, 1.5f), dyn_brush(last_font_color_));
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(sw, 1.5f, 1.5f), br_grid_strong_, 0.6f);
            }
            const float flx = fx;
            add_fmt(HIT_FMT_FILL, 52, L"채우기", false, nullptr, -2.5f);
            if (flx + 52.0f < W - 40.0f) {
                D2D1_RECT_F sw = D2D1::RectF(flx + 8.0f, 64.5f, flx + 44.0f, 68.0f);
                rt_->FillRoundedRectangle(D2D1::RoundedRect(sw, 1.5f, 1.5f), dyn_brush(last_fill_color_));
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(sw, 1.5f, 1.5f), br_grid_strong_, 0.6f);
            }
        }
        add_fmt(HIT_FMT_CLEAR, 70, L"서식 지우기", false);
        add_fmt(HIT_FMT_PAINTER, 62, L"서식 복사", painter_.has_value());
        add_fmt(HIT_BORDERS, 58, L"테두리 ▾", false);
        sep();
        const std::string nf = act_style ? act_style->num_format : std::string();
        add_fmt(HIT_NF_GENERAL, 38, L"일반", nf.empty());
        add_fmt(HIT_NF_THOUSANDS, 48, L"#,##0", nf == "#,##0");
        add_fmt(HIT_NF_DEC2, 38, L"0.00", nf == "#,##0.00");
        add_fmt(HIT_NF_PERCENT, 28, L"%", nf == "0.0%");
        add_fmt(HIT_NF_WON, 28, L"₩", nf == "₩#,##0");
        add_fmt(HIT_NF_DATE, 38, L"날짜", nf == "yyyy-mm-dd");
        add_fmt(HIT_DEC_INC, 34, L".0+", false);
        add_fmt(HIT_DEC_DEC, 34, L".0-", false);
        sep();
        const aegis::HAlign al = act_style ? act_style->align : aegis::HAlign::General;
        add_fmt(HIT_AL_LEFT, 38, L"왼쪽", al == aegis::HAlign::Left);
        add_fmt(HIT_AL_CENTER, 48, L"가운데", al == aegis::HAlign::Center);
        add_fmt(HIT_AL_RIGHT, 48, L"오른쪽", al == aegis::HAlign::Right);
        add_fmt(HIT_FMT_WRAP, 54, L"줄 바꿈", act_style && act_style->wrap);
        sep();
        add_fmt(HIT_CF, 82, L"조건부 서식 ▾", false);
        add_fmt(HIT_FILTER_TOGGLE, 46, L"필터", act_sheet && act_sheet->filter.active);
        add_fmt(HIT_CHART, 58, L"차트 ▾", false);
        sep();
        add_fmt(HIT_COL_INSERT, 54, L"열 삽입", false);
        add_fmt(HIT_COL_DELETE, 54, L"열 삭제", false);
        if (!tb_overflow_.empty()) draw_tb_btn(HIT_TB_MORE, W - 34.0f, 5.0f, 28.0f, 28.0f, L"»", nullptr);
        rt_->DrawLine(D2D1::Point2F(0, snap_half(TOOLBAR_H - 1.0f)), D2D1::Point2F(W, snap_half(TOOLBAR_H - 1.0f)), br_grid_strong_, 1.0f);

        // 2. Formula Bar Background (Name Box 6..114, fx button 117..139, native EDIT 146..split_x-14)
        rt_->FillRectangle(D2D1::RectF(0, TOOLBAR_H, W, TOOLBAR_H + FORMULA_H), br_header_);
        rt_->DrawLine(D2D1::Point2F(0, snap_half(TOOLBAR_H + FORMULA_H - 1.0f)), D2D1::Point2F(split_x, snap_half(TOOLBAR_H + FORMULA_H - 1.0f)), br_grid_strong_, 1.0f);
        // Like Excel's name box: just the cell (the sheet is in the tabs). While a formula from another
        // sheet is being edited, the cell it belongs to is shown with its sheet.
        std::string coord_lbl = !edit_origin_ ? active_.to_a1()
                                : edit_origin_->sheet == active_sheet_ ? edit_origin_->active.to_a1()
                                                                       : edit_origin_->sheet + "!" + edit_origin_->active.to_a1();
        {
            const D2D1_RECT_F nb = D2D1::RectF(6, TOOLBAR_H + 4, 114, TOOLBAR_H + FORMULA_H - 4);
            const bool nb_hover = (hover_hit_ == HIT_NAME_BOX);
            rt_->FillRoundedRectangle(D2D1::RoundedRect(nb, 4, 4), nb_hover ? br_btn_hover_ : br_input_);
            rt_->DrawRoundedRectangle(D2D1::RoundedRect(nb, 4, 4), nb_hover ? br_sel_border_ : br_grid_strong_, 1.0f);
            draw_txt(utf8_to_wide(coord_lbl), D2D1::RectF(nb.left + 6, nb.top + 1, nb.right - 16, nb.bottom - 1), br_sel_border_, txt_bold_);
            draw_txt(L"▾", D2D1::RectF(nb.right - 16, nb.top, nb.right - 2, nb.bottom), br_muted_, txt_btn_);
            hits_.push_back({nb, HIT_NAME_BOX});
        }
        {
            const D2D1_RECT_F fxb = D2D1::RectF(117, TOOLBAR_H + 4, 139, TOOLBAR_H + FORMULA_H - 4);
            const bool fx_hover = (hover_hit_ == HIT_FX_BTN);
            if (fx_hover) {
                rt_->FillRoundedRectangle(D2D1::RoundedRect(fxb, 4, 4), br_btn_hover_);
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(fxb, 4, 4), br_grid_strong_, 1.0f);
            }
            draw_txt(L"fx", fxb, fx_hover ? br_sel_border_ : br_muted_, txt_fx_ ? txt_fx_ : txt_btn_);
            hits_.push_back({fxb, HIT_FX_BTN});
        }
        D2D1_RECT_F fbox = D2D1::RectF(143, TOOLBAR_H + 4, split_x - 10, TOOLBAR_H + FORMULA_H - 4);
        const bool fbox_focus = (GetFocus() == formula_edit_ || inline_);
        rt_->FillRoundedRectangle(D2D1::RoundedRect(fbox, 4, 4), br_input_);
        rt_->DrawRoundedRectangle(D2D1::RoundedRect(fbox, 4, 4), fbox_focus ? br_sel_border_ : br_grid_strong_, fbox_focus ? 1.5f : 1.0f);

        if (inline_) draw_txt(editor_text(), D2D1::RectF(fbox.left + 6.0f, fbox.top + 3.0f, fbox.right - 6.0f, fbox.bottom - 2.0f), br_text_, txt_small_);

        // 2a. Live Top KPI Bar (clean metric chips, KPI_BAR_H = 26 DIPs)
        if (kpi_bar_visible_) {
            const float ky0 = TOOLBAR_H + FORMULA_H;
            const float ky1 = ky0 + KPI_BAR_H;
            rt_->FillRectangle(D2D1::RectF(0, ky0, split_x, ky1), dyn_brush(light_theme_ ? 0xF8FAFC : 0x131A25));
            rt_->DrawLine(D2D1::Point2F(0, snap_half(ky1 - 1.0f)), D2D1::Point2F(split_x, snap_half(ky1 - 1.0f)), br_grid_line_, 1.0f);
            auto [ks, ke] = selection_bounds();
            refresh_kpi_cache(ks, ke);
            float kx = 8.0f;
            auto draw_chip = [&](const std::wstring& lbl, const std::wstring& val, ID2D1SolidColorBrush* val_br, bool pill = false) {
                const float lw = lbl.empty() ? 0.0f : (measure_text_w(lbl, txt_kpi_lbl_) + 4.0f);
                const float vw = measure_text_w(val, txt_kpi_val_);
                const float cw = lw + vw + (pill ? 14.0f : 6.0f);
                if (kx + cw > split_x - 8.0f) return;
                if (pill) {
                    D2D1_RECT_F pr = D2D1::RectF(kx, ky0 + 4.0f, kx + cw, ky1 - 4.0f);
                    rt_->FillRoundedRectangle(D2D1::RoundedRect(pr, 4.0f, 4.0f), br_toggle_bg_);
                    draw_txt(val, D2D1::RectF(pr.left + 7.0f, ky0, pr.right - 5.0f, ky1), br_toggle_txt_, txt_kpi_val_);
                } else {
                    if (!lbl.empty()) {
                        draw_txt(lbl, D2D1::RectF(kx, ky0, kx + lw, ky1), br_muted_, txt_kpi_lbl_);
                    }
                    draw_txt(val, D2D1::RectF(kx + lw, ky0, kx + lw + vw + 4.0f, ky1), val_br, txt_kpi_val_);
                }
                kx += cw + 12.0f;
            };
            draw_chip(L"", utf8_to_wide(cached_kpi_.scope_label), br_toggle_txt_, true);
            if (cached_kpi_.encrypted_redacted) {
                draw_chip(L"행", utf8_to_wide(format_number_commas(std::to_string(cached_kpi_.row_count))), br_text_);
                draw_chip(L"", L"🔒 Encrypted (****)", br_amber_);
            } else {
                draw_chip(L"행", utf8_to_wide(format_number_commas(std::to_string(cached_kpi_.row_count))), br_text_);
                if (cached_kpi_.has_sum) {
                    std::string sum_s = format_number_commas(cached_kpi_.sum_dec.to_string()) +
                                        (cached_kpi_.unit.empty() ? "" : (" " + cached_kpi_.unit));
                    draw_chip(L"합계", utf8_to_wide(sum_s), br_sel_border_);
                }
                if (cached_kpi_.has_median) {
                    draw_chip(L"중앙값", utf8_to_wide(format_double_pretty(cached_kpi_.median)), br_text_);
                }
                draw_chip(L"결측", utf8_to_wide(format_number_commas(std::to_string(cached_kpi_.missing_count))),
                          cached_kpi_.missing_count > 0 ? br_amber_ : br_muted_);
                draw_chip(L"이상치", utf8_to_wide(format_number_commas(std::to_string(cached_kpi_.outlier_count))),
                          cached_kpi_.outlier_count > 0 ? br_red_ : br_muted_);
                if (outline_active()) {
                    draw_chip(L"그룹", std::to_wstring(smart_outline_.groups.size()), br_sel_border_);
                }
            }
        }

        // 2a-2. Non-blocking Auto-Update Ready banner (shown only when a newer GitHub Release is available)
        if (show_update_banner && pending_update_) {
            const float uy0 = TOOLBAR_H + FORMULA_H + KPI_BAR_H;
            const float uy1 = uy0 + UPDATE_BANNER_H;
            const bool ready = pending_update_->downloaded_verified;
            rt_->FillRectangle(D2D1::RectF(0, uy0, split_x, uy1),
                               dyn_brush(ready ? (light_theme_ ? 0xDCFCE7 : 0x0F2E22)
                                               : (light_theme_ ? 0xDBEAFE : 0x172554)));
            rt_->DrawLine(D2D1::Point2F(0, uy1 - 0.5f), D2D1::Point2F(split_x, uy1 - 0.5f),
                          ready ? br_green_ : br_accent_, 1.2f);
            std::string umsg;
            if (ready && pending_update_->is_installer) {
                umsg = "⬇ 새 버전 " + pending_update_->latest_version +
                       " 자동 다운로드 완료 (SHA-256 검증됨) — 클릭하여 바로 설치하세요";
            } else if (ready) {
                umsg = "⬇ 새 버전 " + pending_update_->latest_version +
                       " 포터블 ZIP 다운로드 완료 (SHA-256 검증됨)";
            } else {
                umsg = "⬇ 새 버전 " + pending_update_->latest_version +
                       " 출시됨 — GitHub 릴리스에서 다운로드할 수 있습니다";
            }
            const float dismiss_w = 50.0f;
            const float notes_w = 68.0f;
            const float act_w = ready ? (pending_update_->is_installer ? 124.0f : 84.0f) : 88.0f;
            const float right_pad = 10.0f;
            const float dismiss_x = std::max(260.0f, split_x - right_pad - dismiss_w);
            const float notes_x = std::max(180.0f, dismiss_x - 6.0f - notes_w);
            const float act_x = std::max(80.0f, notes_x - 6.0f - act_w);
            draw_txt(utf8_to_wide(umsg), D2D1::RectF(10.0f, uy0 + 7.0f, act_x - 8.0f, uy1 - 4.0f),
                     dyn_brush(ready ? (light_theme_ ? 0x166534 : 0x6EE7B7)
                                     : (light_theme_ ? 0x1E40AF : 0x93C5FD)),
                     txt_small_);
            const std::wstring act_lbl = ready ? (pending_update_->is_installer ? L"지금 설치 및 재시작" : L"폴더 열기")
                                               : L"릴리스 열기";
            draw_btn(HIT_UPDATE_INSTALL, act_x, uy0 + 4.0f, act_w, 26.0f, act_lbl, ready ? br_green_ : br_accent_);
            draw_btn(HIT_UPDATE_NOTES, notes_x, uy0 + 4.0f, notes_w, 26.0f, L"변경사항", br_btn_);
            draw_btn(HIT_UPDATE_DISMISS, dismiss_x, uy0 + 4.0f, dismiss_w, 26.0f, L"닫기", br_btn_);
        }

        // 2b. Non-blocking PII detection notification banner (between KPI/Update Banner and Grid)
        if (show_pii_banner) {
            const float by0 = TOOLBAR_H + FORMULA_H + KPI_BAR_H + UPDATE_BANNER_H;
            const float by1 = grid_top;
            rt_->FillRectangle(D2D1::RectF(0, by0, split_x, by1), dyn_brush(light_theme_ ? 0xFEF3C7 : 0x3B2A14));
            rt_->DrawLine(D2D1::Point2F(0, by1 - 0.5f), D2D1::Point2F(split_x, by1 - 0.5f), br_amber_, 1.2f);
            std::string summary = "⚠ 민감정보(PII) 감지: ";
            const size_t shown = std::min<size_t>(pii_banner_.findings.size(), 3);
            for (size_t i = 0; i < shown; ++i) {
                const auto& f = pii_banner_.findings[i];
                if (i > 0) summary += ", ";
                int pct = static_cast<int>(std::round(f.match_ratio * 100.0));
                summary += "'" + f.col_name + "' (" + std::string(aegis::security::display_name_ko(f.dominant_kind)) +
                           " " + std::to_string(pct) + "%)";
            }
            if (pii_banner_.findings.size() > shown) {
                summary += " 외 " + std::to_string(pii_banner_.findings.size() - shown) + "열";
            }
            const float dismiss_w = 54.0f;
            const float enc_w = 132.0f;
            const float right_pad = 10.0f;
            const float dismiss_x = std::max(220.0f, split_x - right_pad - dismiss_w);
            const float enc_x = std::max(80.0f, dismiss_x - 6.0f - enc_w);
            draw_txt(utf8_to_wide(summary), D2D1::RectF(10.0f, by0 + 7.0f, enc_x - 8.0f, by1 - 4.0f),
                     dyn_brush(light_theme_ ? 0x92400E : 0xFBBF24), txt_small_);
            draw_btn(HIT_PII_ENCRYPT_ALL, enc_x, by0 + 4.0f, enc_w, 26.0f, L"원클릭 열 암호화", br_amber_);
            draw_btn(HIT_PII_DISMISS, dismiss_x, by0 + 4.0f, dismiss_w, 26.0f, L"닫기", br_btn_);
        }

        // 3. Virtualized Grid
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        refresh_filter_view();
        uint32_t ncols = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;
        uint64_t total_rows = view_total();
        auto [sel_s, sel_e] = selection_bounds();
        // While a formula picks references on another sheet, that sheet's own selection is not shown
        const bool show_sel = !(edit_origin_ && edit_origin_->sheet != active_sheet_);
        if (!show_sel) sel_s = sel_e = Coord{UINT64_MAX / 2, UINT32_MAX / 2};

        grid_rect_ = D2D1::RectF(0, grid_top, grid_right, grid_bottom);
        if (inline_) {
            auto rect=range_rect(active_,active_);
            if (rect.right<=rect.left || rect.bottom<=rect.top || rect.left>=grid_right || rect.top>=grid_bottom) {
                inline_=false; layout_child_controls();
            } else inline_layout();
        }
        rt_->PushAxisAlignedClip(grid_rect_, D2D1_ANTIALIAS_MODE_ALIASED);
        rt_->FillRectangle(D2D1::RectF(0, grid_top, grid_right, grid_top + COL_HDR_H), br_header_);
        // Excel-style top-left Select-All corner triangle
        {
            const bool corner_hover = (pointer_x_ >= 0.0f && pointer_x_ < ROW_HDR_W && pointer_y_ >= grid_top && pointer_y_ < grid_top + COL_HDR_H);
            if (corner_hover) rt_->FillRectangle(D2D1::RectF(0, grid_top, ROW_HDR_W, grid_top + COL_HDR_H), br_hdr_hover_);
            ID2D1PathGeometry* tri = nullptr;
            if (SUCCEEDED(d2d_factory_->CreatePathGeometry(&tri)) && tri) {
                ID2D1GeometrySink* sink = nullptr;
                if (SUCCEEDED(tri->Open(&sink)) && sink) {
                    const float tx = ROW_HDR_W - 6.0f;
                    const float ty = grid_top + COL_HDR_H - 6.0f;
                    sink->BeginFigure(D2D1::Point2F(tx - 11.0f, ty), D2D1_FIGURE_BEGIN_FILLED);
                    sink->AddLine(D2D1::Point2F(tx, ty));
                    sink->AddLine(D2D1::Point2F(tx, ty - 11.0f));
                    sink->EndFigure(D2D1_FIGURE_END_CLOSED);
                    sink->Close();
                    sink->Release();
                    rt_->FillGeometry(tri, corner_hover ? br_sel_border_ : br_grid_strong_);
                }
                tri->Release();
            }
        }

        auto get_col_w = [&](uint32_t c) -> float { return col_width(c); };
        auto col_left = [&](uint32_t c) { return column_x(c); };
        auto row_top = [&](uint64_t r) { return row_y(r); };

        std::vector<std::pair<uint32_t, std::pair<float, float>>> vis_col_spans;
        float cx = ROW_HDR_W;
        for (uint32_t slot = 0; cx < grid_right; ++slot) {
            uint32_t c = slot < pinned_cols() ? slot : slot + scroll_col_;
            if (c >= ncols) break;
            if (sh && sh->hidden_cols.count(c)) continue; // hidden: no width, nothing drawn
            float cw = get_col_w(c);
            float x1 = cx + cw;
            vis_col_spans.push_back({c, {cx, x1}});
            col_headers_.push_back({c, D2D1::RectF(cx, grid_top, x1 - 4.0f, grid_top + COL_HDR_H)});
            col_borders_.push_back({c, x1});

            std::string letter = aegis::CellCoord{0, c}.to_a1();
            while (!letter.empty() && letter.back() >= '0' && letter.back() <= '9') letter.pop_back();
            std::string hdr = letter;
            std::string badge_txt;
            bool col_locked = false;
            if (sh && c < sh->columns.size()) {
                // Excel-like: plain letters for ordinary columns; name/type/unit/lock only when customised
                const auto& sc = sh->columns[c].schema;
                if (sc.name != letter) hdr = letter + " · " + sc.name;
                if (sc.type != aegis::StrongType::Any) badge_txt += std::string(aegis::to_string(sc.type));
                std::string u = sc.unit.to_string();
                if (!u.empty()) badge_txt += (badge_txt.empty() ? "" : "·") + u;
                col_locked = sc.encrypted;
            }
            const bool col_sel = (c >= sel_s.col && c <= sel_e.col);
            const bool col_hover = (!col_sel && pointer_x_ >= cx && pointer_x_ < x1 && pointer_y_ >= grid_top && pointer_y_ < grid_top + COL_HDR_H);
            if (col_sel) {
                rt_->FillRectangle(D2D1::RectF(cx, grid_top, x1, grid_top + COL_HDR_H), br_sel_);
                rt_->FillRectangle(D2D1::RectF(cx, grid_top + COL_HDR_H - 2.5f, x1, grid_top + COL_HDR_H), br_sel_border_);
            } else if (col_hover) {
                rt_->FillRectangle(D2D1::RectF(cx, grid_top, x1, grid_top + COL_HDR_H), br_hdr_hover_);
            }
            const bool plain_hdr = (hdr == letter && badge_txt.empty() && !col_locked);
            if (plain_hdr) {
                draw_txt(utf8_to_wide(hdr), D2D1::RectF(cx + 2, grid_top + 1, x1 - 2, grid_top + 30),
                         col_sel ? br_sel_border_ : br_text_, txt_hdr_);
            } else {
                std::string full_hdr = hdr;
                if (!badge_txt.empty()) full_hdr += " [" + badge_txt + "]";
                if (col_locked) full_hdr += " 🔒";
                draw_txt(utf8_to_wide(full_hdr), D2D1::RectF(cx + 6, grid_top + 2, x1 - 6, grid_top + 28),
                         col_sel ? br_sel_border_ : br_text_, txt_kpi_val_);
            }
            if (profile_mode_ && sh && c < sh->columns.size()) {
                refresh_profile_cache();
                if (c < cached_profile_.columns.size()) {
                    const auto& cp = cached_profile_.columns[c];
                    const float inner_l = cx + 6.0f;
                    const float inner_r = x1 - 6.0f;
                    const float inner_w = std::max(8.0f, inner_r - inner_l);
                    if (cp.encrypted) {
                        D2D1_RECT_F badge = D2D1::RectF(inner_l, grid_top + 30.0f, inner_r, grid_top + 52.0f);
                        rt_->FillRoundedRectangle(D2D1::RoundedRect(badge, 3, 3), dyn_brush(light_theme_ ? 0xFEF3C7 : 0x3B2A14));
                        rt_->DrawRoundedRectangle(D2D1::RoundedRect(badge, 3, 3), br_amber_, 1.0f);
                        draw_txt(L"Encrypted (****)", D2D1::RectF(badge.left + 4, badge.top + 3, badge.right - 2, badge.bottom),
                                 dyn_brush(light_theme_ ? 0x92400E : 0xFBBF24), txt_small_);
                    } else {
                        const float fill_frac = std::clamp(1.0f - static_cast<float>(cp.missing_pct / 100.0), 0.0f, 1.0f);
                        const float bar_y0 = grid_top + 26.0f;
                        const float bar_y1 = grid_top + 31.0f;
                        rt_->FillRectangle(D2D1::RectF(inner_l, bar_y0, inner_r, bar_y1), br_red_);
                        if (fill_frac > 0.0f) {
                            rt_->FillRectangle(D2D1::RectF(inner_l, bar_y0, inner_l + inner_w * fill_frac, bar_y1), br_green_);
                        }
                        uint64_t max_bin = 0;
                        for (uint64_t b : cp.histogram) max_bin = std::max(max_bin, b);
                        const float hist_y0 = grid_top + 34.0f;
                        const float hist_y1 = grid_top + 60.0f;
                        const float hist_h = hist_y1 - hist_y0;
                        if (max_bin > 0) {
                            const float bw = inner_w / 16.0f;
                            for (size_t bi = 0; bi < 16; ++bi) {
                                float bh = hist_h * static_cast<float>(cp.histogram[bi]) / static_cast<float>(max_bin);
                                if (bh > 0.5f) {
                                    float bx0 = inner_l + static_cast<float>(bi) * bw;
                                    float bx1 = std::max(bx0 + 1.0f, bx0 + bw - 1.0f);
                                    rt_->FillRectangle(D2D1::RectF(bx0, hist_y1 - bh, bx1, hist_y1), br_sel_border_);
                                }
                            }
                        } else {
                            std::string sub = "고유 " + std::to_string(cp.distinct_count) + " · 결측 " +
                                              std::to_string(static_cast<int>(std::round(cp.missing_pct))) + "%";
                            draw_txt(utf8_to_wide(sub), D2D1::RectF(inner_l, hist_y0 + 3.0f, inner_r, hist_y1), br_muted_, txt_small_);
                        }
                    }
                }
            }
            const float gx = snap_half(x1);
            rt_->DrawLine(D2D1::Point2F(gx, grid_top), D2D1::Point2F(gx, grid_top + COL_HDR_H), br_grid_strong_, 1.0f);
            rt_->DrawLine(D2D1::Point2F(gx, grid_top + COL_HDR_H), D2D1::Point2F(gx, grid_bottom), br_grid_line_, 1.0f);
            cx = x1;
        }
        rt_->DrawLine(D2D1::Point2F(0, snap_half(grid_top + COL_HDR_H - 0.5f)),
                      D2D1::Point2F(grid_right, snap_half(grid_top + COL_HDR_H - 0.5f)), br_grid_strong_, 1.0f);
        last_vis_cols_ = static_cast<uint32_t>(std::max<size_t>(1, vis_col_spans.size()));

        aegis::CondExtentCache extents;
        const bool has_rules = sh && !sh->cond_rules.empty();
        row_borders_.clear();
        const uint64_t pinned_r = pinned_rows();
        uint64_t full_rows = 0;
        // Cell borders sit on the gridlines (shared by two cells), so they are drawn after every
        // fill: a neighbour's fill would otherwise paint over half of a border drawn earlier.
        std::vector<std::pair<aegis::CellStyle, D2D1_RECT_F>> deferred_borders;
        // Text that runs on into empty cells to its right (Excel's overflow). It is drawn after every
        // cell so a neighbour's fill cannot cover it, and the gridlines it crosses are hidden.
        struct OverflowText {
            std::wstring text;
            IDWriteTextFormat* fmt;
            D2D1_RECT_F rc;
            D2D1_COLOR_F color;
        };
        std::vector<OverflowText> overflow_texts;
        std::vector<std::pair<D2D1_POINT_2F, D2D1_POINT_2F>> hidden_gridlines;
        float row_cursor = grid_top + COL_HDR_H;
        for (uint64_t vr = 0; row_cursor < grid_bottom; ++vr) {
            const uint64_t view = vr < pinned_r ? vr : vr + scroll_row_;
            if (view >= total_rows) break;
            const bool is_ol = outline_active();
            const auto ol_map = is_ol ? smart_outline_.map_view_row(view) : aegis::SmartOutline::ViewRowMapping{view_to_row(view), -1, false};
            const uint64_t r = ol_map.sheet_row;
            float y0 = row_cursor;
            float y1 = y0 + (sh ? static_cast<float>(sh->row_height(r)) : ROW_H) * zoom_;
            row_cursor = y1;
            if (y1 <= grid_bottom) ++full_rows;
            row_borders_.push_back({r, y1});

            const bool row_sel = (r >= sel_s.row && r <= sel_e.row);
            const bool row_hover = (!row_sel && pointer_x_ >= 0.0f && pointer_x_ < ROW_HDR_W && pointer_y_ >= y0 && pointer_y_ < y1);
            rt_->FillRectangle(D2D1::RectF(0, y0, ROW_HDR_W, y1), row_sel ? br_sel_ : (row_hover ? br_hdr_hover_ : br_header_));
            if (row_sel) {
                rt_->FillRectangle(D2D1::RectF(ROW_HDR_W - 2.5f, y0, ROW_HDR_W, y1), br_sel_border_);
            }
            const bool filtered_row = filt_on_ && sh && sh->filter.active && r > sh->filter.header_row && r < sh->max_row;
            const float gy = snap_half(y1);
            if (is_ol && ol_map.is_group_header && ol_map.group_idx >= 0 &&
                static_cast<size_t>(ol_map.group_idx) < smart_outline_.groups.size()) {
                const auto& grp = smart_outline_.groups[static_cast<size_t>(ol_map.group_idx)];
                D2D1_RECT_F ob = D2D1::RectF(3.0f, y0 + 3.0f, 21.0f, y1 - 3.0f);
                rt_->FillRoundedRectangle(D2D1::RoundedRect(ob, 3, 3), grp.collapsed ? br_accent_ : br_btn_);
                draw_txt(grp.collapsed ? L"▶" : L"▼", D2D1::RectF(ob.left + 2, ob.top, ob.right - 1, ob.bottom),
                         grp.collapsed ? br_on_accent_ : br_text_, txt_btn_);
                hits_.push_back({ob, HIT_OUTLINE_BASE + ol_map.group_idx});
                draw_txt(std::to_wstring(r + 1), D2D1::RectF(23, y0, ROW_HDR_W - 6, y1), br_sel_border_, txt_row_hdr_);
                rt_->DrawLine(D2D1::Point2F(0, gy), D2D1::Point2F(ROW_HDR_W, gy), br_grid_strong_, 1.0f);
                rt_->DrawLine(D2D1::Point2F(ROW_HDR_W, gy), D2D1::Point2F(grid_right, gy), br_grid_line_, 1.0f);
                if (grp.collapsed) {
                    rt_->FillRectangle(D2D1::RectF(ROW_HDR_W, y0, grid_right, y1), br_toggle_bg_);
                    std::string sum_s = "▶ [" + grp.label + "]   (" + std::to_string(grp.count) + "건";
                    if (grp.has_numeric_agg) {
                        sum_s += " · 합계: " + format_number_commas(grp.sum.to_string()) +
                                 " · 평균: " + format_double_pretty(std::round(grp.avg * 100.0) / 100.0);
                    }
                    sum_s += ")";
                    draw_txt(utf8_to_wide(sum_s), D2D1::RectF(ROW_HDR_W + 10.0f, y0, grid_right - 8.0f, y1), br_toggle_txt_, txt_kpi_val_);
                    continue;
                }
            } else {
                draw_txt(std::to_wstring(r + 1), D2D1::RectF(4, y0, ROW_HDR_W - 8, y1),
                         (row_sel || filtered_row) ? br_sel_border_ : br_muted_, txt_row_hdr_);
                rt_->DrawLine(D2D1::Point2F(0, gy), D2D1::Point2F(ROW_HDR_W, gy), br_grid_strong_, 1.0f);
                rt_->DrawLine(D2D1::Point2F(ROW_HDR_W, gy), D2D1::Point2F(grid_right, gy), br_grid_line_, 1.0f);
            }

            for (size_t ci = 0; ci < vis_col_spans.size(); ++ci) {
                const auto& [c, span] = vis_col_spans[ci];
                float x0 = span.first;
                float x1 = span.second;
                aegis::CellValue cv;
                aegis::CellStyle st;
                std::optional<aegis::DataBar> bar;
                const bool in_sheet = sh && c < sh->columns.size();
                if (in_sheet) {
                    cv = wb_.get_cell_value(active_sheet_, {r, c}, false);
                    if (const aegis::CellStyle* base = wb_.cell_style(active_sheet_, {r, c})) st = *base;
                    if (has_rules) st = wb_.effective_style(active_sheet_, {r, c}, cv, &bar, &extents);
                }
                if (st.fill_color) rt_->FillRectangle(D2D1::RectF(x0 + 0.5f, y0 + 0.5f, x1 - 0.5f, y1 - 0.5f), dyn_brush(*st.fill_color));
                if (outlier_highlight_ && in_sheet && cv.is_numeric() && !sh->columns[c].schema.encrypted) {
                    refresh_profile_cache();
                    if (c < cached_profile_.columns.size() && cached_profile_.columns[c].is_numeric_outlier(cv.as_double().value_or(0.0))) {
                        rt_->FillRectangle(D2D1::RectF(x0 + 0.5f, y0 + 0.5f, x1 - 0.5f, y1 - 0.5f), dyn_brush(light_theme_ ? 0xFEE2E2 : 0x4A1D24));
                        rt_->DrawRectangle(D2D1::RectF(x0 + 1.0f, y0 + 1.0f, x1 - 1.0f, y1 - 1.0f), br_amber_, 1.2f);
                    }
                }
                if (bar) {
                    float axis = x0 + 2 + (x1 - x0 - 4) * float(bar->axis), end = x0 + 2 + (x1 - x0 - 4) * float(bar->fraction);
                    rt_->FillRoundedRectangle(D2D1::RoundedRect({std::min(axis, end), y0 + 3, std::max(axis, end), y1 - 3}, 2.0f, 2.0f), dyn_brush(bar->color));
                }
                if (st.borders) deferred_borders.emplace_back(st, D2D1_RECT_F{x0, y0, x1, y1});
                // Excel-style multi-cell selection: keep the active cell unshaded so you clearly see the typing target
                const bool is_active_cell = (show_sel && r == active_.row && c == active_.col);
                if (r >= sel_s.row && r <= sel_e.row && c >= sel_s.col && c <= sel_e.col) {
                    if (!is_active_cell) rt_->FillRectangle(D2D1::RectF(x0, y0, x1, y1), br_sel_);
                } else if (show_sel && !extra_sel_.empty()) {
                    for (const auto& [ea, eb] : extra_sel_) {
                        if (r >= std::min(ea.row, eb.row) && r <= std::max(ea.row, eb.row) && c >= std::min(ea.col, eb.col) &&
                            c <= std::max(ea.col, eb.col)) {
                            rt_->FillRectangle(D2D1::RectF(x0, y0, x1, y1), br_sel_);
                            break;
                        }
                    }
                }
                if (in_sheet && !sh->notes.empty() && sh->notes.count({r, c})) { // note marker: crisp crimson corner
                    ID2D1PathGeometry* tri = nullptr;
                    if (SUCCEEDED(d2d_factory_->CreatePathGeometry(&tri)) && tri) {
                        ID2D1GeometrySink* sink = nullptr;
                        if (SUCCEEDED(tri->Open(&sink)) && sink) {
                            sink->BeginFigure(D2D1::Point2F(x1 - 7.0f, y0 + 1.0f), D2D1_FIGURE_BEGIN_FILLED);
                            sink->AddLine(D2D1::Point2F(x1 - 1.0f, y0 + 1.0f));
                            sink->AddLine(D2D1::Point2F(x1 - 1.0f, y0 + 7.0f));
                            sink->EndFigure(D2D1_FIGURE_END_CLOSED);
                            sink->Close();
                            sink->Release();
                            rt_->FillGeometry(tri, br_red_);
                        }
                        tri->Release();
                    }
                }
                if (is_active_cell && sel_s != sel_e) {
                    rt_->DrawRectangle(D2D1::RectF(x0 + 1.0f, y0 + 1.0f, x1 - 1.0f, y1 - 1.0f), br_sel_border_, 1.2f);
                }
                if (!in_sheet) continue;
                const std::string disp = st.num_format.empty() ? cv.to_display_string(true) : aegis::format_with_pattern(cv, st.num_format);
                float text_right = std::min(x1, grid_right) - 6.0f;
                const bool filter_hdr = sh->filter.active && r == sh->filter.header_row && c >= sh->filter.c0 && c <= sh->filter.c1;
                if (filter_hdr) {
                    // AutoFilter dropdown button (highlighted when the column has a criterion)
                    const bool on = sh->filter.criteria.count(c) > 0;
                    const float btn_y0 = std::max(y0 + 3.0f, (y0 + y1) * 0.5f - 8.5f);
                    D2D1_RECT_F b = D2D1::RectF(x1 - 19.0f, btn_y0, x1 - 3.0f, std::min(y1 - 3.0f, btn_y0 + 17.0f));
                    rt_->FillRoundedRectangle(D2D1::RoundedRect(b, 3, 3), on ? br_accent_ : (st.fill_color ? alpha_brush(0xFFFFFF, 0.22f) : br_btn_));
                    if (!on && !st.fill_color) rt_->DrawRoundedRectangle(D2D1::RoundedRect(b, 3, 3), br_grid_strong_, 0.8f);
                    ID2D1SolidColorBrush* f_txt = on ? br_on_accent_
                        : (st.fill_color ? dyn_brush(luminance(*st.fill_color) > 0.55f ? 0x111827 : 0xFFFFFF) : br_muted_);
                    draw_txt(L"▾", D2D1::RectF(b.left, b.top - 1, b.right, b.bottom), f_txt, txt_btn_);
                    hits_.push_back({b, HIT_FILTER_BASE + static_cast<int>(c)});
                    text_right = std::min(text_right, x1 - 22.0f);
                }
                if (disp.empty()) continue;
                // Text colour: explicit colour (with dark-on-dark / white-on-white safety) > contrast against fill > errors red > theme default
                ID2D1SolidColorBrush* tbr = br_text_;
                const bool invisible_on_canvas = st.font_color && !st.fill_color &&
                    ((!light_theme_ && luminance(*st.font_color) < 0.25f) ||
                     (light_theme_ && luminance(*st.font_color) > 0.90f));
                if (st.font_color && !invisible_on_canvas) tbr = dyn_brush(*st.font_color);
                else if (st.fill_color) tbr = dyn_brush(luminance(*st.fill_color) > 0.55f ? 0x111827 : 0xF8FAFC);
                else if (cv.is_error()) tbr = br_red_;
                const bool is_link = !sh->links.empty() && sh->links.count({r, c});
                if (is_link && !st.font_color) tbr = dyn_brush(light_theme_ ? 0x2563EB : 0x60A5FA);
                int align = 0;
                if (st.align == aegis::HAlign::Center) align = 1;
                else if (st.align == aegis::HAlign::Right) align = 2;
                else if (st.align == aegis::HAlign::General && (cv.is_numeric() || cv.is_date())) align = 2;
                IDWriteTextFormat* fmt = cell_format(st.bold, st.italic, align, st.wrap, st.font_name, st.font_tenths);
                const std::wstring wtxt = utf8_to_wide(disp);
                // Crisp vertical centering for single-line cells at every zoom level. Wrapped text that
                // fits the row is centred the same way (a one-line label in a short row was cut off at
                // the bottom); only text taller than the row starts at the top.
                D2D1_RECT_F trc = st.wrap ? D2D1::RectF(x0 + 6, y0 + 3, std::max(x0 + 8.0f, text_right), y1 - 2)
                                          : D2D1::RectF(x0 + 6, y0 + 1, std::max(x0 + 8.0f, text_right), y1 - 1);
                bool wrap_clip = false;
                if (st.wrap) {
                    IDWriteTextLayout* lay = nullptr;
                    if (SUCCEEDED(dw_factory_->CreateTextLayout(wtxt.c_str(), static_cast<UINT32>(wtxt.size()), fmt,
                                                                 trc.right - trc.left, 10000.0f, &lay)) && lay) {
                        DWRITE_TEXT_METRICS m{};
                        // One line is centred even in a row lower than our font (Excel files often use
                        // 8pt text in 11pt rows); several lines that do not fit start at the top
                        if (SUCCEEDED(lay->GetMetrics(&m)) && (m.height <= (y1 - y0) - 1.0f || m.lineCount <= 1)) {
                            trc.top = y0 + ((y1 - y0) - m.height) * 0.5f;
                            trc.bottom = trc.top + m.height;
                            wrap_clip = trc.top < y0 || trc.bottom > y1; // keep a too-tall line inside its row
                        }
                        lay->Release();
                    }
                }
                // Excel overflow: left-aligned text that is wider than its cell runs on into the empty
                // cells to its right (up to a filled cell, a merge or the frozen-pane divider)
                if (!st.wrap && !st.underline && !is_link && !filter_hdr && cv.is_string() &&
                    (st.align == aegis::HAlign::Left || st.align == aegis::HAlign::General) && ci + 1 < vis_col_spans.size()) {
                    const uint32_t nc = vis_col_spans[ci + 1].first;
                    const bool next_empty = (nc >= sh->columns.size() || wb_.get_cell_value(active_sheet_, {r, nc}, false).is_empty()) &&
                                            !sh->merge_at({r, nc});
                    if (next_empty) {
                        const float need = trc.left + measure_text_w(wtxt, fmt, 4000.0f) + 2.0f;
                        if (need > trc.right) {
                            float right = trc.right, prev_end = x1;
                            const aegis::CellStyle* here = wb_.cell_style(active_sheet_, {r, c});
                            bool left_filled = here && here->fill_color;
                            for (size_t k = ci + 1; k < vis_col_spans.size() && right < need; ++k) {
                                const auto& [kc, ksp] = vis_col_spans[k];
                                if (std::abs(ksp.first - prev_end) > 0.5f) break; // frozen-pane divider
                                if (k > ci + 1 && ((kc < sh->columns.size() && !wb_.get_cell_value(active_sheet_, {r, kc}, false).is_empty()) ||
                                                   sh->merge_at({r, kc})))
                                    break;
                                const aegis::CellStyle* ks = wb_.cell_style(active_sheet_, {r, kc});
                                const bool filled = ks && ks->fill_color;
                                const bool in_sel = show_sel && r >= sel_s.row && r <= sel_e.row && kc >= sel_s.col && kc <= sel_e.col + 1;
                                if (!left_filled && !filled && !in_sel) // hide the gridline the text crosses
                                    hidden_gridlines.push_back({{snap_half(prev_end), y0 + 1.0f}, {snap_half(prev_end), y1 - 1.0f}});
                                left_filled = filled;
                                right = std::min(ksp.second, grid_right) - 6.0f;
                                prev_end = ksp.second;
                            }
                            if (right > trc.right) {
                                overflow_texts.push_back({wtxt, fmt, D2D1::RectF(trc.left, trc.top, right, trc.bottom), tbr->GetColor()});
                                continue;
                            }
                        }
                    }
                }
                // Accounting-style formats (_("$"* #,##0.00_)): the "*" fill pushes the currency sign to
                // the left edge and the number to the right edge, as in Excel
                if (!st.wrap && !st.num_format.empty() && !st.underline && !is_link) {
                    if (const auto fill_at = aegis::format_fill_position(cv, st.num_format); fill_at && *fill_at <= disp.size()) {
                        // "?" and "_x" padding is a digit-wide gap; a figure space keeps it at the line end
                        auto pad = [](std::wstring w) { std::replace(w.begin(), w.end(), L' ', L'\u2007'); return w; };
                        const std::wstring lw = utf8_to_wide(disp.substr(0, *fill_at));
                        const std::wstring rw = pad(utf8_to_wide(disp.substr(*fill_at)));
                        rt_->DrawText(lw.c_str(), static_cast<UINT32>(lw.size()), cell_format(st.bold, st.italic, 0, false, st.font_name, st.font_tenths), trc, tbr,
                                      D2D1_DRAW_TEXT_OPTIONS_CLIP);
                        rt_->DrawText(rw.c_str(), static_cast<UINT32>(rw.size()), cell_format(st.bold, st.italic, 2, false, st.font_name, st.font_tenths), trc, tbr,
                                      D2D1_DRAW_TEXT_OPTIONS_CLIP);
                        continue;
                    }
                }
                if (wrap_clip) rt_->PushAxisAlignedClip(D2D1::RectF(x0, y0, x1, y1), D2D1_ANTIALIAS_MODE_ALIASED);
                if (st.underline || is_link) {
                    IDWriteTextLayout* layout = nullptr;
                    if (SUCCEEDED(dw_factory_->CreateTextLayout(wtxt.c_str(), static_cast<UINT32>(wtxt.size()), fmt,
                                                                 trc.right - trc.left, trc.bottom - trc.top, &layout)) && layout) {
                        layout->SetUnderline(TRUE, DWRITE_TEXT_RANGE{0, static_cast<UINT32>(wtxt.size())});
                        rt_->DrawTextLayout(D2D1::Point2F(trc.left, trc.top), layout, tbr, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                        layout->Release();
                    }
                } else {
                    rt_->DrawText(wtxt.c_str(), static_cast<UINT32>(wtxt.size()), fmt, trc, tbr, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                }
                if (wrap_clip) rt_->PopAxisAlignedClip();
            }
        }
        for (const auto& [a, b] : hidden_gridlines) rt_->DrawLine(a, b, br_bg_, 1.0f);
        for (const auto& [bst, brc] : deferred_borders) draw_borders(bst, brc);
        for (const auto& ot : overflow_texts) {
            br_dyn_->SetColor(ot.color);
            rt_->DrawText(ot.text.c_str(), static_cast<UINT32>(ot.text.size()), ot.fmt, ot.rc, br_dyn_, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        last_vis_rows_ = std::max<uint64_t>(1, full_rows);
        rt_->DrawLine(D2D1::Point2F(snap_half(ROW_HDR_W), grid_top), D2D1::Point2F(snap_half(ROW_HDR_W), grid_bottom), br_grid_strong_, 1.0f);

        if (sh && !sh->merges.empty()) {
            for (const auto& m : sh->merges) {
                auto value = wb_.get_cell_value(active_sheet_, m.start, false);
                auto style = wb_.effective_style(active_sheet_, m.start, value);
                const bool m_sel = show_sel && m.overlaps(aegis::CellBlock{sel_s, sel_e});
                const bool m_act = show_sel && m.contains(active_);
                for_each_pane(m.start, m.end, [&](D2D1_RECT_F rect, D2D1_RECT_F) {
                    rt_->FillRectangle(rect, style.fill_color ? dyn_brush(*style.fill_color) : br_bg_);
                    if (m_sel && !m_act) rt_->FillRectangle(rect, br_sel_);
                    rt_->DrawRectangle(rect, m_act ? br_sel_border_ : style.borders ? br_muted_ : br_grid_line_, m_act ? 1.8f : 1.0f);
                    draw_borders(style, rect);
                    D2D1_RECT_F tr = D2D1::RectF(rect.left + 6, rect.top + (style.wrap ? 3.0f : 1.0f),
                                                 std::max(rect.left + 8.0f, rect.right - 6), rect.bottom - 1);
                    auto text = style.num_format.empty() ? value.to_display_string(true) : aegis::format_with_pattern(value, style.num_format);
                    ID2D1SolidColorBrush* mtbr = br_text_;
                    const bool m_invisible = style.font_color && !style.fill_color &&
                        ((!light_theme_ && luminance(*style.font_color) < 0.25f) ||
                         (light_theme_ && luminance(*style.font_color) > 0.90f));
                    if (style.font_color && !m_invisible) mtbr = dyn_brush(*style.font_color);
                    else if (style.fill_color) mtbr = dyn_brush(luminance(*style.fill_color) > 0.55f ? 0x111827 : 0xF8FAFC);
                    int malign = 0;
                    if (style.align == aegis::HAlign::Center) malign = 1;
                    else if (style.align == aegis::HAlign::Right) malign = 2;
                    else if (style.align == aegis::HAlign::General && (value.is_numeric() || value.is_date())) malign = 2;
                    IDWriteTextFormat* mfmt = cell_format(style.bold, style.italic, malign, style.wrap, style.font_name, style.font_tenths);
                    const std::wstring mw = utf8_to_wide(text);
                    rt_->DrawText(mw.c_str(), static_cast<UINT32>(mw.size()), mfmt, tr, mtbr, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                });
            }
        }

        // Frozen-pane dividers: a stronger line where the panes meet
        if (const uint32_t pc = pinned_cols(); pc) {
            const float fx = freeze_x();
            rt_->DrawLine(D2D1::Point2F(fx, grid_top), D2D1::Point2F(fx, grid_bottom), br_muted_, 2.0f);
        }
        if (const uint64_t pr = pinned_rows(); pr) {
            const float fy = freeze_y();
            rt_->DrawLine(D2D1::Point2F(0, fy), D2D1::Point2F(grid_right, fy), br_muted_, 2.0f);
        }

        // Dynamic-array spill outline around the active cell's block (like Excel's blue frame)
        if (sh && show_sel) {
            if (auto anchor = wb_.spill_anchor_of(active_sheet_, active_)) {
                if (auto it = sh->spills.find(*anchor); it != sh->spills.end() && !it->second.blocked) {
                    Coord last{anchor->row + it->second.rows - 1, anchor->col + it->second.cols - 1};
                    for_each_pane(*anchor, last, [&](D2D1_RECT_F rc, D2D1_RECT_F) {
                        rt_->DrawRectangle(D2D1::RectF(rc.left + 1, rc.top + 1, rc.right - 1, rc.bottom - 1), br_sel_border_, 1.5f, dash_stroke_);
                    });
                }
            }
        }

        if (xray_ && sh) draw_xray(grid_right, grid_bottom);
        if (show_sel) draw_fill();
        if (GetFocus() == formula_edit_) { // coloured boxes for every reference in the formula
            refresh_ref_boxes();
            static const uint32_t kRefColors[] = {0x60A5FA, 0xF87171, 0x34D399, 0xC084FC, 0xFBBF24, 0x22D3EE};
            size_t ci = 0;
            for (const auto& b : ref_hl_boxes_) {
                const uint32_t color = kRefColors[ci++ % 6];
                if (aegis::ascii_lower(b.sheet) != aegis::ascii_lower(active_sheet_)) continue;
                Coord e = b.e;
                if (e.row > (sh ? wb_.view_row_bound(*sh) : 0) + 200) e.row = (sh ? wb_.view_row_bound(*sh) : 0) + 200;
                for_each_pane(b.s, e, [&](D2D1_RECT_F rc, D2D1_RECT_F) { rt_->DrawRectangle(rc, dyn_brush(color), 1.6f); });
            }
        } else if (!ref_hl_text_.empty()) {
            ref_hl_text_.clear();
            ref_hl_boxes_.clear();
        }
        if (ref_mark_ && GetFocus()==formula_edit_ && ref_sheet_ == active_sheet_) {
            Coord s{std::min(ref_start_.row,ref_end_.row),std::min(ref_start_.col,ref_end_.col)};
            Coord e{std::max(ref_start_.row,ref_end_.row),std::max(ref_start_.col,ref_end_.col)};
            for_each_pane(s, e, [&](D2D1_RECT_F rc, D2D1_RECT_F) { rt_->DrawRectangle(rc, dyn_brush(0xF59E0B), 2, dash_stroke_); });
        }
        // The active cell's note, in a card next to it
        if (sh && show_sel && !inline_ && !sh->notes.empty()) {
            if (auto nit = sh->notes.find(active_); nit != sh->notes.end()) {
                const auto cell = range_rect(active_, active_);
                const std::wstring note = utf8_to_wide(nit->second.size() > 600 ? nit->second.substr(0, 600) + "…" : nit->second);
                const float nx = std::min(cell.right + 6.0f, grid_right - 230.0f);
                const float ny = std::max(cell.top, body_top() + 2.0f);
                const D2D1_RECT_F card = D2D1::RectF(nx, ny, nx + 224.0f, std::min(ny + 110.0f, grid_bottom - 2.0f));
                rt_->FillRoundedRectangle(D2D1::RoundedRect(card, 4, 4), dyn_brush(light_theme_ ? 0xFEF9C3 : 0x3A3320));
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(card, 4, 4), br_amber_, 1.0f);
                draw_txt(note, D2D1::RectF(card.left + 8, card.top + 6, card.right - 6, card.bottom - 4), br_text_, txt_small_);
            }
        }
        // Data-validation dropdown button next to the active cell
        validation_btn_ = {};
        if (sh && show_sel && !inline_) {
            if (const auto* dv = sh->validation_at(active_); dv && dv->kind == aegis::ValidationKind::List) {
                auto rc = range_rect(active_, active_);
                if (const auto* m = sh->merge_at(active_)) rc = range_rect(m->start, m->end);
                if (rc.right > ROW_HDR_W && rc.right + 18 <= grid_right && rc.bottom > grid_top + COL_HDR_H && rc.bottom <= grid_bottom) {
                    // upper part of the right edge, clear of the fill handle in the corner
                    validation_btn_ = D2D1::RectF(rc.right + 1, rc.top + 1, rc.right + 18, std::min(rc.top + 21, rc.bottom - 5));
                    rt_->FillRectangle(validation_btn_, br_btn_);
                    rt_->DrawRectangle(validation_btn_, br_grid_line_);
                    draw_txt(L"▾", D2D1::RectF(validation_btn_.left + 3, validation_btn_.top, validation_btn_.right, validation_btn_.bottom), br_text_, txt_small_);
                }
            }
        }
        // Highlight source data range on the grid whenever a chart is selected (Excel-style)
        if (sh && selected_chart_ >= 0 && static_cast<size_t>(selected_chart_) < sh->charts.size()) {
            const auto& sch = sh->charts[static_cast<size_t>(selected_chart_)];
            const auto scd = wb_.chart_data(active_sheet_, sch);
            const uint64_t r0 = sch.data_start.row;
            const uint64_t r1 = sch.data_end.row;
            const uint32_t c0 = sch.data_start.col;
            const uint32_t c1 = sch.data_end.col;
            if (!sch.switch_row_col && scd.category_col && c1 > c0) {
                const uint64_t cat_r0 = scd.header_row ? r0 + 1 : r0;
                if (cat_r0 <= r1) {
                    for_each_pane({cat_r0, c0}, {r1, c0}, [&](D2D1_RECT_F rc, D2D1_RECT_F) {
                        rt_->FillRectangle(rc, alpha_brush(0x7C3AED, 0.08f));
                        rt_->DrawRectangle(rc, dyn_brush(0x7C3AED), 1.8f);
                    });
                }
                for_each_pane({r0, c0 + 1}, {r1, c1}, [&](D2D1_RECT_F rc, D2D1_RECT_F) {
                    rt_->FillRectangle(rc, alpha_brush(0x2563EB, 0.08f));
                    rt_->DrawRectangle(rc, dyn_brush(0x2563EB), 1.8f);
                });
            } else {
                for_each_pane(sch.data_start, sch.data_end, [&](D2D1_RECT_F rc, D2D1_RECT_F) {
                    rt_->FillRectangle(rc, alpha_brush(0x2563EB, 0.08f));
                    rt_->DrawRectangle(rc, dyn_brush(0x2563EB), 1.8f);
                });
            }
        }
        // Charts float over the grid
        chart_rects_.clear();
        if (sh) {
            for (size_t i = 0; i < sh->charts.size(); ++i) {
                const aegis::ChartSpec& ch = sh->charts[i];
                // Pane coordinates already place an anchor scrolled out of view above/left of the
                // freeze line, so a floating drawing keeps its extent as it scrolls away.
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

        // 4. Sleek Draggable Vertical & Horizontal Virtualized Scrollbars
        vscroll_track_ = D2D1::RectF(grid_right, grid_top + COL_HDR_H, split_x, grid_bottom);
        const uint64_t vis_rows = last_vis_rows_;
        rt_->FillRectangle(vscroll_track_, br_panel_);
        rt_->DrawLine(D2D1::Point2F(snap_half(grid_right), grid_top), D2D1::Point2F(snap_half(grid_right), grid_bottom), br_grid_line_, 1.0f);
        float vsb_h = std::max(1.0f, vscroll_track_.bottom - vscroll_track_.top);
        float vthumb_h = std::max(28.0f, vsb_h * std::min(1.0f, static_cast<float>(vis_rows) / static_cast<float>(total_rows)));
        float vfrac = (total_rows > vis_rows) ? static_cast<float>(scroll_row_) / static_cast<float>(total_rows - vis_rows) : 0.0f;
        float vthumb_y = vscroll_track_.top + vfrac * (vsb_h - vthumb_h);
        vscroll_thumb_ = D2D1::RectF(vscroll_track_.left + 3, vthumb_y + 1, vscroll_track_.right - 3, vthumb_y + vthumb_h - 1);
        const bool v_hot = dragging_vscroll_ || inside(vscroll_track_, pointer_x_, pointer_y_);
        rt_->FillRoundedRectangle(D2D1::RoundedRect(vscroll_thumb_, 4, 4), v_hot ? br_scroll_hover_ : br_scroll_thumb_);

        hscroll_track_ = D2D1::RectF(ROW_HDR_W, grid_bottom, grid_right, grid_bottom + SB_SIZE);
        rt_->FillRectangle(D2D1::RectF(0, grid_bottom, split_x, grid_bottom + SB_SIZE), br_panel_);
        rt_->DrawLine(D2D1::Point2F(0, snap_half(grid_bottom)), D2D1::Point2F(split_x, snap_half(grid_bottom)), br_grid_line_, 1.0f);
        float hsb_w = std::max(1.0f, hscroll_track_.right - hscroll_track_.left);
        float hthumb_w = std::max(30.0f, hsb_w * std::min(1.0f, static_cast<float>(last_vis_cols_) / static_cast<float>(ncols)));
        float hfrac = (ncols > last_vis_cols_) ? static_cast<float>(scroll_col_) / static_cast<float>(ncols - last_vis_cols_) : 0.0f;
        float hthumb_x = hscroll_track_.left + hfrac * (hsb_w - hthumb_w);
        hscroll_thumb_ = D2D1::RectF(hthumb_x + 1, hscroll_track_.top + 3, hthumb_x + hthumb_w - 1, hscroll_track_.bottom - 3);
        const bool h_hot = dragging_hscroll_ || inside(hscroll_track_, pointer_x_, pointer_y_);
        rt_->FillRoundedRectangle(D2D1::RoundedRect(hscroll_thumb_, 4, 4), h_hot ? br_scroll_hover_ : br_scroll_thumb_);

        // 5. Excel-Style Sheet Tabs Bar (flush active tab with emerald bottom accent)
        float tab_top = grid_bottom + SB_SIZE;
        rt_->FillRectangle(D2D1::RectF(0, tab_top, split_x, tab_top + SHEET_TAB_H), br_panel_);
        rt_->DrawLine(D2D1::Point2F(0, snap_half(tab_top)), D2D1::Point2F(split_x, snap_half(tab_top)), br_grid_strong_, 1.0f);
        {
            const auto sheet_list = wb_.sheet_names();
            auto tab_w = [&](const std::string& n) {
                return std::max(72.0f, measure_text_w(utf8_to_wide(n), txt_tab_bold_) + 28.0f);
            };
            float all_w = 0.0f;
            for (const auto& n : sheet_list) all_w += tab_w(n) + 2.0f;
            const bool overflow = all_w + 8.0f + 36.0f > split_x - 8.0f;
            if (!overflow) tab_scroll_ = 0;
            tab_scroll_ = std::min(tab_scroll_, sheet_list.empty() ? size_t(0) : sheet_list.size() - 1);
            float sx = 8.0f;
            if (overflow) {
                draw_tb_btn(HIT_TAB_PREV, sx, tab_top + 3, 24, SHEET_TAB_H - 6, L"◀", nullptr, tab_scroll_ == 0);
                draw_tb_btn(HIT_TAB_NEXT, sx + 26, tab_top + 3, 24, SHEET_TAB_H - 6, L"▶", nullptr, false);
                sx += 56.0f;
            }
            const float tabs_right = split_x - 40.0f;
            for (size_t s_idx = tab_scroll_; s_idx < sheet_list.size(); ++s_idx) {
                const float tw = tab_w(sheet_list[s_idx]);
                if (overflow && sx + tw > tabs_right) break;
                const bool active = (sheet_list[s_idx] == active_sheet_);
                const int hid = HIT_SHEET_BASE + static_cast<int>(s_idx);
                const bool hovered = (hover_hit_ == hid);
                const D2D1_RECT_F trc = D2D1::RectF(sx, tab_top, sx + tw, tab_top + SHEET_TAB_H);
                if (active) {
                    rt_->FillRectangle(D2D1::RectF(sx, tab_top, sx + tw, tab_top + SHEET_TAB_H), br_bg_);
                    rt_->DrawLine(D2D1::Point2F(snap_half(sx), tab_top), D2D1::Point2F(snap_half(sx), tab_top + SHEET_TAB_H), br_grid_strong_, 1.0f);
                    rt_->DrawLine(D2D1::Point2F(snap_half(sx + tw), tab_top), D2D1::Point2F(snap_half(sx + tw), tab_top + SHEET_TAB_H), br_grid_strong_, 1.0f);
                    rt_->FillRectangle(D2D1::RectF(sx + 1.0f, tab_top + SHEET_TAB_H - 2.8f, sx + tw - 1.0f, tab_top + SHEET_TAB_H), br_sel_border_);
                } else {
                    if (hovered) rt_->FillRectangle(D2D1::RectF(sx + 1.0f, tab_top + 2.0f, sx + tw - 1.0f, tab_top + SHEET_TAB_H - 2.0f), br_btn_hover_);
                    rt_->DrawLine(D2D1::Point2F(snap_half(sx + tw), tab_top + 6.0f), D2D1::Point2F(snap_half(sx + tw), tab_top + SHEET_TAB_H - 6.0f), br_grid_strong_, 1.0f);
                }
                draw_txt(utf8_to_wide(sheet_list[s_idx]), D2D1::RectF(sx + 4, tab_top + 1, sx + tw - 4, tab_top + SHEET_TAB_H - 2),
                         active ? br_sel_border_ : (hovered ? br_text_ : br_muted_), active ? txt_tab_bold_ : txt_btn_);
                hits_.push_back({trc, hid});
                if (tab_drag_ >= 0 && static_cast<size_t>(tab_drag_) != s_idx && pointer_x_ >= sx && pointer_x_ <= sx + tw &&
                    pointer_y_ >= tab_top) // drop marker
                    rt_->FillRectangle(D2D1::RectF(sx - 2.0f, tab_top + 2, sx + 1.0f, tab_top + SHEET_TAB_H - 2), br_sel_border_);
                sx += tw + 1.0f;
            }
            draw_tb_btn(HIT_SHEET_ADD, std::min(sx + 5.0f, tabs_right + 6.0f), tab_top + 3, 24, SHEET_TAB_H - 6, L"+", nullptr);
        }

        // 6. Collapsible Right Inspector Panel (sleek underline tabs)
        if (inspector_open_) {
            rt_->FillRectangle(D2D1::RectF(split_x, TOOLBAR_H, W, H - STATUS_H), br_panel_);
            rt_->DrawLine(D2D1::Point2F(snap_half(split_x), TOOLBAR_H), D2D1::Point2F(snap_half(split_x), H - STATUS_H), br_grid_strong_, 1.0f);

            const float ty = TOOLBAR_H;
            const float th = FORMULA_H;
            const float panel_w = std::max(80.0f, W - split_x);
            const float tw = panel_w / 5.0f;
            rt_->FillRectangle(D2D1::RectF(split_x + 1.0f, ty, W, ty + th), br_header_);
            rt_->DrawLine(D2D1::Point2F(split_x, snap_half(ty + th - 1.0f)), D2D1::Point2F(W, snap_half(ty + th - 1.0f)), br_grid_strong_, 1.0f);
            auto draw_insp_tab = [&](int id, int idx, const std::wstring& lbl, bool active) {
                const float tx0 = split_x + static_cast<float>(idx) * tw;
                const D2D1_RECT_F tr = D2D1::RectF(tx0, ty, tx0 + tw, ty + th);
                const bool hov = (hover_hit_ == id);
                if (active) {
                    rt_->FillRectangle(D2D1::RectF(tx0 + 1.0f, ty, tx0 + tw, ty + th - 1.0f), br_panel_);
                    rt_->FillRectangle(D2D1::RectF(tx0 + 6.0f, ty + th - 2.8f, tx0 + tw - 6.0f, ty + th - 0.3f), br_sel_border_);
                } else if (hov) {
                    rt_->FillRectangle(D2D1::RectF(tx0 + 1.0f, ty + 2.0f, tx0 + tw - 1.0f, ty + th - 2.0f), br_btn_hover_);
                }
                draw_txt(lbl, D2D1::RectF(tx0 + 2.0f, ty, tx0 + tw - 2.0f, ty + th - 2.0f),
                         active ? br_sel_border_ : (hov ? br_text_ : br_muted_), active ? txt_tab_bold_ : txt_btn_);
                hits_.push_back({tr, id});
            };
            draw_insp_tab(HIT_TAB_DAG, 0, L"DAG", tab_ == InspectorTab::DagAndDebug);
            draw_insp_tab(HIT_TAB_HIST, 1, L"변경 기록", tab_ == InspectorTab::GitHistory);
            draw_insp_tab(HIT_TAB_DIFF, 2, L"AI 제안", tab_ == InspectorTab::AiDiff);
            draw_insp_tab(HIT_TAB_SQL, 3, L"SQL", tab_ == InspectorTab::Sql);
            draw_insp_tab(HIT_TAB_AUDIT, 4, L"감사 로그", tab_ == InspectorTab::AuditAndMcp);

            D2D1_RECT_F insp_body = D2D1::RectF(split_x + 8, ty + th + 6, W - 8, H - STATUS_H - 6);
            rt_->PushAxisAlignedClip(insp_body, D2D1_ANTIALIAS_MODE_ALIASED);
            render_inspector(insp_body, draw_txt, draw_btn);
            rt_->PopAxisAlignedClip();
        }

        draw_call_tip();
        if (tooltip_on_ && hover_hit_) {
            if (const wchar_t* tip = tooltip_text(hover_hit_)) {
                const std::wstring t = tip;
                const float tw = std::min(460.0f, measure_text_w(t, txt_small_) + 18.0f);
                const float tx = std::clamp(hover_rect_.left, 4.0f, W - tw - 4.0f);
                float ty = hover_rect_.bottom + 5.0f;
                if (ty + 26.0f > H - 4.0f) ty = std::max(4.0f, hover_rect_.top - 29.0f);
                const D2D1_RECT_F box = D2D1::RectF(tx, ty, tx + tw, ty + 24.0f);
                rt_->FillRoundedRectangle(D2D1::RoundedRect(D2D1::RectF(box.left + 1, box.top + 2, box.right + 1, box.bottom + 2), 4, 4), alpha_brush(0x000000, 0.16f));
                rt_->FillRoundedRectangle(D2D1::RoundedRect(box, 4, 4), br_card_);
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(box, 4, 4), br_grid_strong_, 1.0f);
                draw_txt(t, D2D1::RectF(box.left + 8, box.top + 4, box.right - 6, box.bottom - 2), br_text_, txt_small_);
            }
        }

        // 7. Bottom Status Bar + Live Selection Stats + Zoom Controls + Theme Toggle
        rt_->FillRectangle(D2D1::RectF(0, H - STATUS_H, W, H), br_header_);
        rt_->DrawLine(D2D1::Point2F(0, snap_half(H - STATUS_H)), D2D1::Point2F(W, snap_half(H - STATUS_H)), br_grid_strong_, 1.0f);
        std::string agg_hud;
        uint64_t sel_cells = (row_to_view(sel_e.row) - row_to_view(sel_s.row) + 1) * (sel_e.col - sel_s.col + 1);
        // Cached per revision/selection, so a whole 540,000-row column is summed once, not per paint
        if (sel_cells > 1 && sel_cells <= 2'000'000 && sh) {
            if (sel_agg_rev_ != wb_.revision() || sel_agg_sheet_ != active_sheet_ || sel_agg_s_ != sel_s ||
                sel_agg_e_ != sel_e || sel_agg_filt_ != filt_on_) {
                double sum = 0.0;
                aegis::Decimal128 dsum{};
                bool exact = true;
                uint64_t ncount = 0;
                double vmin = std::numeric_limits<double>::infinity(), vmax = -vmin;
                for (auto i = row_to_view(sel_s.row); view_to_row(i) <= sel_e.row; ++i) {
                    auto r = view_to_row(i);
                    for (uint32_t c = sel_s.col; c <= sel_e.col; ++c) {
                        if (c < sh->columns.size() && !sh->columns[c].schema.encrypted) {
                            aegis::CellValue v = wb_.get_cell_value(active_sheet_, {r, c}, false);
                            if (!v.is_numeric()) continue;
                            sum += *v.as_double();
                            vmin = std::min(vmin, *v.as_double());
                            vmax = std::max(vmax, *v.as_double());
                            ++ncount;
                            if (exact) {
                                auto d = (v.is_decimal() || v.is_int()) ? v.as_decimal() : std::nullopt;
                                auto next = d ? dsum.checked_add(*d) : std::nullopt;
                                if (next) dsum = *next;
                                else exact = false;
                            }
                        }
                    }
                }
                if (ncount > 0) {
                    const std::string total_raw = exact ? dsum.to_string() : aegis::format_double_roundtrip(sum);
                    const std::string total_p = format_number_commas(total_raw);
                    const std::string avg_p = format_double_pretty(sum / static_cast<double>(ncount));
                    const std::string min_p = format_double_pretty(vmin);
                    const std::string max_p = format_double_pretty(vmax);
                    sel_agg_copy_ = "합계\t" + total_raw + "\n평균\t" + aegis::format_double_roundtrip(sum / static_cast<double>(ncount)) +
                                    "\n개수\t" + std::to_string(ncount) + "\n최소\t" + aegis::format_double_roundtrip(vmin) +
                                    "\n최대\t" + aegis::format_double_roundtrip(vmax) + "\n";
                    sel_agg_text_ = "   |   개수: " + format_number_commas(std::to_string(ncount)) +
                                    "   합계: " + total_p + "   평균: " + avg_p +
                                    "   최소: " + min_p + "   최대: " + max_p;
                } else {
                    sel_agg_copy_.clear();
                    sel_agg_text_ = "   |   선택: " + format_number_commas(std::to_string(sel_cells)) + "셀";
                }
                sel_agg_rev_ = wb_.revision();
                sel_agg_sheet_ = active_sheet_;
                sel_agg_s_ = sel_s;
                sel_agg_e_ = sel_e;
                sel_agg_filt_ = filt_on_;
            }
            agg_hud = sel_agg_text_;
        }
        if (filt_on_ && sh && sh->filter.active) {
            const uint64_t data_rows = sh->max_row > sh->filter.header_row + 1 ? sh->max_row - sh->filter.header_row - 1 : 0;
            const uint64_t shown = filt_rows_.size() > sh->filter.header_row + 1 ? filt_rows_.size() - (sh->filter.header_row + 1) : 0;
            agg_hud += "   |   필터: " + std::to_string(data_rows) + "행 중 " + std::to_string(shown) + "행 표시";
        }
        // Right-side status widgets: [행·ms·AVX2]  [-  100%  +]  [다크/라이트 테마]
        const float st_y = H - STATUS_H;
        const float theme_w = 68.0f;
        const float theme_x = W - theme_w - 6.0f;
        const float z_plus_x = theme_x - 24.0f;
        const float z_pct_x = z_plus_x - 42.0f;
        const float z_minus_x = z_pct_x - 22.0f;
        const float perf_right = z_minus_x - 10.0f;
        const float perf_left = std::max(260.0f, perf_right - 165.0f);

        std::string status_line = localize_status(status_msg_) + agg_hud;
        const D2D1_RECT_F agg_rc = D2D1::RectF(10, st_y + 4, std::max(120.0f, perf_left - 8.0f), H - 2);
        draw_txt(utf8_to_wide(status_line), agg_rc, hover_hit_ == HIT_STATUS_AGG ? br_sel_border_ : br_text_, txt_small_);
        if (!agg_hud.empty() && !sel_agg_copy_.empty()) hits_.push_back({D2D1::RectF(0, st_y, perf_left - 8.0f, H), HIT_STATUS_AGG});

        char right_hud[96]{};
        std::snprintf(right_hud, sizeof(right_hud), "%s행 · %.1fms · %s",
                      format_number_commas(std::to_string(sh ? sh->max_row : 0)).c_str(),
                      last_frame_ms_,
                      aegis::simd::cpu_supports_avx2() ? "AVX2" : "Scalar");
        draw_txt(utf8_to_wide(right_hud), D2D1::RectF(perf_left, st_y + 2, perf_right, H - 2), br_muted_, txt_small_right_);

        // Clickable Zoom Controls (- 100% +) and Theme Switcher
        auto draw_st_pill = [&](int id, float x, float w, const std::wstring& lbl, bool accent_txt = false) {
            D2D1_RECT_F rc = D2D1::RectF(x, st_y + 3.0f, x + w, H - 3.0f);
            const bool hov = (hover_hit_ == id);
            if (hov) rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 3.0f, 3.0f), br_btn_hover_);
            draw_txt(lbl, D2D1::RectF(x, st_y + 1.0f, x + w, H - 1.0f),
                     (accent_txt || hov) ? br_sel_border_ : br_muted_, txt_btn_);
            hits_.push_back({rc, id});
        };
        draw_st_pill(HIT_ZOOM_OUT, z_minus_x, 20.0f, L"−");
        draw_st_pill(HIT_ZOOM_RESET, z_pct_x, 40.0f, std::to_wstring(static_cast<int>(std::lround(zoom_ * 100))) + L"%", zoom_ != 1.0f);
        draw_st_pill(HIT_ZOOM_IN, z_plus_x, 20.0f, L"+");
        draw_st_pill(HIT_THEME_TOGGLE, theme_x, theme_w, light_theme_ ? L"다크 테마" : L"라이트 테마"); // Malgun Gothic has no ☀ glyph

        HRESULT end_hr = rt_->EndDraw();
        if (end_hr == D2DERR_RECREATE_TARGET) discard_device_resources();
        last_frame_ms_ = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
        return end_hr;
    }

    // ------------------------------------------------------------------------
    // Mouse & Keyboard Handling
    // ------------------------------------------------------------------------
    float col_width(uint32_t c) const {
        auto* sh = wb_.get_sheet(active_sheet_);
        if (sh && sh->hidden_cols.count(c)) return 0.0f; // hidden by the user
        return (sh && c < sh->columns.size() ? float(sh->columns[c].schema.width_px) : 132.f) * zoom_;
    }
    // ---- Grid geometry -------------------------------------------------------
    // The grid has up to four panes: frozen rows/columns never scroll; the scrolling pane starts at
    // freeze_x()/freeze_y(). Coordinates are computed per pane, so a cell scrolled under the frozen
    // pane gets a position left of / above the freeze line and is clipped away instead of being
    // squashed onto the line.
    float row_h(uint64_t view) const {
        auto* sh = wb_.get_sheet(active_sheet_);
        return (sh ? float(sh->row_height(view_to_row(view))) : 25.f) * zoom_;
    }
    bool row_visible(uint64_t r) const { return !filt_on_ || view_to_row(row_to_view(r)) == r; }
    float span_h(uint64_t a, uint64_t b) const { // total height of view rows [a, b)
        if (b <= a) return 0;
        double total = 25.0 * double(b - a);
        auto* sh = wb_.get_sheet(active_sheet_);
        if (sh && !sh->row_heights.empty()) {
            const uint64_t ra = view_to_row(a), rb = view_to_row(b);
            for (auto it = sh->row_heights.lower_bound(ra); it != sh->row_heights.end() && it->first < rb; ++it)
                if (row_visible(it->first)) total += double(it->second) - 25.0;
        }
        return float(total) * zoom_;
    }
    [[nodiscard]] float col_hdr_h() const noexcept { return profile_mode_ ? 64.0f : 32.0f; }
    float body_top() const { return grid_rect_.top + col_hdr_h(); }
    uint64_t pinned_rows() const {
        auto* sh = wb_.get_sheet(active_sheet_);
        if (!sh || !sh->frozen_rows) return 0;
        const uint64_t want = row_to_view(sh->frozen_rows);
        const float limit = grid_rect_.bottom - grid_rect_.top - 57;
        float y = 0;
        uint64_t n = 0;
        while (n < want && y + row_h(n) < limit) y += row_h(n++);
        return n;
    }
    uint32_t pinned_cols() const {
        auto* sh = wb_.get_sheet(active_sheet_);
        float x = 64;
        uint32_t n = 0;
        while (sh && n < sh->frozen_cols && x + col_width(n) < grid_rect_.right - 52)
            x += col_width(n++);
        return n;
    }
    float freeze_x() const {
        float x = 64;
        for (uint32_t i = 0, n = pinned_cols(); i < n; ++i) x += col_width(i);
        return x;
    }
    float freeze_y() const { return body_top() + span_h(0, pinned_rows()); }
    float col_x_in(bool frozen_pane, uint32_t c) const {
        if (frozen_pane) {
            float x = 64;
            for (uint32_t i = 0; i < c; ++i) x += col_width(i);
            return x;
        }
        const uint32_t first = pinned_cols() + scroll_col_;
        float x = freeze_x();
        if (c >= first)
            for (uint32_t i = first; i < c; ++i) x += col_width(i);
        else
            for (uint32_t i = c; i < first; ++i) x -= col_width(i);
        return x;
    }
    float row_y_in(bool frozen_pane, uint64_t view) const {
        if (frozen_pane) return body_top() + span_h(0, view);
        const uint64_t first = pinned_rows() + scroll_row_;
        const float y = freeze_y();
        return view >= first ? y + span_h(first, view) : y - span_h(view, first);
    }
    float column_x(uint32_t c) const { return col_x_in(c < pinned_cols(), c); }
    float row_y(uint64_t r) const {
        const uint64_t v = row_to_view(r);
        return row_y_in(v < pinned_rows(), v);
    }
    // Rectangle of a block in the pane that holds its top-left cell
    D2D1_RECT_F range_rect(Coord s, Coord e) const {
        const bool fc = s.col < pinned_cols();
        const uint64_t vs = row_to_view(s.row), ve = row_to_view(e.row);
        const bool fr = vs < pinned_rows();
        return {col_x_in(fc, s.col), row_y_in(fr, vs), col_x_in(fc, e.col + 1), row_y_in(fr, ve + 1)};
    }
    // Calls draw(rect, clip) once for every pane the block shows in, with that pane clipped
    template <class Draw>
    void for_each_pane(Coord s, Coord e, Draw&& draw) {
        const uint32_t pc = pinned_cols();
        const uint64_t pr = pinned_rows();
        const float fx = freeze_x(), fy = freeze_y();
        const uint64_t vs = row_to_view(s.row), ve = row_to_view(e.row);
        for (int fr = 1; fr >= 0; --fr) {
            if (fr ? vs >= pr : ve < pr) continue;
            for (int fc = 1; fc >= 0; --fc) {
                if (fc ? s.col >= pc : e.col < pc) continue;
                const D2D1_RECT_F clip{fc ? 64.f : fx, fr ? body_top() : fy, fc ? fx : grid_rect_.right,
                                       fr ? fy : grid_rect_.bottom};
                if (clip.right <= clip.left || clip.bottom <= clip.top) continue;
                const D2D1_RECT_F rect{col_x_in(fc, s.col), row_y_in(fr, vs), col_x_in(fc, e.col + 1),
                                       row_y_in(fr, ve + 1)};
                if (rect.right <= clip.left || rect.left >= clip.right || rect.bottom <= clip.top || rect.top >= clip.bottom)
                    continue;
                rt_->PushAxisAlignedClip(clip, D2D1_ANTIALIAS_MODE_ALIASED);
                draw(rect, clip);
                rt_->PopAxisAlignedClip();
            }
        }
    }
    bool hit_view_row(float my, uint64_t& view) const {
        if (my < body_top()) return false;
        const uint64_t pr = pinned_rows(), total = view_total();
        float y = body_top();
        for (uint64_t vr = 0; vr < 200000; ++vr) {
            const uint64_t v = vr < pr ? vr : vr + scroll_row_;
            if (v >= total) return false;
            const float h = row_h(v);
            if (my < y + h) {
                view = v;
                return true;
            }
            y += h;
            if (y > grid_rect_.bottom + 2) return false;
        }
        return false;
    }
    bool hit_col(float mx, uint32_t& out) const {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        const uint32_t ncols = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;
        const uint32_t pc = pinned_cols();
        float cx = grid_rect_.left + 64.0f;
        for (uint32_t slot = 0; slot < ncols; ++slot) {
            const uint32_t c = slot < pc ? slot : slot + scroll_col_;
            if (c >= ncols) break;
            const float cw = col_width(c);
            if (mx >= cx && mx < cx + cw) {
                out = c;
                return true;
            }
            cx += cw;
            if (cx > grid_rect_.right) break;
        }
        return false;
    }
    uint32_t last_col_index() const {
        auto* sh = wb_.get_sheet(active_sheet_);
        return sh && !sh->columns.empty() ? static_cast<uint32_t>(sh->columns.size() - 1) : 11;
    }
    uint64_t last_row_index() const {
        auto* sh = wb_.get_sheet(active_sheet_);
        return sh && sh->max_row ? sh->max_row - 1 : 0;
    }
    bool full_rows_selected() const {
        auto [s, e] = selection_bounds();
        return s.col == 0 && e.col >= last_col_index();
    }
    bool full_cols_selected() const {
        auto [s, e] = selection_bounds();
        return s.row == 0 && e.row >= last_row_index() && last_row_index() > 0;
    }
    bool on_splitter(float mx, float my) const {
        const float h = rt_ ? rt_->GetSize().height : 0.0f;
        return inspector_open_ && std::abs(mx - split_x_) <= 4.0f && my > kToolbarH && my < h - 26.0f;
    }
    bool on_row_border(float mx, float my) const {
        if (mx >= 64.0f || my <= body_top()) return false;
        for (const auto& [row, y] : row_borders_)
            if (std::abs(my - y) <= 3.0f) return true;
        return false;
    }
    // Rows the row-structure commands act on: every visible row of the selection
    std::vector<uint64_t> selected_visible_rows() const {
        auto [s, e] = selection_bounds();
        std::vector<uint64_t> rows;
        for (auto v = row_to_view(s.row); view_to_row(v) <= e.row && rows.size() <= 100000; ++v) rows.push_back(view_to_row(v));
        return rows;
    }
    void freeze_at(int cmd) {
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        auto* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        Coord split = cmd == CMD_FREEZE_TOP ? Coord{1, 0} : cmd == CMD_FREEZE_FIRST_COL ? Coord{0, 1}
                    : cmd == CMD_FREEZE_CELL ? active_ : Coord{};
        wb_.freeze_panes(active_sheet_, split);
        scroll_col_ = 0;
        scroll_row_ = 0;
        dirty_ = true;
        update_title();
    }

    bool hit_grid_cell(float mx, float my, aegis::CellCoord& out_coord) const {
        if (mx < grid_rect_.left + 64.0f || mx > grid_rect_.right || my < body_top() ||
            my > grid_rect_.bottom) {
            return false;
        }
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint32_t hit_c = 0;
        uint64_t view = 0;
        if (!hit_col(mx, hit_c) || !hit_view_row(my, view)) return false;
        out_coord = {view_to_row(view), hit_c};
        if (sh)
            if (auto* m = sh->merge_at(out_coord)) out_coord = m->start;
        return true;
    }

    struct FillDrag {
        Coord start{}, end{}, tip{};
        bool vertical = true;
    };
    FillDrag fill_;
    bool filling_ = false;
    uint64_t tag_revision_ = 0;
    std::string tag_sheet_;
    D2D1_RECT_F handle_{}, tag_{};
    float pointer_x_ = 0, pointer_y_ = 0;
    static bool inside(D2D1_RECT_F r, float x, float y) {
        return r.right > r.left && r.bottom > r.top && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
    }
    void start_fill() {
        auto [s, e] = selection_bounds();
        fill_ = {s, e, e, true};
        tag_revision_ = 0;
    }
    void finish_fill(aegis::FillMode mode) {
        auto [s, e, tip, vertical] = fill_;
        if (!fill_range(s, e, tip, vertical, mode)) return;
        if (vertical) {
            if (tip.row < s.row)
                s.row = tip.row;
            else
                e.row = tip.row;
        } else {
            if (tip.col < s.col)
                s.col = tip.col;
            else
                e.col = tip.col;
        }
        // Excel keeps the active cell after a fill; the selection grows to cover the filled cells.
        // The selection is spanned by the active cell and its far corner, so the active cell can
        // stay only while it is still a corner of the filled block.
        const bool at_row_edge = active_.row == s.row || active_.row == e.row;
        const bool at_col_edge = active_.col == s.col || active_.col == e.col;
        if (at_row_edge && at_col_edge && active_.row >= s.row && active_.row <= e.row &&
            active_.col >= s.col && active_.col <= e.col) {
            anchor_ = {active_.row == s.row ? e.row : s.row, active_.col == s.col ? e.col : s.col};
        } else {
            active_ = s;
            anchor_ = e;
        }
        sync_formula_bar();
        if (vertical ? tip.row < fill_.start.row || tip.row > fill_.end.row
                     : tip.col < fill_.start.col || tip.col > fill_.end.col) {
            tag_revision_ = wb_.revision();
            tag_sheet_ = active_sheet_;
            tag_kind_ = TagKind::Fill;
        }
    }
    void fill_options() {
        HMENU menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, 1, L"연속 데이터 채우기");
        AppendMenuW(menu, MF_STRING, 2, L"셀 복사");
        AppendMenuW(menu, MF_STRING, 3, L"서식만 채우기");
        AppendMenuW(menu, MF_STRING, 4, L"서식 없이 채우기");
        POINT p{};
        GetCursorPos(&p);
        auto choice = TrackPopupMenu(menu, TPM_RETURNCMD, p.x, p.y, 0, hwnd_, nullptr);
        DestroyMenu(menu);
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex()); // the menu itself ran unlocked
        if (!choice || tag_sheet_ != active_sheet_ || tag_revision_ != wb_.revision() ||
            wb_.undo_label() != "자동 채우기")
            return;
        if (!wb_.undo("human")) return;
        tag_revision_ = 0;
        auto modes = std::array{aegis::FillMode::Series, aegis::FillMode::Copy, aegis::FillMode::Formats,
                                aegis::FillMode::WithoutFormats};
        finish_fill(modes[choice - 1]);
        if (!tag_revision_) wb_.redo("human");
    }
    void double_fill() {
        start_fill();
        auto* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        auto i = row_to_view(fill_.end.row) + 1;
        auto has = [&](uint32_t c, uint64_t r) {
            return c < sh->columns.size() && r < sh->max_row && !wb_.get_cell_value(active_sheet_, {r, c}).is_empty();
        };
        auto c = fill_.start.col && has(fill_.start.col - 1, view_to_row(i)) ? fill_.start.col - 1 : fill_.end.col + 1;
        while (has(c, view_to_row(i)))
            fill_.tip.row = view_to_row(i++);
        finish_fill(aegis::FillMode::Automatic);
    }
    void update_fill(Coord hit, float x, float y) {
        auto r = range_rect(fill_.start, fill_.end);
        float dx = std::max({r.left - x, x - r.right, 0.f}), dy = std::max({r.top - y, y - r.bottom, 0.f});
        fill_.vertical = dx || dy ? dy >= dx : (r.bottom - y) / 25 >= (r.right - x) / std::max(1.f, col_width(hit.col));
        fill_.tip = hit;
    }
    void draw_fill() {
        auto [s, e] = selection_bounds();
        if (s == e) {
            if (auto sh = wb_.get_sheet(active_sheet_)) {
                if (auto merge = sh->merge_at(s)) { s = merge->start; e = merge->end; }
            }
        }
        handle_ = {};
        tag_ = {};
        // The outline is drawn pane by pane, so a selection crossing the freeze line stays continuous and the
        // part scrolled under the frozen pane is clipped instead of being drawn on the divider.
        D2D1_RECT_F corner{};
        for_each_pane(s, e, [&](D2D1_RECT_F rc, D2D1_RECT_F clip) {
            rt_->DrawRectangle(rc, br_sel_border_, 2.0f);
            if (rc.right >= clip.left && rc.right <= clip.right + 1 && rc.bottom >= clip.top && rc.bottom <= clip.bottom + 1)
                corner = rc;
        });
        rt_->PushAxisAlignedClip({64, body_top(), grid_rect_.right, grid_rect_.bottom},
                                 D2D1_ANTIALIAS_MODE_ALIASED);
        const auto rc = corner;
        if (rc.right > rc.left && rc.bottom > rc.top) {
            handle_ = {rc.right - 4.0f, rc.bottom - 4.0f, rc.right + 4.0f, rc.bottom + 4.0f};
            // Excel-style white/canvas cutout border around the fill handle so it stands out cleanly
            rt_->FillRectangle({rc.right - 5.0f, rc.bottom - 5.0f, rc.right + 5.0f, rc.bottom + 5.0f}, br_bg_);
            rt_->FillRectangle({rc.right - 3.5f, rc.bottom - 3.5f, rc.right + 3.5f, rc.bottom + 3.5f}, br_sel_border_);
            if (tag_revision_ && tag_revision_ == wb_.revision() && tag_sheet_ == active_sheet_) {
                tag_ = {rc.right + 6, rc.bottom + 6, rc.right + 28, rc.bottom + 26};
                rt_->FillRoundedRectangle(D2D1::RoundedRect(tag_, 4, 4), br_card_);
                rt_->DrawRoundedRectangle(D2D1::RoundedRect(tag_, 4, 4), br_sel_border_, 1.0f);
                draw_text_c(L"▾", tag_, br_sel_border_, txt_btn_);
            }
        }
        if (filling_) {
            auto f = fill_;
            if (f.vertical) {
                if (f.tip.row < f.start.row)
                    f.start.row = f.tip.row;
                else
                    f.end.row = f.tip.row;
            } else if (f.tip.col < f.start.col)
                f.start.col = f.tip.col;
            else
                f.end.col = f.tip.col;
            rt_->PopAxisAlignedClip();
            for_each_pane(f.start, f.end, [&](D2D1_RECT_F r, D2D1_RECT_F) { rt_->DrawRectangle(r, br_sel_border_, 2, dash_stroke_); });
            rt_->PushAxisAlignedClip({64, body_top(), grid_rect_.right, grid_rect_.bottom}, D2D1_ANTIALIAS_MODE_ALIASED);
            std::string value;
            if (fill_range(fill_.start, fill_.end, fill_.tip, fill_.vertical,
                           GetKeyState(VK_CONTROL) < 0 ? aegis::FillMode::Alternate : aegis::FillMode::Automatic,
                           &value)) {
                float x = std::clamp(pointer_x_ + 12, 64.f, std::max(64.f, grid_rect_.right - 145));
                float y = std::clamp(pointer_y_ + 14, body_top(),
                                     std::max(body_top(), grid_rect_.bottom - 24));
                D2D1_RECT_F box{x, y, x + 145, y + 24};
                rt_->FillRectangle(box, br_header_);
                draw_text_c(utf8_to_wide(value), box, br_text_, txt_small_);
            }
        }
        rt_->PopAxisAlignedClip();
    }
    void drag_tick() {
        if (!(dragging_sel_ || filling_ || ref_drag_ || dragging_rows_ || dragging_cols_)) return;
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        float x = pointer_x_, y = pointer_y_;
        auto* sh = wb_.get_sheet(active_sheet_);
        auto cols = sh ? std::max<size_t>(12, sh->columns.size()) : 12;
        if (x >= grid_rect_.right - 6 && scroll_col_ + last_vis_cols_ < cols) ++scroll_col_;
        if (x <= 66 && scroll_col_) --scroll_col_;
        if (y >= grid_rect_.bottom - 6 && scroll_row_ + last_vis_rows_ < view_total()) ++scroll_row_;
        if (y <= grid_rect_.top + 34 && scroll_row_) --scroll_row_;
        on_mouse_move(x, y);
        InvalidateRect(hwnd_, nullptr, FALSE);
    }
    void autofit(uint32_t col) {
        auto* sh = wb_.get_sheet(active_sheet_);
        if (!sh || col >= sh->columns.size()) return;
        float width = 52;
        auto measure = [&](const std::string& raw, IDWriteTextFormat* format) {
            auto text = utf8_to_wide(raw);
            IDWriteTextLayout* layout{};
            if (SUCCEEDED(
                    dw_factory_->CreateTextLayout(text.c_str(), UINT32(text.size()), format, 100000, 1000, &layout))) {
                DWRITE_TEXT_METRICS metrics{};
                layout->GetMetrics(&metrics);
                layout->Release();
                width = std::max(width, metrics.widthIncludingTrailingWhitespace + 18);
            }
        };
        measure(sh->columns[col].schema.name, txt_small_);
        for (auto r : sh->columns[col].occupied_rows()) {
            if (width >= 1790) break;
            auto value = wb_.get_cell_value(active_sheet_, {r, col});
            if (value.is_empty()) continue;
            auto st = wb_.effective_style(active_sheet_, {r, col}, value);
            measure(st.num_format.empty() ? value.to_display_string(true)
                                          : aegis::format_with_pattern(value, st.num_format),
                    cell_format(st.bold, st.italic, 0, false, st.font_name, st.font_tenths));
        }
        wb_.resize_column(active_sheet_, col, uint32_t(std::min(1790.f, std::ceil(width))));
        dirty_ = true;
        update_title();
    }

    bool inline_ = false, ref_drag_ = false, ref_mark_ = false, editing_changed_ = false;
    bool direct_type_edit_ = false; // true when inline edit started by typing onto a cell (Excel Enter mode)
    std::wstring edit_initial_text_; // text loaded into formula_edit_ by sync_formula_bar()
    Coord ref_start_{}, ref_end_{};
    DWORD ref_left_ = 0, ref_right_ = 0;
    std::string ref_sheet_; // sheet the marked reference points into
    // Where a formula is being edited while the user browses other sheets to pick references
    struct EditOrigin {
        std::string sheet;
        Coord active, anchor;
        uint64_t scroll_row = 0;
        uint32_t scroll_col = 0;
    };
    std::optional<EditOrigin> edit_origin_;
    bool editor_reopened_ = false; // commit was refused by data validation and the editor is open again
    HWND suggestions_ = nullptr;
    WNDPROC suggestions_orig_proc_ = nullptr;
    std::vector<std::string> matches_;
    DWORD prefix_start_ = 0, prefix_end_ = 0;
    std::wstring editor_text() const {
        int n = GetWindowTextLengthW(formula_edit_);
        std::wstring text(n + 1, 0);
        GetWindowTextW(formula_edit_, text.data(), n + 1);
        text.resize(n);
        return text;
    }
    void inline_layout() {
        auto r = range_rect(active_, active_);
        if (auto* sh = wb_.get_sheet(active_sheet_))
            if (auto m = sh->merge_at(active_)) r = range_rect(m->start, m->end);
        auto w = std::max(40.f, std::min(grid_rect_.right - r.left, r.right - r.left));
        float h = r.bottom - r.top;
        // Like Excel, the in-cell editor grows to the right (and down for Alt+Enter lines) to fit its text
        if (HDC dc = GetDC(formula_edit_)) {
            HGDIOBJ old = SelectObject(dc, edit_font_);
            const auto text = editor_text();
            int lines = 0;
            float widest = 0;
            for (size_t pos = 0; pos <= text.size();) {
                ++lines;
                size_t end = text.find(L'\n', pos);
                std::wstring line = text.substr(pos, end == std::wstring::npos ? std::wstring::npos : end - pos);
                if (!line.empty() && line.back() == L'\r') line.pop_back();
                SIZE sz{};
                GetTextExtentPoint32W(dc, line.c_str(), static_cast<int>(line.size()), &sz);
                widest = std::max(widest, to_dip(sz.cx));
                if (end == std::wstring::npos) break;
                pos = end + 1;
            }
            SelectObject(dc, old);
            ReleaseDC(formula_edit_, dc);
            w = std::max(w, std::min(grid_rect_.right - r.left - 2, widest + 16));
            h = std::max(h, std::min(grid_rect_.bottom - r.top - 2, 20.0f * static_cast<float>(lines) + 5));
        }
        RECT current{};
        GetWindowRect(formula_edit_, &current);
        MapWindowPoints(nullptr, hwnd_, (POINT*)&current, 2);
        int x = px(r.left + 1), y = px(r.top + 1), width = px(w - 2), height = px(std::max(23.f, h - 2));
        if (current.left != x || current.top != y || current.right - current.left != width ||
            current.bottom - current.top != height) {
            const bool taller = height > current.bottom - current.top;
            MoveWindow(formula_edit_, x, y, width, height, TRUE);
            if (taller) { // a grown multi-line editor should show its first line again
                SendMessageW(formula_edit_, EM_LINESCROLL, 0, -1000);
                SendMessageW(formula_edit_, EM_SCROLLCARET, 0, 0);
            }
        }
    }
    void start_inline() {
        inline_ = true;
        direct_type_edit_ = false;
        inline_layout();
        SetFocus(formula_edit_);
    }
    [[nodiscard]] bool editor_has_pending_changes() const {
        if (!formula_edit_) return false;
        return editing_changed_ || edit_origin_.has_value() || (editor_text() != edit_initial_text_);
    }
    void finalize_ime_if_active() {
        if (!ime_mirror_ && !ime_active_) return;
        if (ime_active_) {
            if (HIMC imc = ImmGetContext(hwnd_)) {
                ImmNotifyIME(imc, NI_COMPOSITIONSTR, CPS_COMPLETE, 0);
                ImmReleaseContext(hwnd_, imc);
            }
            if (ime_active_) {
                ime_active_ = false;
                const std::wstring text = ime_base_ + ime_committed_;
                if (formula_edit_ && !text.empty()) {
                    SetWindowTextW(formula_edit_, text.c_str());
                    const int end = static_cast<int>(text.size());
                    SendMessageW(formula_edit_, EM_SETSEL, end, end);
                    editing_changed_ = true;
                }
            }
        }
        ime_mirror_ = false;
    }
    void hide_matches() {
        if (suggestions_) ShowWindow(suggestions_, SW_HIDE);
        matches_.clear();
    }
    void finish_editor() {
        hide_matches();
        ref_mark_ = false;
        inline_ = false;
        editing_changed_ = false;
        direct_type_edit_ = false;
        ime_active_ = false;
        ime_mirror_ = false;
        restore_edit_origin();
        layout_child_controls();
    }
    // Back to the sheet and cell whose formula is being edited (after browsing other sheets)
    void restore_edit_origin() {
        if (!edit_origin_) return;
        active_sheet_ = edit_origin_->sheet;
        active_ = edit_origin_->active;
        anchor_ = edit_origin_->anchor;
        scroll_row_ = edit_origin_->scroll_row;
        scroll_col_ = edit_origin_->scroll_col;
        edit_origin_.reset();
        selected_chart_ = -1;
        refresh_filter_view();
    }
    // A click may insert a cell reference only where one can start: right after = ( , ; or an operator,
    // or over the reference the previous click inserted. Anywhere else the click ends the edit.
    bool ref_insert_point() {
        auto t = editor_text();
        DWORD lo = 0, hi = 0;
        SendMessageW(formula_edit_, EM_GETSEL, (WPARAM)&lo, (LPARAM)&hi);
        if (ref_mark_ && lo == ref_right_ && hi == ref_right_) return true;
        size_t i = std::min<size_t>(lo, t.size());
        while (i > 0 && (t[i - 1] == L' ' || t[i - 1] == L'\n' || t[i - 1] == L'\r')) --i;
        if (i == 0) return false;
        return std::wstring_view(L"=(,;+-*/^&<>:{").find(t[i - 1]) != std::wstring_view::npos;
    }
    int sheet_tab_at(float mx, float my) const {
        for (const auto& h : hits_)
            if (h.id >= HIT_SHEET_BASE && h.id < HIT_FILTER_BASE && inside(h.rect, mx, my)) return h.id - HIT_SHEET_BASE;
        return -1;
    }
    // Switch the view to another sheet while the formula editor keeps focus (Excel's cross-sheet pointing)
    void browse_sheet_for_reference(int idx) {
        auto names = wb_.sheet_names();
        if (idx < 0 || static_cast<size_t>(idx) >= names.size() || names[idx] == active_sheet_) return;
        if (!edit_origin_) edit_origin_ = EditOrigin{active_sheet_, active_, anchor_, scroll_row_, scroll_col_};
        DWORD lo = 0, hi = 0;
        SendMessageW(formula_edit_, EM_GETSEL, (WPARAM)&lo, (LPARAM)&hi);
        if (!(ref_mark_ && lo == ref_right_ && hi == ref_right_)) {
            ref_left_ = lo;
            ref_right_ = hi;
        }
        active_sheet_ = names[idx];
        if (active_sheet_ == edit_origin_->sheet) {
            active_ = edit_origin_->active;
            anchor_ = edit_origin_->anchor;
            scroll_row_ = edit_origin_->scroll_row;
            scroll_col_ = edit_origin_->scroll_col;
        } else {
            scroll_row_ = 0;
            scroll_col_ = 0;
        }
        selected_chart_ = -1;
        hide_matches();
        if (inline_) {
            inline_ = false;
            layout_child_controls(); // keep editing in the formula bar while another sheet is shown
        }
        refresh_filter_view();
        SetFocus(formula_edit_);
        status_msg_ = "'" + active_sheet_ + "' 시트의 셀을 클릭하면 참조가 들어갑니다 - Enter 확정, Esc 취소";
    }
    static std::string sheet_prefix(const std::string& name) {
        bool plain = !name.empty() && !(name[0] >= '0' && name[0] <= '9');
        for (unsigned char ch : name)
            if (!(std::isalnum(ch) || ch == '_') || ch >= 0x80) plain = false;
        if (plain) return name + "!";
        std::string quoted = "'";
        for (char ch : name) {
            quoted += ch;
            if (ch == '\'') quoted += '\'';
        }
        return quoted + "'!";
    }
    void update_matches() {
        hide_matches();
        if (GetFocus() != formula_edit_) return;
        auto text = editor_text();
        if (text.empty() || text[0] != L'=') return;
        DWORD start = 0, end = 0;
        SendMessageW(formula_edit_, EM_GETSEL, (WPARAM)&start, (LPARAM)&end);
        if (start != end || end > text.size()) return;
        auto letter = [](wchar_t c) {
            return (c >= L'A' && c <= L'Z') || (c >= L'a' && c <= L'z') || c == L'.' || c == L'_' || (c >= L'0' && c <= L'9') || c >= 0xAC00;
        };
        while (start && letter(text[start - 1]))
            --start;
        if (start == end || (end < text.size() && text[end] == L'(')) return;
        while (start < end && text[start] >= L'0' && text[start] <= L'9') ++start; // a word starts with a letter
        if (start == end) return;
        auto prefix = aegis::ascii_upper(wide_to_utf8(text.substr(start, end - start)));
        static const auto names = aegis::builtin_function_names();
        match_is_call_.clear();
        for (const auto& name : names)
            if (name.starts_with(prefix)) { matches_.push_back(name); match_is_call_.push_back(true); }
        for (const char* kw : {"LET", "LAMBDA"})
            if (std::string_view(kw).starts_with(prefix)) { matches_.push_back(kw); match_is_call_.push_back(true); }
        for (const auto& u : wasm_.list_udfs()) {
            const std::string full = "WASM." + u.udf_name;
            if (full.starts_with(prefix)) { matches_.push_back(full); match_is_call_.push_back(true); }
        }
        for (const auto& d : wb_.defined_names()) { // defined names; LAMBDA names are called like functions
            if (!aegis::ascii_upper(d.name).starts_with(prefix)) continue;
            matches_.push_back(d.name);
            match_is_call_.push_back(aegis::ascii_upper(d.formula).find("=LAMBDA(") == 0);
        }
        if (matches_.size() > 200) { matches_.resize(200); match_is_call_.resize(200); }
        if (matches_.empty()) return;
        if (!suggestions_) {
            suggestions_ = CreateWindowExW(WS_EX_CLIENTEDGE, L"LISTBOX", L"",
                                           WS_CHILD | WS_VSCROLL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT, 0, 0, 0, 0, hwnd_,
                                           nullptr, GetModuleHandleW(nullptr), nullptr);
            if (suggestions_) {
                // Clicks are handled in the subclass so every row (including the preselected first one)
                // inserts its function and the formula editor never loses focus
                SendMessageW(suggestions_, WM_SETFONT, reinterpret_cast<WPARAM>(edit_font_), FALSE);
                SetWindowLongPtrW(suggestions_, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(this));
                suggestions_orig_proc_ = reinterpret_cast<WNDPROC>(
                    SetWindowLongPtrW(suggestions_, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(suggestions_subclass_proc)));
            }
        }
        SendMessageW(suggestions_, LB_RESETCONTENT, 0, 0);
        for (const auto& name : matches_)
            SendMessageW(suggestions_, LB_ADDSTRING, 0, (LPARAM)utf8_to_wide(name).c_str());
        SendMessageW(suggestions_, LB_SETCURSEL, 0, 0);
        prefix_start_ = start;
        prefix_end_ = end;
        RECT r{};
        GetWindowRect(formula_edit_, &r);
        MapWindowPoints(nullptr, hwnd_, (POINT*)&r, 2);
        SetWindowPos(suggestions_, HWND_TOP, r.left, r.bottom, px(175),
                     px(5 + 18 * float(std::min<size_t>(6, matches_.size()))), SWP_SHOWWINDOW | SWP_NOACTIVATE);
    }
    bool accept_match() {
        if (matches_.empty()) return false;
        int i = int(SendMessageW(suggestions_, LB_GETCURSEL, 0, 0));
        if (i < 0 || size_t(i) >= matches_.size()) return false;
        const bool call = size_t(i) >= match_is_call_.size() || match_is_call_[size_t(i)];
        auto value = utf8_to_wide(matches_[i] + (call ? "(" : ""));
        hide_matches();
        SetFocus(formula_edit_);
        SendMessageW(formula_edit_, EM_SETSEL, prefix_start_, prefix_end_);
        SendMessageW(formula_edit_, EM_REPLACESEL, TRUE, (LPARAM)value.c_str());
        editing_changed_ = true;
        return true;
    }
    bool editor_command(HWND control, unsigned code) {
        if (control == formula_edit_ && code == EN_CHANGE && GetFocus() == formula_edit_) {
            editing_changed_ = true;
            update_matches();
            InvalidateRect(hwnd_, nullptr, FALSE);
        }
        return false;
    }
    void update_reference(Coord tip) {
        ref_end_ = tip;
        auto a = Coord{std::min(ref_start_.row, tip.row), std::min(ref_start_.col, tip.col)};
        auto b = Coord{std::max(ref_start_.row, tip.row), std::max(ref_start_.col, tip.col)};
        std::string text = a.to_a1() + (a == b ? "" : ":" + b.to_a1());
        if (edit_origin_ && active_sheet_ != edit_origin_->sheet) text = sheet_prefix(active_sheet_) + text;
        auto value = utf8_to_wide(text);
        SendMessageW(formula_edit_, EM_SETSEL, ref_left_, ref_right_);
        SendMessageW(formula_edit_, EM_REPLACESEL, TRUE, (LPARAM)value.c_str());
        ref_right_ = ref_left_ + DWORD(value.size());
        ref_mark_ = true;
        ref_sheet_ = active_sheet_;
        editing_changed_ = true;
        hide_matches();
    }
    // F4: cycles A1 -> $A$1 -> A$1 -> $A1. Both ends of a range change together ("A2:A10" -> "$A$2:$A$10"),
    // and the reference the mouse just inserted is toggled as a whole.
    void toggle_reference() {
        auto t = editor_text();
        DWORD lo = 0, hi = 0;
        SendMessageW(formula_edit_, EM_GETSEL, (WPARAM)&lo, (LPARAM)&hi);
        const bool marked = ref_mark_ && ref_left_ <= ref_right_ && ref_right_ <= t.size() && lo == ref_right_;
        if (marked) {
            lo = ref_left_;
            hi = ref_right_;
        } else {
            auto valid = [](wchar_t c) {
                return (c >= L'A' && c <= L'Z') || (c >= L'a' && c <= L'z') || (c >= L'0' && c <= L'9') || c == L'$' || c == L':';
            };
            lo = std::min<DWORD>(lo, static_cast<DWORD>(t.size()));
            hi = std::min<DWORD>(std::max(hi, lo), static_cast<DWORD>(t.size()));
            while (lo && valid(t[lo - 1])) --lo;
            while (hi < t.size() && valid(t[hi])) ++hi;
        }
        std::wstring token = t.substr(lo, hi - lo), prefix;
        if (auto bang = token.rfind(L'!'); bang != std::wstring::npos) {
            prefix = token.substr(0, bang + 1);
            token.erase(0, bang + 1);
        }
        std::vector<std::wstring> parts;
        for (size_t pos = 0;;) {
            auto colon = token.find(L':', pos);
            parts.push_back(token.substr(pos, colon == std::wstring::npos ? std::wstring::npos : colon - pos));
            if (colon == std::wstring::npos) break;
            pos = colon + 1;
        }
        if (parts.empty() || parts.size() > 2) return;
        // next state from the first part: (col $, row $)
        auto state_of = [](const std::wstring& ref) -> std::optional<std::pair<bool, bool>> {
            auto digit = ref.find_first_of(L"0123456789");
            if (digit == std::wstring::npos || !digit) return std::nullopt;
            return std::pair{ref[0] == L'$', ref[digit - 1] == L'$'};
        };
        auto first = state_of(parts[0]);
        if (!first) return;
        std::pair<bool, bool> next = !first->first && !first->second ? std::pair{true, true}
                                     : first->first && first->second ? std::pair{false, true}
                                     : !first->first                 ? std::pair{true, false}
                                                                     : std::pair{false, false};
        std::wstring out = prefix;
        for (size_t i = 0; i < parts.size(); ++i) {
            std::wstring ref = parts[i];
            ref.erase(std::remove(ref.begin(), ref.end(), L'$'), ref.end());
            if (!Coord::from_a1(wide_to_utf8(ref))) return;
            auto digit = ref.find_first_of(L"0123456789");
            if (next.second) ref.insert(digit, L"$");
            if (next.first) ref.insert(0, L"$");
            out += (i ? L":" : L"") + ref;
        }
        SendMessageW(formula_edit_, EM_SETSEL, lo, hi);
        SendMessageW(formula_edit_, EM_REPLACESEL, TRUE, (LPARAM)out.c_str());
        editing_changed_ = true;
        hide_matches();
        if (marked) ref_right_ = lo + static_cast<DWORD>(out.size()); // the next click still replaces it
        else ref_mark_ = false;
    }
    void jump(int dr, int dc, bool extend) {
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        refresh_filter_view();
        auto* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        aegis::CellCoord& mv = extend ? anchor_ : active_; // Ctrl+Shift+arrow moves the far corner
        auto pos = dr ? int64_t(row_to_view(mv.row)) : int64_t(mv.col);
        auto limit = dr ? int64_t(view_total()) : int64_t(std::max<size_t>(12, sh->columns.size()));
        auto step = dr ? dr : dc;
        auto coord = [&](int64_t i) {
            return dr ? Coord{view_to_row(i), mv.col} : Coord{mv.row, uint32_t(i)};
        };
        auto used = [&](int64_t i) {
            auto c = coord(i);
            return c.col < sh->columns.size() &&
                   (sh->columns[c.col].get_formula(c.row) || !wb_.get_cell_value(active_sheet_, c).is_empty());
        };
        auto i = pos + step;
        if (i < 0 || i >= limit) return;
        bool block = used(pos) && used(i);
        while (i + step >= 0 && i + step < limit && (block ? used(i + step) : !used(i)))
            i += step;
        mv = coord(i);
        move_selection(0, 0, extend);
    }

    void on_lbutton_down(float mx, float my) {
        // The lock is released before anything that opens a dialog or menu: those run a nested
        // message loop, and holding the gatekeeper lock there stalled every MCP request until the
        // dialog closed. The menu path (on_command) already runs without it.
        std::unique_lock<std::recursive_mutex> lock(gk_.mutex());
        pointer_x_ = mx;
        pointer_y_ = my;
        if (GetFocus() == formula_edit_ || inline_ || ime_mirror_ || ime_active_) {
            if (ime_mirror_ || ime_active_) finalize_ime_if_active();
            const bool formula = editor_text().starts_with(L"=");
            const bool browsing = edit_origin_ && edit_origin_->sheet != active_sheet_;
            if (formula && (browsing || ref_insert_point())) {
                if (int tab = sheet_tab_at(mx, my); tab >= 0) {
                    browse_sheet_for_reference(tab);
                    return;
                }
                Coord ref{};
                if (hit_grid_cell(mx, my, ref)) {
                    DWORD lo = 0, hi = 0;
                    SendMessageW(formula_edit_, EM_GETSEL, (WPARAM)&lo, (LPARAM)&hi);
                    if (!(ref_mark_ && lo == ref_right_ && hi == ref_right_)) { // otherwise replace the last pick
                        ref_left_ = lo;
                        ref_right_ = hi;
                    }
                    ref_start_ = ref;
                    ref_drag_ = true;
                    update_reference(ref);
                    SetCapture(hwnd_);
                    SetTimer(hwnd_, 71, 80, nullptr);
                    return;
                }
            }
            // A finished formula (or plain value): the click commits it and then acts normally
            bool changed = editor_has_pending_changes();
            finish_editor();
            if (changed) {
                commit_formula_bar();
                if (editor_reopened_) return;
            }
        }
        SetFocus(hwnd_);
        // 0. Grid / inspector divider
        if (on_splitter(mx, my)) {
            dragging_split_ = true;
            SetCapture(hwnd_);
            return;
        }
        // 0a. Corner box above the row numbers: select the whole sheet
        if (mx < 64.0f && my >= grid_rect_.top && my <= body_top()) {
            active_ = {0, 0};
            anchor_ = {last_row_index(), last_col_index()};
            sync_formula_bar();
            status_msg_ = "시트 전체를 선택했습니다";
            return;
        }
        // 0b. Row border in the row header: drag to resize the row
        if (mx < 64.0f && my > body_top()) {
            for (const auto& [row, y] : row_borders_) {
                if (std::abs(my - y) <= 3.0f) {
                    resizing_row_ = static_cast<int64_t>(row);
                    resize_start_y_ = my;
                    const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
                    resize_orig_h_ = sh ? sh->row_height(row) : 25;
                    resize_had_h_ = sh && sh->row_heights.contains(row);
                    SetCapture(hwnd_);
                    return;
                }
            }
        }
        // 1. Check column border resize drag
        if (my >= grid_rect_.top && my <= body_top()) {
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

        // 2. Scrollbars: drag the thumb (it stays where it was grabbed); a click on the track pages
        if (mx >= vscroll_track_.left && mx <= vscroll_track_.right && my >= vscroll_track_.top &&
            my <= vscroll_track_.bottom) {
            if (my >= vscroll_thumb_.top && my <= vscroll_thumb_.bottom) {
                dragging_vscroll_ = true;
                vdrag_off_ = my - vscroll_thumb_.top;
                SetCapture(hwnd_);
            } else {
                const uint64_t page = std::max<uint64_t>(1, last_vis_rows_ > 1 ? last_vis_rows_ - 1 : 1);
                if (my < vscroll_thumb_.top) scroll_row_ = scroll_row_ > page ? scroll_row_ - page : 0;
                else scroll_row_ += page;
                refresh_filter_view();
                const uint64_t total = view_total();
                scroll_row_ = std::min(scroll_row_, total > last_vis_rows_ ? total - last_vis_rows_ : 0);
            }
            return;
        }
        if (mx >= hscroll_track_.left && mx <= hscroll_track_.right && my >= hscroll_track_.top &&
            my <= hscroll_track_.bottom) {
            if (mx >= hscroll_thumb_.left && mx <= hscroll_thumb_.right) {
                dragging_hscroll_ = true;
                hdrag_off_ = mx - hscroll_thumb_.left;
                SetCapture(hwnd_);
            } else {
                const uint32_t page = std::max<uint32_t>(1, last_vis_cols_ > 1 ? last_vis_cols_ - 1 : 1);
                if (mx < hscroll_thumb_.left) scroll_col_ = scroll_col_ > page ? scroll_col_ - page : 0;
                else scroll_col_ += page;
                const aegis::Sheet* hs = wb_.get_sheet(active_sheet_);
                const uint32_t ncols = hs ? static_cast<uint32_t>(std::max<size_t>(hs->columns.size(), 12)) : 12;
                scroll_col_ = std::min(scroll_col_, ncols > last_vis_cols_ ? ncols - last_vis_cols_ : 0);
            }
            return;
        }

        // 3. Check clickable buttons/tabs
        for (const auto& h : hits_) {
            if (mx >= h.rect.left && mx <= h.rect.right && my >= h.rect.top && my <= h.rect.bottom) {
                const int id = h.id; // hits_ may be rebuilt by a paint while a dialog is open
                if (id >= HIT_SHEET_BASE && id < HIT_FILTER_BASE) {
                    tab_drag_ = id - HIT_SHEET_BASE; // dropped on another tab: the sheet moves there
                    SetCapture(hwnd_);
                }
                lock.unlock();
                dispatch_hit(id);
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
                chart_original_rect_ = rc;
                chart_drag_start_x_ = mx;
                chart_drag_start_y_ = my;
                chart_drag_dx_ = chart_drag_dy_ = 0.0f;
                SetCapture(hwnd_);
                status_msg_ =
                    "차트 선택됨 - 끌어서 이동, 오른쪽 아래 모서리로 크기 조절, Delete로 삭제, 오른쪽 클릭으로 편집";
                return;
            }
        }
        selected_chart_ = -1;

        if (inside(validation_btn_, mx, my)) {
            lock.unlock();
            show_validation_list();
            return;
        }
        if (inside(tag_, mx, my)) {
            lock.unlock();
            if (tag_kind_ == TagKind::Paste) paste_options();
            else fill_options();
            return;
        }
        if (inside(handle_, mx, my)) {
            start_fill();
            filling_ = true;
            SetCapture(hwnd_);
            SetTimer(hwnd_, 71, 80, nullptr);
            return;
        }
        tag_revision_ = 0;
        const bool shift_down = GetKeyState(VK_SHIFT) < 0;
        // 4a. Row header -> select whole rows (drag or Shift+click extends)
        if (mx < 64.0f && my > body_top() && my < grid_rect_.bottom) {
            uint64_t view = 0;
            if (hit_view_row(my, view)) {
                const uint64_t r = view_to_row(view);
                // Active cell = first cell of the clicked row; Shift+click or a drag moves the far row
                if (!shift_down || !full_rows_selected()) active_ = {r, 0};
                active_.col = 0;
                anchor_ = {r, last_col_index()};
                dragging_rows_ = true;
                SetTimer(hwnd_, 71, 80, nullptr);
                SetCapture(hwnd_);
                sync_formula_bar();
            }
            return;
        }
        // 4b. Column header -> select whole columns
        if (mx > 64.0f && my >= grid_rect_.top && my < body_top()) {
            uint32_t c = 0;
            if (hit_col(mx, c)) {
                if (!shift_down || !full_cols_selected()) active_ = {0, c};
                active_.row = 0;
                anchor_ = {last_row_index(), c};
                dragging_cols_ = true;
                SetTimer(hwnd_, 71, 80, nullptr);
                SetCapture(hwnd_);
                sync_formula_bar();
            }
            return;
        }
        // 4. Click inside grid -> start selection
        aegis::CellCoord hit{};
        if (hit_grid_cell(mx, my, hit)) {
            bool shift = (GetKeyState(VK_SHIFT) < 0);
            const bool ctrl = (GetKeyState(VK_CONTROL) < 0);
            if (ctrl && !shift) {
                const aegis::Sheet* lsh = wb_.get_sheet(active_sheet_);
                if (lsh && lsh->links.count(hit)) { // Ctrl+click follows a link
                    lock.unlock();
                    open_link(hit);
                    return;
                }
                extra_sel_.push_back({anchor_, active_}); // Ctrl+click adds another range
            } else if (!shift) {
                extra_sel_.clear();
            }
            // Shift+click moves the far corner; the active cell stays where the selection began
            anchor_ = hit;
            if (!shift) active_ = hit;
            dragging_sel_ = true;
            SetTimer(hwnd_, 71, 80, nullptr);
            SetCapture(hwnd_);
            sync_formula_bar();
        }
    }

    void on_lbutton_dblclk(float mx, float my) {
        std::unique_lock<std::recursive_mutex> lock(gk_.mutex()); // released before dialogs, see on_lbutton_down
        if (int tab = sheet_tab_at(mx, my); tab >= 0) {
            dispatch_hit(HIT_SHEET_BASE + tab);
            lock.unlock();
            rename_sheet_dialog();
            return;
        }
        if (inside(handle_, mx, my)) {
            double_fill();
            return;
        }
        if (on_splitter(mx, my)) {
            inspector_ratio_ = 0.62f;
            layout_child_controls();
            save_settings();
            return;
        }
        if (mx < 64.0f && my > body_top()) {
            for (const auto& [row, y] : row_borders_)
                if (std::abs(my - y) <= 3.0f) {
                    auto [s, e] = selection_bounds();
                    if (full_rows_selected() && row >= s.row && row <= e.row) autofit_rows(selected_visible_rows());
                    else autofit_rows({row});
                    return;
                }
        }
        if (my >= grid_rect_.top && my <= body_top())
            for (auto [c, x] : col_borders_)
                if (std::abs(mx - x) <= 5) {
                    autofit(c);
                    return;
                }
        for (const auto& ch : col_headers_) {
            if (mx >= ch.second.left && mx <= ch.second.right && my >= ch.second.top && my <= ch.second.bottom) {
                const uint32_t col = ch.first;
                lock.unlock();
                edit_column_schema_dialog(col);
                return;
            }
        }
        for (const auto& [idx, rc] : chart_rects_) {
            if (mx >= rc.left && mx <= rc.right && my >= rc.top && my <= rc.bottom) {
                selected_chart_ = static_cast<int>(idx);
                lock.unlock();
                retitle_chart();
                return;
            }
        }
        aegis::CellCoord hit{};
        if (hit_grid_cell(mx, my, hit)) {
            anchor_ = active_ = hit;
            sync_formula_bar();
            if (formula_edit_) {
                start_inline();
                SendMessageW(formula_edit_, EM_SETSEL, 0, -1);
            }
        }
    }

    // What a toolbar button does (and its shortcut), shown when the mouse rests on it
    static const wchar_t* tooltip_text(int id) {
        switch (id) {
            case HIT_BTN_NEW: return L"새 통합 문서 (Ctrl+N)";
            case HIT_BTN_OPEN: return L"열기: .aegis, .xlsx, .csv, .jsonl (Ctrl+O)";
            case HIT_BTN_SAVE: return L"저장 (Ctrl+S) · 다른 이름으로 저장 (Ctrl+Shift+S)";
            case HIT_BTN_XLSX: return L"Excel 파일(.xlsx)로 내보내기";
            case HIT_BTN_CSV: return L"CSV 파일 가져오기";
            case HIT_BTN_ADD_COL: return L"열 추가 (이름·형식·단위)";
            case HIT_BTN_SCHEMA: return L"현재 열의 이름·형식·단위·암호화 설정";
            case HIT_BTN_LOCK_TOGGLE: return L"암호화 열 잠금 해제 / 모든 키 잠그기";
            case HIT_BTN_UNDO: return L"실행 취소 (Ctrl+Z)";
            case HIT_BTN_REDO: return L"다시 실행 (Ctrl+Y)";
            case HIT_BTN_FIND: return L"찾기 (Ctrl+F) · 바꾸기 (Ctrl+H) · 이동 (Ctrl+G)";
            case HIT_BTN_PIPE: return L"AI(MCP) 라이브 파이프 켜기/끄기";
            case HIT_BTN_INSP_TOGGLE: return L"오른쪽 검사기 패널 표시/숨기기";
            case HIT_FMT_BOLD: return L"굵게 (Ctrl+B)";
            case HIT_FMT_ITALIC: return L"기울임꼴 (Ctrl+I)";
            case HIT_FMT_UNDERLINE: return L"밑줄 (Ctrl+U)";
            case HIT_FMT_FONT_COLOR: return L"글자 색";
            case HIT_FMT_FILL: return L"채우기 색";
            case HIT_FMT_CLEAR: return L"선택 영역의 서식 지우기";
            case HIT_FMT_PAINTER: return L"서식 복사: 현재 셀의 서식을 다음에 선택하는 셀에 붙입니다 (Esc 취소)";
            case HIT_BORDERS: return L"테두리";
            case HIT_DEC_INC: return L"소수 자릿수 늘림";
            case HIT_DEC_DEC: return L"소수 자릿수 줄임";
            case HIT_NF_GENERAL: return L"일반 표시 형식";
            case HIT_NF_THOUSANDS: return L"천 단위 구분 기호";
            case HIT_NF_DEC2: return L"소수 둘째 자리";
            case HIT_NF_PERCENT: return L"백분율";
            case HIT_NF_WON: return L"원화 (₩)";
            case HIT_NF_DATE: return L"날짜 (yyyy-mm-dd)";
            case HIT_AL_LEFT: return L"왼쪽 맞춤";
            case HIT_AL_CENTER: return L"가운데 맞춤";
            case HIT_AL_RIGHT: return L"오른쪽 맞춤";
            case HIT_FMT_WRAP: return L"텍스트 줄 바꿈";
            case HIT_CF: return L"조건부 서식";
            case HIT_FILTER_TOGGLE: return L"자동 필터 켜기/끄기";
            case HIT_CHART: return L"차트 삽입";
            case HIT_COL_INSERT: return L"왼쪽에 열 삽입";
            case HIT_COL_DELETE: return L"선택한 열 삭제";
            case HIT_TB_MORE: return L"창에 다 표시되지 않은 단추";
            case HIT_NAME_BOX: return L"셀·범위·이름으로 이동 (Ctrl+G)";
            case HIT_FX_BTN: return L"사용 가능한 함수 목록 보기";
            case HIT_FONT_NAME: return L"글꼴 (목록에서 바로 바꾸기)";
            case HIT_FONT_SIZE: return L"글꼴 크기 (목록 또는 직접 입력)";
            case HIT_FONT_GROW: return L"글꼴 크기 크게 (Ctrl+Shift+>)";
            case HIT_FONT_SHRINK: return L"글꼴 크기 작게 (Ctrl+Shift+<)";
            case HIT_ZOOM_OUT: return L"축소 (Ctrl+휠 아래로)";
            case HIT_ZOOM_RESET: return L"확대/축소 100%로 초기화";
            case HIT_ZOOM_IN: return L"확대 (Ctrl+휠 위로)";
            case HIT_THEME_TOGGLE: return L"라이트 / 다크 테마 전환";
            default: return nullptr;
        }
    }
    void tooltip_tick() {
        KillTimer(hwnd_, 74);
        if (hover_hit_ && tooltip_text(hover_hit_)) {
            tooltip_on_ = true;
            InvalidateRect(hwnd_, nullptr, FALSE);
        }
    }
    void update_hover(float mx, float my) {
        int over = 0;
        D2D1_RECT_F rc{};
        for (const auto& h : hits_) {
            if (inside(h.rect, mx, my)) {
                over = h.id;
                rc = h.rect;
                break;
            }
        }
        if (over == hover_hit_) return;
        hover_hit_ = over;
        hover_rect_ = rc;
        tooltip_on_ = false;
        InvalidateRect(hwnd_, nullptr, FALSE);
        if (over && tooltip_text(over)) SetTimer(hwnd_, 74, 450, nullptr);
        else KillTimer(hwnd_, 74);
    }

    void on_mouse_leave() {
        mouse_tracked_ = false;
        if (hover_hit_ != 0 || tooltip_on_) {
            hover_hit_ = 0;
            tooltip_on_ = false;
            KillTimer(hwnd_, 74);
            InvalidateRect(hwnd_, nullptr, FALSE);
        }
    }

    void on_mouse_move(float mx, float my) {
        if (!mouse_tracked_ && hwnd_) {
            TRACKMOUSEEVENT tme{sizeof(tme), TME_LEAVE, hwnd_, 0};
            if (TrackMouseEvent(&tme)) mouse_tracked_ = true;
        }
        update_hover(mx, my);
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        pointer_x_ = mx;
        pointer_y_ = my;
        if (filling_ || dragging_sel_ || ref_drag_) {
            mx = std::clamp(mx, 64.1f, std::max(64.1f, grid_rect_.right - 1));
            my = std::clamp(my, body_top() + 0.1f, std::max(body_top() + 0.1f, grid_rect_.bottom - 1));
            Coord hit{};
            if (hit_grid_cell(mx, my, hit)) {
                if (filling_) update_fill(hit, mx, my);
                if (ref_drag_) update_reference(hit);
            }
            if (filling_ || ref_drag_) return;
        }
        if (dragging_split_) {
            RECT rc{};
            GetClientRect(hwnd_, &rc);
            const float W = std::max(640.0f, to_dip(rc.right - rc.left));
            inspector_ratio_ = std::clamp(mx / W, 0.30f, 0.88f);
            layout_child_controls();
            InvalidateRect(hwnd_, nullptr, FALSE);
            return;
        }
        if (resizing_row_ >= 0) {
            const int h = std::clamp(static_cast<int>(resize_orig_h_) + static_cast<int>((my - resize_start_y_) / zoom_), 8, 600);
            if (aegis::Sheet* sh = wb_.get_sheet(active_sheet_)) sh->row_heights[static_cast<uint64_t>(resizing_row_)] = uint32_t(h);
            status_msg_ = "행 높이: " + std::to_string(h) + "px";
            return;
        }
        if (dragging_rows_ || dragging_cols_) {
            const float y = std::clamp(my, body_top() + 0.1f, std::max(body_top() + 0.1f, grid_rect_.bottom - 1));
            const float x = std::clamp(mx, 64.1f, std::max(64.1f, grid_rect_.right - 1));
            uint64_t view = 0;
            uint32_t c = 0;
            if (dragging_rows_ && hit_view_row(y, view)) anchor_ = {view_to_row(view), last_col_index()};
            if (dragging_cols_ && hit_col(x, c)) anchor_ = {last_row_index(), c};
            return;
        }
        if (resizing_col_ >= 0) {
            float dx = mx - resize_start_x_;
            uint32_t nw = static_cast<uint32_t>(
                std::clamp<int>(static_cast<int>(resize_orig_w_) + static_cast<int>(dx / zoom_), 52, 1790));
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
                sh && static_cast<size_t>(resizing_col_) < sh->columns.size()) {
                sh->columns[static_cast<size_t>(resizing_col_)].schema.width_px = nw;
            }
            return;
        }
        if (dragging_vscroll_) {
            drag_vscroll_to(my);
            return;
        }
        if (dragging_hscroll_) {
            drag_hscroll_to(mx);
            return;
        }
        if (dragging_chart_ || resizing_chart_) {
            chart_drag_dx_ = mx - chart_drag_start_x_;
            chart_drag_dy_ = my - chart_drag_start_y_;
            return;
        }
        if (dragging_sel_) {
            aegis::CellCoord hit{};
            if (hit_grid_cell(mx, my, hit)) {
                anchor_ = hit; // the drag moves the far corner; the active cell stays put (Excel)
                sync_formula_bar();
            }
            return;
        }

        // Update cursor when hovering over chart, column/row divider, splitter, or fill handle
        bool on_chart_resize = false;
        bool on_chart_body = false;
        bool over_any_chart = false;
        for (auto it = chart_rects_.rbegin(); it != chart_rects_.rend(); ++it) {
            const D2D1_RECT_F& rc = it->second;
            if (mx >= rc.left && mx <= rc.right && my >= rc.top && my <= rc.bottom) {
                over_any_chart = true;
                if (mx >= rc.right - 14.0f && my >= rc.bottom - 14.0f) on_chart_resize = true;
                else if (static_cast<int>(it->first) == selected_chart_) on_chart_body = true;
                break;
            }
        }
        if (over_any_chart || chart_hover_active_) {
            chart_hover_active_ = over_any_chart;
            InvalidateRect(hwnd_, nullptr, FALSE);
        }
        bool on_border = false;
        if (!over_any_chart && my >= grid_rect_.top && my <= body_top()) {
            for (const auto& [_, xb] : col_borders_) {
                if (std::abs(mx - xb) <= 5.0f) {
                    on_border = true;
                    break;
                }
            }
        }
        const bool sizing_we = on_border || on_splitter(mx, my);
        const WORD cursor_id = on_chart_resize              ? 32642 // IDC_SIZENWSE
                             : on_chart_body                ? 32646 // IDC_SIZEALL
                             : inside(handle_, mx, my)      ? 32515 // IDC_CROSS
                             : sizing_we                    ? 32644 // IDC_SIZEWE
                             : on_row_border(mx, my)        ? 32645 // IDC_SIZENS
                                                            : 32512; // IDC_ARROW
        SetCursor(LoadCursorW(nullptr, MAKEINTRESOURCEW(cursor_id)));
    }

    void cancel_chart_drag() {
        dragging_chart_ = false;
        resizing_chart_ = false;
        chart_drag_dx_ = chart_drag_dy_ = 0;
    }

    void cancel_interaction() {
        KillTimer(hwnd_, 71);
        if (resizing_col_ >= 0) {
            auto* sh = wb_.get_sheet(active_sheet_);
            if (sh && size_t(resizing_col_) < sh->columns.size())
                sh->columns[resizing_col_].schema.width_px = resize_orig_w_;
        }
        resizing_col_ = -1;
        restore_row_preview();
        dragging_sel_ = dragging_hscroll_ = dragging_vscroll_ = filling_ = ref_drag_ = false;
        dragging_rows_ = dragging_cols_ = dragging_split_ = false;
        cancel_chart_drag();
    }
    // Undo the live preview of a row-height drag (the real change goes through the undo stack)
    void restore_row_preview() {
        if (resizing_row_ < 0) return;
        if (aegis::Sheet* sh = wb_.get_sheet(active_sheet_)) {
            if (resize_had_h_) sh->row_heights[static_cast<uint64_t>(resizing_row_)] = resize_orig_h_;
            else sh->row_heights.erase(static_cast<uint64_t>(resizing_row_));
        }
        resizing_row_ = -1;
    }
    void on_lbutton_up(float mx, float my) {
        std::lock_guard<std::recursive_mutex> lock(gk_.mutex());
        if (tab_drag_ >= 0) {
            const int from = tab_drag_;
            tab_drag_ = -1;
            ReleaseCapture();
            const int to = sheet_tab_at(mx, my);
            const auto names = wb_.sheet_names();
            if (to >= 0 && to != from && static_cast<size_t>(from) < names.size()) {
                std::string err;
                if (wb_.move_sheet(names[static_cast<size_t>(from)], static_cast<size_t>(to), err)) {
                    dirty_ = true;
                    update_title();
                    status_msg_ = "시트 '" + names[static_cast<size_t>(from)] + "'을(를) 옮겼습니다";
                } else {
                    status_msg_ = err;
                }
            }
            return;
        }
        Coord released{};
        auto x = std::clamp(mx, 64.1f, std::max(64.1f, grid_rect_.right - 1));
        auto y = std::clamp(my, body_top() + 0.1f, std::max(body_top() + 0.1f, grid_rect_.bottom - 1));
        if (dragging_sel_ && painter_) { // format painter: the selection just made takes the copied style
            const aegis::CellStyle st = *painter_;
            painter_.reset();
            dragging_sel_ = false;
            ReleaseCapture();
            format_selection([st](aegis::CellStyle& cell) { cell = st; }, "서식 붙여넣기");
            return;
        }
        if ((dragging_sel_ || ref_drag_ || filling_) && hit_grid_cell(x, y, released)) {
            if (dragging_sel_) {
                anchor_ = released;
                sync_formula_bar();
            }
            if (ref_drag_) update_reference(released);
            if (filling_ && !inside(handle_, mx, my)) update_fill(released, x, y);
        }
        if (filling_) {
            finish_fill(GetKeyState(VK_CONTROL) < 0 ? aegis::FillMode::Alternate : aegis::FillMode::Automatic);
        }
        if (filling_ || ref_drag_) {
            ReleaseCapture();
            return;
        }
        if (dragging_split_) {
            dragging_split_ = false;
            ReleaseCapture();
            save_settings();
            return;
        }
        if (dragging_rows_ || dragging_cols_) {
            dragging_rows_ = dragging_cols_ = false;
            KillTimer(hwnd_, 71);
            ReleaseCapture();
            sync_formula_bar();
            return;
        }
        if (resizing_row_ >= 0) {
            const uint64_t row = static_cast<uint64_t>(resizing_row_);
            aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
            const uint32_t final_h = sh ? sh->row_height(row) : 25;
            restore_row_preview();
            if (final_h != resize_orig_h_) {
                // Dragging a border of a selected row resizes every selected row, like Excel
                auto [s, e] = selection_bounds();
                std::vector<std::pair<uint64_t, uint32_t>> heights;
                if (full_rows_selected() && row >= s.row && row <= e.row)
                    for (auto r : selected_visible_rows()) heights.emplace_back(r, final_h);
                else
                    heights.emplace_back(row, final_h);
                wb_.resize_rows(active_sheet_, heights);
                dirty_ = true;
                update_title();
                status_msg_ = "행 높이 " + std::to_string(final_h) + "px (" + std::to_string(heights.size()) + "행)";
            }
            ReleaseCapture();
            return;
        }
        if (resizing_col_ >= 0) {
            auto* sh = wb_.get_sheet(active_sheet_);
            if (sh && size_t(resizing_col_) < sh->columns.size()) {
                auto& width = sh->columns[resizing_col_].schema.width_px;
                auto final_width = width;
                width = resize_orig_w_;
                wb_.resize_column(active_sheet_, resizing_col_, final_width);
                if (final_width != resize_orig_w_) {
                    dirty_ = true;
                    update_title();
                }
            }
            resizing_col_ = -1;
            ReleaseCapture();
        }
        if (dragging_chart_ || resizing_chart_) {
            chart_drag_dx_ = mx - chart_drag_start_x_;
            chart_drag_dy_ = my - chart_drag_start_y_;
            finish_chart_drag();
            ReleaseCapture();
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
        if (!commit_pending_edit()) return;
        // Right-click on a chart?
        for (auto it = chart_rects_.rbegin(); it != chart_rects_.rend(); ++it) {
            const D2D1_RECT_F& rc = it->second;
            if (mx >= rc.left && mx <= rc.right && my >= rc.top && my <= rc.bottom) {
                selected_chart_ = static_cast<int>(it->first);
                aegis::ChartSpec cur{};
                {
                    std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                    const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
                    if (sh && it->first < sh->charts.size()) cur = sh->charts[it->first];
                }
                auto chk = [](bool on) -> UINT { return MF_STRING | (on ? MF_CHECKED : 0); };
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_CHART_TITLE, L"차트 제목 바꾸기...");
                AppendMenuW(m, MF_STRING, CMD_CHART_RANGE, L"데이터 범위 변경...");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, chk(cur.show_data_labels), CMD_CHART_TOGGLE_LABELS, L"데이터 레이블(값) 표시");
                AppendMenuW(m, chk(cur.show_legend), CMD_CHART_TOGGLE_LEGEND, L"범례 표시");
                AppendMenuW(m, chk(cur.show_gridlines), CMD_CHART_TOGGLE_GRID, L"눈금선 표시");
                AppendMenuW(m, chk(cur.switch_row_col), CMD_CHART_SWITCH_RC, L"행/열 전환");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, chk(cur.type == aegis::ChartType::Column), CMD_CHART_COLUMN, L"세로 막대형");
                AppendMenuW(m, chk(cur.type == aegis::ChartType::StackedColumn), CMD_CHART_STACKED_COL, L"누적 세로 막대형");
                AppendMenuW(m, chk(cur.type == aegis::ChartType::Bar), CMD_CHART_BAR, L"가로 막대형");
                AppendMenuW(m, chk(cur.type == aegis::ChartType::Line), CMD_CHART_LINE, L"꺾은선형");
                AppendMenuW(m, chk(cur.type == aegis::ChartType::Area), CMD_CHART_AREA, L"영역형");
                AppendMenuW(m, chk(cur.type == aegis::ChartType::Pie), CMD_CHART_PIE, L"원형");
                AppendMenuW(m, chk(cur.type == aegis::ChartType::Doughnut), CMD_CHART_DOUGHNUT, L"도넛형");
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
                AppendMenuW(m, MF_STRING, CMD_SHEET_RENAME, L"이름 바꾸기...\t더블클릭");
                AppendMenuW(m, MF_STRING, CMD_SHEET_DUPLICATE, L"시트 복제");
                AppendMenuW(m, MF_STRING, CMD_SHEET_MOVE_LEFT, L"왼쪽으로 이동");
                AppendMenuW(m, MF_STRING, CMD_SHEET_MOVE_RIGHT, L"오른쪽으로 이동");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_SHEET_DELETE, L"삭제");
                TrackPopupMenu(m, TPM_RIGHTBUTTON, screen_x, screen_y, 0, hwnd_, nullptr);
                DestroyMenu(m);
                return;
            }
        }

        // Right-click on the row header: whole-row menu
        if (mx < 64.0f && my > body_top() && my < grid_rect_.bottom) {
            uint64_t view = 0;
            if (hit_view_row(my, view)) {
                const uint64_t r = view_to_row(view);
                auto [s, e] = selection_bounds();
                if (!full_rows_selected() || r < s.row || r > e.row) {
                    anchor_ = {r, last_col_index()};
                    active_ = {r, 0};
                    sync_formula_bar();
                }
                const auto n = std::to_wstring(selected_visible_rows().size());
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_ROW_INSERT, (L"위에 행 " + n + L"개 삽입").c_str());
                AppendMenuW(m, MF_STRING, CMD_ROW_DELETE, (L"행 " + n + L"개 삭제").c_str());
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_ROW_HEIGHT, L"행 높이...");
                AppendMenuW(m, MF_STRING, CMD_ROW_AUTOFIT, L"행 높이 자동 맞춤");
                AppendMenuW(m, MF_STRING, CMD_ROW_HIDE, L"숨기기");
                AppendMenuW(m, MF_STRING, CMD_ROW_UNHIDE, L"숨기기 취소");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_EDIT_CUT, L"잘라내기\tCtrl+X");
                AppendMenuW(m, MF_STRING, CMD_EDIT_COPY, L"복사\tCtrl+C");
                AppendMenuW(m, MF_STRING, CMD_EDIT_PASTE, L"붙여넣기\tCtrl+V");
                AppendMenuW(m, MF_STRING, CMD_EDIT_CLEAR, L"내용 지우기\tDel");
                TrackPopupMenu(m, TPM_RIGHTBUTTON, screen_x, screen_y, 0, hwnd_, nullptr);
                DestroyMenu(m);
            }
            return;
        }

        // Right-click on column header?
        for (const auto& ch : col_headers_) {
            if (mx >= ch.second.left && mx <= ch.second.right && my >= ch.second.top && my <= ch.second.bottom) {
                auto [s, e] = selection_bounds();
                if (!full_cols_selected() || ch.first < s.col || ch.first > e.col) {
                    anchor_ = {last_row_index(), ch.first};
                    active_ = {0, ch.first};
                    sync_formula_bar();
                }
                auto [s2, e2] = selection_bounds();
                const auto n = std::to_wstring(e2.col - s2.col + 1);
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_COL_SCHEMA, L"열 설정 (이름·형식·단위·암호화)...");
                AppendMenuW(m, MF_STRING, CMD_COL_ADD, L"열 추가...");
                AppendMenuW(m, MF_STRING, CMD_COL_INSERT, (L"왼쪽에 열 " + n + L"개 삽입").c_str());
                AppendMenuW(m, MF_STRING, CMD_COL_DELETE, (L"열 " + n + L"개 삭제").c_str());
                AppendMenuW(m, MF_STRING, CMD_COL_HIDE, L"숨기기");
                AppendMenuW(m, MF_STRING, CMD_COL_UNHIDE, L"숨기기 취소");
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
            AppendMenuW(m, MF_POPUP, reinterpret_cast<UINT_PTR>(build_paste_special_menu()), L"선택하여 붙여넣기");
            AppendMenuW(m, MF_STRING, CMD_EDIT_CLEAR, L"내용 지우기\tDel");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_EDIT_FILL_DOWN, L"아래로 채우기\tCtrl+D");
            AppendMenuW(m, MF_STRING, CMD_EDIT_FILL_RIGHT, L"오른쪽으로 채우기\tCtrl+R");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            {
                auto [s2, e2] = selection_bounds();
                const auto rows = std::to_wstring(selected_visible_rows().size());
                const auto cols = std::to_wstring(e2.col - s2.col + 1);
                AppendMenuW(m, MF_STRING, CMD_ROW_INSERT, (L"위에 행 " + rows + L"개 삽입").c_str());
                AppendMenuW(m, MF_STRING, CMD_ROW_DELETE, (L"행 " + rows + L"개 삭제").c_str());
                AppendMenuW(m, MF_STRING, CMD_COL_INSERT, (L"왼쪽에 열 " + cols + L"개 삽입").c_str());
                AppendMenuW(m, MF_STRING, CMD_COL_DELETE, (L"열 " + cols + L"개 삭제").c_str());
            }
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_FMT_BOLD, L"굵게\tCtrl+B");
            AppendMenuW(m, MF_STRING, CMD_FMT_WRAP, L"텍스트 줄 바꿈");
            AppendMenuW(m, MF_STRING, CMD_FMT_FILL, L"채우기 색...");
            AppendMenuW(m, MF_STRING, CMD_FMT_CLEAR, L"서식 지우기");
            AppendMenuW(m, MF_STRING, CMD_CF_ADD, L"조건부 서식 - 셀 강조 규칙...");
            AppendMenuW(m, MF_STRING, CMD_VALIDATION, L"데이터 유효성 검사 (드롭다운 목록)...");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_NOTE_EDIT, L"메모 추가/편집...");
            AppendMenuW(m, MF_STRING, CMD_NOTE_DELETE, L"메모 삭제");
            AppendMenuW(m, MF_STRING, CMD_LINK_EDIT, L"하이퍼링크...");
            AppendMenuW(m, MF_STRING, CMD_LINK_OPEN, L"링크 열기\tCtrl+클릭");
            AppendMenuW(m, MF_STRING, CMD_LINK_REMOVE, L"링크 제거");
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_STRING, CMD_COL_SCHEMA, L"열 설정 (이름·형식·단위·암호화)...");
            AppendMenuW(m, MF_STRING, CMD_VIEW_TAB_HISTORY, L"셀 변경 기록 보기");
            TrackPopupMenu(m, TPM_RIGHTBUTTON, screen_x, screen_y, 0, hwnd_, nullptr);
            DestroyMenu(m);
        }
    }

    // Runs `work` on a worker thread while a small progress window spins; the main window waits
    // (disabled) and is not repainted, so nothing reads the workbook while the worker changes it.
    // The caller holds the gatekeeper lock if the work needs it: the worker never locks, so a caller
    // that already holds the lock cannot deadlock with it, and MCP requests wait for the job.
    void run_busy(const std::wstring& what, const std::function<void()>& work) {
        if (smoke_test_ || busy_) {
            work();
            return;
        }
        static bool init = false;
        if (!init) {
            INITCOMMONCONTROLSEX icc{sizeof(icc), ICC_PROGRESS_CLASS};
            InitCommonControlsEx(&icc);
            init = true;
        }
        busy_ = true;
        RECT wr{};
        GetWindowRect(hwnd_, &wr);
        const int bw = px(360), bh = px(96);
        HWND box = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, L"STATIC", L"", WS_POPUP | WS_BORDER | WS_VISIBLE,
                                   (wr.left + wr.right - bw) / 2, (wr.top + wr.bottom - bh) / 2, bw, bh, hwnd_, nullptr,
                                   GetModuleHandleW(nullptr), nullptr);
        HWND label = CreateWindowExW(0, L"STATIC", what.c_str(), WS_CHILD | WS_VISIBLE | SS_CENTER, px(12), px(14), bw - px(24), px(22),
                                     box, nullptr, GetModuleHandleW(nullptr), nullptr);
        HWND bar = CreateWindowExW(0, PROGRESS_CLASSW, L"", WS_CHILD | WS_VISIBLE | PBS_MARQUEE, px(24), px(48), bw - px(48), px(18),
                                   box, nullptr, GetModuleHandleW(nullptr), nullptr);
        if (label) SendMessageW(label, WM_SETFONT, reinterpret_cast<WPARAM>(edit_font_), TRUE);
        if (bar) SendMessageW(bar, PBM_SETMARQUEE, TRUE, 30);
        EnableWindow(hwnd_, FALSE);
        std::atomic<bool> finished{false};
        std::exception_ptr failure;
        std::thread worker([&] {
            try {
                work();
            } catch (...) {
                failure = std::current_exception();
            }
            finished = true;
            PostMessageW(hwnd_, WM_NULL, 0, 0); // wake the loop below
        });
        while (!finished) {
            MsgWaitForMultipleObjects(0, nullptr, FALSE, 50, QS_ALLINPUT);
            MSG m{};
            while (PeekMessageW(&m, nullptr, 0, 0, PM_REMOVE)) {
                if (m.message == WM_QUIT) {
                    PostQuitMessage(static_cast<int>(m.wParam));
                    break;
                }
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        worker.join();
        EnableWindow(hwnd_, TRUE);
        if (box) DestroyWindow(box);
        busy_ = false;
        SetForegroundWindow(hwnd_);
        InvalidateRect(hwnd_, nullptr, FALSE);
        if (failure) std::rethrow_exception(failure);
    }

    static std::filesystem::path settings_dir() {
        const wchar_t* base = _wgetenv(L"LOCALAPPDATA");
        std::filesystem::path dir = base && *base ? std::filesystem::path(base) : std::filesystem::temp_directory_path();
        dir /= L"AegisSheet";
        std::error_code ec;
        std::filesystem::create_directories(dir, ec);
        return dir;
    }
    static std::vector<std::string> read_lines(const std::filesystem::path& file) {
        std::vector<std::string> out;
        std::ifstream in(file, std::ios::binary);
        std::string line;
        while (std::getline(in, line)) {
            if (!line.empty() && line.back() == '\r') line.pop_back();
            if (!line.empty()) out.push_back(line);
        }
        return out;
    }
    static void write_lines(const std::filesystem::path& file, const std::vector<std::string>& lines) {
        std::ofstream out(file, std::ios::binary | std::ios::trunc);
        for (const auto& l : lines) out << l << "\n";
    }
    std::vector<std::string> recent_files() const { return read_lines(settings_dir() / L"recent.txt"); }
    void add_recent(const std::string& path) {
        if (smoke_test_ || path.empty()) return;
        {
            // Files in the temp folder (previews, test runs, mail attachments) are not worth listing
            std::error_code ec;
            const std::string tmp = aegis::ascii_lower(aegis::security::fs_path_to_utf8(std::filesystem::temp_directory_path(ec)));
            if (!tmp.empty() && aegis::ascii_lower(path).rfind(tmp, 0) == 0) return;
        }
        auto list = recent_files();
        list.erase(std::remove_if(list.begin(), list.end(), [&](const std::string& p) { return aegis::ascii_lower(p) == aegis::ascii_lower(path); }), list.end());
        list.insert(list.begin(), path);
        if (list.size() > 10) list.resize(10);
        write_lines(settings_dir() / L"recent.txt", list);
    }
    void fill_recent_menu(HMENU menu) {
        while (GetMenuItemCount(menu) > 0) DeleteMenu(menu, 0, MF_BYPOSITION);
        const auto list = recent_files();
        if (list.empty()) {
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, L"(최근 문서 없음)");
            return;
        }
        for (size_t i = 0; i < list.size(); ++i) {
            const std::wstring label = L"&" + std::to_wstring((i + 1) % 10) + L"  " + utf8_to_wide(list[i]);
            AppendMenuW(menu, MF_STRING, CMD_RECENT_BASE + static_cast<UINT>(i), label.c_str());
        }
    }
    void open_recent(size_t index) {
        const auto list = recent_files();
        if (index >= list.size()) return;
        std::error_code ec;
        if (!std::filesystem::exists(std::filesystem::path(utf8_to_wide(list[index])), ec)) {
            MessageBoxW(hwnd_, (L"파일을 찾을 수 없습니다:\n" + utf8_to_wide(list[index])).c_str(), L"최근 문서", MB_ICONWARNING);
            return;
        }
        if (!maybe_prompt_save()) return;
        open_any_path(list[index]);
    }
    void load_settings() {
        for (const auto& l : read_lines(settings_dir() / L"settings.txt")) {
            if (l == "theme=light") light_theme_ = true;
            else if (l == "theme=dark") light_theme_ = false;
            else if (l == "auto_update=off") auto_update_ = false;
            else if (l == "auto_update=on") auto_update_ = true;
            else if (l == "inspector=open") inspector_open_ = true;
            else if (l == "inspector=closed") inspector_open_ = false;
            else if (l.starts_with("inspector_ratio=")) {
                const auto ratio = std::string_view(l).substr(std::string_view("inspector_ratio=").size());
                float value = 0;
                const auto [end, ec] = std::from_chars(ratio.data(), ratio.data() + ratio.size(), value);
                if (ec == std::errc{} && end == ratio.data() + ratio.size() && std::isfinite(value)) {
                    inspector_ratio_ = std::clamp(value, 0.30f, 0.88f);
                }
            }
        }
    }
    void save_settings() {
        if (smoke_test_) return;
        write_lines(settings_dir() / L"settings.txt", {
            light_theme_ ? "theme=light" : "theme=dark",
            auto_update_ ? "auto_update=on" : "auto_update=off",
            inspector_open_ ? "inspector=open" : "inspector=closed",
            "inspector_ratio=" + std::to_string(inspector_ratio_)
        });
    }
    void stop_background_tasks() {
        if (update_state_) {
            std::lock_guard<std::mutex> lk(update_state_->mu);
            update_state_->alive.store(false);
            update_state_->hwnd = nullptr;
        }
        if (hwnd_) KillTimer(hwnd_, 75);
    }
    [[nodiscard]] bool update_banner_visible() const {
        return !update_banner_dismissed_ && pending_update_.has_value() && pending_update_->update_available;
    }
    void toggle_auto_update() {
        auto_update_ = !auto_update_;
        save_settings();
        if (HMENU m = GetMenu(hwnd_)) {
            CheckMenuItem(m, CMD_HELP_AUTO_UPDATE, MF_BYCOMMAND | (auto_update_ ? MF_CHECKED : MF_UNCHECKED));
        }
        status_msg_ = auto_update_ ? "시작 시 자동 업데이트 다운로드가 켜졌습니다"
                                   : "시작 시 자동 업데이트 다운로드가 꺼졌습니다";
    }
    void start_update_check(bool manual) {
        if (smoke_test_) return;
        if (update_checking_) {
            if (manual) status_msg_ = "이미 최신 업데이트를 확인하고 있습니다...";
            return;
        }
        update_checking_ = true;
        if (manual) {
            status_msg_ = "GitHub 릴리스에서 최신 업데이트를 확인하는 중...";
            InvalidateRect(hwnd_, nullptr, FALSE);
        }
        auto state = update_state_;
        const std::filesystem::path dl_dir = settings_dir() / L"updates";
        const std::string cur_ver = AEGIS_VERSION_STRING;
        std::thread([state, cur_ver, dl_dir, manual]() {
            auto outcome = aegis::gui::check_and_download_update(cur_ver, dl_dir, true);
            HWND target = nullptr;
            {
                std::lock_guard<std::mutex> lk(state->mu);
                if (!state->alive.load()) return;
                state->outcome = std::move(outcome);
                state->manual = manual;
                state->has_result = true;
                target = state->hwnd;
            }
            if (target) PostMessageW(target, WM_APP_UPDATE_RESULT, 0, 0);
        }).detach();
    }
    void on_update_result() {
        aegis::gui::UpdateCheckOutcome outcome;
        bool manual = false;
        {
            std::lock_guard<std::mutex> lk(update_state_->mu);
            if (!update_state_->has_result) return;
            outcome = std::move(update_state_->outcome);
            manual = update_state_->manual;
            update_state_->has_result = false;
        }
        update_checking_ = false;

        if (!outcome.ok) {
            if (manual) {
                status_msg_ = "업데이트 확인 실패: " + outcome.error;
                MessageBoxW(hwnd_,
                            utf8_to_wide("최신 업데이트를 확인하지 못했습니다.\n\n사유: " + outcome.error).c_str(),
                            L"AegisSheet 업데이트", MB_ICONWARNING);
            }
            return;
        }
        if (!outcome.update_available) {
            if (manual) {
                status_msg_ = "현재 최신 버전(v" + outcome.current_version + ")을 사용 중입니다";
                MessageBoxW(hwnd_,
                            utf8_to_wide("현재 최신 버전(v" + outcome.current_version + ")을 사용 중입니다.").c_str(),
                            L"AegisSheet 업데이트", MB_ICONINFORMATION);
            }
            return;
        }

        pending_update_ = outcome;
        update_banner_dismissed_ = false;
        if (outcome.downloaded_verified) {
            status_msg_ = "새 버전 " + outcome.latest_version +
                          " 자동 다운로드 및 SHA-256 검증 완료 — 상단 배너에서 바로 설치할 수 있습니다";
            if (manual) {
                std::string prompt = outcome.is_installer
                    ? ("새 버전 " + outcome.latest_version +
                       " 다운로드 및 SHA-256 무결성 검증이 완료되었습니다.\n\n"
                       "지금 AegisSheet를 종료하고 자동으로 업데이트를 설치할까요?")
                    : ("새 버전 " + outcome.latest_version +
                       " (포터블 ZIP) 다운로드 및 SHA-256 무결성 검증이 완료되었습니다.\n\n"
                       "저장 위치: " + wide_to_utf8(outcome.downloaded_path.wstring()) +
                       "\n\n지금 다운로드 폴더를 열까요?");
                if (MessageBoxW(hwnd_, utf8_to_wide(prompt).c_str(), L"AegisSheet 업데이트 준비 완료",
                                MB_YESNO | MB_ICONINFORMATION) == IDYES) {
                    install_pending_update();
                }
            }
        } else {
            status_msg_ = "새 버전 " + outcome.latest_version + " 출시됨 (자동 다운로드 실패: " + outcome.error + ")";
            if (manual) {
                std::string prompt = "새 버전 " + outcome.latest_version +
                                     "이 출시되었지만 자동 다운로드에 실패했습니다.\n\n사유: " + outcome.error +
                                     "\n\nGitHub 릴리스 페이지를 브라우저로 열까요?";
                if (MessageBoxW(hwnd_, utf8_to_wide(prompt).c_str(), L"AegisSheet 업데이트",
                                MB_YESNO | MB_ICONWARNING) == IDYES) {
                    open_pending_update_notes();
                }
            }
        }
    }
    void open_pending_update_notes() {
        if (!pending_update_) return;
        if (!aegis::gui::is_trusted_release_url(pending_update_->html_url)) return;
        ShellExecuteW(hwnd_, L"open", utf8_to_wide(pending_update_->html_url).c_str(),
                      nullptr, nullptr, SW_SHOWNORMAL);
    }
    void install_pending_update() {
        if (!pending_update_) return;
        if (!pending_update_->downloaded_verified) {
            open_pending_update_notes();
            return;
        }
        if (pending_update_->is_installer) {
            if (!maybe_prompt_save()) return;
            std::string err;
            if (!aegis::gui::launch_downloaded_update(*pending_update_, err)) {
                status_msg_ = "업데이트 설치 실행 실패: " + err;
                MessageBoxW(hwnd_,
                            utf8_to_wide("업데이트 설치 프로그램을 실행하지 못했습니다:\n" + err).c_str(),
                            L"AegisSheet 업데이트", MB_ICONERROR);
                return;
            }
            dirty_ = false;
            drop_recovery();
            PostMessageW(hwnd_, WM_CLOSE, 0, 0);
        } else {
            std::string err;
            if (!aegis::gui::launch_downloaded_update(*pending_update_, err)) {
                status_msg_ = "폴더 열기 실패: " + err;
                MessageBoxW(hwnd_,
                            utf8_to_wide("다운로드 폴더를 열지 못했습니다:\n" + err).c_str(),
                            L"AegisSheet 업데이트", MB_ICONERROR);
                return;
            }
            status_msg_ = "다운로드된 포터블 업데이트 폴더를 열었습니다";
        }
    }
    void apply_window_theme() {
        if (!hwnd_) return;
        HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
        if (!dwm) return;
        using DwmSetWindowAttributeFn = HRESULT(WINAPI*)(HWND, DWORD, LPCVOID, DWORD);
        auto fn = reinterpret_cast<DwmSetWindowAttributeFn>(GetProcAddress(dwm, "DwmSetWindowAttribute"));
        if (fn) {
            const BOOL dark = light_theme_ ? FALSE : TRUE;
            // DWMWA_USE_IMMERSIVE_DARK_MODE = 20 (Win11 / Win10 20H1+), fallback 19 (Win10 1903-1909)
            if (FAILED(fn(hwnd_, 20, &dark, sizeof(dark)))) {
                fn(hwnd_, 19, &dark, sizeof(dark));
            }
        }
        FreeLibrary(dwm);
    }
    void toggle_theme() {
        light_theme_ = !light_theme_;
        save_settings();
        apply_window_theme();
        discard_device_resources(); // brushes are rebuilt with the new palette on the next paint
        refresh_edit_brush();
        status_msg_ = light_theme_ ? "밝은 테마로 바꿨습니다" : "어두운 테마로 바꿨습니다";
    }

    // Autosave: every few minutes an unsaved workbook is copied to the recovery folder; a normal
    // save or exit deletes the copy, so a copy left behind means the app did not close normally.
    std::filesystem::path recovery_dir() const { return settings_dir() / L"recovery"; }
    void autosave_tick() {
        if (smoke_test_ || busy_ || !dirty_) return;
        std::error_code ec;
        std::filesystem::create_directories(recovery_dir(), ec);
        const auto base = recovery_dir() / (L"recovery-" + std::to_wstring(GetCurrentProcessId()));
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        uint64_t cells = 0;
        for (const auto& n : wb_.sheet_names())
            if (const aegis::Sheet* one = wb_.get_sheet(n)) cells += one->cell_count();
        if (cells > 2'000'000) return; // too large to copy without a noticeable pause
        if (aegis::mcp::save_aegis_file(wb_, keystore_, aegis::security::fs_path_to_utf8(base.wstring() + L".aegis"), err, nullptr, &wasm_)) {
            write_lines(base.wstring() + L".txt", {current_file_path_});
            recovery_path_ = aegis::security::fs_path_to_utf8(base.wstring() + L".aegis");
        }
    }
    void drop_recovery() {
        if (recovery_path_.empty()) return;
        std::error_code ec;
        const std::filesystem::path p(utf8_to_wide(recovery_path_));
        std::filesystem::remove(p, ec);
        std::filesystem::path side = p;
        side.replace_extension(L".txt");
        std::filesystem::remove(side, ec);
        recovery_path_.clear();
    }
    // At start-up: copies left by a window that is no longer running can be reopened
    void offer_recovery() {
        if (smoke_test_) return;
        std::error_code ec;
        for (const auto& e : std::filesystem::directory_iterator(recovery_dir(), ec)) {
            if (e.path().extension() != L".aegis") continue;
            const std::wstring stem = e.path().stem().wstring();
            const DWORD pid = static_cast<DWORD>(std::wcstoul(stem.substr(stem.find(L'-') + 1).c_str(), nullptr, 10));
            if (pid == GetCurrentProcessId()) continue;
            if (HANDLE h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid)) {
                DWORD code = 0;
                const bool alive = GetExitCodeProcess(h, &code) && code == STILL_ACTIVE;
                CloseHandle(h);
                if (alive) continue; // another window's own copy
            }
            std::filesystem::path side = e.path();
            side.replace_extension(L".txt");
            const auto orig = read_lines(side);
            const std::wstring q = L"정상적으로 종료되지 않은 문서의 자동 저장 사본이 있습니다.\n\n원래 파일: " +
                                   (orig.empty() ? std::wstring(L"(저장하지 않은 새 문서)") : utf8_to_wide(orig.front())) +
                                   L"\n\n복구해서 열까요? (아니요를 누르면 사본을 삭제합니다)";
            const int answer = MessageBoxW(hwnd_, q.c_str(), L"문서 복구", MB_YESNOCANCEL | MB_ICONQUESTION);
            if (answer == IDCANCEL) continue;
            if (answer == IDYES && open_aegis_path(aegis::security::fs_path_to_utf8(e.path()))) {
                current_file_path_ = orig.empty() ? std::string() : orig.front(); // save goes back to the original
                dirty_ = true;
                update_title();
                status_msg_ = "자동 저장 사본에서 복구했습니다. 저장하면 원래 파일에 씁니다.";
            }
            std::filesystem::remove(e.path(), ec);
            std::filesystem::remove(side, ec);
            if (answer == IDYES) break;
        }
    }

    // Common English messages from the engine, in Korean for the status bar
    static std::string localize_status(std::string msg) {
        static const std::pair<const char*, const char*> kText[] = {
            {"Sheet not found: ", "시트를 찾을 수 없습니다: "},
            {"Formula compile error: ", "수식 오류: "},
            {"Unknown name: ", "알 수 없는 이름: "},
            {"Unknown function: ", "알 수 없는 함수: "},
            {"Column index exceeds limit", "열 번호가 한도를 넘었습니다"},
            {"Edit the top-left cell of the merged range", "병합된 범위는 왼쪽 위 셀에서 편집하세요"},
            {"Edit the pivot source and refresh the table", "피벗 원본을 편집한 뒤 새로 고치세요"},
            {"Formulas are not allowed inside encrypted columns", "암호화된 열에는 수식을 넣을 수 없습니다"},
            {"is encrypted and locked", "열은 암호화되어 잠겨 있습니다"},
            {"Unmerge the sort range first", "정렬할 범위의 셀 병합을 먼저 해제하세요"},
            {"Cannot sort by a locked encrypted column", "잠긴 암호화 열로는 정렬할 수 없습니다"},
            {"Turn on the filter first", "먼저 필터를 켜세요"},
            {"Column is outside the filter range", "필터 범위 밖의 열입니다"},
            {"Expected ')' in function call", "함수 호출에 ')'가 없습니다"},
            {"Unexpected trailing tokens in formula", "수식 끝에 해석할 수 없는 부분이 있습니다"},
            {"Empty formula", "수식이 비어 있습니다"},
            {"expects ", "의 인수 개수가 맞지 않습니다: 필요 "},
            {"Incorrect passphrase for existing key", "기존 키의 암호가 올바르지 않습니다"},
            {"No column '", "다음 열이 없습니다: '"},
        };
        for (const auto& [en, ko] : kText)
            for (size_t at = msg.find(en); at != std::string::npos; at = msg.find(en, at + std::strlen(ko)))
                msg.replace(at, std::strlen(en), ko);
        return msg;
    }

    void set_zoom(float z) {
        z = std::clamp(std::round(z * 10.0f) / 10.0f, 0.5f, 2.0f);
        if (z == zoom_) return;
        zoom_ = z;
        for (auto& [_, f] : fmt_cache_) safe_release(f); // fonts are built at the zoomed size
        fmt_cache_.clear();
        status_msg_ = "확대/축소 " + std::to_string(static_cast<int>(std::lround(zoom_ * 100))) + "%";
        if (inline_) inline_layout();
    }

    void on_wheel(int delta, float mx = -1.0f) {
        if (GetKeyState(VK_CONTROL) < 0) { // Ctrl+wheel zooms the grid
            set_zoom(zoom_ + (delta > 0 ? 0.1f : -0.1f));
            return;
        }
        if (inspector_open_ && mx >= split_x_) { // the wheel scrolls the panel it is over
            insp_scroll_ = std::clamp(insp_scroll_ + (delta > 0 ? -60.0f : 60.0f), 0.0f, 20000.0f);
            return;
        }
        if (GetKeyState(VK_SHIFT) < 0) {
            auto* sh=wb_.get_sheet(active_sheet_);
            auto cols=sh ? std::max<size_t>(12,sh->columns.size()) : 12;
            auto limit=cols>last_vis_cols_ ? cols-last_vis_cols_ : 0;
            scroll_col_=uint32_t(std::clamp<int64_t>(int64_t(scroll_col_)+(delta>0?-1:1),0,limit));
            return;
        }
        int step = (delta > 0) ? -5 : 5;
        if (step < 0 && scroll_row_ < static_cast<uint64_t>(-step)) scroll_row_ = 0;
        else scroll_row_ = static_cast<uint64_t>(static_cast<int64_t>(scroll_row_) + step);
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        refresh_filter_view();
        uint64_t max_r = view_total();
        scroll_row_ = std::min(scroll_row_,max_r>last_vis_rows_ ? max_r-last_vis_rows_ : 0);
    }

    void on_key_down(WPARAM vk) {
        bool ctrl = (GetKeyState(VK_CONTROL) < 0);
        bool shift = (GetKeyState(VK_SHIFT) < 0);
        if (vk == VK_ESCAPE && painter_) {
            painter_.reset();
            status_msg_ = "서식 복사를 취소했습니다";
            return;
        }
        if (!ctrl && (vk == VK_UP || vk == VK_DOWN || vk == VK_LEFT || vk == VK_RIGHT)) extra_sel_.clear();
        // Keys that reach the grid while the editor mirrors an IME entry belong to that entry
        if (ime_mirror_ && formula_edit_) {
            const bool composing_key = (vk == VK_PROCESSKEY);
            const WPARAM real = composing_key ? ImmGetVirtualKey(hwnd_) : vk;
            if (real == VK_RETURN || real == VK_TAB || real == VK_ESCAPE || !composing_key) {
                ime_active_ = false;
                ime_handoff();
                SendMessageW(formula_edit_, WM_KEYDOWN, real, 0); // commit / move / cancel / edit
            }
            return; // a key the IME is composing never moves the selection
        }

        if (ctrl) {
            if (vk == 'N') { new_blank_workbook(); return; }
            if (vk == 'O') { open_aegis_interactive(); return; }
            if (vk == 'S') { if (shift) save_as_interactive(); else save_current(); return; }
            if (vk == 'Z') { do_undo(); return; }
            if (vk == 'Y') { do_redo(); return; }
            if (vk == 'C') { copy_selection(); return; }
            if (vk == 'X') { cut_selection(); return; }
            if (vk == 'V') { paste_clipboard(shift); return; }
            if (vk == 'H') { find_dialog(true); return; }
            if (vk == 'F') { find_dialog(); return; }
            if (vk == 'G') { goto_dialog(); return; }
            if (vk == VK_F3) { name_manager_dialog(); return; }
            if (vk == 'D' && shift) { toggle_xray(); return; }
            if (vk == 'D') { fill_selection(true); return; }
            if (vk == 'R') { fill_selection(false); return; }
            if (vk == 'B') { on_command(CMD_FMT_BOLD); return; }
            if (vk == 'I') { on_command(CMD_FMT_ITALIC); return; }
            if (vk == 'U') { on_command(CMD_FMT_UNDERLINE); return; }
            if (vk == 'L' && shift) { on_command(CMD_FILTER_TOGGLE); return; }
            if (shift && vk == VK_OEM_PERIOD) { on_command(CMD_FONT_GROW); return; }  // Ctrl+Shift+>
            if (shift && vk == VK_OEM_COMMA) { on_command(CMD_FONT_SHRINK); return; } // Ctrl+Shift+<
            if (vk==VK_UP || vk==VK_DOWN || vk==VK_LEFT || vk==VK_RIGHT) {
                jump((vk==VK_DOWN)-(vk==VK_UP),(vk==VK_RIGHT)-(vk==VK_LEFT),shift); return;
            }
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
            if (vk == VK_HOME) { // Ctrl+Home: A1; Ctrl+Shift+Home: select from the active cell to A1
                if (shift) anchor_ = {0, 0};
                else anchor_ = active_ = {0, 0};
                scroll_row_ = 0;
                scroll_col_ = 0;
                sync_formula_bar();
                return;
            }
            if (vk == VK_END) { // Ctrl+End: the last used row and column, as in Excel (Shift extends)
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                const auto* sh = wb_.get_sheet(active_sheet_);
                uint64_t mr = (sh && sh->max_row > 0) ? sh->max_row - 1 : 0;
                uint32_t mc = 0;
                if (sh)
                    for (size_t c = sh->columns.size(); c-- > 0;)
                        if (!sh->columns[c].occupied_rows().empty()) {
                            mc = static_cast<uint32_t>(c);
                            break;
                        }
                if (shift) anchor_ = {mr, mc};
                else anchor_ = active_ = {mr, mc};
                move_selection(0, 0, shift);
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
            if (shift) anchor_ = {anchor_.row, 0};
            else anchor_ = active_ = {active_.row, 0};
            scroll_col_ = 0;
            sync_formula_bar();
            return;
        }
        if (vk == VK_END) {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            const auto* sh = wb_.get_sheet(active_sheet_);
            uint64_t mr = (sh && sh->max_row > 0) ? sh->max_row - 1 : 0;
            if (shift) anchor_ = {mr, anchor_.col};
            else anchor_ = active_ = {mr, active_.col};
            move_selection(0, 0, shift);
            return;
        }
        if (vk == VK_F2 || vk == VK_RETURN) {
            if (formula_edit_) {
                start_inline();
                int len = GetWindowTextLengthW(formula_edit_);
                SendMessageW(formula_edit_, EM_SETSEL, len, len);
            }
            return;
        }
    }

    // ---- IME (Korean/Japanese/Chinese) typed straight onto a selected cell ----
    // While the grid window has the focus it keeps every composition and the in-cell editor only
    // mirrors it. The Korean IME ends one composition and starts the next inside the same key
    // stroke (typing "ㄱ" after "한" commits 한 and opens a new composition for ㄱ), so moving the
    // focus to the editor when a composition ends would cancel the next syllable ("한글" became
    // "한ㅡㄹ"). The focus moves only once the IME is idle: from a posted message, or right away
    // when Enter/Tab/Esc or any other non-IME key arrives.
    static constexpr UINT kImeHandoffMsg = WM_APP + 77;
    bool ime_mirror_ = false;  // the editor shows text composed on the grid window
    bool ime_active_ = false;  // a composition is in progress
    bool ime_had_editor_ = false;
    std::wstring ime_base_, ime_committed_;

    [[nodiscard]] bool ime_enabled() const noexcept { return formula_edit_ != nullptr; }
    static std::wstring ime_string(HIMC imc, DWORD kind) {
        const LONG bytes = ImmGetCompositionStringW(imc, kind, nullptr, 0);
        if (bytes <= 0) return {};
        std::wstring s(static_cast<size_t>(bytes) / sizeof(wchar_t), L'\0');
        ImmGetCompositionStringW(imc, kind, s.data(), static_cast<DWORD>(bytes));
        return s;
    }
    [[nodiscard]] std::wstring editor_wide_text() const {
        const int len = GetWindowTextLengthW(formula_edit_);
        std::wstring t(static_cast<size_t>(len) + 1, L'\0');
        GetWindowTextW(formula_edit_, t.data(), len + 1);
        t.resize(static_cast<size_t>(len));
        return t;
    }
    void ime_start() {
        if (!formula_edit_ || ime_active_) return;
        ime_active_ = true;
        ime_committed_.clear();
        if (ime_mirror_) {
            ime_base_ = editor_wide_text(); // the next syllable of the same entry
        } else {
            ime_had_editor_ = inline_;
            ime_mirror_ = true;
            if (inline_) {
                ime_base_ = editor_wide_text();
            } else {
                ime_base_.clear(); // typing over a cell replaces its content, like Excel
                inline_ = true;
                direct_type_edit_ = true;
                inline_layout();
            }
        }
        SetWindowTextW(formula_edit_, ime_base_.c_str());
    }
    void ime_update(HWND hwnd, LPARAM flags) {
        if (!formula_edit_) return;
        if (!ime_active_) ime_start();
        HIMC imc = ImmGetContext(hwnd);
        if (!imc) return;
        if (flags & GCS_RESULTSTR) ime_committed_ += ime_string(imc, GCS_RESULTSTR);
        const std::wstring comp = (flags & GCS_COMPSTR) ? ime_string(imc, GCS_COMPSTR) : std::wstring();
        ImmReleaseContext(hwnd, imc);
        const std::wstring text = ime_base_ + ime_committed_ + comp;
        SetWindowTextW(formula_edit_, text.c_str());
        editing_changed_ = true;
        const int end = static_cast<int>(text.size());
        SendMessageW(formula_edit_, EM_SETSEL, end - static_cast<int>(comp.size()), end); // composing syllable
        if (inline_) inline_layout();
    }
    void ime_end() {
        if (!ime_active_ || !formula_edit_) return;
        ime_active_ = false;
        const std::wstring text = ime_base_ + ime_committed_;
        SetWindowTextW(formula_edit_, text.c_str());
        const int end = static_cast<int>(text.size());
        SendMessageW(formula_edit_, EM_SETSEL, end, end);
        if (text.empty() && !ime_had_editor_) { // composition cancelled before anything was typed
            ime_mirror_ = false;
            finish_editor();
            sync_formula_bar();
            return;
        }
        editing_changed_ = true;
        if (inline_) inline_layout();
        PostMessageW(hwnd_, kImeHandoffMsg, 0, 0);
    }
    // Gives the keyboard to the editor once no composition is running on the grid window
    void ime_handoff() {
        if (!ime_mirror_ || ime_active_ || !formula_edit_) return;
        ime_mirror_ = false;
        SetFocus(formula_edit_);
        const int end = GetWindowTextLengthW(formula_edit_);
        SendMessageW(formula_edit_, EM_SETSEL, end, end);
    }

    void on_char(wchar_t ch) {
        if (ch < 32 || (GetKeyState(VK_CONTROL) < 0)) return;
        if (formula_edit_ && inline_) { // the editor is open but the grid still had focus: keep typing in it
            ime_active_ = false;
            ime_handoff();
            SetFocus(formula_edit_);
            editing_changed_ = true;
            SendMessageW(formula_edit_, WM_CHAR, ch, 0);
            inline_layout();
            return;
        }
        if (formula_edit_) {
            std::wstring s(1, ch);
            start_inline();
            direct_type_edit_ = true;
            // Win32 ES_MULTILINE suppresses EN_CHANGE on SetWindowTextW, so mark dirty explicitly!
            SetWindowTextW(formula_edit_, s.c_str());
            SendMessageW(formula_edit_, EM_SETSEL, 1, 1);
            editing_changed_ = true;
            inline_layout();
            update_matches();
        }
    }

    void on_command(int id) {
        if (id != CMD_FILE_EXIT && id != CMD_THEME_TOGGLE && id != CMD_FILE_SAVE && id != CMD_FILE_NEW &&
            id != CMD_FILE_OPEN) {
            if (!commit_pending_edit()) return;
        }
        if (id >= CMD_RECENT_BASE && id < CMD_RECENT_BASE + 10) {
            open_recent(static_cast<size_t>(id - CMD_RECENT_BASE));
            return;
        }
        if (id >= CMD_TB_BASE && id < CMD_TB_BASE + 200) {
            dispatch_hit(id - CMD_TB_BASE);
            return;
        }
        if (id >= CMD_FONT_FACE_BASE && id < CMD_FONT_FACE_BASE + 100) {
            const size_t i = static_cast<size_t>(id - CMD_FONT_FACE_BASE);
            if (i < font_menu_items_.size()) apply_font_face(font_menu_items_[i].face);
            return;
        }
        if (id >= CMD_FONT_SIZE_BASE && id < CMD_FONT_SIZE_BASE + static_cast<int>(std::size(kFontSizes))) {
            apply_font_size(kFontSizes[id - CMD_FONT_SIZE_BASE] * 10);
            return;
        }
        if (id == CMD_THEME_TOGGLE) {
            toggle_theme();
            return;
        }
        switch (id) {
            case CMD_MACRO_RECORD:
            case CMD_MACRO_RUN:
                cell_macro_dialog(id == CMD_MACRO_RECORD);
                break;
            case CMD_PIVOT_CREATE:
                create_pivot_dialog();
                break;
            case CMD_PIVOT_REFRESH: {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                auto* sh = wb_.get_sheet(active_sheet_);
                if (!sh) break;
                auto it = std::find_if(sh->pivots.begin(), sh->pivots.end(), [&](const auto& p) { return p.output.contains(active_); });
                if (it == sh->pivots.end()) {
                    status_msg_ = "새로 고칠 피벗 테이블의 셀을 선택하세요.";
                    break;
                }
                std::string err;
                if (wb_.refresh_pivot(active_sheet_, it - sh->pivots.begin(), err)) {
                    dirty_ = true;
                    sync_formula_bar();
                    update_title();
                    status_msg_ = "피벗 테이블을 새로 고쳤습니다.";
                } else
                    status_msg_ = err;
                break;
            }
            case CMD_VBA_EXCEL: {
                // Opening Excel is an explicit user action. Excel owns macro permissions and execution.
                auto path = aegis::gui::save_file_dialog(hwnd_, L"Excel에서 VBA 편집·실행할 복사본 저장",
                                                         L"Excel 매크로 통합 문서 (*.xlsm)\0*.xlsm\0", L"xlsm");
                if (path && has_ext(*path, ".xlsm") && export_xlsx_to(*path, false)) {
                    auto full = std::filesystem::absolute(utf8_to_wide(*path)).wstring();
                    auto arg = L"\"" + full + L"\"";
                    if (reinterpret_cast<INT_PTR>(ShellExecuteW(hwnd_, L"open", L"excel.exe", arg.c_str(), nullptr, SW_SHOWNORMAL)) <= 32)
                        status_msg_ = "복사본을 저장했습니다. Excel에서 열어 Alt+F8로 매크로를 실행할 수 있습니다.";
                }
                break;
            }
            case CMD_FILE_NEW: new_blank_workbook(); break;
            case CMD_FILE_OPEN: open_aegis_interactive(); break;
            case CMD_FILE_IMPORT_XLSX: import_xlsx_sheets_interactive(); break;
            case CMD_FILE_EXPORT_XLSX: export_xlsx_interactive(); break;
            case CMD_FILE_SAVE: save_current(); break;
            case CMD_FILE_SAVE_AS: save_as_interactive(); break;
            case CMD_FILE_IMPORT_CSV: import_csv_interactive(); break;
            case CMD_FILE_IMPORT_JSONL: import_jsonl_interactive(); break;
            case CMD_FILE_EXPORT_CSV: export_csv_interactive(); break;
            case CMD_FILE_LOAD_WASM: load_wasm_interactive(); break;
            case CMD_FILE_WASM_MANAGER: manage_wasm_udfs_interactive(); break;
            case CMD_DATA_SQL_REFRESH: refresh_sql_views_interactive(); break;
            case CMD_SCENARIO_CREATE: create_scenario_branch_interactive(); break;
            case CMD_SCENARIO_CHECKOUT: checkout_scenario_branch_interactive(); break;
            case CMD_SCENARIO_MERGE: merge_scenario_branch_interactive(); break;
            case CMD_SCENARIO_DELETE: delete_scenario_branch_interactive(); break;
            case CMD_NAME_MANAGER: name_manager_dialog(); break;
            case CMD_NAME_DEFINE: {
                auto [ns, ne] = selection_bounds();
                define_name_dialog("", "=" + sheet_prefix(active_sheet_) + "$" + absolute_part(ns) + (ns == ne ? "" : ":$" + absolute_part(ne)), "");
                break;
            }
            case CMD_KEY_CHANGE: change_column_key_dialog(); break;
            case CMD_FILE_EXIT: PostMessageW(hwnd_, WM_CLOSE, 0, 0); break;

            case CMD_EDIT_UNDO: do_undo(); break;
            case CMD_EDIT_REDO: do_redo(); break;
            case CMD_EDIT_CUT: cut_selection(); break;
            case CMD_EDIT_COPY: copy_selection(); break;
            case CMD_EDIT_PASTE: paste_clipboard(); break;
            case CMD_EDIT_CLEAR: clear_selection(); break;
            case CMD_EDIT_REPLACE: find_dialog(true); break;
            case CMD_EDIT_FIND: find_dialog(); break;
            case CMD_EDIT_GOTO: goto_dialog(); break;
            case CMD_FORMAT_FONT: {
                const auto* st = wb_.cell_style(active_sheet_, active_);
                LOGFONTW lf{};
                const auto family = st && !st->font_name.empty() ? utf8_to_wide(st->font_name) : L"Malgun Gothic";
                wcsncpy_s(lf.lfFaceName, family.c_str(), _TRUNCATE);
                lf.lfWeight = st && st->bold ? FW_BOLD : FW_NORMAL;
                lf.lfItalic = st && st->italic;
                lf.lfCharSet = DEFAULT_CHARSET;
                lf.lfHeight = -MulDiv(st && st->font_tenths ? st->font_tenths : 90, GetDpiForWindow(hwnd_), 720);
                CHOOSEFONTW cf{};
                cf.lStructSize = sizeof(cf);
                cf.hwndOwner = hwnd_;
                cf.lpLogFont = &lf;
                cf.Flags = CF_SCREENFONTS | CF_INITTOLOGFONTSTRUCT | CF_FORCEFONTEXIST | CF_LIMITSIZE;
                cf.nSizeMin = 1;
                cf.nSizeMax = 409;
                if (ChooseFontW(&cf)) {
                    apply_font([&](aegis::CellStyle& cell) {
                        cell.bold = lf.lfWeight >= FW_BOLD;
                        cell.italic = lf.lfItalic != 0;
                        cell.font_name = wide_to_utf8(lf.lfFaceName);
                        cell.font_tenths = cf.iPointSize;
                    }, "글꼴 및 크기 적용");
                }
                break;
            }
            case CMD_FONT_GROW: step_font_size(1); break;
            case CMD_FONT_SHRINK: step_font_size(-1); break;
            case CMD_FONT_SIZE_CUSTOM: {
                const aegis::CellStyle* st = wb_.cell_style(active_sheet_, active_);
                auto t = aegis::gui::prompt_text_dialog(hwnd_, L"글꼴 크기", L"글꼴 크기 (pt, 1~409):",
                                                        wide_to_utf8(font_size_label(st ? st->font_tenths : 0)), false);
                if (!t) break;
                char* end = nullptr;
                const std::string txt = std::string(aegis::trim_sv(*t));
                const double pt = std::strtod(txt.c_str(), &end);
                if (txt.empty() || end != txt.c_str() + txt.size() || !(pt >= 1.0 && pt <= 409.0)) {
                    status_msg_ = "글꼴 크기는 1에서 409 사이 숫자로 입력하세요";
                    break;
                }
                apply_font_size(static_cast<int>(std::lround(pt * 2.0)) * 5); // to the nearest half point
                break;
            }
            case CMD_FMT_BOLD: toggle_font_flag(0); break;
            case CMD_FMT_ITALIC: toggle_font_flag(1); break;
            case CMD_FMT_UNDERLINE: toggle_font_flag(2); break;
            case CMD_FMT_FONT_COLOR: pick_color(true); break;
            case CMD_FMT_FILL: pick_color(false); break;
            case CMD_FMT_CLEAR: clear_formats(); break;
            case CMD_FMT_PAINTER: {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                if (painter_) {
                    painter_.reset();
                    status_msg_ = "서식 복사를 취소했습니다";
                } else {
                    const aegis::CellStyle* cur = wb_.cell_style(active_sheet_, active_);
                    painter_ = cur ? *cur : aegis::CellStyle{};
                    status_msg_ = active_.to_a1() + "의 서식을 복사했습니다. 붙일 셀을 선택하세요 (Esc 취소)";
                }
                break;
            }
            case CMD_BORDER_ALL: case CMD_BORDER_OUTSIDE: case CMD_BORDER_TOP: case CMD_BORDER_BOTTOM:
            case CMD_BORDER_LEFT: case CMD_BORDER_RIGHT: case CMD_BORDER_NONE: apply_borders(id); break;
            case CMD_NOTE_EDIT: edit_note_dialog(); break;
            case CMD_NOTE_DELETE: {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                std::string err;
                if (wb_.set_note(active_sheet_, active_, "", err)) { dirty_ = true; update_title(); status_msg_ = "메모를 삭제했습니다"; }
                break;
            }
            case CMD_LINK_EDIT: edit_link_dialog(); break;
            case CMD_LINK_OPEN: open_link(active_); break;
            case CMD_LINK_REMOVE: {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                std::string err;
                if (wb_.set_link(active_sheet_, active_, "", err)) { dirty_ = true; update_title(); status_msg_ = "링크를 제거했습니다"; }
                break;
            }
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
            case CMD_CF_FORMULA:
            case CMD_CF_BAR:
            case CMD_CF_SCALE:
            case CMD_CF_SCALE3:
            case CMD_CF_ADD:
                add_conditional_format(id);
                break;
            case CMD_MERGE:
            case CMD_UNMERGE: {
                auto [s, e] = selection_bounds();
                std::string err;
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                if (wb_.merge_cells(active_sheet_, {s, e}, id == CMD_UNMERGE, err)) {
                    active_ = anchor_ = s;
                    dirty_ = true;
                    sync_formula_bar();
                    update_title();
                } else
                    status_msg_ = err;
                break;
            }
            case CMD_BORDER_COLOR: {
                if (auto color = choose_color(0x638EC6))
                    format_selection(
                        [&](aegis::CellStyle& st) {
                            if (!st.borders) st.borders = 15;
                            for (auto& pen : st.pens)
                                pen.rgb = *color;
                        },
                        "테두리 색");
                break;
            }
            case CMD_BORDERS:
            case CMD_BORDER_CLEAR:
                format_selection(
                    [id](aegis::CellStyle& st) {
                        st.borders = id == CMD_BORDERS ? 15 : 0;
                        st.pens = {};
                    },
                    "테두리 변경");
                break;
            case CMD_CF_CLEAR_SEL: clear_conditional_formats(false); break;
            case CMD_CF_CLEAR_ALL: clear_conditional_formats(true); break;
            case CMD_FILTER_TOGGLE: toggle_filter(); break;
            case CMD_FILTER_COLUMN: filter_column_dialog(active_.col); break;
            case CMD_FILTER_CLEAR_CRITERIA: clear_filter_criteria(); break;
            case CMD_CHART_COLUMN: chart_command(aegis::ChartType::Column); break;
            case CMD_CHART_STACKED_COL: chart_command(aegis::ChartType::StackedColumn); break;
            case CMD_CHART_BAR: chart_command(aegis::ChartType::Bar); break;
            case CMD_CHART_LINE: chart_command(aegis::ChartType::Line); break;
            case CMD_CHART_AREA: chart_command(aegis::ChartType::Area); break;
            case CMD_CHART_PIE: chart_command(aegis::ChartType::Pie); break;
            case CMD_CHART_DOUGHNUT: chart_command(aegis::ChartType::Doughnut); break;
            case CMD_CHART_DELETE: delete_selected_chart(); break;
            case CMD_CHART_TITLE: retitle_chart(); break;
            case CMD_CHART_RANGE: edit_chart_range(); break;
            case CMD_CHART_TOGGLE_LABELS: toggle_chart_option(0); break;
            case CMD_CHART_TOGGLE_LEGEND: toggle_chart_option(1); break;
            case CMD_CHART_TOGGLE_GRID: toggle_chart_option(2); break;
            case CMD_CHART_SWITCH_RC: toggle_chart_option(3); break;
            case CMD_COL_INSERT: insert_column_left(); break;
            case CMD_COL_DELETE: delete_current_column(); break;
            case CMD_FMT_WRAP: toggle_wrap(); break;
            case CMD_ROW_HEIGHT: row_height_dialog(); break;
            case CMD_ROW_AUTOFIT: autofit_rows(selected_visible_rows()); break;
            case CMD_VALIDATION: validation_dialog(); break;
            case CMD_VALIDATION_CLEAR: {
                auto [s, e] = selection_bounds();
                std::string err;
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                if (wb_.clear_validations(active_sheet_, s, e, err)) {
                    dirty_ = true;
                    update_title();
                    status_msg_ = "선택 영역의 데이터 유효성 검사를 지웠습니다";
                }
                break;
            }
            case CMD_PASTE_ALL: paste_with(PasteMode::All); break;
            case CMD_PASTE_VALUES: paste_with(PasteMode::Values); break;
            case CMD_PASTE_FORMULAS: paste_with(PasteMode::Formulas); break;
            case CMD_PASTE_FORMATS: paste_with(PasteMode::Formats); break;
            case CMD_PASTE_TRANSPOSE: paste_with(PasteMode::Transpose); break;
            case CMD_EDIT_FILL_DOWN: fill_selection(true); break;
            case CMD_EDIT_FILL_RIGHT: fill_selection(false); break;
            case CMD_EDIT_SELECT_ALL: select_all(); break;
            case CMD_HELP_FUNCTIONS: show_function_list(); break;
            case CMD_HELP_SHORTCUTS: show_shortcuts(); break;
            case CMD_HELP_CHECK_UPDATE: start_update_check(true); break;
            case CMD_HELP_AUTO_UPDATE: toggle_auto_update(); break;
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
                status_msg_ = (gk_.verify_audit_integrity() && wb_.versioning().verify_commit_chain())
                    ? "감사 로그 & 커밋 SHA-256 체인 검증 완료"
                    : "경고: 감사 로그 또는 커밋 체인 변조가 감지되었습니다!";
                break;
            case CMD_SEC_SCAN_PII:
                scan_pii_for_sheet(active_sheet_, nullptr, true);
                break;
            case CMD_SEC_EXPORT_AUDIT:
                export_audit_interactive();
                break;

            case CMD_AI_TOGGLE_PIPE: toggle_pipe_server(); break;
            case CMD_AI_COPY_MCP_CFG: copy_mcp_config_json(); break;
            case CMD_AI_AUTO: {
                bool enabled = !gk_.auto_apply();
                gk_.set_auto_apply(enabled);
                CheckMenuItem(GetMenu(hwnd_), CMD_AI_AUTO, MF_BYCOMMAND | (enabled ? MF_CHECKED : MF_UNCHECKED));
                status_msg_ = enabled ? "이 세션의 새 AI 제안을 자동 적용합니다" : "새 AI 제안에 사용자 승인이 필요합니다";
                break;
            }
            case CMD_AI_REVIEW: dispatch_hit(HIT_REVIEW_DIFF); break;
            case CMD_AI_APPROVE: dispatch_hit(HIT_APPROVE_DIFF); break;
            case CMD_AI_REJECT: dispatch_hit(HIT_REJECT_DIFF); break;

            case CMD_FREEZE_TOP: case CMD_FREEZE_CELL: case CMD_UNFREEZE: case CMD_FREEZE_FIRST_COL: freeze_at(id); break;
            case CMD_ZOOM_IN: set_zoom(zoom_ + 0.1f); break;
            case CMD_ZOOM_OUT: set_zoom(zoom_ - 0.1f); break;
            case CMD_ZOOM_RESET: set_zoom(1.0f); break;
            case CMD_SHEET_DUPLICATE: {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                std::string err, made;
                if (wb_.duplicate_sheet(active_sheet_, err, &made)) {
                    active_sheet_ = made;
                    anchor_ = active_ = {0, 0};
                    scroll_row_ = 0;
                    scroll_col_ = 0;
                    dirty_ = true;
                    sync_formula_bar();
                    update_title();
                    status_msg_ = "시트를 복제했습니다: " + made;
                } else {
                    status_msg_ = "시트를 복제하지 못했습니다: " + err;
                }
                break;
            }
            case CMD_SHEET_MOVE_LEFT:
            case CMD_SHEET_MOVE_RIGHT: {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                const auto names = wb_.sheet_names();
                const auto it = std::find(names.begin(), names.end(), active_sheet_);
                if (it == names.end()) break;
                const size_t at = static_cast<size_t>(it - names.begin());
                if (id == CMD_SHEET_MOVE_LEFT && at == 0) break;
                std::string err;
                if (wb_.move_sheet(active_sheet_, id == CMD_SHEET_MOVE_LEFT ? at - 1 : at + 1, err)) {
                    dirty_ = true;
                    update_title();
                }
                break;
            }
            case CMD_ROW_HIDE:
            case CMD_ROW_UNHIDE: {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                auto [rs, re] = selection_bounds();
                std::vector<uint64_t> rows;
                if (id == CMD_ROW_HIDE) {
                    rows = selected_visible_rows();
                } else if (const aegis::Sheet* hs = wb_.get_sheet(active_sheet_)) {
                    // Unhide every hidden row inside (or right around) the selection
                    const uint64_t lo = rs.row > 0 ? rs.row - 1 : 0;
                    for (auto it = hs->hidden_rows.lower_bound(lo); it != hs->hidden_rows.end() && *it <= re.row + 1; ++it) rows.push_back(*it);
                    if (rows.empty() && full_rows_selected() == false) rows.assign(hs->hidden_rows.begin(), hs->hidden_rows.end());
                }
                std::string err;
                if (!rows.empty() && wb_.set_rows_hidden(active_sheet_, rows, id == CMD_ROW_HIDE, err)) {
                    dirty_ = true;
                    update_title();
                    status_msg_ = std::to_string(rows.size()) + (id == CMD_ROW_HIDE ? "개 행을 숨겼습니다" : "개 행을 다시 표시했습니다");
                } else if (!err.empty()) {
                    status_msg_ = err;
                }
                break;
            }
            case CMD_COL_HIDE:
            case CMD_COL_UNHIDE: {
                std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
                auto [cs, ce] = selection_bounds();
                std::vector<uint32_t> cols;
                if (id == CMD_COL_HIDE) {
                    for (uint32_t c = cs.col; c <= ce.col && c < 1024; ++c) cols.push_back(c);
                } else if (const aegis::Sheet* hs = wb_.get_sheet(active_sheet_)) {
                    const uint32_t lo = cs.col > 0 ? cs.col - 1 : 0;
                    for (auto it = hs->hidden_cols.lower_bound(lo); it != hs->hidden_cols.end() && *it <= ce.col + 1; ++it) cols.push_back(*it);
                    if (cols.empty()) cols.assign(hs->hidden_cols.begin(), hs->hidden_cols.end());
                }
                std::string err;
                if (!cols.empty() && wb_.set_cols_hidden(active_sheet_, cols, id == CMD_COL_HIDE, err)) {
                    dirty_ = true;
                    update_title();
                    status_msg_ = std::to_string(cols.size()) + (id == CMD_COL_HIDE ? "개 열을 숨겼습니다" : "개 열을 다시 표시했습니다");
                } else if (!err.empty()) {
                    status_msg_ = err;
                }
                break;
            }
            case CMD_VIEW_TOGGLE_INSP: set_inspector(!inspector_open_, tab_); break;
            case CMD_VIEW_XRAY: toggle_xray(); break;
            case CMD_VIEW_PROFILE:
                profile_mode_ = !profile_mode_;
                if (profile_mode_) refresh_profile_cache(true);
                CheckMenuItem(GetMenu(hwnd_), CMD_VIEW_PROFILE, MF_BYCOMMAND | (profile_mode_ ? MF_CHECKED : MF_UNCHECKED));
                status_msg_ = profile_mode_
                    ? ("통계 프로파일 모드 켜짐 (AVX2 " + std::to_string(static_cast<int>(std::round(cached_profile_.elapsed_ms))) + " ms)")
                    : "통계 프로파일 모드 꺼짐";
                break;
            case CMD_VIEW_OUTLIERS:
                outlier_highlight_ = !outlier_highlight_;
                if (outlier_highlight_) refresh_profile_cache(true);
                CheckMenuItem(GetMenu(hwnd_), CMD_VIEW_OUTLIERS, MF_BYCOMMAND | (outlier_highlight_ ? MF_CHECKED : MF_UNCHECKED));
                status_msg_ = outlier_highlight_ ? "이상치 강조 표시(IQR/MAD) 켜짐" : "이상치 강조 표시 꺼짐";
                break;
            case CMD_VIEW_KPI_BAR:
                kpi_bar_visible_ = !kpi_bar_visible_;
                CheckMenuItem(GetMenu(hwnd_), CMD_VIEW_KPI_BAR, MF_BYCOMMAND | (kpi_bar_visible_ ? MF_CHECKED : MF_UNCHECKED));
                break;
            case CMD_DATA_OPTIMIZE: optimize_workbook_dialog(); break;
            case CMD_DATA_TIDY: tidy_normalize_dialog(); break;
            case CMD_DATA_DIGEST: generate_digest_dashboard(); break;
            case CMD_DATA_OUTLINE_TOGGLE: toggle_smart_outline(); break;
            case CMD_DATA_OUTLINE_COLLAPSE:
                if (outline_active()) { smart_outline_.set_all_collapsed(true); scroll_row_ = 0; }
                break;
            case CMD_DATA_OUTLINE_EXPAND:
                if (outline_active()) { smart_outline_.set_all_collapsed(false); }
                break;
            case CMD_FX_RATES: fx_rates_dialog(); break;
            case CMD_CONTRACT_CHECK: contract_check_dialog(); break;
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
    [[nodiscard]] bool light_theme() const noexcept { return light_theme_; }
    // The native edit boxes (formula bar, SQL, autocomplete) follow the theme
    void refresh_edit_brush() {
        if (edit_bg_brush_) DeleteObject(edit_bg_brush_);
        edit_bg_brush_ = CreateSolidBrush(light_theme_ ? RGB(255, 255, 255) : RGB(12, 17, 24));
        if (formula_edit_) InvalidateRect(formula_edit_, nullptr, TRUE);
        if (sql_edit_) InvalidateRect(sql_edit_, nullptr, TRUE);
        if (suggestions_) InvalidateRect(suggestions_, nullptr, TRUE);
    }

    // ------------------------------------------------------------------------
    // Formatting
    // ------------------------------------------------------------------------
    // The selection plus the ranges added with Ctrl+click
    std::vector<std::pair<Coord, Coord>> all_selections() {
        auto [s, e] = selection_bounds();
        std::vector<std::pair<Coord, Coord>> out{{s, e}};
        for (const auto& [a, b] : extra_sel_)
            out.push_back({Coord{std::min(a.row, b.row), std::min(a.col, b.col)}, Coord{std::max(a.row, b.row), std::max(a.col, b.col)}});
        return out;
    }

    void format_selection(const std::function<void(aegis::CellStyle&)>& mutate, const std::string& label) {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const auto ranges = all_selections();
        for (const auto& [s, e] : ranges) {
            if (!wb_.apply_style(active_sheet_, s, e, mutate, label, err)) {
                status_msg_ = "서식 적용 실패: " + err;
                return;
            }
        }
        dirty_ = true;
        update_title();
        auto [s, e] = ranges.front();
        status_msg_ = label + " (" + s.to_a1() + ":" + e.to_a1() + (ranges.size() > 1 ? " 외 " + std::to_string(ranges.size() - 1) + "개 영역" : "") + ")";
    }

    // ---- Font box / size box ------------------------------------------------------------------
    // Excel's size list. A cell without its own size uses the grid default, shown as 9.
    static constexpr int kFontSizes[] = {8, 9, 10, 11, 12, 14, 16, 18, 20, 22, 24, 26, 28, 36, 48, 72};
    static constexpr int kDefaultFontTenths = 90;

    struct FontChoice {
        std::wstring face;  // stored in the cell (DirectWrite / GDI family name)
        std::wstring label; // shown in the list (Korean name for Korean fonts)
    };
    // Fonts offered in the font box, in this order, when they are installed
    static const std::vector<FontChoice>& common_fonts() {
        static const std::vector<FontChoice> kFonts = {
            {L"Malgun Gothic", L"맑은 고딕"}, {L"Gulim", L"굴림"}, {L"Dotum", L"돋움"}, {L"Batang", L"바탕"},
            {L"Gungsuh", L"궁서"}, {L"NanumGothic", L"나눔고딕"}, {L"NanumMyeongjo", L"나눔명조"},
            {L"NanumSquare", L"나눔스퀘어"}, {L"Pretendard", L"Pretendard"}, {L"Calibri", L"Calibri"},
            {L"Arial", L"Arial"}, {L"Segoe UI", L"Segoe UI"}, {L"Times New Roman", L"Times New Roman"},
            {L"Cambria", L"Cambria"}, {L"Verdana", L"Verdana"}, {L"Tahoma", L"Tahoma"},
            {L"Consolas", L"Consolas"}, {L"Courier New", L"Courier New"}};
        return kFonts;
    }
    static std::wstring font_display_name(const std::string& face_utf8) {
        if (face_utf8.empty()) return L"맑은 고딕";
        const std::wstring face = utf8_to_wide(face_utf8);
        for (const auto& f : common_fonts())
            if (_wcsicmp(f.face.c_str(), face.c_str()) == 0) return f.label;
        return face;
    }
    static std::wstring font_size_label(int tenths) {
        const int t = tenths ? tenths : kDefaultFontTenths;
        wchar_t b[16];
        if (t % 10 == 0) swprintf(b, 16, L"%d", t / 10);
        else swprintf(b, 16, L"%.1f", t / 10.0);
        return b;
    }
    static bool font_installed(const std::wstring& face) {
        static std::map<std::wstring, bool> cache;
        if (auto it = cache.find(face); it != cache.end()) return it->second;
        LOGFONTW lf{};
        lf.lfCharSet = DEFAULT_CHARSET;
        wcsncpy_s(lf.lfFaceName, face.c_str(), _TRUNCATE);
        bool found = false;
        HDC dc = GetDC(nullptr);
        EnumFontFamiliesExW(dc, &lf, [](const LOGFONTW*, const TEXTMETRICW*, DWORD, LPARAM p) -> int {
            *reinterpret_cast<bool*>(p) = true;
            return 0;
        }, reinterpret_cast<LPARAM>(&found), 0);
        ReleaseDC(nullptr, dc);
        return cache[face] = found;
    }

    // Applies a font change to the selection and keeps the rows tall enough for the new size, as
    // Excel does: a row still at its automatic height follows the largest font in it. One Ctrl+Z
    // reverts both the font and the row heights.
    void apply_font(const std::function<void(aegis::CellStyle&)>& mutate, const std::string& label) {
        const auto ranges = all_selections();
        std::map<uint64_t, uint32_t> auto_before; // row -> automatic height before the change
        constexpr uint64_t kMaxFitRows = 20'000;  // a whole-column selection does not re-fit a million rows
        uint64_t rows = 0;
        for (const auto& [s, e] : ranges) rows += e.row - s.row + 1;
        const bool fit = rows <= kMaxFitRows;
        if (fit)
            for (const auto& [s, e] : ranges)
                for (uint64_t r = s.row; r <= e.row; ++r) auto_before.emplace(r, auto_row_height(r));
        format_selection(mutate, label);
        if (!fit) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        std::vector<std::pair<uint64_t, uint32_t>> heights;
        for (const auto& [r, before] : auto_before) {
            const uint32_t now = sh->row_height(r);
            const uint32_t want = auto_row_height(r);
            // Rows the user sized by hand keep their height unless the text no longer fits
            if (now == before || now < want) heights.emplace_back(r, want);
        }
        if (heights.empty()) return;
        wb_.resize_rows(active_sheet_, heights);
        wb_.merge_last_undo_steps();
    }
    // Height a row needs for the largest font in it (the default row height at least)
    uint32_t auto_row_height(uint64_t row) const {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint32_t h = aegis::Sheet::kDefaultRowHeight;
        if (!sh) return h;
        for (uint32_t c = 0; c < sh->columns.size(); ++c) {
            const aegis::CellStyle* st = sh->styles.get({row, c});
            if (!st || !st->font_tenths || st->wrap) continue;
            // tenths of a point -> px at 96 DPI (x 4/3), plus line spacing and padding
            const float px = st->font_tenths / 7.5f;
            h = std::max(h, static_cast<uint32_t>(std::ceil(px * 1.36f + 8.0f)));
        }
        return h;
    }
    void apply_font_size(int tenths) {
        tenths = std::clamp(tenths, 10, 4090);
        apply_font([tenths](aegis::CellStyle& st) { st.font_tenths = tenths == kDefaultFontTenths && st.font_name.empty() ? 0 : tenths; },
                   "글꼴 크기 " + wide_to_utf8(font_size_label(tenths)));
    }
    void apply_font_face(const std::wstring& face) {
        const std::string name = _wcsicmp(face.c_str(), L"Malgun Gothic") == 0 ? std::string() : wide_to_utf8(face);
        apply_font([name](aegis::CellStyle& st) { st.font_name = name; }, "글꼴 " + wide_to_utf8(font_display_name(name)));
        // The font box lists the latest choices first
        std::erase(recent_fonts_, face);
        recent_fonts_.insert(recent_fonts_.begin(), face);
        if (recent_fonts_.size() > 4) recent_fonts_.pop_back();
    }
    // Ctrl+Shift+> / Ctrl+Shift+< and the 가+ / 가- buttons: the next size in Excel's list
    void step_font_size(int dir) {
        const aegis::CellStyle* st = wb_.cell_style(active_sheet_, active_);
        const int cur = st && st->font_tenths ? st->font_tenths : kDefaultFontTenths;
        int next = cur;
        if (dir > 0) {
            next = cur + 10;
            for (int pt : kFontSizes)
                if (pt * 10 > cur) { next = pt * 10; break; }
        } else {
            next = std::max(10, cur - 10);
            for (auto it = std::rbegin(kFontSizes); it != std::rend(kFontSizes); ++it)
                if (*it * 10 < cur) { next = *it * 10; break; }
        }
        apply_font_size(next);
    }
    void show_font_size_menu() {
        const aegis::CellStyle* st = wb_.cell_style(active_sheet_, active_);
        const int cur = st && st->font_tenths ? st->font_tenths : kDefaultFontTenths;
        HMENU m = CreatePopupMenu();
        for (size_t i = 0; i < std::size(kFontSizes); ++i)
            AppendMenuW(m, MF_STRING | (kFontSizes[i] * 10 == cur ? MF_CHECKED : 0), CMD_FONT_SIZE_BASE + static_cast<UINT>(i),
                        std::to_wstring(kFontSizes[i]).c_str());
        AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
        AppendMenuW(m, MF_STRING, CMD_FONT_SIZE_CUSTOM, L"직접 입력...");
        popup_under_hit(m, HIT_FONT_SIZE);
        DestroyMenu(m);
    }
    void show_font_menu() {
        const aegis::CellStyle* st = wb_.cell_style(active_sheet_, active_);
        const std::wstring cur = st && !st->font_name.empty() ? utf8_to_wide(st->font_name) : L"Malgun Gothic";
        font_menu_items_.clear();
        auto label_of = [](const std::wstring& face) {
            for (const auto& f : common_fonts())
                if (_wcsicmp(f.face.c_str(), face.c_str()) == 0) return f.label;
            return face;
        };
        for (const auto& face : recent_fonts_) font_menu_items_.push_back({face, label_of(face)});
        const size_t recent_count = font_menu_items_.size();
        for (const auto& f : common_fonts())
            if (font_installed(f.face)) font_menu_items_.push_back(f);
        // The current font is always listed, even an uncommon one from an opened file
        if (std::none_of(font_menu_items_.begin(), font_menu_items_.end(),
                         [&](const FontChoice& f) { return _wcsicmp(f.face.c_str(), cur.c_str()) == 0; }))
            font_menu_items_.insert(font_menu_items_.begin(), {cur, label_of(cur)});
        font_menu_current_ = cur;
        HMENU m = CreatePopupMenu();
        for (size_t i = 0; i < font_menu_items_.size(); ++i) {
            if (i == recent_count && recent_count > 0) AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            AppendMenuW(m, MF_OWNERDRAW, CMD_FONT_FACE_BASE + static_cast<UINT>(i), reinterpret_cast<LPCWSTR>(i + 1));
        }
        AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
        AppendMenuW(m, MF_STRING, CMD_FORMAT_FONT, L"모든 글꼴...");
        popup_under_hit(m, HIT_FONT_NAME);
        DestroyMenu(m);
    }
    // Opens a popup menu right below a toolbar control
    void popup_under_hit(HMENU m, int hit) {
        POINT pt{};
        GetCursorPos(&pt);
        for (const auto& h : hits_)
            if (h.id == hit) {
                const float scale = static_cast<float>(GetDpiForWindow(hwnd_)) / 96.0f;
                pt = {static_cast<LONG>(h.rect.left * scale), static_cast<LONG>(h.rect.bottom * scale)};
                ClientToScreen(hwnd_, &pt);
                break;
            }
        TrackPopupMenu(m, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd_, nullptr);
    }
    // Owner-drawn font list: each name in its own face, a check on the current one
    bool measure_font_item(MEASUREITEMSTRUCT* mi) {
        if (mi->CtlType != ODT_MENU || mi->itemData == 0 || mi->itemData > font_menu_items_.size()) return false;
        const UINT dpi = GetDpiForWindow(hwnd_);
        mi->itemWidth = static_cast<UINT>(MulDiv(190, static_cast<int>(dpi), 96));
        mi->itemHeight = static_cast<UINT>(MulDiv(26, static_cast<int>(dpi), 96));
        return true;
    }
    bool draw_font_item(const DRAWITEMSTRUCT* di) {
        if (di->CtlType != ODT_MENU || di->itemData == 0 || di->itemData > font_menu_items_.size()) return false;
        const FontChoice& f = font_menu_items_[di->itemData - 1];
        const bool selected = (di->itemState & ODS_SELECTED) != 0;
        HDC dc = di->hDC;
        FillRect(dc, &di->rcItem, GetSysColorBrush(selected ? COLOR_HIGHLIGHT : COLOR_MENU));
        const UINT dpi = GetDpiForWindow(hwnd_);
        HFONT font = CreateFontW(-MulDiv(11, static_cast<int>(dpi), 72), 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE, DEFAULT_CHARSET,
                                 OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH, f.face.c_str());
        HGDIOBJ old = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, GetSysColor(selected ? COLOR_HIGHLIGHTTEXT : COLOR_MENUTEXT));
        RECT text = di->rcItem;
        text.left += MulDiv(26, static_cast<int>(dpi), 96);
        DrawTextW(dc, f.label.c_str(), -1, &text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS);
        SelectObject(dc, old);
        DeleteObject(font);
        if (_wcsicmp(f.face.c_str(), font_menu_current_.c_str()) == 0) {
            RECT mark = di->rcItem;
            mark.right = mark.left + MulDiv(24, static_cast<int>(dpi), 96);
            DrawTextW(dc, L"\u2713", -1, &mark, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
        }
        return true;
    }

    // Decimal places of the number format: +1 / -1 (keeps prefixes like ₩ and suffixes like %)
    static std::string shift_decimals(const std::string& fmt, int delta) {
        const std::string section = fmt.substr(0, fmt.find(';'));
        for (char ch : section) {
            const char l = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
            if (l == 'y' || l == 'd' || l == 'h' || l == 's') return fmt; // a date / time format
        }
        size_t a = section.find_first_of("0#");
        if (a == std::string::npos) return delta > 0 ? "0.0" : fmt; // General
        size_t b = a;
        while (b < section.size() && std::string_view("0#,.").find(section[b]) != std::string_view::npos) ++b;
        const std::string number = section.substr(a, b - a);
        const size_t dot = number.find('.');
        const std::string int_part = number.substr(0, dot);
        const int decimals = dot == std::string::npos ? 0 : static_cast<int>(number.size() - dot - 1);
        const int next = std::clamp(decimals + delta, 0, 10);
        return section.substr(0, a) + int_part + (next ? "." + std::string(static_cast<size_t>(next), '0') : "") + section.substr(b);
    }
    void adjust_decimals(int delta) {
        format_selection([delta](aegis::CellStyle& st) { st.num_format = shift_decimals(st.num_format, delta); },
                         delta > 0 ? "소수 자릿수 늘림" : "소수 자릿수 줄임");
    }

    void apply_borders(int cmd) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto [s, e] = selection_bounds();
        if (!bounded(s, e) || (e.row - s.row + 1) * uint64_t(e.col - s.col + 1) > 200'000) {
            status_msg_ = "테두리는 200,000셀까지 한 번에 적용할 수 있습니다";
            return;
        }
        constexpr uint8_t L = 1, R = 2, T = 4, B = 8; // bits: left, right, top, bottom
        aegis::CellStyles styles;
        for (uint64_t r = s.row; r <= e.row; ++r) {
            for (uint32_t c = s.col; c <= e.col; ++c) {
                const aegis::CellStyle* cur = wb_.cell_style(active_sheet_, {r, c});
                aegis::CellStyle st = cur ? *cur : aegis::CellStyle{};
                uint8_t edges = 0;
                if (c == s.col) edges |= L;
                if (c == e.col) edges |= R;
                if (r == s.row) edges |= T;
                if (r == e.row) edges |= B;
                switch (cmd) {
                    case CMD_BORDER_ALL: st.borders = L | R | T | B; break;
                    case CMD_BORDER_OUTSIDE: st.borders |= edges; break;
                    case CMD_BORDER_TOP: if (r == s.row) st.borders |= T; break;
                    case CMD_BORDER_BOTTOM: if (r == e.row) st.borders |= B; break;
                    case CMD_BORDER_LEFT: if (c == s.col) st.borders |= L; break;
                    case CMD_BORDER_RIGHT: if (c == e.col) st.borders |= R; break;
                    default: st.borders = 0; break;
                }
                for (auto& pen : st.pens) if (pen.pattern == 0) pen.pattern = 1;
                styles[{r, c}] = st;
            }
        }
        auto res = wb_.set_cells_batch(active_sheet_, {}, "human", "테두리", styles);
        if (!res.ok) {
            status_msg_ = "테두리를 적용하지 못했습니다: " + res.error;
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = "테두리를 적용했습니다 (" + s.to_a1() + ":" + e.to_a1() + ")";
    }

    void edit_note_dialog() {
        std::string current;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (const aegis::Sheet* sh = wb_.get_sheet(active_sheet_))
                if (auto it = sh->notes.find(active_); it != sh->notes.end()) current = it->second;
        }
        auto text = aegis::gui::prompt_multiline_dialog(hwnd_, L"메모", (utf8_to_wide(active_.to_a1()) + L" 셀의 메모 (비우면 삭제):").c_str(), current);
        if (!text) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        std::string err;
        if (!wb_.set_note(active_sheet_, active_, *text, err)) {
            status_msg_ = "메모를 저장하지 못했습니다: " + err;
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = text->empty() ? "메모를 삭제했습니다" : "메모를 저장했습니다";
    }

    void edit_link_dialog() {
        std::string current;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (const aegis::Sheet* sh = wb_.get_sheet(active_sheet_))
                if (auto it = sh->links.find(active_); it != sh->links.end()) current = it->second;
        }
        auto url = aegis::gui::prompt_text_dialog(hwnd_, L"하이퍼링크", L"주소 (https://, http:// 또는 mailto:, 비우면 제거):",
                                                  current.empty() ? std::string("https://") : current, false);
        if (!url) return;
        std::string u(aegis::trim_sv(*url));
        if (u == "https://") u.clear();
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        std::string err;
        if (!wb_.set_link(active_sheet_, active_, u, err)) {
            status_msg_ = err;
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = u.empty() ? "링크를 제거했습니다" : "링크를 저장했습니다 (Ctrl+클릭으로 열기)";
    }

    // Opens a cell's link in the default browser / mail program after showing the full address
    void open_link(Coord at) {
        std::string url;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            if (const aegis::Sheet* sh = wb_.get_sheet(active_sheet_))
                if (auto it = sh->links.find(at); it != sh->links.end()) url = it->second;
        }
        if (url.empty() || !aegis::Workbook::link_allowed(url)) {
            status_msg_ = "이 셀에는 링크가 없습니다";
            return;
        }
        const std::wstring w = utf8_to_wide(url);
        const std::wstring msg = L"다음 주소를 엽니다:\n\n" + w + L"\n\n계속할까요?";
        if (MessageBoxW(hwnd_, msg.c_str(), L"링크 열기", MB_YESNO | MB_ICONQUESTION) != IDYES) return;
        ShellExecuteW(hwnd_, L"open", w.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
    }

    // Arrow keys in an in-cell formula pick cell references, like Excel's point mode
    bool point_with_arrow(WPARAM vk, bool shift) {
        if (!inline_) return false;
        const auto t = editor_text();
        if (t.empty() || t[0] != L'=' || !ref_insert_point()) return false;
        DWORD lo = 0, hi = 0;
        SendMessageW(formula_edit_, EM_GETSEL, (WPARAM)&lo, (LPARAM)&hi);
        const bool continuing = ref_mark_ && lo == ref_right_ && hi == ref_right_;
        if (!continuing) {
            ref_left_ = lo;
            ref_right_ = hi;
            ref_start_ = ref_end_ = active_;
        }
        Coord tip = continuing ? ref_end_ : active_;
        const int dr = vk == VK_DOWN ? 1 : vk == VK_UP ? -1 : 0;
        const int dc = vk == VK_RIGHT ? 1 : vk == VK_LEFT ? -1 : 0;
        if (!continuing && !shift) tip = active_; // the first press starts next to the cell being edited
        if (dr < 0 && tip.row == 0) return true;
        if (dc < 0 && tip.col == 0) return true;
        tip.row = static_cast<uint64_t>(static_cast<int64_t>(tip.row) + dr);
        tip.col = static_cast<uint32_t>(static_cast<int64_t>(tip.col) + dc);
        if (!shift) ref_start_ = tip;
        update_reference(tip);
        return true;
    }

    // Every reference of the formula being typed gets a coloured box on the grid
    void refresh_ref_boxes() {
        const auto text = editor_text();
        if (text == ref_hl_text_) return;
        ref_hl_text_ = text;
        ref_hl_boxes_.clear();
        if (text.empty() || text[0] != L'=') return;
        const std::string host = edit_origin_ ? edit_origin_->sheet : active_sheet_;
        auto cf = wb_.compile_formula(wide_to_utf8(text), host);
        if (!cf->compile_ok) return;
        for (const auto& c : cf->cell_refs) ref_hl_boxes_.push_back({c.sheet.empty() ? host : c.sheet, c.coord, c.coord});
        for (const auto& r : cf->range_refs) ref_hl_boxes_.push_back({r.sheet.empty() ? host : r.sheet, r.start, r.end});
        if (ref_hl_boxes_.size() > 64) ref_hl_boxes_.resize(64);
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

    void add_conditional_format(int id) {
        auto [s, e] = selection_bounds();
        aegis::CondRule rule{s, e, "", {}};
        if (id == CMD_CF_FORMULA || id == CMD_CF_ADD) {
            bool formula = id == CMD_CF_FORMULA;
            auto crit = aegis::gui::prompt_text_dialog(hwnd_, L"조건부 서식",
                                                       formula ? L"선택 영역의 왼쪽 위 셀을 기준으로 수식을 입력하세요"
                                                               : L"강조할 조건 (>=1000, <0, 서울, *역*)",
                                                       formula ? "=" + s.to_a1() + ">0" : ">=1000", false);
            if (!crit) return;
            rule.criterion = std::string(aegis::trim_sv(*crit));
            rule.kind = formula ? aegis::CondKind::Formula : aegis::CondKind::Highlight;
        } else {
            rule.kind = id == CMD_CF_BAR ? aegis::CondKind::DataBar : aegis::CondKind::ColorScale;
        }
        if (id == CMD_CF_SCALE || id == CMD_CF_SCALE3) {
            // All colours of the scale in one window, labelled (was: unlabelled colour pickers in a row)
            using F = aegis::gui::FormField;
            std::vector<F> form;
            F low{F::Kind::Color, L"최솟값 색"};
            low.color = 0xF8696B;
            form.push_back(low);
            if (id == CMD_CF_SCALE3) {
                F mid{F::Kind::Color, L"중간값 (50%) 색"};
                mid.color = 0xFFEB84;
                form.push_back(mid);
            }
            F high{F::Kind::Color, L"최댓값 색"};
            high.color = 0x63BE7B;
            form.push_back(high);
            if (aegis::gui::form_dialog(hwnd_, id == CMD_CF_SCALE3 ? L"세 색조" : L"두 색조", form, {L"적용"}) != 0) return;
            rule.low_color = form.front().color;
            if (id == CMD_CF_SCALE3) rule.midpoint_color = form[1].color;
            rule.style.fill_color = form.back().color;
        } else {
            auto color = choose_color(id == CMD_CF_BAR ? 0x638EC6 : 0xFFC7CE);
            if (!color) return;
            rule.style.fill_color = *color;
        }
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.add_cond_rule(active_sheet_, rule, err)) {
            status_msg_ = "조건부 서식 실패: " + err;
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = "조건부 서식 추가: " + s.to_a1() + ":" + e.to_a1();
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

    void cell_macro_dialog(bool record) {
        std::string names, first;
        if (auto sh = wb_.get_sheet(active_sheet_))
            for (const auto& [name, m] : sh->macros) {
                if (first.empty()) first = name;
                names += (names.empty() ? "" : ", ") + name;
            }
        if (!record && names.empty()) {
            status_msg_ = "먼저 값과 수식이 있는 범위를 선택해 입력 매크로를 저장하세요.";
            return;
        }
        auto name = aegis::gui::prompt_text_dialog(hwnd_, record ? L"선택 영역을 입력 매크로로 저장" : L"현재 셀부터 입력 매크로 실행",
                                                   record ? L"이 시트에서 사용할 매크로 이름 (.aegis에 저장)"
                                                          : L"실행할 매크로 이름: " + utf8_to_wide(names),
                                                   record ? "" : first, false);
        if (!name || name->empty()) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (record) {
            auto [a, b] = selection_bounds();
            std::string err;
            if (!wb_.record_cell_macro(active_sheet_, {a, b}, *name, err)) {
                status_msg_ = err;
                return;
            }
        } else {
            auto r = wb_.run_cell_macro(active_sheet_, *name, active_);
            if (!r.ok) {
                status_msg_ = r.error;
                return;
            }
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = (record ? "입력 매크로 저장: " : "입력 매크로 실행: ") + *name;
    }

    void create_pivot_dialog() {
        auto [a, b] = selection_bounds();
        if (a.row == b.row || a.col == b.col) {
            status_msg_ = "머리글을 포함해 두 열 이상 선택하세요.";
            return;
        }
        // Column choices come from the selection's header row
        std::vector<std::wstring> headers;
        for (uint32_t c = a.col; c <= b.col && c < a.col + 200; ++c) {
            std::string h = wb_.get_display_value(active_sheet_, {a.row, c}, false);
            headers.push_back(utf8_to_wide(aegis::CellCoord{a.row, c}.to_a1() + "  " + (h.empty() ? "(빈 머리글)" : h)));
        }
        using F = aegis::gui::FormField;
        std::vector<F> form(3);
        form[0].kind = F::Kind::Combo;
        form[0].label = L"행 레이블 열";
        form[0].options = headers;
        form[0].selected = 0;
        form[1].kind = F::Kind::Combo;
        form[1].label = L"값 열";
        form[1].options = headers;
        form[1].selected = static_cast<int>(headers.size()) - 1;
        form[2].kind = F::Kind::Combo;
        form[2].label = L"집계 방식";
        form[2].options = {L"합계 (SUM)", L"개수 (COUNT)", L"평균 (AVERAGE)"};
        if (aegis::gui::form_dialog(hwnd_, L"피벗 테이블 만들기", form, {L"만들기"}) != 0) return;
        if (form[0].selected < 0 || form[1].selected < 0 || form[0].selected == form[1].selected) {
            status_msg_ = "행 레이블 열과 값 열은 서로 다른 열이어야 합니다.";
            return;
        }
        std::optional<aegis::CellCoord> key = aegis::CellCoord{a.row, a.col + static_cast<uint32_t>(form[0].selected)};
        std::optional<aegis::CellCoord> value = aegis::CellCoord{a.row, a.col + static_cast<uint32_t>(form[1].selected)};
        const std::string fn = form[2].selected == 1 ? "COUNT" : form[2].selected == 2 ? "AVERAGE" : "SUM";
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        std::string sheet;
        unsigned i = 1;
        do {
            sheet = "Pivot" + std::to_string(i++);
        } while (wb_.get_sheet(sheet));
        aegis::PivotTable p{sheet, active_sheet_, {a, b}, {}, key->col, value->col};
        p.op = fn == "COUNT" ? aegis::PivotOp::Count : fn == "AVERAGE" ? aegis::PivotOp::Average : aegis::PivotOp::Sum;
        p.caption = fn + " " + wb_.get_display_value(active_sheet_, *value, false);
        std::string err;
        if (!wb_.create_pivot(sheet, p, err)) {
            status_msg_ = err;
            return;
        }
        active_sheet_ = sheet;
        anchor_ = active_ = {0, 0};
        scroll_col_ = 0;
        scroll_row_ = 0;
        selected_chart_ = -1;
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "피벗 테이블을 새 시트에 만들었습니다.";
    }

    void filter_column_dialog(uint32_t col) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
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
        // A checklist is only useful (and only fast) for a bounded number of distinct values; above the cap
        // the column is filtered with a typed condition instead, so no unseen value is silently unchecked.
        constexpr size_t kMaxChoices = 10000;
        bool truncated = false;
        HCURSOR previous_cursor = SetCursor(LoadCursorW(nullptr, IDC_WAIT));
        std::map<std::string,bool> choices;
        for (uint64_t r=sh->filter.header_row+1; r<sh->max_row; ++r) {
            auto cell=wb_.get_cell_value(active_sheet_,{r,col});
            auto value=cell.to_raw_string();
            if (choices.contains(value)) continue;
            if (choices.size() >= kMaxChoices) { truncated = true; break; }
            bool checked=true;
            if (auto it=sh->filter.values.find(col); it!=sh->filter.values.end()) checked=it->second.contains(value);
            else if (auto rule=sh->filter.criteria.find(col); rule!=sh->filter.criteria.end()) {
                checked=aegis::criteria_text_matches(rule->second,cell);
                if (auto other=sh->filter.second.find(col); other!=sh->filter.second.end()) {
                    bool match=aegis::criteria_text_matches(other->second.criterion,cell);
                    checked=other->second.conjunction ? checked && match : checked || match;
                }
            }
            choices.emplace(std::move(value),checked);
        }
        SetCursor(previous_cursor);
        auto choice = truncated ? aegis::gui::FilterChoice::Custom
                                : aegis::gui::filter_checklist(hwnd_, L"필터 · " + utf8_to_wide(sh->columns[col].schema.name), choices);
        if (truncated) status_msg_ = "고유값이 10,000개를 넘어 값 목록 대신 조건으로 필터합니다";
        if (choice==aegis::gui::FilterChoice::Cancel) return;
        if (choice==aegis::gui::FilterChoice::Apply) {
            std::set<std::string> selected;
            for (auto& [v,on]:choices) if (on) selected.insert(v);
            bool all=selected.size()==choices.size();
            if (!wb_.set_filter_criterion(active_sheet_,col,"",err,{},all?std::nullopt:std::optional{selected})) { status_msg_=err; return; }
            scroll_row_=0; refresh_filter_view();
            if (wb_.row_hidden(*sh,active_.row)) anchor_=active_={sh->filter.header_row,col};
            dirty_=true; update_title(); sync_formula_bar(); status_msg_="선택한 값으로 필터를 적용했습니다"; return;
        }
        std::string current;
        if (auto it = sh->filter.criteria.find(col); it != sh->filter.criteria.end()) current = it->second;
        if (auto it = sh->filter.second.find(col); it != sh->filter.second.end())
            current += (it->second.conjunction ? " AND " : " OR ") + it->second.criterion;
        std::wstring label = truncated ? L"고유값이 많아 조건으로 필터합니다. 예: 서울*, >=10 AND <30"
                                       : L"예: 서울|부산, >=10 AND <30, <5 OR >20";
        auto crit = aegis::gui::prompt_text_dialog(hwnd_, L"필터 - " + utf8_to_wide(sh->columns[col].schema.name), label, current, false);
        if (!crit) return;

        std::string first(aegis::trim_sv(*crit));
        std::optional<aegis::FilterClause> second;
        for (std::string sep : {" AND ", " OR "}) {
            auto pos = aegis::ascii_upper(first).find(sep);
            if (pos == std::string::npos) continue;
            second = aegis::FilterClause{std::string(aegis::trim_sv(first.substr(pos + sep.size()))), sep == " AND "};
            first.resize(pos);
            break;
        }
        if (!wb_.set_filter_criterion(active_sheet_, col, first, err, second)) {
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
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex()); // before touching the sheet
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh || !sh->filter.active) return;
        std::string err;
        const auto header = sh->filter.header_row;
        const auto c0 = sh->filter.c0, c1 = sh->filter.c1;
        wb_.set_filter(active_sheet_, header, c0, c1, err);
        refresh_filter_view();
        dirty_ = true;
        update_title();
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
            if (type == aegis::ChartType::Pie || type == aegis::ChartType::Doughnut) ch.show_legend = true;
            wb_.update_chart(active_sheet_, static_cast<size_t>(selected_chart_), ch, err);
            dirty_ = true;
            update_title();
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
        ch.width_px = 500;
        ch.height_px = 290;
        auto cd = wb_.chart_data(active_sheet_, ch);
        const bool is_circular = (type == aegis::ChartType::Pie || type == aegis::ChartType::Doughnut);
        if (cd.series.size() == 1) {
            ch.title = cd.series[0].name;
            if (!is_circular) ch.show_legend = false;
        }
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
        aegis::ChartSpec ch;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
            if (!sh || selected_chart_ < 0 || static_cast<size_t>(selected_chart_) >= sh->charts.size()) return;
            ch = sh->charts[static_cast<size_t>(selected_chart_)];
        }
        auto t = aegis::gui::prompt_text_dialog(hwnd_, L"차트 제목", L"차트 제목:", ch.title, false);
        if (!t) return;
        ch.title = *t;
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        wb_.update_chart(active_sheet_, static_cast<size_t>(selected_chart_), ch, err);
        dirty_ = true;
        update_title();
    }

    void edit_chart_range() {
        aegis::ChartSpec ch;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
            if (!sh || selected_chart_ < 0 || static_cast<size_t>(selected_chart_) >= sh->charts.size()) return;
            ch = sh->charts[static_cast<size_t>(selected_chart_)];
        }
        std::string cur = ch.data_start.to_a1() + ":" + ch.data_end.to_a1();
        auto input = aegis::gui::prompt_text_dialog(hwnd_, L"차트 데이터 범위", L"데이터 범위 (예: A1:C10):", cur, false);
        if (!input) return;
        std::string s = std::string(aegis::trim_sv(*input));
        s.erase(std::remove(s.begin(), s.end(), '$'), s.end());
        auto colon = s.find(':');
        if (colon == std::string::npos) {
            status_msg_ = "올바른 범위를 입력하세요 (예: A1:C10)";
            return;
        }
        auto a = aegis::CellCoord::from_a1(aegis::trim_sv(std::string_view(s).substr(0, colon)));
        auto b = aegis::CellCoord::from_a1(aegis::trim_sv(std::string_view(s).substr(colon + 1)));
        if (!a || !b) {
            status_msg_ = "셀 주소를 해석할 수 없습니다: " + s;
            return;
        }
        ch.series_names.clear();
        ch.data_start = {std::min(a->row, b->row), std::min(a->col, b->col)};
        ch.data_end = {std::max(a->row, b->row), std::max(a->col, b->col)};
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (!wb_.update_chart(active_sheet_, static_cast<size_t>(selected_chart_), ch, err)) {
            status_msg_ = "데이터 범위 변경 실패: " + err;
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = "차트 데이터 범위를 " + ch.data_start.to_a1() + ":" + ch.data_end.to_a1() + "로 변경했습니다";
    }

    void toggle_chart_option(int which) {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh || selected_chart_ < 0 || static_cast<size_t>(selected_chart_) >= sh->charts.size()) return;
        aegis::ChartSpec ch = sh->charts[static_cast<size_t>(selected_chart_)];
        if (which == 0) {
            ch.show_data_labels = !ch.show_data_labels;
            status_msg_ = ch.show_data_labels ? "차트 데이터 레이블(값)을 표시합니다" : "차트 데이터 레이블을 숨겼습니다";
        } else if (which == 1) {
            ch.show_legend = !ch.show_legend;
            status_msg_ = ch.show_legend ? "차트 범례를 표시합니다" : "차트 범례를 숨겼습니다";
        } else if (which == 2) {
            ch.show_gridlines = !ch.show_gridlines;
            status_msg_ = ch.show_gridlines ? "차트 눈금선을 표시합니다" : "차트 눈금선을 숨겼습니다";
        } else if (which == 3) {
            ch.series_names.clear();
            ch.switch_row_col = !ch.switch_row_col;
            status_msg_ = ch.switch_row_col ? "차트 행/열을 전환했습니다 (행 기준 계열)" : "차트 행/열을 기본(열 기준 계열)으로 돌렸습니다";
        }
        if (!wb_.update_chart(active_sheet_, static_cast<size_t>(selected_chart_), ch, err)) {
            status_msg_ = err;
            return;
        }
        dirty_ = true;
        update_title();
    }

    void finish_chart_drag() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const bool moved = dragging_chart_;
        const bool resized = resizing_chart_;
        dragging_chart_ = resizing_chart_ = false;
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh || selected_chart_ < 0 || static_cast<size_t>(selected_chart_) >= sh->charts.size()) return;
        if (std::abs(chart_drag_dx_) < 3.0f && std::abs(chart_drag_dy_) < 3.0f) return;
        aegis::ChartSpec ch = sh->charts[static_cast<size_t>(selected_chart_)];
        if (moved) {
            aegis::CellCoord hit{};
            float x = std::clamp(chart_original_rect_.left + chart_drag_dx_ + 2, grid_rect_.left + 65, grid_rect_.right - 1);
            float y = std::clamp(chart_original_rect_.top + chart_drag_dy_ + 2, body_top() + 1, grid_rect_.bottom - 1);
            if (hit_grid_cell(x, y, hit)) ch.anchor = hit;
        } else if (resized) {
            ch.width_px = static_cast<uint32_t>(std::max(200.0f, static_cast<float>(ch.width_px) + chart_drag_dx_));
            ch.height_px = static_cast<uint32_t>(std::max(140.0f, static_cast<float>(ch.height_px) + chart_drag_dy_));
        }
        chart_drag_dx_ = chart_drag_dy_ = 0.0f;
        std::string err;
        if (!wb_.update_chart(active_sheet_, static_cast<size_t>(selected_chart_), ch, err)) { status_msg_ = err; return; }
        dirty_ = true;
        update_title();
    }

    void draw_borders(const aegis::CellStyle& style, D2D1_RECT_F r) {
        auto edge = [&](int i, float ax, float ay, float bx, float by) {
            if (!(style.borders & (1 << i))) return;
            auto& pen = style.pens[i];
            auto* brush = pen.rgb ? dyn_brush(*pen.rgb) : br_muted_;
            float width = pen.pattern == 5 ? 3.f : pen.pattern == 2 || pen.pattern == 8 || pen.pattern == 10 || pen.pattern == 12 ? 2.f : 1.f;
            bool dashed = pen.pattern == 3 || pen.pattern == 4 || pen.pattern >= 8;
            // Like Excel, the border replaces the gridline it sits on, so the shared edge of two
            // bordered neighbours is one line instead of two parallel ones. Odd widths are snapped
            // to a pixel centre, even widths to a pixel edge, which keeps every width crisp.
            auto snap = [&](float v) { return width == 2.f ? std::round(v) : snap_half(v); };
            if (ax == bx) ax = bx = snap(ax);
            else ay = by = snap(ay);
            rt_->DrawLine({ax, ay}, {bx, by}, brush, width, dashed ? dash_stroke_ : nullptr);
            if (pen.pattern == 6) {
                float dx = i == 0 ? 2.f : i == 1 ? -2.f : 0.f, dy = i == 2 ? 2.f : i == 3 ? -2.f : 0.f;
                rt_->DrawLine({ax + dx, ay + dy}, {bx + dx, by + dy}, brush);
            }
        };
        edge(0, r.left, r.top, r.left, r.bottom);
        edge(1, r.right, r.top, r.right, r.bottom);
        edge(2, r.left, r.top, r.right, r.top);
        edge(3, r.left, r.bottom, r.right, r.bottom);
    }

    // Draw a bar rounded only on its outer tip (top for positive vertical bars, right for positive horizontal bars)
    void draw_tip_rounded_bar(D2D1_RECT_F br, bool horiz, bool positive, float rad, ID2D1SolidColorBrush* fill, bool hovered) {
        const float w = br.right - br.left;
        const float h = br.bottom - br.top;
        if (w <= 0.5f || h <= 0.5f) return;
        const float r = std::min({rad, w * 0.45f, h * 0.45f});
        if (r < 1.2f || !d2d_factory_) {
            rt_->FillRectangle(br, fill);
            if (hovered) rt_->DrawRectangle(br, br_text_, 1.2f);
            return;
        }
        ID2D1PathGeometry* geo = nullptr;
        if (SUCCEEDED(d2d_factory_->CreatePathGeometry(&geo)) && geo) {
            ID2D1GeometrySink* sink = nullptr;
            if (SUCCEEDED(geo->Open(&sink)) && sink) {
                if (!horiz && positive) {
                    sink->BeginFigure({br.left, br.bottom}, D2D1_FIGURE_BEGIN_FILLED);
                    sink->AddLine({br.left, br.top + r});
                    sink->AddArc(D2D1::ArcSegment({br.left + r, br.top}, {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                    sink->AddLine({br.right - r, br.top});
                    sink->AddArc(D2D1::ArcSegment({br.right, br.top + r}, {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                    sink->AddLine({br.right, br.bottom});
                } else if (!horiz && !positive) {
                    sink->BeginFigure({br.left, br.top}, D2D1_FIGURE_BEGIN_FILLED);
                    sink->AddLine({br.right, br.top});
                    sink->AddLine({br.right, br.bottom - r});
                    sink->AddArc(D2D1::ArcSegment({br.right - r, br.bottom}, {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                    sink->AddLine({br.left + r, br.bottom});
                    sink->AddArc(D2D1::ArcSegment({br.left, br.bottom - r}, {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                } else if (horiz && positive) {
                    sink->BeginFigure({br.left, br.top}, D2D1_FIGURE_BEGIN_FILLED);
                    sink->AddLine({br.right - r, br.top});
                    sink->AddArc(D2D1::ArcSegment({br.right, br.top + r}, {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                    sink->AddLine({br.right, br.bottom - r});
                    sink->AddArc(D2D1::ArcSegment({br.right - r, br.bottom}, {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                    sink->AddLine({br.left, br.bottom});
                } else {
                    sink->BeginFigure({br.right, br.top}, D2D1_FIGURE_BEGIN_FILLED);
                    sink->AddLine({br.right, br.bottom});
                    sink->AddLine({br.left + r, br.bottom});
                    sink->AddArc(D2D1::ArcSegment({br.left, br.bottom - r}, {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                    sink->AddLine({br.left, br.top + r});
                    sink->AddArc(D2D1::ArcSegment({br.left + r, br.top}, {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                }
                sink->EndFigure(D2D1_FIGURE_END_CLOSED);
                sink->Close();
                sink->Release();
            }
            rt_->FillGeometry(geo, fill);
            if (hovered) rt_->DrawGeometry(geo, br_text_, 1.2f);
            geo->Release();
        }
    }

    void draw_chart(const aegis::ChartSpec& ch, const aegis::ChartData& cd, D2D1_RECT_F rc, bool selected) {
        static const uint32_t kLightPal[10] = {0x0F766E, 0x2563EB, 0xF97316, 0x7C3AED, 0xE11D48, 0xD97706, 0x0891B2, 0x4F46E5, 0x65A30D, 0x64748B};
        static const uint32_t kDarkPal[10]  = {0x14B8A6, 0x3B82F6, 0xFB923C, 0xA78BFA, 0xFB7185, 0xFBBF24, 0x22D3EE, 0x818CF8, 0xA3E635, 0x94A3B8};
        const uint32_t* pal = light_theme_ ? kLightPal : kDarkPal;
        const uint32_t card_rgb = light_theme_ ? 0xFFFFFF : 0x161E2B;

        // Soft multi-layer elevation shadow behind the chart card
        rt_->FillRoundedRectangle(D2D1::RoundedRect({rc.left + 2, rc.top + 4, rc.right + 3, rc.bottom + 5}, 8, 8),
                                  alpha_brush(0x000000, light_theme_ ? 0.08f : 0.30f));
        rt_->FillRoundedRectangle(D2D1::RoundedRect({rc.left + 1, rc.top + 2, rc.right + 1, rc.bottom + 2}, 8, 8),
                                  alpha_brush(0x000000, light_theme_ ? 0.05f : 0.22f));
        rt_->FillRoundedRectangle(D2D1::RoundedRect(rc, 8, 8), dyn_brush(card_rgb));
        rt_->DrawRoundedRectangle(D2D1::RoundedRect(rc, 8, 8), selected ? br_sel_border_ : br_grid_strong_, selected ? 2.0f : 1.0f);

        const bool can_hover = (!dragging_chart_ && !resizing_chart_ && inside(rc, pointer_x_, pointer_y_));
        bool has_hover = false;
        D2D1_POINT_2F hover_pt{};
        uint32_t hover_rgb = pal[0];
        std::wstring hover_title;
        std::wstring hover_value;

        auto fmt_axis = [&](double v, double step_ref) -> std::wstring {
            if (std::abs(v) < step_ref * 1e-9) v = 0.0;
            const bool is_pct = cd.value_format.find('%') != std::string::npos;
            const bool is_won = cd.value_format.find("₩") != std::string::npos || cd.value_unit == "KRW";
            if (is_pct) {
                wchar_t b[32];
                swprintf(b, 32, L"%.3g%%", v * 100.0);
                return b;
            }
            const double a = std::abs(v);
            std::wstring pfx = is_won ? L"₩" : L"";
            wchar_t b[48];
            if (a >= 1e8) { swprintf(b, 48, L"%.3g억", v / 1e8); return pfx + b; }
            if (a >= 1e4) { swprintf(b, 48, L"%.3g만", v / 1e4); return pfx + b; }
            return pfx + utf8_to_wide(format_double_pretty(v));
        };
        auto fmt_val = [&](double v) -> std::wstring {
            return utf8_to_wide(format_double_pretty(v, cd.value_format, cd.value_unit));
        };

        rt_->PushAxisAlignedClip(rc, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        do {
            float top = rc.top + 10.0f;
            if (!ch.title.empty()) {
                draw_text_c(utf8_to_wide(ch.title), D2D1::RectF(rc.left + 12, top, rc.right - 12, top + 22), br_text_, txt_chart_title_);
                top += 26.0f;
            }
            const bool is_pie = (ch.type == aegis::ChartType::Pie || ch.type == aegis::ChartType::Doughnut);
            const bool is_donut = (ch.type == aegis::ChartType::Doughnut);
            const bool is_stacked = (ch.type == aegis::ChartType::StackedColumn);
            const bool is_line = (ch.type == aegis::ChartType::Line);
            const bool is_area = (ch.type == aegis::ChartType::Area);
            const bool horiz = (ch.type == aegis::ChartType::Bar);
            const size_t nser = is_pie ? std::min<size_t>(cd.series.size(), 1) : cd.series.size();
            const size_t ncat = cd.categories.size();

            // Centered, DirectWrite-measured legend at bottom (zero Korean truncation/overlap)
            float legend_h = 0.0f;
            const size_t leg_items = ch.show_legend ? (is_pie ? std::min<size_t>(ncat, 10) : std::min<size_t>(nser, 10)) : 0;
            if (leg_items > 0) {
                legend_h = 24.0f;
                const float ly = rc.bottom - legend_h + 2.0f;
                struct LegItem { std::wstring name; float tw; uint32_t rgb; };
                std::vector<LegItem> items;
                float total_w = 0.0f;
                const float avail_w = std::max(40.0f, (rc.right - rc.left) - 24.0f);
                for (size_t i = 0; i < leg_items; ++i) {
                    std::wstring nm = utf8_to_wide(is_pie ? cd.categories[i] : cd.series[i].name);
                    if (nm.empty()) nm = L"-";
                    float tw = std::min(120.0f, measure_text_w(nm, txt_chart_axis_l_) + 4.0f);
                    float item_w = 14.0f + tw + 12.0f;
                    if (!items.empty() && total_w + item_w > avail_w) break;
                    items.push_back({std::move(nm), tw, pal[i % 10]});
                    total_w += item_w;
                }
                float lx = rc.left + ((rc.right - rc.left) - std::max(0.0f, total_w - 12.0f)) * 0.5f;
                for (const auto& it : items) {
                    rt_->FillRoundedRectangle(D2D1::RoundedRect({lx, ly + 5.0f, lx + 9.0f, ly + 14.0f}, 2.5f, 2.5f), dyn_brush(it.rgb));
                    draw_text_c(it.name, D2D1::RectF(lx + 13.0f, ly, lx + 13.0f + it.tw, ly + 19.0f), br_muted_, txt_chart_axis_l_);
                    lx += 14.0f + it.tw + 12.0f;
                }
            }

            if (nser == 0 || ncat == 0) {
                const wchar_t* msg = cd.has_encrypted ? L"🔒 암호화된 열은 잠금 해제 후 차트에 표시됩니다" : L"표시할 데이터가 없습니다";
                draw_text_c(msg, D2D1::RectF(rc.left + 12, top, rc.right - 12, rc.bottom - legend_h - 8), br_muted_, txt_chart_axis_c_);
                break;
            }

            if (is_pie) {
                const D2D1_RECT_F plot = D2D1::RectF(rc.left + 14.0f, top + 4.0f, rc.right - 14.0f, rc.bottom - legend_h - 8.0f);
                if (plot.right - plot.left < 40 || plot.bottom - plot.top < 30) break;
                double total = 0.0;
                for (const auto& v : cd.series[0].values) if (v && *v > 0) total += *v;
                if (total <= 0.0) {
                    const wchar_t* msg = cd.has_encrypted ? L"🔒 암호화된 열은 잠금 해제 후 표시됩니다" : L"원형/도넛 차트는 0보다 큰 양수 값이 필요합니다";
                    draw_text_c(msg, plot, br_muted_, txt_chart_axis_c_);
                    break;
                }
                const float r = std::max(12.0f, std::min(plot.right - plot.left, plot.bottom - plot.top) * 0.5f - 8.0f);
                const float inner_r = is_donut ? r * 0.55f : 0.0f;
                const D2D1_POINT_2F c = D2D1::Point2F((plot.left + plot.right) * 0.5f, (plot.top + plot.bottom) * 0.5f);
                // Determine hovered slice by polar coordinates
                int hov_slice = -1;
                if (can_hover) {
                    const float dx = pointer_x_ - c.x;
                    const float dy = pointer_y_ - c.y;
                    const float dist = std::hypot(dx, dy);
                    if (dist >= inner_r && dist <= r + 4.0f) {
                        double deg = std::atan2(dy, dx) * 180.0 / 3.14159265358979;
                        if (deg < -90.0) deg += 360.0;
                        double a_chk = -90.0;
                        for (size_t i = 0; i < cd.series[0].values.size(); ++i) {
                            const auto& v = cd.series[0].values[i];
                            if (!v || *v <= 0) continue;
                            const double sw = *v / total * 360.0;
                            if (deg >= a_chk && deg <= a_chk + sw) { hov_slice = static_cast<int>(i); break; }
                            a_chk += sw;
                        }
                    }
                }
                double angle = -90.0;
                for (size_t i = 0; i < cd.series[0].values.size(); ++i) {
                    const auto& v = cd.series[0].values[i];
                    if (!v || *v <= 0) continue;
                    const double sweep = *v / total * 360.0;
                    const double a0 = angle * 3.14159265358979 / 180.0;
                    const double a1 = (angle + sweep) * 3.14159265358979 / 180.0;
                    const double am = (angle + sweep * 0.5) * 3.14159265358979 / 180.0;
                    const bool is_hov = (static_cast<int>(i) == hov_slice);
                    const float off = is_hov ? 5.0f : 0.0f;
                    const D2D1_POINT_2F sc = D2D1::Point2F(c.x + off * static_cast<float>(std::cos(am)), c.y + off * static_cast<float>(std::sin(am)));
                    const uint32_t srgb = pal[i % 10];
                    ID2D1PathGeometry* geo = nullptr;
                    if (SUCCEEDED(d2d_factory_->CreatePathGeometry(&geo)) && geo) {
                        ID2D1GeometrySink* sink = nullptr;
                        if (SUCCEEDED(geo->Open(&sink)) && sink) {
                            sink->BeginFigure(sc, D2D1_FIGURE_BEGIN_FILLED);
                            sink->AddLine({sc.x + r * static_cast<float>(std::cos(a0)), sc.y + r * static_cast<float>(std::sin(a0))});
                            if (sweep >= 359.99) {
                                const double ah = a0 + 3.14159265358979;
                                sink->AddArc(D2D1::ArcSegment({sc.x + r * static_cast<float>(std::cos(ah)), sc.y + r * static_cast<float>(std::sin(ah))},
                                                              {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
                            }
                            sink->AddArc(D2D1::ArcSegment({sc.x + r * static_cast<float>(std::cos(a1)), sc.y + r * static_cast<float>(std::sin(a1))},
                                                          {r, r}, 0, D2D1_SWEEP_DIRECTION_CLOCKWISE,
                                                          (sweep > 180.0 && sweep < 359.99) ? D2D1_ARC_SIZE_LARGE : D2D1_ARC_SIZE_SMALL));
                            sink->EndFigure(D2D1_FIGURE_END_CLOSED);
                            sink->Close();
                            sink->Release();
                        }
                        rt_->FillGeometry(geo, dyn_brush(srgb));
                        rt_->DrawGeometry(geo, dyn_brush(card_rgb), 2.0f);
                        geo->Release();
                    }
                    if (sweep > 16.0) {
                        const float label_r = is_donut ? (r + inner_r) * 0.5f : r * 0.64f;
                        const float lx = sc.x + label_r * static_cast<float>(std::cos(am));
                        const float ly = sc.y + label_r * static_cast<float>(std::sin(am));
                        wchar_t pct[32];
                        swprintf(pct, 32, L"%.0f%%", sweep / 3.6);
                        std::wstring ltxt = ch.show_data_labels ? (fmt_val(*v) + L" (" + pct + L")") : std::wstring(pct);
                        const uint32_t txt_rgb = luminance(srgb) > 0.58f ? 0x111827 : 0xFFFFFF;
                        draw_text_c(ltxt, D2D1::RectF(lx - 42, ly - 9, lx + 42, ly + 9), dyn_brush(txt_rgb), txt_chart_val_);
                    }
                    if (is_hov) {
                        has_hover = true;
                        hover_pt = {pointer_x_, pointer_y_};
                        hover_rgb = srgb;
                        hover_title = utf8_to_wide(i < cd.categories.size() ? cd.categories[i] : "");
                        wchar_t pb[24];
                        swprintf(pb, 24, L" (%.1f%%)", sweep / 3.6);
                        hover_value = fmt_val(*v) + pb;
                    }
                    angle += sweep;
                }
                if (is_donut) {
                    rt_->FillEllipse(D2D1::Ellipse(c, inner_r, inner_r), dyn_brush(card_rgb));
                    if (inner_r >= 26.0f) {
                        draw_text_c(L"합계", D2D1::RectF(c.x - inner_r + 4, c.y - 17, c.x + inner_r - 4, c.y - 2), br_muted_, txt_chart_axis_c_);
                        draw_text_c(fmt_val(total), D2D1::RectF(c.x - inner_r + 4, c.y - 1, c.x + inner_r - 4, c.y + 17), br_text_, txt_kpi_val_);
                    }
                }
                break;
            }

            // Compute value bounds (stacked uses cumulative positive/negative sums per category)
            double vmin = 0.0, vmax = 0.0;
            bool any = false;
            if (is_stacked) {
                for (size_t i = 0; i < ncat; ++i) {
                    double pos_sum = 0.0, neg_sum = 0.0;
                    for (size_t s = 0; s < nser; ++s) {
                        if (i >= cd.series[s].values.size() || !cd.series[s].values[i]) continue;
                        const double v = *cd.series[s].values[i];
                        if (v >= 0.0) pos_sum += v;
                        else neg_sum += v;
                        any = true;
                    }
                    vmin = std::min(vmin, neg_sum);
                    vmax = std::max(vmax, pos_sum);
                }
            } else {
                for (size_t s = 0; s < nser; ++s) {
                    for (const auto& v : cd.series[s].values) {
                        if (!v) continue;
                        vmin = any ? std::min(vmin, *v) : std::min(0.0, *v);
                        vmax = any ? std::max(vmax, *v) : std::max(0.0, *v);
                        any = true;
                    }
                }
            }
            if (!any) {
                const wchar_t* msg = cd.has_encrypted ? L"🔒 암호화된 열은 잠금 해제 후 차트에 표시됩니다" : L"표시할 숫자 데이터가 없습니다";
                draw_text_c(msg, D2D1::RectF(rc.left + 12, top, rc.right - 12, rc.bottom - legend_h - 8), br_muted_, txt_chart_axis_c_);
                break;
            }
            if (vmax == vmin) vmax = vmin + 1.0;
            const double raw_step = (vmax - vmin) / 5.0;
            const double mag = std::pow(10.0, std::floor(std::log10(raw_step)));
            const double norm = raw_step / mag;
            const double step = (norm <= 1 ? 1 : norm <= 2 ? 2 : norm <= 5 ? 5 : 10) * mag;
            vmin = std::floor(vmin / step) * step;
            vmax = std::ceil(vmax / step) * step;
            if (ch.show_data_labels && !horiz && vmax > 0) {
                // Extra headroom so top value labels never collide with the chart title
                vmax += step * 0.25;
            }

            // Dynamic left margin measured from actual axis / category labels
            float left_pad = 44.0f;
            if (horiz) {
                for (size_t i = 0; i < ncat; ++i) {
                    left_pad = std::max(left_pad, measure_text_w(utf8_to_wide(cd.categories[i]), txt_chart_axis_r_) + 14.0f);
                }
                left_pad = std::min(left_pad, std::max(60.0f, (rc.right - rc.left) * 0.30f));
            } else {
                for (double t = vmin; t <= vmax + step * 0.01; t += step) {
                    left_pad = std::max(left_pad, measure_text_w(fmt_axis(t, step), txt_chart_axis_r_) + 14.0f);
                }
                left_pad = std::clamp(left_pad, 44.0f, 96.0f);
            }
            const float right_pad = (horiz && ch.show_data_labels) ? 54.0f : 16.0f;
            const float top_pad = top + (ch.show_data_labels && !horiz ? 14.0f : 6.0f);
            const D2D1_RECT_F plot = D2D1::RectF(rc.left + left_pad, top_pad, rc.right - right_pad, rc.bottom - legend_h - 24.0f);
            if (plot.right - plot.left < 40 || plot.bottom - plot.top < 30) break;

            auto vpos = [&](double v) -> float {
                const double t = (v - vmin) / (vmax - vmin);
                return horiz ? plot.left + static_cast<float>(t) * (plot.right - plot.left)
                             : plot.bottom - static_cast<float>(t) * (plot.bottom - plot.top);
            };

            // Value axis gridlines (subtle dashed lines) + crisp tick labels
            ID2D1SolidColorBrush* grid_br = alpha_brush(light_theme_ ? 0x94A3B8 : 0x64748B, light_theme_ ? 0.32f : 0.30f);
            for (int ti = 0; ti <= 24; ++ti) {
                const double t = vmin + step * static_cast<double>(ti);
                if (t > vmax + step * 0.05) break;
                const float p = snap_half(vpos(t));
                if (horiz) {
                    if (ch.show_gridlines && p >= plot.left - 1 && p <= plot.right + 1)
                        rt_->DrawLine({p, plot.top}, {p, plot.bottom}, grid_br, 1.0f, dash_stroke_);
                    draw_text_c(fmt_axis(t, step), D2D1::RectF(p - 34, plot.bottom + 4, p + 34, plot.bottom + 20), br_muted_, txt_chart_axis_c_);
                } else {
                    if (ch.show_gridlines && p >= plot.top - 1 && p <= plot.bottom + 1)
                        rt_->DrawLine({plot.left, p}, {plot.right, p}, grid_br, 1.0f, dash_stroke_);
                    draw_text_c(fmt_axis(t, step), D2D1::RectF(rc.left + 4, p - 8, plot.left - 6, p + 8), br_muted_, txt_chart_axis_r_);
                }
            }

            const float span = horiz ? (plot.bottom - plot.top) : (plot.right - plot.left);
            const float group = span / static_cast<float>(ncat);

            // Category axis labels with smart striding so dense charts stay legible
            const size_t cat_stride = horiz ? std::max<size_t>(1, static_cast<size_t>(std::ceil(18.0f / std::max(1.0f, group))))
                                            : std::max<size_t>(1, static_cast<size_t>(std::ceil(42.0f / std::max(1.0f, group))));
            for (size_t i = 0; i < ncat; i += cat_stride) {
                const float c0 = (horiz ? plot.top : plot.left) + group * static_cast<float>(i);
                std::wstring lbl = utf8_to_wide(cd.categories[i]);
                if (horiz) {
                    draw_text_c(lbl, D2D1::RectF(rc.left + 4, c0 + group * 0.5f - 9, plot.left - 6, c0 + group * 0.5f + 9), br_muted_, txt_chart_axis_r_);
                } else {
                    const float lw = std::max(group, 42.0f);
                    const float cx = c0 + group * 0.5f;
                    draw_text_c(lbl, D2D1::RectF(cx - lw * 0.5f, plot.bottom + 4, cx + lw * 0.5f, plot.bottom + 20), br_muted_, txt_chart_axis_c_);
                }
            }

            const float zero = vpos(0.0);

            if (is_line || is_area) {
                // Find hovered category column for crisp crosshair + nearest series point
                int hov_cat = -1;
                int hov_ser = -1;
                if (can_hover && inside(plot, pointer_x_, pointer_y_)) {
                    hov_cat = std::clamp(static_cast<int>((pointer_x_ - plot.left) / std::max(1.0f, group)), 0, static_cast<int>(ncat - 1));
                    float best_d = 1e9f;
                    for (size_t s = 0; s < nser; ++s) {
                        if (static_cast<size_t>(hov_cat) >= cd.series[s].values.size() || !cd.series[s].values[static_cast<size_t>(hov_cat)]) continue;
                        const float py = vpos(*cd.series[s].values[static_cast<size_t>(hov_cat)]);
                        const float d = std::abs(pointer_y_ - py);
                        if (d < best_d) { best_d = d; hov_ser = static_cast<int>(s); }
                    }
                    if (hov_ser >= 0) {
                        const float hx = snap_half(plot.left + group * (static_cast<float>(hov_cat) + 0.5f));
                        rt_->DrawLine({hx, plot.top}, {hx, plot.bottom}, alpha_brush(light_theme_ ? 0x475569 : 0xCBD5E1, 0.45f), 1.0f, dash_stroke_);
                    }
                }
                for (size_t s = 0; s < nser; ++s) {
                    const uint32_t srgb = pal[s % 10];
                    // Area gradient fill (full Area chart, or subtle 12% wash for single-series Line chart)
                    const bool draw_fill_area = is_area || (is_line && nser == 1);
                    if (draw_fill_area && d2d_factory_) {
                        size_t i = 0;
                        while (i < ncat) {
                            while (i < ncat && (i >= cd.series[s].values.size() || !cd.series[s].values[i])) ++i;
                            size_t seg_start = i;
                            while (i < ncat && i < cd.series[s].values.size() && cd.series[s].values[i]) ++i;
                            if (i - seg_start >= 2) {
                                ID2D1PathGeometry* ageo = nullptr;
                                if (SUCCEEDED(d2d_factory_->CreatePathGeometry(&ageo)) && ageo) {
                                    ID2D1GeometrySink* sink = nullptr;
                                    if (SUCCEEDED(ageo->Open(&sink)) && sink) {
                                        const float x_first = plot.left + group * (static_cast<float>(seg_start) + 0.5f);
                                        const float x_last = plot.left + group * (static_cast<float>(i - 1) + 0.5f);
                                        sink->BeginFigure({x_first, zero}, D2D1_FIGURE_BEGIN_FILLED);
                                        for (size_t k = seg_start; k < i; ++k) {
                                            sink->AddLine({plot.left + group * (static_cast<float>(k) + 0.5f), vpos(*cd.series[s].values[k])});
                                        }
                                        sink->AddLine({x_last, zero});
                                        sink->EndFigure(D2D1_FIGURE_END_CLOSED);
                                        sink->Close();
                                        sink->Release();
                                    }
                                    D2D1_GRADIENT_STOP stops[2] = {
                                        {0.0f, D2D1::ColorF(srgb, is_area ? 0.34f : 0.13f)},
                                        {1.0f, D2D1::ColorF(srgb, 0.02f)}
                                    };
                                    ID2D1GradientStopCollection* gsc = nullptr;
                                    if (SUCCEEDED(rt_->CreateGradientStopCollection(stops, 2, &gsc)) && gsc) {
                                        ID2D1LinearGradientBrush* lgb = nullptr;
                                        if (SUCCEEDED(rt_->CreateLinearGradientBrush(
                                                D2D1::LinearGradientBrushProperties({plot.left, plot.top}, {plot.left, plot.bottom}), gsc, &lgb)) && lgb) {
                                            rt_->FillGeometry(ageo, lgb);
                                            lgb->Release();
                                        }
                                        gsc->Release();
                                    }
                                    ageo->Release();
                                }
                            }
                        }
                    }
                    // Polyline + ringed markers
                    bool have_prev = false;
                    D2D1_POINT_2F prev{};
                    for (size_t i = 0; i < ncat; ++i) {
                        if (i >= cd.series[s].values.size() || !cd.series[s].values[i]) { have_prev = false; continue; }
                        const double val = *cd.series[s].values[i];
                        D2D1_POINT_2F p = {plot.left + group * (static_cast<float>(i) + 0.5f), vpos(val)};
                        if (have_prev) rt_->DrawLine(prev, p, dyn_brush(srgb), 2.4f);
                        prev = p;
                        have_prev = true;
                    }
                    const bool show_dots = (group >= 12.0f);
                    for (size_t i = 0; i < ncat; ++i) {
                        if (i >= cd.series[s].values.size() || !cd.series[s].values[i]) continue;
                        const double val = *cd.series[s].values[i];
                        D2D1_POINT_2F p = {plot.left + group * (static_cast<float>(i) + 0.5f), vpos(val)};
                        const bool is_hov = (static_cast<int>(i) == hov_cat && static_cast<int>(s) == hov_ser);
                        if (is_hov) {
                            rt_->FillEllipse(D2D1::Ellipse(p, 7.5f, 7.5f), alpha_brush(srgb, 0.24f));
                            rt_->FillEllipse(D2D1::Ellipse(p, 4.8f, 4.8f), dyn_brush(card_rgb));
                            rt_->FillEllipse(D2D1::Ellipse(p, 3.6f, 3.6f), dyn_brush(srgb));
                            has_hover = true;
                            hover_pt = p;
                            hover_rgb = srgb;
                            hover_title = utf8_to_wide((nser > 1 ? cd.series[s].name + " · " : "") + cd.categories[i]);
                            hover_value = fmt_val(val);
                        } else if (show_dots) {
                            rt_->FillEllipse(D2D1::Ellipse(p, 4.4f, 4.4f), dyn_brush(card_rgb));
                            rt_->FillEllipse(D2D1::Ellipse(p, 3.1f, 3.1f), dyn_brush(srgb));
                        }
                        if (ch.show_data_labels && (i % cat_stride == 0)) {
                            draw_text_c(fmt_val(val), D2D1::RectF(p.x - 40, p.y - 19, p.x + 40, p.y - 4), br_text_, txt_chart_val_);
                        }
                    }
                }
            } else if (is_stacked) {
                const float bw = std::clamp(group * 0.62f, 4.0f, 64.0f);
                for (size_t i = 0; i < ncat; ++i) {
                    const float x0 = plot.left + group * static_cast<float>(i) + (group - bw) * 0.5f;
                    double pos_acc = 0.0, neg_acc = 0.0;
                    int last_pos = -1, last_neg = -1;
                    for (size_t s = 0; s < nser; ++s) {
                        if (i >= cd.series[s].values.size() || !cd.series[s].values[i]) continue;
                        if (*cd.series[s].values[i] >= 0.0) last_pos = static_cast<int>(s);
                        else last_neg = static_cast<int>(s);
                    }
                    for (size_t s = 0; s < nser; ++s) {
                        if (i >= cd.series[s].values.size() || !cd.series[s].values[i]) continue;
                        const double val = *cd.series[s].values[i];
                        const bool pos = val >= 0.0;
                        const double base = pos ? pos_acc : neg_acc;
                        const double top_v = base + val;
                        if (pos) pos_acc = top_v;
                        else neg_acc = top_v;
                        const float y_base = vpos(base);
                        const float y_top = vpos(top_v);
                        D2D1_RECT_F br = {x0, std::min(y_base, y_top), x0 + bw, std::max(y_base, y_top)};
                        const bool is_hov = can_hover && inside(br, pointer_x_, pointer_y_);
                        const uint32_t srgb = pal[s % 10];
                        const bool round_tip = (pos && static_cast<int>(s) == last_pos) || (!pos && static_cast<int>(s) == last_neg);
                        draw_tip_rounded_bar(br, false, pos, round_tip ? 3.5f : 0.0f, dyn_brush(srgb), is_hov);
                        if (is_hov) {
                            has_hover = true;
                            hover_pt = {(br.left + br.right) * 0.5f, br.top};
                            hover_rgb = srgb;
                            hover_title = utf8_to_wide(cd.series[s].name + " · " + cd.categories[i]);
                            hover_value = fmt_val(val);
                        }
                    }
                    if (ch.show_data_labels && pos_acc > 0.0) {
                        const float yt = vpos(pos_acc);
                        draw_text_c(fmt_val(pos_acc), D2D1::RectF(x0 - 24, yt - 17, x0 + bw + 24, yt - 2), br_text_, txt_chart_val_);
                    }
                }
            } else {
                // Clustered Column or Horizontal Bar
                const float group_fill = (nser == 1) ? 0.58f : 0.76f;
                const float gap = (nser > 1) ? 2.0f : 0.0f;
                const float raw_bar = (group * group_fill - gap * static_cast<float>(nser - 1)) / static_cast<float>(nser);
                const float bar = std::clamp(raw_bar, 2.0f, 64.0f);
                const float cluster_w = bar * static_cast<float>(nser) + gap * static_cast<float>(nser - 1);
                for (size_t i = 0; i < ncat; ++i) {
                    const float c_start = (horiz ? plot.top : plot.left) + group * static_cast<float>(i) + (group - cluster_w) * 0.5f;
                    for (size_t s = 0; s < nser; ++s) {
                        if (i >= cd.series[s].values.size() || !cd.series[s].values[i]) continue;
                        const double val = *cd.series[s].values[i];
                        const float c0 = c_start + (bar + gap) * static_cast<float>(s);
                        const float p = vpos(val);
                        D2D1_RECT_F br = horiz ? D2D1::RectF(std::min(zero, p), c0, std::max(zero, p), c0 + bar)
                                               : D2D1::RectF(c0, std::min(zero, p), c0 + bar, std::max(zero, p));
                        const bool is_hov = can_hover && inside(br, pointer_x_, pointer_y_);
                        // For single-series Column/Bar, use clean primary Emerald; multi-series uses palette
                        const uint32_t srgb = pal[s % 10];
                        draw_tip_rounded_bar(br, horiz, val >= 0.0, 3.5f, dyn_brush(srgb), is_hov);
                        if (ch.show_data_labels && (i % cat_stride == 0)) {
                            std::wstring vl = fmt_val(val);
                            if (horiz) {
                                const float lx = val >= 0.0 ? (br.right + 4.0f) : (br.left - 54.0f);
                                draw_text_c(vl, D2D1::RectF(lx, br.top - 2, lx + 50.0f, br.bottom + 2), br_text_,
                                            val >= 0.0 ? txt_chart_axis_l_ : txt_chart_axis_r_);
                            } else {
                                const float ly = val >= 0.0 ? (br.top - 16.0f) : (br.bottom + 2.0f);
                                const float cx_bar = (br.left + br.right) * 0.5f;
                                draw_text_c(vl, D2D1::RectF(cx_bar - 44, ly, cx_bar + 44, ly + 15), br_text_, txt_chart_val_);
                            }
                        }
                        if (is_hov) {
                            has_hover = true;
                            hover_pt = horiz ? D2D1::Point2F(br.right, (br.top + br.bottom) * 0.5f)
                                             : D2D1::Point2F((br.left + br.right) * 0.5f, br.top);
                            hover_rgb = srgb;
                            hover_title = utf8_to_wide((nser > 1 ? cd.series[s].name + " · " : "") + cd.categories[i]);
                            hover_value = fmt_val(val);
                        }
                    }
                }
            }

            // Crisp baseline axis at zero
            const float z_snap = snap_half(zero);
            rt_->DrawLine(horiz ? D2D1::Point2F(z_snap, plot.top) : D2D1::Point2F(plot.left, z_snap),
                          horiz ? D2D1::Point2F(z_snap, plot.bottom) : D2D1::Point2F(plot.right, z_snap),
                          br_grid_strong_, 1.2f);
        } while (false);

        // Interactive hover callout tooltip inside chart card
        if (has_hover) {
            const float w1 = measure_text_w(hover_title, txt_chart_axis_l_) + 26.0f;
            const float w2 = measure_text_w(hover_value, txt_kpi_val_) + 18.0f;
            const float tw = std::clamp(std::max(w1, w2), 84.0f, std::max(84.0f, (rc.right - rc.left) - 16.0f));
            const float th = 38.0f;
            float tx = std::clamp(hover_pt.x - tw * 0.5f, rc.left + 6.0f, rc.right - tw - 6.0f);
            float ty = hover_pt.y - th - 10.0f;
            if (ty < rc.top + 6.0f) ty = std::min(hover_pt.y + 12.0f, rc.bottom - th - 6.0f);
            D2D1_RECT_F tip = {tx, ty, tx + tw, ty + th};
            rt_->FillRoundedRectangle(D2D1::RoundedRect({tip.left + 1, tip.top + 2, tip.right + 1, tip.bottom + 2}, 6, 6), alpha_brush(0x000000, 0.16f));
            rt_->FillRoundedRectangle(D2D1::RoundedRect(tip, 6, 6), dyn_brush(light_theme_ ? 0x1E293B : 0x0B111A));
            rt_->DrawRoundedRectangle(D2D1::RoundedRect(tip, 6, 6), dyn_brush(hover_rgb), 1.0f);
            rt_->FillEllipse(D2D1::Ellipse({tip.left + 11.0f, tip.top + 11.0f}, 3.5f, 3.5f), dyn_brush(hover_rgb));
            draw_text_c(hover_title, D2D1::RectF(tip.left + 19, tip.top + 3, tip.right - 6, tip.top + 19), dyn_brush(0xCBD5E1), txt_chart_axis_l_);
            draw_text_c(hover_value, D2D1::RectF(tip.left + 10, tip.top + 18, tip.right - 6, tip.bottom - 3), dyn_brush(0xFFFFFF), txt_kpi_val_);
        }
        rt_->PopAxisAlignedClip();

        // Excel-style 8-point selection handles around the selected chart card
        if (selected) {
            const float mx = (rc.left + rc.right) * 0.5f;
            const float my = (rc.top + rc.bottom) * 0.5f;
            const D2D1_POINT_2F pts[8] = {
                {rc.left, rc.top}, {mx, rc.top}, {rc.right, rc.top},
                {rc.left, my}, {rc.right, my},
                {rc.left, rc.bottom}, {mx, rc.bottom}, {rc.right, rc.bottom}
            };
            for (int k = 0; k < 8; ++k) {
                const bool is_br = (k == 7);
                const float r = is_br ? 4.8f : 3.6f;
                rt_->FillEllipse(D2D1::Ellipse(pts[k], r, r), is_br ? br_sel_border_ : br_card_);
                rt_->DrawEllipse(D2D1::Ellipse(pts[k], r, r), is_br ? br_bg_ : br_sel_border_, 1.5f);
            }
        }
    }

    // Function argument hint under the formula editor: "VLOOKUP(찾을_값, 범위, 열_번호, [정확히_일치])"
    // with the argument at the caret in bold
    // ================= Formula X-Ray =================
    void toggle_xray() {
        xray_ = !xray_;
        xray_rev_ = 0;
        status_msg_ = xray_ ? "수식 X-Ray 켜짐: 선행 셀(파랑) · 후행 셀(초록) · 순환(빨간 선) · 병목(빨간 칸, 재계산 상위 5%)"
                            : "수식 X-Ray 꺼짐";
        if (hwnd_) InvalidateRect(hwnd_, nullptr, FALSE);
    }

    void refresh_xray() {
        if (xray_rev_ == wb_.revision() && xray_sheet_ == active_sheet_ && xray_cell_ == active_) return;
        xray_rev_ = wb_.revision();
        xray_sheet_ = active_sheet_;
        xray_cell_ = active_;
        xray_lin_ = wb_.formula_lineage(active_sheet_, active_, 3, 600);
        xray_slow_.clear();
        xray_threshold_us_ = -1.0;
        for (const auto& t : wb_.dag().slowest(0.05)) {
            xray_slow_.insert(t.key);
            if (xray_threshold_us_ < 0 || t.us < xray_threshold_us_) xray_threshold_us_ = t.us;
        }
    }

    ID2D1SolidColorBrush* alpha_brush(uint32_t rgb, float a) {
        br_dyn_->SetColor(D2D1::ColorF(rgb, a));
        return br_dyn_;
    }

    // Arc from a to b. Arrows bend to the left of their direction (rightward ones arc up,
    // leftward ones arc down), so A->B and B->A never overlap and a cycle reads as a loop.
    void draw_arrow(D2D1_POINT_2F a, D2D1_POINT_2F b, uint32_t rgb, float w, const D2D1_RECT_F& area) {
        float dx = b.x - a.x, dy = b.y - a.y;
        const float len = std::sqrt(dx * dx + dy * dy);
        if (len < 2.0f) return;
        const float ux = dx / len, uy = dy / len;
        const float bend = std::clamp(len * 0.22f, 10.0f, 70.0f);
        D2D1_POINT_2F ctrl{(a.x + b.x) / 2 + uy * bend, (a.y + b.y) / 2 - ux * bend};
        // An arc whose apex (half-way to the control point) would leave the grid, e.g. above
        // row 1, bends the other way instead
        const float apex_x = (a.x + b.x) / 4 + ctrl.x / 2, apex_y = (a.y + b.y) / 4 + ctrl.y / 2;
        if (apex_y < area.top + 3 || apex_y > area.bottom - 3 || apex_x < area.left + 3 || apex_x > area.right - 3)
            ctrl = D2D1::Point2F((a.x + b.x) / 2 - uy * bend, (a.y + b.y) / 2 + ux * bend);
        auto* br = alpha_brush(rgb, 0.9f);
        rt_->FillEllipse(D2D1::Ellipse(a, 3.5f, 3.5f), br);
        ID2D1PathGeometry* geo = nullptr;
        ID2D1GeometrySink* sink = nullptr;
        bool drawn = false;
        if (SUCCEEDED(d2d_factory_->CreatePathGeometry(&geo)) && geo && SUCCEEDED(geo->Open(&sink)) && sink) {
            sink->BeginFigure(a, D2D1_FIGURE_BEGIN_HOLLOW);
            sink->AddQuadraticBezier(D2D1::QuadraticBezierSegment(ctrl, b));
            sink->EndFigure(D2D1_FIGURE_END_OPEN);
            if (SUCCEEDED(sink->Close())) {
                rt_->DrawGeometry(geo, br, w);
                drawn = true;
            }
        }
        if (sink) sink->Release();
        if (geo) geo->Release();
        if (!drawn) rt_->DrawLine(a, b, br, w);
        // Head follows the curve's tangent at b (from the control point)
        float tx = b.x - (drawn ? ctrl.x : a.x), ty = b.y - (drawn ? ctrl.y : a.y);
        const float tl = std::max(0.001f, std::sqrt(tx * tx + ty * ty));
        tx /= tl;
        ty /= tl;
        const D2D1_POINT_2F l{b.x - tx * 10 - ty * 5, b.y - ty * 10 + tx * 5};
        const D2D1_POINT_2F r{b.x - tx * 10 + ty * 5, b.y - ty * 10 - tx * 5};
        rt_->DrawLine(b, l, br, w + 0.4f);
        rt_->DrawLine(b, r, br, w + 0.4f);
    }

    void draw_xray(float grid_right, float grid_bottom) {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        refresh_xray();
        const auto& L = xray_lin_;
        const std::string here = aegis::ascii_lower(active_sheet_);
        auto on_sheet = [&](const aegis::FullCellKey& k) { return aegis::ascii_lower(k.sheet) == here; };
        // Keep far-away rows from turning into enormous rectangles (whole-column ranges)
        const uint64_t row_cap = std::max<uint64_t>(sh->max_row, scroll_row_ + last_vis_rows_) + 2;
        auto rect_of = [&](Coord s, Coord e) {
            e.row = std::max(s.row, std::min(e.row, row_cap));
            return range_rect(s, e);
        };
        auto centre = [&](Coord c) {
            const auto rc = rect_of(c, c);
            return D2D1::Point2F((rc.left + rc.right) / 2, (rc.top + rc.bottom) / 2);
        };
        const D2D1_RECT_F body = D2D1::RectF(64.0f, body_top(), grid_right, grid_bottom); // 64 = row header width
        rt_->PushAxisAlignedClip(body, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

        // Bottleneck cells: slowest 5% of formula recalculations
        for (const auto& k : xray_slow_) {
            if (!on_sheet(k)) continue;
            const auto rc = rect_of(k.coord, k.coord);
            if (rc.bottom < body.top || rc.top > body.bottom || rc.right < body.left || rc.left > body.right) continue;
            rt_->FillRectangle(rc, alpha_brush(0xDC2626, 0.20f));
            rt_->DrawRectangle(rc, alpha_brush(0xDC2626, 0.85f), 1.5f);
        }

        std::unordered_set<aegis::FullCellKey, aegis::FullCellKeyHash> upstream{L.center};
        for (const auto& n : L.precedents) {
            if (!n.is_range) upstream.insert(n.key);
            if (n.is_range && on_sheet(n.key)) {
                const auto rc = rect_of(n.key.coord, n.range_end);
                rt_->FillRectangle(rc, alpha_brush(0x2563EB, 0.07f));
                rt_->DrawRectangle(rc, alpha_brush(0x2563EB, 0.85f), 1.5f, dash_stroke_);
            }
        }
        std::set<std::pair<aegis::FullCellKey, aegis::FullCellKey>> cyc_edges;
        for (size_t i = 0; i + 1 < L.cycle_path.size(); ++i) cyc_edges.insert({L.cycle_path[i], L.cycle_path[i + 1]});

        size_t off_sheet = 0;
        std::set<std::pair<aegis::FullCellKey, aegis::FullCellKey>> drawn;
        for (const auto& e : L.edges) {
            if (!drawn.insert({e.from, e.to}).second) continue;
            if (!on_sheet(e.from) || !on_sheet(e.to)) {
                ++off_sheet;
                continue;
            }
            const bool cyc = cyc_edges.count({e.from, e.to}) > 0;
            const bool up = upstream.count(e.to) > 0;
            const uint32_t color = cyc ? 0xDC2626 : up ? 0x2563EB : 0x16A34A;
            draw_arrow(centre(e.from.coord), centre(e.to.coord), color, cyc ? 2.4f : 1.6f, body);
        }
        const auto crc = rect_of(L.center.coord, L.center.coord);
        rt_->DrawRectangle(crc, alpha_brush(0x7C3AED, 1.0f), 2.5f);
        rt_->PopAxisAlignedClip();

        // Summary card in the top-right corner of the grid
        auto fmt_us = [](double us) {
            char b[32];
            std::snprintf(b, sizeof b, us < 10 ? "%.2fµs" : us < 1000 ? "%.1fµs" : "%.0fµs", us);
            return std::string(b);
        };
        std::vector<std::string> lines;
        lines.push_back("수식 X-Ray · " + L.center.coord.to_a1() + (L.center_has_formula ? "" : " (값 셀)"));
        std::string l2 = "선행 " + std::to_string(L.precedents.size()) + " · 후행 " + std::to_string(L.dependents.size());
        if (L.center_eval_us >= 0) l2 = "재계산 " + fmt_us(L.center_eval_us) + " · " + l2;
        if (off_sheet) l2 += " · 다른 시트 " + std::to_string(off_sheet);
        lines.push_back(l2);
        if (!L.cycle_path.empty()) {
            std::string p;
            for (size_t i = 0; i < L.cycle_path.size() && i < 6; ++i) p += (i ? " → " : "") + L.cycle_path[i].coord.to_a1();
            if (L.cycle_path.size() > 6) p += " → …";
            lines.push_back((L.in_cycle ? "순환 참조: " : "후행 순환: ") + p);
        } else {
            lines.push_back("순환 참조 없음");
        }
        lines.push_back(xray_threshold_us_ >= 0 ? "병목(상위 5%) ≥ " + fmt_us(xray_threshold_us_) + " · 빨간 칸"
                                                 : "아직 재계산 시간 기록 없음");
        if (L.truncated) lines.push_back("노드가 많아 일부만 표시");
        // Bottom-right corner, or top-right when the selected cell sits in the lower half
        const float cw = 330.f, ch = 12.f + 19.f * float(lines.size());
        const bool low = (crc.top + crc.bottom) / 2 > (body.top + body.bottom) / 2;
        const float top = low ? body.top + 8 : body.bottom - ch - 10;
        const D2D1_RECT_F card = D2D1::RectF(grid_right - cw - 12, top, grid_right - 12, top + ch);
        rt_->FillRoundedRectangle(D2D1::RoundedRect(card, 6, 6), alpha_brush(0x111827, 0.86f));
        float y = card.top + 6;
        for (size_t i = 0; i < lines.size(); ++i) {
            const auto w = utf8_to_wide(lines[i]);
            rt_->DrawText(w.c_str(), static_cast<UINT32>(w.size()), txt_small_, D2D1::RectF(card.left + 10, y, card.right - 8, y + 19),
                          alpha_brush(i == 0 ? 0xFFFFFF : (L.in_cycle && i == 2) ? 0xFCA5A5 : 0xE5E7EB, 1.0f),
                          D2D1_DRAW_TEXT_OPTIONS_CLIP);
            y += 19;
        }
    }

    // ================= Exchange rates & column contracts =================
    void fx_rates_dialog() {
        std::string text;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            text = wb_.fx_rates().to_text();
        }
        if (text.empty()) text = "# 예시 (맨 앞의 #을 지우면 적용됩니다)\n# 기준일 2026-01-31\n# 2026-01-31 USD KRW 1350.25\n";
        while (true) {
            auto edited = aegis::gui::prompt_multiline_dialog(
                hwnd_, L"환율 표 (ISO 4217 통화)",
                L"한 줄에 하나씩: 날짜 기준통화 상대통화 환율   (예: 2026-01-31 USD KRW 1350.25 → 1 USD = 1350.25 KRW)\n"
                L"'기준일 YYYY-MM-DD' = 날짜 없이 환산할 때 쓰는 날짜  ·  #으로 시작하는 줄은 무시\n"
                L"수식 =CONVERT_FX(금액, \"USD\", \"KRW\", [날짜])  ·  환율이 있으면 KRW+USD도 왼쪽 통화로 환산",
                text);
            if (!edited) return;
            std::string err;
            auto table = aegis::ExchangeRateTable::parse_text(*edited, err);
            if (!table) {
                MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"환율 표 오류", MB_ICONWARNING);
                text = *edited;
                continue;
            }
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            const size_t n = table->rates().size();
            wb_.set_fx_rates(std::move(*table));
            dirty_ = true;
            update_title();
            sync_formula_bar();
            status_msg_ = "환율 표를 적용했습니다 (" + std::to_string(n) + "개 환율, 모든 수식 재계산)";
            InvalidateRect(hwnd_, nullptr, FALSE);
            return;
        }
    }

    // Checks the active sheet against its column contracts and offers to quarantine violations.
    // Frozen header rows (View > freeze) are treated as headers and skipped.
    void contract_check_dialog(bool after_schema_edit = false) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        if (std::none_of(sh->columns.begin(), sh->columns.end(), [](const aegis::Column& c) { return c.schema.has_contract(); })) {
            if (!after_schema_edit)
                MessageBoxW(hwnd_, L"이 시트에는 데이터 계약이 있는 열이 없습니다.\n열 머리글을 오른쪽 클릭 > 열 설정에서 빈 값 금지·중복 금지·정규식·최소/최대를 지정하세요.",
                            L"열 계약 검사", MB_ICONINFORMATION);
            return;
        }
        const uint64_t header_rows = sh->frozen_rows;
        aegis::ContractReport rep;
        std::string err;
        if (!wb_.enforce_contract(active_sheet_, header_rows, false, rep, err)) {
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"열 계약 검사", MB_ICONWARNING);
            return;
        }
        if (rep.quarantined == 0) {
            status_msg_ = "열 계약 검사: " + std::to_string(rep.checked) + "행 모두 계약을 만족합니다";
            if (!after_schema_edit && !smoke_test_)
                MessageBoxW(hwnd_, utf8_to_wide(status_msg_).c_str(), L"열 계약 검사", MB_ICONINFORMATION);
            return;
        }
        std::string msg = std::to_string(rep.checked) + "행 중 " + std::to_string(rep.quarantined) + "행이 데이터 계약을 위반합니다.\n\n";
        for (size_t i = 0; i < rep.rows.size() && i < 5; ++i)
            msg += std::to_string(rep.rows[i].source_row) + "행: " + rep.rows[i].reason + "\n";
        if (rep.rows.size() > 5) msg += "...\n";
        msg += "\n위반 행을 '" + aegis::quarantine_sheet_name(active_sheet_) +
               "' 시트로 옮길까요? (원래 행 번호와 사유가 함께 기록되며, 실행 취소할 수 있습니다)";
        if (smoke_test_ || MessageBoxW(hwnd_, utf8_to_wide(msg).c_str(), L"열 계약 검사", MB_YESNO | MB_ICONQUESTION) != IDYES) {
            status_msg_ = "열 계약 위반 " + std::to_string(rep.quarantined) + "행 (격리하지 않음)";
            return;
        }
        if (!wb_.enforce_contract(active_sheet_, header_rows, true, rep, err)) {
            MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"격리 실패", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        update_title();
        sync_formula_bar();
        status_msg_ = std::to_string(rep.quarantined) + "행을 '" + rep.quarantine_sheet + "' 시트로 격리했습니다";
    }

    // Removes pasted rows that break a column contract and returns them for the quarantine sheet.
    size_t quarantine_paste(Edits& edits, aegis::CellStyles& styles, std::vector<aegis::QuarantineRow>& out,
                            std::vector<std::string>& headers) {
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        if (!sh || edits.empty()) return 0;
        std::map<uint32_t, size_t> idx;
        std::vector<aegis::ColumnSchema> rules;
        uint32_t c_lo = UINT32_MAX, c_hi = 0;
        for (const auto& [dest, raw] : edits) {
            c_lo = std::min(c_lo, dest.col);
            c_hi = std::max(c_hi, dest.col);
            if (dest.col >= sh->columns.size() || idx.count(dest.col)) continue;
            const auto& schema = sh->columns[dest.col].schema;
            if (!schema.has_contract() || schema.encrypted) continue;
            idx[dest.col] = rules.size();
            rules.push_back(schema);
        }
        if (rules.empty()) return 0;
        aegis::ContractValidator validator(rules);
        if (!validator.ok()) return 0;
        std::set<uint64_t> dest_rows;
        for (const auto& e : edits) dest_rows.insert(e.first.row);
        for (const auto& [col, i] : idx) {
            if (!rules[i].unique) continue;
            for (uint64_t r : sh->columns[col].occupied_rows())
                if (!dest_rows.count(r)) validator.seed_unique(i, sh->columns[col].get_value(r));
        }
        std::map<uint64_t, std::vector<size_t>> by_row;
        for (size_t k = 0; k < edits.size(); ++k) by_row[edits[k].first.row].push_back(k);
        std::vector<char> drop(edits.size(), 0);
        uint64_t ordinal = 0;
        for (const auto& [row, ks] : by_row) {
            ++ordinal;
            std::vector<std::string_view> fields(rules.size());
            for (size_t k : ks)
                if (auto it = idx.find(edits[k].first.col); it != idx.end()) fields[it->second] = edits[k].second;
            auto reasons = validator.check_row(fields);
            if (reasons.empty()) continue;
            aegis::QuarantineRow q;
            q.source_row = ordinal;
            for (size_t i = 0; i < reasons.size(); ++i) q.reason += (i ? "; " : "") + reasons[i];
            q.fields.assign(c_hi - c_lo + 1, std::string());
            for (size_t k : ks) {
                q.fields[edits[k].first.col - c_lo] = edits[k].second;
                drop[k] = 1;
                styles.erase(edits[k].first);
            }
            out.push_back(std::move(q));
        }
        if (out.empty()) return 0;
        Edits kept;
        for (size_t k = 0; k < edits.size(); ++k)
            if (!drop[k]) kept.push_back(std::move(edits[k]));
        edits = std::move(kept);
        for (uint32_t c = c_lo; c <= c_hi; ++c)
            headers.push_back(c < sh->columns.size() ? sh->columns[c].schema.name : default_col_name(c));
        return out.size();
    }

    static std::string default_col_name(uint32_t c) {
        std::string s = aegis::CellCoord{0, c}.to_a1();
        while (!s.empty() && s.back() >= '0' && s.back() <= '9') s.pop_back();
        return s;
    }

    void draw_call_tip() {
        if (!formula_edit_ || GetFocus() != formula_edit_) return;
        const auto text = editor_text();
        if (text.empty() || text[0] != L'=') return;
        DWORD lo = 0, hi = 0;
        SendMessageW(formula_edit_, EM_GETSEL, (WPARAM)&lo, (LPARAM)&hi);
        const auto tip = aegis::gui::call_at(text, lo);
        if (!tip) return;
        const auto& sigs = aegis::gui::function_signatures();
        const auto it = sigs.find(tip->function);
        std::wstring dyn_sig;
        if (it == sigs.end()) {
            if (const auto* d = wb_.find_name(tip->function); d && aegis::ascii_upper(d->formula).find("=LAMBDA(") == 0) {
                // A LAMBDA name: its parameters, in order
                const std::string body = d->formula.substr(8);
                int depth = 0;
                bool in_str = false;
                std::vector<std::string> parts(1);
                for (char ch : body) {
                    if (ch == '"') in_str = !in_str;
                    if (!in_str && ch == '(') ++depth;
                    if (!in_str && ch == ')') { if (depth == 0) break; --depth; }
                    if (!in_str && depth == 0 && ch == ',') { parts.emplace_back(); continue; }
                    parts.back().push_back(ch);
                }
                if (parts.size() > 1) parts.pop_back(); // the last argument is the calculation
                for (size_t k = 0; k < parts.size(); ++k)
                    dyn_sig += (k ? L", " : L"") + utf8_to_wide(std::string(aegis::trim_sv(parts[k])));
            } else if (tip->function.rfind("WASM.", 0) == 0) {
                dyn_sig = L"인수1, ...";
            } else {
                return;
            }
        }
        const auto params = aegis::gui::split_signature(it != sigs.end() ? it->second : dyn_sig);
        size_t target = tip->argument;
        if (!params.empty() && target >= params.size()) target = params.back() == L"..." ? params.size() - 1 : params.size();
        std::wstring line = utf8_to_wide(tip->function) + L"(";
        size_t hl_start = 0, hl_len = 0;
        for (size_t i = 0; i < params.size(); ++i) {
            if (i) line += L", ";
            if (i == target) {
                hl_start = line.size();
                hl_len = params[i].size();
            }
            line += params[i];
        }
        line += L")";
        RECT er{};
        GetWindowRect(formula_edit_, &er);
        MapWindowPoints(nullptr, hwnd_, reinterpret_cast<POINT*>(&er), 2);
        float x = to_dip(er.left), y = to_dip(er.bottom) + 2.0f;
        if (suggestions_ && IsWindowVisible(suggestions_)) {
            RECT lr{};
            GetWindowRect(suggestions_, &lr);
            MapWindowPoints(nullptr, hwnd_, reinterpret_cast<POINT*>(&lr), 2);
            x = to_dip(lr.right) + 4.0f;
        }
        IDWriteTextLayout* layout = nullptr;
        if (FAILED(dw_factory_->CreateTextLayout(line.c_str(), static_cast<UINT32>(line.size()), txt_small_, 1200.0f, 30.0f, &layout)) || !layout)
            return;
        if (hl_len) {
            const DWRITE_TEXT_RANGE range{static_cast<UINT32>(hl_start), static_cast<UINT32>(hl_len)};
            layout->SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, range);
            layout->SetDrawingEffect(br_sel_border_, range);
        }
        DWRITE_TEXT_METRICS m{};
        layout->GetMetrics(&m);
        const auto size = rt_->GetSize();
        x = std::max(4.0f, std::min(x, size.width - m.widthIncludingTrailingWhitespace - 16.0f));
        const D2D1_RECT_F box{x, y, x + m.widthIncludingTrailingWhitespace + 12.0f, y + m.height + 8.0f};
        rt_->FillRoundedRectangle(D2D1::RoundedRect(box, 3, 3), br_header_);
        rt_->DrawRoundedRectangle(D2D1::RoundedRect(box, 3, 3), br_sel_border_, 1.0f);
        rt_->DrawTextLayout(D2D1::Point2F(x + 6.0f, y + 4.0f), layout, br_text_);
        layout->Release();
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
        auto [s, e] = selection_bounds();
        const uint32_t count = e.col - s.col + 1;
        if (!wb_.insert_columns(active_sheet_, s.col, count, err)) {
            status_msg_ = "열 삽입 실패: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"열 삽입", MB_ICONWARNING);
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "열 " + std::to_string(count) + "개를 삽입했습니다 (수식 참조 자동 조정, Ctrl+Z로 되돌리기)";
    }

    void delete_current_column() {
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto [s, e] = selection_bounds();
        const uint32_t count = e.col - s.col + 1;
        if (!wb_.delete_columns(active_sheet_, s.col, count, err)) {
            status_msg_ = "열 삭제 실패: " + err;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(err).c_str(), L"열 삭제", MB_ICONWARNING);
            return;
        }
        const auto* sh = wb_.get_sheet(active_sheet_);
        const uint32_t col = sh ? std::min<uint32_t>(s.col, static_cast<uint32_t>(sh->columns.size() - 1)) : 0;
        anchor_ = active_ = {active_.row, col};
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "열 " + std::to_string(count) + "개를 삭제했습니다 (이 열을 가리키던 수식은 #REF!, Ctrl+Z로 되돌리기)";
    }

    // ------------------------------------------------------------------------
    // Row height, wrap text, data validation
    // ------------------------------------------------------------------------
    // Height a cell's text needs: wrapped text is measured at the column width, line breaks always count
    float needed_height(const std::string& text, const aegis::CellStyle& st, float width) {
        if (text.empty() || (!st.wrap && text.find('\n') == std::string::npos)) return 25.0f;
        const auto w = utf8_to_wide(text);
        IDWriteTextLayout* layout = nullptr;
        float h = 25.0f;
        if (SUCCEEDED(dw_factory_->CreateTextLayout(w.c_str(), static_cast<UINT32>(w.size()), cell_format(st.bold, st.italic, 0, st.wrap, st.font_name, st.font_tenths),
                                                     std::max(10.0f, width - 12.0f), 10000.0f, &layout)) && layout) {
            DWRITE_TEXT_METRICS m{};
            layout->GetMetrics(&m);
            layout->Release();
            h = std::max(h, std::ceil(m.height + 8.0f));
        }
        return std::min(h, 600.0f);
    }
    float row_needed_height(uint64_t row) {
        auto* sh = wb_.get_sheet(active_sheet_);
        float need = 25.0f;
        if (!sh) return need;
        for (uint32_t c = 0; c < sh->columns.size(); ++c) {
            auto v = wb_.get_cell_value(active_sheet_, {row, c}, false);
            if (v.is_empty()) continue;
            auto st = wb_.effective_style(active_sheet_, {row, c}, v);
            auto text = st.num_format.empty() ? v.to_display_string(true) : aegis::format_with_pattern(v, st.num_format);
            need = std::max(need, needed_height(text, st, col_width(c)));
        }
        return need;
    }
    void autofit_rows(const std::vector<uint64_t>& rows) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (rows.size() > 5000) {
            status_msg_ = "행 높이 자동 맞춤은 한 번에 5,000행까지 할 수 있습니다";
            return;
        }
        std::vector<std::pair<uint64_t, uint32_t>> heights;
        for (auto r : rows) heights.emplace_back(r, static_cast<uint32_t>(row_needed_height(r)));
        wb_.resize_rows(active_sheet_, heights);
        dirty_ = true;
        update_title();
        status_msg_ = "행 높이를 내용에 맞췄습니다 (" + std::to_string(rows.size()) + "행)";
    }
    void row_height_dialog() {
        auto rows = selected_visible_rows();
        if (rows.empty()) return;
        auto* sh = wb_.get_sheet(active_sheet_);
        const uint32_t current = sh ? sh->row_height(rows.front()) : 25;
        auto text = aegis::gui::prompt_text_dialog(hwnd_, L"행 높이", L"행 높이 (픽셀, 8~600 / 기본 25):", std::to_string(current), false);
        if (!text) return;
        int h = 0;
        auto sv = aegis::trim_sv(*text);
        auto [p, ec] = std::from_chars(sv.data(), sv.data() + sv.size(), h);
        if (ec != std::errc{} || p != sv.data() + sv.size() || h < 8 || h > 600) {
            status_msg_ = "8에서 600 사이의 숫자를 입력하세요";
            return;
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        std::vector<std::pair<uint64_t, uint32_t>> heights;
        for (auto r : rows) heights.emplace_back(r, static_cast<uint32_t>(h));
        wb_.resize_rows(active_sheet_, heights);
        dirty_ = true;
        update_title();
        status_msg_ = "행 높이 " + std::to_string(h) + "px (" + std::to_string(rows.size()) + "행)";
    }
    void toggle_wrap() {
        const aegis::CellStyle* cur = wb_.cell_style(active_sheet_, active_);
        const bool on = !(cur && cur->wrap);
        format_selection([on](aegis::CellStyle& st) { st.wrap = on; }, on ? "텍스트 줄 바꿈" : "텍스트 줄 바꿈 해제");
        if (!on) return;
        // Grow (never shrink) the rows so the wrapped text shows, like Excel's automatic row height
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto rows = selected_visible_rows();
        if (rows.size() > 5000) return;
        auto* sh = wb_.get_sheet(active_sheet_);
        if (!sh) return;
        std::vector<std::pair<uint64_t, uint32_t>> heights;
        for (auto r : rows) {
            const auto need = static_cast<uint32_t>(row_needed_height(r));
            if (need > sh->row_height(r)) heights.emplace_back(r, need);
        }
        if (!heights.empty()) wb_.resize_rows(active_sheet_, heights);
    }
    void validation_dialog() {
        auto [s, e] = selection_bounds();
        const aegis::DataValidation* cur = nullptr;
        if (const auto* sh = wb_.get_sheet(active_sheet_)) cur = sh->validation_at(s);
        using F = aegis::gui::FormField;
        std::vector<F> form(4);
        form[0].kind = F::Kind::Combo;
        form[0].label = L"허용";
        form[0].options = {L"목록 (드롭다운)", L"정수", L"소수", L"규칙 없음 (삭제)"};
        form[1].kind = F::Kind::Text;
        form[1].label = L"목록 항목 (쉼표로 구분)";
        form[2].kind = F::Kind::Text;
        form[2].label = L"최솟값";
        form[3].kind = F::Kind::Text;
        form[3].label = L"최댓값";
        if (cur) {
            form[0].selected = cur->kind == aegis::ValidationKind::List ? 0 : cur->kind == aegis::ValidationKind::Whole ? 1 : 2;
            for (size_t i = 0; i < cur->items.size(); ++i) form[1].text += (i ? "," : "") + cur->items[i];
            if (cur->kind != aegis::ValidationKind::List) {
                form[2].text = aegis::format_double_roundtrip(cur->min);
                form[3].text = aegis::format_double_roundtrip(cur->max);
            }
        } else {
            form[2].text = "1";
            form[3].text = "100";
        }
        if (aegis::gui::form_dialog(hwnd_, L"데이터 유효성 검사", form, {L"적용"}) != 0) return;
        std::string err;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (form[0].selected == 3) {
            if (wb_.clear_validations(active_sheet_, s, e, err)) status_msg_ = "데이터 유효성 검사를 지웠습니다";
            dirty_ = true;
            update_title();
            return;
        }
        std::string spec;
        if (form[0].selected == 0) spec = form[1].text;
        else spec = std::string(form[0].selected == 1 ? "정수 " : "") + std::string(aegis::trim_sv(form[2].text)) + "~" +
                    std::string(aegis::trim_sv(form[3].text));
        auto rule = aegis::parse_validation_spec(spec, {s, e});
        if (!rule) {
            status_msg_ = "규칙을 이해하지 못했습니다: 목록 항목이나 최솟값·최댓값을 확인하세요";
            return;
        }
        if (!wb_.add_validation(active_sheet_, *rule, err)) {
            status_msg_ = "유효성 검사 실패: " + err;
            return;
        }
        dirty_ = true;
        update_title();
        status_msg_ = rule->kind == aegis::ValidationKind::List
                          ? "드롭다운 목록을 설정했습니다 (" + s.to_a1() + ":" + e.to_a1() + ") - 셀 오른쪽 ▾ 또는 Alt+↓"
                          : "입력 범위를 제한했습니다: " + aegis::validation_spec(*rule);
    }
    bool active_has_list() const {
        const auto* sh = wb_.get_sheet(active_sheet_);
        const auto* v = sh ? sh->validation_at(active_) : nullptr;
        return v && v->kind == aegis::ValidationKind::List;
    }
    void show_validation_list() {
        const auto* sh = wb_.get_sheet(active_sheet_);
        const auto* v = sh ? sh->validation_at(active_) : nullptr;
        if (!v || v->kind != aegis::ValidationKind::List) return;
        const auto items = v->items; // the menu runs a message loop; keep a copy
        const auto current = wb_.capture_raw_state(active_sheet_, active_).raw_input;
        HMENU m = CreatePopupMenu();
        for (size_t i = 0; i < items.size() && i < 500; ++i)
            AppendMenuW(m, MF_STRING | (items[i] == current ? MF_CHECKED : 0), i + 1, utf8_to_wide(items[i]).c_str());
        POINT p{px(validation_btn_.left), px(validation_btn_.bottom)};
        if (validation_btn_.right <= validation_btn_.left) {
            auto rc = range_rect(active_, active_);
            p = {px(rc.left), px(rc.bottom)};
        }
        ClientToScreen(hwnd_, &p);
        const int choice = TrackPopupMenu(m, TPM_RETURNCMD | TPM_LEFTALIGN, p.x, p.y, 0, hwnd_, nullptr);
        DestroyMenu(m);
        if (choice <= 0 || static_cast<size_t>(choice) > items.size()) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto er = wb_.set_cell(active_sheet_, active_, items[choice - 1], "human", "human");
        if (!er.ok) {
            status_msg_ = "입력 거부: " + er.error;
            return;
        }
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = active_.to_a1() + " = " + items[choice - 1];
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
            L"Ctrl+Shift+V 값만 붙여넣기   Ctrl+D 아래로 채우기   Ctrl+R 오른쪽으로 채우기   Ctrl+A 전체 선택\n"
            L"Ctrl+B / I / U 굵게·기울임·밑줄   Ctrl+Shift+L 필터 켜기/끄기   Delete(차트 선택 시) 차트 삭제\n"
            L"Ctrl+F 찾기   Ctrl+H 바꾸기   Ctrl+G 이동   Ctrl+Home 맨 처음   End 마지막 행\n"
            L"F2 / Enter 셀 편집   Esc 편집 취소   Tab 오른쪽 셀   Shift+화살표 범위 선택   Del 지우기\n"
            L"F4 수식 참조 고정 (범위는 양끝 함께)   Ctrl+화살표 데이터 끝   열 경계 더블클릭 너비 맞춤\n"
            L"Alt+Enter 셀 안에서 줄 바꿈   Alt+↓ 드롭다운 목록 열기   수식 입력 중 시트 탭 클릭: 다른 시트 참조\n"
            L"행/열 머리글 클릭·드래그: 행/열 전체 선택   행 경계 드래그: 높이 조절, 더블클릭: 높이 자동 맞춤\n"
            L"열 머리글 더블클릭: 이름·형식·단위·AES-256 암호화 설정   검사기 경계 드래그: 패널 너비 조절\n"
            L"행/열 머리글 오른쪽 클릭: 선택한 수만큼 삽입/삭제·정렬   붙여넣기 후 ▾: 값만·서식만·행/열 바꿈",
            L"단축키", MB_ICONINFORMATION);
    }

    void show_about() {
        const std::string ver = AEGIS_VERSION_STRING;
        const std::wstring msg =
            utf8_to_wide("AegisSheet v" + ver + " - 보안·AI 시대를 위한 스프레드시트\n\n"
                         "• Excel(.xlsx) 열기/저장, CSV·JSONL 가져오기/내보내기\n"
                         "• 140+ Excel 호환 함수 (VLOOKUP, XLOOKUP, SUMIFS, TEXT, DATE ...)\n"
                         "• 엄격한 형식·단위 계산, Decimal128 정확 계산, 200만 행 이상 처리\n"
                         "• 열 단위 AES-256-GCM 암호화, 변경 기록, AI 제안 검토(사람 승인)\n"
                         "• GitHub Releases 자동 업데이트 확인·다운로드 (HTTPS + SHA-256 검증)");
        MessageBoxW(hwnd_, msg.c_str(), L"AegisSheet 정보", MB_ICONINFORMATION);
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

    // ---- Formula X-Ray (Ctrl+Shift+D): lineage of the active cell, cached per revision ----
    bool xray_ = false;
    aegis::FormulaLineage xray_lin_;
    std::unordered_set<aegis::FullCellKey, aegis::FullCellKeyHash> xray_slow_;
    double xray_threshold_us_ = -1.0;
    std::string xray_sheet_;
    aegis::CellCoord xray_cell_{};
    uint64_t xray_rev_ = 0;

    ID2D1Factory* d2d_factory_ = nullptr;
    IDWriteFactory* dw_factory_ = nullptr;
    ID2D1HwndRenderTarget* rt_ = nullptr;
    IDWriteTextFormat* txt_ui_ = nullptr;
    IDWriteTextFormat* txt_small_ = nullptr;
    IDWriteTextFormat* txt_mono_ = nullptr;
    IDWriteTextFormat* txt_bold_ = nullptr;
    IDWriteTextFormat* txt_small_right_ = nullptr;
    IDWriteTextFormat* txt_btn_ = nullptr;
    IDWriteTextFormat* txt_hdr_ = nullptr;
    IDWriteTextFormat* txt_row_hdr_ = nullptr;
    IDWriteTextFormat* txt_fx_ = nullptr;
    IDWriteTextFormat* txt_tab_bold_ = nullptr;
    IDWriteTextFormat* txt_kpi_lbl_ = nullptr;
    IDWriteTextFormat* txt_kpi_val_ = nullptr;
    IDWriteTextFormat* txt_chart_title_ = nullptr;
    IDWriteTextFormat* txt_chart_axis_c_ = nullptr;
    IDWriteTextFormat* txt_chart_axis_r_ = nullptr;
    IDWriteTextFormat* txt_chart_axis_l_ = nullptr;
    IDWriteTextFormat* txt_chart_val_ = nullptr;
    std::map<std::tuple<std::string, int, int>, IDWriteTextFormat*> fmt_cache_;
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
    D2D1_RECT_F chart_original_rect_{};
    float chart_drag_start_x_ = 0.0f;
    float chart_drag_start_y_ = 0.0f;
    float chart_drag_dx_ = 0.0f;
    float chart_drag_dy_ = 0.0f;
    float dpi_ = 96.0f;
    std::vector<std::vector<aegis::FillCell>> clip_cells_;
    DWORD clip_sequence_ = 0;
    bool clip_is_cut_ = false;

    ID2D1SolidColorBrush* br_bg_ = nullptr;
    ID2D1SolidColorBrush* br_panel_ = nullptr;
    ID2D1SolidColorBrush* br_header_ = nullptr;
    ID2D1SolidColorBrush* br_hdr_hover_ = nullptr;
    ID2D1SolidColorBrush* br_grid_line_ = nullptr;
    ID2D1SolidColorBrush* br_grid_strong_ = nullptr;
    ID2D1SolidColorBrush* br_sel_ = nullptr;
    ID2D1SolidColorBrush* br_sel_border_ = nullptr;
    ID2D1SolidColorBrush* br_accent_ = nullptr;
    ID2D1SolidColorBrush* br_toggle_bg_ = nullptr;
    ID2D1SolidColorBrush* br_toggle_border_ = nullptr;
    ID2D1SolidColorBrush* br_toggle_txt_ = nullptr;
    ID2D1SolidColorBrush* br_green_ = nullptr;
    ID2D1SolidColorBrush* br_red_ = nullptr;
    ID2D1SolidColorBrush* br_amber_ = nullptr;
    ID2D1SolidColorBrush* br_text_ = nullptr;
    ID2D1SolidColorBrush* br_muted_ = nullptr;
    ID2D1SolidColorBrush* br_btn_ = nullptr;
    ID2D1SolidColorBrush* br_btn_hover_ = nullptr;
    ID2D1SolidColorBrush* br_on_accent_ = nullptr;
    ID2D1SolidColorBrush* br_input_ = nullptr;
    ID2D1SolidColorBrush* br_card_ = nullptr;
    ID2D1SolidColorBrush* br_scroll_thumb_ = nullptr;
    ID2D1SolidColorBrush* br_scroll_hover_ = nullptr;
    bool mouse_tracked_ = false;
    bool chart_hover_active_ = false;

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
    bool inspector_open_ = false;
    InspectorTab tab_ = InspectorTab::DagAndDebug;
    size_t hist_cursor_ = 0;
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
    std::vector<std::wstring> recent_fonts_;  // latest fonts picked in the font box (this session)
    std::vector<FontChoice> font_menu_items_; // items of the open font list (owner-drawn)
    std::wstring font_menu_current_;          // checked item of that list
    std::vector<std::pair<uint32_t, float>> col_borders_;
    std::vector<std::pair<uint32_t, D2D1_RECT_F>> col_headers_;

    bool dragging_sel_ = false;
    bool dragging_vscroll_ = false;
    bool dragging_hscroll_ = false;
    bool dragging_rows_ = false; // row-header selection drag
    bool dragging_cols_ = false; // column-header selection drag
    int resizing_col_ = -1;
    float resize_start_x_ = 0.0f;
    uint32_t resize_orig_w_ = 132;
    std::vector<std::pair<uint64_t, float>> row_borders_; // painted rows: (row, bottom y)
    int64_t resizing_row_ = -1;
    float resize_start_y_ = 0.0f;
    uint32_t resize_orig_h_ = 25;
    bool resize_had_h_ = false;
    float inspector_ratio_ = 0.62f; // grid share of the window width when the inspector is open
    float split_x_ = 0.0f;
    bool dragging_split_ = false;
    D2D1_RECT_F validation_btn_{};

    aegis::security::PiiScanReport pii_banner_;
    bool pii_banner_dismissed_ = false;

    struct UpdateWorkerState {
        std::mutex mu;
        std::atomic<bool> alive{true};
        HWND hwnd = nullptr;
        bool manual = false;
        bool has_result = false;
        aegis::gui::UpdateCheckOutcome outcome;
    };
    std::shared_ptr<UpdateWorkerState> update_state_ = std::make_shared<UpdateWorkerState>();
    bool auto_update_ = true;
    bool update_checking_ = false;
    bool update_banner_dismissed_ = false;
    std::optional<aegis::gui::UpdateCheckOutcome> pending_update_;

    bool profile_mode_ = false;
    bool outlier_highlight_ = false;
    bool kpi_bar_visible_ = true;
    float zoom_ = 1.0f;          // grid zoom (Ctrl+wheel), 0.5 .. 2.0
    size_t tab_scroll_ = 0;      // first sheet tab shown when the tabs do not fit
    int tab_drag_ = -1;          // sheet tab being dragged to a new position
    float insp_scroll_ = 0.0f;   // inspector panel scroll offset (wheel over the panel)
    int insp_scroll_tab_ = -1;
    float vdrag_off_ = 0.0f;     // where the scroll thumb was grabbed
    float hdrag_off_ = 0.0f;
    std::string sel_agg_copy_;   // tab-separated selection statistics (status bar click copies them)
    std::optional<aegis::CellStyle> painter_;                 // format painter: the style to apply next
    std::vector<std::pair<aegis::CellCoord, aegis::CellCoord>> extra_sel_; // Ctrl+click ranges
    std::wstring ref_hl_text_;                                // formula whose references are highlighted
    struct RefBox { std::string sheet; aegis::CellCoord s, e; };
    std::vector<RefBox> ref_hl_boxes_;
    std::vector<bool> match_is_call_;                         // autocomplete entry is a function
    std::atomic<bool> busy_{false};      // a long job runs on a worker thread (the window waits)
    bool light_theme_ = true; // crisp modern Excel light theme by default (dark selectable via View/Status bar)
    std::vector<std::pair<int, std::wstring>> tb_overflow_; // toolbar buttons that did not fit
    int hover_hit_ = 0;                  // toolbar button under the mouse
    bool tooltip_on_ = false;
    D2D1_RECT_F hover_rect_{};
    std::string recovery_path_;          // where this window's autosave copy goes
    aegis::SheetProfile cached_profile_;
    uint64_t cached_profile_rev_ = 0;
    std::string cached_profile_sheet_;

    aegis::KpiSummary cached_kpi_;
    std::string sel_agg_text_;
    uint64_t sel_agg_rev_ = UINT64_MAX;
    std::string sel_agg_sheet_;
    aegis::CellCoord sel_agg_s_{UINT64_MAX, UINT32_MAX};
    aegis::CellCoord sel_agg_e_{UINT64_MAX, UINT32_MAX};
    bool sel_agg_filt_ = false;
    size_t audit_ok_count_ = SIZE_MAX;
    bool audit_ok_cached_ = false;
    uint64_t cached_kpi_rev_ = 0;
    std::string cached_kpi_sheet_;
    aegis::CellCoord cached_kpi_s_{UINT64_MAX, UINT32_MAX};
    aegis::CellCoord cached_kpi_e_{UINT64_MAX, UINT32_MAX};

    aegis::SmartOutline smart_outline_;
    uint64_t smart_outline_rev_ = 0; // workbook revision the outline groups were built from

    void refresh_profile_cache(bool force = false) {
        if (!force && cached_profile_rev_ == wb_.revision() && cached_profile_sheet_ == active_sheet_) return;
        aegis::ProfileOptions opts;
        opts.compute_duplicates = false; // keep header repaint instant; full dup/corr computed in _Digest_ & MCP
        opts.compute_correlations = false;
        cached_profile_ = aegis::ScientificProfiler::profile_sheet(wb_, active_sheet_, opts);
        cached_profile_rev_ = wb_.revision();
        cached_profile_sheet_ = active_sheet_;
    }

    void refresh_kpi_cache(aegis::CellCoord s, aegis::CellCoord e) {
        // One selected cell summarises its whole column, so moving within a column must not
        // recompute the median and outliers: key the cache on the column in that case
        const aegis::CellCoord key_s = s == e ? aegis::CellCoord{UINT64_MAX, s.col} : s;
        const aegis::CellCoord key_e = s == e ? aegis::CellCoord{UINT64_MAX, s.col} : e;
        if (cached_kpi_rev_ == wb_.revision() && cached_kpi_sheet_ == active_sheet_ &&
            cached_kpi_s_ == key_s && cached_kpi_e_ == key_e) {
            return;
        }
        const aegis::SheetProfile* prof_ptr = (cached_profile_rev_ == wb_.revision() && cached_profile_sheet_ == active_sheet_)
            ? &cached_profile_ : nullptr;
        cached_kpi_ = aegis::ScientificProfiler::compute_kpi_summary(wb_, active_sheet_, s, e, prof_ptr);
        cached_kpi_rev_ = wb_.revision();
        cached_kpi_sheet_ = active_sheet_;
        cached_kpi_s_ = key_s;
        cached_kpi_e_ = key_e;
    }

    void optimize_workbook_dialog() {
        std::unique_lock<std::recursive_mutex> lk(gk_.mutex());
        aegis::OptimizeOptions dry_opts;
        dry_opts.dry_run = true;
        auto rep = aegis::SheetOptimizer::run(wb_, dry_opts);
        const uint64_t dry_rev = wb_.revision();
        const std::string dry_sheets = [&] {
            std::string all;
            for (const auto& n : wb_.sheet_names()) all += n + '\x1f';
            return all;
        }();
        const double before_kb = static_cast<double>(rep.memory_before_bytes) / 1024.0;
        const double after_kb = static_cast<double>(rep.memory_after_bytes) / 1024.0;
        const double saved_kb = std::max(0.0, before_kb - after_kb);
        std::ostringstream oss;
        oss << std::fixed << std::setprecision(1)
            << "시트 최적화 Dry-Run 진단 결과:\n\n"
            << "• 예상 메모리: " << before_kb << " KB -> " << after_kb << " KB (절감 " << saved_kb << " KB)\n"
            << "• 재계산 시간: " << rep.recalc_before_ms << " ms -> " << rep.recalc_after_ms << " ms\n"
            << "• 제거 대상 유령 서식 셀: " << rep.ghost_styles_removed << "건\n"
            << "• 중복 조건부 서식 제거: " << rep.duplicate_rules_removed << "건\n"
            << "• 전체 열 참조 축소: " << rep.whole_col_formulas_tightened << "건\n"
            << "• 반복 VLOOKUP -> 동적 배열 XLOOKUP 치환: " << rep.vlookup_formulas_collapsed << "건\n"
            << "• 결과 값 검증: " << (rep.all_values_match ? "100% 일치" : "불일치 감지")
            << " (" << rep.verified_cells << "셀)\n\n"
            << "이 최적화를 지금 적용할까요?";
        if (smoke_test_) return;
        lk.unlock(); // MCP requests keep being served while the question is open
        const int answer = MessageBoxW(hwnd_, utf8_to_wide(oss.str()).c_str(), L"시트 최적화 (Dry-Run)", MB_YESNO | MB_ICONQUESTION);
        lk.lock();
        if (answer != IDYES) return;
        if (!rep.all_values_match) {
            status_msg_ = "최적화 중단: Dry-Run 결과 값 불일치가 감지되었습니다";
            return;
        }
        auto snap = wb_.capture_snapshot();
        dry_opts.dry_run = false;
        // The dry run already optimized and verified a copy. Doing that again is only needed when
        // the workbook changed while the question was open (an MCP approval, for example).
        std::string sheets_now;
        for (const auto& n : wb_.sheet_names()) sheets_now += n + '\x1f';
        dry_opts.candidate_already_verified = wb_.revision() == dry_rev && sheets_now == dry_sheets;
        auto applied = aegis::SheetOptimizer::run(wb_, dry_opts);
        if (applied.error.rfind("Optimization not applied", 0) == 0) { // refused before touching the workbook
            status_msg_ = "최적화 중단: 결과 값 " + std::to_string(applied.mismatched_cells) + "개가 달라져 적용하지 않았습니다";
            return;
        }
        wb_.push_structural_undo(std::move(snap), "시트 최적화 적용");
        dirty_ = true;
        sync_formula_bar();
        update_title();
        if (!applied.ok) {
            status_msg_ = "최적화 후 값 불일치 " + std::to_string(applied.mismatched_cells) + "건 — Ctrl+Z로 되돌리세요";
            return;
        }
        status_msg_ = "최적화 완료: 유령 서식 " + std::to_string(applied.ghost_styles_removed) +
                      "건 정리, VLOOKUP " + std::to_string(applied.vlookup_formulas_collapsed) + "건 벡터화 (값 100% 일치" +
                      (applied.volatile_cells_skipped ? ", 휘발성 " + std::to_string(applied.volatile_cells_skipped) + "셀 제외" : std::string()) + ")";
    }

    void tidy_normalize_dialog() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto ana = aegis::TidyEngine::analyze(wb_, active_sheet_);
        if (!ana.ok) {
            status_msg_ = "Tidy 분석 실패: " + ana.error;
            return;
        }
        std::string label = "감지된 레이아웃: 헤더 행 " + std::to_string(ana.suggested_recipe.header_start_row + 1) +
                            " (" + std::to_string(ana.suggested_recipe.header_row_count) + "줄), 소계 행 " +
                            std::to_string(ana.subtotal_rows.size()) + "건, " +
                            (ana.detected_wide_periods
                                 ? ("가로형 기간 열 " + std::to_string(ana.detected_period_cols.size()) + "개 Unpivot 제안")
                                 : "표준 정규화") +
                            "\n아래 JSON 레시피를 확인·수정하거나 저장된 레시피를 붙여넣어 적용하세요:";
        std::string json_text = ana.suggested_recipe.to_json();
        if (!smoke_test_) {
            auto edited = aegis::gui::prompt_multiline_dialog(
                hwnd_, L"비정형 시트 정규화 (Tidy Data / 3-Layer)", utf8_to_wide(label), json_text);
            if (!edited) return;
            json_text = *edited;
        }
        std::string perr;
        auto recipe = aegis::TidyRecipe::from_json(json_text, perr);
        if (!recipe) {
            status_msg_ = "레시피 JSON 오류: " + perr;
            if (!smoke_test_) MessageBoxW(hwnd_, utf8_to_wide(perr).c_str(), L"Tidy 레시피 오류", MB_ICONERROR);
            return;
        }
        auto snap = wb_.capture_snapshot();
        auto res = aegis::TidyEngine::apply(wb_, active_sheet_, *recipe);
        if (!res.ok) {
            status_msg_ = "Tidy 적용 실패: " + res.error;
            return;
        }
        wb_.push_structural_undo(std::move(snap), "Tidy Data 3-Layer 정규화");
        active_sheet_ = res.tidy_sheet;
        anchor_ = active_ = {0, 0};
        scroll_row_ = 0;
        scroll_col_ = 0;
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "3-Layer 정규화 완료: '" + res.tidy_sheet + "' (" + std::to_string(res.tidy_rows_written) +
                      "행) + '" + res.digest_sheet + "' 생성 (원본 시트 읽기 전용 보존 · 합계 " +
                      (res.totals_match_exact ? "Decimal128 오차 0 일치" : "확인 필요") + ")";
    }

    void generate_digest_dashboard() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        auto snap = wb_.capture_snapshot();
        auto prof = aegis::ScientificProfiler::profile_sheet(wb_, active_sheet_);
        if (!prof.ok || !aegis::ScientificProfiler::populate_digest_sheet(wb_, prof)) {
            status_msg_ = "프로파일 대시보드 생성 실패";
            return;
        }
        wb_.push_structural_undo(std::move(snap), "프로파일 대시보드 생성");
        active_sheet_ = aegis::digest_sheet_name(active_sheet_);
        anchor_ = active_ = {0, 0};
        scroll_row_ = 0;
        scroll_col_ = 0;
        dirty_ = true;
        sync_formula_bar();
        update_title();
        status_msg_ = "프로파일 대시보드 '" + active_sheet_ + "' 생성 완료 (중복 " +
                      std::to_string(prof.duplicate_row_count) + "행, 상관관계 " +
                      std::to_string(prof.correlations.size()) + "쌍)";
    }

    void toggle_smart_outline() {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        if (outline_active() && smart_outline_.group_col == active_.col) {
            smart_outline_ = {};
            status_msg_ = "스마트 아웃라인을 해제했습니다";
            return;
        }
        auto ol = aegis::ScientificProfiler::build_smart_outline(wb_, active_sheet_, active_.col, 1, false);
        if (!ol.active) {
            status_msg_ = "스마트 아웃라인 불가 (암호화된 열이거나 데이터가 부족합니다)";
            return;
        }
        smart_outline_ = std::move(ol);
        smart_outline_rev_ = wb_.revision();
        scroll_row_ = 0;
        status_msg_ = "스마트 아웃라인 켜짐: " + std::to_string(smart_outline_.groups.size()) +
                      "개 그룹 (행 머리글 ▶/▼ 클릭으로 접기/펼치기)";
    }

    [[nodiscard]] bool pii_banner_visible() const {
        return !pii_banner_dismissed_ && !pii_banner_.findings.empty() && pii_banner_.sheet == active_sheet_;
    }

    void scan_pii_for_sheet(const std::string& sheet, const std::vector<uint32_t>* cols = nullptr, bool interactive = false) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        aegis::security::PiiScanReport rep = cols
            ? aegis::security::PiiScanner::scan_columns(wb_, sheet, *cols)
            : aegis::security::PiiScanner::scan_sheet(wb_, sheet);
        if (!rep.findings.empty()) {
            pii_banner_ = std::move(rep);
            pii_banner_dismissed_ = false;
            status_msg_ = "민감정보(PII) " + std::to_string(pii_banner_.findings.size()) +
                          "개 열 감지됨 — 상단 배너에서 원클릭 AES-256-GCM 암호화를 적용할 수 있습니다";
        } else if (interactive) {
            pii_banner_ = {};
            pii_banner_dismissed_ = true;
            status_msg_ = "'" + sheet + "' 시트에서 임계치(30%) 이상의 평문 민감정보가 발견되지 않았습니다";
        } else if (pii_banner_.sheet == sheet) {
            pii_banner_ = {};
        }
    }

    void encrypt_detected_pii_columns() {
        if (pii_banner_.findings.empty()) return;
        const std::string target_sheet = pii_banner_.sheet;
        const auto findings = pii_banner_.findings;
        const std::string key_id = "pii-key";
        std::string passphrase;
        if (!keystore_.is_unlocked(key_id)) {
            if (smoke_test_) return;
            auto p = aegis::gui::prompt_text_dialog(
                hwnd_, L"원클릭 PII 열 암호화 (AES-256-GCM)",
                L"감지된 민감정보 열에 적용할 암호를 입력하세요 (키 ID: pii-key):", "", true);
            if (!p || p->empty()) return;
            passphrase = *p;
        }
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        size_t encrypted_count = 0;
        std::string last_err;
        for (const auto& f : findings) {
            std::string err;
            if (keystore_.encrypt_existing_column(wb_, target_sheet, f.col_idx, key_id, passphrase, err)) {
                ++encrypted_count;
            } else {
                last_err = err;
            }
        }
        if (encrypted_count > 0) {
            dirty_ = true;
            pii_banner_ = {};
            pii_banner_dismissed_ = true;
            sync_formula_bar();
            update_title();
            status_msg_ = "민감정보 " + std::to_string(encrypted_count) +
                          "개 열을 AES-256-GCM으로 암호화했습니다 (키: " + key_id + ", 과거 변경 이력도 마스킹됨)";
        } else {
            status_msg_ = "열 암호화 실패: " + last_err;
            if (!smoke_test_ && !last_err.empty()) {
                MessageBoxW(hwnd_, utf8_to_wide(last_err).c_str(), L"암호화 오류", MB_ICONERROR);
            }
        }
    }

    void export_audit_interactive() {
        auto p = aegis::gui::save_file_dialog(
            hwnd_, L"감사 로그 내보내기",
            L"JSON 감사 로그 (*.json)\0*.json\0CSV 감사 로그 (*.csv)\0*.csv\0모든 파일 (*.*)\0*.*\0", L"json");
        if (!p) return;
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const bool is_csv = has_ext(*p, ".csv");
        const std::string payload = is_csv
            ? aegis::mcp::export_audit_trail_csv(wb_)
            : aegis::mcp::export_audit_trail_json(wb_);
        std::ofstream ofs(std::filesystem::path(utf8_to_wide(*p)), std::ios::binary | std::ios::trunc);
        ofs.write(payload.data(), static_cast<std::streamsize>(payload.size()));
        if (payload.empty() || payload.back() != '\n') ofs.put('\n');
        if (!ofs) {
            status_msg_ = "감사 로그 내보내기 실패: 파일을 쓸 수 없습니다";
            return;
        }
        status_msg_ = "감사 로그를 내보냈습니다 (" + std::string(is_csv ? "CSV" : "JSON") + "): " + *p;
    }

    void review_pending_proposal_dialog() {
        auto pending = gk_.list_pending_branches();
        if (pending.empty()) {
            status_msg_ = "검토할 대기 중인 AI 제안이 없습니다";
            return;
        }
        const auto br = pending.front();
        aegis::gui::ProposalReviewResult res;
        {
            std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
            res = aegis::gui::proposal_review_dialog(hwnd_, wb_, br);
        }
        std::string err;
        switch (res.action) {
            case aegis::gui::ProposalReviewAction::ApproveSelectedAndRejectRest:
                if (gk_.approve_staging_partial("HumanGUI", br.name, res.selected_keys, err, true)) {
                    dirty_ = true;
                    sync_formula_bar();
                    update_title();
                    status_msg_ = "AI 제안 부분 승인 완료 (" + std::to_string(res.selected_keys.size()) +
                                  "셀 반영, 나머지 거절 · Ctrl+Z로 되돌리기)";
                } else {
                    status_msg_ = "부분 승인 실패: " + err;
                }
                break;
            case aegis::gui::ProposalReviewAction::ApproveSelectedKeepRest:
                if (gk_.approve_staging_partial("HumanGUI", br.name, res.selected_keys, err, false)) {
                    dirty_ = true;
                    sync_formula_bar();
                    update_title();
                    status_msg_ = "AI 제안 부분 승인 완료 (" + std::to_string(res.selected_keys.size()) +
                                  "셀 반영, 나머지 보류)";
                } else {
                    status_msg_ = "부분 승인 실패: " + err;
                }
                break;
            case aegis::gui::ProposalReviewAction::RejectAll:
                gk_.reject_staging_branch("HumanGUI", br.name, "Rejected in review dialog", err);
                status_msg_ = "AI 제안을 거절했습니다: " + br.name;
                break;
            case aegis::gui::ProposalReviewAction::Cancel:
                break;
        }
    }

    static LRESULT CALLBACK formula_subclass_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
        auto* app = reinterpret_cast<AegisApp*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (msg == WM_LBUTTONDOWN && app) {
            app->direct_type_edit_ = false; // clicking inside the editor switches to caret-edit mode
        }
        if (msg == WM_KEYDOWN && app) {
            bool shift = (GetKeyState(VK_SHIFT) < 0);
            if (wParam==VK_F4) { app->toggle_reference(); return 0; }
            if (wParam == 'S' && GetKeyState(VK_CONTROL) < 0) { // Ctrl+S while typing: commit, then save
                app->save_current();
                InvalidateRect(app->hwnd_, nullptr, FALSE);
                return 0;
            }
            if (!app->matches_.empty()) {
                if (wParam==VK_TAB && app->accept_match()) return 0;
                if (wParam==VK_UP || wParam==VK_DOWN) {
                    auto i=SendMessageW(app->suggestions_,LB_GETCURSEL,0,0);
                    SendMessageW(app->suggestions_,LB_SETCURSEL,std::clamp<int>(int(i)+(wParam==VK_DOWN?1:-1),0,int(app->matches_.size()-1)),0);
                    return 0;
                }
            }
            if ((wParam == VK_UP || wParam == VK_DOWN || wParam == VK_LEFT || wParam == VK_RIGHT) &&
                GetKeyState(VK_CONTROL) >= 0) {
                if (app->point_with_arrow(wParam, shift)) {
                    InvalidateRect(app->hwnd_, nullptr, FALSE);
                    return 0;
                }
                // Excel Enter mode: when typing directly onto a cell, arrow keys commit and move
                if (!shift && app->direct_type_edit_ && app->inline_) {
                    const int dr = (wParam == VK_DOWN ? 1 : (wParam == VK_UP ? -1 : 0));
                    const int dc = (wParam == VK_RIGHT ? 1 : (wParam == VK_LEFT ? -1 : 0));
                    app->finish_editor();
                    app->commit_formula_bar(dr, dc);
                    if (!app->editor_reopened_) SetFocus(app->hwnd_);
                    InvalidateRect(app->hwnd_, nullptr, FALSE);
                    return 0;
                }
            }
            if (wParam == VK_RETURN) {
                app->finish_editor();
                app->commit_formula_bar(shift ? -1 : 1, 0);
                if (!app->editor_reopened_) SetFocus(app->hwnd_);
                InvalidateRect(app->hwnd_, nullptr, FALSE);
                return 0;
            }
            if (wParam == VK_TAB) {
                app->finish_editor();
                app->commit_formula_bar(0, shift ? -1 : 1);
                if (!app->editor_reopened_) SetFocus(app->hwnd_);
                InvalidateRect(app->hwnd_, nullptr, FALSE);
                return 0;
            }
            if (wParam == VK_ESCAPE) {
                app->finish_editor();
                app->sync_formula_bar();
                SetFocus(app->hwnd_);
                InvalidateRect(app->hwnd_, nullptr, FALSE);
                return 0;
            }
        }
        if (msg == WM_SYSKEYDOWN && app && wParam == VK_RETURN) { // Alt+Enter: line break inside the cell
            SendMessageW(hwnd, EM_REPLACESEL, TRUE, reinterpret_cast<LPARAM>(L"\r\n"));
            app->editing_changed_ = true;
            app->hide_matches();
            return 0;
        }
        if (msg == WM_SYSCHAR && wParam == L'\r') return 0;
        if (msg == WM_CHAR && (wParam == L'\r' || wParam == L'\n' || wParam == L'\t' || wParam == 27)) {
            return 0; // suppress system beep
        }
        LRESULT result = CallWindowProcW(app ? app->formula_orig_proc_ : DefWindowProcW, hwnd, msg, wParam, lParam);
        // Caret moves change which argument the function tip highlights
        if (app && (msg == WM_KEYUP || msg == WM_LBUTTONUP)) InvalidateRect(app->hwnd_, nullptr, FALSE);
        return result;
    }

    static LRESULT CALLBACK suggestions_subclass_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
        auto* app = reinterpret_cast<AegisApp*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (app && (msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK)) {
            const LRESULT hit = SendMessageW(hwnd, LB_ITEMFROMPOINT, 0, lParam);
            if (HIWORD(hit) == 0) {
                SendMessageW(hwnd, LB_SETCURSEL, LOWORD(hit), 0);
                app->accept_match();
                InvalidateRect(app->hwnd_, nullptr, FALSE);
            }
            return 0; // do not let the list take focus from the formula editor
        }
        if (msg == WM_MOUSEACTIVATE) return MA_NOACTIVATE;
        return CallWindowProcW(app && app->suggestions_orig_proc_ ? app->suggestions_orig_proc_ : DefWindowProcW, hwnd, msg, wParam, lParam);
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
        const float thumb = vscroll_thumb_.bottom - vscroll_thumb_.top;
        float h = std::max(1.0f, vscroll_track_.bottom - vscroll_track_.top - thumb);
        float frac = std::clamp((my - vdrag_off_ - vscroll_track_.top) / h, 0.0f, 1.0f);
        scroll_row_ = static_cast<uint64_t>(static_cast<double>(frac) * static_cast<double>(max_scroll));
    }

    void drag_hscroll_to(float mx) {
        std::lock_guard<std::recursive_mutex> lk(gk_.mutex());
        const aegis::Sheet* sh = wb_.get_sheet(active_sheet_);
        uint32_t ncols = sh ? static_cast<uint32_t>(std::max<size_t>(sh->columns.size(), 12)) : 12;
        uint32_t max_scroll = (ncols > last_vis_cols_) ? (ncols - last_vis_cols_) : 0;
        const float thumb = hscroll_thumb_.right - hscroll_thumb_.left;
        float w = std::max(1.0f, hscroll_track_.right - hscroll_track_.left - thumb);
        float frac = std::clamp((mx - hdrag_off_ - hscroll_track_.left) / w, 0.0f, 1.0f);
        scroll_col_ = static_cast<uint32_t>(frac * static_cast<float>(max_scroll));
    }

    void dispatch_hit(int id) {
        switch (id) {
            case HIT_BTN_NEW: new_blank_workbook(); break;
            case HIT_SELECT_ALL: break;
            case HIT_TB_MORE: {
                HMENU m = CreatePopupMenu();
                for (const auto& [hid, lbl] : tb_overflow_) AppendMenuW(m, MF_STRING, CMD_TB_BASE + static_cast<UINT>(hid), lbl.c_str());
                POINT pt{};
                GetCursorPos(&pt);
                TrackPopupMenu(m, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd_, nullptr);
                DestroyMenu(m);
                break;
            }
            case HIT_NAME_BOX: goto_dialog(); break;
            case HIT_FX_BTN: show_function_list(); break;
            case HIT_FONT_NAME: show_font_menu(); break;
            case HIT_FONT_SIZE: show_font_size_menu(); break;
            case HIT_FONT_GROW: step_font_size(1); break;
            case HIT_FONT_SHRINK: step_font_size(-1); break;
            case HIT_ZOOM_OUT: set_zoom(zoom_ - 0.1f); break;
            case HIT_ZOOM_RESET: set_zoom(1.0f); break;
            case HIT_ZOOM_IN: set_zoom(zoom_ + 0.1f); break;
            case HIT_THEME_TOGGLE: toggle_theme(); break;
            case HIT_TAB_PREV: if (tab_scroll_ > 0) --tab_scroll_; tab_drag_ = -1; break;
            case HIT_TAB_NEXT: ++tab_scroll_; tab_drag_ = -1; break;
            case HIT_STATUS_AGG:
                if (!sel_agg_copy_.empty() && aegis::gui::clipboard_set_text(hwnd_, sel_agg_copy_))
                    status_msg_ = "선택 영역 통계를 클립보드에 복사했습니다";
                break;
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
            case HIT_FMT_PAINTER: on_command(CMD_FMT_PAINTER); break;
            case HIT_DEC_INC: adjust_decimals(1); break;
            case HIT_DEC_DEC: adjust_decimals(-1); break;
            case HIT_BORDERS: {
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_BORDER_ALL, L"모든 테두리");
                AppendMenuW(m, MF_STRING, CMD_BORDER_OUTSIDE, L"바깥쪽 테두리");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_BORDER_TOP, L"위쪽 테두리");
                AppendMenuW(m, MF_STRING, CMD_BORDER_BOTTOM, L"아래쪽 테두리");
                AppendMenuW(m, MF_STRING, CMD_BORDER_LEFT, L"왼쪽 테두리");
                AppendMenuW(m, MF_STRING, CMD_BORDER_RIGHT, L"오른쪽 테두리");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_BORDER_NONE, L"테두리 없음");
                POINT pt{};
                GetCursorPos(&pt);
                TrackPopupMenu(m, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd_, nullptr);
                DestroyMenu(m);
                break;
            }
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
            case HIT_FMT_WRAP: on_command(CMD_FMT_WRAP); break;
            case HIT_CF: {
                HMENU m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, CMD_CF_ADD, L"셀 강조 규칙 추가 (예: >=1000, 서울, *역*)...");
                AppendMenuW(m, MF_STRING, CMD_CF_FORMULA, L"수식으로 강조...");
                AppendMenuW(m, MF_STRING, CMD_CF_BAR, L"데이터 막대...");
                AppendMenuW(m, MF_STRING, CMD_CF_SCALE, L"두 색조...");
                AppendMenuW(m, MF_STRING, CMD_CF_SCALE3, L"세 색조 (최소·중앙값·최대)...");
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
                AppendMenuW(m, MF_STRING, CMD_CHART_STACKED_COL, L"누적 세로 막대형 차트");
                AppendMenuW(m, MF_STRING, CMD_CHART_BAR, L"가로 막대형 차트");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_CHART_LINE, L"꺾은선형 차트");
                AppendMenuW(m, MF_STRING, CMD_CHART_AREA, L"영역형 차트");
                AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
                AppendMenuW(m, MF_STRING, CMD_CHART_PIE, L"원형 차트");
                AppendMenuW(m, MF_STRING, CMD_CHART_DOUGHNUT, L"도넛형 차트");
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
            case HIT_REVIEW_DIFF:
                review_pending_proposal_dialog();
                break;
            case HIT_REJECT_DIFF: {
                auto pending = gk_.list_pending_branches();
                if (!pending.empty()) {
                    std::string err;
                    gk_.reject_staging_branch("HumanGUI", pending.front().name, "Rejected in GUI", err);
                    status_msg_ = "AI 제안을 거절했습니다: " + pending.front().name;
                }
                break;
            }
            case HIT_EXPORT_AUDIT: export_audit_interactive(); break;
            case HIT_PII_ENCRYPT_ALL: encrypt_detected_pii_columns(); break;
            case HIT_PII_DISMISS:
                pii_banner_dismissed_ = true;
                break;
            case HIT_UPDATE_INSTALL:
                install_pending_update();
                break;
            case HIT_UPDATE_NOTES:
                open_pending_update_notes();
                break;
            case HIT_UPDATE_DISMISS:
                update_banner_dismissed_ = true;
                break;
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
                if (id >= HIT_OUTLINE_BASE) {
                    const size_t gidx = static_cast<size_t>(id - HIT_OUTLINE_BASE);
                    if (outline_active() && gidx < smart_outline_.groups.size()) {
                        smart_outline_.groups[gidx].collapsed = !smart_outline_.groups[gidx].collapsed;
                    }
                    break;
                }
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
        if (insp_scroll_tab_ != static_cast<int>(tab_)) { // a new tab starts at the top
            insp_scroll_tab_ = static_cast<int>(tab_);
            insp_scroll_ = 0.0f;
        }
        float x0 = rc.left + 4.0f;
        float x1 = rc.right - 4.0f;
        // Apply wheel scroll offset for non-SQL tabs (SQL keeps its native EDIT pinned at the top)
        float y = rc.top + 4.0f - (tab_ == InspectorTab::Sql ? 0.0f : insp_scroll_);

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
                                       " [" + std::string(aegis::to_string(c.actor_kind)) + "] " + c.author +
                                       (c.capability_token_id.empty() ? "" : (" {" + c.capability_token_id + "}")) +
                                       ": " + change_desc;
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
                    std::string line = "#" + std::to_string(c.id) + " [" + std::string(aegis::to_string(c.actor_kind)) +
                                       "] " + c.author +
                                       (c.capability_token_id.empty() ? "" : (" {" + c.capability_token_id + "}")) +
                                       ": " + c.message;
                    draw_txt(utf8_to_wide(line), D2D1::RectF(x0, y, x1, y + 18), br_text_, txt_small_);
                    y += 19.0f;
                }
            }
            return;
        }

        if (tab_ == InspectorTab::AiDiff) {
            draw_txt(gk_.auto_apply() ? L"AI 변경 자동 적용 중" : L"AI 제안 검토 (영향도 미리보기 & 부분 승인)", D2D1::RectF(x0, y, x1, y + 20), br_sel_border_, txt_bold_);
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
            std::string title_line = "제안: " + br.name + " (" + br.author +
                                     (br.capability_token_id.empty() ? ")" : (", 토큰: " + br.capability_token_id + ")"));
            draw_txt(utf8_to_wide(title_line), D2D1::RectF(x0, y, x1, y + 20), br_text_, txt_bold_);
            y += 20.0f;
            std::string desc_line = "설명: " + br.description +
                                    (br.rationale.empty() ? "" : (" | 사유: " + br.rationale));
            draw_txt(utf8_to_wide(desc_line), D2D1::RectF(x0, y, x1, y + 20), br_muted_, txt_small_);
            y += 26.0f;

            draw_btn(HIT_REVIEW_DIFF, x0, y, 160, 27, L"상세 검토 / 부분 승인…", br_accent_);
            draw_btn(HIT_APPROVE_DIFF, x0 + 166, y, 88, 27, L"전체 승인", br_green_);
            draw_btn(HIT_REJECT_DIFF, x0 + 260, y, 64, 27, L"거절", br_red_);
            y += 36.0f;

            draw_txt(utf8_to_wide("직접 변경되는 셀 (" + std::to_string(diff.direct_changes.size()) + "건):"),
                     D2D1::RectF(x0, y, x1, y + 18), br_amber_, txt_bold_);
            y += 20.0f;
            for (const auto& d : diff.direct_changes) {
                if (y + 18 > rc.bottom) break;
                std::string s = "  " + d.sheet + "!" + d.coord.to_a1() + ": " + d.before.raw_input + " -> " + d.after.raw_input +
                                (d.delta_display ? (" (" + *d.delta_display + ")") : "");
                draw_txt(utf8_to_wide(s), D2D1::RectF(x0, y, x1, y + 18), br_text_, txt_mono_);
                y += 19.0f;
            }
            y += 6.0f;
            draw_txt(utf8_to_wide("연쇄적으로 바뀌는 수식 (" + std::to_string(diff.cascaded_changes.size()) + "건):"),
                     D2D1::RectF(x0, y, x1, y + 18), br_sel_border_, txt_bold_);
            y += 20.0f;
            for (const auto& d : diff.cascaded_changes) {
                if (y + 18 > rc.bottom) break;
                std::string s = "  " + d.sheet + "!" + d.coord.to_a1() + ": " +
                                d.before.value.to_display_string(true) + " -> " + d.after.value.to_display_string(true) +
                                (d.delta_display ? (" (" + *d.delta_display + ")") : "");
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
            D2D1_RECT_F sql_rows_clip = D2D1::RectF(x0, y, x1, rc.bottom);
            rt_->PushAxisAlignedClip(sql_rows_clip, D2D1_ANTIALIAS_MODE_ALIASED);
            float ry = y - insp_scroll_;
            for (const auto& r : sql_result_.rows) {
                if (ry > rc.bottom) break;
                if (ry + 19.0f >= sql_rows_clip.top) {
                    std::string row_s;
                    for (size_t c = 0; c < r.size(); ++c) {
                        if (c > 0) row_s += " | ";
                        row_s += r[c].to_display_string(true);
                    }
                    draw_txt(utf8_to_wide(row_s), D2D1::RectF(x0, ry, x1, ry + 18), br_text_, txt_mono_);
                }
                ry += 19.0f;
            }
            rt_->PopAxisAlignedClip();
            return;
        }

        // Audit & MCP Tab. Re-hashing the whole chain on every paint was the slowest part of
        // this tab; it is checked again only when entries were added.
        auto entries = gk_.audit_entries();
        if (audit_ok_count_ != entries.size()) {
            audit_ok_cached_ = gk_.verify_audit_integrity();
            audit_ok_count_ = entries.size();
        }
        const bool ok_chain = audit_ok_cached_;
        draw_txt(ok_chain ? L"감사 로그 SHA-256 체인: 검증됨" : L"감사 로그: 변조 감지!",
                 D2D1::RectF(x0, y, x1, y + 20), ok_chain ? br_green_ : br_red_, txt_bold_);
        y += 24.0f;

        std::string pipe_line = pipe_server_.is_running()
            ? ("Pipe: " + pipe_server_.full_pipe_path() + " [" + pipe_server_.applied_sddl() + "]")
            : "MCP 파이프: 중지됨 (도구 모음의 'MCP 파이프' 또는 아래 설정 복사 사용)";
        draw_txt(utf8_to_wide(pipe_line), D2D1::RectF(x0, y, x1, y + 18), br_muted_, txt_small_);
        y += 24.0f;
        draw_btn(HIT_COPY_MCP_CFG, x0, y, 146, 26, L"MCP 설정 복사", br_accent_);
        draw_btn(HIT_EXPORT_AUDIT, x0 + 154, y, 160, 26, L"감사 로그 내보내기…", br_btn_);
        y += 34.0f;

        size_t start = entries.size() > 25 ? entries.size() - 25 : 0;
        for (size_t i = entries.size(); i > start; --i) {
            if (y + 18 > rc.bottom) break;
            const auto& e = entries[i - 1];
            std::string line = "#" + std::to_string(e.seq) + " [" + std::string(aegis::to_string(e.actor_kind)) +
                               "/" + (e.allowed ? "ALLOW" : "BLOCK") + "] " +
                               e.actor +
                               (e.capability_token_id.empty() ? "" : (" {" + e.capability_token_id + "}")) +
                               " " + e.tool + " -> " + e.details;
            draw_txt(utf8_to_wide(line), D2D1::RectF(x0, y, x1, y + 18),
                     e.allowed ? br_text_ : br_red_, txt_small_);
            y += 19.0f;
        }
    }
};

HMENU g_recent_menu = nullptr; // File > Recent documents (filled when it opens)

HMENU build_main_menu() {
    HMENU bar = CreateMenu();

    HMENU file_m = CreatePopupMenu();
    AppendMenuW(file_m, MF_STRING, CMD_FILE_NEW, L"새 통합 문서(&N)\tCtrl+N");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_OPEN, L"열기(&O) - .aegis / .xlsx / .csv...\tCtrl+O");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_SAVE, L"저장(&S)\tCtrl+S");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_SAVE_AS, L"다른 이름으로 저장(&A)...\tCtrl+Shift+S");
    g_recent_menu = CreatePopupMenu();
    AppendMenuW(file_m, MF_POPUP, reinterpret_cast<UINT_PTR>(g_recent_menu), L"최근 문서(&R)");
    AppendMenuW(file_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(file_m, MF_STRING, CMD_FILE_IMPORT_XLSX, L"Excel 시트 가져오기 (현재 문서에 추가)(&X)...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_EXPORT_XLSX, L"Excel로 내보내기 (.xlsx)(&E)...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_IMPORT_CSV, L"CSV 가져오기(&I)...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_IMPORT_JSONL, L"JSONL / NDJSON 고속 스트리밍 가져오기(&J)...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_EXPORT_CSV, L"현재 시트를 CSV로 내보내기(&C)...");
    AppendMenuW(file_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(file_m, MF_STRING, CMD_FILE_LOAD_WASM, L"WASM 사용자 함수 불러오기 (.wasm)(&W)...");
    AppendMenuW(file_m, MF_STRING, CMD_FILE_WASM_MANAGER, L"WASM UDF 관리자 (SHA-256·ABI)(&M)...");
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
    AppendMenuW(edit_m, MF_POPUP, reinterpret_cast<UINT_PTR>(AegisApp::build_paste_special_menu()), L"선택하여 붙여넣기(&S)");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_CLEAR, L"내용 지우기(&L)\tDel");
    AppendMenuW(edit_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_FILL_DOWN, L"아래로 채우기(&D)\tCtrl+D");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_FILL_RIGHT, L"오른쪽으로 채우기\tCtrl+R");
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_SELECT_ALL, L"전체 선택\tCtrl+A");
    AppendMenuW(edit_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_REPLACE,L"바꾸기...\tCtrl+H");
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
    AppendMenuW(sheet_m, MF_STRING, CMD_ROW_INSERT, L"선택한 행 수만큼 위에 삽입(&I)");
    AppendMenuW(sheet_m, MF_STRING, CMD_ROW_DELETE, L"선택한 행 삭제(&L)");
    AppendMenuW(sheet_m, MF_STRING, CMD_ROW_HEIGHT, L"행 높이(&H)...");
    AppendMenuW(sheet_m, MF_STRING, CMD_ROW_AUTOFIT, L"행 높이 자동 맞춤");
    AppendMenuW(sheet_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sheet_m, MF_STRING, CMD_SORT_ASC, L"현재 열 기준 오름차순 정렬");
    AppendMenuW(sheet_m, MF_STRING, CMD_SORT_DESC, L"현재 열 기준 내림차순 정렬");
    AppendMenuW(sheet_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sheet_m, MF_STRING, CMD_SCENARIO_CREATE, L"시나리오 브랜치 만들기 (분기)(&B)...");
    AppendMenuW(sheet_m, MF_STRING, CMD_SCENARIO_CHECKOUT, L"시나리오 브랜치 전환 (Checkout)(&K)...");
    AppendMenuW(sheet_m, MF_STRING, CMD_SCENARIO_MERGE, L"시나리오 3-Way 병합 (Merge)(&M)...");
    AppendMenuW(sheet_m, MF_STRING, CMD_SCENARIO_DELETE, L"시나리오 브랜치 삭제...");
    AppendMenuW(sheet_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sheet_m, MF_STRING, CMD_NAME_MANAGER, L"이름 관리자(&N)...\tCtrl+F3");
    AppendMenuW(sheet_m, MF_STRING, CMD_NAME_DEFINE, L"선택 영역 이름 정의...");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(sheet_m), L"시트(&S)");

    HMENU sec_m = CreatePopupMenu();
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_UNLOCK, L"암호화 열 잠금 해제(&U)...");
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_LOCK_ALL, L"모든 키 잠그기(&L)");
    AppendMenuW(sec_m, MF_STRING, CMD_KEY_CHANGE, L"선택한 암호화 열의 암호 변경...");
    AppendMenuW(sec_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_SCAN_PII, L"민감정보(PII) 스캔(&P)");
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_VERIFY_AUDIT, L"감사 로그 무결성 검사(&V)");
    AppendMenuW(sec_m, MF_STRING, CMD_SEC_EXPORT_AUDIT, L"감사 로그 내보내기 (JSON/CSV)(&E)...");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(sec_m), L"보안(&C)");

    HMENU ai_m = CreatePopupMenu();
    AppendMenuW(ai_m, MF_STRING, CMD_AI_TOGGLE_PIPE, L"MCP 파이프 서버 시작/중지(&N)");
    AppendMenuW(ai_m, MF_STRING, CMD_AI_COPY_MCP_CFG, L"MCP 설정 JSON 복사(&C)");
    AppendMenuW(ai_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(ai_m, MF_STRING, CMD_AI_AUTO, L"이 세션에서 AI 변경 자동 적용");
    AppendMenuW(ai_m, MF_STRING, CMD_AI_REVIEW, L"대기 중인 AI 제안 상세 검토 / 부분 승인(&D)...");
    AppendMenuW(ai_m, MF_STRING, CMD_AI_APPROVE, L"대기 중인 AI 제안 전체 승인(&A)");
    AppendMenuW(ai_m, MF_STRING, CMD_AI_REJECT, L"대기 중인 AI 제안 거절(&R)");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(ai_m), L"AI / MCP(&A)");

    HMENU view_m = CreatePopupMenu();
    AppendMenuW(view_m, MF_STRING, CMD_ZOOM_IN, L"확대\tCtrl+휠 위");
    AppendMenuW(view_m, MF_STRING, CMD_ZOOM_OUT, L"축소\tCtrl+휠 아래");
    AppendMenuW(view_m, MF_STRING, CMD_ZOOM_RESET, L"100%로 보기");
    AppendMenuW(view_m, MF_STRING, CMD_THEME_TOGGLE, L"밝은 테마 / 어두운 테마 전환");
    AppendMenuW(view_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(view_m, MF_STRING, CMD_FREEZE_TOP,L"첫 행 고정");
    AppendMenuW(view_m, MF_STRING, CMD_FREEZE_FIRST_COL, L"첫 열 고정");
    AppendMenuW(view_m, MF_STRING, CMD_FREEZE_CELL,L"현재 셀 기준 틀 고정");
    AppendMenuW(view_m, MF_STRING, CMD_UNFREEZE,L"틀 고정 해제");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_TOGGLE_INSP, L"검사기 패널 표시/숨기기(&T)");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_XRAY, L"수식 X-Ray (의존성 화살표·순환·병목)(&X)\tCtrl+Shift+D");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_PROFILE, L"통계 프로파일 모드 (헤더 히스토그램·결측률)(&P)");
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_OUTLIERS, L"통계적 이상치 강조 표시 (IQR/MAD)(&O)");
    AppendMenuW(view_m, MF_STRING | MF_CHECKED, CMD_VIEW_KPI_BAR, L"실시간 상단 KPI 바(&K)");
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
    AppendMenuW(fmt_m, MF_STRING, CMD_FORMAT_FONT, L"글꼴 및 크기…");
    AppendMenuW(fmt_m, MF_STRING, CMD_FONT_GROW, L"글꼴 크기 크게\tCtrl+Shift+>");
    AppendMenuW(fmt_m, MF_STRING, CMD_FONT_SHRINK, L"글꼴 크기 작게\tCtrl+Shift+<");
    AppendMenuW(fmt_m, MF_STRING, CMD_FONT_SIZE_CUSTOM, L"글꼴 크기 입력...");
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
    AppendMenuW(fmt_m, MF_STRING, CMD_FMT_WRAP, L"텍스트 줄 바꿈(&W)");
    AppendMenuW(fmt_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_ADD, L"조건부 서식 - 셀 강조 규칙...");
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_FORMULA, L"수식으로 강조...");
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_BAR, L"데이터 막대...");
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_SCALE, L"두 색조...");
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_SCALE3, L"세 색조 (최소·중앙값·최대)...");
    AppendMenuW(fmt_m, MF_STRING, CMD_MERGE, L"선택 영역 병합");
    AppendMenuW(fmt_m, MF_STRING, CMD_UNMERGE, L"병합 해제");
    AppendMenuW(fmt_m, MF_STRING, CMD_BORDERS, L"모든 테두리");
    AppendMenuW(fmt_m, MF_STRING, CMD_BORDER_COLOR, L"테두리 색...");
    AppendMenuW(fmt_m, MF_STRING, CMD_BORDER_CLEAR, L"테두리 지우기");
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_CLEAR_SEL, L"조건부 서식 - 선택 영역 규칙 지우기");
    AppendMenuW(fmt_m, MF_STRING, CMD_CF_CLEAR_ALL, L"조건부 서식 - 시트 규칙 모두 지우기");
    AppendMenuW(fmt_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(fmt_m, MF_STRING, CMD_FMT_CLEAR, L"서식 지우기");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(fmt_m), L"서식(&O)");

    HMENU data_m = CreatePopupMenu();
    AppendMenuW(data_m, MF_STRING, CMD_FILTER_TOGGLE, L"필터 켜기/끄기(&F)\tCtrl+Shift+L");
    AppendMenuW(data_m, MF_STRING, CMD_PIVOT_CREATE, L"선택 범위로 피벗 테이블 만들기...");
    AppendMenuW(data_m, MF_STRING, CMD_PIVOT_REFRESH, L"피벗 테이블 새로 고침");
    AppendMenuW(data_m, MF_STRING, CMD_MACRO_RECORD, L"선택 영역을 입력 매크로로 저장...");
    AppendMenuW(data_m, MF_STRING, CMD_MACRO_RUN, L"현재 셀부터 입력 매크로 실행...");
    AppendMenuW(data_m, MF_STRING, CMD_VBA_EXCEL, L"Excel에서 VBA 매크로 편집·실행 (복사본)...");
    AppendMenuW(data_m, MF_STRING, CMD_FILTER_COLUMN, L"현재 열 필터 조건...");
    AppendMenuW(data_m, MF_STRING, CMD_FILTER_CLEAR_CRITERIA, L"필터 조건 모두 지우기");
    AppendMenuW(data_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(data_m, MF_STRING, CMD_VALIDATION, L"데이터 유효성 검사 (드롭다운 목록·숫자 범위)(&V)...");
    AppendMenuW(data_m, MF_STRING, CMD_VALIDATION_CLEAR, L"선택 영역 유효성 검사 지우기");
    AppendMenuW(data_m, MF_STRING, CMD_CONTRACT_CHECK, L"열 데이터 계약 검사 · 위반 행 격리(&Q)...");
    AppendMenuW(data_m, MF_STRING, CMD_FX_RATES, L"환율 표 (통화 환산)(&X)...");
    AppendMenuW(data_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(data_m, MF_STRING, CMD_DATA_OPTIMIZE, L"시트 최적화 진단 & 압축 (Bloat·VLOOKUP)(&Z)...");
    AppendMenuW(data_m, MF_STRING, CMD_DATA_TIDY, L"비정형 시트 정규화 (Tidy Data / 3-Layer)(&T)...");
    AppendMenuW(data_m, MF_STRING, CMD_DATA_DIGEST, L"과학적 프로파일 대시보드 생성 (_Digest_)(&G)");
    AppendMenuW(data_m, MF_STRING, CMD_DATA_SQL_REFRESH, L"SQL 동적 바인딩 뷰 새로 고침(&R)");
    AppendMenuW(data_m, MF_STRING, CMD_DATA_OUTLINE_TOGGLE, L"스마트 아웃라인 (현재 열 기준 그룹 접기/펼치기)(&O)");
    AppendMenuW(data_m, MF_STRING, CMD_DATA_OUTLINE_COLLAPSE, L"스마트 아웃라인 - 모두 접기");
    AppendMenuW(data_m, MF_STRING, CMD_DATA_OUTLINE_EXPAND, L"스마트 아웃라인 - 모두 펼치기");
    AppendMenuW(data_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(data_m, MF_STRING, CMD_SORT_ASC, L"오름차순 정렬");
    AppendMenuW(data_m, MF_STRING, CMD_SORT_DESC, L"내림차순 정렬");
    AppendMenuW(data_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(data_m, MF_STRING, CMD_CHART_COLUMN, L"차트 삽입 - 세로 막대형");
    AppendMenuW(data_m, MF_STRING, CMD_CHART_STACKED_COL, L"차트 삽입 - 누적 세로 막대형");
    AppendMenuW(data_m, MF_STRING, CMD_CHART_BAR, L"차트 삽입 - 가로 막대형");
    AppendMenuW(data_m, MF_STRING, CMD_CHART_LINE, L"차트 삽입 - 꺾은선형");
    AppendMenuW(data_m, MF_STRING, CMD_CHART_AREA, L"차트 삽입 - 영역형");
    AppendMenuW(data_m, MF_STRING, CMD_CHART_PIE, L"차트 삽입 - 원형");
    AppendMenuW(data_m, MF_STRING, CMD_CHART_DOUGHNUT, L"차트 삽입 - 도넛형");
    AppendMenuW(data_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(data_m, MF_STRING, CMD_COL_INSERT, L"선택한 열 수만큼 왼쪽에 삽입");
    AppendMenuW(data_m, MF_STRING, CMD_COL_DELETE, L"선택한 열 삭제");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(data_m), L"데이터(&D)");

    HMENU help_m = CreatePopupMenu();
    AppendMenuW(help_m, MF_STRING, CMD_HELP_FUNCTIONS, L"함수 목록(&F)");
    AppendMenuW(help_m, MF_STRING, CMD_HELP_SHORTCUTS, L"단축키(&K)\tF1");
    AppendMenuW(help_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(help_m, MF_STRING, CMD_HELP_CHECK_UPDATE, L"업데이트 확인(&U)...");
    AppendMenuW(help_m, MF_STRING | MF_CHECKED, CMD_HELP_AUTO_UPDATE, L"시작 시 자동 업데이트 다운로드");
    AppendMenuW(help_m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(help_m, MF_STRING, CMD_HELP_ABOUT, L"AegisSheet 정보(&A)");
    AppendMenuW(bar, MF_POPUP, reinterpret_cast<UINT_PTR>(help_m), L"도움말(&H)");

    return bar;
}

LRESULT CALLBACK wnd_proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
    auto* app = reinterpret_cast<AegisApp*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    static const UINT find_message=RegisterWindowMessageW(FINDMSGSTRINGW);
    if (app && msg==find_message) { app->search_action(*reinterpret_cast<FINDREPLACEW*>(lParam)); InvalidateRect(hwnd,nullptr,FALSE); return 0; }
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
        case WM_CTLCOLORLISTBOX:
            if (app) {
                HDC hdc = reinterpret_cast<HDC>(wParam);
                const bool light = app->light_theme();
                SetTextColor(hdc, light ? RGB(17, 24, 39) : RGB(241, 245, 249));
                SetBkColor(hdc, light ? RGB(255, 255, 255) : RGB(12, 17, 24));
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
        case WM_MEASUREITEM:
            if (app && app->measure_font_item(reinterpret_cast<MEASUREITEMSTRUCT*>(lParam))) return TRUE;
            break;
        case WM_DRAWITEM:
            if (app && app->draw_font_item(reinterpret_cast<const DRAWITEMSTRUCT*>(lParam))) return TRUE;
            break;
        case WM_COMMAND:
            if (app && lParam && app->editor_command((HWND)lParam,HIWORD(wParam))) return 0;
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
        case WM_MOUSELEAVE:
            if (app) app->on_mouse_leave();
            return 0;
        case WM_TIMER:
            if (app && wParam == 71) app->drag_tick();
            if (app && wParam == 73) app->autosave_tick();
            if (app && wParam == 74) app->tooltip_tick();
            if (app && wParam == 75) {
                KillTimer(hwnd, 75);
                app->start_update_check(false);
            }
            return 0;
        case WM_INITMENUPOPUP:
            if (app && reinterpret_cast<HMENU>(wParam) == g_recent_menu) app->fill_recent_menu(g_recent_menu);
            break;
        case WM_CAPTURECHANGED:
            if (app) { app->cancel_interaction(); InvalidateRect(hwnd, nullptr, FALSE); }
            return 0;
        case WM_LBUTTONUP:
            if (app) {
                app->on_lbutton_up(app->to_dip(GET_X_LPARAM(lParam)),app->to_dip(GET_Y_LPARAM(lParam)));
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
                POINT wp{GET_X_LPARAM(lParam), GET_Y_LPARAM(lParam)}; // screen coordinates
                ScreenToClient(hwnd, &wp);
                app->on_wheel(GET_WHEEL_DELTA_WPARAM(wParam), app->to_dip(wp.x));
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_KEYDOWN:
            if (app) {
                app->on_key_down(wParam);
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_SYSKEYDOWN: // Alt+Down opens a cell's validation list, like Excel
            if (app && wParam == VK_DOWN && app->active_has_list()) {
                app->show_validation_list();
                InvalidateRect(hwnd, nullptr, FALSE);
                return 0;
            }
            break;
        case WM_IME_STARTCOMPOSITION:
            if (app && app->ime_enabled()) {
                app->ime_start();
                InvalidateRect(hwnd, nullptr, FALSE);
                return 0; // no floating composition window: the cell editor shows it
            }
            break;
        case WM_IME_COMPOSITION:
            if (app && app->ime_enabled()) {
                app->ime_update(hwnd, lParam);
                InvalidateRect(hwnd, nullptr, FALSE);
                return 0; // the result string is taken here, so no WM_CHAR follows
            }
            break;
        case WM_IME_ENDCOMPOSITION:
            if (app && app->ime_enabled()) {
                app->ime_end();
                InvalidateRect(hwnd, nullptr, FALSE);
                return 0;
            }
            break;
        case WM_APP + 77: // AegisApp::kImeHandoffMsg
            if (app) app->ime_handoff();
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
                    } else if (ext == ".csv" || ext == ".jsonl" || ext == ".ndjson") {
                        app->open_any_path(u8); // imports into the open workbook
                    }
                }
                DragFinish(hd);
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        case WM_APP_REFRESH:
            if (app && wParam) app->agent_applied();
            InvalidateRect(hwnd, nullptr, FALSE);
            return 0;
        case WM_APP_UPDATE_RESULT:
            if (app) app->on_update_result();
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
            if (app) {
                app->stop_background_tasks();
                app->drop_recovery(); // closed normally: the autosave copy is not needed
            }
            PostQuitMessage(0);
            return 0;
    }
    return DefWindowProcW(hwnd, msg, wParam, lParam);
}

} // namespace

int WINAPI wWinMain(HINSTANCE hInstance, HINSTANCE, PWSTR lpCmdLine, int nCmdShow) {
    bool smoke_test = (lpCmdLine && std::wcsstr(lpCmdLine, L"--smoke-test") != nullptr);
    // Activate ComCtl32 v6 Visual Styles declared in aegis_gui.manifest for all Win32 controls/dialogs
    INITCOMMONCONTROLSEX icc{sizeof(icc), ICC_STANDARD_CLASSES | ICC_LISTVIEW_CLASSES | ICC_PROGRESS_CLASS};
    InitCommonControlsEx(&icc);
    // Per-monitor DPI awareness: Direct2D renders in DIPs, so text stays sharp at 125-200% scaling
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.style = CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS;
    wc.lpfnWndProc = wnd_proc;
    wc.hInstance = hInstance;
    wc.hIcon = static_cast<HICON>(LoadImageW(
        hInstance, MAKEINTRESOURCEW(101), IMAGE_ICON,
        GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON), LR_DEFAULTCOLOR));
    wc.hIconSm = static_cast<HICON>(LoadImageW(
        hInstance, MAKEINTRESOURCEW(101), IMAGE_ICON,
        GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR));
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
    int argc_files = 0;
    LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (argv) {
        if (argc >= 2 && argv[1][0] != L'-') argc_files = 1;
        if (argc >= 2 && argv[1][0] != L'-') {
            std::filesystem::path fp(argv[1]);
            std::string ext = aegis::ascii_lower(wide_to_utf8(fp.extension().wstring()));
            if (ext == ".aegis" || ext == ".xlsx" || ext == ".xlsm" || ext == ".csv" || ext == ".jsonl" || ext == ".ndjson") app.open_any_path(wide_to_utf8(argv[1]));
        }
        LocalFree(argv);
    }

    ShowWindow(hwnd, nCmdShow);
    UpdateWindow(hwnd);
    if (argc_files == 0) app.offer_recovery();
    SetTimer(hwnd, 73, 5 * 60 * 1000, nullptr); // autosave check every five minutes

    MSG msg{};
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        if (app.search_window_ && IsDialogMessageW(app.search_window_,&msg)) continue;
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return static_cast<int>(msg.wParam);
}
