#pragma once

#include "core/currency.hpp"
#include "core/storage.hpp"
#include "core/types.hpp"

#include <cstdint>
#include <functional>
#include <memory>
#include <optional>
#include <set>
#include <string>
#include <string_view>
#include <vector>

namespace aegis {

// Rows used for whole-column references such as A:A or $B:$D
constexpr uint64_t kWholeColumnLastRow = (1ULL << 40) - 1;

struct CellRefSpec {
    std::string sheet; // empty means current sheet
    CellCoord coord{};

    bool operator==(const CellRefSpec&) const noexcept = default;
};

struct RangeRefSpec {
    std::string sheet; // empty means current sheet
    CellCoord start{};
    CellCoord end{};

    bool operator==(const RangeRefSpec&) const noexcept = default;
};

enum class Opcode : uint8_t {
    PushConst = 0,
    LoadCell,
    LoadRangeAgg,
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Neg,
    Eq,
    Ne,
    Lt,
    Le,
    GT,
    Ge,
    JmpFalse,
    Jmp,
    CallFunc,
    CallWasm,
    Halt,
    Concat,     // Excel '&' text concatenation
    CallFuncEx, // Range-aware built-in function call (see CompiledFormula::call_sites)
    LoadSpill, FinishIf,
    LoadRange,  // Range used as a value -> dynamic array (A1:A5*2, =B2:C9)
    StoreLocal, // LET / LAMBDA: pop into local slot arg0
    LoadLocal,  // push local slot arg0
    LoadRangeAt // [@Column]: the range's cell in the evaluated cell's row (implicit intersection)
};

[[nodiscard]] std::string_view to_string(Opcode op) noexcept;

// Legacy fixed-arity built-ins (kept for bytecode compatibility; new code uses CallFuncEx)
enum class BuiltinFunc : uint8_t {
    Sum = 0,
    Avg,
    Min,
    Max,
    Count,
    Abs,
    Round,
    Sqrt,
    Len,
    Concat,
    Upper,
    Lower
};

struct Instruction {
    Opcode op = Opcode::Halt;
    uint32_t arg0 = 0; // constant index, cell_ref index, range_ref index, jump target, func id or call-site index
    uint32_t arg1 = 0; // arg count or AggOp
};

// One call of a range-aware function: each argument is either popped from the value
// stack (-1) or passed by reference as range_refs[index] so the function can scan it.
struct FuncCallSite {
    uint32_t func_id = 0;
    std::vector<int32_t> arg_sources;
};

struct CompiledFormula {
    std::string raw_formula;
    std::vector<Instruction> code;
    std::vector<CellValue> constants;
    std::vector<CellRefSpec> cell_refs;
    std::vector<RangeRefSpec> range_refs;
    std::vector<FuncCallSite> call_sites;
    bool compile_ok = false;
    bool may_spill = false; // result can resize even if the current evaluation is scalar or an error
    bool volatile_fn = false; // uses TODAY() etc.
    bool uses_visibility = false; // SUBTOTAL / AGGREGATE: depends on which rows are filtered or hidden
    bool uses_names = false;      // reads defined names or structured column references (recompile when they change)
    uint32_t local_count = 0;     // LET / LAMBDA value slots
    ErrorCode fail_code = ErrorCode::ValueError; // what a formula that did not compile evaluates to
    std::string error_msg;
};

struct TraceStep {
    uint32_t pc = 0;
    std::string opcode;
    std::string detail;
    std::string stack_top;
};

struct EvalContext {
    std::string current_sheet;
    std::optional<CellCoord> current_cell; // cell being evaluated (for ROW()/COLUMN())
    std::function<CellValue(std::string_view sheet, CellCoord coord)> resolve_cell;
    std::function<CellValue(std::string_view, CellCoord)> resolve_spill;
    std::function<RangeAggResult(std::string_view sheet, uint32_t col, uint64_t r0, uint64_t r1, AggOp op)> agg_range;
    std::function<CellValue(std::string_view module, std::string_view func, const std::vector<CellValue>& args)> call_wasm;
    std::function<uint64_t(std::string_view sheet)> sheet_rows; // used rows, for whole-column refs
    // SUBTOTAL / AGGREGATE: 0 = row shown, 1 = filtered out, 2 = hidden by the user
    std::function<int(std::string_view sheet, uint64_t row)> row_visibility;
    // SUBTOTAL / AGGREGATE skip cells that are themselves SUBTOTAL or AGGREGATE formulas
    std::function<bool(std::string_view sheet, CellCoord coord)> is_subtotal_cell;
    // Workbook exchange rates: CONVERT_FX and KRW+USD style arithmetic. Without a table
    // (or without a quote for the pair) mixing currencies stays a #UNIT! error.
    const ExchangeRateTable* fx = nullptr;
};

// Converts a currency amount into `to` (Decimal128 when the amount is exact, double otherwise).
// Returns nullopt when the amount is not a plain currency number or no quote is available.
[[nodiscard]] std::optional<CellValue> convert_currency_value(
    const CellValue& amount, CurrencyCode from, CurrencyCode to,
    const ExchangeRateTable& table, std::optional<IsoDate> on = std::nullopt);

struct DebugEvalResult {
    CellValue value{};
    std::vector<TraceStep> trace;
};

// Workbook context a formula is compiled in: defined names (constants, ranges, formulas and
// =LAMBDA(...) functions) and structured column references (Sheet[Column], [@Column]).
struct NameScope {
    // Formula text ("=Sheet1!$A$1:$A$9", "=LAMBDA(x, x*2)") of a defined name, by upper-case name
    std::function<std::optional<std::string>(std::string_view upper_name)> name_formula;
    // Column index of a column name (case-insensitive) in a sheet
    std::function<std::optional<uint32_t>(std::string_view sheet, std::string_view column)> column_index;
    std::string host_sheet; // [Column] without a sheet means this sheet
};

class FormulaCompiler {
public:
    [[nodiscard]] static std::shared_ptr<const CompiledFormula> compile(std::string_view raw_formula,
                                                                        const NameScope* scope = nullptr);
};

// Renames a column inside structured references (Sheet[Old], [@Old] on host sheet `sheet`)
[[nodiscard]] std::string formula_after_column_rename(std::string_view formula, std::string_view host_sheet,
                                                      std::string_view sheet, std::string_view old_name,
                                                      std::string_view new_name);
// Rewrites Sheet[Column] / [@Column] to A1 references for Excel files (no tables there). With the
// formula's row, [@Column] becomes that row's cell (B5); without one, the whole column.
[[nodiscard]] std::string expand_structured_refs(std::string_view formula, const NameScope& scope,
                                                 std::optional<uint64_t> host_row = std::nullopt);
// True when `name` can be a defined name: letters/_/\ first, no spaces, not a cell reference
[[nodiscard]] bool valid_defined_name(std::string_view name);
// Upper-case names of every LET variable and LAMBDA parameter in a formula (Excel files write
// them as _xlpm.name)
[[nodiscard]] std::set<std::string> lambda_parameter_names(std::string_view formula);

class FormulaVM {
public:
    // Scalar result (a dynamic array collapses to its top-left element)
    [[nodiscard]] static CellValue evaluate(const CompiledFormula& formula, const EvalContext& ctx);
    // May return an array value (CellValue::is_array) that the caller spills
    [[nodiscard]] static CellValue evaluate_array(const CompiledFormula& formula, const EvalContext& ctx);
    [[nodiscard]] static DebugEvalResult evaluate_with_trace(const CompiledFormula& formula, const EvalContext& ctx);
};

// Names of every built-in function the engine understands (for help / autocomplete)
[[nodiscard]] std::vector<std::string> builtin_function_names();

// ============================================================================
// Reference maintenance with Excel-compatible structural-edit semantics
// ============================================================================
struct RefPart {
    uint64_t row = 0;
    uint32_t col = 0;
    bool row_abs = false;
    bool col_abs = false;

