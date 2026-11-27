#include "core/formula.hpp"

#include <algorithm>
#include <cctype>
#include <cmath>
#include <limits>
#include <memory>
#include <stdexcept>
#include <vector>

namespace aegis {

std::string_view to_string(Opcode op) noexcept {
    switch (op) {
        case Opcode::PushConst: return "PUSH_CONST";
        case Opcode::LoadCell: return "LOAD_CELL";
        case Opcode::LoadRangeAgg: return "LOAD_RANGE_AGG";
        case Opcode::Add: return "ADD";
        case Opcode::Sub: return "SUB";
        case Opcode::Mul: return "MUL";
        case Opcode::Div: return "DIV";
        case Opcode::Pow: return "POW";
        case Opcode::Neg: return "NEG";
        case Opcode::Eq: return "EQ";
        case Opcode::Ne: return "NE";
        case Opcode::Lt: return "LT";
        case Opcode::Le: return "LE";
        case Opcode::GT: return "GT";
        case Opcode::Ge: return "GE";
        case Opcode::JmpFalse: return "JMP_FALSE";
        case Opcode::Jmp: return "JMP";
        case Opcode::CallFunc: return "CALL_FUNC";
        case Opcode::CallWasm: return "CALL_WASM";
        case Opcode::Halt: return "HALT";
    }
    return "HALT";
}

namespace {

// ============================================================================
// Lexer & AST
// ============================================================================
enum class TokKind {
    End,
    Number,
    String,
    Ident,
    CellRef,
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
    Colon,
    Bang,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Invalid
};

struct Token {
    TokKind kind = TokKind::End;
    std::string text;
};

std::vector<Token> tokenize(std::string_view src) {
    std::vector<Token> toks;
    size_t i = 0;
    while (i < src.size()) {
        char c = src[i];
        if (std::isspace(static_cast<unsigned char>(c))) {
            ++i;
            continue;
        }
        if (c == '"') {
            ++i;
            std::string s;
            bool closed = false;
            while (i < src.size()) {
                if (src[i] == '"' && i + 1 < src.size() && src[i + 1] == '"') {
                    s.push_back('"');
                    i += 2;
                } else if (src[i] == '"') {
                    closed = true;
                    ++i;
                    break;
                } else {
                    s.push_back(src[i++]);
                }
            }
            if (!closed) {
                toks.push_back({TokKind::Invalid, "Unterminated string literal"});
                return toks;
            }
            toks.push_back({TokKind::String, std::move(s)});
            continue;
        }
        if (c == '\'') {
            // Quoted sheet name: 'My Sheet'!A1
            ++i;
            std::string s;
            bool closed = false;
            while (i < src.size()) {
                if (src[i] == '\'') {
                    closed = true;
                    ++i;
                    break;
                }
                s.push_back(src[i++]);
            }
            if (!closed) {
                toks.push_back({TokKind::Invalid, "Unterminated quoted sheet name"});
                return toks;
            }
            toks.push_back({TokKind::Ident, std::move(s)});
            continue;
        }
        if (std::isdigit(static_cast<unsigned char>(c)) || (c == '.' && i + 1 < src.size() && std::isdigit(static_cast<unsigned char>(src[i + 1])))) {
            size_t start = i;
            bool seen_dot = false;
            while (i < src.size() && (std::isdigit(static_cast<unsigned char>(src[i])) || (src[i] == '.' && !seen_dot))) {
                if (src[i] == '.') seen_dot = true;
                ++i;
            }
            toks.push_back({TokKind::Number, std::string(src.substr(start, i - start))});
            continue;
        }
        if (std::isalpha(static_cast<unsigned char>(c)) || c == '_' || c == '$') {
            size_t start = i;
            while (i < src.size() && (std::isalnum(static_cast<unsigned char>(src[i])) || src[i] == '_' || src[i] == '$')) {
                ++i;
            }
            std::string word(src.substr(start, i - start));
            // Check if followed by '(' (function) or '!' (sheet)
            bool followed_by_paren_or_bang = (i < src.size() && (src[i] == '(' || src[i] == '!'));
            if (!followed_by_paren_or_bang && CellCoord::from_a1(word).has_value()) {
                toks.push_back({TokKind::CellRef, std::move(word)});
            } else {
                toks.push_back({TokKind::Ident, std::move(word)});
            }
            continue;
        }
        if (c == '<') {
            if (i + 1 < src.size() && src[i + 1] == '=') { toks.push_back({TokKind::Le, "<="}); i += 2; }
            else if (i + 1 < src.size() && src[i + 1] == '>') { toks.push_back({TokKind::Ne, "<>"}); i += 2; }
            else { toks.push_back({TokKind::Lt, "<"}); ++i; }
            continue;
        }
        if (c == '>') {
            if (i + 1 < src.size() && src[i + 1] == '=') { toks.push_back({TokKind::Ge, ">="}); i += 2; }
            else { toks.push_back({TokKind::Gt, ">"}); ++i; }
            continue;
        }
        if (c == '!' && i + 1 < src.size() && src[i + 1] == '=') {
            toks.push_back({TokKind::Ne, "!="});
            i += 2;
            continue;
        }
        if (c == '=') { toks.push_back({TokKind::Eq, "="}); ++i; continue; }
        if (c == '+') { toks.push_back({TokKind::Plus, "+"}); ++i; continue; }
        if (c == '-') { toks.push_back({TokKind::Minus, "-"}); ++i; continue; }
        if (c == '*') { toks.push_back({TokKind::Star, "*"}); ++i; continue; }
        if (c == '/') { toks.push_back({TokKind::Slash, "/"}); ++i; continue; }
        if (c == '^') { toks.push_back({TokKind::Caret, "^"}); ++i; continue; }
        if (c == '(') { toks.push_back({TokKind::LParen, "("}); ++i; continue; }
        if (c == ')') { toks.push_back({TokKind::RParen, ")"}); ++i; continue; }
        if (c == ',') { toks.push_back({TokKind::Comma, ","}); ++i; continue; }
        if (c == ':') { toks.push_back({TokKind::Colon, ":"}); ++i; continue; }
        if (c == '!') { toks.push_back({TokKind::Bang, "!"}); ++i; continue; }

        toks.push_back({TokKind::Invalid, std::string("Unexpected character: ") + c});
        return toks;
    }
    toks.push_back({TokKind::End, ""});
    return toks;
}

struct AstNode {
    enum class Kind { Literal, Cell, Range, Unary, Binary, Call };
    Kind kind = Kind::Literal;
    CellValue lit{};
    CellRefSpec cell{};
    RangeRefSpec range{};
    std::string op;
    std::vector<std::unique_ptr<AstNode>> children;
};

class Parser {
public:
    explicit Parser(std::vector<Token> toks) : toks_(std::move(toks)) {}

