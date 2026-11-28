#pragma once

#include "core/workbook.hpp"

#include <array>
#include <cstdint>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace aegis {

struct TopValueEntry {
    std::string value;
    uint64_t count = 0;
};

struct ColumnProfile {
    uint32_t col_idx = 0;
    std::string col_name;
    StrongType schema_type = StrongType::Any;
    std::string unit;
    bool encrypted = false;
    std::string badge; // "Encrypted (****)" when encrypted

    uint64_t total_rows = 0;
    uint64_t non_empty_count = 0;
    uint64_t null_count = 0;
    double missing_pct = 0.0;

    uint64_t distinct_count = 0;
    bool distinct_is_approx = false;

    // Type mix across non-empty cells
    uint64_t numeric_count = 0;
    uint64_t string_count = 0;
    uint64_t date_count = 0;
    uint64_t bool_count = 0;
    uint64_t error_count = 0;

    // Numeric summary (populated only when !encrypted && numeric_count > 0)
    bool has_numeric_stats = false;
    bool used_avx2 = false;
    double min_val = 0.0;
    double q1 = 0.0;
    double median = 0.0;
    double q3 = 0.0;
    double max_val = 0.0;
    double iqr = 0.0;
    double mean = 0.0;
    double stddev = 0.0;
    double skewness = 0.0;
    double mad = 0.0; // Median Absolute Deviation

    // Outlier fences & counts (IQR 1.5x and modified Z-score via MAD > 3.5)
    double iqr_lower = 0.0;
    double iqr_upper = 0.0;
    uint64_t iqr_outlier_count = 0;
    uint64_t mad_outlier_count = 0;
    std::vector<uint64_t> outlier_sample_rows; // up to 200 0-based row indices

    std::array<uint64_t, 16> histogram{};
    std::vector<TopValueEntry> top_values; // Top-5 most frequent values

    [[nodiscard]] bool is_numeric_outlier(double v) const noexcept {
        if (encrypted || !has_numeric_stats) return false;
        if (iqr > 0.0 && (v < iqr_lower || v > iqr_upper)) return true;
        if (mad > 1e-12 && (0.67448975 * std::abs(v - median) / mad) > 3.5) return true;
        return false;
    }
};

struct DuplicateCluster {
    std::string key_preview;
    uint64_t first_row = 0;
    uint64_t count = 0;
    std::vector<uint64_t> sample_rows;
};

struct CorrelationEntry {
    uint32_t col_a = 0;
    uint32_t col_b = 0;
    std::string name_a;
    std::string name_b;
    double pearson_r = 0.0;
    uint64_t pair_count = 0;
};

struct SheetProfile {
    bool ok = true;
    std::string error;
    std::string sheet;
    uint64_t row_count = 0;
    uint32_t col_count = 0;
    double elapsed_ms = 0.0;

    std::vector<ColumnProfile> columns;

    // Row-level duplicate quality diagnostics (encrypted columns excluded)
    uint64_t duplicate_row_count = 0;
    std::vector<DuplicateCluster> duplicate_clusters;

    // Cross-column Pearson correlation matrix (upper triangle, non-encrypted numeric pairs)
    std::vector<CorrelationEntry> correlations;
};

struct ProfileOptions {
    bool compute_duplicates = true;
    bool compute_correlations = true;
    std::vector<uint32_t> key_cols; // optional key columns for key-based duplicate clustering (empty = full row)
    uint64_t max_duplicate_scan_rows = 200'000;
};

// Smart Outline (Task 3.4): contiguous category/date group folding with live summaries
struct OutlineGroup {
    uint64_t start_row = 0;
    uint64_t end_row = 0; // inclusive
    uint64_t count = 0;
    std::string label;
    bool collapsed = false;
    bool has_numeric_agg = false;
    Decimal128 sum{};
    double avg = 0.0;
};

struct SmartOutline {
    bool active = false;
    std::string sheet;
    uint32_t group_col = 0;
    uint32_t value_col = 0; // numeric column summarized in collapsed group headers (UINT32_MAX = none)
    uint64_t header_rows = 1;
    std::vector<OutlineGroup> groups;

    // O(log G) view-row <-> sheet-row mapping so 500k-row sheets stay smooth with zero frame drops
    struct ViewRowMapping {
        uint64_t sheet_row = 0;
        int group_idx = -1;        // >= 0 when this view row is a collapsed group summary header
        bool is_group_header = false;
    };

    [[nodiscard]] uint64_t visible_row_count(uint64_t total_sheet_rows) const noexcept;
    [[nodiscard]] ViewRowMapping map_view_row(uint64_t view_row) const noexcept;
    void set_all_collapsed(bool collapsed);
};

// Live Top KPI Bar summary (Task 3.4)
struct KpiSummary {
    uint64_t row_count = 0;
    uint64_t numeric_count = 0;
    uint64_t missing_count = 0;
    uint64_t outlier_count = 0;
    bool has_sum = false;
    bool encrypted_redacted = false;
    Decimal128 sum_dec{};
    double sum_double = 0.0;
    bool has_median = false;
    double median = 0.0;
    std::string unit;
    std::string scope_label;
};

class ScientificProfiler {
public:
    // Profiles one column with AVX2 2-pass statistics & 16-bin histogram (< 50ms for 1M rows).
    // Fail-closed: encrypted columns return badge "Encrypted (****)" with zero statistics.
    [[nodiscard]] static ColumnProfile profile_column(
        const Sheet& sh,
        uint32_t col_idx,
        uint64_t start_row = 0);

    // Full sheet profile: per-column profiles, outlier detection, duplicates, Pearson correlations.
    [[nodiscard]] static SheetProfile profile_sheet(
        const Workbook& wb,
        std::string_view sheet_name,
        const ProfileOptions& opts = {});

    // Writes or refreshes _Digest_<Sheet> dashboard (encrypted columns strictly excluded & masked).
    static bool populate_digest_sheet(Workbook& wb, const SheetProfile& profile);

    // Builds a SmartOutline grouping contiguous runs of `group_col` (skips encrypted columns).
    [[nodiscard]] static SmartOutline build_smart_outline(
        const Workbook& wb,
        std::string_view sheet_name,
        uint32_t group_col,
        uint64_t header_rows = 1,
        bool initially_collapsed = false);

    // Computes fast live KPI bar metrics for a selection or filtered visible column.
    [[nodiscard]] static KpiSummary compute_kpi_summary(
        const Workbook& wb,
        std::string_view sheet_name,
        CellCoord sel_start,
        CellCoord sel_end,
        const SheetProfile* cached_profile = nullptr);
};

} // namespace aegis
