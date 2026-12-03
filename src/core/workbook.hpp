#pragma once
#include <set>

#include "core/currency.hpp"
#include "core/dag.hpp"
#include "core/formula.hpp"
#include "core/schema_contract.hpp"
#include "core/storage.hpp"
#include "core/style_map.hpp"
#include "core/types.hpp"
#include "core/versioning.hpp"

#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace aegis {

// ============================================================================
// Presentation layer: conditional formatting, AutoFilter, charts (CellStyle in types.hpp)
// ============================================================================

// "Highlight cells where value <criterion>": criterion uses COUNTIF syntax
// (">=1000", "<0", "서울", "*역*", "<>", "서울|부산" = any of)
enum class CondKind : uint8_t { Highlight, Formula, DataBar, ColorScale };
struct CondRule {
    CellCoord start{};
    CellCoord end{};
    std::string criterion;
    CellStyle style; // bold / font colour / fill applied on match
    CondKind kind = CondKind::Highlight;
    uint32_t low_color = 0xFFFFFF;
    std::optional<uint32_t> midpoint_color; // three-color scale, 50th percentile
    bool operator==(const CondRule&) const = default;
};

struct FilterClause {
    std::string criterion;
    bool conjunction = true;
};

struct AutoFilter {
    bool active = false;
    uint64_t header_row = 0; // row holding the column titles; data starts below it
    uint32_t c0 = 0;
    uint32_t c1 = 0;
    std::map<uint32_t, std::string> criteria; // column -> first condition
    std::map<uint32_t, FilterClause> second;
    std::map<uint32_t, std::set<std::string>> values;
};

enum class ChartType : uint8_t {
    Column = 0,
    Bar = 1,
    Line = 2,
    Pie = 3,
    Area = 4,
    StackedColumn = 5,
    Doughnut = 6
};

struct ChartSpec {
    ChartType type = ChartType::Column;
    std::string title;
    CellCoord data_start{}; // block whose first row may hold series names and
    CellCoord data_end{};   // whose first column may hold category labels
    CellCoord anchor{};     // top-left cell the chart is drawn over
    uint32_t width_px = 480;
    uint32_t height_px = 300;
    bool show_data_labels = false;
    bool show_legend = true;
    bool show_gridlines = true;
    bool switch_row_col = false;
    std::vector<std::string> series_names;
};

// How a chart's data block is read: optional header row (series names) and optional
// first column (category labels); every other column is one numeric series.
struct ChartSeries {
    std::string name;
    uint32_t col = 0;  // series in columns: the column holding the values
    uint64_t row = 0;  // series in rows (ChartSpec::switch_row_col): the row holding the values
    std::vector<std::optional<double>> values;
};
struct ChartData {
    bool header_row = false;
    bool category_col = false;
    bool has_encrypted = false;
    std::string value_format;
    std::string value_unit;
    std::vector<std::string> categories;
    std::vector<ChartSeries> series;
};

// A dynamic-array formula (anchor) and the block it spills into
struct SpillInfo {
    uint32_t rows = 1;
    uint32_t cols = 1;
    bool blocked = false; // #SPILL!: something occupies the target block
};