    std::unique_ptr<AstNode> parse_expr() {
        return parse_comparison();
    }

    bool at_end() const { return peek().kind == TokKind::End; }
    std::string error;

private:
    std::vector<Token> toks_;
    size_t pos_ = 0;

    const Token& peek(size_t offset = 0) const {
        if (pos_ + offset >= toks_.size()) return toks_.back();
        return toks_[pos_ + offset];
    }

    const Token& advance() {
        const Token& t = peek();
        if (pos_ + 1 < toks_.size()) ++pos_;
        return t;
    }

    std::unique_ptr<AstNode> parse_comparison() {
        auto lhs = parse_additive();
        if (!lhs) return nullptr;
        while (peek().kind == TokKind::Eq || peek().kind == TokKind::Ne ||
               peek().kind == TokKind::Lt || peek().kind == TokKind::Le ||
               peek().kind == TokKind::Gt || peek().kind == TokKind::Ge) {
            std::string op = advance().text;
            auto rhs = parse_additive();
            if (!rhs) return nullptr;
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Binary;
            n->op = std::move(op);
            n->children.push_back(std::move(lhs));
            n->children.push_back(std::move(rhs));
            lhs = std::move(n);
        }
        return lhs;
    }

    std::unique_ptr<AstNode> parse_additive() {
        auto lhs = parse_multiplicative();
        if (!lhs) return nullptr;
        while (peek().kind == TokKind::Plus || peek().kind == TokKind::Minus) {
            std::string op = advance().text;
            auto rhs = parse_multiplicative();
            if (!rhs) return nullptr;
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Binary;
            n->op = std::move(op);
            n->children.push_back(std::move(lhs));
            n->children.push_back(std::move(rhs));
            lhs = std::move(n);
        }
        return lhs;
    }

    std::unique_ptr<AstNode> parse_multiplicative() {
        auto lhs = parse_power();
        if (!lhs) return nullptr;
        while (peek().kind == TokKind::Star || peek().kind == TokKind::Slash) {
            std::string op = advance().text;
            auto rhs = parse_power();
            if (!rhs) return nullptr;
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Binary;
            n->op = std::move(op);
            n->children.push_back(std::move(lhs));
            n->children.push_back(std::move(rhs));
            lhs = std::move(n);
        }
        return lhs;
    }

    std::unique_ptr<AstNode> parse_power() {
        auto lhs = parse_unary();
        if (!lhs) return nullptr;
        if (peek().kind == TokKind::Caret) {
            advance();
            auto rhs = parse_power();
            if (!rhs) return nullptr;
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Binary;
            n->op = "^";
            n->children.push_back(std::move(lhs));
            n->children.push_back(std::move(rhs));
            lhs = std::move(n);
        }
        return lhs;
    }

    std::unique_ptr<AstNode> parse_unary() {
        if (peek().kind == TokKind::Minus || peek().kind == TokKind::Plus) {
            std::string op = advance().text;
            auto inner = parse_unary();
            if (!inner) return nullptr;
            if (op == "+") return inner;
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Unary;
            n->op = "-";
            n->children.push_back(std::move(inner));
            return n;
        }
        return parse_primary();
    }

