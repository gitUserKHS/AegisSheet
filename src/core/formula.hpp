#pragma once

#include "core/storage.hpp"
#include "core/types.hpp"

#include <cstdint>
#include <functional>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

namespace aegis {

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
    Halt
};

[[nodiscard]] std::string_view to_string(Opcode op) noexcept;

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
    uint32_t arg0 = 0; // constant index, cell_ref index, range_ref index, jump target, or func id
    uint32_t arg1 = 0; // arg count or AggOp
};

struct CompiledFormula {
    std::string raw_formula;
    std::vector<Instruction> code;
    std::vector<CellValue> constants;
    std::vector<CellRefSpec> cell_refs;
    std::vector<RangeRefSpec> range_refs;
    bool compile_ok = false;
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
    std::function<CellValue(std::string_view sheet, CellCoord coord)> resolve_cell;
    std::function<RangeAggResult(std::string_view sheet, uint32_t col, uint64_t r0, uint64_t r1, AggOp op)> agg_range;
    std::function<CellValue(std::string_view module, std::string_view func, const std::vector<double>& args)> call_wasm;
};

struct DebugEvalResult {
    CellValue value{};
    std::vector<TraceStep> trace;
};

class FormulaCompiler {
public:
    [[nodiscard]] static std::shared_ptr<const CompiledFormula> compile(std::string_view raw_formula);
};

class FormulaVM {
public:
    [[nodiscard]] static CellValue evaluate(const CompiledFormula& formula, const EvalContext& ctx);
    [[nodiscard]] static DebugEvalResult evaluate_with_trace(const CompiledFormula& formula, const EvalContext& ctx);
};

} // namespace aegis