struct CellBlock {
    CellCoord start{}, end{};
    bool contains(CellCoord c) const { return start.row <= c.row && c.row <= end.row && start.col <= c.col && c.col <= end.col; }
    bool overlaps(const CellBlock& b) const {
        return start.row <= b.end.row && b.start.row <= end.row && start.col <= b.end.col && b.start.col <= end.col;
    }
    bool operator==(const CellBlock&) const = default;
};
enum class PivotOp { Sum, Count, Average };
struct PivotTable {
    std::string name, source_sheet;
    CellBlock source, output;
    uint32_t group_col = 0, value_col = 1; // absolute source columns
    PivotOp op = PivotOp::Sum;
    std::string caption;
};
struct PivotGroup {
    CellValue label;
    double total = 0;
    uint64_t numbers = 0, present = 0;
    CellValue result(PivotOp op) const;
};
struct PivotData {
    std::vector<PivotGroup> groups;
    PivotGroup grand;
};
// Data validation (Excel "Data Validation"): a dropdown list or a numeric range
enum class ValidationKind : uint8_t { List = 0, Whole, Decimal };
struct DataValidation {
    CellBlock range;
    ValidationKind kind = ValidationKind::List;
    std::vector<std::string> items; // List: allowed entries (shown as an in-cell dropdown)
    double min = 0, max = 0;        // Whole / Decimal: inclusive bounds
    bool operator==(const DataValidation&) const = default;
};
// Parses "서울,부산,인천" (list), "1~100" (decimal range) or "정수 1~100" / "int 1~100" (whole range)
[[nodiscard]] std::optional<DataValidation> parse_validation_spec(std::string_view spec, CellBlock range);
[[nodiscard]] std::string validation_spec(const DataValidation& v);
struct CellMacro {
    CellCoord origin;
    uint32_t columns = 1;
    std::vector<std::string> inputs; // row-major; formulas relative to origin
};
struct DataBar {
    double fraction = 0;
    uint32_t color = 0;
    double axis = 0;
};
struct CondExtent {
    double low = 0, high = 0, median = 0;
};
using CondExtentCache = std::map<const CondRule*, CondExtent>; // scoped to a single paint

// Non-destructive 3-Layer sheet provenance (RawSnapshot -> _Tidy_ -> _Digest_)
enum class SheetLayer : uint8_t { Standard = 0, RawSnapshot, Tidy, Digest };
[[nodiscard]] inline std::string_view to_string(SheetLayer l) noexcept {
    switch (l) {
        case SheetLayer::Standard: return "Standard";
        case SheetLayer::RawSnapshot: return "RawSnapshot";
        case SheetLayer::Tidy: return "Tidy";
        case SheetLayer::Digest: return "Digest";
    }
    return "Standard";
}
struct LayerLink {
    SheetLayer layer = SheetLayer::Standard;
    std::string source_sheet;
    bool read_only = false;
};

// Dynamic SQL view binding metadata: allows refreshing a query-backed sheet in-place
struct SqlViewBinding {
    bool active = false;
    std::string sql;
    uint64_t last_rows = 0;
};

struct Sheet {
    std::string name;
    LayerLink layer_link{};
    SqlViewBinding sql_binding{};
    std::vector<Column> columns;
    uint64_t max_row = 0;
    StyleMap styles; // cell formatting, stored as per-column runs of shared styles
    std::string code_name;
    std::map<std::string, CellMacro> macros;
    std::vector<PivotTable> pivots;
    std::vector<CellBlock> merges;
    const CellBlock* merge_at(CellCoord coord) const;
    std::vector<CondRule> cond_rules;
    uint64_t frozen_rows = 0;
    uint32_t frozen_cols = 0;
    AutoFilter filter;
    std::vector<ChartSpec> charts;
    std::map<CellCoord, SpillInfo> spills;
    std::map<uint64_t, uint32_t> row_heights; // row -> height in px (absent = default 25 px)
    std::vector<DataValidation> validations;
    // Rows and columns the user hid (separate from rows a filter hides)
    std::set<uint64_t> hidden_rows;
    std::set<uint32_t> hidden_cols;
    // Cell notes (plain text) and hyperlinks (http, https or mailto)
    std::map<CellCoord, std::string> notes;
    std::map<CellCoord, std::string> links;

    static constexpr uint32_t kDefaultRowHeight = 25;
    [[nodiscard]] uint32_t row_height(uint64_t row) const {
        auto it = row_heights.find(row);
        return it == row_heights.end() ? kDefaultRowHeight : it->second;
    }
    [[nodiscard]] const DataValidation* validation_at(CellCoord coord) const;

    Sheet() = default;
    Sheet(const Sheet&) = delete;
    Sheet& operator=(const Sheet&) = delete;
    Sheet(Sheet&&) noexcept = default;
    Sheet& operator=(Sheet&&) noexcept = default;

    [[nodiscard]] int find_column_index(std::string_view col_name) const noexcept;
    [[nodiscard]] Sheet clone() const;
    [[nodiscard]] uint64_t cell_count() const noexcept;
};