    std::unique_ptr<AstNode> parse_primary() {
        const Token& t = peek();
        if (t.kind == TokKind::Invalid) {
            error = t.text;
            return nullptr;
        }
        if (t.kind == TokKind::Number) {
            std::string num_str = advance().text;
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Literal;
            if (num_str.find('.') == std::string::npos) {
                try {
                    long long iv = std::stoll(num_str);
                    n->lit = CellValue::from_int(static_cast<int64_t>(iv));
                } catch (...) {
                    n->lit = CellValue::from_double(std::stod(num_str));
                }
            } else {
                // Keep exact Decimal128 literal if representable; arithmetic promotes cleanly
                n->lit = CellValue::from_double(std::stod(num_str));
            }
            return n;
        }
        if (t.kind == TokKind::String) {
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Literal;
            n->lit = CellValue::from_string(advance().text);
            return n;
        }
        if (t.kind == TokKind::LParen) {
            advance();
            auto inner = parse_expr();
            if (!inner) return nullptr;
            if (peek().kind != TokKind::RParen) {
                error = "Expected ')'";
                return nullptr;
            }
            advance();
            return inner;
        }
        if (t.kind == TokKind::CellRef) {
            return parse_cell_or_range("");
        }
        if (t.kind == TokKind::Ident) {
            // Sheet!A1 or Sheet!A1:B2
            if (peek(1).kind == TokKind::Bang) {
                std::string sheet = advance().text;
                advance(); // '!'
                return parse_cell_or_range(std::move(sheet));
            }
            // Function call
            if (peek(1).kind == TokKind::LParen) {
                std::string fname = ascii_upper(advance().text);
                advance(); // '('
                auto n = std::make_unique<AstNode>();
                n->kind = AstNode::Kind::Call;
                n->op = std::move(fname);
                if (peek().kind != TokKind::RParen) {
                    while (true) {
                        auto arg = parse_expr();
                        if (!arg) return nullptr;
                        n->children.push_back(std::move(arg));
                        if (peek().kind == TokKind::Comma) {
                            advance();
                            continue;
                        }
                        break;
                    }
                }
                if (peek().kind != TokKind::RParen) {
                    error = "Expected ')' in function call";
                    return nullptr;
                }
                advance();
                return n;
            }
            // Boolean literals
            std::string up = ascii_upper(advance().text);
            if (up == "TRUE" || up == "FALSE") {
                auto n = std::make_unique<AstNode>();
                n->kind = AstNode::Kind::Literal;
                n->lit = CellValue::from_bool(up == "TRUE");
                return n;
            }
            error = "Unknown identifier: " + up;
            return nullptr;
        }

        error = "Unexpected token: '" + t.text + "'";
        return nullptr;
    }

    std::unique_ptr<AstNode> parse_cell_or_range(std::string sheet) {
        if (peek().kind != TokKind::CellRef && peek().kind != TokKind::Ident) {
            error = "Expected cell reference";
            return nullptr;
        }
        std::string a1_start = advance().text;
        auto c1 = CellCoord::from_a1(a1_start);
        if (!c1) {
            error = "Invalid cell coordinate: " + a1_start;
            return nullptr;
        }
        if (peek().kind == TokKind::Colon) {
            advance();
            std::string a1_end = advance().text;
            auto c2 = CellCoord::from_a1(a1_end);
            if (!c2) {
                error = "Invalid range end coordinate: " + a1_end;
                return nullptr;
            }
            CellCoord s{std::min(c1->row, c2->row), std::min(c1->col, c2->col)};
            CellCoord e{std::max(c1->row, c2->row), std::max(c1->col, c2->col)};
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Range;
            n->range = RangeRefSpec{std::move(sheet), s, e};
            return n;
        }
        auto n = std::make_unique<AstNode>();
        n->kind = AstNode::Kind::Cell;
        n->cell = CellRefSpec{std::move(sheet), *c1};
        return n;
    }
};

// ============================================================================
// Bytecode Compiler Helper
// ============================================================================
class CompilerCtx {
public:
    CompiledFormula out;

