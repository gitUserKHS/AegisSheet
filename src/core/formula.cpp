#include "core/formula.hpp"

#include <cstdio>
#include <cstdlib>
#include <algorithm>
#include <cctype>
#include <charconv>
#include <cmath>
#include <ctime>
#include <functional>
#include <limits>
#include <map>
#include <set>
#include <array>
#include <sstream>
#include <memory>
#include <stdexcept>
#include <vector>

namespace aegis {

std::string_view to_string(Opcode op) noexcept {
    switch (op) {
        case Opcode::PushConst: return "PUSH_CONST";
        case Opcode::LoadSpill:
            return "LOAD_SPILL";
        case Opcode::FinishIf:
            return "FINISH_IF";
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
        case Opcode::Concat: return "CONCAT";
        case Opcode::CallFuncEx: return "CALL_FN";
        case Opcode::LoadRange: return "LOAD_RANGE";
        case Opcode::StoreLocal: return "STORE_LOCAL";
        case Opcode::LoadLocal: return "LOAD_LOCAL";
        case Opcode::LoadRangeAt: return "LOAD_RANGE_AT";
    }
    return "HALT";
}

namespace {

bool iequals(std::string_view a, std::string_view b) {
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); ++i) {
        if (std::toupper(static_cast<unsigned char>(a[i])) != std::toupper(static_cast<unsigned char>(b[i]))) return false;
    }
    return true;
}

bool is_ident_start(unsigned char c) {
    return std::isalpha(c) || c == '_' || c == '$' || c >= 0x80;
}

bool is_ident_char(unsigned char c) {
    return std::isalnum(c) || c == '_' || c == '$' || c == '.' || c >= 0x80;
}

// [$]LETTERS (1..3) only -> column index
std::optional<std::pair<uint32_t, bool>> parse_col_letters(std::string_view w) {
    size_t i = 0;
    bool abs = false;
    if (i < w.size() && w[i] == '$') { abs = true; ++i; }
    if (i >= w.size()) return std::nullopt;
    uint32_t col = 0;
    size_t letters = 0;
    for (; i < w.size(); ++i) {
        unsigned char c = static_cast<unsigned char>(w[i]);
        if (!std::isalpha(c) || c >= 0x80) return std::nullopt;
        if (++letters > 3) return std::nullopt;
        col = col * 26U + static_cast<uint32_t>(std::toupper(c) - 'A' + 1);
    }
    if (letters == 0 || col > 16384) return std::nullopt; // XFD is Excel's last column
    return std::make_pair(col - 1, abs);
}

// [$]LETTERS[$]DIGITS (same acceptance rule as CellCoord::from_a1)
std::optional<RefPart> parse_ref_part(std::string_view w) {
    auto coord = CellCoord::from_a1(w);
    if (!coord) return std::nullopt;
    for (char ch : w) {
        if (!(std::isalnum(static_cast<unsigned char>(ch)) || ch == '$')) return std::nullopt;
    }
    RefPart p;
    p.row = coord->row;
    p.col = coord->col;
    p.col_abs = !w.empty() && w[0] == '$';
    size_t i = p.col_abs ? 1 : 0;
    while (i < w.size() && std::isalpha(static_cast<unsigned char>(w[i]))) ++i;
    p.row_abs = (i < w.size() && w[i] == '$');
    return p;
}

std::string col_letters(uint32_t col) {
    std::string s = CellCoord{0, col}.to_a1();
    while (!s.empty() && std::isdigit(static_cast<unsigned char>(s.back()))) s.pop_back();
    return s;
}