// Full copy of every sheet, captured before a structural edit so it can be undone
// A workbook-level defined name: a constant, a reference, a formula or a =LAMBDA(...) function
struct DefinedName {
    std::string name;    // as the user wrote it (lookups ignore case)
    std::string formula; // "=Sheet1!$A$2:$A$100", "=0.1", "=LAMBDA(x, y, x*y)"
    std::string comment;
    bool operator==(const DefinedName&) const = default;
};

struct WorkbookSnapshot {
    std::vector<Sheet> sheets;
    std::optional<ExchangeRateTable> fx; // workbook exchange rates at capture time
    std::optional<std::map<std::string, DefinedName>> names;
};

// Outcome of checking a sheet (or an import) against its column contracts
struct ContractReport {
    uint64_t checked = 0;
    uint64_t passed = 0;
    uint64_t quarantined = 0;
    std::string quarantine_sheet;                   // empty when nothing was quarantined
    std::vector<QuarantineRow> rows;                // rejected rows (source row numbers are 1-based)
    std::map<std::string, uint64_t> column_counts;  // violations per contract column
    std::vector<std::string> warnings;              // e.g. contract columns missing from the data
};

struct StyleChange { CellCoord coord; CellStyle before, after; };
struct WidthChange { uint32_t col, before, after; };
struct HeightChange { uint64_t row; uint32_t before, after; }; // 0 = default height
using CellStyles = std::map<CellCoord, CellStyle>;
struct UndoEntry {
    std::vector<CellChange> changes;            // cell-level edit (replayed through set_cell)
    std::shared_ptr<WorkbookSnapshot> snapshot; // structural edit (whole-state swap)
    std::string label;
    std::string sheet;
    std::vector<StyleChange> styles;
    std::optional<WidthChange> width;
    std::vector<HeightChange> heights;
    std::optional<std::pair<CellCoord, CellCoord>> panes;
};

struct EditResult {
    bool ok = true;
    CellValue value{};
    std::string error;
    uint64_t commit_id = 0;
};

// The column schema is passed whole so the crypto layer can bind the right AAD:
// v2 columns (enc_uid set) bind the immutable column ID; legacy columns bind sheet:column:row.
struct CryptoHooks {
    std::function<bool(std::string_view key_id)> is_key_unlocked;
    std::function<std::optional<std::string>(
        const ColumnSchema& col,
        std::string_view sheet,
        uint64_t row,
        const EncryptedCellBlob& blob)> decrypt_cell;
    std::function<std::optional<EncryptedCellBlob>(
        const ColumnSchema& col,
        std::string_view sheet,
        uint64_t row,
        std::string_view plaintext)> encrypt_cell;
};

using WasmHook = std::function<CellValue(std::string_view module, std::string_view func, const std::vector<CellValue>& args)>;

class Workbook {
public:
    // Opaque workbook-level VBA project. Only macro-enabled Excel exports include it.
    std::vector<uint8_t> vba_project;
    std::string code_name;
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
    // Copies a sheet (cells, formats, rules, charts...) next to it under a new name; refuses sheets
    // with encrypted columns (their ciphertext belongs to one column). Undoable.
    bool duplicate_sheet(const std::string& name, std::string& out_error, std::string* out_new_name = nullptr);
    // Moves a sheet tab to position `index` (0 = first). Undoable.
    bool move_sheet(const std::string& name, size_t index, std::string& out_error);