    bool emit_node(const AstNode& node) {
        switch (node.kind) {
            case AstNode::Kind::Literal: {
                uint32_t idx = add_const(node.lit);
                out.code.push_back({Opcode::PushConst, idx, 0});
                return true;
            }
            case AstNode::Kind::Cell: {
                uint32_t idx = add_cell_ref(node.cell);
                out.code.push_back({Opcode::LoadCell, idx, 0});
                return true;
            }
            case AstNode::Kind::Range: {
                // Standalone range without aggregator defaults to SUM
                uint32_t ridx = add_range_ref(node.range);
                out.code.push_back({Opcode::LoadRangeAgg, ridx, static_cast<uint32_t>(AggOp::Sum)});
                return true;
            }
            case AstNode::Kind::Unary: {
                if (!emit_node(*node.children[0])) return false;
                out.code.push_back({Opcode::Neg, 0, 0});
                return true;
            }
            case AstNode::Kind::Binary: {
                if (!emit_node(*node.children[0])) return false;
                if (!emit_node(*node.children[1])) return false;
                Opcode op = Opcode::Add;
                if (node.op == "+") op = Opcode::Add;
                else if (node.op == "-") op = Opcode::Sub;
                else if (node.op == "*") op = Opcode::Mul;
                else if (node.op == "/") op = Opcode::Div;
                else if (node.op == "^") op = Opcode::Pow;
                else if (node.op == "=") op = Opcode::Eq;
                else if (node.op == "!=" || node.op == "<>") op = Opcode::Ne;
                else if (node.op == "<") op = Opcode::Lt;
                else if (node.op == "<=") op = Opcode::Le;
                else if (node.op == ">") op = Opcode::GT;
                else if (node.op == ">=") op = Opcode::Ge;
                out.code.push_back({op, 0, 0});
                return true;
            }
            case AstNode::Kind::Call: {
                if (node.op == "IF") {
                    if (node.children.size() < 2 || node.children.size() > 3) {
                        out.error_msg = "IF expects 2 or 3 arguments";
                        return false;
                    }
                    if (!emit_node(*node.children[0])) return false;
                    size_t jmp_false_pos = out.code.size();
                    out.code.push_back({Opcode::JmpFalse, 0, 0});
                    if (!emit_node(*node.children[1])) return false;
                    size_t jmp_end_pos = out.code.size();
                    out.code.push_back({Opcode::Jmp, 0, 0});
                    out.code[jmp_false_pos].arg0 = static_cast<uint32_t>(out.code.size());
                    if (node.children.size() == 3) {
                        if (!emit_node(*node.children[2])) return false;
                    } else {
                        uint32_t fidx = add_const(CellValue::from_bool(false));
                        out.code.push_back({Opcode::PushConst, fidx, 0});
                    }
                    out.code[jmp_end_pos].arg0 = static_cast<uint32_t>(out.code.size());
                    return true;
                }

                if (node.op == "WASM") {
                    if (node.children.size() < 2) {
                        out.error_msg = "WASM expects (module, func, args...)";
                        return false;
                    }
                    for (const auto& ch : node.children) {
                        if (!emit_node(*ch)) return false;
                    }
                    out.code.push_back({Opcode::CallWasm, static_cast<uint32_t>(node.children.size()), 0});
                    return true;
                }

                // Range aggregation pushdown for SUM/AVERAGE/MIN/MAX/COUNT
                std::optional<AggOp> agg_op;
                if (node.op == "SUM") agg_op = AggOp::Sum;
                else if (node.op == "AVERAGE" || node.op == "AVG") agg_op = AggOp::Avg;
                else if (node.op == "MIN") agg_op = AggOp::Min;
                else if (node.op == "MAX") agg_op = AggOp::Max;
                else if (node.op == "COUNT") agg_op = AggOp::Count;

                if (agg_op.has_value() && node.children.size() == 1 && node.children[0]->kind == AstNode::Kind::Range) {
                    uint32_t ridx = add_range_ref(node.children[0]->range);
                    out.code.push_back({Opcode::LoadRangeAgg, ridx, static_cast<uint32_t>(*agg_op)});
                    return true;
                }

                BuiltinFunc bf = BuiltinFunc::Sum;
                if (node.op == "SUM") bf = BuiltinFunc::Sum;
                else if (node.op == "AVERAGE" || node.op == "AVG") bf = BuiltinFunc::Avg;
                else if (node.op == "MIN") bf = BuiltinFunc::Min;
                else if (node.op == "MAX") bf = BuiltinFunc::Max;
                else if (node.op == "COUNT") bf = BuiltinFunc::Count;
                else if (node.op == "ABS") bf = BuiltinFunc::Abs;
                else if (node.op == "ROUND") bf = BuiltinFunc::Round;
                else if (node.op == "SQRT") bf = BuiltinFunc::Sqrt;
                else if (node.op == "LEN") bf = BuiltinFunc::Len;
                else if (node.op == "CONCAT") bf = BuiltinFunc::Concat;
                else if (node.op == "UPPER") bf = BuiltinFunc::Upper;
                else if (node.op == "LOWER") bf = BuiltinFunc::Lower;
                else {
                    out.error_msg = "Unknown function: " + node.op;
                    return false;
                }

                for (const auto& ch : node.children) {
                    if (!emit_node(*ch)) return false;
                }
                out.code.push_back({Opcode::CallFunc, static_cast<uint32_t>(bf), static_cast<uint32_t>(node.children.size())});
                return true;
            }
        }
        return false;
    }

private:
    uint32_t add_const(const CellValue& v) {
        out.constants.push_back(v);
        return static_cast<uint32_t>(out.constants.size() - 1);
    }

    uint32_t add_cell_ref(const CellRefSpec& ref) {
        for (size_t i = 0; i < out.cell_refs.size(); ++i) {
            if (out.cell_refs[i] == ref) return static_cast<uint32_t>(i);
        }
        out.cell_refs.push_back(ref);
        return static_cast<uint32_t>(out.cell_refs.size() - 1);
    }

