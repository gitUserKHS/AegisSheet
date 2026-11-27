#pragma once

#include "core/dag.hpp"
#include "core/formula.hpp"
#include "core/storage.hpp"
#include "core/types.hpp"
#include "core/versioning.hpp"

#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace aegis {

struct Sheet {
    std::string name;
    std::vector<Column> columns;
    uint64_t max_row = 0;

    Sheet() = default;
    Sheet(const Sheet&) = delete;
    Sheet& operator=(const Sheet&) = delete;
    Sheet(Sheet&&) noexcept = default;
    Sheet& operator=(Sheet&&) noexcept = default;

    [[nodiscard]] int find_column_index(std::string_view col_name) const noexcept;
};

struct EditResult {
    bool ok = true;
    CellValue value{};
    std::string error;
    uint64_t commit_id = 0;
};

struct CryptoHooks {
    std::function<bool(std::string_view key_id)> is_key_unlocked;
    std::function<std::optional<std::string>(
        std::string_view key_id,
        std::string_view sheet,
        std::string_view col_name,
        uint64_t row,
        const EncryptedCellBlob& blob)> decrypt_cell;
    std::function<std::optional<EncryptedCellBlob>(
        std::string_view key_id,
        std::string_view sheet,
        std::string_view col_name,
        uint64_t row,
        std::string_view plaintext)> encrypt_cell;
};

using WasmHook = std::function<CellValue(std::string_view module, std::string_view func, const std::vector<double>& args)>;

class Workbook {
public:
    Workbook();
    ~Workbook() = default;
    Workbook(const Workbook&) = delete;
    Workbook& operator=(const Workbook&) = delete;
    Workbook(Workbook&&) noexcept = default;
    Workbook& operator=(Workbook&&) noexcept = default;

    bool create_sheet(std::string name, std::vector<ColumnSchema> cols = {});
    void create_or_replace_sheet(std::string name, std::vector<ColumnSchema> cols);
    bool rename_sheet(const std::string& old_name, const std::string& new_name, std::string& out_error);
    bool delete_sheet(const std::string& name, std::string& out_error);

    bool add_column(const std::string& sheet_name, ColumnSchema schema, std::string& out_error);
    bool update_column_schema(
        const std::string& sheet_name,
        uint32_t col_idx,
        const ColumnSchema& new_schema,
        std::string& out_error);
    bool insert_row(const std::string& sheet_name, uint64_t at_row, std::string& out_error);
    bool delete_row(const std::string& sheet_name, uint64_t at_row, std::string& out_error);
    bool sort_sheet_by_column(const std::string& sheet_name, uint32_t col_idx, bool ascending, std::string& out_error);
    [[nodiscard]] std::vector<CellCoord> find_cells(
        std::string_view sheet_name,
        std::string_view query,
        bool case_sensitive = false,
        size_t max_results = 200) const;

    [[nodiscard]] Sheet* get_sheet(std::string_view name) noexcept;
    [[nodiscard]] const Sheet* get_sheet(std::string_view name) const noexcept;
    [[nodiscard]] std::vector<std::string> sheet_names() const;

    // Cell manipulation (validates strict types, units, updates DAG, triggers parallel recalc)
    EditResult set_cell(
        const std::string& sheet_name,
        CellCoord coord,
        std::string_view raw_input,
        const std::string& author = "human",
        const std::string& actor_type = "human",
        const std::string& message = "",
        bool record_commit = true);

    EditResult set_cells_batch(
        const std::string& sheet_name,
        const std::vector<std::pair<CellCoord, std::string>>& edits,
        const std::string& author = "human",
        const std::string& message = "Batch edit");

    [[nodiscard]] bool can_undo() const noexcept { return !undo_stack_.empty(); }
    [[nodiscard]] bool can_redo() const noexcept { return !redo_stack_.empty(); }
    bool undo(const std::string& author = "human");
    bool redo(const std::string& author = "human");
    void clear_undo_history();
    void rebuild_dag_and_recalc_all();

    // Validates a batch of edits without modifying main (used by AI Gatekeeper)
    [[nodiscard]] std::pair<bool, std::string> validate_patch_for_staging(
        const std::string& sheet_name,
        CellCoord coord,
        std::string_view raw_input,
        RawCellState& out_state) const;

    // Bulk load dense numeric columns (supports multi-million-row sheets)
    bool bulk_load_doubles(const std::string& sheet_name, uint32_t col, uint64_t start_row, std::span<const double> values);
    bool bulk_load_ints(const std::string& sheet_name, uint32_t col, uint64_t start_row, std::span<const int64_t> values);

    // Value & display access with encryption awareness
    [[nodiscard]] CellValue get_cell_value(std::string_view sheet_name, CellCoord coord, bool for_agent = false) const;
    [[nodiscard]] std::string get_display_value(std::string_view sheet_name, CellCoord coord, bool for_agent = false) const;
    [[nodiscard]] RawCellState capture_raw_state(std::string_view sheet_name, CellCoord coord) const;

    // Formula debugging & DAG inspection
    [[nodiscard]] DebugEvalResult debug_formula_cell(std::string_view sheet_name, CellCoord coord) const;
    [[nodiscard]] DagInspection inspect_dag(std::string_view sheet_name, CellCoord coord, int max_depth = 3) const;

    // Simulate overlay recalc on top of main without mutating main (used by VersionControl::diff_branch)
    [[nodiscard]] std::map<FullCellKey, CellValue> simulate_overlay_recalc(
        const std::map<FullCellKey, RawCellState>& overlay,
        const std::vector<FullCellKey>& changed_keys) const;

    // Optional security & WASM hooks (injected by Security layer)
    void set_crypto_hooks(CryptoHooks hooks) { crypto_hooks_ = std::move(hooks); }
    void set_wasm_hook(WasmHook hook) { wasm_hook_ = std::move(hook); }
    [[nodiscard]] bool is_key_unlocked(std::string_view key_id) const;

    [[nodiscard]] DependencyGraph& dag() noexcept { return dag_; }
    [[nodiscard]] const DependencyGraph& dag() const noexcept { return dag_; }
    [[nodiscard]] VersionControl& versioning() noexcept { return vc_; }
    [[nodiscard]] const VersionControl& versioning() const noexcept { return vc_; }
    [[nodiscard]] ThreadPool& pool() noexcept { return *pool_; }

private:
    std::vector<Sheet> sheets_;
    DependencyGraph dag_;
    VersionControl vc_;
    mutable std::unique_ptr<ThreadPool> pool_;
    CryptoHooks crypto_hooks_{};
    WasmHook wasm_hook_{};
    std::vector<std::vector<CellChange>> undo_stack_;
    std::vector<std::vector<CellChange>> redo_stack_;

    [[nodiscard]] EvalContext make_eval_context(
        const std::string& current_sheet,
        const std::map<FullCellKey, RawCellState>* overlay = nullptr,
        const std::map<FullCellKey, CellValue>* overlay_computed = nullptr) const;
};

// Creates a clean blank workbook ready for daily spreadsheet authoring
[[nodiscard]] Workbook create_blank_workbook();

// Populates a rich showcase workbook (Sales, Logistics, Employees)
[[nodiscard]] Workbook create_demo_workbook();

} // namespace aegis
