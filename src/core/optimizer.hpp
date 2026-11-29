#pragma once

#include "core/workbook.hpp"

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace aegis {

enum class FormulaBottleneckKind : uint8_t {
    WholeColumnRef = 0,
    RepeatedVlookup,
    VolatileChain
};

[[nodiscard]] std::string_view to_string(FormulaBottleneckKind kind) noexcept;

struct BloatSummary {
    std::string sheet;
    uint64_t ghost_style_cells = 0;    // styled cells with no value/formula/spill/merge
    uint64_t default_style_cells = 0;  // explicit default-style map entries
    uint64_t declared_max_row = 0;
    uint64_t actual_max_row = 0;
    uint32_t trailing_empty_cols = 0;
    uint64_t orphan_row_heights = 0;
    uint64_t duplicate_cond_rules = 0;
    uint64_t empty_chunks = 0;
    size_t estimated_savings_bytes = 0;
};

struct FormulaBottleneck {
    FormulaBottleneckKind kind = FormulaBottleneckKind::WholeColumnRef;
    std::string sheet;
    CellCoord start{};
    CellCoord end{};
    uint64_t formula_count = 1;
    double total_eval_us = 0.0;
    uint64_t downstream_dependents = 0;
    std::string sample_formula;
    std::string suggested_rewrite;
    std::string sql_alternative;
};

struct OptimizeOptions {
    bool dry_run = true;
    bool remove_ghost_styles = true;
    bool trim_used_range = true;
    bool dedup_cond_rules = true;
    bool compact_chunks = true;
    bool tighten_whole_column_refs = true;
    bool vectorize_repeated_vlookup = true;
    uint64_t min_vlookup_cluster = 8;
    bool verify_values = true;
    // Set when a dry run of the same workbook revision already optimized and verified a copy:
    // the apply step then skips building and checking a second copy (the values of the real
    // workbook are still verified after applying)
    bool candidate_already_verified = false;
};

struct OptimizationReport {
    bool ok = true;
    std::string error;
    bool dry_run = true;

    size_t memory_before_bytes = 0;
    size_t memory_after_bytes = 0;
    double recalc_before_ms = 0.0;
    double recalc_after_ms = 0.0;

    uint64_t ghost_styles_removed = 0;
    uint64_t duplicate_rules_removed = 0;
    uint64_t trailing_cols_trimmed = 0;
    uint64_t orphan_heights_removed = 0;
    uint64_t whole_col_formulas_tightened = 0;
    uint64_t vlookup_formulas_collapsed = 0;
    uint64_t vlookup_array_anchors_created = 0;

    uint64_t verified_cells = 0;
    uint64_t mismatched_cells = 0;
    uint64_t volatile_cells_skipped = 0; // NOW()/RAND()-driven cells cannot be compared run to run
    bool all_values_match = true;
    std::vector<FullCellKey> mismatch_samples; // first few cells whose value would change

    std::vector<BloatSummary> bloat_by_sheet;
    std::vector<FormulaBottleneck> bottlenecks;
};

class SheetOptimizer {
public:
    // Estimates live in-memory footprint (column chunks, styles, formulas, DAG)
    [[nodiscard]] static size_t estimate_workbook_memory(const Workbook& wb);

    // Non-destructive scan for bloat (ghost styles, oversized UsedRange, duplicate rules)
    // and formula bottlenecks (whole-column refs, repeated VLOOKUP clusters, volatile chains).
    [[nodiscard]] static OptimizationReport analyze(const Workbook& wb, uint64_t min_vlookup_cluster = 8);

    // Always optimizes a scratch copy first and compares every formula result with the original.
    // dry_run: reports only. Otherwise the changes are applied to wb only when every compared
    // value matches; on any mismatch ok = false and wb is left exactly as it was.
    // Ghost styles are formats outside the used data rectangle (rows/columns past the last value);
    // formatting of empty cells inside the data area is deliberate and kept.
    [[nodiscard]] static OptimizationReport run(Workbook& wb, const OptimizeOptions& opts = {});
};

} // namespace aegis