    uint32_t add_range_ref(const RangeRefSpec& ref) {
        for (size_t i = 0; i < out.range_refs.size(); ++i) {
            if (out.range_refs[i] == ref) return static_cast<uint32_t>(i);
        }
        out.range_refs.push_back(ref);
        return static_cast<uint32_t>(out.range_refs.size() - 1);
    }
};

// ============================================================================
// VM Arithmetic Helpers with Exact Decimal128 & Unit Algebra
// ============================================================================
CellValue eval_add_sub(const CellValue& a, const CellValue& b, bool is_sub) {
    if (a.is_error()) return a;
    if (b.is_error()) return b;

    CellValue lhs = a.is_empty() ? CellValue::from_int(0, b.unit) : a;
    CellValue rhs = b.is_empty() ? CellValue::from_int(0, a.unit) : b;
    if (a.is_empty() && b.is_empty()) return CellValue::from_int(0);

    if (!lhs.is_numeric() || !rhs.is_numeric()) {
        return CellValue::from_error(ErrorCode::TypeError);
    }

    if (!lhs.unit.is_compatible_for_add(rhs.unit)) {
        return CellValue::from_error(ErrorCode::UnitMismatch);
    }

    double conv = rhs.unit.conversion_factor_to(lhs.unit);
    if (lhs.is_decimal() || rhs.is_decimal()) {
        auto da = lhs.as_decimal();
        auto db = rhs.as_decimal();
        if (!da || !db) return CellValue::from_error(ErrorCode::ValueError);
        if (std::abs(conv - 1.0) > 1e-12) {
            auto f = Decimal128::from_double(conv);
            if (!f) return CellValue::from_error(ErrorCode::ValueError);
            *db = *db * *f;
        }
        try {
            Decimal128 res = is_sub ? (*da - *db) : (*da + *db);
            return CellValue::from_decimal(res, lhs.unit);
        } catch (...) {
            return CellValue::from_error(ErrorCode::ValueError);
        }
    }

    if (lhs.is_int() && rhs.is_int() && std::abs(conv - 1.0) < 1e-12) {
        int64_t va = std::get<int64_t>(lhs.data);
        int64_t vb = std::get<int64_t>(rhs.data);
        return CellValue::from_int(is_sub ? (va - vb) : (va + vb), lhs.unit);
    }

    double va = *lhs.as_double();
    double vb = (*rhs.as_double()) * conv;
    return CellValue::from_double(is_sub ? (va - vb) : (va + vb), lhs.unit);
}

CellValue eval_mul_div(const CellValue& a, const CellValue& b, bool is_div) {
    if (a.is_error()) return a;
    if (b.is_error()) return b;

    CellValue lhs = a.is_empty() ? CellValue::from_int(0) : a;
    CellValue rhs = b.is_empty() ? CellValue::from_int(0) : b;

    if (!lhs.is_numeric() || !rhs.is_numeric()) {
        return CellValue::from_error(ErrorCode::TypeError);
    }

    double unit_factor = 1.0;
    std::optional<Unit> res_unit = is_div
        ? lhs.unit.divide(rhs.unit, unit_factor)
        : lhs.unit.multiply(rhs.unit, unit_factor);
    if (!res_unit) {
        return CellValue::from_error(ErrorCode::UnitMismatch);
    }

    if (is_div) {
        auto db = rhs.as_double();
        if (!db || *db == 0.0) return CellValue::from_error(ErrorCode::DivZero);
    }

    if (lhs.is_decimal() || rhs.is_decimal()) {
        auto da = lhs.as_decimal();
        auto db = rhs.as_decimal();
        if (!da || !db) return CellValue::from_error(ErrorCode::ValueError);
        try {
            Decimal128 raw = is_div ? *da->checked_div(*db) : (*da * *db);
            if (std::abs(unit_factor - 1.0) > 1e-12) {
                auto uf = Decimal128::from_double(unit_factor);
                if (!uf) return CellValue::from_error(ErrorCode::ValueError);
                raw = raw * *uf;
            }
            return CellValue::from_decimal(raw, *res_unit);
        } catch (...) {
            return CellValue::from_error(is_div ? ErrorCode::DivZero : ErrorCode::ValueError);
        }
    }

    if (!is_div && lhs.is_int() && rhs.is_int() && std::abs(unit_factor - 1.0) < 1e-12) {
        return CellValue::from_int(std::get<int64_t>(lhs.data) * std::get<int64_t>(rhs.data), *res_unit);
    }

    double va = *lhs.as_double();
    double vb = *rhs.as_double();
    double res = is_div ? (va / vb) : (va * vb);
    res *= unit_factor;
    return CellValue::from_double(res, *res_unit);
}

CellValue eval_cmp(const CellValue& a, const CellValue& b, Opcode op) {
    if (a.is_error()) return a;
    if (b.is_error()) return b;

    if (a.is_numeric() && b.is_numeric()) {
        if (!a.unit.is_compatible_for_add(b.unit)) {
            return CellValue::from_error(ErrorCode::UnitMismatch);
        }
        double conv = b.unit.conversion_factor_to(a.unit);
        if (a.is_decimal() || b.is_decimal()) {
            auto da = a.as_decimal();
            auto db = b.as_decimal();
            if (da && db) {
                if (std::abs(conv - 1.0) > 1e-12) {
                    if (auto f = Decimal128::from_double(conv)) *db = *db * *f;
                }
                bool r = false;
                switch (op) {
                    case Opcode::Eq: r = (*da == *db); break;
                    case Opcode::Ne: r = (*da != *db); break;
                    case Opcode::Lt: r = (*da < *db); break;
                    case Opcode::Le: r = (*da <= *db); break;
                    case Opcode::GT: r = (*da > *db); break;
                    case Opcode::Ge: r = (*da >= *db); break;
                    default: break;
                }
                return CellValue::from_bool(r);
            }
        }
        double va = *a.as_double();
        double vb = *b.as_double() * conv;
        bool r = false;
        switch (op) {
            case Opcode::Eq: r = (va == vb); break;
            case Opcode::Ne: r = (va != vb); break;
            case Opcode::Lt: r = (va < vb); break;
            case Opcode::Le: r = (va <= vb); break;
            case Opcode::GT: r = (va > vb); break;
            case Opcode::Ge: r = (va >= vb); break;
            default: break;
        }
        return CellValue::from_bool(r);
    }

    if (a.is_string() && b.is_string()) {
        const auto& sa = std::get<std::string>(a.data);
        const auto& sb = std::get<std::string>(b.data);
        bool r = false;
        switch (op) {
            case Opcode::Eq: r = (sa == sb); break;
            case Opcode::Ne: r = (sa != sb); break;
            case Opcode::Lt: r = (sa < sb); break;
            case Opcode::Le: r = (sa <= sb); break;
            case Opcode::GT: r = (sa > sb); break;
            case Opcode::Ge: r = (sa >= sb); break;
            default: break;
        }
        return CellValue::from_bool(r);
    }

    if (a.is_date() && b.is_date()) {
        const auto& da = std::get<IsoDate>(a.data);
        const auto& db = std::get<IsoDate>(b.data);
        bool r = false;
        switch (op) {
            case Opcode::Eq: r = (da == db); break;
            case Opcode::Ne: r = (da != db); break;
            case Opcode::Lt: r = (da < db); break;
            case Opcode::Le: r = (da <= db); break;
            case Opcode::GT: r = (da > db); break;
            case Opcode::Ge: r = (da >= db); break;
            default: break;
        }
        return CellValue::from_bool(r);
    }

    if (op == Opcode::Eq) return CellValue::from_bool(a.data == b.data);
    if (op == Opcode::Ne) return CellValue::from_bool(a.data != b.data);
    return CellValue::from_error(ErrorCode::TypeError);
}

DebugEvalResult run_vm(const CompiledFormula& formula, const EvalContext& ctx, bool record_trace) {
    DebugEvalResult res;
    if (!formula.compile_ok) {
        res.value = CellValue::from_error(ErrorCode::ValueError);
        return res;
    }

    std::vector<CellValue> stack;
    stack.reserve(32);

    size_t pc = 0;
    size_t steps = 0;
    constexpr size_t MAX_VM_STEPS = 100'000;

    auto push_trace = [&](uint32_t cur_pc, Opcode op, const std::string& detail) {
        if (!record_trace) return;
        std::string top = stack.empty() ? "<empty>" : stack.back().to_display_string(true);
        res.trace.push_back(TraceStep{cur_pc, std::string(to_string(op)), detail, std::move(top)});
    };

    while (pc < formula.code.size() && steps++ < MAX_VM_STEPS) {
        const uint32_t cur_pc = static_cast<uint32_t>(pc);
        const Instruction& ins = formula.code[pc++];
        std::string detail;

        switch (ins.op) {
            case Opcode::PushConst: {
                const CellValue& c = formula.constants[ins.arg0];
                stack.push_back(c);
                if (record_trace) detail = c.to_display_string(true);
                break;
            }
            case Opcode::LoadCell: {
                const CellRefSpec& ref = formula.cell_refs[ins.arg0];
                std::string_view sh = ref.sheet.empty() ? ctx.current_sheet : ref.sheet;
                CellValue v = ctx.resolve_cell ? ctx.resolve_cell(sh, ref.coord) : CellValue::from_error(ErrorCode::Ref);
                stack.push_back(v);
                if (record_trace) {
                    detail = (ref.sheet.empty() ? "" : ref.sheet + "!") + ref.coord.to_a1() +
                             " -> " + v.to_display_string(true);
                }
                break;
            }
            case Opcode::LoadRangeAgg: {
                const RangeRefSpec& rng = formula.range_refs[ins.arg0];
                AggOp agg_op = static_cast<AggOp>(ins.arg1);
                std::string_view sh = rng.sheet.empty() ? ctx.current_sheet : rng.sheet;

                if (!ctx.agg_range) {
                    stack.push_back(CellValue::from_error(ErrorCode::Ref));
                    break;
                }

                double total_sum = 0.0;
                double mn = std::numeric_limits<double>::infinity();
                double mx = -std::numeric_limits<double>::infinity();
                uint64_t count = 0;
                Decimal128 dec_sum{};
                bool use_dec = false;
                Unit unit{};
                bool unit_init = false;
                ErrorCode err = ErrorCode::None;

                for (uint32_t c = rng.start.col; c <= rng.end.col; ++c) {
                    RangeAggResult part = ctx.agg_range(sh, c, rng.start.row, rng.end.row, agg_op);
                    if (part.error != ErrorCode::None) {
                        err = part.error;
                        break;
                    }
                    if (part.count == 0) continue;
                    if (!unit_init) {
                        unit = part.unit;
                        unit_init = true;
                    } else if (!unit.is_compatible_for_add(part.unit)) {
                        err = ErrorCode::UnitMismatch;
                        break;
                    }
                    double conv = unit_init ? part.unit.conversion_factor_to(unit) : 1.0;
                    if (part.used_decimal) {
                        use_dec = true;
                        dec_sum = dec_sum + part.dec_sum;
                    }
                    total_sum += part.sum * conv;
                    mn = std::min(mn, part.min_val * conv);
                    mx = std::max(mx, part.max_val * conv);
                    count += part.count;
                }

                CellValue out_val;
                if (err != ErrorCode::None) {
                    out_val = CellValue::from_error(err);
                } else if (agg_op == AggOp::Count) {
                    out_val = CellValue::from_int(static_cast<int64_t>(count));
                } else if (agg_op == AggOp::Sum) {
                    out_val = use_dec
                        ? CellValue::from_decimal(dec_sum, unit)
                        : CellValue::from_double(total_sum, unit);
                } else if (agg_op == AggOp::Avg) {
                    if (count == 0) out_val = CellValue::from_error(ErrorCode::DivZero);
                    else out_val = CellValue::from_double(total_sum / static_cast<double>(count), unit);
                } else if (agg_op == AggOp::Min) {
                    out_val = (count == 0) ? CellValue::from_double(0.0, unit) : CellValue::from_double(mn, unit);
                } else {
                    out_val = (count == 0) ? CellValue::from_double(0.0, unit) : CellValue::from_double(mx, unit);
                }
                stack.push_back(out_val);
                if (record_trace) {
                    detail = rng.start.to_a1() + ":" + rng.end.to_a1() + " -> " + out_val.to_display_string(true);
                }
                break;
            }
            case Opcode::Add:
            case Opcode::Sub: {
                if (stack.size() < 2) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue b = std::move(stack.back()); stack.pop_back();
                CellValue a = std::move(stack.back()); stack.pop_back();
                stack.push_back(eval_add_sub(a, b, ins.op == Opcode::Sub));
                if (record_trace) detail = a.to_display_string() + (ins.op == Opcode::Sub ? " - " : " + ") + b.to_display_string();
                break;
            }
            case Opcode::Mul:
            case Opcode::Div: {
                if (stack.size() < 2) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue b = std::move(stack.back()); stack.pop_back();
                CellValue a = std::move(stack.back()); stack.pop_back();
                stack.push_back(eval_mul_div(a, b, ins.op == Opcode::Div));
                if (record_trace) detail = a.to_display_string() + (ins.op == Opcode::Div ? " / " : " * ") + b.to_display_string();
                break;
            }
            case Opcode::Pow: {
                if (stack.size() < 2) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue b = std::move(stack.back()); stack.pop_back();
                CellValue a = std::move(stack.back()); stack.pop_back();
                if (a.is_error()) { stack.push_back(a); break; }
                if (b.is_error()) { stack.push_back(b); break; }
                auto da = a.as_double();
                auto db = b.as_double();
                if (!da || !db) stack.push_back(CellValue::from_error(ErrorCode::TypeError));
                else stack.push_back(CellValue::from_double(std::pow(*da, *db), a.unit));
                break;
            }
            case Opcode::Neg: {
                if (stack.empty()) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue a = std::move(stack.back()); stack.pop_back();
                if (a.is_error()) stack.push_back(a);
                else if (a.is_decimal()) stack.push_back(CellValue::from_decimal(-std::get<Decimal128>(a.data), a.unit));
                else if (a.is_int()) stack.push_back(CellValue::from_int(-std::get<int64_t>(a.data), a.unit));
                else if (auto da = a.as_double()) stack.push_back(CellValue::from_double(-*da, a.unit));
                else stack.push_back(CellValue::from_error(ErrorCode::TypeError));
                break;
            }
            case Opcode::Eq:
            case Opcode::Ne:
            case Opcode::Lt:
            case Opcode::Le:
            case Opcode::GT:
            case Opcode::Ge: {
                if (stack.size() < 2) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue b = std::move(stack.back()); stack.pop_back();
                CellValue a = std::move(stack.back()); stack.pop_back();
                stack.push_back(eval_cmp(a, b, ins.op));
                break;
            }
            case Opcode::JmpFalse: {
                if (stack.empty()) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue cond = std::move(stack.back()); stack.pop_back();
                if (cond.is_error()) {
                    stack.push_back(cond);
                    push_trace(cur_pc, ins.op, "Condition error");
                    res.value = cond;
                    return res;
                }
                bool truthy = false;
                if (cond.is_bool()) truthy = std::get<bool>(cond.data);
                else if (auto d = cond.as_double()) truthy = (*d != 0.0);
                if (!truthy) {
                    pc = ins.arg0;
                }
                if (record_trace) detail = truthy ? "true (fallthrough)" : "false -> jump";
                break;
            }
            case Opcode::Jmp: {
                pc = ins.arg0;
                break;
            }
            case Opcode::CallFunc: {
                uint32_t argc = ins.arg1;
                if (stack.size() < argc) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                std::vector<CellValue> args(argc);
                for (int i = static_cast<int>(argc) - 1; i >= 0; --i) {
                    args[static_cast<size_t>(i)] = std::move(stack.back());
                    stack.pop_back();
                }
                CellValue err_arg;
                bool has_err = false;
                for (const auto& a : args) {
                    if (a.is_error()) { err_arg = a; has_err = true; break; }
                }
                if (has_err) { stack.push_back(err_arg); break; }

                BuiltinFunc bf = static_cast<BuiltinFunc>(ins.arg0);
                switch (bf) {
                    case BuiltinFunc::Sum:
                    case BuiltinFunc::Avg:
                    case BuiltinFunc::Min:
                    case BuiltinFunc::Max:
                    case BuiltinFunc::Count: {
                        if (bf == BuiltinFunc::Count) {
                            int64_t cnt = 0;
                            for (const auto& a : args) if (!a.is_empty() && a.is_numeric()) ++cnt;
                            stack.push_back(CellValue::from_int(cnt));
                            break;
                        }
                        if (args.empty()) { stack.push_back(CellValue::from_int(0)); break; }
                        CellValue acc = args[0];
                        for (size_t i = 1; i < args.size(); ++i) {
                            if (bf == BuiltinFunc::Sum || bf == BuiltinFunc::Avg) {
                                acc = eval_add_sub(acc, args[i], false);
                            } else {
                                if (!acc.unit.is_compatible_for_add(args[i].unit)) {
                                    acc = CellValue::from_error(ErrorCode::UnitMismatch);
                                    break;
                                }
                                double conv = args[i].unit.conversion_factor_to(acc.unit);
                                double va = acc.as_double().value_or(0.0);
                                double vb = args[i].as_double().value_or(0.0) * conv;
                                bool take_b = (bf == BuiltinFunc::Min) ? (vb < va) : (vb > va);
                                if (take_b) acc = CellValue::from_double(vb, acc.unit);
                            }
                            if (acc.is_error()) break;
                        }
                        if (!acc.is_error() && bf == BuiltinFunc::Avg) {
                            acc = eval_mul_div(acc, CellValue::from_int(static_cast<int64_t>(args.size())), true);
                        }
                        stack.push_back(acc);
                        break;
                    }
                    case BuiltinFunc::Abs: {
                        if (args.size() != 1 || !args[0].is_numeric()) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                        if (args[0].is_decimal()) stack.push_back(CellValue::from_decimal(std::get<Decimal128>(args[0].data).abs(), args[0].unit));
                        else if (args[0].is_int()) stack.push_back(CellValue::from_int(std::abs(std::get<int64_t>(args[0].data)), args[0].unit));
                        else stack.push_back(CellValue::from_double(std::abs(*args[0].as_double()), args[0].unit));
                        break;
                    }
                    case BuiltinFunc::Round: {
                        if (args.empty() || args.size() > 2 || !args[0].is_numeric()) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                        int digits = (args.size() == 2 && args[1].as_double()) ? static_cast<int>(*args[1].as_double()) : 0;
                        double scale = std::pow(10.0, digits);
                        double v = std::round(*args[0].as_double() * scale) / scale;
                        stack.push_back(CellValue::from_double(v, args[0].unit));
                        break;
                    }
                    case BuiltinFunc::Sqrt: {
                        if (args.size() != 1 || !args[0].is_numeric()) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                        double v = *args[0].as_double();
                        if (v < 0.0) stack.push_back(CellValue::from_error(ErrorCode::ValueError));
                        else stack.push_back(CellValue::from_double(std::sqrt(v)));
                        break;
                    }
                    case BuiltinFunc::Len: {
                        if (args.size() != 1) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                        stack.push_back(CellValue::from_int(static_cast<int64_t>(args[0].to_raw_string().size())));
                        break;
                    }
                    case BuiltinFunc::Concat: {
                        std::string s;
                        for (const auto& a : args) s += a.to_raw_string();
                        stack.push_back(CellValue::from_string(std::move(s)));
                        break;
                    }
                    case BuiltinFunc::Upper: {
                        if (args.size() != 1) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                        stack.push_back(CellValue::from_string(ascii_upper(args[0].to_raw_string())));
                        break;
                    }
                    case BuiltinFunc::Lower: {
                        if (args.size() != 1) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                        stack.push_back(CellValue::from_string(ascii_lower(args[0].to_raw_string())));
                        break;
                    }
                }
                break;
            }
            case Opcode::CallWasm: {
                uint32_t argc = ins.arg0;
                if (stack.size() < argc || argc < 2) {
                    stack.push_back(CellValue::from_error(ErrorCode::ValueError));
                    break;
                }
                std::vector<CellValue> args(argc);
                for (int i = static_cast<int>(argc) - 1; i >= 0; --i) {
                    args[static_cast<size_t>(i)] = std::move(stack.back());
                    stack.pop_back();
                }
                if (!args[0].is_string() || !args[1].is_string()) {
                    stack.push_back(CellValue::from_error(ErrorCode::TypeError));
                    break;
                }
                std::vector<double> num_args;
                bool arg_err = false;
                for (size_t i = 2; i < args.size(); ++i) {
                    if (args[i].is_error()) { stack.push_back(args[i]); arg_err = true; break; }
                    auto d = args[i].as_double();
                    if (!d) { stack.push_back(CellValue::from_error(ErrorCode::TypeError)); arg_err = true; break; }
                    num_args.push_back(*d);
                }
                if (arg_err) break;
                if (!ctx.call_wasm) {
                    stack.push_back(CellValue::from_error(ErrorCode::SecurityBlocked));
                    break;
                }
                const auto& mod = std::get<std::string>(args[0].data);
                const auto& fn = std::get<std::string>(args[1].data);
                CellValue r = ctx.call_wasm(mod, fn, num_args);
                stack.push_back(r);
                if (record_trace) detail = mod + "::" + fn + " -> " + r.to_display_string();
                break;
            }
            case Opcode::Halt: {
                push_trace(cur_pc, ins.op, "Done");
                res.value = stack.empty() ? CellValue::empty() : stack.back();
                return res;
            }
        }
        push_trace(cur_pc, ins.op, detail);
    }

    res.value = stack.empty() ? CellValue::from_error(ErrorCode::ValueError) : stack.back();
    return res;
}

} // namespace

std::shared_ptr<const CompiledFormula> FormulaCompiler::compile(std::string_view raw_formula) {
    auto res = std::make_shared<CompiledFormula>();
    res->raw_formula = std::string(raw_formula);

    std::string_view expr_sv = trim_sv(raw_formula);
    if (!expr_sv.empty() && expr_sv.front() == '=') {
        expr_sv.remove_prefix(1);
    }
    if (trim_sv(expr_sv).empty()) {
        res->error_msg = "Empty formula";
        return res;
    }

    auto toks = tokenize(expr_sv);
    Parser parser(std::move(toks));
    auto ast = parser.parse_expr();
    if (!ast || !parser.error.empty() || !parser.at_end()) {
        res->error_msg = parser.error.empty() ? "Unexpected trailing tokens in formula" : parser.error;
        return res;
    }

    CompilerCtx ctx;
    ctx.out.raw_formula = res->raw_formula;
    if (!ctx.emit_node(*ast)) {
        res->error_msg = ctx.out.error_msg;
        return res;
    }
    ctx.out.code.push_back({Opcode::Halt, 0, 0});
    ctx.out.compile_ok = true;
    *res = std::move(ctx.out);
    return res;
}

CellValue FormulaVM::evaluate(const CompiledFormula& formula, const EvalContext& ctx) {
    return run_vm(formula, ctx, false).value;
}

DebugEvalResult FormulaVM::evaluate_with_trace(const CompiledFormula& formula, const EvalContext& ctx) {
    return run_vm(formula, ctx, true);
}

} // namespace aegis