    bool operator==(const RefPart&) const noexcept = default;
};

struct ParsedRef {
    std::optional<std::string> sheet; // explicit sheet prefix (unquoted form)
    RefPart a{};
    RefPart b{};
    bool is_range = false;
    bool whole_column = false; // A:C style (row fields unused)

    bool operator==(const ParsedRef&) const noexcept = default;
};

// Visitor returns the replacement reference, or std::nullopt to turn it into #REF!
using RefRewriter = std::function<std::optional<ParsedRef>(const ParsedRef& ref)>;

// Rewrites every cell/range reference in a formula (string literals are left untouched).
[[nodiscard]] std::string rewrite_formula_refs(std::string_view formula, const RefRewriter& fn, bool excel_spills = false);

[[nodiscard]] std::string formula_after_row_insert(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    uint64_t at_row, uint64_t count = 1);
[[nodiscard]] std::string formula_after_row_delete(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    uint64_t at_row, uint64_t count = 1);
// Several rows deleted at once (sorted ascending, unique): same result as deleting them one by
// one from the bottom, with one parse of the formula instead of one per row
[[nodiscard]] std::string formula_after_rows_delete(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    const std::vector<uint64_t>& rows_asc);
[[nodiscard]] std::string formula_after_col_insert(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    uint32_t at_col, uint32_t count = 1);
[[nodiscard]] std::string formula_after_col_delete(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    uint32_t at_col, uint32_t count = 1);
[[nodiscard]] std::string formula_after_sheet_rename(
    std::string_view formula, std::string_view old_name, std::string_view new_name);
[[nodiscard]] std::string formula_after_sheet_delete(std::string_view formula, std::string_view deleted_sheet);

// Copy/fill semantics: shifts relative row/column parts, keeps $-absolute parts.
// References pushed before row 1 / column A become #REF!.
[[nodiscard]] std::string offset_formula(std::string_view formula, int64_t drow, int64_t dcol);

[[nodiscard]] std::string quote_sheet_name_if_needed(std::string_view name);

// COUNTIF-style criterion test (">=10", "서울", "*역*", "<>", "") with '|' meaning OR
[[nodiscard]] bool criteria_text_matches(std::string_view criterion, const CellValue& v);

// Applies an Excel number/date format pattern ("#,##0", "0.0%", "yyyy-mm-dd") like TEXT()
[[nodiscard]] std::string format_with_pattern(const CellValue& v, std::string_view pattern);
// Byte offset in format_with_pattern()'s text where the pattern's "*x" fill goes (accounting
// formats such as _("$"* #,##0.00_) keep "$" flush left and the number flush right), if any.
[[nodiscard]] std::optional<size_t> format_fill_position(const CellValue& v, std::string_view pattern);

} // namespace aegis
