#pragma once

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

#include "core/storage.hpp"
#include "core/workbook.hpp"

#include <optional>
#include <map>
#include <set>
#include <string>
#include <string_view>

namespace aegis::gui {

[[nodiscard]] std::wstring utf8_to_wide(std::string_view s);
[[nodiscard]] std::string wide_to_utf8(std::wstring_view w);

[[nodiscard]] std::optional<std::string> open_file_dialog(
    HWND owner,
    const wchar_t* title,
    const wchar_t* filter);

[[nodiscard]] std::optional<std::string> save_file_dialog(
    HWND owner,
    const wchar_t* title,
    const wchar_t* filter,
    const wchar_t* default_ext);

bool clipboard_set_text(HWND owner, std::string_view utf8);
[[nodiscard]] std::optional<std::string> clipboard_get_text(HWND owner);

[[nodiscard]] std::optional<std::string> prompt_text_dialog(
    HWND owner,
    const std::wstring& title,
    const std::wstring& label,
    const std::string& initial,
    bool password_mode = false);

// Multi-line text entry (lines separated by '\n' in the result)
[[nodiscard]] std::optional<std::string> prompt_multiline_dialog(
    HWND owner,
    const std::wstring& title,
    const std::wstring& label,
    const std::string& initial);

// A small form: one row per field (text box, drop-down, check box, colour button, list or plain
// text). Returns the index of the button pressed (buttons[0] is the default), or -1 when the form
// was cancelled. Field values are updated in place only when a button was pressed.
struct FormField {
    enum class Kind { Text, Combo, Check, Color, List, Info } kind = Kind::Text;
    std::wstring label;
    std::string text;                  // Text
    std::vector<std::wstring> options; // Combo / List
    int selected = 0;                  // Combo / List
    bool checked = false;              // Check
    uint32_t color = 0;                // Color (0xRRGGBB)
    bool password = false;             // Text
};
int form_dialog(HWND owner, const std::wstring& title, std::vector<FormField>& fields,
                const std::vector<std::wstring>& buttons = {L"확인"});

enum class FilterChoice { Cancel, Apply, Custom };
FilterChoice filter_checklist(HWND owner, const std::wstring& title, std::map<std::string,bool>& values);

struct ColumnDialogResult {
    bool accepted = false;
    ColumnSchema schema{};
    bool encryption_changed = false;
    std::string passphrase;
};

[[nodiscard]] ColumnDialogResult column_schema_dialog(
    HWND owner,
    const ColumnSchema& current,
    bool is_new_column);

int confirm_yes_no_cancel(
    HWND owner,
    const std::wstring& title,
    const std::wstring& message);

enum class ProposalReviewAction : uint8_t {
    Cancel = 0,
    ApproveSelectedAndRejectRest,
    ApproveSelectedKeepRest,
    RejectAll
};

struct ProposalReviewResult {
    ProposalReviewAction action = ProposalReviewAction::Cancel;
    std::vector<FullCellKey> selected_keys;
};

// Interactive Dry-Run Diff & cell/range-level partial approval dialog for a staged AI proposal
[[nodiscard]] ProposalReviewResult proposal_review_dialog(
    HWND owner,
    const Workbook& wb,
    const StagingBranch& branch);

// Interactive 3-Way Scenario Merge conflict resolution dialog (Ours / Theirs / Manual)
[[nodiscard]] std::optional<std::map<FullCellKey, MergeResolution>> merge_conflicts_dialog(
    HWND owner,
    const ThreeWayDiffReport& diff);

} // namespace aegis::gui