    bool add_column(const std::string& sheet_name, ColumnSchema schema, std::string& out_error);
    bool update_column_schema(
        const std::string& sheet_name,
        uint32_t col_idx,
        const ColumnSchema& new_schema,
        std::string& out_error);
    bool insert_row(const std::string& sheet_name, uint64_t at_row, std::string& out_error) {
        return insert_rows(sheet_name, at_row, 1, out_error);
    }
    bool delete_row(const std::string& sheet_name, uint64_t at_row, std::string& out_error) {
        return delete_rows(sheet_name, {at_row}, out_error);
    }
    // Inserts `count` blank rows above at_row as one undo step
    bool insert_rows(const std::string& sheet_name, uint64_t at_row, uint64_t count, std::string& out_error);
    // Deletes the listed rows (any order, duplicates ignored) as one undo step
    bool delete_rows(const std::string& sheet_name, std::vector<uint64_t> rows, std::string& out_error);
    // first_row: rows above it (e.g. a filter header) stay in place
    bool sort_sheet_by_column(const std::string& sheet_name, uint32_t col_idx, bool ascending, std::string& out_error, uint64_t first_row = 0);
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
        bool record_commit = true,
        AuditMetadata audit_meta = {});

    EditResult set_cells_batch(
        const std::string& sheet_name,
        const std::vector<std::pair<CellCoord, std::string>>& edits,
        const std::string& author = "human",
        const std::string& message = "Batch edit", const CellStyles& styles = {},
        const std::vector<std::pair<uint64_t, uint32_t>>& row_heights = {});
    void freeze_panes(const std::string& sheet, CellCoord split);
    void resize_column(const std::string& sheet, uint32_t col, uint32_t width);
    // Sets row heights in px (0 = back to default) as one undo step
    void resize_rows(const std::string& sheet, const std::vector<std::pair<uint64_t, uint32_t>>& heights);
    // Joins the newest undo step into the one before it (e.g. a font size and the row heights it
    // grew), so one Ctrl+Z reverts both. Only formatting/row-height steps of one sheet are joined.
    bool merge_last_undo_steps();

    // ---- Data validation ----
    bool add_validation(const std::string& sheet_name, DataValidation rule, std::string& out_error);
    bool clear_validations(const std::string& sheet_name, CellCoord s, CellCoord e, std::string& out_error);
    // nullopt when raw input is allowed for the cell; otherwise a user-facing reason
    [[nodiscard]] std::optional<std::string> check_validation(std::string_view sheet_name, CellCoord coord, std::string_view raw_input) const;

    [[nodiscard]] bool can_undo() const noexcept { return !undo_stack_.empty(); }
    [[nodiscard]] bool can_redo() const noexcept { return !redo_stack_.empty(); }
    [[nodiscard]] std::string undo_label() const { return undo_stack_.empty() ? "" : undo_stack_.back().label; }
    [[nodiscard]] std::string redo_label() const { return redo_stack_.empty() ? "" : redo_stack_.back().label; }
    bool undo(const std::string& author = "human");
    bool redo(const std::string& author = "human");
    void clear_undo_history();

    // ---- Defined names (Name Manager) ----
    // Creates or replaces a name. Every formula that uses it is compiled again; undoable.
    bool define_name(const std::string& name, const std::string& formula, std::string& out_error, const std::string& comment = "");
    bool remove_name(const std::string& name, std::string& out_error);
    [[nodiscard]] std::vector<DefinedName> defined_names() const;
    [[nodiscard]] const DefinedName* find_name(std::string_view name) const;
    // Names and structured column references a formula in `host_sheet` is compiled against
    [[nodiscard]] NameScope name_scope(const std::string& host_sheet) const;
    [[nodiscard]] std::shared_ptr<const CompiledFormula> compile_formula(std::string_view formula, const std::string& host_sheet) const;
    // Recompiles formulas that read names or structured references (after names or columns change)
    void recompile_named_formulas();
    // Loading: replaces the whole table without undo or recompilation
    void load_defined_names(std::vector<DefinedName> names, bool replace = true);
    // Lets an importer drop the undo steps of its own internal edits (an import is one step)
    [[nodiscard]] size_t undo_depth() const noexcept { return undo_stack_.size(); }
    void truncate_undo(size_t depth) {
        if (undo_stack_.size() > depth) undo_stack_.resize(depth);
    }
    void rebuild_dag_and_recalc_all();

    // Structural undo: capture before the edit, push after it succeeds.
    // capture_snapshot() returns nullptr when the workbook is too large to copy cheaply;
    // push_structural_undo(nullptr, ...) then clears history (the old behaviour).
    [[nodiscard]] std::shared_ptr<WorkbookSnapshot> capture_snapshot() const;
    void push_structural_undo(std::shared_ptr<WorkbookSnapshot> before, std::string label);
    // Registers already-applied cell edits (e.g. an approved AI merge) as one undo step
    void push_cell_undo(std::vector<CellChange> changes, std::string label);

    // Re-encrypts legacy (v1 AAD) encrypted columns with a stable column ID so that
    // renames / row edits / sorting can never orphan ciphertext again. Columns whose
    // key is locked are left untouched. only_sheet limits the scope (empty = all).
    bool upgrade_legacy_encryption(std::string& out_error, std::string_view only_sheet = {});
    [[nodiscard]] bool has_locked_legacy_encryption(std::string_view sheet_name) const;

    // ---- Columns ----
    bool insert_column(const std::string& sheet_name, uint32_t at_col, std::string& out_error) {
        return insert_columns(sheet_name, at_col, 1, out_error);
    }
    bool delete_column(const std::string& sheet_name, uint32_t at_col, std::string& out_error) {
        return delete_columns(sheet_name, at_col, 1, out_error);
    }
    bool insert_columns(const std::string& sheet_name, uint32_t at_col, uint32_t count, std::string& out_error);
    bool delete_columns(const std::string& sheet_name, uint32_t at_col, uint32_t count, std::string& out_error);

    // ---- Formatting (all undoable) ----
    [[nodiscard]] const CellStyle* cell_style(std::string_view sheet_name, CellCoord coord) const;
    bool apply_style(const std::string& sheet_name, CellCoord s, CellCoord e,
                     const std::function<void(CellStyle&)>& mutate, const std::string& label, std::string& out_error);
    bool clear_formatting(const std::string& sheet_name, CellCoord s, CellCoord e, std::string& out_error);

    bool record_cell_macro(const std::string& sheet, CellBlock range, const std::string& name, std::string& error);
    EditResult run_cell_macro(const std::string& sheet, const std::string& name, CellCoord target);
    bool pivot_data(const PivotTable& table, PivotData& data, std::string& error) const;
    bool create_pivot(const std::string& output_sheet, PivotTable table, std::string& error);
    bool refresh_pivot(const std::string& sheet, size_t index, std::string& error);
    bool merge_cells(const std::string& sheet, CellBlock range, bool unmerge, std::string& error);

    // ---- Conditional formatting ----
    bool add_cond_rule(const std::string& sheet_name, CondRule rule, std::string& out_error);
    bool clear_cond_rules(const std::string& sheet_name, CellCoord s, CellCoord e, std::string& out_error);
    // Style contributed by matching rules (later rules win), nullopt when none matches
    [[nodiscard]] std::optional<CellStyle> cond_style(std::string_view sheet_name, CellCoord coord, const CellValue& v, std::optional<DataBar>* bar = nullptr, CondExtentCache* extents = nullptr) const;
    // Final style used for display: explicit style overlaid with conditional formatting
    [[nodiscard]] CellStyle effective_style(std::string_view sheet_name, CellCoord coord, const CellValue& v, std::optional<DataBar>* bar = nullptr, CondExtentCache* extents = nullptr) const;
    // Value as text after applying the cell's number format
    [[nodiscard]] std::string formatted_display(std::string_view sheet_name, CellCoord coord) const;

    // ---- AutoFilter ----
    bool set_filter(const std::string& sheet_name, uint64_t header_row, uint32_t c0, uint32_t c1, std::string& out_error);
    // Hide or show rows / columns (one undo step). SUBTOTAL 101-111 and AGGREGATE skip hidden rows.
    bool set_rows_hidden(const std::string& sheet_name, const std::vector<uint64_t>& rows, bool hidden, std::string& out_error);
    bool set_cols_hidden(const std::string& sheet_name, const std::vector<uint32_t>& cols, bool hidden, std::string& out_error);
    // Empty text removes the note / link. Undoable. Links must be http(s):// or mailto:.
    bool set_note(const std::string& sheet_name, CellCoord coord, const std::string& text, std::string& out_error);
    bool set_link(const std::string& sheet_name, CellCoord coord, const std::string& url, std::string& out_error);
    [[nodiscard]] static bool link_allowed(std::string_view url);
    // Recalculates SUBTOTAL / AGGREGATE formulas after a filter or hidden-row change
    void recalc_visibility_dependents();
    bool set_filter_criterion(const std::string& sheet_name, uint32_t col, const std::string& criterion, std::string& out_error, std::optional<FilterClause> second = {}, std::optional<std::set<std::string>> values = {});
    bool clear_filter(const std::string& sheet_name, std::string& out_error);
    [[nodiscard]] bool row_hidden(const Sheet& sh, uint64_t row) const;
    // Last row the view has to consider (beyond it nothing is hidden): max_row or after the last hidden row
    [[nodiscard]] uint64_t view_row_bound(const Sheet& sh) const;
    [[nodiscard]] std::vector<uint64_t> visible_rows(std::string_view sheet_name) const; // rows < max_row that pass

    // ---- Charts ----
    bool add_chart(const std::string& sheet_name, ChartSpec chart, std::string& out_error);
    bool update_chart(const std::string& sheet_name, size_t idx, ChartSpec chart, std::string& out_error, bool record_undo = true);
    bool remove_chart(const std::string& sheet_name, size_t idx, std::string& out_error);
    [[nodiscard]] ChartData chart_data(std::string_view sheet_name, const ChartSpec& chart) const;

    // ---- Dynamic arrays ----
    // Anchor whose spill covers coord (coord itself may be the anchor)
    [[nodiscard]] std::optional<CellCoord> spill_anchor_of(std::string_view sheet_name, CellCoord coord) const;

    // Monotonic counter bumped on every content change (lets views cache filter results)
    [[nodiscard]] uint64_t revision() const noexcept { return revision_; }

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
    // Formula X-Ray: precedents, dependents, cycle path and recalculation timings
    [[nodiscard]] FormulaLineage formula_lineage(std::string_view sheet_name, CellCoord coord, int max_depth = 8, size_t max_nodes = 2000) const;

    // ---- Currency (ISO 4217) exchange rates ----
    [[nodiscard]] const ExchangeRateTable& fx_rates() const noexcept { return fx_; }
    // Replaces the table as one undo step and recalculates every formula
    void set_fx_rates(ExchangeRateTable table, const std::string& label = "환율 표 변경");
    // Loader-only: installs the table without undo or recalculation (the caller recalculates)
    void load_fx_rates(ExchangeRateTable table) { fx_ = std::move(table); }

    // ---- Column data contracts ----
    // nullopt when raw input satisfies the column's contract (type is checked by the caller)
    [[nodiscard]] std::optional<std::string> check_contract(std::string_view sheet_name, CellCoord coord, std::string_view raw_input) const;
    // Checks every row below `header_rows` against `contract` (nullptr = the sheet's own column
    // schemas; otherwise columns are matched to the header row by name). With move_violations the
    // rejected rows are removed from the sheet and appended to `_Quarantine_<Sheet>` as one undo step.
    bool enforce_contract(const std::string& sheet_name, uint64_t header_rows, bool move_violations,
                          ContractReport& out, std::string& out_error,
                          const std::vector<ColumnSchema>* contract = nullptr);
    // Writes rejected rows to `_Quarantine_<Sheet>`: _src_row, _reason, then the original columns
    // (all text, so nothing is coerced). replace = start the sheet over (re-import), else append.
    bool write_quarantine(const std::string& sheet_name, const std::vector<std::string>& headers,
                          const std::vector<QuarantineRow>& rows, bool replace, std::string& out_error);

    // Simulate overlay recalc on top of main without mutating main (used by VersionControl::diff_branch)
    [[nodiscard]] std::map<FullCellKey, CellValue> simulate_overlay_recalc(
        const std::map<FullCellKey, RawCellState>& overlay,
        const std::vector<FullCellKey>& changed_keys) const;

    // Optional security & WASM hooks (injected by Security layer)
    void set_crypto_hooks(CryptoHooks hooks) { crypto_hooks_ = std::move(hooks); }
    void set_wasm_hook(WasmHook hook) { wasm_hook_ = std::move(hook); }
    // Lets a scratch copy of the workbook (e.g. the optimizer's dry-run candidate) evaluate
    // encrypted references and WASM UDFs exactly like the original
    [[nodiscard]] const CryptoHooks& crypto_hooks() const noexcept { return crypto_hooks_; }
    [[nodiscard]] const WasmHook& wasm_hook() const noexcept { return wasm_hook_; }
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
    ExchangeRateTable fx_{};
    std::vector<UndoEntry> undo_stack_;
    std::vector<UndoEntry> redo_stack_;

    [[nodiscard]] EvalContext make_eval_context(
        const std::string& current_sheet,
        const std::map<FullCellKey, RawCellState>* overlay = nullptr,
        const std::map<FullCellKey, CellValue>* overlay_computed = nullptr,
        std::optional<CellCoord> current_cell = std::nullopt) const;

    // Canonical dependency lists for a compiled formula hosted on host_sheet
    void collect_deps(const CompiledFormula& cf, const std::string& host_sheet,
                      std::vector<FullCellKey>& pts, std::vector<RangeSub>& rngs) const;
    // Applies fn(formula_text, host_sheet) to every formula in the workbook; recompiles changed ones
    void rewrite_all_formulas(const std::function<std::string(std::string_view, const std::string&)>& fn);
    // Fails if the sheet holds legacy-encrypted columns that cannot be upgraded (locked key)
    bool prepare_encrypted_columns(const std::string& sheet_name, std::string& out_error);
    void ensure_column_uid(Column& col) const;
    void restore_snapshot(WorkbookSnapshot&& snap);
    // Undo/redo of an encrypted cell: put the stored ciphertext back (nullopt = empty cell)
    bool restore_cell_blob(const std::string& sheet, CellCoord coord, const std::optional<EncryptedCellBlob>& blob);
    // Undo record for an encrypted cell: redacted states plus the ciphertext before and after
    [[nodiscard]] CellChange encrypted_undo_change(const Sheet& sh, CellCoord coord, RawCellState before, RawCellState after,
                                                   std::optional<EncryptedCellBlob> before_blob) const;
    CellValue evaluate_node(const FullCellKey& node) const;

    uint64_t revision_ = 1;
    // Stores a formula result; arrays spill into neighbours. Spill cells whose value changed
    // are appended to spill_changes so their dependents can be recalculated.
    void apply_formula_result(const FullCellKey& node, const CellValue& val, std::vector<FullCellKey>& spill_changes);
    void clear_spill(Sheet& sh, CellCoord anchor, std::vector<FullCellKey>* changes);
    // Recalculates from `changed`, then keeps propagating spill-cell changes to their dependents
    void recalc_with_spills(std::vector<FullCellKey> changed);
    // While set_cells_batch runs, set_cell collects its recalculation roots here and the batch
    // recalculates once at the end (was: one full dependent recalculation per edited cell)
    std::vector<FullCellKey>* deferred_recalc_ = nullptr;
    std::map<std::string, DefinedName> names_; // upper-case name -> definition
    uint64_t names_gen_ = 0;                   // bumped when names change (format-rule cache key)
    // Anchors (spilled or #SPILL!-blocked) whose target block contains coord, excluding coord itself
    [[nodiscard]] std::vector<CellCoord> anchors_covering(const Sheet& sh, CellCoord coord) const;
    // Row/column structural shifts of styles, rules, filter, charts
    bool can_shift_pivots(const std::string& sheet, uint64_t at, bool row, bool insert, std::string& error) const;
    void shift_annotations_rows(Sheet& sh, uint64_t at, bool insert, bool move_cell_formats = true);
    void shift_annotations_cols(Sheet& sh, uint32_t at, bool insert);
};

// Creates a clean blank workbook ready for daily spreadsheet authoring
[[nodiscard]] Workbook create_blank_workbook();

// Populates a rich showcase workbook (Sales, Logistics, Employees)
[[nodiscard]] Workbook create_demo_workbook();

} // namespace aegis
