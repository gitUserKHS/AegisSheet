#pragma once

#include "core/workbook.hpp"

#include <cstdint>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace aegis {

// Serializable transformation recipe so identical monthly report layouts can be re-normalized in 1 click
struct TidyRecipe {
    uint64_t header_start_row = 0;
    uint32_t header_row_count = 1;
    uint64_t data_start_row = 1;
    bool unmerge_and_fill_down = true;
    bool drop_subtotal_rows = true;
    bool unpivot = false;
    std::vector<uint32_t> id_cols;
    std::vector<uint32_t> value_cols;
    std::string var_name = "Period";
    std::string val_name = "Value";
    std::vector<std::string> column_names;

    [[nodiscard]] std::string to_json() const;
    [[nodiscard]] static std::optional<TidyRecipe> from_json(std::string_view json, std::string& out_error);
};

struct SubtotalRecord {
    uint64_t source_row = 0; // 1-based row number in original sheet
    std::string label;
    bool is_grand_total = false;
    std::map<uint32_t, Decimal128> col_totals;
    Decimal128 row_sum{};
};

struct TidyAnalysis {
    bool ok = true;
    std::string error;
    std::string source_sheet;
    TidyRecipe suggested_recipe;
    std::vector<uint64_t> skipped_title_rows;
    std::vector<SubtotalRecord> subtotal_rows;
    bool detected_wide_periods = false;
    std::vector<uint32_t> detected_period_cols;
    std::vector<uint32_t> excluded_total_cols;
    uint64_t estimated_tidy_rows = 0;
};

struct TidyResult {
    bool ok = true;
    std::string error;
    std::string raw_sheet;
    std::string tidy_sheet;   // _Tidy_<SheetName>
    std::string digest_sheet; // _Digest_<SheetName>
    uint64_t source_data_rows = 0;
    uint64_t subtotal_rows_excluded = 0;
    uint64_t tidy_rows_written = 0;
    Decimal128 tidy_grand_total{};
    std::optional<Decimal128> raw_subtotal_grand_total;
    bool totals_match_exact = true;            // every reconciled column equals its subtotal total
    std::vector<uint32_t> mismatched_columns;  // source columns whose data sum differs from it
    TidyRecipe applied_recipe;
};

[[nodiscard]] std::string tidy_sheet_name(std::string_view raw_sheet);
[[nodiscard]] std::string digest_sheet_name(std::string_view raw_sheet);

// Heuristic analyzer & non-destructive 3-Layer (Raw -> _Tidy_ -> _Digest_) normalization engine
class TidyEngine {
public:
    [[nodiscard]] static bool is_period_header(std::string_view header) noexcept;

    [[nodiscard]] static TidyAnalysis analyze(const Workbook& wb, std::string_view sheet_name);

    // Applies a recipe non-destructively: marks raw sheet as read-only RawSnapshot,
    // builds _Tidy_<Sheet> with _src_row provenance and _Digest_<Sheet> with Decimal128 reconciliation.
    [[nodiscard]] static TidyResult apply(
        Workbook& wb,
        std::string_view sheet_name,
        const TidyRecipe& recipe);

    // Convenience: analyze + apply suggested recipe in one step
    [[nodiscard]] static TidyResult normalize_auto(Workbook& wb, std::string_view sheet_name);
};

} // namespace aegis