// ============================================================================
// Lexer & AST
// ============================================================================
enum class TokKind {
    End,
    Number,
    String,
    Ident,
    StructRef, // [Column], [@Column], [[#This Row],[Column]] (text inside the outer brackets)
    CellRef,
    ErrorLit, Spill,
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Amp,
    Percent,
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

size_t scan_number(std::string_view src, size_t i) {
    bool seen_dot = false;
    while (i < src.size() && (std::isdigit(static_cast<unsigned char>(src[i])) || (src[i] == '.' && !seen_dot))) {
        if (src[i] == '.') seen_dot = true;
        ++i;
    }
    if (i < src.size() && (src[i] == 'e' || src[i] == 'E')) {
        size_t j = i + 1;
        if (j < src.size() && (src[j] == '+' || src[j] == '-')) ++j;
        if (j < src.size() && std::isdigit(static_cast<unsigned char>(src[j]))) {
            while (j < src.size() && std::isdigit(static_cast<unsigned char>(src[j]))) ++j;
            i = j;
        }
    }
    return i;
}

size_t scan_error_literal(std::string_view src, size_t i) {
    size_t j = i + 1;
    while (j < src.size() && (std::isalnum(static_cast<unsigned char>(src[j])) || src[j] == '/' || src[j] == '_')) ++j;
    if (j < src.size() && (src[j] == '!' || src[j] == '?')) ++j;
    return j;
}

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
            // Quoted sheet name: 'My Sheet'!A1 ('' escapes a quote)
            ++i;
            std::string s;
            bool closed = false;
            while (i < src.size()) {
                if (src[i] == '\'') {
                    if (i + 1 < src.size() && src[i + 1] == '\'') {
                        s.push_back('\'');
                        i += 2;
                        continue;
                    }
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
        if (c == '#' && !toks.empty() && toks.back().kind == TokKind::CellRef) {
            toks.push_back({TokKind::Spill, "#"});
            ++i;
            continue;
        }
        if (c == '#') {
            size_t j = scan_error_literal(src, i);
            std::string lit(src.substr(i, j - i));
            if (!parse_error_literal(lit)) {
                toks.push_back({TokKind::Invalid, "Unknown error literal: " + lit});
                return toks;
            }
            toks.push_back({TokKind::ErrorLit, std::move(lit)});
            i = j;
            continue;
        }
        if (std::isdigit(static_cast<unsigned char>(c)) || (c == '.' && i + 1 < src.size() && std::isdigit(static_cast<unsigned char>(src[i + 1])))) {
            size_t start = i;
            i = scan_number(src, i);
            toks.push_back({TokKind::Number, std::string(src.substr(start, i - start))});
            continue;
        }
        if (is_ident_start(static_cast<unsigned char>(c))) {
            size_t start = i;
            while (i < src.size() && is_ident_char(static_cast<unsigned char>(src[i]))) {
                ++i;
            }
            std::string word(src.substr(start, i - start));
            bool followed_by_paren_or_bang = (i < src.size() && (src[i] == '(' || src[i] == '!'));
            if (!followed_by_paren_or_bang && parse_ref_part(word).has_value()) {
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
        if (c == '&') { toks.push_back({TokKind::Amp, "&"}); ++i; continue; }
        if (c == '%') { toks.push_back({TokKind::Percent, "%"}); ++i; continue; }
        if (c == '(') { toks.push_back({TokKind::LParen, "("}); ++i; continue; }
        if (c == ')') { toks.push_back({TokKind::RParen, ")"}); ++i; continue; }
        if (c == ',') { toks.push_back({TokKind::Comma, ","}); ++i; continue; }
        if (c == ':') { toks.push_back({TokKind::Colon, ":"}); ++i; continue; }
        if (c == '!') { toks.push_back({TokKind::Bang, "!"}); ++i; continue; }
        if (c == '[') {
            // Structured reference; ' escapes a bracket, # or ' inside a column name
            size_t j = i + 1;
            int depth = 1;
            while (j < src.size() && depth > 0) {
                if (src[j] == '\'' && j + 1 < src.size()) { j += 2; continue; }
                if (src[j] == '[') ++depth;
                else if (src[j] == ']') --depth;
                ++j;
            }
            if (depth != 0) {
                toks.push_back({TokKind::Invalid, "Unterminated [ in a structured reference"});
                return toks;
            }
            toks.push_back({TokKind::StructRef, std::string(src.substr(i + 1, j - i - 2))});
            i = j;
            continue;
        }

        toks.push_back({TokKind::Invalid, std::string("Unexpected character: ") + c});
        return toks;
    }
    toks.push_back({TokKind::End, ""});
    return toks;
}

struct AstNode {
    enum class Kind { Literal, Cell, Range, Unary, Binary, Call, Name, StructRef };
    Kind kind = Kind::Literal;
    bool at = false; // StructRef: [@Column] (this row only)
    CellValue lit{};
    CellRefSpec cell{};
    RangeRefSpec range{};
    std::string op;
    std::vector<std::unique_ptr<AstNode>> children;
    uint32_t height = 1; // longest path to a leaf; bounded so compiling and destroying the tree cannot exhaust the stack
};
// Parsing, compiling and destroying a formula are recursive. These bounds keep the deepest legal
// formula well inside a 1 MiB thread stack even in AddressSanitizer builds (whose frames are larger).
constexpr uint32_t kMaxAstHeight = 512;   // operators in one chain, e.g. =A1+A2+...+A512
constexpr int kMaxParseNesting = 64;      // nested parentheses / functions, Excel's own limit is 64

bool may_return_array(const AstNode& node) {
    using K = AstNode::Kind;
    if (node.kind == K::Cell) return node.op == "#";
    if (node.kind == K::Range) return true;
    if (node.kind == K::StructRef) return !node.at;
    if (node.kind == K::Call) {
        if (node.op == "SEQUENCE" || node.op == "FILTER" || node.op == "UNIQUE" || node.op == "SORT" || node.op == "SORTBY" ||
            node.op == "TRANSPOSE" || node.op == "ANCHORARRAY")
            return true;
        if (node.op == "XLOOKUP" && !node.children.empty())
            return may_return_array(*node.children[0]);
        if (node.op != "IF") return false;
    }
    return std::any_of(node.children.begin(), node.children.end(), [](const auto& ch) { return may_return_array(*ch); });
}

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
    int depth_ = 0;

    const Token& peek(size_t offset = 0) const {
        if (pos_ + offset >= toks_.size()) return toks_.back();
        return toks_[pos_ + offset];
    }

    const Token& advance() {
        const Token& t = peek();
        if (pos_ + 1 < toks_.size()) ++pos_;
        return t;
    }

    // Long operator chains ("=1+1+1+...") build left-deep trees: refuse them before they get too tall
    std::unique_ptr<AstNode> make_binary(std::string op, std::unique_ptr<AstNode> lhs, std::unique_ptr<AstNode> rhs) {
        const uint32_t height = 1 + std::max(lhs->height, rhs->height);
        if (height > kMaxAstHeight) {
            error = "Formula has too many chained operations (limit 512)";
            return nullptr;
        }
        auto n = std::make_unique<AstNode>();
        n->kind = AstNode::Kind::Binary;
        n->op = std::move(op);
        n->height = height;
        n->children.push_back(std::move(lhs));
        n->children.push_back(std::move(rhs));
        return n;
    }
    // Guards right-recursive rules ("2^2^2^...", "-----1") the same way as parenthesised nesting
    bool enter() {
        if (++depth_ > kMaxParseNesting) {
            error = "Formula nesting too deep (limit 64)";
            return false;
        }
        return true;
    }

    std::unique_ptr<AstNode> parse_comparison() {
        if (++depth_ > kMaxParseNesting) {
            error = "Formula nesting too deep (limit 64)";
            return nullptr;
        }
        auto lhs = parse_concat();
        if (!lhs) return nullptr;
        while (peek().kind == TokKind::Eq || peek().kind == TokKind::Ne ||
               peek().kind == TokKind::Lt || peek().kind == TokKind::Le ||
               peek().kind == TokKind::Gt || peek().kind == TokKind::Ge) {
            std::string op = advance().text;
            auto rhs = parse_concat();
            if (!rhs) return nullptr;
            lhs = make_binary(std::move(op), std::move(lhs), std::move(rhs));
            if (!lhs) return nullptr;
        }
        --depth_;
        return lhs;
    }

    std::unique_ptr<AstNode> parse_concat() {
        auto lhs = parse_additive();
        if (!lhs) return nullptr;
        while (peek().kind == TokKind::Amp) {
            advance();
            auto rhs = parse_additive();
            if (!rhs) return nullptr;
            lhs = make_binary("&", std::move(lhs), std::move(rhs));
            if (!lhs) return nullptr;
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
            lhs = make_binary(std::move(op), std::move(lhs), std::move(rhs));
            if (!lhs) return nullptr;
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
            lhs = make_binary(std::move(op), std::move(lhs), std::move(rhs));
            if (!lhs) return nullptr;
        }
        return lhs;
    }

    std::unique_ptr<AstNode> parse_power() {
        auto lhs = parse_unary();
        if (!lhs) return nullptr;
        if (peek().kind == TokKind::Caret) {
            advance();
            if (!enter()) return nullptr;
            auto rhs = parse_power();
            --depth_;
            if (!rhs) return nullptr;
            lhs = make_binary("^", std::move(lhs), std::move(rhs));
        }
        return lhs;
    }

    std::unique_ptr<AstNode> parse_unary() {
        if (peek().kind == TokKind::Minus || peek().kind == TokKind::Plus) {
            std::string op = advance().text;
            if (!enter()) return nullptr;
            auto inner = parse_unary();
            --depth_;
            if (!inner) return nullptr;
            if (op == "+") return inner;
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Unary;
            n->op = "-";
            n->height = inner->height + 1;
            n->children.push_back(std::move(inner));
            return n;
        }
        return parse_postfix();
    }

    std::unique_ptr<AstNode> parse_postfix() {
        auto node = parse_primary();
        if (!node) return nullptr;
        if (node->kind == AstNode::Kind::Cell && peek().kind == TokKind::Spill) {
            advance();
            node->op = "#";
        }
        while (peek().kind == TokKind::LParen &&
               ((node->kind == AstNode::Kind::Call && (node->op == "LAMBDA" || node->op == "#INVOKE")) ||
                node->kind == AstNode::Kind::Name)) {
            advance(); // '('
            auto call = std::make_unique<AstNode>();
            call->kind = AstNode::Kind::Call;
            call->op = "#INVOKE";
            call->height = node->height + 1;
            call->children.push_back(std::move(node));
            if (!parse_arguments(*call)) return nullptr;
            node = std::move(call);
        }
        while (peek().kind == TokKind::Percent) {
            advance();
            auto hundred = std::make_unique<AstNode>();
            hundred->kind = AstNode::Kind::Literal;
            hundred->lit = CellValue::from_int(100);
            node = make_binary("/", std::move(node), std::move(hundred));
            if (!node) return nullptr;
        }
        return node;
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
            const bool has_frac = num_str.find_first_of(".eE") != std::string::npos;
            if (!has_frac) {
                int64_t iv = 0;
                auto [p, ec] = std::from_chars(num_str.data(), num_str.data() + num_str.size(), iv);
                if (ec == std::errc{} && p == num_str.data() + num_str.size()) {
                    n->lit = CellValue::from_int(iv);
                    return n;
                }
            }
            // A plain decimal literal (no exponent, at most 9 fraction digits) is exact: =0.1+0.2-0.3
            // must be 0, not the double residue 5.55e-17
            if (num_str.find_first_of("eE") == std::string::npos) {
                const size_t dot = num_str.find('.');
                const size_t frac = (dot == std::string::npos) ? 0 : num_str.size() - dot - 1;
                if (frac <= 9 && num_str.size() - frac <= 21) {
                    if (auto d = Decimal128::parse(num_str)) {
                        n->lit = CellValue::from_decimal(*d);
                        return n;
                    }
                }
            }
            double dv = 0.0;
            auto [p, ec] = std::from_chars(num_str.data(), num_str.data() + num_str.size(), dv);
            if (ec != std::errc{} || !std::isfinite(dv)) {
                error = "Invalid number: " + num_str;
                return nullptr;
            }
            n->lit = CellValue::from_double(dv);
            return n;
        }
        if (t.kind == TokKind::String) {
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Literal;
            n->lit = CellValue::from_string(advance().text);
            return n;
        }
        if (t.kind == TokKind::ErrorLit) {
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Literal;
            n->lit = CellValue::from_error(parse_error_literal(advance().text).value_or(ErrorCode::ValueError));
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
        if (t.kind == TokKind::StructRef) return make_struct_ref("", advance().text);
        if (t.kind == TokKind::Ident && peek(1).kind == TokKind::StructRef) {
            std::string table = advance().text;
            return make_struct_ref(std::move(table), advance().text);
        }
        if (t.kind == TokKind::Ident) {
            // Sheet!A1 or Sheet!A1:B2
            if (peek(1).kind == TokKind::Bang) {
                std::string sheet = advance().text;
                advance(); // '!'
                return parse_cell_or_range(std::move(sheet));
            }
            // Whole-column range A:A
            if (peek(1).kind == TokKind::Colon && parse_col_letters(t.text)) {
                return parse_cell_or_range("");
            }
            // Function call
            if (peek(1).kind == TokKind::LParen) {
                std::string fname = ascii_upper(advance().text);
                if (fname.rfind("_XLFN.", 0) == 0) fname = fname.substr(6); // Excel future-function prefix
                if (fname.rfind("_XLPM.", 0) == 0) fname = fname.substr(6); // LAMBDA parameter called as a function
                advance(); // '('
                auto n = std::make_unique<AstNode>();
                n->kind = AstNode::Kind::Call;
                n->op = std::move(fname);
                if (!parse_arguments(*n)) return nullptr;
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
            // A defined name or a LET / LAMBDA parameter (Excel files prefix parameters with _xlpm.)
            if (up.rfind("_XLPM.", 0) == 0) up = up.substr(6);
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Name;
            n->op = std::move(up);
            return n;
        }

        error = "Unexpected token: '" + t.text + "'";
        return nullptr;
    }

    // Arguments after '(' up to and including ')'
    bool parse_arguments(AstNode& n) {
        if (peek().kind != TokKind::RParen) {
            while (true) {
                if (peek().kind == TokKind::Comma || peek().kind == TokKind::RParen) {
                    // Omitted argument, e.g. VLOOKUP(x, A:B, 2, ) -> empty
                    auto empty_arg = std::make_unique<AstNode>();
                    empty_arg->kind = AstNode::Kind::Literal;
                    n.children.push_back(std::move(empty_arg));
                } else {
                    auto arg = parse_expr();
                    if (!arg) return false;
                    n.height = std::max(n.height, arg->height + 1);
                    if (n.height > kMaxAstHeight) {
                        error = "Formula has too many chained operations (limit 512)";
                        return false;
                    }
                    n.children.push_back(std::move(arg));
                }
                if (peek().kind == TokKind::Comma) {
                    advance();
                    continue;
                }
                break;
            }
        }
        if (peek().kind != TokKind::RParen) {
            error = "Expected ')' in function call";
            return false;
        }
        advance();
        return true;
    }

    // Sheet[Column], [Column], [@Column], Sheet[@[Column]], [[#This Row],[Column]]
    std::unique_ptr<AstNode> make_struct_ref(std::string table, std::string inner) {
        auto unescape = [](std::string_view s) {
            std::string out;
            for (size_t k = 0; k < s.size(); ++k) {
                if (s[k] == '\'' && k + 1 < s.size()) { out.push_back(s[++k]); continue; }
                out.push_back(s[k]);
            }
            return out;
        };
        auto strip_brackets = [](std::string_view s) {
            s = trim_sv(s);
            if (s.size() >= 2 && s.front() == '[' && s.back() == ']') s = s.substr(1, s.size() - 2);
            return s;
        };
        auto n = std::make_unique<AstNode>();
        n->kind = AstNode::Kind::StructRef;
        n->range.sheet = std::move(table);
        std::string_view body = trim_sv(inner);
        const std::string upper = ascii_upper(body);
        if (upper.rfind("[#THIS ROW]", 0) == 0) {
            const size_t comma = body.find(',');
            if (comma == std::string_view::npos) {
                error = "Structured reference needs a column: [" + std::string(inner) + "]";
                return nullptr;
            }
            n->at = true;
            body = strip_brackets(body.substr(comma + 1));
        } else if (!body.empty() && body.front() == '@') {
            n->at = true;
            body = strip_brackets(body.substr(1));
        } else {
            body = strip_brackets(body);
        }
        if (body.empty() || body.find('[') != std::string_view::npos || body.front() == '#') {
            error = "Unsupported structured reference: [" + std::string(inner) + "]";
            return nullptr;
        }
        n->op = unescape(body);
        return n;
    }

    std::unique_ptr<AstNode> parse_cell_or_range(std::string sheet) {
        if (peek().kind != TokKind::CellRef && peek().kind != TokKind::Ident) {
            error = "Expected cell reference";
            return nullptr;
        }
        std::string a1_start = advance().text;

        // Whole-column range: A:C
        if (auto col_a = parse_col_letters(a1_start); col_a && peek().kind == TokKind::Colon) {
            advance();
            std::string a1_end = advance().text;
            auto col_b = parse_col_letters(a1_end);
            if (!col_b) {
                error = "Invalid column range end: " + a1_end;
                return nullptr;
            }
            auto n = std::make_unique<AstNode>();
            n->kind = AstNode::Kind::Range;
            uint32_t c0 = std::min(col_a->first, col_b->first);
            uint32_t c1 = std::max(col_a->first, col_b->first);
            n->range = RangeRefSpec{std::move(sheet), CellCoord{0, c0}, CellCoord{kWholeColumnLastRow, c1}};
            return n;
        }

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
// Built-in function registry
// ============================================================================
enum class RangeMode : uint8_t {
    None,          // every argument is a value
    All,           // every argument may be a range (aggregates)
    First,         // arg 0
    FirstAndThird, // SUMIF / AVERAGEIF
    FirstAndOdd,   // SUMIFS(sum_range, crit_range1, crit1, ...)
    Even,          // COUNTIFS(crit_range1, crit1, ...)
    Second,        // VLOOKUP / MATCH
    SecondAndThird,// XLOOKUP
    FromThird,     // TEXTJOIN
    FromSecond,    // SUBTOTAL / NPV
    FirstAndSecond // XIRR
};

bool accepts_range(RangeMode m, size_t i) {
    switch (m) {
        case RangeMode::None: return false;
        case RangeMode::All: return true;
        case RangeMode::First: return i == 0;
        case RangeMode::FirstAndThird: return i == 0 || i == 2;
        case RangeMode::FirstAndOdd: return i == 0 || (i % 2) == 1;
        case RangeMode::Even: return (i % 2) == 0;
        case RangeMode::Second: return i == 1;
        case RangeMode::SecondAndThird: return i == 1 || i == 2;
        case RangeMode::FromThird: return i >= 2;
        case RangeMode::FromSecond: return i >= 1;
        case RangeMode::FirstAndSecond: return i <= 1;
    }
    return false;
}

enum class Fn : uint32_t {
    Sum, Average, Min, Max, Count, CountA, CountBlank, Product, Median, SumProduct, Large, Small,
    StdevS, StdevP, VarS, VarP,
    Abs, Round, RoundUp, RoundDown, Int, Trunc, Mod, Power, Sqrt, Exp, Ln, Log, Log10, Pi, Sign, Ceiling, Floor,
    And, Or, Not, Xor, IfError, IfNa, Ifs, Switch, Choose, True, False,
    IsBlank, IsNumber, IsText, IsError, IsNa, IsLogical, Na,
    Len, Left, Right, Mid, Upper, Lower, Proper, Trim, Concat, TextJoin, Substitute, Replace, Find, Search,
    Rept, Exact, Value, Text,
    SumIf, CountIf, AverageIf, SumIfs, CountIfs, AverageIfs, MaxIfs, MinIfs,
    VLookup, HLookup, XLookup, Match, Index, Row, Column, Rows, Columns,
    Today, Date, Year, Month, Day, Weekday, EDate, EoMonth, DateDif, Days,
    Now, Time, Hour, Minute, Second, TimeValue, DateValue, NetworkDays, WorkDay,
    Subtotal, Aggregate, ModeSngl, PercentileInc, PercentileExc, QuartileInc, QuartileExc,
    Pmt, Pv, Fv, Nper, Rate, Npv, Irr, Xnpv, Xirr, Ipmt, Ppmt,
    Sequence, Sort, SortBy, Filter, Unique, Transpose,
    ConvertFx
};

constexpr uint8_t kVar = 255;

struct FnSpec {
    const char* name;
    Fn id;
    uint8_t min_args;
    uint8_t max_args;
    RangeMode ranges;
    bool auto_errors; // propagate the first error among value arguments automatically
};

const FnSpec kFunctions[] = {
    {"SUM", Fn::Sum, 1, kVar, RangeMode::All, true},
    {"AVERAGE", Fn::Average, 1, kVar, RangeMode::All, true},
    {"AVG", Fn::Average, 1, kVar, RangeMode::All, true},
    {"MIN", Fn::Min, 1, kVar, RangeMode::All, true},
    {"MAX", Fn::Max, 1, kVar, RangeMode::All, true},
    {"COUNT", Fn::Count, 1, kVar, RangeMode::All, false},
    {"COUNTA", Fn::CountA, 1, kVar, RangeMode::All, false},
    {"COUNTBLANK", Fn::CountBlank, 1, 1, RangeMode::All, false},
    {"PRODUCT", Fn::Product, 1, kVar, RangeMode::All, true},
    {"MEDIAN", Fn::Median, 1, kVar, RangeMode::All, true},
    {"SUMPRODUCT", Fn::SumProduct, 1, kVar, RangeMode::All, true},
    {"LARGE", Fn::Large, 2, 2, RangeMode::First, true},
    {"SMALL", Fn::Small, 2, 2, RangeMode::First, true},
    {"STDEV", Fn::StdevS, 1, kVar, RangeMode::All, true},
    {"STDEV.S", Fn::StdevS, 1, kVar, RangeMode::All, true},
    {"STDEVP", Fn::StdevP, 1, kVar, RangeMode::All, true},
    {"STDEV.P", Fn::StdevP, 1, kVar, RangeMode::All, true},
    {"VAR", Fn::VarS, 1, kVar, RangeMode::All, true},
    {"VAR.S", Fn::VarS, 1, kVar, RangeMode::All, true},
    {"VARP", Fn::VarP, 1, kVar, RangeMode::All, true},
    {"VAR.P", Fn::VarP, 1, kVar, RangeMode::All, true},

    {"ABS", Fn::Abs, 1, 1, RangeMode::None, true},
    {"ROUND", Fn::Round, 1, 2, RangeMode::None, true},
    {"ROUNDUP", Fn::RoundUp, 1, 2, RangeMode::None, true},
    {"ROUNDDOWN", Fn::RoundDown, 1, 2, RangeMode::None, true},
    {"INT", Fn::Int, 1, 1, RangeMode::None, true},
    {"TRUNC", Fn::Trunc, 1, 2, RangeMode::None, true},
    {"MOD", Fn::Mod, 2, 2, RangeMode::None, true},
    {"POWER", Fn::Power, 2, 2, RangeMode::None, true},
    {"SQRT", Fn::Sqrt, 1, 1, RangeMode::None, true},
    {"EXP", Fn::Exp, 1, 1, RangeMode::None, true},
    {"LN", Fn::Ln, 1, 1, RangeMode::None, true},
    {"LOG", Fn::Log, 1, 2, RangeMode::None, true},
    {"LOG10", Fn::Log10, 1, 1, RangeMode::None, true},
    {"PI", Fn::Pi, 0, 0, RangeMode::None, true},
    {"SIGN", Fn::Sign, 1, 1, RangeMode::None, true},
    {"CEILING", Fn::Ceiling, 1, 2, RangeMode::None, true},
    {"CEILING.MATH", Fn::Ceiling, 1, 2, RangeMode::None, true},
    {"FLOOR", Fn::Floor, 1, 2, RangeMode::None, true},
    {"FLOOR.MATH", Fn::Floor, 1, 2, RangeMode::None, true},

    {"AND", Fn::And, 1, kVar, RangeMode::All, true},
    {"OR", Fn::Or, 1, kVar, RangeMode::All, true},
    {"NOT", Fn::Not, 1, 1, RangeMode::None, true},
    {"XOR", Fn::Xor, 1, kVar, RangeMode::All, true},
    {"IFERROR", Fn::IfError, 2, 2, RangeMode::None, false},
    {"IFNA", Fn::IfNa, 2, 2, RangeMode::None, false},
    {"IFS", Fn::Ifs, 2, kVar, RangeMode::None, false},
    {"SWITCH", Fn::Switch, 3, kVar, RangeMode::None, false},
    {"CHOOSE", Fn::Choose, 2, kVar, RangeMode::None, false},
    {"TRUE", Fn::True, 0, 0, RangeMode::None, false},
    {"FALSE", Fn::False, 0, 0, RangeMode::None, false},

    {"ISBLANK", Fn::IsBlank, 1, 1, RangeMode::None, false},
    {"ISNUMBER", Fn::IsNumber, 1, 1, RangeMode::None, false},
    {"ISTEXT", Fn::IsText, 1, 1, RangeMode::None, false},
    {"ISERROR", Fn::IsError, 1, 1, RangeMode::None, false},
    {"ISNA", Fn::IsNa, 1, 1, RangeMode::None, false},
    {"ISLOGICAL", Fn::IsLogical, 1, 1, RangeMode::None, false},
    {"NA", Fn::Na, 0, 0, RangeMode::None, false},

    {"LEN", Fn::Len, 1, 1, RangeMode::None, true},
    {"LEFT", Fn::Left, 1, 2, RangeMode::None, true},
    {"RIGHT", Fn::Right, 1, 2, RangeMode::None, true},
    {"MID", Fn::Mid, 3, 3, RangeMode::None, true},
    {"UPPER", Fn::Upper, 1, 1, RangeMode::None, true},
    {"LOWER", Fn::Lower, 1, 1, RangeMode::None, true},
    {"PROPER", Fn::Proper, 1, 1, RangeMode::None, true},
    {"TRIM", Fn::Trim, 1, 1, RangeMode::None, true},
    {"CONCAT", Fn::Concat, 1, kVar, RangeMode::All, true},
    {"CONCATENATE", Fn::Concat, 1, kVar, RangeMode::None, true},
    {"TEXTJOIN", Fn::TextJoin, 3, kVar, RangeMode::FromThird, true},
    {"SUBSTITUTE", Fn::Substitute, 3, 4, RangeMode::None, true},
    {"REPLACE", Fn::Replace, 4, 4, RangeMode::None, true},
    {"FIND", Fn::Find, 2, 3, RangeMode::None, true},
    {"SEARCH", Fn::Search, 2, 3, RangeMode::None, true},
    {"REPT", Fn::Rept, 2, 2, RangeMode::None, true},
    {"EXACT", Fn::Exact, 2, 2, RangeMode::None, true},
    {"VALUE", Fn::Value, 1, 1, RangeMode::None, true},
    {"TEXT", Fn::Text, 2, 2, RangeMode::None, true},

    {"SUMIF", Fn::SumIf, 2, 3, RangeMode::FirstAndThird, true},
    {"COUNTIF", Fn::CountIf, 2, 2, RangeMode::First, true},
    {"AVERAGEIF", Fn::AverageIf, 2, 3, RangeMode::FirstAndThird, true},
    {"SUMIFS", Fn::SumIfs, 3, kVar, RangeMode::FirstAndOdd, true},
    {"COUNTIFS", Fn::CountIfs, 2, kVar, RangeMode::Even, true},
    {"AVERAGEIFS", Fn::AverageIfs, 3, kVar, RangeMode::FirstAndOdd, true},
    {"MAXIFS", Fn::MaxIfs, 3, kVar, RangeMode::FirstAndOdd, true},
    {"MINIFS", Fn::MinIfs, 3, kVar, RangeMode::FirstAndOdd, true},

    {"VLOOKUP", Fn::VLookup, 3, 4, RangeMode::Second, true},
    {"HLOOKUP", Fn::HLookup, 3, 4, RangeMode::Second, true},
    {"XLOOKUP", Fn::XLookup, 3, 6, RangeMode::SecondAndThird, false},
    {"MATCH", Fn::Match, 2, 3, RangeMode::Second, true},
    {"INDEX", Fn::Index, 2, 3, RangeMode::First, true},
    {"ROW", Fn::Row, 0, 1, RangeMode::First, false},
    {"COLUMN", Fn::Column, 0, 1, RangeMode::First, false},
    {"ROWS", Fn::Rows, 1, 1, RangeMode::First, false},
    {"COLUMNS", Fn::Columns, 1, 1, RangeMode::First, false},

    {"TODAY", Fn::Today, 0, 0, RangeMode::None, false},
    {"DATE", Fn::Date, 3, 3, RangeMode::None, true},
    {"YEAR", Fn::Year, 1, 1, RangeMode::None, true},
    {"MONTH", Fn::Month, 1, 1, RangeMode::None, true},
    {"DAY", Fn::Day, 1, 1, RangeMode::None, true},
    {"WEEKDAY", Fn::Weekday, 1, 2, RangeMode::None, true},
    {"EDATE", Fn::EDate, 2, 2, RangeMode::None, true},
    {"EOMONTH", Fn::EoMonth, 2, 2, RangeMode::None, true},
    {"DATEDIF", Fn::DateDif, 3, 3, RangeMode::None, true},
    {"DAYS", Fn::Days, 2, 2, RangeMode::None, true},
    {"NOW", Fn::Now, 0, 0, RangeMode::None, false},
    {"TIME", Fn::Time, 3, 3, RangeMode::None, true},
    {"HOUR", Fn::Hour, 1, 1, RangeMode::None, true},
    {"MINUTE", Fn::Minute, 1, 1, RangeMode::None, true},
    {"SECOND", Fn::Second, 1, 1, RangeMode::None, true},
    {"TIMEVALUE", Fn::TimeValue, 1, 1, RangeMode::None, true},
    {"DATEVALUE", Fn::DateValue, 1, 1, RangeMode::None, true},
    {"NETWORKDAYS", Fn::NetworkDays, 2, 3, RangeMode::FromThird, true},
    {"WORKDAY", Fn::WorkDay, 2, 3, RangeMode::FromThird, true},

    // Filter-aware totals (rows hidden by a filter are skipped; 101-111 also skip hidden rows)
    {"SUBTOTAL", Fn::Subtotal, 2, kVar, RangeMode::FromSecond, false},
    {"AGGREGATE", Fn::Aggregate, 3, 4, RangeMode::FromThird, false},
    {"MODE", Fn::ModeSngl, 1, kVar, RangeMode::All, true},
    {"MODE.SNGL", Fn::ModeSngl, 1, kVar, RangeMode::All, true},
    {"PERCENTILE", Fn::PercentileInc, 2, 2, RangeMode::First, true},
    {"PERCENTILE.INC", Fn::PercentileInc, 2, 2, RangeMode::First, true},
    {"PERCENTILE.EXC", Fn::PercentileExc, 2, 2, RangeMode::First, true},
    {"QUARTILE", Fn::QuartileInc, 2, 2, RangeMode::First, true},
    {"QUARTILE.INC", Fn::QuartileInc, 2, 2, RangeMode::First, true},
    {"QUARTILE.EXC", Fn::QuartileExc, 2, 2, RangeMode::First, true},

    // Time value of money (double precision, like Excel)
    {"PMT", Fn::Pmt, 3, 5, RangeMode::None, true},
    {"IPMT", Fn::Ipmt, 4, 6, RangeMode::None, true},
    {"PPMT", Fn::Ppmt, 4, 6, RangeMode::None, true},
    {"PV", Fn::Pv, 3, 5, RangeMode::None, true},
    {"FV", Fn::Fv, 3, 5, RangeMode::None, true},
    {"NPER", Fn::Nper, 3, 5, RangeMode::None, true},
    {"RATE", Fn::Rate, 3, 6, RangeMode::None, true},
    {"NPV", Fn::Npv, 2, kVar, RangeMode::FromSecond, true},
    {"IRR", Fn::Irr, 1, 2, RangeMode::First, true},
    {"XNPV", Fn::Xnpv, 3, 3, RangeMode::FromSecond, true},
    {"XIRR", Fn::Xirr, 2, 3, RangeMode::FirstAndSecond, true},

    // Dynamic arrays (results spill into neighbouring cells)
    {"SEQUENCE", Fn::Sequence, 1, 4, RangeMode::None, true},
    {"SORT", Fn::Sort, 1, 4, RangeMode::All, true},
    {"SORTBY", Fn::SortBy, 2, kVar, RangeMode::All, true},
    {"FILTER", Fn::Filter, 2, 3, RangeMode::All, false},
    {"UNIQUE", Fn::Unique, 1, 3, RangeMode::All, true},
    {"TRANSPOSE", Fn::Transpose, 1, 1, RangeMode::All, true},

    // Currency conversion through the workbook exchange-rate table
    {"CONVERT_FX", Fn::ConvertFx, 3, 4, RangeMode::None, true},
};

const FnSpec* find_function(std::string_view upper_name) {
    for (const auto& f : kFunctions) {
        if (upper_name == f.name) return &f;
    }
    return nullptr;
}

const FnSpec& spec_of(Fn id) {
    for (const auto& f : kFunctions) {
        if (f.id == id) return f;
    }
    return kFunctions[0];
}

// ============================================================================
// Bytecode Compiler Helper
// ============================================================================
std::unique_ptr<AstNode> parse_formula_ast(std::string_view text, std::string& error);

class CompilerCtx {
public:
    CompiledFormula out;
    const NameScope* scope = nullptr;

    // A name visible to the expression being compiled: a LET variable / LAMBDA parameter that
    // holds a value (slot) or stands for an expression (alias: a reference or a LAMBDA, compiled
    // where it is used, in the scope it was written in)
    struct Binding {
        std::string name;
        bool alias = false;
        uint32_t slot = 0;
        const AstNode* node = nullptr;
        int def_scope = -1; // scope the aliased expression sees
        int parent = -1;    // the binding visible before this one
    };
    std::vector<Binding> binds;
    int cur = -1;
    std::vector<std::unique_ptr<AstNode>> owned; // parsed defined-name formulas
    std::map<std::string, const AstNode*> name_cache;
    int expand_depth = 0;

    int find_binding(std::string_view name) const {
        for (int i = cur; i >= 0; i = binds[static_cast<size_t>(i)].parent)
            if (binds[static_cast<size_t>(i)].name == name) return i;
        return -1;
    }
    int push_binding(Binding b) {
        b.parent = cur;
        binds.push_back(std::move(b));
        cur = static_cast<int>(binds.size() - 1);
        return cur;
    }

    const AstNode* defined_name(const std::string& upper) {
        if (auto it = name_cache.find(upper); it != name_cache.end()) return it->second;
        if (!scope || !scope->name_formula) return nullptr;
        auto text = scope->name_formula(upper);
        if (!text) return nullptr;
        out.uses_names = true;
        std::string perr;
        auto ast = parse_formula_ast(*text, perr);
        if (!ast) {
            out.error_msg = "Defined name " + upper + " does not compile: " + perr;
            name_cache[upper] = nullptr;
            return nullptr;
        }
        const AstNode* p = ast.get();
        owned.push_back(std::move(ast));
        name_cache[upper] = p;
        return p;
    }

    static bool is_lambda(const AstNode& n) { return n.kind == AstNode::Kind::Call && n.op == "LAMBDA"; }
    // Bound by reference rather than evaluated: cell/range references keep range semantics in
    // SUM(r) / INDEX(r, 2), and LAMBDA values are functions
    static bool bind_as_alias(const AstNode& n) {
        return n.kind == AstNode::Kind::Range || (n.kind == AstNode::Kind::Cell && n.op != "#") ||
               n.kind == AstNode::Kind::StructRef || n.kind == AstNode::Kind::Name || is_lambda(n);
    }

    std::optional<RangeRefSpec> struct_range(const AstNode& n) {
        out.uses_names = true;
        if (!scope || !scope->column_index) {
            out.error_msg = "Structured reference [" + n.op + "] needs a workbook";
            return std::nullopt;
        }
        const std::string sheet = n.range.sheet.empty() ? scope->host_sheet : n.range.sheet;
        auto col = scope->column_index(sheet, n.op);
        if (!col) {
            out.error_msg = "No column '" + n.op + "' in sheet '" + sheet + "'";
            return std::nullopt;
        }
        return RangeRefSpec{n.range.sheet, CellCoord{0, *col}, CellCoord{kWholeColumnLastRow, *col}};
    }

    // Follows LET aliases and defined names down to the expression they stand for
    const AstNode* resolve(const AstNode& n, int& scope_out) {
        const AstNode* p = &n;
        for (int guard = 0; guard < 64 && p->kind == AstNode::Kind::Name; ++guard) {
            const int saved = cur;
            cur = scope_out;
            const int b = find_binding(p->op);
            cur = saved;
            if (b >= 0) {
                if (!binds[static_cast<size_t>(b)].alias) return p; // a value slot
                scope_out = binds[static_cast<size_t>(b)].def_scope;
                p = binds[static_cast<size_t>(b)].node;
                continue;
            }
            const AstNode* d = defined_name(p->op);
            if (!d) return p;
            scope_out = -1;
            p = d;
        }
        return p;
    }

    // Range argument for a range-taking function parameter, when the argument is a reference
    std::optional<RangeRefSpec> as_range_arg(const AstNode& ch) {
        int sc = cur;
        const AstNode* r = resolve(ch, sc);
        if (r->kind == AstNode::Kind::Range) return r->range;
        if (r->kind == AstNode::Kind::Cell && r->op != "#") return RangeRefSpec{r->cell.sheet, r->cell.coord, r->cell.coord};
        if (r->kind == AstNode::Kind::StructRef && !r->at) return struct_range(*r);
        return std::nullopt;
    }

    // Binds the arguments to the parameters of a LAMBDA and compiles its body inline
    bool emit_invoke(const AstNode& callee, int callee_scope, const std::vector<const AstNode*>& args) {
        int sc = callee_scope;
        const AstNode* lam = resolve(callee, sc);
        if (!lam || !is_lambda(*lam)) {
            if (out.error_msg.empty())
                out.error_msg = callee.kind == AstNode::Kind::Name ? "Unknown function: " + callee.op : "Only a LAMBDA can be called";
            if (callee.kind == AstNode::Kind::Name) out.fail_code = ErrorCode::NameError;
            return false;
        }
        if (lam->children.empty()) {
            out.error_msg = "LAMBDA needs a calculation";
            return false;
        }
        const size_t params = lam->children.size() - 1;
        if (args.size() != params) {
            out.error_msg = "LAMBDA expects " + std::to_string(params) + " argument(s), got " + std::to_string(args.size());
            return false;
        }
        if (++expand_depth > 32) {
            out.error_msg = "LAMBDA calls nest too deeply (recursive LAMBDA is not supported)";
            return false;
        }
        // Arguments are evaluated (or aliased) in the caller's scope, before the body sees them
        std::vector<Binding> bound;
        for (size_t i = 0; i < params; ++i) {
            const AstNode& p = *lam->children[i];
            if (p.kind != AstNode::Kind::Name) {
                out.error_msg = "LAMBDA parameters must be names";
                return false;
            }
            Binding b;
            b.name = p.op;
            const AstNode& a = *args[i];
            if (bind_as_alias(a)) {
                b.alias = true;
                b.node = &a;
                b.def_scope = cur;
            } else {
                if (!emit_node(a)) return false;
                b.slot = out.local_count++;
                out.code.push_back({Opcode::StoreLocal, b.slot, 0});
            }
            bound.push_back(std::move(b));
        }
        const int saved = cur;
        cur = sc;
        for (auto& b : bound) push_binding(std::move(b));
        const bool ok = emit_node(*lam->children.back());
        cur = saved;
        --expand_depth;
        return ok;
    }

    bool emit_node(const AstNode& node) {
        switch (node.kind) {
            case AstNode::Kind::Name: {
                const int b = find_binding(node.op);
                if (b >= 0) {
                    const Binding& bd = binds[static_cast<size_t>(b)];
                    if (!bd.alias) {
                        out.code.push_back({Opcode::LoadLocal, bd.slot, 0});
                        return true;
                    }
                    if (is_lambda(*bd.node)) {
                        out.error_msg = "LAMBDA " + node.op + " must be called with arguments";
                        return false;
                    }
                    if (++expand_depth > 32) {
                        out.error_msg = "Names refer to each other too deeply";
                        return false;
                    }
                    const int saved = cur;
                    cur = bd.def_scope;
                    const bool ok = emit_node(*bd.node);
                    cur = saved;
                    --expand_depth;
                    return ok;
                }
                const AstNode* d = defined_name(node.op);
                if (!d) {
                    if (out.error_msg.empty()) out.error_msg = "Unknown name: " + node.op;
                    out.fail_code = ErrorCode::NameError;
                    return false;
                }
                if (is_lambda(*d)) {
                    out.error_msg = "LAMBDA " + node.op + " must be called with arguments";
                    return false;
                }
                if (++expand_depth > 32) {
                    out.error_msg = "Names refer to each other too deeply";
                    return false;
                }
                const int saved = cur;
                cur = -1; // a defined name does not see the LET variables around its use
                const bool ok = emit_node(*d);
                cur = saved;
                --expand_depth;
                return ok;
            }
            case AstNode::Kind::StructRef: {
                auto rr = struct_range(node);
                if (!rr) return false;
                const uint32_t ridx = add_range_ref(*rr);
                out.code.push_back({node.at ? Opcode::LoadRangeAt : Opcode::LoadRange, ridx, 0});
                return true;
            }
            case AstNode::Kind::Literal: {
                uint32_t idx = add_const(node.lit);
                out.code.push_back({Opcode::PushConst, idx, 0});
                return true;
            }
            case AstNode::Kind::Cell: {
                uint32_t idx = add_cell_ref(node.cell);
                out.code.push_back({node.op == "#" ? Opcode::LoadSpill : Opcode::LoadCell, idx, 0});
                return true;
            }
            case AstNode::Kind::Range: {
                // A range used as a value is a dynamic array (=A1:A5*2 spills five results)
                uint32_t ridx = add_range_ref(node.range);
                out.code.push_back({Opcode::LoadRange, ridx, 0});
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
                else if (node.op == "&") op = Opcode::Concat;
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
                if (node.op == "ANCHORARRAY" && node.children.size() == 1 && node.children[0]->kind == AstNode::Kind::Cell) {
                    node.children[0]->op = "#";
                    return emit_node(*node.children[0]);
                }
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
                    const auto finish = static_cast<uint32_t>(out.code.size());
                    out.code[jmp_false_pos].arg1 = finish;
                    out.code[jmp_end_pos].arg0 = finish + 1;
                    out.code.push_back({Opcode::FinishIf, static_cast<uint32_t>(jmp_end_pos), 0});
                    return true;
                }

                if (node.op == "LET") {
                    const size_t n = node.children.size();
                    if (n < 3 || n % 2 == 0) {
                        out.error_msg = "LET expects name, value pairs and a calculation";
                        return false;
                    }
                    const int saved = cur;
                    for (size_t i = 0; i + 1 < n; i += 2) {
                        const AstNode& nm = *node.children[i];
                        if (nm.kind != AstNode::Kind::Name) {
                            out.error_msg = "LET names must be plain names";
                            cur = saved;
                            return false;
                        }
                        const AstNode& val = *node.children[i + 1];
                        Binding b;
                        b.name = nm.op;
                        if (bind_as_alias(val)) {
                            b.alias = true;
                            b.node = &val;
                            b.def_scope = cur;
                        } else {
                            if (!emit_node(val)) { cur = saved; return false; }
                            b.slot = out.local_count++;
                            out.code.push_back({Opcode::StoreLocal, b.slot, 0});
                        }
                        push_binding(std::move(b));
                    }
                    const bool ok = emit_node(*node.children.back());
                    cur = saved;
                    return ok;
                }
                if (node.op == "LAMBDA") {
                    out.error_msg = "A LAMBDA must be called: =LAMBDA(x, x*2)(5), or define it as a name";
                    return false;
                }
                if (node.op == "#INVOKE") {
                    std::vector<const AstNode*> args;
                    for (size_t i = 1; i < node.children.size(); ++i) args.push_back(node.children[i].get());
                    return emit_invoke(*node.children[0], cur, args);
                }
                if (!find_function(node.op) && node.op != "IF" && node.op != "WASM" && node.op.rfind("WASM.", 0) != 0 &&
                    node.op != "ANCHORARRAY" && (find_binding(node.op) >= 0 || defined_name(node.op))) {
                    // A LET variable or defined name holding a LAMBDA, called like a function
                    AstNode callee;
                    callee.kind = AstNode::Kind::Name;
                    callee.op = node.op;
                    std::vector<const AstNode*> args;
                    for (const auto& ch : node.children) args.push_back(ch.get());
                    return emit_invoke(callee, cur, args);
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

                // Shorthand WASM UDF invocation: =WASM.MY_FUNC(A1, B1) or =WASM.MOD.FUNC(A1, B1)
                if (node.op.size() > 5 && node.op.rfind("WASM.", 0) == 0) {
                    std::string rest = node.op.substr(5);
                    std::string mod_name;
                    std::string fn_name;
                    size_t dot = rest.find('.');
                    if (dot == std::string::npos) {
                        fn_name = rest;
                    } else {
                        mod_name = rest.substr(0, dot);
                        fn_name = rest.substr(dot + 1);
                    }
                    if (fn_name.empty()) {
                        out.error_msg = "Invalid WASM UDF name: " + node.op;
                        return false;
                    }
                    uint32_t midx = add_const(CellValue::from_string(std::move(mod_name)));
                    uint32_t fidx = add_const(CellValue::from_string(std::move(fn_name)));
                    out.code.push_back({Opcode::PushConst, midx, 0});
                    out.code.push_back({Opcode::PushConst, fidx, 0});
                    for (const auto& ch : node.children) {
                        if (!emit_node(*ch)) return false;
                    }
                    out.code.push_back({Opcode::CallWasm, static_cast<uint32_t>(node.children.size() + 2), 0});
                    return true;
                }

                // Columnar SIMD pushdown for the hot single-range aggregate case
                std::optional<AggOp> agg_op;
                if (node.op == "SUM") agg_op = AggOp::Sum;
                else if (node.op == "AVERAGE" || node.op == "AVG") agg_op = AggOp::Avg;
                else if (node.op == "MIN") agg_op = AggOp::Min;
                else if (node.op == "MAX") agg_op = AggOp::Max;
                else if (node.op == "COUNT") agg_op = AggOp::Count;
                // Layout: [LoadRangeAgg] [Jmp end] [general call] end. The VM skips the Jmp and runs
                // the general call when the columnar summary cannot be exact for the range.
                std::optional<size_t> fast_jmp;
                std::optional<RangeRefSpec> agg_range;
                if (agg_op.has_value() && node.children.size() == 1) {
                    if (node.children[0]->kind == AstNode::Kind::Range) agg_range = node.children[0]->range;
                    else if (node.children[0]->kind == AstNode::Kind::Name ||
                             (node.children[0]->kind == AstNode::Kind::StructRef && !node.children[0]->at)) {
                        agg_range = as_range_arg(*node.children[0]);
                        if (!agg_range && !out.error_msg.empty()) return false;
                    }
                }
                if (agg_range) {
                    uint32_t ridx = add_range_ref(*agg_range);
                    out.code.push_back({Opcode::LoadRangeAgg, ridx, static_cast<uint32_t>(*agg_op)});
                    fast_jmp = out.code.size();
                    out.code.push_back({Opcode::Jmp, 0, 0});
                }

                const FnSpec* spec = find_function(node.op);
                if (!spec && fast_jmp) { // alias without a general implementation: fast path only
                    out.code.pop_back();
                    return true;
                }
                if (!spec) {
                    out.error_msg = "Unknown function: " + node.op;
                    out.fail_code = ErrorCode::NameError; // may be a LAMBDA name defined later
                    return false;
                }
                const size_t argc = node.children.size();
                if (argc < spec->min_args || (spec->max_args != kVar && argc > spec->max_args)) {
                    out.error_msg = node.op + " expects " + std::to_string(spec->min_args) +
                                    (spec->max_args == kVar ? "+" : (spec->max_args == spec->min_args ? "" : ".." + std::to_string(spec->max_args))) +
                                    " argument(s), got " + std::to_string(argc);
                    return false;
                }
                if (spec->id == Fn::Today || spec->id == Fn::Now) out.volatile_fn = true;
                if (spec->id == Fn::Subtotal || spec->id == Fn::Aggregate) out.uses_visibility = true;

                FuncCallSite site;
                site.func_id = static_cast<uint32_t>(spec->id);
                for (size_t i = 0; i < argc; ++i) {
                    const AstNode& ch = *node.children[i];
                    std::optional<RangeRefSpec> named;
                    if (accepts_range(spec->ranges, i) &&
                        (ch.kind == AstNode::Kind::Name || (ch.kind == AstNode::Kind::StructRef && !ch.at))) {
                        named = as_range_arg(ch);
                        if (!named && !out.error_msg.empty()) return false;
                    }
                    if (named) {
                        site.arg_sources.push_back(static_cast<int32_t>(add_range_ref(*named)));
                    } else if (accepts_range(spec->ranges, i) && ch.kind == AstNode::Kind::Range) {
                        site.arg_sources.push_back(static_cast<int32_t>(add_range_ref(ch.range)));
                    } else if (accepts_range(spec->ranges, i) && ch.kind == AstNode::Kind::Cell && ch.op != "#") {
                        RangeRefSpec one{ch.cell.sheet, ch.cell.coord, ch.cell.coord};
                        site.arg_sources.push_back(static_cast<int32_t>(add_range_ref(one)));
                    } else {
                        if (!emit_node(ch)) return false;
                        site.arg_sources.push_back(-1);
                    }
                }
                out.call_sites.push_back(std::move(site));
                out.code.push_back({Opcode::CallFuncEx, static_cast<uint32_t>(out.call_sites.size() - 1), static_cast<uint32_t>(argc)});
                if (fast_jmp) out.code[*fast_jmp].arg0 = static_cast<uint32_t>(out.code.size());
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
// VM Arithmetic Helpers with Exact Decimal128, Unit Algebra & Date Math
// ============================================================================
bool is_plain_number(const CellValue& v) {
    return v.is_numeric() && v.unit.is_dimensionless() && v.unit.symbol.empty();
}

CellValue eval_add_sub(const CellValue& a, const CellValue& b, bool is_sub) {
    if (a.is_error()) return a;
    if (b.is_error()) return b;

    // Date arithmetic: date +/- days, date - date = days
    if (a.is_date() || b.is_date()) {
        if (a.is_date() && b.is_date()) {
            if (!is_sub) return CellValue::from_error(ErrorCode::TypeError);
            const IsoDate& x = std::get<IsoDate>(a.data);
            const IsoDate& y = std::get<IsoDate>(b.data);
            if (!x.has_time() && !y.has_time()) return CellValue::from_int(x.to_days() - y.to_days());
            // Date-times subtract to days with the time as a fraction (18:00 - 06:00 = 0.5)
            const int64_t secs = (x.to_days() - y.to_days()) * 86400 + std::max(x.secs, 0) - std::max(y.secs, 0);
            if (secs % 86400 == 0) return CellValue::from_int(secs / 86400);
            return CellValue::from_double(static_cast<double>(secs) / 86400.0);
        }
        const CellValue& dv = a.is_date() ? a : b;
        const CellValue& nv = a.is_date() ? b : a;
        if (is_sub && !a.is_date()) return CellValue::from_error(ErrorCode::TypeError);
        if (!nv.is_empty() && !is_plain_number(nv)) return CellValue::from_error(ErrorCode::TypeError);
        double days = nv.is_empty() ? 0.0 : *nv.as_double();
        const IsoDate& base = std::get<IsoDate>(dv.data);
        if (!std::isfinite(days) || std::abs(days) > 4.0e6) return CellValue::from_error(ErrorCode::Num);
        IsoDate out;
        if (!base.has_time() && days == std::floor(days)) {
            const int64_t delta = static_cast<int64_t>(days);
            out = IsoDate::from_days(base.to_days() + (is_sub ? -delta : delta));
        } else {
            // A fraction of a day adds a time of day: DATE(2026,3,15) + 0.75 = 2026-03-15 18:00
            const int64_t delta_secs = std::llround(days * 86400.0) * (is_sub ? -1 : 1);
            out = IsoDate::from_days_secs(base.to_days(), std::max(base.secs, 0) + delta_secs);
        }
        if (out.year < 1 || out.year > 9999) return CellValue::from_error(ErrorCode::Num);
        return CellValue::from_date(out);
    }

    CellValue lhs = a.is_empty() ? CellValue::from_int(0, b.unit) : a;
    CellValue rhs = b.is_empty() ? CellValue::from_int(0, a.unit) : b;
    if (a.is_empty() && b.is_empty()) return CellValue::from_int(0);
    if (lhs.is_bool()) lhs = CellValue::from_int(std::get<bool>(lhs.data) ? 1 : 0);
    if (rhs.is_bool()) rhs = CellValue::from_int(std::get<bool>(rhs.data) ? 1 : 0);

    if (!lhs.is_numeric() || !rhs.is_numeric()) {
        return CellValue::from_error(ErrorCode::ValueError);
    }

    if (!lhs.unit.is_compatible_for_add(rhs.unit)) {
        return CellValue::from_error(ErrorCode::UnitMismatch);
    }

    double conv = rhs.unit.conversion_factor_to(lhs.unit);
    const bool needs_conv = std::abs(conv - 1.0) > 1e-12;
    const std::optional<Decimal128> dec_factor = needs_conv ? exact_decimal_factor(conv) : std::nullopt;
    // A factor Decimal128 cannot hold exactly (1e-12 for mm^4 -> m^4) falls through to double
    if ((lhs.is_decimal() || rhs.is_decimal()) && (!needs_conv || dec_factor)) {
        auto da = lhs.as_decimal();
        auto db = rhs.as_decimal();
        if (!da || !db) return CellValue::from_error(ErrorCode::ValueError);
        if (needs_conv) {
            try { *db = *db * *dec_factor; } catch (...) { return CellValue::from_error(ErrorCode::Num); }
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
        int64_t r = 0;
        bool overflow = is_sub ? ((vb < 0 && va > INT64_MAX + vb) || (vb > 0 && va < INT64_MIN + vb))
                               : ((vb > 0 && va > INT64_MAX - vb) || (vb < 0 && va < INT64_MIN - vb));
        if (!overflow) {
            r = is_sub ? (va - vb) : (va + vb);
            return CellValue::from_int(r, lhs.unit);
        }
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
    if (lhs.is_bool()) lhs = CellValue::from_int(std::get<bool>(lhs.data) ? 1 : 0);
    if (rhs.is_bool()) rhs = CellValue::from_int(std::get<bool>(rhs.data) ? 1 : 0);

    if (!lhs.is_numeric() || !rhs.is_numeric()) {
        return CellValue::from_error(ErrorCode::ValueError);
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
            Decimal128 raw;
            if (is_div) {
                auto q = da->checked_div(*db);
                if (!q) return CellValue::from_error(ErrorCode::DivZero);
                // Decimal128 keeps 9 fraction digits. A quotient that does not end there (100/3,
                // 0.08/12) would be cut at the 9th digit, so it is computed in double precision
                // like Excel instead; exact quotients (19.99/2) stay Decimal.
                if (!(*q * *db == *da)) {
                    const double qd = *lhs.as_double() / *rhs.as_double() * unit_factor;
                    if (!std::isfinite(qd)) return CellValue::from_error(ErrorCode::Num);
                    return CellValue::from_double(qd, *res_unit);
                }
                raw = *q;
            } else {
                raw = *da * *db;
            }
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
        int64_t va = std::get<int64_t>(lhs.data);
        int64_t vb = std::get<int64_t>(rhs.data);
        if (va == 0 || vb == 0) return CellValue::from_int(0, *res_unit);
        if (std::abs(static_cast<double>(va) * static_cast<double>(vb)) < 9.0e18) {
            return CellValue::from_int(va * vb, *res_unit);
        }
    }

    double va = *lhs.as_double();
    double vb = *rhs.as_double();
    double res = is_div ? (va / vb) : (va * vb);
    res *= unit_factor;
    return CellValue::from_double(res, *res_unit);
}

std::u32string lower_u32(std::string_view s);

// Case-insensitive like Excel: "Ä" = "ä" and "Д" = "д", not only A-Z
int compare_strings_ci(const std::string& a, const std::string& b) {
    auto ascii = [](const std::string& s) {
        return std::all_of(s.begin(), s.end(), [](char c) { return static_cast<unsigned char>(c) < 0x80; });
    };
    if (ascii(a) && ascii(b)) {
        std::string la = ascii_lower(a);
        std::string lb = ascii_lower(b);
        if (la < lb) return -1;
        if (la > lb) return 1;
        return 0;
    }
    const std::u32string la = lower_u32(a), lb = lower_u32(b);
    if (la < lb) return -1;
    if (la > lb) return 1;
    return 0;
}

// Excel ordering across types: numbers (and dates) < text < logical
int type_rank(const CellValue& v) {
    if (v.is_numeric() || v.is_date()) return 0;
    if (v.is_string()) return 1;
    if (v.is_bool()) return 2;
    if (v.is_empty()) return 3;
    return 4;
}

double number_or_serial(const CellValue& v) {
    if (v.is_date()) return std::get<IsoDate>(v.data).to_excel_serial();
    return v.as_double().value_or(0.0);
}

CellValue eval_cmp(const CellValue& a_in, const CellValue& b_in, Opcode op) {
    if (a_in.is_error()) return a_in;
    if (b_in.is_error()) return b_in;

    // Empty cells compare as 0 against numbers, "" against text and FALSE against logicals
    CellValue a = a_in;
    CellValue b = b_in;
    auto fill_empty = [](CellValue& e, const CellValue& other) {
        if (!e.is_empty()) return;
        if (other.is_string()) e = CellValue::from_string("");
        else if (other.is_bool()) e = CellValue::from_bool(false);
        else if (other.is_date()) e = CellValue::from_int(0);
        else e = CellValue::from_int(0, other.unit);
    };
    fill_empty(a, b);
    fill_empty(b, a);

    auto finish = [op](int c) {
        bool r = false;
        switch (op) {
            case Opcode::Eq: r = (c == 0); break;
            case Opcode::Ne: r = (c != 0); break;
            case Opcode::Lt: r = (c < 0); break;
            case Opcode::Le: r = (c <= 0); break;
            case Opcode::GT: r = (c > 0); break;
            case Opcode::Ge: r = (c >= 0); break;
            default: break;
        }
        return CellValue::from_bool(r);
    };

    if (a.is_numeric() && b.is_numeric()) {
        if (!a.unit.is_compatible_for_add(b.unit)) {
            return CellValue::from_error(ErrorCode::UnitMismatch);
        }
        double conv = b.unit.conversion_factor_to(a.unit);
        if (a.is_decimal() || b.is_decimal()) {
            auto da = a.as_decimal();
            auto db = b.as_decimal();
            const bool needs_conv = std::abs(conv - 1.0) > 1e-12;
            const auto f = needs_conv ? exact_decimal_factor(conv) : std::nullopt;
            if (da && db && (!needs_conv || f)) {
                try {
                    if (needs_conv) *db = *db * *f;
                    return finish(*da < *db ? -1 : (*da == *db ? 0 : 1));
                } catch (...) {} // beyond Decimal128: compare as double below
            }
        }
        double va = *a.as_double();
        double vb = *b.as_double() * conv;
        return finish(va < vb ? -1 : (va == vb ? 0 : 1));
    }

    if ((a.is_date() || a.is_numeric()) && (b.is_date() || b.is_numeric())) {
        double va = number_or_serial(a);
        double vb = number_or_serial(b);
        return finish(va < vb ? -1 : (va == vb ? 0 : 1));
    }

    if (a.is_string() && b.is_string()) {
        return finish(compare_strings_ci(std::get<std::string>(a.data), std::get<std::string>(b.data)));
    }

    if (a.is_bool() && b.is_bool()) {
        int va = std::get<bool>(a.data) ? 1 : 0;
        int vb = std::get<bool>(b.data) ? 1 : 0;
        return finish(va - vb);
    }

    return finish(type_rank(a) - type_rank(b));
}

// ============================================================================
// Function-call support: argument views, coercions, criteria & lookups
// ============================================================================
struct FnArg {
    bool is_range = false;
    CellValue value{};
    std::string sheet;
    uint64_t r0 = 0;
    uint64_t r1 = 0;
    uint32_t c0 = 0;
    uint32_t c1 = 0;
    uint64_t scan_r1 = 0;   // r1 clamped to the sheet's used rows (trailing rows are all empty)
    bool scan_none = false; // the whole range lies below the used area
};

class Args {
public:
    Args(std::vector<FnArg>& a, const EvalContext& ctx) : a_(a), ctx_(ctx) {}

    [[nodiscard]] size_t size() const { return a_.size(); }
    [[nodiscard]] bool is_range(size_t i) const { return a_[i].is_range; }
    [[nodiscard]] bool is_arr(size_t i) const { return !a_[i].is_range && a_[i].value.is_array(); }

    [[nodiscard]] uint64_t rows(size_t i) const {
        if (is_arr(i)) return a_[i].value.array().rows;
        return a_[i].is_range ? (a_[i].r1 - a_[i].r0 + 1) : 1;
    }
    [[nodiscard]] uint32_t cols(size_t i) const {
        if (is_arr(i)) return a_[i].value.array().cols;
        return a_[i].is_range ? (a_[i].c1 - a_[i].c0 + 1) : 1;
    }
    // Rows that can contain data (beyond these every cell is empty)
    [[nodiscard]] uint64_t scan_rows(size_t i) const {
        if (is_arr(i)) return a_[i].value.array().rows;
        if (!a_[i].is_range) return 1;
        if (a_[i].scan_none || a_[i].scan_r1 < a_[i].r0) return 0;
        return a_[i].scan_r1 - a_[i].r0 + 1;
    }

    [[nodiscard]] CellValue cell(size_t i, uint64_t r, uint32_t c) const {
        const FnArg& f = a_[i];
        if (is_arr(i)) {
            const ArrayValue& av = f.value.array();
            return (r < av.rows && c < av.cols) ? av.at(static_cast<uint32_t>(r), c) : CellValue::empty();
        }
        if (!f.is_range) return (r == 0 && c == 0) ? f.value : CellValue::empty();
        if (!ctx_.resolve_cell) return CellValue::from_error(ErrorCode::Ref);
        return ctx_.resolve_cell(f.sheet, CellCoord{f.r0 + r, f.c0 + c});
    }

    // Scalar view: a range or array collapses to its top-left element
    [[nodiscard]] CellValue v(size_t i) const {
        return (a_[i].is_range || is_arr(i)) ? cell(i, 0, 0) : a_[i].value;
    }

    [[nodiscard]] const FnArg& raw(size_t i) const { return a_[i]; }

    // Visits each cell (row-major) of a range argument or the single value of a scalar one.
    // Callback returns false to stop early.
    template <class F>
    bool each(size_t i, F&& f) const {
        if (is_arr(i)) {
            for (const auto& cv : a_[i].value.array().cells) {
                if (!f(cv, true)) return false;
            }
            return true;
        }
        if (!a_[i].is_range) return f(a_[i].value, false);
        const uint64_t nr = scan_rows(i);
        const uint32_t nc = cols(i);
        for (uint64_t r = 0; r < nr; ++r) {
            for (uint32_t c = 0; c < nc; ++c) {
                if (!f(cell(i, r, c), true)) return false;
            }
        }
        return true;
    }

private:
    std::vector<FnArg>& a_;
    const EvalContext& ctx_;
};

std::optional<double> parse_number_text(std::string_view raw) {
    std::string s(trim_sv(raw));
    if (s.empty()) return std::nullopt;
    bool percent = false;
    if (s.back() == '%') {
        percent = true;
        s.pop_back();
    }
    std::string clean;
    clean.reserve(s.size());
    for (char ch : s) {
        if (ch == ',') continue;
        clean.push_back(ch);
    }
    if (!clean.empty() && clean.front() == '+') clean.erase(clean.begin());
    if (clean.empty()) return std::nullopt;
    double d = 0.0;
    auto [p, ec] = std::from_chars(clean.data(), clean.data() + clean.size(), d);
    if (ec != std::errc{} || p != clean.data() + clean.size() || !std::isfinite(d)) return std::nullopt;
    return percent ? d / 100.0 : d;
}

// Date text the way Excel's DATEVALUE reads it inside formulas: ISO dates plus "November 2026",
// "Nov 5, 2026", "Thursday, November 5, 2026", "5-Nov-26", "2026/11/5", "2026.11.5", "2026년 11월 5일".
// Formulas only: stored text stays text (cells are never coerced), but YEAR("November 2026")
// is 2026 in Excel, and real workbooks (e.g. EIA's STEO tables) depend on it.
std::optional<IsoDate> parse_date_text(std::string_view raw) {
    if (auto d = IsoDate::parse(raw)) return d;
    std::string s = ascii_lower(trim_sv(raw));
    if (s.empty() || s.size() > 64) return std::nullopt;
    bool separated = false;
    for (const char* kr : {"\xEB\x85\x84", "\xEC\x9B\x94", "\xEC\x9D\xBC"}) { // 년 월 일
        for (size_t p; (p = s.find(kr)) != std::string::npos;) {
            s.replace(p, 3, " ");
            separated = true;
        }
    }
    for (char& c : s) {
        if (c == ',' || c == '-' || c == '/' || c == '.') {
            c = ' ';
            separated = true;
        }
    }
    static constexpr std::array<std::string_view, 12> kMonths{"january", "february", "march", "april", "may", "june",
                                                              "july", "august", "september", "october", "november", "december"};
    static constexpr std::array<std::string_view, 7> kDays{"sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"};
    struct Tok { int month = 0; int num = -1; size_t digits = 0; };
    std::vector<Tok> toks;
    std::istringstream in(s);
    for (std::string w; in >> w;) {
        if (std::all_of(w.begin(), w.end(), [](char c) { return c >= '0' && c <= '9'; })) {
            if (w.size() > 4) return std::nullopt;
            toks.push_back({0, std::stoi(w), w.size()});
            continue;
        }
        bool weekday = false;
        for (auto d : kDays)
            if (w.size() >= 3 && d.starts_with(w)) weekday = true;
        if (weekday) continue;
        int month = 0;
        for (size_t i = 0; i < kMonths.size(); ++i)
            if (w.size() >= 3 && kMonths[i].starts_with(w)) month = static_cast<int>(i + 1);
        if (!month) return std::nullopt;
        toks.push_back({month, -1, 0});
    }
    auto year_of = [](const Tok& t) { return t.digits <= 2 ? (t.num < 30 ? 2000 + t.num : 1900 + t.num) : t.num; };
    int y = 0, m = 0, d = 1;
    const size_t n = toks.size();
    auto num = [&](size_t i) { return toks[i].month == 0; };
    if (n == 2 && !num(0) && num(1) && toks[1].digits == 4) {                 // November 2026
        m = toks[0].month, y = year_of(toks[1]);
    } else if (n == 3 && !num(0) && num(1) && num(2) && toks[1].digits <= 2) { // Nov 5, 2026
        m = toks[0].month, d = toks[1].num, y = year_of(toks[2]);
    } else if (n == 3 && num(0) && !num(1) && num(2) && toks[0].digits <= 2) { // 5-Nov-26
        d = toks[0].num, m = toks[1].month, y = year_of(toks[2]);
    } else if (separated && n >= 2 && n <= 3 && num(0) && num(1) && (n == 2 || num(2)) && toks[0].digits == 4) {
        y = toks[0].num, m = toks[1].num, d = n == 3 ? toks[2].num : 1;     // 2026/11/5, 2026년 11월
    } else {
        return std::nullopt;
    }
    char iso[16];
    if (y < 1 || y > 9999 || m < 1 || m > 12 || d < 1 || d > 31) return std::nullopt;
    std::snprintf(iso, sizeof(iso), "%04d-%02d-%02d", y, m, d);
    return IsoDate::parse(iso); // validates the day of the month
}

// Excel-style numeric coercion of a scalar value
std::optional<double> to_num(const CellValue& v) {
    if (v.is_empty()) return 0.0;
    if (v.is_numeric()) return v.as_double();
    if (v.is_bool()) return std::get<bool>(v.data) ? 1.0 : 0.0;
    if (v.is_date()) return std::get<IsoDate>(v.data).to_excel_serial();
    if (v.is_string()) {
        if (auto d = parse_number_text(std::get<std::string>(v.data))) return d;
        if (auto dt = parse_date_text(std::get<std::string>(v.data))) return dt->to_excel_serial();
    }
    return std::nullopt;
}

std::optional<IsoDate> to_date(const CellValue& v) {
    if (v.is_date()) return std::get<IsoDate>(v.data);
    if (v.is_string()) {
        if (auto d = parse_date_text(std::get<std::string>(v.data))) return d;
        if (auto n = parse_number_text(std::get<std::string>(v.data))) return IsoDate::from_excel_serial(*n);
        return std::nullopt;
    }
    if (v.is_numeric()) return IsoDate::from_excel_serial(*v.as_double());
    return std::nullopt;
}

std::optional<bool> to_bool(const CellValue& v) {
    if (v.is_bool()) return std::get<bool>(v.data);
    if (v.is_empty()) return false;
    if (v.is_numeric()) return *v.as_double() != 0.0;
    if (v.is_string()) {
        std::string u = ascii_upper(trim_sv(std::get<std::string>(v.data)));
        if (u == "TRUE") return true;
        if (u == "FALSE") return false;
    }
    return std::nullopt;
}

std::string to_text(const CellValue& v) {
    return v.to_text_value();
}

CellValue err(ErrorCode e) { return CellValue::from_error(e); }

// Excel ROUND family on the decimal representation (ROUND(2.675, 2) = 2.68, not 2.67)
// mode 0 = half away from zero, 1 = away from zero (ROUNDUP), 2 = toward zero (ROUNDDOWN)
double excel_round(double v, int digits, int mode) {
    if (!std::isfinite(v) || v == 0.0) return v;
    digits = std::clamp(digits, -300, 300);
    char buf[64]{};
    auto [end_ptr, conv_ec] = std::to_chars(buf, buf + sizeof(buf) - 1, std::abs(v), std::chars_format::scientific, 14);
    if (conv_ec != std::errc{}) return v;
    *end_ptr = '\0';
    std::string mant;
    const char* p = buf;
    mant.push_back(*p++);
    if (*p == '.') ++p;
    while (*p && *p != 'e') mant.push_back(*p++);
    int exp10 = (*p == 'e') ? std::atoi(p + 1) : 0;
    const bool neg = v < 0;
    const int keep = exp10 + 1 + digits;
    auto nonzero_from = [&](size_t from) {
        for (size_t k = from; k < mant.size(); ++k) if (mant[k] != '0') return true;
        return false;
    };
    auto build = [&](const std::string& digits_str, int scale) {
        std::string s = digits_str + "e" + std::to_string(scale);
        double out = 0.0;
        std::from_chars(s.data(), s.data() + s.size(), out);
        return neg ? -out : out;
    };
    if (keep <= 0) {
        bool up = false;
        if (mode == 0) up = (keep == 0 && mant[0] >= '5');
        else if (mode == 1) up = nonzero_from(0);
        if (!up) return 0.0;
        return build("1", -digits);
    }
    if (keep >= static_cast<int>(mant.size())) return v;
    std::string kept = mant.substr(0, static_cast<size_t>(keep));
    bool up = false;
    if (mode == 0) up = mant[static_cast<size_t>(keep)] >= '5';
    else if (mode == 1) up = nonzero_from(static_cast<size_t>(keep));
    if (up) {
        int i = keep - 1;
        while (i >= 0) {
            if (kept[static_cast<size_t>(i)] == '9') {
                kept[static_cast<size_t>(i)] = '0';
                --i;
            } else {
                ++kept[static_cast<size_t>(i)];
                break;
            }
        }
        if (i < 0) kept.insert(kept.begin(), '1');
    }
    return build(kept, exp10 + 1 - keep);
}

CellValue rounded_like(const CellValue& src, double r) {
    if (src.is_decimal()) {
        if (auto d = Decimal128::from_double(r)) return CellValue::from_decimal(*d, src.unit);
    }
    if (src.is_int() && std::floor(r) == r && std::abs(r) < 9e18) return CellValue::from_int(static_cast<int64_t>(r), src.unit);
    return CellValue::from_double(r, src.unit);
}

// ---- Wildcards & criteria -------------------------------------------------
// Simple (one-to-one) lowercase mapping for the alphabets with case that appear in business
// data: Latin-1, Latin Extended-A, Greek, Cyrillic and fullwidth Latin. Hangul and CJK have no case.
char32_t lower32(char32_t c) {
    if (c < 0x80) return (c >= U'A' && c <= U'Z') ? c + 32 : c;
    if (c >= 0xC0 && c <= 0xDE && c != 0xD7) return c + 32;           // À..Þ (not ×)
    if (c >= 0x100 && c <= 0x17F) {                                    // Latin Extended-A
        if (c == 0x130) return U'i';                                   // İ
        if (c == 0x178) return 0xFF;                                   // Ÿ
        if (c == 0x138 || c == 0x149 || c == 0x17F) return c;          // ĸ, ŉ, ſ have no pair
        const bool odd_upper = (c >= 0x139 && c <= 0x148) || (c >= 0x179 && c <= 0x17E);
        if (odd_upper) return (c & 1) ? c + 1 : c;
        return (c & 1) ? c : c + 1;
    }
    if (c >= 0x391 && c <= 0x3AB && c != 0x3A2) return c + 32;         // Α..Ϋ
    if (c == 0x386) return 0x3AC;
    if (c >= 0x388 && c <= 0x38A) return c + 37;
    if (c == 0x38C) return 0x3CC;
    if (c == 0x38E || c == 0x38F) return c + 63;
    if (c >= 0x410 && c <= 0x42F) return c + 32;                       // А..Я
    if (c >= 0x400 && c <= 0x40F) return c + 80;                       // Ѐ..Џ
    if (c >= 0xFF21 && c <= 0xFF3A) return c + 32;                     // fullwidth Ａ..Ｚ
    return c;
}

std::u32string lower_u32(std::string_view s) {
    std::u32string u = utf8_to_u32(s);
    for (auto& c : u) c = lower32(c);
    return u;
}

// Excel wildcard match: * any run, ? any single char, ~ escapes the next char
bool wildcard_match(const std::u32string& pat, const std::u32string& txt) {
    size_t p = 0, t = 0, star_p = std::u32string::npos, star_t = 0;
    while (t < txt.size()) {
        if (p < pat.size() && pat[p] == U'~' && p + 1 < pat.size()) {
            if (pat[p + 1] == txt[t]) { p += 2; ++t; continue; }
        } else if (p < pat.size() && pat[p] == U'?') {
            ++p; ++t; continue;
        } else if (p < pat.size() && pat[p] == U'*') {
            star_p = p++;
            star_t = t;
            continue;
        } else if (p < pat.size() && pat[p] == txt[t]) {
            ++p; ++t; continue;
        }
        if (star_p != std::u32string::npos) {
            p = star_p + 1;
            t = ++star_t;
            continue;
        }
        return false;
    }
    while (p < pat.size() && pat[p] == U'*') ++p;
    return p == pat.size();
}

bool has_wildcards(std::string_view s) {
    return s.find_first_of("*?~") != std::string_view::npos;
}

struct Criterion {
    enum class Op { Eq, Ne, Lt, Le, Gt, Ge } op = Op::Eq;
    enum class Kind { Number, Text, Bool, Empty } kind = Kind::Text;
    double num = 0.0;
    bool bval = false;
    std::u32string text; // lowercased
    std::string text_raw;
};

Criterion build_criterion(const CellValue& c) {
    Criterion cr;
    if (c.is_numeric() || c.is_date()) {
        cr.kind = Criterion::Kind::Number;
        cr.num = number_or_serial(c);
        return cr;
    }
    if (c.is_bool()) {
        cr.kind = Criterion::Kind::Bool;
        cr.bval = std::get<bool>(c.data);
        return cr;
    }
    if (c.is_empty()) {
        cr.kind = Criterion::Kind::Empty;
        return cr;
    }
    std::string s = c.to_raw_string();
    std::string_view sv = s;
    if (sv.rfind("<=", 0) == 0) { cr.op = Criterion::Op::Le; sv.remove_prefix(2); }
    else if (sv.rfind(">=", 0) == 0) { cr.op = Criterion::Op::Ge; sv.remove_prefix(2); }
    else if (sv.rfind("<>", 0) == 0) { cr.op = Criterion::Op::Ne; sv.remove_prefix(2); }
    else if (sv.rfind("<", 0) == 0) { cr.op = Criterion::Op::Lt; sv.remove_prefix(1); }
    else if (sv.rfind(">", 0) == 0) { cr.op = Criterion::Op::Gt; sv.remove_prefix(1); }
    else if (sv.rfind("=", 0) == 0) { cr.op = Criterion::Op::Eq; sv.remove_prefix(1); }
    if (sv.empty()) {
        cr.kind = Criterion::Kind::Empty;
        return cr;
    }
    if (auto d = parse_number_text(sv)) {
        cr.kind = Criterion::Kind::Number;
        cr.num = *d;
        return cr;
    }
    if (auto dt = IsoDate::parse(sv)) {
        cr.kind = Criterion::Kind::Number;
        cr.num = dt->to_excel_serial();
        return cr;
    }
    std::string up = ascii_upper(sv);
    if (up == "TRUE" || up == "FALSE") {
        cr.kind = Criterion::Kind::Bool;
        cr.bval = (up == "TRUE");
        return cr;
    }
    cr.kind = Criterion::Kind::Text;
    cr.text_raw = std::string(sv);
    cr.text = lower_u32(sv);
    return cr;
}

bool criterion_matches(const Criterion& cr, const CellValue& v) {
    using Op = Criterion::Op;
    auto cmp_result = [&](int c) {
        switch (cr.op) {
            case Op::Eq: return c == 0;
            case Op::Ne: return c != 0;
            case Op::Lt: return c < 0;
            case Op::Le: return c <= 0;
            case Op::Gt: return c > 0;
            case Op::Ge: return c >= 0;
        }
        return false;
    };
    const bool empty = v.is_empty() || (v.is_string() && std::get<std::string>(v.data).empty());
    switch (cr.kind) {
        case Criterion::Kind::Empty:
            return (cr.op == Op::Ne) ? !empty : empty;
        case Criterion::Kind::Number: {
            if (!(v.is_numeric() || v.is_date())) return cr.op == Op::Ne;
            double x = number_or_serial(v);
            return cmp_result(x < cr.num ? -1 : (x == cr.num ? 0 : 1));
        }
        case Criterion::Kind::Bool: {
            if (!v.is_bool()) return cr.op == Op::Ne;
            return cmp_result(static_cast<int>(std::get<bool>(v.data)) - static_cast<int>(cr.bval));
        }
        case Criterion::Kind::Text: {
            if (!v.is_string()) return cr.op == Op::Ne;
            std::u32string t = lower_u32(std::get<std::string>(v.data));
            if (cr.op == Op::Eq || cr.op == Op::Ne) {
                bool m = wildcard_match(cr.text, t);
                return (cr.op == Op::Eq) ? m : !m;
            }
            int c = (t < cr.text) ? -1 : (t == cr.text ? 0 : 1);
            return cmp_result(c);
        }
    }
    return false;
}

// ---- Lookup comparison ------------------------------------------------------
// Returns <0, 0, >0 when both values are of the same Excel type class; nullopt otherwise.
std::optional<int> lookup_cmp(const CellValue& key, const CellValue& target) {
    int rk = type_rank(key);
    int rt = type_rank(target);
    if (rk != rt || rk >= 3) return std::nullopt;
    if (rk == 0) {
        double a = number_or_serial(key);
        double b = number_or_serial(target);
        return a < b ? -1 : (a == b ? 0 : 1);
    }
    if (rk == 1) return compare_strings_ci(std::get<std::string>(key.data), std::get<std::string>(target.data));
    return static_cast<int>(std::get<bool>(key.data)) - static_cast<int>(std::get<bool>(target.data));
}

bool lookup_equal(const CellValue& key, const CellValue& target, bool allow_wild) {
    if (allow_wild && target.is_string() && key.is_string() && has_wildcards(std::get<std::string>(target.data))) {
        return wildcard_match(lower_u32(std::get<std::string>(target.data)), lower_u32(std::get<std::string>(key.data)));
    }
    auto c = lookup_cmp(key, target);
    return c && *c == 0;
}

// ---- TEXT() formatting ------------------------------------------------------
std::string group_thousands(const std::string& int_part) {
    std::string out;
    int cnt = 0;
    for (auto it = int_part.rbegin(); it != int_part.rend(); ++it) {
        if (cnt == 3) {
            out.push_back(',');
            cnt = 0;
        }
        out.push_back(*it);
        ++cnt;
    }
    std::reverse(out.begin(), out.end());
    return out;
}

bool looks_like_date_format(std::string_view fmt) {
    bool in_quote = false;
    for (size_t i = 0; i < fmt.size(); ++i) {
        char c = fmt[i];
        if (c == '"') { in_quote = !in_quote; continue; }
        if (in_quote) continue;
        if (c == '\\') { ++i; continue; }
        char l = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
        if (l == 'y' || l == 'd' || l == 'a' || l == 'h' || l == 's') return true;
    }
    return false;
}

std::string format_date_pattern(const IsoDate& d, std::string_view fmt, int64_t secs_of_day = 0) {
    static const char* kDayShortEn[] = {"Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"};
    static const char* kDayLongEn[] = {"Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"};
    static const char* kDayKo[] = {"일", "월", "화", "수", "목", "금", "토"};
    static const char* kMonShortEn[] = {"Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"};
    static const char* kMonLongEn[] = {"January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"};
    const int64_t wd = ((d.to_days() + 4) % 7 + 7) % 7; // 0 = Sunday
    std::string out;
    size_t i = 0;
    auto run = [&](char ch) {
        size_t n = 0;
        while (i + n < fmt.size() && std::tolower(static_cast<unsigned char>(fmt[i + n])) == ch) ++n;
        return n;
    };
    auto upper_at = [&](size_t at, std::string_view word) {
        if (at + word.size() > fmt.size()) return false;
        for (size_t k = 0; k < word.size(); ++k)
            if (std::toupper(static_cast<unsigned char>(fmt[at + k])) != word[k]) return false;
        return true;
    };
    const bool twelve_hour = [&] {
        for (size_t k = 0; k < fmt.size(); ++k)
            if (upper_at(k, "AM/PM") || upper_at(k, "A/P")) return true;
        return false;
    }();
    const int64_t hour = secs_of_day / 3600, minute = secs_of_day / 60 % 60, second = secs_of_day % 60;
    // "m" is minutes right after an hour token or right before a seconds token, months otherwise
    auto minutes_here = [&](size_t at, size_t n, bool after_hour) {
        if (after_hour) return true;
        for (size_t k = at + n; k < fmt.size(); ++k) {
            const char l = static_cast<char>(std::tolower(static_cast<unsigned char>(fmt[k])));
            if (l == 's') return true;
            if (std::isalpha(static_cast<unsigned char>(fmt[k]))) return false;
        }
        return false;
    };
    bool last_was_hour = false;
    while (i < fmt.size()) {
        char c = fmt[i];
        char l = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
        if (c == '"') {
            size_t j = fmt.find('"', i + 1);
            if (j == std::string_view::npos) j = fmt.size();
            out.append(fmt.substr(i + 1, j - i - 1));
            i = (j < fmt.size()) ? j + 1 : j;
            continue;
        }
        if (c == '\\' && i + 1 < fmt.size()) {
            out.push_back(fmt[i + 1]);
            i += 2;
            continue;
        }
        char buf[16]{};
        if (upper_at(i, "AM/PM")) {
            out += hour < 12 ? "AM" : "PM";
            i += 5;
            continue;
        }
        if (upper_at(i, "A/P")) {
            out += hour < 12 ? "A" : "P";
            i += 3;
            continue;
        }
        if (l == 'h') {
            size_t n = run('h');
            int64_t hh = hour;
            if (twelve_hour) hh = hh % 12 == 0 ? 12 : hh % 12;
            std::snprintf(buf, sizeof(buf), n == 1 ? "%lld" : "%02lld", static_cast<long long>(hh));
            out += buf;
            i += n;
            last_was_hour = true;
            continue;
        }
        if (l == 's') {
            size_t n = run('s');
            std::snprintf(buf, sizeof(buf), n == 1 ? "%lld" : "%02lld", static_cast<long long>(second));
            out += buf;
            i += n;
            last_was_hour = false;
            continue;
        }
        if (l == 'm' && run('m') <= 2 && minutes_here(i, run('m'), last_was_hour)) {
            size_t n = run('m');
            std::snprintf(buf, sizeof(buf), n == 1 ? "%lld" : "%02lld", static_cast<long long>(minute));
            out += buf;
            i += n;
            last_was_hour = false;
            continue;
        }
        if (std::isalpha(static_cast<unsigned char>(c))) last_was_hour = false;
        if (l == 'y') {
            size_t n = run('y');
            if (n <= 2) std::snprintf(buf, sizeof(buf), "%02d", d.year % 100);
            else std::snprintf(buf, sizeof(buf), "%04d", d.year);
            out += buf;
            i += n;
        } else if (l == 'm') {
            size_t n = run('m');
            if (n == 1) std::snprintf(buf, sizeof(buf), "%u", static_cast<unsigned>(d.month));
            else if (n == 2) std::snprintf(buf, sizeof(buf), "%02u", static_cast<unsigned>(d.month));
            if (n <= 2) out += buf;
            else if (n == 3) out += kMonShortEn[d.month - 1];
            else out += kMonLongEn[d.month - 1];
            i += n;
        } else if (l == 'd') {
            size_t n = run('d');
            if (n == 1) { std::snprintf(buf, sizeof(buf), "%u", static_cast<unsigned>(d.day)); out += buf; }
            else if (n == 2) { std::snprintf(buf, sizeof(buf), "%02u", static_cast<unsigned>(d.day)); out += buf; }
            else if (n == 3) out += kDayShortEn[wd];
            else out += kDayLongEn[wd];
            i += n;
        } else if (l == 'a') {
            size_t n = run('a');
            if (n >= 3) {
                out += kDayKo[wd];
                if (n >= 4) out += "요일";
            } else {
                out.append(n, c);
            }
            i += n;
        } else {
            out.push_back(c);
            ++i;
        }
    }
    return out;
}

// fill_pos (optional) receives the byte offset where a "*x" fill sits in the result, so a
// renderer can pad there the way Excel does for accounting formats ("$" flush left).
std::string format_number_pattern(double v, std::string_view full_fmt, size_t* fill_pos = nullptr) {
    // Choose section: positive;negative;zero
    std::vector<std::string_view> sections;
    {
        bool in_quote = false;
        size_t start = 0;
        for (size_t i = 0; i < full_fmt.size(); ++i) {
            if (full_fmt[i] == '"') in_quote = !in_quote;
            else if (!in_quote && full_fmt[i] == ';') {
                sections.push_back(full_fmt.substr(start, i - start));
                start = i + 1;
            }
        }
        sections.push_back(full_fmt.substr(start));
    }
    std::string_view fmt = sections[0];
    bool explicit_neg = false;
    if (v < 0 && sections.size() >= 2) {
        fmt = sections[1];
        explicit_neg = true;
    } else if (v == 0 && sections.size() >= 3) {
        fmt = sections[2];
    }

    std::string prefix, suffix, pattern;
    bool percent = false;
    bool seen_digits = false;
    std::optional<size_t> fill_prefix_at, fill_suffix_at; // where the fill sits within prefix/suffix
    bool after_digits = false;
    for (size_t i = 0; i < fmt.size(); ++i) {
        char c = fmt[i];
        std::string lit;
        if (c == '"') {
            size_t j = fmt.find('"', i + 1);
            if (j == std::string_view::npos) j = fmt.size();
            lit = std::string(fmt.substr(i + 1, j - i - 1));
            i = j;
        } else if (c == '\\' && i + 1 < fmt.size()) {
            lit = std::string(1, fmt[++i]);
        } else if (c == '0' || c == '#' || c == '?' || ((c == ',' || c == '.') && !after_digits)) {
            if (c == ',' || c == '.' || seen_digits || c == '0' || c == '#' || c == '?') {
                pattern.push_back(c);
                if (c == '0' || c == '#' || c == '?') seen_digits = true;
                continue;
            }
        } else if (c == '%') {
            percent = true;
            lit = "%";
        } else if (c == '_' && i + 1 < fmt.size()) {
            ++i;
            lit = " ";
        } else if (c == '*' && i + 1 < fmt.size()) {
            ++i;
            if (seen_digits) fill_suffix_at = suffix.size();
            else fill_prefix_at = prefix.size();
            continue;
        } else {
            lit = std::string(1, c);
        }
        if (seen_digits) {
            after_digits = true;
            suffix += lit;
        } else {
            prefix += lit;
        }
    }
    if (!seen_digits) {
        // Pure literal section (e.g. "-" for zero)
        if (fill_pos && fill_prefix_at) *fill_pos = *fill_prefix_at;
        else if (fill_pos && fill_suffix_at) *fill_pos = prefix.size() + *fill_suffix_at;
        return prefix + suffix;
    }

    size_t dot = pattern.find('.');
    std::string int_pat = pattern.substr(0, dot);
    std::string frac_pat = (dot == std::string::npos) ? "" : pattern.substr(dot + 1);
    const bool thousands = int_pat.find(',') != std::string::npos;
    int min_int = 0;
    for (char c : int_pat) if (c == '0') ++min_int;
    int decimals = 0, min_frac = 0;
    for (char c : frac_pat) {
        if (c == '0' || c == '#' || c == '?') ++decimals;
        if (c == '0') ++min_frac;
    }

    double x = std::abs(v) * (percent ? 100.0 : 1.0);
    x = excel_round(x, decimals, 0);
    char buf[512]{};
    std::snprintf(buf, sizeof(buf), "%.*f", decimals, x);
    std::string num(buf);
    std::string ip = num, fp;
    if (size_t d = num.find('.'); d != std::string::npos) {
        ip = num.substr(0, d);
        fp = num.substr(d + 1);
    }
    while (static_cast<int>(fp.size()) > min_frac && !fp.empty() && fp.back() == '0') fp.pop_back();
    if (ip == "0" && min_int == 0) ip.clear();
    while (static_cast<int>(ip.size()) < min_int) ip.insert(ip.begin(), '0');
    if (thousands) ip = group_thousands(ip);
    {
        // "?" holds a digit's place with a space when there is no digit (Excel: TEXT(0,"??") = "  ")
        size_t width = 0;
        for (char c : int_pat) if (c == '0' || c == '?') ++width;
        if (ip.size() < width) ip.insert(0, width - ip.size(), ' ');
    }
    std::string out = prefix + ip;
    if (!fp.empty() || min_frac > 0) out += "." + fp;
    const size_t suffix_at = out.size();
    out += suffix;
    const bool sign = v < 0 && !explicit_neg && x != 0.0;
    if (sign) out = "-" + out;
    if (fill_pos) {
        if (fill_prefix_at) *fill_pos = *fill_prefix_at + (sign ? 1 : 0);
        else if (fill_suffix_at) *fill_pos = suffix_at + *fill_suffix_at + (sign ? 1 : 0);
    }
    return out;
}

CellValue fn_text(const CellValue& val, const std::string& fmt) {
    std::string up = ascii_upper(fmt);
    if (up.empty() || up == "GENERAL" || up == "@") return CellValue::from_string(to_text(val));
    if (looks_like_date_format(fmt)) {
        // A number is a serial date: its fraction is the time of day (0.75 = 18:00)
        std::optional<IsoDate> d;
        int64_t secs = 0;
        if (val.is_numeric()) {
            const double s = *val.as_double();
            if (std::isfinite(s) && s >= 0.0 && s < 2958466.0) {
                double day = std::floor(s);
                secs = std::llround((s - day) * 86400.0);
                if (secs >= 86400) {
                    secs -= 86400;
                    day += 1.0;
                }
                d = day >= 1.0 ? IsoDate::from_excel_serial(day) : std::optional<IsoDate>(IsoDate{1899, 12, 31});
            }
        }
        if (!d) {
            d = to_date(val);
            if (d && d->has_time()) secs = d->secs;
        }
        if (!d) return val.is_string() ? CellValue::from_string(std::get<std::string>(val.data)) : err(ErrorCode::ValueError);
        return CellValue::from_string(format_date_pattern(*d, fmt, secs));
    }
    if (val.is_string()) {
        auto n = parse_number_text(std::get<std::string>(val.data));
        if (!n) return CellValue::from_string(std::get<std::string>(val.data));
        return CellValue::from_string(format_number_pattern(*n, fmt));
    }
    auto n = to_num(val);
    if (!n) return err(ErrorCode::ValueError);
    return CellValue::from_string(format_number_pattern(*n, fmt));
}

// ---- Numeric collection helpers --------------------------------------------
// Collects numbers Excel-style: range cells contribute numbers only (text/bool ignored),
// direct scalar arguments are coerced ("5" -> 5, TRUE -> 1). Returns an error if met.
std::optional<CellValue> collect_numbers(const Args& a, size_t from, std::vector<double>& out) {
    std::optional<CellValue> error;
    for (size_t i = from; i < a.size() && !error; ++i) {
        a.each(i, [&](const CellValue& v, bool from_range) {
            if (v.is_error()) { error = v; return false; }
            if (from_range) {
                if (v.is_numeric()) out.push_back(*v.as_double());
                return true;
            }
            if (v.is_empty()) return true;
            auto n = to_num(v);
            if (!n) { error = err(ErrorCode::ValueError); return false; }
            out.push_back(*n);
            return true;
        });
    }
    return error;
}

CellValue aggregate_sum(const Args& a, bool want_average) {
    CellValue acc = CellValue::from_int(0);
    bool first = true;
    uint64_t count = 0;
    std::optional<CellValue> error;
    for (size_t i = 0; i < a.size() && !error; ++i) {
        a.each(i, [&](const CellValue& v, bool from_range) {
            if (v.is_error()) { error = v; return false; }
            CellValue x;
            if (v.is_numeric()) {
                x = v;
            } else if (from_range || v.is_empty()) {
                return true;
            } else {
                auto n = to_num(v);
                if (!n) { error = err(ErrorCode::ValueError); return false; }
                x = CellValue::from_double(*n);
            }
            acc = first ? x : eval_add_sub(acc, x, false);
            first = false;
            ++count;
            if (acc.is_error()) { error = acc; return false; }
            return true;
        });
    }
    if (error) return *error;
    if (!want_average) return acc;
    if (count == 0) return err(ErrorCode::DivZero);
    return eval_mul_div(acc, CellValue::from_int(static_cast<int64_t>(count)), true);
}

CellValue aggregate_minmax(const Args& a, bool want_max) {
    std::optional<CellValue> best;
    std::optional<CellValue> error;
    for (size_t i = 0; i < a.size() && !error; ++i) {
        a.each(i, [&](const CellValue& v, bool from_range) {
            if (v.is_error()) { error = v; return false; }
            CellValue x;
            if (v.is_numeric() || v.is_date()) {
                x = v;
            } else if (from_range || v.is_empty()) {
                return true;
            } else {
                auto n = to_num(v);
                if (!n) { error = err(ErrorCode::ValueError); return false; }
                x = CellValue::from_double(*n);
            }
            if (!best) {
                best = x;
                return true;
            }
            CellValue c = eval_cmp(x, *best, want_max ? Opcode::GT : Opcode::Lt);
            if (c.is_error()) { error = c; return false; }
            if (std::get<bool>(c.data)) best = x;
            return true;
        });
    }
    if (error) return *error;
    return best.value_or(CellValue::from_int(0));
}

// Iterates aligned cells of criteria ranges; calls on_match(row, col) for rows meeting all criteria.
// pairs: list of (range_arg_index, criterion). Returns false on shape mismatch.
template <class F>
bool for_each_match(const Args& a, const std::vector<std::pair<size_t, Criterion>>& pairs, uint64_t rows, uint32_t cols, F&& on_match) {
    for (const auto& [idx, _] : pairs) {
        if (a.rows(idx) != rows || a.cols(idx) != cols) return false;
    }
    // Scan only the area that can hold data, but count empty trailing cells when criteria accept empties
    uint64_t scan = 0;
    for (const auto& [idx, _] : pairs) scan = std::max(scan, a.scan_rows(idx));
    scan = std::min(scan, rows);
    for (uint64_t r = 0; r < scan; ++r) {
        for (uint32_t c = 0; c < cols; ++c) {
            bool ok = true;
            for (const auto& [idx, cr] : pairs) {
                if (!criterion_matches(cr, a.cell(idx, r, c))) { ok = false; break; }
            }
            if (ok) on_match(r, c);
        }
    }
    if (scan < rows) {
        bool empty_ok = true;
        for (const auto& [idx, cr] : pairs) {
            if (!criterion_matches(cr, CellValue::empty())) { empty_ok = false; break; }
        }
        if (empty_ok) {
            for (uint64_t r = scan; r < rows; ++r) {
                for (uint32_t c = 0; c < cols; ++c) on_match(r, c);
                if (r - scan > 2'000'000) break; // whole-column safety cap
            }
        }
    }
    return true;
}

int64_t days_in_month(int32_t y, int32_t m) {
    static constexpr int kDays[12] = {31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31};
    if (m == 2 && ((y % 4 == 0 && y % 100 != 0) || (y % 400 == 0))) return 29;
    return kDays[m - 1];
}

std::optional<IsoDate> add_months(const IsoDate& d, int64_t months) {
    int64_t total = static_cast<int64_t>(d.year) * 12 + (d.month - 1) + months;
    int64_t y = total >= 0 ? total / 12 : -((11 - total) / 12);
    int64_t m = total - y * 12 + 1;
    if (y < 1 || y > 9999) return std::nullopt;
    int64_t day = std::min<int64_t>(d.day, days_in_month(static_cast<int32_t>(y), static_cast<int32_t>(m)));
    return IsoDate{static_cast<int32_t>(y), static_cast<uint8_t>(m), static_cast<uint8_t>(day)};
}

IsoDate today_local() {
    std::time_t t = std::time(nullptr);
    std::tm tm{};
#ifdef _WIN32
    localtime_s(&tm, &t);
#else
    localtime_r(&t, &tm);
#endif
    return IsoDate{tm.tm_year + 1900, static_cast<uint8_t>(tm.tm_mon + 1), static_cast<uint8_t>(tm.tm_mday)};
}

CellValue int_arg(const Args& a, size_t i, int64_t& out) {
    auto n = to_num(a.v(i));
    if (!n) return err(ErrorCode::ValueError);
    out = static_cast<int64_t>(std::trunc(*n));
    return CellValue::empty();
}

// Generic 1-D lookup over a range argument: returns 0-based index or nullopt
std::optional<uint64_t> lookup_index(const Args& a, size_t idx, const CellValue& target, int match_mode, bool reverse, bool allow_wild) {
    const bool vertical = a.cols(idx) == 1;
    const uint64_t len = vertical ? a.rows(idx) : a.cols(idx);
    const uint64_t scan_len = vertical ? std::min(len, a.scan_rows(idx)) : len;
    auto at = [&](uint64_t k) { return vertical ? a.cell(idx, k, 0) : a.cell(idx, 0, static_cast<uint32_t>(k)); };
    std::optional<uint64_t> best;
    CellValue best_v;
    for (uint64_t step = 0; step < scan_len; ++step) {
        uint64_t k = reverse ? (scan_len - 1 - step) : step;
        CellValue key = at(k);
        if (match_mode == 0 || match_mode == 2) {
            if (lookup_equal(key, target, allow_wild || match_mode == 2)) return k;
            continue;
        }
        auto c = lookup_cmp(key, target);
        if (!c) continue;
        if (*c == 0) return k;
        if (match_mode == -1 && *c < 0) {
            if (!best || lookup_cmp(key, best_v).value_or(0) > 0) { best = k; best_v = key; }
        } else if (match_mode == 1 && *c > 0) {
            if (!best || lookup_cmp(key, best_v).value_or(0) < 0) { best = k; best_v = key; }
        }
    }
    return best;
}

std::optional<uint64_t> sorted_lookup(const Args& a, size_t idx, const CellValue& target, bool vertical, uint32_t fixed, bool descending) {
    const uint64_t len = vertical ? a.rows(idx) : a.cols(idx);
    const uint64_t scan_len = vertical ? std::min(len, a.scan_rows(idx)) : len;
    std::optional<uint64_t> best;
    for (uint64_t k = 0; k < scan_len; ++k) {
        CellValue key = vertical ? a.cell(idx, k, fixed) : a.cell(idx, fixed, static_cast<uint32_t>(k));
        auto c = lookup_cmp(key, target);
        if (!c) continue;
        if (!descending) {
            if (*c <= 0) best = k;
            else break;
        } else {
            if (*c >= 0) best = k;
            else break;
        }
    }
    return best;
}

// ---- Dynamic-array helpers ----------------------------------------------------
using Grid = std::vector<std::vector<CellValue>>;

Grid grid_of(const Args& a, size_t i) {
    const uint64_t nr = std::min<uint64_t>(a.rows(i), a.scan_rows(i));
    const uint32_t nc = a.cols(i);
    Grid g(static_cast<size_t>(nr), std::vector<CellValue>(nc));
    for (uint64_t r = 0; r < nr; ++r) {
        for (uint32_t c = 0; c < nc; ++c) g[static_cast<size_t>(r)][c] = a.cell(i, r, c);
    }
    return g;
}

CellValue array_of(Grid g) {
    if (g.empty() || g[0].empty()) return err(ErrorCode::ValueError);
    const uint32_t nr = static_cast<uint32_t>(g.size());
    const uint32_t nc = static_cast<uint32_t>(g[0].size());
    std::vector<CellValue> cells;
    cells.reserve(static_cast<size_t>(nr) * nc);
    for (auto& row : g) {
        for (uint32_t c = 0; c < nc; ++c) cells.push_back(c < row.size() ? std::move(row[c]) : CellValue::empty());
    }
    return CellValue::from_array(ArrayValue::make(nr, nc, std::move(cells)));
}

// Total order used by SORT/SORTBY: numbers < text < logical < errors < blanks
int sort_compare(const CellValue& a, const CellValue& b) {
    const int ra = a.is_empty() ? 5 : type_rank(a);
    const int rb = b.is_empty() ? 5 : type_rank(b);
    if (ra != rb) return ra < rb ? -1 : 1;
    auto c = lookup_cmp(a, b);
    return c.value_or(0);
}

bool same_value(const CellValue& a, const CellValue& b) {
    if (a.is_empty() && b.is_empty()) return true;
    auto c = lookup_cmp(a, b);
    return c && *c == 0;
}

Grid transpose_grid(const Grid& g) {
    if (g.empty()) return g;
    Grid t(g[0].size(), std::vector<CellValue>(g.size()));
    for (size_t r = 0; r < g.size(); ++r) {
        for (size_t c = 0; c < g[r].size(); ++c) t[c][r] = g[r][c];
    }
    return t;
}

IsoDate now_local() {
    std::time_t t = std::time(nullptr);
    std::tm tm{};
#ifdef _WIN32
    localtime_s(&tm, &t);
#else
    localtime_r(&t, &tm);
#endif
    return IsoDate{tm.tm_year + 1900, static_cast<uint8_t>(tm.tm_mon + 1), static_cast<uint8_t>(tm.tm_mday),
                   tm.tm_hour * 3600 + tm.tm_min * 60 + tm.tm_sec};
}

// "18:30", "18:30:05", "6:30 PM" -> seconds of the day
std::optional<int64_t> parse_time_text(std::string_view raw) {
    std::string s(trim_sv(raw));
    bool pm = false, am = false;
    std::string up = ascii_upper(s);
    if (up.size() > 2 && (up.ends_with("PM") || up.ends_with("AM"))) {
        pm = up.ends_with("PM");
        am = !pm;
        s = std::string(trim_sv(std::string_view(s).substr(0, s.size() - 2)));
    }
    int64_t parts[3]{0, 0, 0};
    int count = 0;
    size_t i = 0;
    while (i <= s.size() && count < 3) {
        size_t j = s.find(':', i);
        if (j == std::string::npos) j = s.size();
        std::string_view piece = std::string_view(s).substr(i, j - i);
        if (piece.empty() || piece.size() > 2) return std::nullopt;
        int64_t v = 0;
        for (char c : piece) {
            if (c < '0' || c > '9') return std::nullopt;
            v = v * 10 + (c - '0');
        }
        parts[count++] = v;
        if (j == s.size()) break;
        i = j + 1;
    }
    if (count < 2 || i > s.size()) return std::nullopt;
    int64_t h = parts[0];
    if (am || pm) {
        if (h < 1 || h > 12) return std::nullopt;
        h = h % 12 + (pm ? 12 : 0);
    }
    if (h > 23 || parts[1] > 59 || parts[2] > 59) return std::nullopt;
    return h * 3600 + parts[1] * 60 + parts[2];
}

// Seconds of the day of a date-time, a day fraction (0.75) or a time text
std::optional<int64_t> to_time_secs(const CellValue& v) {
    if (v.is_date()) return std::max(std::get<IsoDate>(v.data).secs, 0);
    if (v.is_string()) {
        if (auto t = parse_time_text(std::get<std::string>(v.data))) return t;
        if (auto d = IsoDate::parse(std::get<std::string>(v.data))) return std::max(d->secs, 0);
    }
    if (auto n = to_num(v)) {
        if (*n < 0 || !std::isfinite(*n)) return std::nullopt;
        int64_t secs = std::llround((*n - std::floor(*n)) * 86400.0);
        return secs >= 86400 ? secs - 86400 : secs;
    }
    return std::nullopt;
}

bool is_weekend(const IsoDate& d) {
    const int64_t wd = ((d.to_days() + 4) % 7 + 7) % 7; // 0 = Sunday
    return wd == 0 || wd == 6;
}

// Numbers of one argument, cell by cell (text and blanks in ranges are skipped)
std::vector<double> numbers_of(const Args& a, size_t i, std::optional<CellValue>& error) {
    std::vector<double> out;
    a.each(i, [&](const CellValue& v, bool from_range) {
        if (v.is_error()) { error = v; return false; }
        if (v.is_numeric() || v.is_date()) { out.push_back(*to_num(v)); return true; }
        if (from_range || v.is_empty()) return true;
        if (auto n = to_num(v)) { out.push_back(*n); return true; }
        error = err(ErrorCode::ValueError);
        return false;
    });
    return out;
}

double percentile_of(std::vector<double> v, double k, bool exclusive, bool& ok) {
    ok = false;
    if (v.empty() || !(k >= 0.0 && k <= 1.0)) return 0.0;
    std::sort(v.begin(), v.end());
    const double n = static_cast<double>(v.size());
    double pos = 0.0;
    if (exclusive) {
        pos = k * (n + 1.0) - 1.0;
        if (pos < 0.0 || pos > n - 1.0) return 0.0;
    } else {
        pos = k * (n - 1.0);
    }
    const size_t lo = static_cast<size_t>(std::floor(pos));
    const size_t hi = std::min(lo + 1, v.size() - 1);
    ok = true;
    return v[lo] + (pos - std::floor(pos)) * (v[hi] - v[lo]);
}

std::optional<double> mode_of(std::vector<double> v) {
    if (v.empty()) return std::nullopt;
    // Excel: the value that repeats most, the first such value in the data when tied
    std::map<double, size_t> counts;
    for (double x : v) ++counts[x];
    size_t best = 1;
    std::optional<double> out;
    for (double x : v) {
        const size_t c = counts[x];
        if (c > best) {
            best = c;
            out = x;
        }
    }
    return out;
}

// Future value factor helpers for the annuity functions
double fv_of(double rate, double nper, double pmt, double pv, double type) {
    if (rate == 0.0) return -(pv + pmt * nper);
    const double g = std::pow(1.0 + rate, nper);
    return -(pv * g + pmt * (1.0 + rate * type) * (g - 1.0) / rate);
}
double pmt_of(double rate, double nper, double pv, double fv, double type) {
    if (rate == 0.0) return -(pv + fv) / nper;
    const double g = std::pow(1.0 + rate, nper);
    return -(rate * (fv + pv * g)) / ((1.0 + rate * type) * (g - 1.0));
}

CellValue finite_or_num(double v) {
    return std::isfinite(v) ? CellValue::from_double(v) : CellValue::from_error(ErrorCode::Num);
}

// Newton's method with a bisection fallback for IRR / XIRR / RATE
std::optional<double> solve_rate(const std::function<double(double)>& f, double guess) {
    double r = guess;
    for (int it = 0; it < 100; ++it) {
        const double y = f(r);
        if (!std::isfinite(y)) break;
        if (std::abs(y) < 1e-10) return r;
        const double h = std::max(1e-7, std::abs(r) * 1e-7);
        const double d = (f(r + h) - f(r - h)) / (2.0 * h);
        if (!std::isfinite(d) || d == 0.0) break;
        double next = r - y / d;
        if (next <= -0.999999999) next = (r - 0.999999999) / 2.0;
        if (std::abs(next - r) < 1e-12) return next;
        r = next;
    }
    // Bisection over (-0.99, 10) when Newton does not settle
    double lo = -0.99, hi = 10.0;
    double flo = f(lo), fhi = f(hi);
    if (!std::isfinite(flo) || !std::isfinite(fhi) || (flo > 0) == (fhi > 0)) return std::nullopt;
    for (int it = 0; it < 300; ++it) {
        const double mid = (lo + hi) / 2.0;
        const double fm = f(mid);
        if (std::abs(fm) < 1e-10 || hi - lo < 1e-14) return mid;
        if ((fm > 0) == (flo > 0)) { lo = mid; flo = fm; }
        else hi = mid;
    }
    return (lo + hi) / 2.0;
}

CellValue invoke_builtin(Fn id, Args& a, const EvalContext& ctx);

// SUBTOTAL(function, ref...) and AGGREGATE(function, options, ref..., [k]): totals that skip rows a
// filter hides (and, when asked, rows hidden by hand), nested SUBTOTAL/AGGREGATE cells and errors
CellValue filtered_total(Fn id, Args& a, const EvalContext& ctx) {
    int64_t fn = 0;
    if (auto e = int_arg(a, 0, fn); e.is_error()) return e;
    bool skip_manual = false, skip_nested = true, skip_errors = false;
    size_t first_ref = 1;
    std::optional<CellValue> k_arg;
    if (id == Fn::Subtotal) {
        if (fn > 100) {
            skip_manual = true;
            fn -= 100;
        }
        if (fn < 1 || fn > 11) return err(ErrorCode::ValueError);
    } else {
        int64_t opt = 0;
        if (!a.v(1).is_empty())
            if (auto e = int_arg(a, 1, opt); e.is_error()) return e;
        if (fn < 1 || fn > 19 || opt < 0 || opt > 7) return err(ErrorCode::ValueError);
        skip_nested = opt <= 3;
        skip_manual = opt == 1 || opt == 3 || opt == 5 || opt == 7;
        skip_errors = opt == 2 || opt == 3 || opt == 6 || opt == 7;
        first_ref = 2;
        if (fn >= 14) {
            if (a.size() < 4) return err(ErrorCode::ValueError);
            k_arg = a.v(3);
        }
    }
    const size_t last_ref = (id == Fn::Aggregate && fn >= 14) ? 3 : a.size();

    std::vector<CellValue> kept;
    for (size_t i = first_ref; i < last_ref; ++i) {
        const FnArg& f = a.raw(i);
        if (!f.is_range) {
            const CellValue& v = f.value;
            if (v.is_array()) {
                for (const auto& cv : v.array().cells) kept.push_back(cv);
            } else {
                kept.push_back(v);
            }
            continue;
        }
        const std::string& sheet = f.sheet.empty() ? ctx.current_sheet : f.sheet;
        const uint64_t nr = a.scan_rows(i);
        for (uint64_t r = 0; r < nr; ++r) {
            const uint64_t row = f.r0 + r;
            if (ctx.row_visibility) {
                const int vis = ctx.row_visibility(sheet, row);
                if (vis == 1 || (vis == 2 && skip_manual)) continue;
            }
            for (uint32_t c = f.c0; c <= f.c1; ++c) {
                if (skip_nested && ctx.is_subtotal_cell && ctx.is_subtotal_cell(sheet, CellCoord{row, c})) continue;
                kept.push_back(a.cell(i, r, c - f.c0));
            }
        }
    }
    std::vector<CellValue> clean;
    clean.reserve(kept.size());
    for (auto& v : kept) {
        if (v.is_error()) {
            if (skip_errors) continue;
            return v;
        }
        clean.push_back(std::move(v));
    }

    static const Fn kMap[] = {Fn::Average, Fn::Count, Fn::CountA, Fn::Max, Fn::Min, Fn::Product, Fn::StdevS,
                              Fn::StdevP, Fn::Sum, Fn::VarS, Fn::VarP, Fn::Median, Fn::ModeSngl, Fn::Large,
                              Fn::Small, Fn::PercentileInc, Fn::QuartileInc, Fn::PercentileExc, Fn::QuartileExc};
    const Fn target = kMap[fn - 1];
    std::vector<FnArg> args(1);
    const uint32_t rows = static_cast<uint32_t>(std::max<size_t>(clean.size(), 1));
    if (clean.empty()) clean.push_back(CellValue::empty());
    args[0].value = CellValue::from_array(ArrayValue::make(rows, 1, std::move(clean)));
    if (k_arg) {
        FnArg k;
        k.value = *k_arg;
        args.push_back(std::move(k));
    }
    Args inner(args, ctx);
    return invoke_builtin(target, inner, ctx);
}

CellValue invoke_builtin(Fn id, Args& a, const EvalContext& ctx) {
    const size_t n = a.size();
    switch (id) {
        // ---------------- Dynamic arrays ----------------
        case Fn::Sequence: {
            int64_t rows = 1, cols = 1;
            if (auto e = int_arg(a, 0, rows); e.is_error()) return e;
            if (n >= 2 && !a.v(1).is_empty()) { if (auto e = int_arg(a, 1, cols); e.is_error()) return e; }
            double start = 1.0, step = 1.0;
            if (n >= 3 && !a.v(2).is_empty()) { auto d = to_num(a.v(2)); if (!d) return err(ErrorCode::ValueError); start = *d; }
            if (n >= 4 && !a.v(3).is_empty()) { auto d = to_num(a.v(3)); if (!d) return err(ErrorCode::ValueError); step = *d; }
            if (rows < 1 || cols < 1) return err(ErrorCode::ValueError);
            if (rows * cols > 1'000'000) return err(ErrorCode::Num);
            Grid g(static_cast<size_t>(rows), std::vector<CellValue>(static_cast<size_t>(cols)));
            for (int64_t r = 0; r < rows; ++r) {
                for (int64_t c = 0; c < cols; ++c) {
                    double v = start + step * static_cast<double>(r * cols + c);
                    g[static_cast<size_t>(r)][static_cast<size_t>(c)] =
                        (std::floor(v) == v && std::abs(v) < 9e15) ? CellValue::from_int(static_cast<int64_t>(v)) : CellValue::from_double(v);
                }
            }
            return array_of(std::move(g));
        }
        case Fn::Transpose: return array_of(transpose_grid(grid_of(a, 0)));
        case Fn::Sort: {
            Grid g = grid_of(a, 0);
            int64_t idx = 1, order = 1;
            bool by_col = false;
            if (n >= 2 && !a.v(1).is_empty()) { if (auto e = int_arg(a, 1, idx); e.is_error()) return e; }
            if (n >= 3 && !a.v(2).is_empty()) { if (auto e = int_arg(a, 2, order); e.is_error()) return e; }
            if (n >= 4 && !a.v(3).is_empty()) { auto b = to_bool(a.v(3)); if (!b) return err(ErrorCode::ValueError); by_col = *b; }
            if (order != 1 && order != -1) return err(ErrorCode::ValueError);
            if (by_col) g = transpose_grid(g);
            if (g.empty()) return err(ErrorCode::ValueError);
            if (idx < 1 || static_cast<size_t>(idx) > g[0].size()) return err(ErrorCode::ValueError);
            const size_t k = static_cast<size_t>(idx - 1);
            std::stable_sort(g.begin(), g.end(), [&](const auto& x, const auto& y) {
                int c = sort_compare(x[k], y[k]);
                if (x[k].is_empty() || y[k].is_empty()) return c < 0; // blanks last either way
                return order == 1 ? c < 0 : c > 0;
            });
            if (by_col) g = transpose_grid(g);
            return array_of(std::move(g));
        }
        case Fn::SortBy: {
            Grid g = grid_of(a, 0);
            // pairs: by_array, [order], by_array, [order] ...
            std::vector<std::pair<Grid, int>> keys;
            for (size_t i = 1; i < n; i += 2) {
                Grid kg = grid_of(a, i);
                int64_t order = 1;
                if (i + 1 < n && !a.v(i + 1).is_empty()) { if (auto e = int_arg(a, i + 1, order); e.is_error()) return e; }
                if (kg.size() != g.size()) return err(ErrorCode::ValueError);
                keys.emplace_back(std::move(kg), static_cast<int>(order));
            }
            std::vector<size_t> perm(g.size());
            for (size_t i = 0; i < perm.size(); ++i) perm[i] = i;
            std::stable_sort(perm.begin(), perm.end(), [&](size_t x, size_t y) {
                for (const auto& [kg, order] : keys) {
                    int c = sort_compare(kg[x][0], kg[y][0]);
                    if (c != 0) return order >= 0 ? c < 0 : c > 0;
                }
                return false;
            });
            Grid out;
            out.reserve(g.size());
            for (size_t i : perm) out.push_back(g[i]);
            return array_of(std::move(out));
        }
        case Fn::Filter: {
            Grid g = grid_of(a, 0);
            for (const auto& row : g) for (const auto& cv : row) if (cv.is_error()) return cv;
            Grid inc = grid_of(a, 1);
            const bool by_rows = !inc.empty() && inc.size() == g.size() && inc[0].size() == 1;
            const bool by_cols = !by_rows && inc.size() == 1 && !g.empty() && inc[0].size() == g[0].size();
            if (!by_rows && !by_cols) return err(ErrorCode::ValueError);
            Grid out;
            if (by_rows) {
                for (size_t r = 0; r < g.size(); ++r) {
                    const CellValue& f = inc[r][0];
                    if (f.is_error()) return f;
                    auto b = to_bool(f);
                    if (!b) return err(ErrorCode::ValueError);
                    if (*b) out.push_back(g[r]);
                }
            } else {
                out.assign(g.size(), {});
                for (size_t c = 0; c < g[0].size(); ++c) {
                    auto b = to_bool(inc[0][c]);
                    if (!b) return err(ErrorCode::ValueError);
                    if (*b) for (size_t r = 0; r < g.size(); ++r) out[r].push_back(g[r][c]);
                }
                if (!out.empty() && out[0].empty()) out.clear();
            }
            if (out.empty()) return n >= 3 ? a.v(2) : err(ErrorCode::NA);
            return array_of(std::move(out));
        }
        case Fn::Unique: {
            Grid g = grid_of(a, 0);
            bool by_col = false, exactly_once = false;
            if (n >= 2 && !a.v(1).is_empty()) { auto b = to_bool(a.v(1)); if (!b) return err(ErrorCode::ValueError); by_col = *b; }
            if (n >= 3 && !a.v(2).is_empty()) { auto b = to_bool(a.v(2)); if (!b) return err(ErrorCode::ValueError); exactly_once = *b; }
            if (by_col) g = transpose_grid(g);
            auto row_eq = [](const std::vector<CellValue>& x, const std::vector<CellValue>& y) {
                for (size_t c = 0; c < x.size(); ++c) if (!same_value(x[c], y[c])) return false;
                return true;
            };
            Grid out;
            std::vector<int> counts;
            for (auto& row : g) {
                bool found = false;
                for (size_t k = 0; k < out.size(); ++k) {
                    if (row_eq(out[k], row)) { ++counts[k]; found = true; break; }
                }
                if (!found) { out.push_back(row); counts.push_back(1); }
            }
            if (exactly_once) {
                Grid once;
                for (size_t k = 0; k < out.size(); ++k) if (counts[k] == 1) once.push_back(out[k]);
                out = std::move(once);
            }
            if (out.empty()) return err(ErrorCode::NA);
            if (by_col) out = transpose_grid(out);
            return array_of(std::move(out));
        }

        // ---------------- Aggregates ----------------
        case Fn::Sum: return aggregate_sum(a, false);
        case Fn::Average: return aggregate_sum(a, true);
        case Fn::Min: return aggregate_minmax(a, false);
        case Fn::Max: return aggregate_minmax(a, true);
        case Fn::Count: {
            int64_t cnt = 0;
            for (size_t i = 0; i < n; ++i) {
                a.each(i, [&](const CellValue& v, bool from_range) {
                    if (v.is_numeric() || v.is_date()) ++cnt;
                    else if (!from_range && (v.is_bool() || (v.is_string() && parse_number_text(std::get<std::string>(v.data))))) ++cnt;
                    return true;
                });
            }
            return CellValue::from_int(cnt);
        }
        case Fn::CountA: {
            int64_t cnt = 0;
            for (size_t i = 0; i < n; ++i) {
                a.each(i, [&](const CellValue& v, bool) {
                    if (!v.is_empty()) ++cnt;
                    return true;
                });
            }
            return CellValue::from_int(cnt);
        }
        case Fn::CountBlank: {
            uint64_t total = a.rows(0) * a.cols(0);
            uint64_t filled = 0;
            a.each(0, [&](const CellValue& v, bool) {
                if (!(v.is_empty() || (v.is_string() && std::get<std::string>(v.data).empty()))) ++filled;
                return true;
            });
            return CellValue::from_int(static_cast<int64_t>(total - filled));
        }
        case Fn::Product: {
            CellValue acc = CellValue::from_int(1);
            std::optional<CellValue> error;
            for (size_t i = 0; i < n && !error; ++i) {
                a.each(i, [&](const CellValue& v, bool from_range) {
                    if (v.is_error()) { error = v; return false; }
                    CellValue x;
                    if (v.is_numeric()) x = v;
                    else if (from_range || v.is_empty()) return true;
                    else {
                        auto num = to_num(v);
                        if (!num) { error = err(ErrorCode::ValueError); return false; }
                        x = CellValue::from_double(*num);
                    }
                    acc = eval_mul_div(acc, x, false);
                    if (acc.is_error()) { error = acc; return false; }
                    return true;
                });
            }
            return error ? *error : acc;
        }
        case Fn::Median:
        case Fn::StdevS:
        case Fn::StdevP:
        case Fn::VarS:
        case Fn::VarP: {
            std::vector<double> xs;
            if (auto e = collect_numbers(a, 0, xs)) return *e;
            if (id == Fn::Median) {
                if (xs.empty()) return err(ErrorCode::Num);
                std::sort(xs.begin(), xs.end());
                size_t m = xs.size() / 2;
                return CellValue::from_double((xs.size() % 2) ? xs[m] : (xs[m - 1] + xs[m]) / 2.0);
            }
            const bool sample = (id == Fn::StdevS || id == Fn::VarS);
            if (xs.size() < (sample ? 2u : 1u)) return err(ErrorCode::DivZero);
            double mean = 0.0;
            for (double x : xs) mean += x;
            mean /= static_cast<double>(xs.size());
            double ss = 0.0;
            for (double x : xs) ss += (x - mean) * (x - mean);
            double var = ss / static_cast<double>(xs.size() - (sample ? 1 : 0));
            return CellValue::from_double((id == Fn::StdevS || id == Fn::StdevP) ? std::sqrt(var) : var);
        }
        case Fn::Large:
        case Fn::Small: {
            std::vector<double> xs;
            a.each(0, [&](const CellValue& v, bool) {
                if (v.is_numeric()) xs.push_back(*v.as_double());
                return true;
            });
            auto k = to_num(a.v(1));
            if (!k) return err(ErrorCode::ValueError);
            int64_t ki = static_cast<int64_t>(std::ceil(*k));
            if (ki < 1 || ki > static_cast<int64_t>(xs.size())) return err(ErrorCode::Num);
            std::sort(xs.begin(), xs.end());
            size_t pos = (id == Fn::Small) ? static_cast<size_t>(ki - 1) : xs.size() - static_cast<size_t>(ki);
            return CellValue::from_double(xs[pos]);
        }
        case Fn::SumProduct: {
            const uint64_t rows = a.rows(0);
            const uint32_t cols = a.cols(0);
            for (size_t i = 1; i < n; ++i) {
                if (a.rows(i) != rows || a.cols(i) != cols) return err(ErrorCode::ValueError);
            }
            uint64_t scan = 0;
            for (size_t i = 0; i < n; ++i) scan = std::max(scan, a.scan_rows(i));
            scan = std::min(scan, rows);
            double total = 0.0;
            for (uint64_t r = 0; r < scan; ++r) {
                for (uint32_t c = 0; c < cols; ++c) {
                    double prod = 1.0;
                    for (size_t i = 0; i < n; ++i) {
                        CellValue v = a.cell(i, r, c);
                        if (v.is_error()) return v;
                        prod *= v.is_numeric() ? *v.as_double() : 0.0;
                    }
                    total += prod;
                }
            }
            return CellValue::from_double(total);
        }

        // ---------------- Math ----------------
        case Fn::Abs: {
            CellValue x = a.v(0);
            if (x.is_decimal()) return CellValue::from_decimal(std::get<Decimal128>(x.data).abs(), x.unit);
            if (x.is_int()) return CellValue::from_int(std::abs(std::get<int64_t>(x.data)), x.unit);
            auto d = to_num(x);
            if (!d) return err(ErrorCode::ValueError);
            return CellValue::from_double(std::abs(*d), x.unit);
        }
        case Fn::Round:
        case Fn::RoundUp:
        case Fn::RoundDown:
        case Fn::Trunc: {
            CellValue x = a.v(0);
            auto d = to_num(x);
            if (!d) return err(ErrorCode::ValueError);
            int64_t digits = 0;
            if (n >= 2) {
                if (auto e = int_arg(a, 1, digits); e.is_error()) return e;
            }
            int mode = (id == Fn::Round) ? 0 : (id == Fn::RoundUp ? 1 : 2);
            double r = excel_round(*d, static_cast<int>(digits), mode);
            return rounded_like(x.is_numeric() ? x : CellValue::from_double(*d), r);
        }
        case Fn::Int: {
            CellValue x = a.v(0);
            auto d = to_num(x);
            if (!d) return err(ErrorCode::ValueError);
            double r = std::floor(*d);
            if (std::abs(r) < 9e18) return CellValue::from_int(static_cast<int64_t>(r), x.unit);
            return CellValue::from_double(r, x.unit);
        }
        case Fn::Mod: {
            auto x = to_num(a.v(0));
            auto y = to_num(a.v(1));
            if (!x || !y) return err(ErrorCode::ValueError);
            if (*y == 0.0) return err(ErrorCode::DivZero);
            double r = *x - *y * std::floor(*x / *y);
            CellValue base = a.v(0);
            if (base.is_int() && a.v(1).is_int()) return CellValue::from_int(static_cast<int64_t>(r), base.unit);
            return CellValue::from_double(r, base.unit);
        }
        case Fn::Power: {
            auto x = to_num(a.v(0));
            auto y = to_num(a.v(1));
            if (!x || !y) return err(ErrorCode::ValueError);
            double r = std::pow(*x, *y);
            if (!std::isfinite(r)) return err(ErrorCode::Num);
            return CellValue::from_double(r);
        }
        case Fn::Sqrt: {
            auto x = to_num(a.v(0));
            if (!x) return err(ErrorCode::ValueError);
            if (*x < 0.0) return err(ErrorCode::Num);
            return CellValue::from_double(std::sqrt(*x));
        }
        case Fn::Exp: {
            auto x = to_num(a.v(0));
            if (!x) return err(ErrorCode::ValueError);
            return CellValue::from_double(std::exp(*x));
        }
        case Fn::Ln:
        case Fn::Log10:
        case Fn::Log: {
            auto x = to_num(a.v(0));
            if (!x) return err(ErrorCode::ValueError);
            if (*x <= 0.0) return err(ErrorCode::Num);
            if (id == Fn::Ln) return CellValue::from_double(std::log(*x));
            double base = 10.0;
            if (id == Fn::Log && n >= 2) {
                auto b = to_num(a.v(1));
                if (!b) return err(ErrorCode::ValueError);
                if (*b <= 0.0 || *b == 1.0) return err(ErrorCode::Num);
                base = *b;
            }
            return CellValue::from_double(std::log(*x) / std::log(base));
        }
        case Fn::Pi: return CellValue::from_double(3.14159265358979323846);
        case Fn::Sign: {
            auto x = to_num(a.v(0));
            if (!x) return err(ErrorCode::ValueError);
            return CellValue::from_int(*x > 0 ? 1 : (*x < 0 ? -1 : 0));
        }
        case Fn::Ceiling:
        case Fn::Floor: {
            CellValue base = a.v(0);
            auto x = to_num(base);
            if (!x) return err(ErrorCode::ValueError);
            double sig = 1.0;
            if (n >= 2) {
                auto s = to_num(a.v(1));
                if (!s) return err(ErrorCode::ValueError);
                sig = std::abs(*s);
            }
            if (sig == 0.0) return CellValue::from_int(0);
            double q = *x / sig;
            double qr = excel_round(q, 9, 0); // absorb binary noise (0.1*3 etc.)
            double r = ((id == Fn::Ceiling) ? std::ceil(qr) : std::floor(qr)) * sig;
            return rounded_like(base.is_numeric() ? base : CellValue::from_double(*x), excel_round(r, 12, 0));
        }

        // ---------------- Logical ----------------
        case Fn::And:
        case Fn::Or:
        case Fn::Xor: {
            int trues = 0, total = 0;
            std::optional<CellValue> error;
            for (size_t i = 0; i < n && !error; ++i) {
                a.each(i, [&](const CellValue& v, bool from_range) {
                    if (v.is_error()) { error = v; return false; }
                    if (v.is_empty()) return true;
                    if (from_range && v.is_string()) return true;
                    auto b = to_bool(v);
                    if (!b) { error = err(ErrorCode::ValueError); return false; }
                    ++total;
                    if (*b) ++trues;
                    return true;
                });
            }
            if (error) return *error;
            if (total == 0) return err(ErrorCode::ValueError);
            if (id == Fn::And) return CellValue::from_bool(trues == total);
            if (id == Fn::Or) return CellValue::from_bool(trues > 0);
            return CellValue::from_bool((trues % 2) == 1);
        }
        case Fn::Not: {
            auto b = to_bool(a.v(0));
            if (!b) return err(ErrorCode::ValueError);
            return CellValue::from_bool(!*b);
        }
        case Fn::IfError: {
            CellValue x = a.v(0);
            return x.is_error() ? a.v(1) : x;
        }
        case Fn::IfNa: {
            CellValue x = a.v(0);
            return (x.is_error() && x.error() == ErrorCode::NA) ? a.v(1) : x;
        }
        case Fn::Ifs: {
            if (n % 2 != 0) return err(ErrorCode::ValueError);
            for (size_t i = 0; i + 1 < n; i += 2) {
                CellValue c = a.v(i);
                if (c.is_error()) return c;
                auto b = to_bool(c);
                if (!b) return err(ErrorCode::ValueError);
                if (*b) return a.v(i + 1);
            }
            return err(ErrorCode::NA);
        }
        case Fn::Switch: {
            CellValue x = a.v(0);
            if (x.is_error()) return x;
            size_t i = 1;
            for (; i + 1 < n; i += 2) {
                CellValue cand = a.v(i);
                if (cand.is_error()) return cand;
                CellValue eq = eval_cmp(x, cand, Opcode::Eq);
                if (eq.is_bool() && std::get<bool>(eq.data)) return a.v(i + 1);
            }
            if (i < n) return a.v(i); // default
            return err(ErrorCode::NA);
        }
        case Fn::Choose: {
            CellValue idx = a.v(0);
            if (idx.is_error()) return idx;
            auto k = to_num(idx);
            if (!k) return err(ErrorCode::ValueError);
            int64_t ki = static_cast<int64_t>(std::trunc(*k));
            if (ki < 1 || ki >= static_cast<int64_t>(n)) return err(ErrorCode::ValueError);
            return a.v(static_cast<size_t>(ki));
        }
        case Fn::True: return CellValue::from_bool(true);
        case Fn::False: return CellValue::from_bool(false);

        // ---------------- Information ----------------
        case Fn::IsBlank: return CellValue::from_bool(a.v(0).is_empty());
        case Fn::IsNumber: { CellValue x = a.v(0); return CellValue::from_bool(x.is_numeric() || x.is_date()); }
        case Fn::IsText: return CellValue::from_bool(a.v(0).is_string());
        case Fn::IsError: return CellValue::from_bool(a.v(0).is_error());
        case Fn::IsNa: { CellValue x = a.v(0); return CellValue::from_bool(x.is_error() && x.error() == ErrorCode::NA); }
        case Fn::IsLogical: return CellValue::from_bool(a.v(0).is_bool());
        case Fn::Na: return err(ErrorCode::NA);

        // ---------------- Text ----------------
        case Fn::Len: return CellValue::from_int(static_cast<int64_t>(utf8_length(to_text(a.v(0)))));
        case Fn::Left:
        case Fn::Right: {
            std::u32string s = utf8_to_u32(to_text(a.v(0)));
            int64_t k = 1;
            if (n >= 2) {
                if (auto e = int_arg(a, 1, k); e.is_error()) return e;
            }
            if (k < 0) return err(ErrorCode::ValueError);
            size_t kk = std::min<size_t>(static_cast<size_t>(k), s.size());
            std::u32string part = (id == Fn::Left) ? s.substr(0, kk) : s.substr(s.size() - kk);
            return CellValue::from_string(u32_to_utf8(part));
        }
        case Fn::Mid: {
            std::u32string s = utf8_to_u32(to_text(a.v(0)));
            int64_t start = 0, len = 0;
            if (auto e = int_arg(a, 1, start); e.is_error()) return e;
            if (auto e = int_arg(a, 2, len); e.is_error()) return e;
            if (start < 1 || len < 0) return err(ErrorCode::ValueError);
            if (static_cast<size_t>(start - 1) >= s.size()) return CellValue::from_string("");
            return CellValue::from_string(u32_to_utf8(s.substr(static_cast<size_t>(start - 1), static_cast<size_t>(len))));
        }
        case Fn::Upper: return CellValue::from_string(ascii_upper(to_text(a.v(0))));
        case Fn::Lower: return CellValue::from_string(ascii_lower(to_text(a.v(0))));
        case Fn::Proper: {
            std::string s = to_text(a.v(0));
            bool start = true;
            for (char& ch : s) {
                unsigned char u = static_cast<unsigned char>(ch);
                if (std::isalpha(u) && u < 0x80) {
                    ch = static_cast<char>(start ? std::toupper(u) : std::tolower(u));
                    start = false;
                } else {
                    start = !(u >= 0x80 || std::isdigit(u) || ch == '\'');
                }
            }
            return CellValue::from_string(s);
        }
        case Fn::Trim: {
            std::string s = to_text(a.v(0));
            std::string out;
            bool space = false;
            for (char ch : s) {
                if (ch == ' ') {
                    space = true;
                    continue;
                }
                if (space && !out.empty()) out.push_back(' ');
                space = false;
                out.push_back(ch);
            }
            return CellValue::from_string(out);
        }
        case Fn::Concat: {
            std::string out;
            std::optional<CellValue> error;
            for (size_t i = 0; i < n && !error; ++i) {
                a.each(i, [&](const CellValue& v, bool) {
                    if (v.is_error()) { error = v; return false; }
                    out += to_text(v);
                    return true;
                });
            }
            return error ? *error : CellValue::from_string(out);
        }
        case Fn::TextJoin: {
            std::string delim = to_text(a.v(0));
            auto ignore = to_bool(a.v(1));
            if (!ignore) return err(ErrorCode::ValueError);
            std::string out;
            bool first = true;
            std::optional<CellValue> error;
            for (size_t i = 2; i < n && !error; ++i) {
                a.each(i, [&](const CellValue& v, bool) {
                    if (v.is_error()) { error = v; return false; }
                    std::string t = to_text(v);
                    if (*ignore && t.empty()) return true;
                    if (!first) out += delim;
                    out += t;
                    first = false;
                    return true;
                });
            }
            return error ? *error : CellValue::from_string(out);
        }
        case Fn::Substitute: {
            std::string s = to_text(a.v(0));
            std::string from = to_text(a.v(1));
            std::string to = to_text(a.v(2));
            if (from.empty()) return CellValue::from_string(s);
            int64_t instance = 0;
            if (n >= 4) {
                if (auto e = int_arg(a, 3, instance); e.is_error()) return e;
                if (instance < 1) return err(ErrorCode::ValueError);
            }
            std::string out;
            size_t pos = 0;
            int64_t seen = 0;
            while (true) {
                size_t hit = s.find(from, pos);
                if (hit == std::string::npos) break;
                ++seen;
                out.append(s, pos, hit - pos);
                if (instance == 0 || seen == instance) out += to;
                else out += from;
                pos = hit + from.size();
            }
            out.append(s, pos, std::string::npos);
            return CellValue::from_string(out);
        }
        case Fn::Replace: {
            std::u32string s = utf8_to_u32(to_text(a.v(0)));
            int64_t start = 0, len = 0;
            if (auto e = int_arg(a, 1, start); e.is_error()) return e;
            if (auto e = int_arg(a, 2, len); e.is_error()) return e;
            if (start < 1 || len < 0) return err(ErrorCode::ValueError);
            std::u32string repl = utf8_to_u32(to_text(a.v(3)));
            size_t st = std::min<size_t>(static_cast<size_t>(start - 1), s.size());
            size_t ln = std::min<size_t>(static_cast<size_t>(len), s.size() - st);
            s.replace(st, ln, repl);
            return CellValue::from_string(u32_to_utf8(s));
        }
        case Fn::Find:
        case Fn::Search: {
            std::u32string needle = utf8_to_u32(to_text(a.v(0)));
            std::u32string hay = utf8_to_u32(to_text(a.v(1)));
            int64_t start = 1;
            if (n >= 3) {
                if (auto e = int_arg(a, 2, start); e.is_error()) return e;
            }
            if (start < 1 || static_cast<size_t>(start - 1) > hay.size()) return err(ErrorCode::ValueError);
            if (id == Fn::Search) {
                for (auto& c : needle) c = lower32(c);
                for (auto& c : hay) c = lower32(c);
                if (has_wildcards(u32_to_utf8(needle))) {
                    for (size_t p = static_cast<size_t>(start - 1); p <= hay.size(); ++p) {
                        for (size_t q = p; q <= hay.size(); ++q) {
                            if (wildcard_match(needle, hay.substr(p, q - p))) return CellValue::from_int(static_cast<int64_t>(p + 1));
                        }
                    }
                    return err(ErrorCode::ValueError);
                }
            }
            size_t hit = hay.find(needle, static_cast<size_t>(start - 1));
            if (hit == std::u32string::npos) return err(ErrorCode::ValueError);
            return CellValue::from_int(static_cast<int64_t>(hit + 1));
        }
        case Fn::Rept: {
            std::string s = to_text(a.v(0));
            int64_t k = 0;
            if (auto e = int_arg(a, 1, k); e.is_error()) return e;
            if (k < 0 || static_cast<double>(k) * static_cast<double>(s.size()) > 32767.0 * 4) return err(ErrorCode::ValueError);
            std::string out;
            for (int64_t i = 0; i < k; ++i) out += s;
            return CellValue::from_string(out);
        }
        case Fn::Exact: return CellValue::from_bool(to_text(a.v(0)) == to_text(a.v(1)));
        case Fn::Value: {
            CellValue x = a.v(0);
            if (x.is_numeric()) return x;
            if (x.is_date()) return CellValue::from_double(std::get<IsoDate>(x.data).to_excel_serial());
            auto d = to_num(x);
            if (!d || x.is_bool()) return err(ErrorCode::ValueError);
            if (std::floor(*d) == *d && std::abs(*d) < 9e15) return CellValue::from_int(static_cast<int64_t>(*d));
            return CellValue::from_double(*d);
        }
        case Fn::Text: return fn_text(a.v(0), to_text(a.v(1)));

        // ---------------- Conditional aggregates ----------------
        case Fn::SumIf:
        case Fn::AverageIf:
        case Fn::CountIf: {
            Criterion cr = build_criterion(a.v(1));
            const uint64_t rows = a.rows(0);
            const uint32_t cols = a.cols(0);
            if (id == Fn::CountIf) {
                int64_t cnt = 0;
                for_each_match(a, {{0, cr}}, rows, cols, [&](uint64_t, uint32_t) { ++cnt; });
                return CellValue::from_int(cnt);
            }
            const size_t sum_idx = (n >= 3) ? 2 : 0;
            CellValue acc = CellValue::from_int(0);
            bool first = true;
            int64_t cnt = 0;
            std::optional<CellValue> error;
            for_each_match(a, {{0, cr}}, rows, cols, [&](uint64_t r, uint32_t c) {
                if (error) return;
                CellValue v = a.cell(sum_idx, r, c);
                if (v.is_error()) { error = v; return; }
                if (!v.is_numeric()) return;
                acc = first ? v : eval_add_sub(acc, v, false);
                first = false;
                ++cnt;
            });
            if (error) return *error;
            if (id == Fn::SumIf) return acc;
            if (cnt == 0) return err(ErrorCode::DivZero);
            return eval_mul_div(acc, CellValue::from_int(cnt), true);
        }
        case Fn::SumIfs:
        case Fn::AverageIfs:
        case Fn::MaxIfs:
        case Fn::MinIfs:
        case Fn::CountIfs: {
            const bool count_only = (id == Fn::CountIfs);
            const size_t first_pair = count_only ? 0 : 1;
            if ((n - first_pair) % 2 != 0) return err(ErrorCode::ValueError);
            std::vector<std::pair<size_t, Criterion>> pairs;
            for (size_t i = first_pair; i + 1 < n; i += 2) {
                pairs.emplace_back(i, build_criterion(a.v(i + 1)));
            }
            const size_t shape_idx = count_only ? 0 : 0;
            const uint64_t rows = a.rows(shape_idx);
            const uint32_t cols = a.cols(shape_idx);
            int64_t cnt = 0;
            CellValue acc = CellValue::from_int(0);
            std::optional<CellValue> best;
            bool first = true;
            std::optional<CellValue> error;
            bool ok = for_each_match(a, pairs, rows, cols, [&](uint64_t r, uint32_t c) {
                if (error) return;
                if (count_only) { ++cnt; return; }
                CellValue v = a.cell(0, r, c);
                if (v.is_error()) { error = v; return; }
                if (!v.is_numeric()) return;
                ++cnt;
                if (id == Fn::MaxIfs || id == Fn::MinIfs) {
                    if (!best) best = v;
                    else {
                        CellValue cmp = eval_cmp(v, *best, id == Fn::MaxIfs ? Opcode::GT : Opcode::Lt);
                        if (cmp.is_bool() && std::get<bool>(cmp.data)) best = v;
                    }
                    return;
                }
                acc = first ? v : eval_add_sub(acc, v, false);
                first = false;
            });
            if (!ok) return err(ErrorCode::ValueError);
            if (error) return *error;
            if (count_only) return CellValue::from_int(cnt);
            if (id == Fn::MaxIfs || id == Fn::MinIfs) return best.value_or(CellValue::from_int(0));
            if (id == Fn::SumIfs) return acc;
            if (cnt == 0) return err(ErrorCode::DivZero);
            return eval_mul_div(acc, CellValue::from_int(cnt), true);
        }

        // ---------------- Lookup & reference ----------------
        case Fn::VLookup:
        case Fn::HLookup: {
            const bool vertical = (id == Fn::VLookup);
            CellValue target = a.v(0);
            if (target.is_error()) return target;
            int64_t index = 0;
            if (auto e = int_arg(a, 2, index); e.is_error()) return e;
            bool approx = true;
            if (n >= 4) {
                CellValue m = a.v(3);
                if (!m.is_empty()) {
                    auto b = to_bool(m);
                    if (!b) return err(ErrorCode::ValueError);
                    approx = *b;
                }
            }
            const uint64_t span = vertical ? a.cols(1) : a.rows(1);
            if (index < 1) return err(ErrorCode::ValueError);
            if (static_cast<uint64_t>(index) > span) return err(ErrorCode::Ref);
            std::optional<uint64_t> hit;
            if (approx) {
                hit = sorted_lookup(a, 1, target, vertical, 0, false);
            } else {
                const uint64_t len = vertical ? std::min(a.rows(1), a.scan_rows(1)) : a.cols(1);
                for (uint64_t k = 0; k < len && !hit; ++k) {
                    CellValue key = vertical ? a.cell(1, k, 0) : a.cell(1, 0, static_cast<uint32_t>(k));
                    if (lookup_equal(key, target, true)) hit = k;
                }
            }
            if (!hit) return err(ErrorCode::NA);
            return vertical ? a.cell(1, *hit, static_cast<uint32_t>(index - 1))
                            : a.cell(1, static_cast<uint64_t>(index - 1), static_cast<uint32_t>(*hit));
        }
        case Fn::Match: {
            CellValue target = a.v(0);
            if (target.is_error()) return target;
            if (a.rows(1) != 1 && a.cols(1) != 1) return err(ErrorCode::NA);
            int64_t type = 1;
            if (n >= 3) {
                if (auto e = int_arg(a, 2, type); e.is_error()) return e;
            }
            std::optional<uint64_t> hit;
            const bool vertical = a.cols(1) == 1;
            if (type == 0) hit = lookup_index(a, 1, target, 0, false, true);
            else hit = sorted_lookup(a, 1, target, vertical, 0, type < 0);
            if (!hit) return err(ErrorCode::NA);
            return CellValue::from_int(static_cast<int64_t>(*hit + 1));
        }
        case Fn::XLookup: {
            const CellValue& raw_target = a.raw(0).value;
            const bool target_is_arr = !a.raw(0).is_range && raw_target.is_array();
            CellValue target = target_is_arr ? raw_target : a.v(0);
            if (target.is_error()) return target;
            const bool vertical = a.cols(1) == 1;
            if (a.rows(1) != 1 && a.cols(1) != 1) return err(ErrorCode::ValueError);
            const uint64_t len = vertical ? a.rows(1) : a.cols(1);
            const uint64_t ret_len = vertical ? a.rows(2) : a.cols(2);
            if (ret_len != len) return err(ErrorCode::ValueError);
            // A return array wider (vertical lookup) or taller (horizontal) than one line gives back
            // the whole matching row or column, which then spills (was: only its first cell)
            const uint64_t ret_width = vertical ? a.cols(2) : a.rows(2);
            if (ret_width > 16'384) return err(ErrorCode::ValueError);
            auto result_line = [&](uint64_t hit) -> CellValue {
                if (ret_width <= 1) return vertical ? a.cell(2, hit, 0) : a.cell(2, 0, static_cast<uint32_t>(hit));
                std::vector<CellValue> line;
                line.reserve(static_cast<size_t>(ret_width));
                for (uint64_t k = 0; k < ret_width; ++k)
                    line.push_back(vertical ? a.cell(2, hit, static_cast<uint32_t>(k)) : a.cell(2, k, static_cast<uint32_t>(hit)));
                return vertical ? CellValue::from_array(ArrayValue::make(1, static_cast<uint32_t>(ret_width), std::move(line)))
                                : CellValue::from_array(ArrayValue::make(static_cast<uint32_t>(ret_width), 1, std::move(line)));
            };
            int64_t match_mode = 0, search_mode = 1;
            if (n >= 5 && !a.v(4).is_empty()) {
                if (auto e = int_arg(a, 4, match_mode); e.is_error()) return e;
            }
            if (n >= 6 && !a.v(5).is_empty()) {
                if (auto e = int_arg(a, 5, search_mode); e.is_error()) return e;
            }
            if (match_mode < -1 || match_mode > 2) return err(ErrorCode::ValueError);
            const CellValue not_found = (n >= 4 && !a.raw(3).is_range && !a.v(3).is_empty()) ? a.v(3) : err(ErrorCode::NA);

            // Vectorized array lookup: O(N + M) hash join for exact match (match_mode == 0)
            if (target.is_array()) {
                const ArrayValue& tv = target.array();
                std::vector<CellValue> out;
                out.reserve(tv.cells.size());
                if (match_mode == 0) {
                    const uint64_t scan_len = vertical ? std::min(len, a.scan_rows(1)) : len;
                    auto make_key = [](const CellValue& v) -> std::optional<std::string> {
                        if (v.is_empty() || v.is_error() || v.is_array()) return std::nullopt;
                        if (v.is_string()) return "S:" + u32_to_utf8(lower_u32(std::get<std::string>(v.data)));
                        if (v.is_bool()) return std::get<bool>(v.data) ? "B:1" : "B:0";
                        if (v.is_date()) return "D:" + std::to_string(std::get<IsoDate>(v.data).to_days()) + "." +
                                               std::to_string(std::max(std::get<IsoDate>(v.data).secs, 0));
                        if (v.is_decimal() || v.is_int()) {
                            if (auto d = v.as_decimal()) return "N:" + d->to_string();
                        }
                        if (auto dv = v.as_double()) {
                            if (auto d = Decimal128::from_double(*dv)) return "N:" + d->to_string();
                            return "F:" + format_double_roundtrip(*dv);
                        }
                        return std::nullopt;
                    };
                    std::unordered_map<std::string, uint64_t> index_map;
                    index_map.reserve(static_cast<size_t>(std::min<uint64_t>(scan_len, 250'000)));
                    const bool reverse = (search_mode < 0);
                    for (uint64_t step = 0; step < scan_len; ++step) {
                        const uint64_t k = reverse ? (scan_len - 1 - step) : step;
                        CellValue kv = vertical ? a.cell(1, k, 0) : a.cell(1, 0, static_cast<uint32_t>(k));
                        if (auto key_s = make_key(kv)) {
                            index_map.emplace(std::move(*key_s), k);
                        }
                    }
                    for (const CellValue& q : tv.cells) {
                        if (q.is_error()) { out.push_back(q); continue; }
                        if (auto qk = make_key(q)) {
                            if (auto it = index_map.find(*qk); it != index_map.end()) {
                                const uint64_t hit = it->second;
                                out.push_back(vertical ? a.cell(2, hit, 0) : a.cell(2, 0, static_cast<uint32_t>(hit)));
                                continue;
                            }
                            // For non-ASCII strings with different case, fall back cleanly to lookup_index
                            if (qk->rfind("U:", 0) == 0) {
                                if (auto hit = lookup_index(a, 1, q, 0, reverse, false)) {
                                    out.push_back(vertical ? a.cell(2, *hit, 0) : a.cell(2, 0, static_cast<uint32_t>(*hit)));
                                    continue;
                                }
                            }
                        }
                        out.push_back(not_found);
                    }
                } else {
                    for (const CellValue& q : tv.cells) {
                        if (q.is_error()) { out.push_back(q); continue; }
                        auto hit = lookup_index(a, 1, q, static_cast<int>(match_mode), search_mode < 0, false);
                        out.push_back(hit ? (vertical ? a.cell(2, *hit, 0) : a.cell(2, 0, static_cast<uint32_t>(*hit))) : not_found);
                    }
                }
                return CellValue::from_array(ArrayValue::make(tv.rows, tv.cols, std::move(out)));
            }

            auto hit = lookup_index(a, 1, target, static_cast<int>(match_mode), search_mode < 0, false);
            if (!hit) return not_found;
            return result_line(*hit);
        }
        case Fn::Index: {
            int64_t r = 0, c = 0;
            if (auto e = int_arg(a, 1, r); e.is_error()) return e;
            if (n >= 3) {
                if (auto e = int_arg(a, 2, c); e.is_error()) return e;
            }
            const uint64_t rows = a.rows(0);
            const uint32_t cols = a.cols(0);
            if (n < 3) {
                if (rows == 1 && cols > 1) { c = r; r = 1; }
                else c = 1;
            }
            if (r == 0 && rows == 1) r = 1;
            if (c == 0 && cols == 1) c = 1;
            if (r < 1 || c < 1) return err(ErrorCode::ValueError);
            if (static_cast<uint64_t>(r) > rows || static_cast<uint64_t>(c) > cols) return err(ErrorCode::Ref);
            return a.cell(0, static_cast<uint64_t>(r - 1), static_cast<uint32_t>(c - 1));
        }
        case Fn::Row:
        case Fn::Column: {
            if (n == 0) {
                if (!ctx.current_cell) return err(ErrorCode::ValueError);
                return CellValue::from_int(static_cast<int64_t>(id == Fn::Row ? ctx.current_cell->row + 1 : ctx.current_cell->col + 1));
            }
            if (!a.is_range(0)) return err(ErrorCode::ValueError);
            return CellValue::from_int(static_cast<int64_t>(id == Fn::Row ? a.raw(0).r0 + 1 : a.raw(0).c0 + 1));
        }
        case Fn::Rows: return CellValue::from_int(static_cast<int64_t>(a.rows(0)));
        case Fn::Columns: return CellValue::from_int(static_cast<int64_t>(a.cols(0)));

        // ---------------- Dates ----------------
        case Fn::Today: return CellValue::from_date(today_local());
        case Fn::Now: return CellValue::from_date(now_local());
        case Fn::Time: {
            int64_t h = 0, m = 0, s = 0;
            if (auto e = int_arg(a, 0, h); e.is_error()) return e;
            if (auto e = int_arg(a, 1, m); e.is_error()) return e;
            if (auto e = int_arg(a, 2, s); e.is_error()) return e;
            const int64_t total = h * 3600 + m * 60 + s;
            if (total < 0 || h > 32767 || m > 32767 || s > 32767) return err(ErrorCode::Num);
            return CellValue::from_double(static_cast<double>(total % 86400) / 86400.0); // a fraction of a day
        }
        case Fn::Hour:
        case Fn::Minute:
        case Fn::Second: {
            auto t = to_time_secs(a.v(0));
            if (!t) return err(ErrorCode::ValueError);
            if (id == Fn::Hour) return CellValue::from_int(*t / 3600);
            if (id == Fn::Minute) return CellValue::from_int(*t / 60 % 60);
            return CellValue::from_int(*t % 60);
        }
        case Fn::TimeValue: {
            const CellValue v = a.v(0);
            if (!v.is_string()) return err(ErrorCode::ValueError);
            auto t = to_time_secs(v);
            if (!t) return err(ErrorCode::ValueError);
            return CellValue::from_double(static_cast<double>(*t) / 86400.0);
        }
        case Fn::DateValue: { // the serial number of a date written as text (the time part is dropped)
            const CellValue v = a.v(0);
            if (!v.is_string()) return err(ErrorCode::ValueError);
            auto d = parse_date_text(std::get<std::string>(v.data));
            if (!d) return err(ErrorCode::ValueError);
            return CellValue::from_int(static_cast<int64_t>(std::floor(d->to_excel_serial())));
        }
        case Fn::NetworkDays:
        case Fn::WorkDay: {
            auto start = to_date(a.v(0));
            if (!start) return err(ErrorCode::ValueError);
            std::set<int64_t> holidays;
            if (n >= 3) {
                std::optional<CellValue> error;
                bool bad = false;
                a.each(2, [&](const CellValue& v, bool) {
                    if (v.is_empty()) return true;
                    if (v.is_error()) { error = v; return false; }
                    auto d = to_date(v);
                    if (!d) { bad = true; return false; }
                    holidays.insert(d->to_days());
                    return true;
                });
                if (error) return *error;
                if (bad) return err(ErrorCode::ValueError);
            }
            auto working = [&](int64_t day) {
                return !is_weekend(IsoDate::from_days(day)) && !holidays.count(day);
            };
            if (id == Fn::NetworkDays) {
                auto end = to_date(a.v(1));
                if (!end) return err(ErrorCode::ValueError);
                int64_t s0 = start->to_days(), e0 = end->to_days();
                const int64_t sign = s0 <= e0 ? 1 : -1;
                if (sign < 0) std::swap(s0, e0);
                if (e0 - s0 > 4'000'000) return err(ErrorCode::Num);
                int64_t count = 0;
                for (int64_t d = s0; d <= e0; ++d) count += working(d) ? 1 : 0;
                return CellValue::from_int(sign * count);
            }
            int64_t days = 0;
            if (auto e = int_arg(a, 1, days); e.is_error()) return e;
            if (std::abs(days) > 1'000'000) return err(ErrorCode::Num);
            int64_t d = start->to_days();
            const int64_t step = days >= 0 ? 1 : -1;
            for (int64_t left = std::abs(days); left > 0;) {
                d += step;
                if (working(d)) --left;
            }
            IsoDate out = IsoDate::from_days(d);
            if (out.year < 1 || out.year > 9999) return err(ErrorCode::Num);
            return CellValue::from_date(out);
        }

        // ---------------- Filter-aware totals & order statistics ----------------
        case Fn::Subtotal:
        case Fn::Aggregate: return filtered_total(id, a, ctx);
        case Fn::ModeSngl: {
            std::vector<double> all;
            for (size_t i = 0; i < n; ++i) {
                std::optional<CellValue> error;
                auto part = numbers_of(a, i, error);
                if (error) return *error;
                all.insert(all.end(), part.begin(), part.end());
            }
            auto m = mode_of(std::move(all));
            if (!m) return err(ErrorCode::NA);
            return CellValue::from_double(*m);
        }
        case Fn::PercentileInc:
        case Fn::PercentileExc:
        case Fn::QuartileInc:
        case Fn::QuartileExc: {
            std::optional<CellValue> error;
            auto values = numbers_of(a, 0, error);
            if (error) return *error;
            auto kv = to_num(a.v(1));
            if (!kv) return err(ErrorCode::ValueError);
            double k = *kv;
            const bool quartile = id == Fn::QuartileInc || id == Fn::QuartileExc;
            if (quartile) {
                const double q = std::floor(k);
                if (q < 0 || q > 4) return err(ErrorCode::Num);
                k = q / 4.0;
            }
            bool ok = false;
            const double r = percentile_of(std::move(values), k, id == Fn::PercentileExc || id == Fn::QuartileExc, ok);
            if (!ok) return err(ErrorCode::Num);
            return CellValue::from_double(r);
        }

        // ---------------- Finance ----------------
        case Fn::Pmt:
        case Fn::Pv:
        case Fn::Fv:
        case Fn::Nper:
        case Fn::Ipmt:
        case Fn::Ppmt: {
            const size_t extra = (id == Fn::Ipmt || id == Fn::Ppmt) ? 1 : 0;
            std::vector<double> x(n);
            for (size_t i = 0; i < n; ++i) {
                auto v = to_num(a.v(i));
                if (!v) return err(ErrorCode::ValueError);
                x[i] = *v;
            }
            auto opt = [&](size_t i) { return i < n ? x[i] : 0.0; };
            const double rate = x[0];
            if (id == Fn::Pmt) {
                if (x[1] == 0.0) return err(ErrorCode::Num);
                return finite_or_num(pmt_of(rate, x[1], x[2], opt(3), opt(4) != 0.0 ? 1.0 : 0.0));
            }
            if (id == Fn::Fv) return finite_or_num(fv_of(rate, x[1], x[2], opt(3), opt(4) != 0.0 ? 1.0 : 0.0));
            if (id == Fn::Pv) {
                const double type = opt(4) != 0.0 ? 1.0 : 0.0;
                if (rate == 0.0) return finite_or_num(-(opt(3) + x[2] * x[1]));
                const double g = std::pow(1.0 + rate, x[1]);
                return finite_or_num(-(opt(3) + x[2] * (1.0 + rate * type) * (g - 1.0) / rate) / g);
            }
            if (id == Fn::Nper) {
                const double pmt = x[1], pv = x[2], fv = opt(3), type = opt(4) != 0.0 ? 1.0 : 0.0;
                if (rate == 0.0) {
                    if (pmt == 0.0) return err(ErrorCode::Num);
                    return finite_or_num(-(pv + fv) / pmt);
                }
                const double num = pmt * (1.0 + rate * type) - fv * rate;
                const double den = pmt * (1.0 + rate * type) + pv * rate;
                if (den == 0.0 || num / den <= 0.0) return err(ErrorCode::Num);
                return finite_or_num(std::log(num / den) / std::log(1.0 + rate));
            }
            // IPMT / PPMT(rate, per, nper, pv, [fv], [type])
            const double per = x[1], nper = x[2], pv = x[3], fv = opt(3 + extra), type = opt(4 + extra) != 0.0 ? 1.0 : 0.0;
            if (per < 1 || per > nper || nper <= 0) return err(ErrorCode::Num);
            const double pmt = pmt_of(rate, nper, pv, fv, type);
            // Interest of period `per`: the balance after per-1 payments times the rate
            double ipmt = 0.0;
            if (per == 1.0) ipmt = type == 1.0 ? 0.0 : -pv;
            else ipmt = type == 1.0 ? fv_of(rate, per - 2.0, pmt, pv, 1.0) - pmt : fv_of(rate, per - 1.0, pmt, pv, 0.0);
            ipmt *= rate;
            return finite_or_num(id == Fn::Ipmt ? ipmt : pmt - ipmt);
        }
        case Fn::Rate: {
            std::vector<double> x(n);
            for (size_t i = 0; i < n; ++i) {
                auto v = to_num(a.v(i));
                if (!v) return err(ErrorCode::ValueError);
                x[i] = *v;
            }
            const double nper = x[0], pmt = x[1], pv = x[2], fv = n > 3 ? x[3] : 0.0;
            const double type = n > 4 && x[4] != 0.0 ? 1.0 : 0.0;
            const double guess = n > 5 ? x[5] : 0.1;
            if (nper <= 0) return err(ErrorCode::Num);
            auto f = [&](double r) {
                if (std::abs(r) < 1e-12) return pv + pmt * nper + fv;
                const double g = std::pow(1.0 + r, nper);
                return pv * g + pmt * (1.0 + r * type) * (g - 1.0) / r + fv;
            };
            auto r = solve_rate(f, guess);
            if (!r) return err(ErrorCode::Num);
            return finite_or_num(*r);
        }
        case Fn::Npv: {
            auto rate = to_num(a.v(0));
            if (!rate || *rate == -1.0) return err(ErrorCode::ValueError);
            double total = 0.0;
            double k = 1.0;
            for (size_t i = 1; i < n; ++i) {
                std::optional<CellValue> error;
                for (double v : numbers_of(a, i, error)) {
                    total += v / std::pow(1.0 + *rate, k);
                    k += 1.0;
                }
                if (error) return *error;
            }
            return finite_or_num(total);
        }
        case Fn::Irr: {
            std::optional<CellValue> error;
            auto flows = numbers_of(a, 0, error);
            if (error) return *error;
            double guess = 0.1;
            if (n >= 2) {
                auto g = to_num(a.v(1));
                if (!g) return err(ErrorCode::ValueError);
                guess = *g;
            }
            const bool has_pos = std::any_of(flows.begin(), flows.end(), [](double v) { return v > 0; });
            const bool has_neg = std::any_of(flows.begin(), flows.end(), [](double v) { return v < 0; });
            if (!has_pos || !has_neg) return err(ErrorCode::Num);
            auto f = [&](double r) {
                double t = 0.0;
                for (size_t i = 0; i < flows.size(); ++i) t += flows[i] / std::pow(1.0 + r, static_cast<double>(i));
                return t;
            };
            auto r = solve_rate(f, guess);
            if (!r) return err(ErrorCode::Num);
            return finite_or_num(*r);
        }
        case Fn::Xnpv:
        case Fn::Xirr: {
            const size_t vi = id == Fn::Xnpv ? 1 : 0;
            const size_t di = vi + 1;
            const uint64_t count = a.rows(vi) * a.cols(vi);
            if (count == 0 || count != a.rows(di) * a.cols(di) || count > 1'000'000) return err(ErrorCode::Num);
            std::vector<double> flows, days;
            for (uint64_t k = 0; k < count; ++k) {
                const uint32_t vc = static_cast<uint32_t>(k % a.cols(vi)), dc = static_cast<uint32_t>(k % a.cols(di));
                const CellValue v = a.cell(vi, k / a.cols(vi), vc);
                const CellValue d = a.cell(di, k / a.cols(di), dc);
                if (v.is_error()) return v;
                if (d.is_error()) return d;
                auto fv = to_num(v);
                auto dd = to_date(d);
                if (!fv || !dd || v.is_empty() || d.is_empty()) return err(ErrorCode::ValueError);
                flows.push_back(*fv);
                days.push_back(static_cast<double>(dd->to_days()));
            }
            for (double d : days)
                if (d < days[0]) return err(ErrorCode::Num);
            auto npv_at = [&](double r) {
                double t = 0.0;
                for (size_t k = 0; k < flows.size(); ++k) t += flows[k] / std::pow(1.0 + r, (days[k] - days[0]) / 365.0);
                return t;
            };
            if (id == Fn::Xnpv) {
                auto rate = to_num(a.v(0));
                if (!rate || *rate <= -1.0) return err(ErrorCode::Num);
                return finite_or_num(npv_at(*rate));
            }
            double guess = 0.1;
            if (n >= 3 && !a.v(2).is_empty()) {
                auto g = to_num(a.v(2));
                if (!g) return err(ErrorCode::ValueError);
                guess = *g;
            }
            const bool has_pos = std::any_of(flows.begin(), flows.end(), [](double v) { return v > 0; });
            const bool has_neg = std::any_of(flows.begin(), flows.end(), [](double v) { return v < 0; });
            if (!has_pos || !has_neg) return err(ErrorCode::Num);
            auto r = solve_rate(npv_at, guess);
            if (!r) return err(ErrorCode::Num);
            return finite_or_num(*r);
        }
        case Fn::Date: {
            int64_t y = 0, m = 0, d = 0;
            if (auto e = int_arg(a, 0, y); e.is_error()) return e;
            if (auto e = int_arg(a, 1, m); e.is_error()) return e;
            if (auto e = int_arg(a, 2, d); e.is_error()) return e;
            if (y >= 0 && y < 1900) y += 1900;
            auto dt = IsoDate::from_ymd(y, m, d);
            if (!dt) return err(ErrorCode::Num);
            return CellValue::from_date(*dt);
        }
        case Fn::Year:
        case Fn::Month:
        case Fn::Day: {
            auto d = to_date(a.v(0));
            if (!d) return err(ErrorCode::ValueError);
            int64_t v = (id == Fn::Year) ? d->year : (id == Fn::Month ? d->month : d->day);
            return CellValue::from_int(v);
        }
        case Fn::Weekday: {
            auto d = to_date(a.v(0));
            if (!d) return err(ErrorCode::ValueError);
            int64_t type = 1;
            if (n >= 2) {
                if (auto e = int_arg(a, 1, type); e.is_error()) return e;
            }
            const int64_t wd = ((d->to_days() + 4) % 7 + 7) % 7; // 0 = Sunday
            if (type == 1) return CellValue::from_int(wd + 1);
            if (type == 2) return CellValue::from_int(wd == 0 ? 7 : wd);
            if (type == 3) return CellValue::from_int(wd == 0 ? 6 : wd - 1);
            return err(ErrorCode::Num);
        }
        case Fn::EDate:
        case Fn::EoMonth: {
            auto d = to_date(a.v(0));
            if (!d) return err(ErrorCode::ValueError);
            int64_t months = 0;
            if (auto e = int_arg(a, 1, months); e.is_error()) return e;
            auto r = add_months(*d, months);
            if (!r) return err(ErrorCode::Num);
            if (id == Fn::EoMonth) r->day = static_cast<uint8_t>(days_in_month(r->year, r->month));
            return CellValue::from_date(*r);
        }
        case Fn::DateDif: {
            auto s = to_date(a.v(0));
            auto e = to_date(a.v(1));
            if (!s || !e) return err(ErrorCode::ValueError);
            if (s->to_days() > e->to_days()) return err(ErrorCode::Num);
            std::string unit = ascii_upper(to_text(a.v(2)));
            int64_t months = (e->year - s->year) * 12 + (e->month - s->month) - (e->day < s->day ? 1 : 0);
            if (unit == "D") return CellValue::from_int(e->to_days() - s->to_days());
            if (unit == "M") return CellValue::from_int(months);
            if (unit == "Y") return CellValue::from_int(months / 12);
            if (unit == "YM") return CellValue::from_int(months % 12);
            if (unit == "MD") {
                int64_t md = static_cast<int64_t>(e->day) - s->day;
                if (md < 0) {
                    int32_t py = e->month == 1 ? e->year - 1 : e->year;
                    int32_t pm = e->month == 1 ? 12 : e->month - 1;
                    md += days_in_month(py, pm);
                }
                return CellValue::from_int(md);
            }
            if (unit == "YD") {
                auto anchor = add_months(*s, (months / 12) * 12);
                if (!anchor) return err(ErrorCode::Num);
                return CellValue::from_int(e->to_days() - anchor->to_days());
            }
            return err(ErrorCode::Num);
        }
        case Fn::Days: {
            auto e = to_date(a.v(0));
            auto s = to_date(a.v(1));
            if (!s || !e) return err(ErrorCode::ValueError);
            return CellValue::from_int(e->to_days() - s->to_days());
        }

        // ---------------- Currency ----------------
        case Fn::ConvertFx: {
            CellValue amount = a.v(0);
            if (amount.is_empty()) amount = CellValue::from_int(0);
            if (amount.is_string()) {
                if (auto num = parse_number_text(std::get<std::string>(amount.data))) amount = CellValue::from_double(*num);
                else return err(ErrorCode::ValueError);
            }
            if (!amount.is_numeric()) return err(ErrorCode::ValueError);
            const CellValue from_v = a.v(1), to_v = a.v(2);
            if (!from_v.is_string() || !to_v.is_string()) return err(ErrorCode::ValueError);
            auto from = parse_currency(std::get<std::string>(from_v.data));
            auto to = parse_currency(std::get<std::string>(to_v.data));
            if (!from || !to) return err(ErrorCode::ValueError);
            // An amount that already carries a unit must be exactly the source currency
            if (!amount.unit.is_empty() && !(amount.unit.is_pure_currency() && amount.unit.currency == *from))
                return err(ErrorCode::UnitMismatch);
            std::optional<IsoDate> on;
            if (n >= 4) {
                CellValue dv = a.v(3);
                if (!dv.is_empty()) {
                    on = to_date(dv);
                    if (!on) return err(ErrorCode::ValueError);
                }
            }
            amount.unit = Unit::currency_unit(*from);
            if (*from == *to) return amount;
            if (!ctx.fx) return err(ErrorCode::NA);
            auto out = convert_currency_value(amount, *from, *to, *ctx.fx, on);
            if (!out) return err(ErrorCode::NA);
            return *out;
        }
    }
    return err(ErrorCode::NameError);
}

// Element-wise application with Excel broadcasting (a 1-wide side repeats; mismatches give #N/A)
template <class F>
CellValue lift2(const CellValue& a, const CellValue& b, F&& f) {
    if (!a.is_array() && !b.is_array()) return f(a, b);
    const uint32_t ar = a.is_array() ? a.array().rows : 1, ac = a.is_array() ? a.array().cols : 1;
    const uint32_t br = b.is_array() ? b.array().rows : 1, bc = b.is_array() ? b.array().cols : 1;
    const uint32_t R = (ar == 1) ? br : (br == 1 ? ar : std::max(ar, br));
    const uint32_t C = (ac == 1) ? bc : (bc == 1 ? ac : std::max(ac, bc));
    if (uint64_t(R)*C > 1000000) return CellValue::from_error(ErrorCode::ValueError);
    auto elem = [](const CellValue& v, uint32_t vr, uint32_t vc, uint32_t r, uint32_t c) -> CellValue {
        if (!v.is_array()) return v;
        uint32_t rr = (vr == 1) ? 0 : r;
        uint32_t cc = (vc == 1) ? 0 : c;
        if (rr >= vr || cc >= vc) return CellValue::from_error(ErrorCode::NA);
        return v.array().at(rr, cc);
    };
    std::vector<CellValue> out;
    out.reserve(static_cast<size_t>(R) * C);
    for (uint32_t r = 0; r < R; ++r) {
        for (uint32_t c = 0; c < C; ++c) out.push_back(f(elem(a, ar, ac, r, c), elem(b, br, bc, r, c)));
    }
    return CellValue::from_array(ArrayValue::make(R, C, std::move(out)));
}

template <class F>
CellValue lift1(const CellValue& a, F&& f) {
    if (!a.is_array()) return f(a);
    const ArrayValue& av = a.array();
    std::vector<CellValue> out;
    out.reserve(av.cells.size());
    for (const auto& v : av.cells) out.push_back(f(v));
    return CellValue::from_array(ArrayValue::make(av.rows, av.cols, std::move(out)));
}

CellValue coerce_numeric_text(CellValue v) {
    if (v.is_string()) {
        if (auto d = parse_number_text(std::get<std::string>(v.data))) return CellValue::from_double(*d);
    }
    return v;
}

DebugEvalResult run_vm(const CompiledFormula& formula, const EvalContext& ctx, bool record_trace) {
    DebugEvalResult res;
    if (!formula.compile_ok) {
        res.value = CellValue::from_error(formula.fail_code);
        return res;
    }

    std::vector<CellValue> stack;
    stack.reserve(32);
    std::vector<CellValue> locals(formula.local_count);

    std::vector<uint32_t> array_branches;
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
            case Opcode::StoreLocal: {
                if (stack.empty() || ins.arg0 >= locals.size()) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                locals[ins.arg0] = std::move(stack.back());
                stack.pop_back();
                break;
            }
            case Opcode::LoadLocal: {
                stack.push_back(ins.arg0 < locals.size() ? locals[ins.arg0] : CellValue::from_error(ErrorCode::ValueError));
                if (record_trace) detail = stack.back().to_display_string(true);
                break;
            }
            case Opcode::LoadRangeAt: {
                // [@Column]: the cell of this row (implicit intersection)
                const RangeRefSpec& rng = formula.range_refs[ins.arg0];
                std::string_view sh = rng.sheet.empty() ? ctx.current_sheet : rng.sheet;
                if (!ctx.current_cell || !ctx.resolve_cell || ctx.current_cell->row < rng.start.row || ctx.current_cell->row > rng.end.row) {
                    stack.push_back(CellValue::from_error(ErrorCode::ValueError));
                    break;
                }
                const uint64_t row = ctx.current_cell->row;
                if (rng.start.col == rng.end.col) {
                    stack.push_back(ctx.resolve_cell(sh, CellCoord{row, rng.start.col}));
                } else {
                    std::vector<CellValue> cells;
                    for (uint32_t c = rng.start.col; c <= rng.end.col; ++c) cells.push_back(ctx.resolve_cell(sh, CellCoord{row, c}));
                    const auto nc = static_cast<uint32_t>(cells.size());
                    stack.push_back(CellValue::from_array(ArrayValue::make(1, nc, std::move(cells))));
                }
                if (record_trace) detail = "row " + std::to_string(row + 1) + " -> " + stack.back().to_display_string(true);
                break;
            }
            case Opcode::PushConst: {
                const CellValue& c = formula.constants[ins.arg0];
                stack.push_back(c);
                if (record_trace) detail = c.to_display_string(true);
                break;
            }
            case Opcode::LoadSpill: {
                const auto& ref = formula.cell_refs[ins.arg0];
                stack.push_back(ctx.resolve_spill ? ctx.resolve_spill(ref.sheet.empty() ? ctx.current_sheet : ref.sheet, ref.coord)
                                                  : CellValue::from_error(ErrorCode::Ref));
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
                ErrorCode err_code = ErrorCode::None;
                bool general = false;
                Decimal128 dec_mn{}, dec_mx{};

                for (uint32_t c = rng.start.col; c <= rng.end.col; ++c) {
                    RangeAggResult part = ctx.agg_range(sh, c, rng.start.row, rng.end.row, agg_op);
                    if (part.needs_general) { general = true; break; }
                    if (part.error != ErrorCode::None) {
                        err_code = part.error;
                        break;
                    }
                    if (part.count == 0) continue;
                    if (!unit_init) {
                        unit = part.unit;
                        unit_init = true;
                        use_dec = part.used_decimal;
                        dec_mn = part.dec_min;
                        dec_mx = part.dec_max;
                    } else if (!(part.unit == unit) || part.used_decimal != use_dec) {
                        // Columns of different units (g and kg) or of Decimal128 and Double: the
                        // general function converts and combines them exactly
                        general = true;
                        break;
                    } else if (use_dec) {
                        if (part.dec_min < dec_mn) dec_mn = part.dec_min;
                        if (part.dec_max > dec_mx) dec_mx = part.dec_max;
                    }
                    if (part.used_decimal) {
                        auto next = dec_sum.checked_add(part.dec_sum);
                        if (!next) { err_code = ErrorCode::Num; break; }
                        dec_sum = *next;
                    }
                    total_sum += part.sum;
                    mn = std::min(mn, part.min_val);
                    mx = std::max(mx, part.max_val);
                    count += part.count;
                }
                if (general && pc < formula.code.size() && formula.code[pc].op == Opcode::Jmp) {
                    ++pc; // run the general call compiled right after this instruction
                    if (record_trace) push_trace(cur_pc, ins.op, "columnar path not exact here -> general function");
                    continue;
                }

                CellValue out_val;
                if (err_code != ErrorCode::None) {
                    out_val = CellValue::from_error(err_code);
                } else if (agg_op == AggOp::Count) {
                    out_val = CellValue::from_int(static_cast<int64_t>(count));
                } else if (agg_op == AggOp::Sum) {
                    if (use_dec) out_val = CellValue::from_decimal(dec_sum, unit);
                    else if (std::floor(total_sum) == total_sum && std::abs(total_sum) < 9e15) out_val = CellValue::from_int(static_cast<int64_t>(total_sum), unit);
                    else out_val = CellValue::from_double(total_sum, unit);
                } else if (agg_op == AggOp::Avg) {
                    if (count == 0) out_val = CellValue::from_error(ErrorCode::DivZero);
                    else out_val = CellValue::from_double(total_sum / static_cast<double>(count), unit);
                } else if (agg_op == AggOp::Min) {
                    out_val = (count == 0) ? CellValue::from_int(0, unit)
                            : use_dec ? CellValue::from_decimal(dec_mn, unit) : CellValue::from_double(mn, unit);
                } else {
                    out_val = (count == 0) ? CellValue::from_int(0, unit)
                            : use_dec ? CellValue::from_decimal(dec_mx, unit) : CellValue::from_double(mx, unit);
                }
                stack.push_back(out_val);
                if (record_trace) {
                    detail = rng.start.to_a1() + ":" + rng.end.to_a1() + " -> " + out_val.to_display_string(true);
                }
                break;
            }
            case Opcode::LoadRange: {
                const RangeRefSpec& rng = formula.range_refs[ins.arg0];
                std::string sh = rng.sheet.empty() ? ctx.current_sheet : rng.sheet;
                uint64_t r1 = rng.end.row;
                if (r1 >= kWholeColumnLastRow) {
                    const uint64_t used = ctx.sheet_rows ? ctx.sheet_rows(sh) : 0;
                    r1 = std::max<uint64_t>(rng.start.row, used == 0 ? 0 : used - 1);
                }
                const uint64_t nr = r1 - rng.start.row + 1;
                const uint32_t nc = rng.end.col - rng.start.col + 1;
                if (nr * nc > 4'000'000 || !ctx.resolve_cell) {
                    stack.push_back(CellValue::from_error(ctx.resolve_cell ? ErrorCode::Num : ErrorCode::Ref));
                    break;
                }
                std::vector<CellValue> cells;
                cells.reserve(static_cast<size_t>(nr * nc));
                for (uint64_t r = 0; r < nr; ++r) {
                    for (uint32_t c = 0; c < nc; ++c) cells.push_back(ctx.resolve_cell(sh, CellCoord{rng.start.row + r, rng.start.col + c}));
                }
                stack.push_back(CellValue::from_array(ArrayValue::make(static_cast<uint32_t>(nr), nc, std::move(cells))));
                if (record_trace) detail = rng.start.to_a1() + ":" + rng.end.to_a1() + " -> " + std::to_string(nr) + "x" + std::to_string(nc) + " array";
                break;
            }
            case Opcode::Add:
            case Opcode::Sub: {
                if (stack.size() < 2) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue b = std::move(stack.back()); stack.pop_back();
                CellValue a = std::move(stack.back()); stack.pop_back();
                // Text that looks like a number participates in arithmetic like in Excel
                const bool is_sub = ins.op == Opcode::Sub;
                const ExchangeRateTable* fx = ctx.fx;
                stack.push_back(lift2(a, b, [is_sub, fx](const CellValue& x, const CellValue& y) {
                    CellValue lhs = coerce_numeric_text(x);
                    CellValue rhs = coerce_numeric_text(y);
                    // KRW + USD: with an exchange-rate table the right operand is converted into the
                    // left operand's currency at the valuation date; without one it stays #UNIT!.
                    if (fx && !fx->empty() && lhs.is_numeric() && rhs.is_numeric() && lhs.unit.is_pure_currency() &&
                        rhs.unit.is_pure_currency() && lhs.unit.currency != rhs.unit.currency) {
                        if (auto conv = convert_currency_value(rhs, rhs.unit.currency, lhs.unit.currency, *fx))
                            rhs = std::move(*conv);
                    }
                    return eval_add_sub(lhs, rhs, is_sub);
                }));
                if (record_trace) detail = a.to_display_string() + (ins.op == Opcode::Sub ? " - " : " + ") + b.to_display_string();
                break;
            }
            case Opcode::Mul:
            case Opcode::Div: {
                if (stack.size() < 2) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue b = std::move(stack.back()); stack.pop_back();
                CellValue a = std::move(stack.back()); stack.pop_back();
                const bool is_div = ins.op == Opcode::Div;
                stack.push_back(lift2(a, b, [is_div](const CellValue& x, const CellValue& y) {
                    return eval_mul_div(coerce_numeric_text(x), coerce_numeric_text(y), is_div);
                }));
                if (record_trace) detail = a.to_display_string() + (ins.op == Opcode::Div ? " / " : " * ") + b.to_display_string();
                break;
            }
            case Opcode::Pow: {
                if (stack.size() < 2) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue b = std::move(stack.back()); stack.pop_back();
                CellValue a = std::move(stack.back()); stack.pop_back();
                stack.push_back(lift2(a, b, [](const CellValue& x, const CellValue& y) -> CellValue {
                    if (x.is_error()) return x;
                    if (y.is_error()) return y;
                    auto dx = to_num(x);
                    auto dy = to_num(y);
                    if (!dx || !dy) return CellValue::from_error(ErrorCode::ValueError);
                    double r = std::pow(*dx, *dy);
                    if (!std::isfinite(r)) return CellValue::from_error(ErrorCode::Num);
                    return CellValue::from_double(r, x.unit);
                }));
                break;
            }
            case Opcode::Neg: {
                if (stack.empty()) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue a = std::move(stack.back()); stack.pop_back();
                stack.push_back(lift1(a, [](const CellValue& x) -> CellValue {
                    if (x.is_error()) return x;
                    if (x.is_decimal()) return CellValue::from_decimal(-std::get<Decimal128>(x.data), x.unit);
                    if (x.is_int()) return CellValue::from_int(-std::get<int64_t>(x.data), x.unit);
                    if (x.is_empty()) return CellValue::from_int(0);
                    if (auto dx = to_num(x)) return CellValue::from_double(-*dx, x.unit);
                    return CellValue::from_error(ErrorCode::ValueError);
                }));
                break;
            }
            case Opcode::Concat: {
                if (stack.size() < 2) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue b = std::move(stack.back()); stack.pop_back();
                CellValue a = std::move(stack.back()); stack.pop_back();
                stack.push_back(lift2(a, b, [](const CellValue& x, const CellValue& y) -> CellValue {
                    if (x.is_error()) return x;
                    if (y.is_error()) return y;
                    return CellValue::from_string(x.to_text_value() + y.to_text_value());
                }));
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
                const Opcode cmp_op = ins.op;
                stack.push_back(lift2(a, b, [cmp_op](const CellValue& x, const CellValue& y) { return eval_cmp(x, y, cmp_op); }));
                break;
            }
            case Opcode::JmpFalse: {
                if (stack.empty()) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                CellValue cond = std::move(stack.back()); stack.pop_back();
                if (cond.is_array()) {
                    stack.push_back(std::move(cond));
                    array_branches.push_back(ins.arg0 - 1);
                    break;
                }
                if (cond.is_error()) {
                    stack.push_back(cond);
                    push_trace(cur_pc, ins.op, "Condition error");
                    pc = ins.arg1 + 1;
                    break;
                }
                auto b = to_bool(cond);
                if (!b) {
                    stack.push_back(CellValue::from_error(ErrorCode::ValueError));
                    pc = ins.arg1 + 1;
                    break;
                }
                bool truthy = *b;
                if (!truthy) {
                    pc = ins.arg0;
                }
                if (record_trace) detail = truthy ? "true (fallthrough)" : "false -> jump";
                break;
            }
            case Opcode::FinishIf: {
                if (array_branches.empty() || array_branches.back() != ins.arg0) break;
                array_branches.pop_back();
                CellValue no = std::move(stack.back());
                stack.pop_back();
                CellValue yes = std::move(stack.back());
                stack.pop_back();
                CellValue cond = std::move(stack.back());
                stack.pop_back();
                const uint32_t rows =
                    std::max({cond.array().rows, yes.is_array() ? yes.array().rows : 1U, no.is_array() ? no.array().rows : 1U});
                const uint32_t cols =
                    std::max({cond.array().cols, yes.is_array() ? yes.array().cols : 1U, no.is_array() ? no.array().cols : 1U});
                if (uint64_t(rows) * cols > 1000000) {
                    stack.push_back(CellValue::from_error(ErrorCode::ValueError));
                    break;
                }
                auto element = [](const CellValue& v, uint32_t r, uint32_t c) {
                    if (!v.is_array()) return v;
                    const auto& a = v.array();
                    if (a.rows == 1) r = 0;
                    if (a.cols == 1) c = 0;
                    return r < a.rows && c < a.cols ? a.at(r, c) : CellValue::from_error(ErrorCode::NA);
                };
                std::vector<CellValue> result;
                result.reserve(size_t(rows) * cols);
                for (uint32_t r = 0; r < rows; ++r)
                    for (uint32_t c = 0; c < cols; ++c) {
                        auto test = element(cond, r, c);
                        auto flag = to_bool(test);
                        result.push_back(test.is_error() ? test
                                         : flag          ? element(*flag ? yes : no, r, c)
                                                         : CellValue::from_error(ErrorCode::ValueError));
                    }
                stack.push_back(CellValue::from_array(ArrayValue::make(rows, cols, std::move(result))));
                break;
            }
            case Opcode::Jmp: {
                if (array_branches.empty() || array_branches.back() != cur_pc) pc = ins.arg0;
                break;
            }
            case Opcode::CallFunc: {
                // Legacy opcode (no longer emitted by the compiler); evaluate via the registry
                stack.push_back(CellValue::from_error(ErrorCode::NameError));
                break;
            }
            case Opcode::CallFuncEx: {
                const FuncCallSite& site = formula.call_sites[ins.arg0];
                size_t stack_args = 0;
                for (int32_t src : site.arg_sources) if (src < 0) ++stack_args;
                if (stack.size() < stack_args) { stack.push_back(CellValue::from_error(ErrorCode::ValueError)); break; }
                std::vector<CellValue> popped(stack_args);
                for (size_t i = stack_args; i > 0; --i) {
                    popped[i - 1] = std::move(stack.back());
                    stack.pop_back();
                }
                std::vector<FnArg> args(site.arg_sources.size());
                size_t next_stack = 0;
                for (size_t i = 0; i < site.arg_sources.size(); ++i) {
                    int32_t src = site.arg_sources[i];
                    if (src < 0) {
                        args[i].value = std::move(popped[next_stack++]);
                        continue;
                    }
                    const RangeRefSpec& rr = formula.range_refs[static_cast<size_t>(src)];
                    FnArg& fa = args[i];
                    fa.is_range = true;
                    fa.sheet = rr.sheet.empty() ? ctx.current_sheet : rr.sheet;
                    fa.r0 = rr.start.row;
                    fa.r1 = rr.end.row;
                    fa.c0 = rr.start.col;
                    fa.c1 = rr.end.col;
                    const uint64_t used = ctx.sheet_rows ? ctx.sheet_rows(fa.sheet) : (fa.r1 + 1);
                    if (fa.r1 >= kWholeColumnLastRow) {
                        fa.r1 = std::max<uint64_t>(fa.r0, used == 0 ? 0 : used - 1);
                    }
                    if (used == 0 || used - 1 < fa.r0) {
                        fa.scan_none = true;
                        fa.scan_r1 = fa.r0;
                    } else {
                        fa.scan_r1 = std::min(fa.r1, used - 1);
                    }
                }
                const Fn fid = static_cast<Fn>(site.func_id);
                const FnSpec& spec = spec_of(fid);
                CellValue result;
                bool propagated = false;
                if (spec.auto_errors) {
                    for (const auto& fa : args) {
                        if (!fa.is_range && fa.value.is_error()) {
                            result = fa.value;
                            propagated = true;
                            break;
                        }
                    }
                }
                if (!propagated) {
                    Args view(args, ctx);
                    try {
                        result = invoke_builtin(fid, view, ctx);
                    } catch (...) {
                        result = CellValue::from_error(ErrorCode::ValueError);
                    }
                }
                stack.push_back(result);
                if (record_trace) detail = std::string(spec.name) + "(" + std::to_string(args.size()) + " args) -> " + result.to_display_string(true);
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
                std::vector<CellValue> val_args;
                val_args.reserve(args.size() - 2);
                bool arg_err = false;
                for (size_t i = 2; i < args.size(); ++i) {
                    if (args[i].is_error()) { stack.push_back(args[i]); arg_err = true; break; }
                    val_args.push_back(std::move(args[i]));
                }
                if (arg_err) break;
                if (!ctx.call_wasm) {
                    stack.push_back(CellValue::from_error(ErrorCode::SecurityBlocked));
                    break;
                }
                const auto& mod = std::get<std::string>(args[0].data);
                const auto& fn = std::get<std::string>(args[1].data);
                CellValue r = ctx.call_wasm(mod, fn, val_args);
                stack.push_back(r);
                if (record_trace) detail = (mod.empty() ? ("WASM." + fn) : (mod + "::" + fn)) + " -> " + r.to_display_string();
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

// ============================================================================
// Reference rewriting (text level, mirrors the tokenizer's reference rules)
// ============================================================================
std::string format_ref_part(const RefPart& p) {
    std::string s;
    if (p.col_abs) s.push_back('$');
    s += col_letters(p.col);
    if (p.row_abs) s.push_back('$');
    s += std::to_string(p.row + 1);
    return s;
}

std::string format_col_part(const RefPart& p) {
    std::string s;
    if (p.col_abs) s.push_back('$');
    s += col_letters(p.col);
    return s;
}

std::string format_parsed_ref(const ParsedRef& r) {
    std::string s;
    if (r.sheet) s = quote_sheet_name_if_needed(*r.sheet) + "!";
    if (r.whole_column) {
        s += format_col_part(r.a) + ":" + format_col_part(r.b);
    } else {
        s += format_ref_part(r.a);
        if (r.is_range) s += ":" + format_ref_part(r.b);
    }
    return s;
}

size_t ident_word_end(std::string_view f, size_t pos) {
    size_t j = pos;
    while (j < f.size() && is_ident_char(static_cast<unsigned char>(f[j]))) ++j;
    return j;
}

} // namespace

std::string quote_sheet_name_if_needed(std::string_view name) {
    bool needs = name.empty() || std::isdigit(static_cast<unsigned char>(name[0])) || CellCoord::from_a1(name).has_value();
    for (char ch : name) {
        unsigned char u = static_cast<unsigned char>(ch);
        if (!(std::isalnum(u) || ch == '_' || u >= 0x80)) needs = true;
    }
    if (!needs) {
        std::string up = ascii_upper(name);
        if (up == "TRUE" || up == "FALSE") needs = true;
    }
    if (!needs) return std::string(name);
    std::string out = "'";
    for (char ch : name) {
        if (ch == '\'') out += "''";
        else out.push_back(ch);
    }
    out += "'";
    return out;
}

std::string rewrite_formula_refs(std::string_view f, const RefRewriter& fn, bool excel_spills) {
    std::string out;
    out.reserve(f.size() + 8);
    size_t i = 0;
    const size_t n = f.size();

    // Attempts to parse a reference whose cell part starts at `pos`; `start` is where the
    // whole token (including any sheet prefix) begins. On success emits and advances i.
    auto emit_ref = [&](size_t start, std::optional<std::string> sheet, size_t pos) -> bool {
        size_t w1_end = ident_word_end(f, pos);
        if (w1_end == pos) return false;
        if (w1_end < n && f[w1_end] == '(') return false;
        std::string_view w1 = f.substr(pos, w1_end - pos);
        ParsedRef ref;
        ref.sheet = std::move(sheet);
        size_t end = w1_end;
        if (auto p1 = parse_ref_part(w1)) {
            ref.a = *p1;
            if (w1_end < n && f[w1_end] == ':') {
                size_t w2_end = ident_word_end(f, w1_end + 1);
                if (auto p2 = parse_ref_part(f.substr(w1_end + 1, w2_end - w1_end - 1))) {
                    ref.b = *p2;
                    ref.is_range = true;
                    end = w2_end;
                }
            }
        } else if (auto c1 = parse_col_letters(w1); c1 && w1_end < n && f[w1_end] == ':') {
            size_t w2_end = ident_word_end(f, w1_end + 1);
            auto c2 = parse_col_letters(f.substr(w1_end + 1, w2_end - w1_end - 1));
            if (!c2) return false;
            ref.whole_column = true;
            ref.is_range = true;
            ref.a.col = c1->first;
            ref.a.col_abs = c1->second;
            ref.b.col = c2->first;
            ref.b.col_abs = c2->second;
            end = w2_end;
        } else {
            return false;
        }
        const bool spill = !ref.is_range && end < n && f[end] == '#';
        auto replaced = fn(ref);
        if (spill && replaced && excel_spills) out += "_xlfn.ANCHORARRAY(";
        if (!replaced) out += "#REF!";
        else if (*replaced == ref) out.append(f.substr(start, end - start));
        else out += format_parsed_ref(*replaced);
        if (spill && replaced) out += excel_spills ? ")" : "#";
        i = end + spill;
        return true;
    };

    while (i < n) {
        const unsigned char c = static_cast<unsigned char>(f[i]);
        if (c == '"') {
            size_t j = i + 1;
            while (j < n) {
                if (f[j] == '"' && j + 1 < n && f[j + 1] == '"') { j += 2; continue; }
                if (f[j] == '"') { ++j; break; }
                ++j;
            }
            out.append(f.substr(i, j - i));
            i = j;
            continue;
        }
        if (c == '\'') {
            size_t j = i + 1;
            std::string name;
            bool closed = false;
            while (j < n) {
                if (f[j] == '\'') {
                    if (j + 1 < n && f[j + 1] == '\'') { name.push_back('\''); j += 2; continue; }
                    closed = true;
                    ++j;
                    break;
                }
                name.push_back(f[j++]);
            }
            if (closed && j < n && f[j] == '!') {
                if (emit_ref(i, name, j + 1)) continue;
            }
            out.append(f.substr(i, j - i));
            i = j;
            continue;
        }
        if (c == '#') {
            size_t j = scan_error_literal(f, i);
            out.append(f.substr(i, j - i));
            i = j;
            continue;
        }
        if (c == '[') {
            // A structured reference names a column, never a cell: copy it unchanged
            size_t j = i + 1;
            int depth = 1;
            while (j < n && depth > 0) {
                if (f[j] == '\'' && j + 1 < n) { j += 2; continue; }
                if (f[j] == '[') ++depth;
                else if (f[j] == ']') --depth;
                ++j;
            }
            out.append(f.substr(i, j - i));
            i = j;
            continue;
        }
        if (std::isdigit(c) || (c == '.' && i + 1 < n && std::isdigit(static_cast<unsigned char>(f[i + 1])))) {
            size_t j = scan_number(f, i);
            out.append(f.substr(i, j - i));
            i = j;
            continue;
        }
        if (is_ident_start(c)) {
            size_t j = ident_word_end(f, i);
            std::string_view word = f.substr(i, j - i);
            if (j < n && f[j] == '[') { // Table[Column]: the table is a sheet name, not a reference
                out.append(word);
                i = j;
                continue;
            }
            if (j < n && f[j] == '(') {
                out.append(word);
                i = j;
                continue;
            }
            if (j < n && f[j] == '!') {
                if (emit_ref(i, std::string(word), j + 1)) continue;
                out.append(word);
                i = j;
                continue;
            }
            if (emit_ref(i, std::nullopt, i)) continue;
            out.append(word);
            i = j;
            continue;
        }
        out.push_back(static_cast<char>(c));
        ++i;
    }
    return out;
}

std::string formula_after_row_insert(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    uint64_t at_row, uint64_t count) {
    return rewrite_formula_refs(formula, [&](const ParsedRef& r) -> std::optional<ParsedRef> {
        std::string_view eff = r.sheet ? std::string_view(*r.sheet) : host_sheet;
        if (r.whole_column || !iequals(eff, target_sheet)) return r;
        ParsedRef o = r;
        if (o.a.row >= at_row) o.a.row += count;
        if (o.is_range && o.b.row >= at_row) o.b.row += count;
        return o;
    });
}

std::string formula_after_row_delete(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    uint64_t at_row, uint64_t count) {
    const uint64_t d = at_row;
    const uint64_t e = at_row + count;
    return rewrite_formula_refs(formula, [&](const ParsedRef& r) -> std::optional<ParsedRef> {
        std::string_view eff = r.sheet ? std::string_view(*r.sheet) : host_sheet;
        if (r.whole_column || !iequals(eff, target_sheet)) return r;
        ParsedRef o = r;
        if (!o.is_range) {
            if (o.a.row >= d && o.a.row < e) return std::nullopt;
            if (o.a.row >= e) o.a.row -= count;
            return o;
        }
        RefPart lo = o.a, hi = o.b;
        if (lo.row > hi.row) std::swap(lo.row, hi.row), std::swap(lo.row_abs, hi.row_abs);
        const bool lo_in = lo.row >= d && lo.row < e;
        const bool hi_in = hi.row >= d && hi.row < e;
        if (lo_in && hi_in) return std::nullopt;
        uint64_t new_lo = lo.row < d ? lo.row : (lo.row >= e ? lo.row - count : d);
        uint64_t new_hi = 0;
        if (hi.row < d) new_hi = hi.row;
        else if (hi.row >= e) new_hi = hi.row - count;
        else new_hi = d - 1; // d > lo.row here, so d >= 1
        if (new_hi < new_lo) return std::nullopt;
        lo.row = new_lo;
        hi.row = new_hi;
        o.a = lo;
        o.b = hi;
        return o;
    });
}

namespace {
// Splits the text inside a structured reference's brackets into a prefix ("@", "@[", "[#This Row],[")
// the column name (unescaped) and a suffix ("]" ...), so the name can be replaced in place
struct StructParts {
    std::string prefix, column, suffix;
    bool at = false;
};
std::optional<StructParts> split_struct(std::string_view inner) {
    StructParts parts;
    std::string_view body = inner;
    const std::string upper = ascii_upper(body);
    if (upper.rfind("[#THIS ROW],", 0) == 0) {
        parts.at = true;
        parts.prefix = std::string(body.substr(0, 12));
        body = body.substr(12);
    } else if (!body.empty() && body.front() == '@') {
        parts.at = true;
        parts.prefix = "@";
        body = body.substr(1);
    }
    if (body.size() >= 2 && body.front() == '[' && body.back() == ']') {
        parts.prefix += "[";
        parts.suffix = "]";
        body = body.substr(1, body.size() - 2);
    }
    if (body.empty() || body.front() == '#') return std::nullopt;
    for (size_t k = 0; k < body.size(); ++k) {
        if (body[k] == '\'' && k + 1 < body.size()) { parts.column.push_back(body[++k]); continue; }
        if (body[k] == '[' || body[k] == ']') return std::nullopt;
        parts.column.push_back(body[k]);
    }
    return parts;
}
std::string escape_struct_name(std::string_view name) {
    std::string out;
    for (char ch : name) {
        if (ch == '[' || ch == ']' || ch == '#' || ch == '\'') out.push_back('\'');
        out.push_back(ch);
    }
    return out;
}
// Visits Table[...] / [...] groups outside string literals. The callback gets the table (empty when
// none) and the bracket contents and returns the replacement text for the whole group, or nullopt
template <class F>
std::string map_struct_refs(std::string_view f, F&& fn) {
    std::string out;
    size_t i = 0;
    const size_t n = f.size();
    while (i < n) {
        const unsigned char c = static_cast<unsigned char>(f[i]);
        if (c == '"') {
            size_t j = i + 1;
            while (j < n) {
                if (f[j] == '"' && j + 1 < n && f[j + 1] == '"') { j += 2; continue; }
                if (f[j] == '"') { ++j; break; }
                ++j;
            }
            out.append(f.substr(i, j - i));
            i = j;
            continue;
        }
        std::string table;
        size_t start = i;
        size_t bracket = std::string_view::npos;
        if (c == '\'') {
            size_t j = i + 1;
            while (j < n) {
                if (f[j] == '\'' && j + 1 < n && f[j + 1] == '\'') { table.push_back('\''); j += 2; continue; }
                if (f[j] == '\'') { ++j; break; }
                table.push_back(f[j++]);
            }
            if (j < n && f[j] == '[') bracket = j;
            else { out.append(f.substr(i, j - i)); i = j; continue; }
        } else if (is_ident_start(c)) {
            size_t j = ident_word_end(f, i);
            if (j < n && f[j] == '[') {
                table = std::string(f.substr(i, j - i));
                bracket = j;
            } else {
                out.append(f.substr(i, j - i));
                i = j;
                continue;
            }
        } else if (c == '[') {
            bracket = i;
        } else {
            out.push_back(static_cast<char>(c));
            ++i;
            continue;
        }
        size_t j = bracket + 1;
        int depth = 1;
        while (j < n && depth > 0) {
            if (f[j] == '\'' && j + 1 < n) { j += 2; continue; }
            if (f[j] == '[') ++depth;
            else if (f[j] == ']') --depth;
            ++j;
        }
        if (depth != 0) { out.append(f.substr(start)); break; }
        const std::string_view inner = f.substr(bracket + 1, j - bracket - 2);
        if (auto rep = fn(table, inner)) out += *rep;
        else out.append(f.substr(start, j - start));
        i = j;
    }
    return out;
}
} // namespace

std::string formula_after_column_rename(std::string_view formula, std::string_view host_sheet, std::string_view sheet,
                                        std::string_view old_name, std::string_view new_name) {
    return map_struct_refs(formula, [&](const std::string& table, std::string_view inner) -> std::optional<std::string> {
        const std::string_view target = table.empty() ? host_sheet : std::string_view(table);
        if (!iequals(target, sheet)) return std::nullopt;
        auto parts = split_struct(inner);
        if (!parts || !iequals(parts->column, old_name)) return std::nullopt;
        std::string lead;
        if (!table.empty()) lead = quote_sheet_name_if_needed(table);
        return lead + "[" + parts->prefix + escape_struct_name(new_name) + parts->suffix + "]";
    });
}

std::string expand_structured_refs(std::string_view formula, const NameScope& scope, std::optional<uint64_t> host_row) {
    return map_struct_refs(formula, [&](const std::string& table, std::string_view inner) -> std::optional<std::string> {
        auto parts = split_struct(inner);
        if (!parts || !scope.column_index) return std::nullopt;
        const std::string sheet = table.empty() ? scope.host_sheet : table;
        auto col = scope.column_index(sheet, parts->column);
        if (!col) return std::nullopt;
        std::string letters = CellCoord{0, *col}.to_a1();
        letters.pop_back(); // drop the row number
        std::string lead;
        if (!table.empty()) lead = quote_sheet_name_if_needed(table) + "!";
        if (parts->at && host_row) return lead + letters + std::to_string(*host_row + 1);
        return lead + "$" + letters + ":$" + letters;
    });
}

std::set<std::string> lambda_parameter_names(std::string_view formula) {
    std::set<std::string> out;
    std::string perr;
    auto ast = parse_formula_ast(formula, perr);
    if (!ast) return out;
    std::vector<const AstNode*> todo{ast.get()};
    while (!todo.empty()) {
        const AstNode* n = todo.back();
        todo.pop_back();
        if (n->kind == AstNode::Kind::Call && !n->children.empty()) {
            if (n->op == "LET") {
                for (size_t i = 0; i + 1 < n->children.size(); i += 2)
                    if (n->children[i]->kind == AstNode::Kind::Name) out.insert(n->children[i]->op);
            } else if (n->op == "LAMBDA") {
                for (size_t i = 0; i + 1 < n->children.size(); ++i)
                    if (n->children[i]->kind == AstNode::Kind::Name) out.insert(n->children[i]->op);
            }
        }
        for (const auto& ch : n->children) todo.push_back(ch.get());
    }
    return out;
}

bool valid_defined_name(std::string_view name) {
    if (name.empty() || name.size() > 255) return false;
    const auto first = static_cast<unsigned char>(name.front());
    if (!(std::isalpha(first) || first == '_' || first == '\\' || first >= 0x80)) return false;
    for (unsigned char ch : name)
        if (!(std::isalnum(ch) || ch == '_' || ch == '.' || ch == '\\' || ch >= 0x80)) return false;
    const std::string up = ascii_upper(name);
    if (up == "R" || up == "C" || up == "TRUE" || up == "FALSE") return false;
    if (parse_ref_part(name) || parse_col_letters(name)) return false; // A1, XFD, $B$2
    if (find_function(up) || up == "LET" || up == "LAMBDA" || up == "IF" || up.rfind("WASM", 0) == 0) return false;
    return true;
}

std::string formula_after_rows_delete(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    const std::vector<uint64_t>& rows_asc) {
    auto deleted = [&](uint64_t r) { return std::binary_search(rows_asc.begin(), rows_asc.end(), r); };
    auto mapped = [&](uint64_t r) {
        return r - static_cast<uint64_t>(std::lower_bound(rows_asc.begin(), rows_asc.end(), r) - rows_asc.begin());
    };
    return rewrite_formula_refs(formula, [&](const ParsedRef& r) -> std::optional<ParsedRef> {
        std::string_view eff = r.sheet ? std::string_view(*r.sheet) : host_sheet;
        if (r.whole_column || !iequals(eff, target_sheet)) return r;
        ParsedRef o = r;
        if (!o.is_range) {
            if (deleted(o.a.row)) return std::nullopt;
            o.a.row = mapped(o.a.row);
            return o;
        }
        RefPart lo = o.a, hi = o.b;
        if (lo.row > hi.row) std::swap(lo.row, hi.row), std::swap(lo.row_abs, hi.row_abs);
        // First and last surviving rows inside the range (each deleted row skipped is one step)
        uint64_t first = lo.row, last = hi.row;
        while (first <= last && deleted(first)) ++first;
        while (last >= first && deleted(last)) {
            if (last == 0) break;
            --last;
        }
        if (first > last || deleted(first)) return std::nullopt; // every row of the range is gone
        lo.row = mapped(first);
        hi.row = mapped(last);
        o.a = lo;
        o.b = hi;
        return o;
    });
}

std::string formula_after_sheet_rename(std::string_view formula, std::string_view old_name, std::string_view new_name) {
    return rewrite_formula_refs(formula, [&](const ParsedRef& r) -> std::optional<ParsedRef> {
        if (!r.sheet || !iequals(*r.sheet, old_name)) return r;
        ParsedRef o = r;
        o.sheet = std::string(new_name);
        return o;
    });
}

std::string formula_after_sheet_delete(std::string_view formula, std::string_view deleted_sheet) {
    return rewrite_formula_refs(formula, [&](const ParsedRef& r) -> std::optional<ParsedRef> {
        if (r.sheet && iequals(*r.sheet, deleted_sheet)) return std::nullopt;
        return r;
    });
}

std::string offset_formula(std::string_view formula, int64_t drow, int64_t dcol) {
    if (drow == 0 && dcol == 0) return std::string(formula);
    return rewrite_formula_refs(formula, [&](const ParsedRef& r) -> std::optional<ParsedRef> {
        ParsedRef o = r;
        auto shift = [&](RefPart& p) -> bool {
            if (!o.whole_column && !p.row_abs) {
                int64_t nr = static_cast<int64_t>(p.row) + drow;
                if (nr < 0) return false;
                p.row = static_cast<uint64_t>(nr);
            }
            if (!p.col_abs) {
                int64_t nc = static_cast<int64_t>(p.col) + dcol;
                if (nc < 0 || nc > 16383) return false;
                p.col = static_cast<uint32_t>(nc);
            }
            return true;
        };
        if (!shift(o.a)) return std::nullopt;
        if (o.is_range && !shift(o.b)) return std::nullopt;
        return o;
    });
}

std::optional<CellValue> convert_currency_value(
    const CellValue& amount, CurrencyCode from, CurrencyCode to,
    const ExchangeRateTable& table, std::optional<IsoDate> on) {
    if (!amount.is_numeric()) return std::nullopt;
    const Unit target = Unit::currency_unit(to);
    if (amount.is_double()) {
        // Inexact input stays inexact (a double result), but the rate math still runs in Decimal128
        const double x = *amount.as_double();
        if (auto dx = Decimal128::from_double(x)) {
            if (auto conv = table.convert(*dx, from, to, on)) return CellValue::from_double(conv->amount.to_double(), target);
        }
        auto unit_rate = table.convert(Decimal128::from_int64(1000000000), from, to, on);
        if (!unit_rate) return std::nullopt;
        return CellValue::from_double(x * (unit_rate->amount.to_double() / 1e9), target);
    }
    auto exact = amount.as_decimal();
    if (!exact) return std::nullopt;
    auto conv = table.convert(*exact, from, to, on);
    if (!conv) return std::nullopt;
    return CellValue::from_decimal(conv->amount, target);
}

std::vector<std::string> builtin_function_names() {
    std::vector<std::string> names = {"IF", "WASM"};
    for (const auto& f : kFunctions) names.emplace_back(f.name);
    std::sort(names.begin(), names.end());
    names.erase(std::unique(names.begin(), names.end()), names.end());
    return names;
}

namespace {
std::unique_ptr<AstNode> parse_formula_ast(std::string_view text, std::string& error) {
    std::string_view expr_sv = trim_sv(text);
    if (!expr_sv.empty() && expr_sv.front() == '=') expr_sv.remove_prefix(1);
    if (trim_sv(expr_sv).empty()) {
        error = "Empty formula";
        return nullptr;
    }
    Parser parser(tokenize(expr_sv));
    auto ast = parser.parse_expr();
    if (!ast || !parser.error.empty() || !parser.at_end()) {
        error = parser.error.empty() ? "Unexpected trailing tokens in formula" : parser.error;
        return nullptr;
    }
    return ast;
}
} // namespace

std::shared_ptr<const CompiledFormula> FormulaCompiler::compile(std::string_view raw_formula, const NameScope* scope) {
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
    ctx.scope = scope;
    ctx.out.raw_formula = res->raw_formula;
    ctx.out.may_spill = may_return_array(*ast);
    if (!ctx.emit_node(*ast)) {
        res->error_msg = ctx.out.error_msg;
        res->fail_code = ctx.out.fail_code;
        res->uses_names = ctx.out.uses_names || ctx.out.fail_code == ErrorCode::NameError;
        return res;
    }
    ctx.out.code.push_back({Opcode::Halt, 0, 0});
    ctx.out.compile_ok = true;
    *res = std::move(ctx.out);
    return res;
}

namespace {
CellValue top_left(CellValue v) {
    if (!v.is_array()) return v;
    const ArrayValue& av = v.array();
    return av.cells.empty() ? CellValue::empty() : av.cells[0];
}
} // namespace

CellValue FormulaVM::evaluate(const CompiledFormula& formula, const EvalContext& ctx) {
    return top_left(run_vm(formula, ctx, false).value);
}

CellValue FormulaVM::evaluate_array(const CompiledFormula& formula, const EvalContext& ctx) {
    return run_vm(formula, ctx, false).value;
}

DebugEvalResult FormulaVM::evaluate_with_trace(const CompiledFormula& formula, const EvalContext& ctx) {
    DebugEvalResult r = run_vm(formula, ctx, true);
    r.value = top_left(std::move(r.value));
    return r;
}

std::string formula_after_col_insert(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    uint32_t at_col, uint32_t count) {
    return rewrite_formula_refs(formula, [&](const ParsedRef& r) -> std::optional<ParsedRef> {
        std::string_view eff = r.sheet ? std::string_view(*r.sheet) : host_sheet;
        if (!iequals(eff, target_sheet)) return r;
        ParsedRef o = r;
        if (o.a.col >= at_col) o.a.col += count;
        if (o.is_range && o.b.col >= at_col) o.b.col += count;
        return o;
    });
}

std::string formula_after_col_delete(
    std::string_view formula, std::string_view host_sheet, std::string_view target_sheet,
    uint32_t at_col, uint32_t count) {
    const uint32_t d = at_col;
    const uint32_t e = at_col + count;
    return rewrite_formula_refs(formula, [&](const ParsedRef& r) -> std::optional<ParsedRef> {
        std::string_view eff = r.sheet ? std::string_view(*r.sheet) : host_sheet;
        if (!iequals(eff, target_sheet)) return r;
        ParsedRef o = r;
        if (!o.is_range) {
            if (o.a.col >= d && o.a.col < e) return std::nullopt;
            if (o.a.col >= e) o.a.col -= count;
            return o;
        }
        RefPart lo = o.a, hi = o.b;
        if (lo.col > hi.col) std::swap(lo.col, hi.col), std::swap(lo.col_abs, hi.col_abs);
        const bool lo_in = lo.col >= d && lo.col < e;
        const bool hi_in = hi.col >= d && hi.col < e;
        if (lo_in && hi_in) return std::nullopt;
        uint32_t new_lo = lo.col < d ? lo.col : (lo.col >= e ? lo.col - count : d);
        uint32_t new_hi = hi.col < d ? hi.col : (hi.col >= e ? hi.col - count : d - 1);
        if (new_hi < new_lo) return std::nullopt;
        lo.col = new_lo;
        hi.col = new_hi;
        o.a = lo;
        o.b = hi;
        return o;
    });
}

bool criteria_text_matches(std::string_view criterion, const CellValue& v) {
    size_t start = 0;
    while (true) {
        size_t bar = criterion.find('|', start);
        std::string_view part = criterion.substr(start, bar == std::string_view::npos ? std::string_view::npos : bar - start);
        Criterion cr = build_criterion(CellValue::from_string(std::string(trim_sv(part))));
        if (criterion_matches(cr, v)) return true;
        if (bar == std::string_view::npos) return false;
        start = bar + 1;
    }
}

std::optional<size_t> format_fill_position(const CellValue& v, std::string_view pattern) {
    if (pattern.find('*') == std::string_view::npos || !v.is_numeric() || looks_like_date_format(std::string(pattern)))
        return std::nullopt;
    const auto n = v.as_double();
    if (!n) return std::nullopt;
    size_t pos = std::string::npos;
    (void)format_number_pattern(*n, pattern, &pos);
    if (pos == std::string::npos) return std::nullopt;
    return pos;
}

std::string format_with_pattern(const CellValue& v, std::string_view pattern) {
    if (pattern.empty() || v.is_error() || v.is_string() || v.is_empty() || v.is_bool()) return v.to_display_string(true);
    CellValue r = fn_text(v, std::string(pattern));
    if (!r.is_string()) return v.to_display_string(true);
    std::string out = std::get<std::string>(r.data);
    std::string u = v.unit.to_string();
    if (!u.empty() && v.is_numeric() && pattern.find('%') == std::string_view::npos) out += " " + u;
    return out;
}

} // namespace aegis
