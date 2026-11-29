#include "core/sql_engine.hpp"
#include "core/workbook.hpp"

#include <algorithm>
#include <cctype>
#include <charconv>
#include <chrono>
#include <cmath>
#include <map>
#include <memory>
#include <set>
#include <unordered_map>

namespace aegis {

namespace {

// ============================================================================
// SQL Tokenizer
// ============================================================================
enum class SqlTokKind {
    End,
    Ident,
    String,
    Number,
    Star,
    Comma,
    Dot,
    LParen,
    RParen,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Semicolon,
    Invalid
};

struct SqlToken {
    SqlTokKind kind = SqlTokKind::End;
    std::string text;
    std::string upper;
};

std::vector<SqlToken> tokenize_sql(std::string_view src) {
    std::vector<SqlToken> out;
    size_t i = 0;
    while (i < src.size()) {
        char c = src[i];
        if (std::isspace(static_cast<unsigned char>(c))) {
            ++i;
            continue;
        }
        if (c == '\'' || c == '"') {
            char quote = c;
            ++i;
            std::string s;
            bool closed = false;
            while (i < src.size()) {
                if (src[i] == quote && i + 1 < src.size() && src[i + 1] == quote) {
                    s.push_back(quote);
                    i += 2;
                } else if (src[i] == quote) {
                    closed = true;
                    ++i;
                    break;
                } else {
                    s.push_back(src[i++]);
                }
            }
            if (!closed) {
                out.push_back({SqlTokKind::Invalid, "Unterminated SQL string literal", ""});
                return out;
            }
            out.push_back({quote == '\'' ? SqlTokKind::String : SqlTokKind::Ident, s, ascii_upper(s)});
            continue;
        }
        if (std::isdigit(static_cast<unsigned char>(c)) ||
            (c == '-' && i + 1 < src.size() && std::isdigit(static_cast<unsigned char>(src[i + 1])))) {
            size_t start = i++;
            bool seen_dot = false;
            while (i < src.size() && (std::isdigit(static_cast<unsigned char>(src[i])) || (src[i] == '.' && !seen_dot))) {
                if (src[i] == '.') seen_dot = true;
                ++i;
            }
            std::string t(src.substr(start, i - start));
            out.push_back({SqlTokKind::Number, t, t});
            continue;
        }
        if (std::isalpha(static_cast<unsigned char>(c)) || c == '_') {
            size_t start = i;
            while (i < src.size() && (std::isalnum(static_cast<unsigned char>(src[i])) || src[i] == '_')) {
                ++i;
            }
            std::string t(src.substr(start, i - start));
            out.push_back({SqlTokKind::Ident, t, ascii_upper(t)});
            continue;
        }
        if (c == '<') {
            if (i + 1 < src.size() && src[i + 1] == '=') { out.push_back({SqlTokKind::Le, "<=", "<="}); i += 2; }
            else if (i + 1 < src.size() && src[i + 1] == '>') { out.push_back({SqlTokKind::Ne, "<>", "<>"}); i += 2; }
            else { out.push_back({SqlTokKind::Lt, "<", "<"}); ++i; }
            continue;
        }
        if (c == '>') {
            if (i + 1 < src.size() && src[i + 1] == '=') { out.push_back({SqlTokKind::Ge, ">=", ">="}); i += 2; }
            else { out.push_back({SqlTokKind::Gt, ">", ">"}); ++i; }
            continue;
        }
        if (c == '!' && i + 1 < src.size() && src[i + 1] == '=') {
            out.push_back({SqlTokKind::Ne, "!=", "!="});
            i += 2;
            continue;
        }
        if (c == '=') { out.push_back({SqlTokKind::Eq, "=", "="}); ++i; continue; }
        if (c == '*') { out.push_back({SqlTokKind::Star, "*", "*"}); ++i; continue; }
        if (c == ',') { out.push_back({SqlTokKind::Comma, ",", ","}); ++i; continue; }
        if (c == '.') { out.push_back({SqlTokKind::Dot, ".", "."}); ++i; continue; }
        if (c == '(') { out.push_back({SqlTokKind::LParen, "(", "("}); ++i; continue; }
        if (c == ')') { out.push_back({SqlTokKind::RParen, ")", ")"}); ++i; continue; }
        if (c == ';') { out.push_back({SqlTokKind::Semicolon, ";", ";"}); ++i; continue; }

        out.push_back({SqlTokKind::Invalid, std::string("Unexpected SQL token: ") + c, ""});
        return out;
    }
    out.push_back({SqlTokKind::End, "", ""});
    return out;
}

// ============================================================================
// SQL Query AST
// ============================================================================
struct ColRef {
    std::string table; // optional alias or sheet name
    std::string col;

    std::string full_name() const {
        return table.empty() ? col : (table + "." + col);
    }
};

struct SelectItem {
    bool is_star = false;
    std::string agg_func; // empty, SUM, AVG, MIN, MAX, COUNT
    bool count_star = false;
    ColRef ref;
    std::string alias;
};

struct JoinClause {
    bool is_left = false;
    std::string sheet;
    std::string alias;
    ColRef left_key;
    ColRef right_key;
};

struct WhereExpr {
    enum class Kind { And, Or, Not, Cmp, Like, IsNull, IsNumeric };
    Kind kind = Kind::Cmp;
    bool is_not_null = false;
    bool lhs_try_num = false;
    std::string op; // =, !=, <, <=, >, >=
    ColRef lhs;
    bool rhs_is_col = false;
    ColRef rhs_col;
    CellValue rhs_lit{};
    std::string like_pattern;
    std::unique_ptr<WhereExpr> left;
    std::unique_ptr<WhereExpr> right;
};

struct OrderByItem {
    ColRef ref;
    bool desc = false;
};

struct ParsedQuery {
    std::vector<SelectItem> select_items;
    std::string from_sheet;
    std::string from_alias;
    std::vector<JoinClause> joins;
    std::unique_ptr<WhereExpr> where;
    std::vector<ColRef> group_by;
    std::vector<OrderByItem> order_by;
    std::optional<size_t> limit;
    size_t offset = 0;
};

class SqlParser {
public:
    explicit SqlParser(std::vector<SqlToken> toks) : toks_(std::move(toks)) {}

    std::string error;

    // The WHERE tree is built, evaluated and destroyed recursively: bound both its nesting
    // ("((((", "NOT NOT ...") and the length of AND/OR chains so hostile queries cannot
    // exhaust the stack.
    static constexpr int kMaxNesting = 64;
    static constexpr size_t kMaxTerms = 1000;

    std::optional<ParsedQuery> parse() {
        if (!match_kw("SELECT")) {
            error = "SQL query must start with SELECT";
            return std::nullopt;
        }
        ParsedQuery q;
        // Parse SELECT list
        while (true) {
            SelectItem item;
            if (peek().kind == SqlTokKind::Star) {
                advance();
                item.is_star = true;
            } else if (peek().kind == SqlTokKind::Ident && peek(1).kind == SqlTokKind::LParen) {
                std::string fn = advance().upper;
                if (fn != "SUM" && fn != "AVG" && fn != "MIN" && fn != "MAX" && fn != "COUNT") {
                    error = "Unsupported SQL aggregate function: " + fn;
                    return std::nullopt;
                }
                item.agg_func = fn;
                advance(); // '('
                if (fn == "COUNT" && peek().kind == SqlTokKind::Star) {
                    advance();
                    item.count_star = true;
                } else {
                    auto r = parse_col_ref();
                    if (!r) return std::nullopt;
                    item.ref = *r;
                }
                if (peek().kind != SqlTokKind::RParen) {
                    error = "Expected ')' after aggregate argument";
                    return std::nullopt;
                }
                advance();
            } else {
                auto r = parse_col_ref();
                if (!r) return std::nullopt;
                item.ref = *r;
            }

            if (match_kw("AS")) {
                if (peek().kind != SqlTokKind::Ident) {
                    error = "Expected alias after AS";
                    return std::nullopt;
                }
                item.alias = advance().text;
            } else if (!item.is_star && peek().kind == SqlTokKind::Ident && !is_clause_kw(peek().upper)) {
                item.alias = advance().text;
            }
            q.select_items.push_back(std::move(item));

            if (peek().kind == SqlTokKind::Comma) {
                advance();
                continue;
            }
            break;
        }

        if (!match_kw("FROM")) {
            error = "Expected FROM clause";
            return std::nullopt;
        }
        if (peek().kind != SqlTokKind::Ident) {
            error = "Expected sheet name after FROM";
            return std::nullopt;
        }
        q.from_sheet = advance().text;
        if (match_kw("AS")) {
            if (peek().kind != SqlTokKind::Ident) { error = "Expected alias after AS"; return std::nullopt; }
            q.from_alias = advance().text;
        } else if (peek().kind == SqlTokKind::Ident && !is_clause_kw(peek().upper)) {
            q.from_alias = advance().text;
        }

        // JOIN clauses
        while (peek().upper == "INNER" || peek().upper == "LEFT" || peek().upper == "JOIN") {
            JoinClause jc;
            if (match_kw("LEFT")) {
                jc.is_left = true;
                match_kw("OUTER");
            } else {
                match_kw("INNER");
            }
            if (!match_kw("JOIN")) {
                error = "Expected JOIN";
                return std::nullopt;
            }
            if (peek().kind != SqlTokKind::Ident) {
                error = "Expected sheet name after JOIN";
                return std::nullopt;
            }
            jc.sheet = advance().text;
            if (match_kw("AS")) {
                if (peek().kind != SqlTokKind::Ident) { error = "Expected alias"; return std::nullopt; }
                jc.alias = advance().text;
            } else if (peek().kind == SqlTokKind::Ident && !is_clause_kw(peek().upper) && peek().upper != "ON") {
                jc.alias = advance().text;
            }
            if (!match_kw("ON")) {
                error = "Expected ON in JOIN clause";
                return std::nullopt;
            }
            auto lk = parse_col_ref();
            if (!lk) return std::nullopt;
            if (peek().kind != SqlTokKind::Eq) {
                error = "JOIN ON supports '=' equality join";
                return std::nullopt;
            }
            advance();
            auto rk = parse_col_ref();
            if (!rk) return std::nullopt;
            jc.left_key = *lk;
            jc.right_key = *rk;
            q.joins.push_back(std::move(jc));
        }

        // WHERE
        if (match_kw("WHERE")) {
            q.where = parse_or();
            if (!q.where) return std::nullopt;
        }

        // GROUP BY
        if (match_kw("GROUP")) {
            if (!match_kw("BY")) { error = "Expected BY after GROUP"; return std::nullopt; }
            while (true) {
                auto r = parse_col_ref();
                if (!r) return std::nullopt;
                q.group_by.push_back(*r);
                if (peek().kind == SqlTokKind::Comma) { advance(); continue; }
                break;
            }
        }

        // ORDER BY
        if (match_kw("ORDER")) {
            if (!match_kw("BY")) { error = "Expected BY after ORDER"; return std::nullopt; }
            while (true) {
                auto r = parse_col_ref();
                if (!r) return std::nullopt;
                OrderByItem ob;
                ob.ref = *r;
                if (match_kw("DESC")) ob.desc = true;
                else match_kw("ASC");
                q.order_by.push_back(std::move(ob));
                if (peek().kind == SqlTokKind::Comma) { advance(); continue; }
                break;
            }
        }

        // LIMIT / OFFSET
        // Checked conversion: std::stoull would throw out of the parser on "LIMIT 99999999999999999999"
        auto count_literal = [&](const char* clause, auto& out) {
            if (peek().kind != SqlTokKind::Number) {
                error = std::string("Expected integer after ") + clause;
                return false;
            }
            const std::string text = advance().text;
            uint64_t v = 0;
            auto [p, ec] = std::from_chars(text.data(), text.data() + text.size(), v);
            if (ec != std::errc{} || p != text.data() + text.size()) {
                error = std::string(clause) + " must be a whole number below 2^64";
                return false;
            }
            out = static_cast<size_t>(v);
            return true;
        };
        if (match_kw("LIMIT") && !count_literal("LIMIT", q.limit)) return std::nullopt;
        if (match_kw("OFFSET") && !count_literal("OFFSET", q.offset)) return std::nullopt;

        if (peek().kind == SqlTokKind::Semicolon) advance();
        if (peek().kind != SqlTokKind::End) {
            error = "Unexpected SQL token: '" + peek().text + "'";
            return std::nullopt;
        }
        return q;
    }

private:
    std::vector<SqlToken> toks_;
    size_t pos_ = 0;

    const SqlToken& peek(size_t off = 0) const {
        if (pos_ + off >= toks_.size()) return toks_.back();
        return toks_[pos_ + off];
    }

    const SqlToken& advance() {
        const SqlToken& t = peek();
        if (pos_ + 1 < toks_.size()) ++pos_;
        return t;
    }

    bool match_kw(std::string_view kw) {
        if (peek().kind == SqlTokKind::Ident && peek().upper == kw) {
            advance();
            return true;
        }
        return false;
    }

    static bool is_clause_kw(std::string_view up) {
        return up == "FROM" || up == "WHERE" || up == "JOIN" || up == "INNER" ||
               up == "LEFT" || up == "GROUP" || up == "ORDER" || up == "LIMIT" ||
               up == "OFFSET";
    }

    std::optional<ColRef> parse_col_ref() {
        if (peek().kind != SqlTokKind::Ident) {
            error = "Expected column identifier, got '" + peek().text + "'";
            return std::nullopt;
        }
        std::string first = advance().text;
        if (peek().kind == SqlTokKind::Dot) {
            advance();
            if (peek().kind != SqlTokKind::Ident) {
                error = "Expected column name after '.'";
                return std::nullopt;
            }
            std::string rest = advance().text;
            while (peek().kind == SqlTokKind::Dot) {
                advance();
                if (peek().kind != SqlTokKind::Ident) {
                    error = "Expected column name after '.'";
                    return std::nullopt;
                }
                rest.push_back('.');
                rest += advance().text;
            }
            return ColRef{first, std::move(rest)};
        }
        return ColRef{"", first};
    }

    int nesting_ = 0;
    size_t terms_ = 0;
    bool enter_nesting() {
        if (++nesting_ > kMaxNesting) {
            error = "WHERE clause nesting exceeds security limit (64)";
            return false;
        }
        return true;
    }
    bool count_term() {
        if (++terms_ > kMaxTerms) {
            error = "WHERE clause has more than 1000 AND/OR conditions";
            return false;
        }
        return true;
    }

    std::unique_ptr<WhereExpr> parse_or() {
        auto lhs = parse_and();
        if (!lhs) return nullptr;
        while (match_kw("OR")) {
            if (!count_term()) return nullptr;
            auto rhs = parse_and();
            if (!rhs) return nullptr;
            auto n = std::make_unique<WhereExpr>();
            n->kind = WhereExpr::Kind::Or;
            n->left = std::move(lhs);
            n->right = std::move(rhs);
            lhs = std::move(n);
        }
        return lhs;
    }

    std::unique_ptr<WhereExpr> parse_and() {
        auto lhs = parse_not();
        if (!lhs) return nullptr;
        while (match_kw("AND")) {
            if (!count_term()) return nullptr;
            auto rhs = parse_not();
            if (!rhs) return nullptr;
            auto n = std::make_unique<WhereExpr>();
            n->kind = WhereExpr::Kind::And;
            n->left = std::move(lhs);
            n->right = std::move(rhs);
            lhs = std::move(n);
        }
        return lhs;
    }

    std::unique_ptr<WhereExpr> parse_not() {
        if (match_kw("NOT")) {
            if (!enter_nesting()) return nullptr;
            auto inner = parse_not();
            --nesting_;
            if (!inner) return nullptr;
            auto n = std::make_unique<WhereExpr>();
            n->kind = WhereExpr::Kind::Not;
            n->left = std::move(inner);
            return n;
        }
        return parse_predicate();
    }

    std::unique_ptr<WhereExpr> parse_predicate() {
        if (peek().kind == SqlTokKind::LParen) {
            advance();
            if (!enter_nesting()) return nullptr;
            auto e = parse_or();
            --nesting_;
            if (!e) return nullptr;
            if (peek().kind != SqlTokKind::RParen) {
                error = "Expected ')' in WHERE clause";
                return nullptr;
            }
            advance();
            return e;
        }

        if (peek().kind == SqlTokKind::Ident &&
            (peek().upper == "ISNUMERIC" || peek().upper == "IS_NUMERIC") &&
            peek(1).kind == SqlTokKind::LParen) {
            advance(); // ISNUMERIC
            advance(); // '('
            auto c = parse_col_ref();
            if (!c) return nullptr;
            if (peek().kind != SqlTokKind::RParen) {
                error = "Expected ')' after ISNUMERIC column";
                return nullptr;
            }
            advance();
            auto n = std::make_unique<WhereExpr>();
            n->kind = WhereExpr::Kind::IsNumeric;
            n->lhs = *c;
            return n;
        }

        bool lhs_try_num = false;
        std::optional<ColRef> col;
        if (peek().kind == SqlTokKind::Ident &&
            (peek().upper == "TRY_CAST" || peek().upper == "TO_NUMBER") &&
            peek(1).kind == SqlTokKind::LParen) {
            const std::string fn = advance().upper;
            advance(); // '('
            col = parse_col_ref();
            if (!col) return nullptr;
            if (fn == "TRY_CAST") {
                if (!match_kw("AS")) {
                    error = "Expected AS inside TRY_CAST(col AS NUMBER)";
                    return nullptr;
                }
                if (peek().kind != SqlTokKind::Ident) {
                    error = "Expected target type after AS in TRY_CAST";
                    return nullptr;
                }
                const std::string ty = advance().upper;
                if (ty != "NUMBER" && ty != "NUMERIC" && ty != "DECIMAL" &&
                    ty != "DOUBLE" && ty != "FLOAT" && ty != "REAL" &&
                    ty != "INT" && ty != "INTEGER") {
                    error = "Unsupported TRY_CAST target type (use NUMBER/DECIMAL/DOUBLE/INT): " + ty;
                    return nullptr;
                }
            }
            if (peek().kind != SqlTokKind::RParen) {
                error = "Expected ')' after " + fn;
                return nullptr;
            }
            advance();
            lhs_try_num = true;
        } else {
            col = parse_col_ref();
            if (!col) return nullptr;
        }

        if (match_kw("IS")) {
            bool is_not = match_kw("NOT");
            if (!match_kw("NULL")) {
                error = "Expected NULL after IS [NOT]";
                return nullptr;
            }
            auto n = std::make_unique<WhereExpr>();
            n->kind = WhereExpr::Kind::IsNull;
            n->is_not_null = is_not;
            n->lhs_try_num = lhs_try_num;
            n->lhs = *col;
            return n;
        }

        if (match_kw("LIKE")) {
            if (peek().kind != SqlTokKind::String) {
                error = "Expected string pattern after LIKE";
                return nullptr;
            }
            auto n = std::make_unique<WhereExpr>();
            n->kind = WhereExpr::Kind::Like;
            n->lhs = *col;
            n->like_pattern = advance().text;
            return n;
        }

        std::string op;
        switch (peek().kind) {
            case SqlTokKind::Eq: op = "="; break;
            case SqlTokKind::Ne: op = "!="; break;
            case SqlTokKind::Lt: op = "<"; break;
            case SqlTokKind::Le: op = "<="; break;
            case SqlTokKind::Gt: op = ">"; break;
            case SqlTokKind::Ge: op = ">="; break;
            default:
                error = "Expected comparison operator after '" + col->full_name() + "'";
                return nullptr;
        }
        advance();

        auto n = std::make_unique<WhereExpr>();
        n->kind = WhereExpr::Kind::Cmp;
        n->lhs_try_num = lhs_try_num;
        n->op = op;
        n->lhs = *col;

        if (peek().kind == SqlTokKind::String) {
            n->rhs_lit = CellValue::from_string(advance().text);
        } else if (peek().kind == SqlTokKind::Number) {
            std::string num = advance().text;
            const char* first = num.data();
            const char* last = num.data() + num.size();
            int64_t iv = 0;
            double dv = 0;
            if (auto [p, ec] = std::from_chars(first, last, iv); num.find('.') == std::string::npos && ec == std::errc{} && p == last) {
                n->rhs_lit = CellValue::from_int(iv);
            } else if (auto [q, ec2] = std::from_chars(first, last, dv); ec2 == std::errc{} && q == last && std::isfinite(dv)) {
                n->rhs_lit = CellValue::from_double(dv); // integers beyond int64 compare as doubles
            } else {
                error = "Invalid number in WHERE clause: " + num;
                return nullptr;
            }
        } else if (peek().kind == SqlTokKind::Ident && (peek().upper == "TRUE" || peek().upper == "FALSE")) {
            n->rhs_lit = CellValue::from_bool(advance().upper == "TRUE");
        } else if (peek().kind == SqlTokKind::Ident) {
            auto rc = parse_col_ref();
            if (!rc) return nullptr;
            n->rhs_is_col = true;
            n->rhs_col = *rc;
        } else {
            error = "Expected literal or column in WHERE comparison";
            return nullptr;
        }
        return n;
    }
};

// ============================================================================
// Runtime Table Representation & Helpers
// ============================================================================
struct SchemaEntry {
    std::string table_alias;
    std::string sheet_name;
    SqlColumnMeta meta;
};

struct JoinedTable {
    std::vector<SchemaEntry> schema;
    std::vector<std::vector<CellValue>> rows;
};

int resolve_col_index(const std::vector<SchemaEntry>& schema, const ColRef& ref, std::string& err) {
    int found = -1;
    std::string target_col = ascii_upper(ref.col);
    std::string target_tbl = ascii_upper(ref.table);

    for (size_t i = 0; i < schema.size(); ++i) {
        if (ascii_upper(schema[i].meta.name) != target_col) continue;
        if (!target_tbl.empty() &&
            ascii_upper(schema[i].table_alias) != target_tbl &&
            ascii_upper(schema[i].sheet_name) != target_tbl) {
            continue;
        }
        if (found != -1) {
            err = "Ambiguous SQL column reference: " + ref.full_name();
            return -1;
        }
        found = static_cast<int>(i);
    }
    // Fallback for flattened dot-notation column names (e.g. user.id or meta.user.id from JSONL)
    if (found == -1 && !target_tbl.empty()) {
        std::string full_upper = ascii_upper(ref.full_name());
        for (size_t i = 0; i < schema.size(); ++i) {
            if (ascii_upper(schema[i].meta.name) != full_upper) continue;
            if (found != -1) {
                err = "Ambiguous SQL column reference: " + ref.full_name();
                return -1;
            }
            found = static_cast<int>(i);
        }
    }
    if (found == -1) {
        err = "Unknown SQL column reference: " + ref.full_name();
    }
    return found;
}

bool match_like(std::string_view text, std::string_view pat) {
    // Simple '%' and '_' wildcard matcher
    size_t ti = 0, pi = 0, star_pi = std::string_view::npos, match_ti = 0;
    while (ti < text.size()) {
        if (pi < pat.size() && (pat[pi] == '_' ||
            std::tolower(static_cast<unsigned char>(pat[pi])) == std::tolower(static_cast<unsigned char>(text[ti])))) {
            ++ti;
            ++pi;
        } else if (pi < pat.size() && pat[pi] == '%') {
            star_pi = pi++;
            match_ti = ti;
        } else if (star_pi != std::string_view::npos) {
            pi = star_pi + 1;
            ti = ++match_ti;
        } else {
            return false;
        }
    }
    while (pi < pat.size() && pat[pi] == '%') ++pi;
    return pi == pat.size();
}

// Total type rank for strict weak ordering in ORDER BY across mixed "Any" columns.
// Placing Numeric highest ensures ORDER BY col DESC surfaces numeric values before
// text footnotes/headers and empty cells, while preserving transitivity (no UB in std::sort).
int value_sort_rank(const CellValue& v) noexcept {
    if (v.is_empty()) return 0;
    if (v.is_error()) return 1;
    if (v.is_bool()) return 2;
    if (v.is_string()) return 3;
    if (v.is_date()) return 4;
    if (v.is_numeric()) return 5;
    return 3;
}

CellValue try_cast_to_number(const CellValue& v) {
    if (v.is_numeric()) return v;
    if (!v.is_string()) return CellValue::empty();
    std::string_view sv = trim_sv(std::get<std::string>(v.data));
    if (sv.empty()) return CellValue::empty();
    // Strip optional thousands commas only when the remaining text is strictly numeric
    std::string cleaned;
    cleaned.reserve(sv.size());
    for (char ch : sv) {
        if (ch != ',') cleaned.push_back(ch);
    }
    if (cleaned.empty()) return CellValue::empty();
    const char* first = cleaned.data();
    const char* last = cleaned.data() + cleaned.size();
    int64_t iv = 0;
    if (cleaned.find('.') == std::string::npos && cleaned.find('e') == std::string::npos &&
        cleaned.find('E') == std::string::npos) {
        if (auto [p, ec] = std::from_chars(first, last, iv); ec == std::errc{} && p == last) {
            return CellValue::from_int(iv);
        }
    }
    if (auto dec = Decimal128::parse(cleaned)) {
        return CellValue::from_decimal(*dec);
    }
    double dv = 0.0;
    if (auto [p, ec] = std::from_chars(first, last, dv); ec == std::errc{} && p == last && std::isfinite(dv)) {
        return CellValue::from_double(dv);
    }
    return CellValue::empty();
}

int compare_cell_values(const CellValue& a, const CellValue& b) {
    const int ra = value_sort_rank(a);
    const int rb = value_sort_rank(b);
    if (ra != rb) return ra < rb ? -1 : 1;
    if (ra == 0) return 0; // both empty
    if (ra == 5) { // both numeric
        if ((a.is_int() || a.is_decimal()) && (b.is_int() || b.is_decimal())) {
            const Decimal128 da = *a.as_decimal();
            const Decimal128 db = *b.as_decimal();
            if (da == db) return 0;
            return da < db ? -1 : 1;
        }
        double da = *a.as_double();
        double db = *b.as_double();
        if (std::abs(da - db) < 1e-12) return 0;
        return da < db ? -1 : 1;
    }
    if (ra == 4) { // both date
        const auto& da = std::get<IsoDate>(a.data);
        const auto& db = std::get<IsoDate>(b.data);
        if (da == db) return 0;
        return da < db ? -1 : 1;
    }
    if (ra == 2) { // both bool
        const bool ba = std::get<bool>(a.data);
        const bool bb = std::get<bool>(b.data);
        if (ba == bb) return 0;
        return ba < bb ? -1 : 1;
    }
    std::string sa = a.to_raw_string();
    std::string sb = b.to_raw_string();
    if (sa == sb) return 0;
    return sa < sb ? -1 : 1;
}

// SUM / MIN / MAX / AVG accumulator. Integers and decimals stay exact: they are summed as
// Decimal128 and MIN / MAX return the original cell value, so money never takes a detour
// through double. The first double (or a Double column) makes that group floating point.
struct NumericAgg {
    double sum = 0.0;
    double mn = 0.0;
    double mx = 0.0;
    uint64_t count = 0;
    bool exact = true;
    Decimal128 dec_sum{};
    CellValue min_cv;
    CellValue max_cv;

    void add(const CellValue& cv) {
        const auto dv = cv.as_double();
        if (!dv) return;
        const bool exact_val = cv.is_int() || cv.is_decimal();
        if (!exact_val) exact = false;
        sum += *dv;
        if (count == 0) {
            mn = mx = *dv;
            min_cv = max_cv = cv;
        } else if (exact && exact_val) {
            const Decimal128 d = *cv.as_decimal();
            if (d < *min_cv.as_decimal()) { min_cv = cv; mn = *dv; }
            if (d > *max_cv.as_decimal()) { max_cv = cv; mx = *dv; }
        } else {
            if (*dv < mn) { mn = *dv; min_cv = cv; }
            if (*dv > mx) { mx = *dv; max_cv = cv; }
        }
        if (exact_val) {
            if (auto next = dec_sum.checked_add(*cv.as_decimal())) dec_sum = *next;
            else exact = false; // beyond Decimal128: the double sum is the best available
        }
        ++count;
    }

    [[nodiscard]] CellValue result(const std::string& fn, StrongType col_type, const Unit& u) const {
        const bool use_dec = exact && col_type != StrongType::Double;
        if (fn == "SUM") return use_dec ? CellValue::from_decimal(dec_sum, u) : CellValue::from_double(sum, u);
        if (count == 0) return CellValue::empty();
        if (fn == "AVG") return CellValue::from_double(sum / static_cast<double>(count), u);
        const CellValue& pick = (fn == "MIN") ? min_cv : max_cv;
        if (use_dec) return pick.is_decimal() ? CellValue::from_decimal(*pick.as_decimal(), u) : pick;
        return CellValue::from_double(fn == "MIN" ? mn : mx, u);
    }
};

// Output type of an aggregate over a column: COUNT is Int64, AVG Double, an exact SUM of an
// Int64 column is Decimal128 (it can exceed int64 and must not round through double)
StrongType aggregate_output_type(const std::string& fn, StrongType src) {
    if (fn == "COUNT") return StrongType::Int64;
    if (fn == "AVG") return StrongType::Double;
    if (fn == "SUM" && src == StrongType::Int64) return StrongType::Decimal128;
    return src;
}

bool eval_where(
    const WhereExpr& expr,
    const std::vector<SchemaEntry>& schema,
    const std::vector<CellValue>& row,
    const SqlExecOptions& opts,
    std::string& err) {
    switch (expr.kind) {
        case WhereExpr::Kind::And:
            return eval_where(*expr.left, schema, row, opts, err) &&
                   eval_where(*expr.right, schema, row, opts, err);
        case WhereExpr::Kind::Or:
            return eval_where(*expr.left, schema, row, opts, err) ||
                   eval_where(*expr.right, schema, row, opts, err);
        case WhereExpr::Kind::Not:
            return !eval_where(*expr.left, schema, row, opts, err);
        case WhereExpr::Kind::IsNull: {
            int idx = resolve_col_index(schema, expr.lhs, err);
            if (idx < 0) return false;
            if (opts.forbid_encrypted_predicates && schema[static_cast<size_t>(idx)].meta.encrypted) {
                err = "Security policy forbids predicates on encrypted column: " + schema[static_cast<size_t>(idx)].meta.name;
                return false;
            }
            const CellValue& raw = row[static_cast<size_t>(idx)];
            const bool empty = expr.lhs_try_num ? try_cast_to_number(raw).is_empty() : raw.is_empty();
            return expr.is_not_null ? !empty : empty;
        }
        case WhereExpr::Kind::IsNumeric: {
            int idx = resolve_col_index(schema, expr.lhs, err);
            if (idx < 0) return false;
            if (opts.forbid_encrypted_predicates && schema[static_cast<size_t>(idx)].meta.encrypted) {
                err = "Security policy forbids predicates on encrypted column: " + schema[static_cast<size_t>(idx)].meta.name;
                return false;
            }
            return row[static_cast<size_t>(idx)].is_numeric();
        }
        case WhereExpr::Kind::Like: {
            int idx = resolve_col_index(schema, expr.lhs, err);
            if (idx < 0) return false;
            if (opts.forbid_encrypted_predicates && schema[static_cast<size_t>(idx)].meta.encrypted) {
                err = "Security policy forbids predicates on encrypted column: " + schema[static_cast<size_t>(idx)].meta.name;
                return false;
            }
            const auto& v = row[static_cast<size_t>(idx)];
            if (v.is_empty()) return false;
            return match_like(v.to_raw_string(), expr.like_pattern);
        }
        case WhereExpr::Kind::Cmp: {
            int lidx = resolve_col_index(schema, expr.lhs, err);
            if (lidx < 0) return false;
            if (opts.forbid_encrypted_predicates && schema[static_cast<size_t>(lidx)].meta.encrypted) {
                err = "Security policy forbids predicates on encrypted column: " + schema[static_cast<size_t>(lidx)].meta.name;
                return false;
            }
            CellValue lv = expr.lhs_try_num
                ? try_cast_to_number(row[static_cast<size_t>(lidx)])
                : row[static_cast<size_t>(lidx)];
            CellValue rv = expr.rhs_lit;
            if (expr.rhs_is_col) {
                int ridx = resolve_col_index(schema, expr.rhs_col, err);
                if (ridx < 0) return false;
                if (opts.forbid_encrypted_predicates && schema[static_cast<size_t>(ridx)].meta.encrypted) {
                    err = "Security policy forbids predicates on encrypted column: " + schema[static_cast<size_t>(ridx)].meta.name;
                    return false;
                }
                rv = row[static_cast<size_t>(ridx)];
            }
            if (lv.is_empty() || rv.is_empty() || lv.is_error() || rv.is_error()) return false;
            // Type-safe comparison on mixed "Any" columns: never compare non-numeric text/footnotes
            // lexicographically against numeric literals (e.g. Korean strings > 1000000000000).
            if (lv.is_numeric() != rv.is_numeric()) return false;
            if (lv.is_date() != rv.is_date()) return false;
            int c = compare_cell_values(lv, rv);
            if (expr.op == "=") return c == 0;
            if (expr.op == "!=") return c != 0;
            if (expr.op == "<") return c < 0;
            if (expr.op == "<=") return c <= 0;
            if (expr.op == ">") return c > 0;
            if (expr.op == ">=") return c >= 0;
            return false;
        }
    }
    return false;
}

bool check_sheet_allowed(const std::string& sheet, const SqlExecOptions& opts) {
    if (opts.allowed_sheets.empty()) return true;
    for (const auto& s : opts.allowed_sheets) {
        if (ascii_upper(s) == ascii_upper(sheet)) return true;
    }
    return false;
}

JoinedTable load_sheet_table(
    const Workbook& wb,
    const std::string& sheet_name,
    const std::string& alias,
    const SqlExecOptions& opts,
    uint64_t& scanned,
    std::string& err) {
    JoinedTable tbl;
    if (!check_sheet_allowed(sheet_name, opts)) {
        err = "Access denied to sheet: " + sheet_name;
        return tbl;
    }
    const Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh) {
        err = "Sheet not found: " + sheet_name;
        return tbl;
    }

    std::string eff_alias = alias.empty() ? sh->name : alias;
    for (const auto& col : sh->columns) {
        tbl.schema.push_back(SchemaEntry{
            eff_alias,
            sh->name,
            SqlColumnMeta{col.schema.name, col.schema.type, col.schema.unit, col.schema.encrypted}
        });
    }

    uint64_t rows_to_read = std::min<uint64_t>(sh->max_row, opts.max_scan_rows);
    tbl.rows.reserve(static_cast<size_t>(rows_to_read));

    for (uint64_t r = 0; r < rows_to_read; ++r) {
        std::vector<CellValue> row;
        row.reserve(sh->columns.size());
        bool any_present = false;
        for (uint32_t c = 0; c < sh->columns.size(); ++c) {
            const auto& col = sh->columns[c];
            if (col.schema.encrypted && opts.mask_encrypted) {
                if (col.get_encrypted_blob(r) != nullptr || !col.get_value(r).is_empty()) {
                    row.push_back(CellValue::from_string("<REDACTED:ENCRYPTED>"));
                    any_present = true;
                } else {
                    row.push_back(CellValue::empty());
                }
            } else if (col.schema.encrypted) {
                CellValue v = wb.get_cell_value(sh->name, CellCoord{r, c}, false);
                if (!v.is_empty()) any_present = true;
                row.push_back(std::move(v));
            } else {
                CellValue v = col.get_value(r);
                if (!v.is_empty()) any_present = true;
                row.push_back(std::move(v));
            }
        }
        if (any_present) {
            tbl.rows.push_back(std::move(row));
            ++scanned;
        }
    }
    return tbl;
}

} // namespace

SqlResult SqlEngine::execute(const Workbook& wb, std::string_view sql, const SqlExecOptions& opts) {
    auto t0 = std::chrono::steady_clock::now();
    SqlResult res;

    auto toks = tokenize_sql(sql);
    if (!toks.empty() && toks.back().kind == SqlTokKind::Invalid) {
        res.ok = false;
        res.error = toks.back().text;
        return res;
    }
    SqlParser parser(std::move(toks));
    auto parsed = parser.parse();
    if (!parsed) {
        res.ok = false;
        res.error = parser.error;
        return res;
    }

    std::string err;

    // Check if aggregation mode early so single-table aggregates can stream directly
    // from columnar chunks in O(groups) memory without materializing 500k+ row vectors.
    bool has_agg = !parsed->group_by.empty();
    for (const auto& item : parsed->select_items) {
        if (!item.agg_func.empty()) has_agg = true;
    }

    if (parsed->joins.empty() && has_agg) {
        if (!check_sheet_allowed(parsed->from_sheet, opts)) {
            res.ok = false;
            res.error = "Access denied to sheet: " + parsed->from_sheet;
            return res;
        }
        const Sheet* sh = wb.get_sheet(parsed->from_sheet);
        if (!sh) {
            res.ok = false;
            res.error = "Sheet not found: " + parsed->from_sheet;
            return res;
        }

        std::string eff_alias = parsed->from_alias.empty() ? sh->name : parsed->from_alias;
        std::vector<SchemaEntry> schema;
        schema.reserve(sh->columns.size());
        for (const auto& col : sh->columns) {
            schema.push_back(SchemaEntry{
                eff_alias,
                sh->name,
                SqlColumnMeta{col.schema.name, col.schema.type, col.schema.unit, col.schema.encrypted}
            });
        }

        for (const auto& item : parsed->select_items) {
            if (item.is_star) {
                res.ok = false;
                res.error = "SELECT * cannot be combined with aggregates/GROUP BY";
                return res;
            }
        }
        const auto& proj = parsed->select_items;

        std::vector<int> gb_idxs;
        gb_idxs.reserve(parsed->group_by.size());
        for (const auto& gb : parsed->group_by) {
            int idx = resolve_col_index(schema, gb, err);
            if (idx < 0) { res.ok = false; res.error = err; return res; }
            if (opts.forbid_encrypted_predicates && schema[static_cast<size_t>(idx)].meta.encrypted) {
                res.ok = false;
                res.error = "Security policy forbids GROUP BY on encrypted column";
                return res;
            }
            gb_idxs.push_back(idx);
        }

        std::vector<int> proj_idxs(proj.size(), -1);
        for (size_t i = 0; i < proj.size(); ++i) {
            if (!proj[i].count_star) {
                int idx = resolve_col_index(schema, proj[i].ref, err);
                if (idx < 0) { res.ok = false; res.error = err; return res; }
                if (!proj[i].agg_func.empty() && schema[static_cast<size_t>(idx)].meta.encrypted &&
                    (opts.mask_encrypted || opts.forbid_encrypted_predicates)) {
                    res.ok = false;
                    res.error = "Security policy forbids aggregate functions on encrypted column";
                    return res;
                }
                proj_idxs[i] = idx;
            }
        }

        res.columns.clear();
        res.columns.reserve(proj.size());
        for (size_t i = 0; i < proj.size(); ++i) {
            SqlColumnMeta meta;
            if (!proj[i].alias.empty()) meta.name = proj[i].alias;
            else if (proj[i].count_star) meta.name = "COUNT(*)";
            else if (!proj[i].agg_func.empty()) meta.name = proj[i].agg_func + "(" + proj[i].ref.col + ")";
            else meta.name = proj[i].ref.col;

            if (proj[i].agg_func == "COUNT") {
                meta.type = StrongType::Int64;
            } else if (!proj[i].agg_func.empty()) {
                const auto& src_meta = schema[static_cast<size_t>(proj_idxs[i])].meta;
                meta.type = aggregate_output_type(proj[i].agg_func, src_meta.type);
                meta.unit = src_meta.unit;
            } else {
                meta.type = schema[static_cast<size_t>(proj_idxs[i])].meta.type;
                meta.unit = schema[static_cast<size_t>(proj_idxs[i])].meta.unit;
                meta.encrypted = schema[static_cast<size_t>(proj_idxs[i])].meta.encrypted;
            }
            res.columns.push_back(std::move(meta));
        }

        struct AggSlot {
            int64_t non_empty = 0;
            NumericAgg num;
        };
        struct StreamGroup {
            std::vector<CellValue> first_vals;
            uint64_t row_count = 0;
            std::vector<AggSlot> aggs;
        };

        std::unordered_map<std::string, size_t> key_to_group;
        std::vector<StreamGroup> groups;
        std::vector<CellValue> row(sh->columns.size());
        std::string gkey;
        gkey.reserve(64);

        const uint64_t rows_to_read = std::min<uint64_t>(sh->max_row, opts.max_scan_rows);
        const size_t ncols = sh->columns.size();

        for (uint64_t r = 0; r < rows_to_read; ++r) {
            bool any_present = false;
            for (size_t c = 0; c < ncols; ++c) {
                const auto& col = sh->columns[c];
                if (col.schema.encrypted && opts.mask_encrypted) {
                    if (col.get_encrypted_blob(r) != nullptr || !col.get_value(r).is_empty()) {
                        row[c] = CellValue::from_string("<REDACTED:ENCRYPTED>");
                        any_present = true;
                    } else {
                        row[c] = CellValue::empty();
                    }
                } else if (col.schema.encrypted) {
                    CellValue v = wb.get_cell_value(sh->name, CellCoord{r, static_cast<uint32_t>(c)}, false);
                    if (!v.is_empty()) any_present = true;
                    row[c] = std::move(v);
                } else {
                    CellValue v = col.get_value(r);
                    if (!v.is_empty()) any_present = true;
                    row[c] = std::move(v);
                }
            }
            if (!any_present) continue;
            ++res.rows_scanned;

            if (parsed->where) {
                bool pass = eval_where(*parsed->where, schema, row, opts, err);
                if (!err.empty()) {
                    res.ok = false;
                    res.error = err;
                    return res;
                }
                if (!pass) continue;
            }

            gkey.clear();
            for (int gi : gb_idxs) {
                const std::string part = row[static_cast<size_t>(gi)].to_raw_string();
                gkey.append(std::to_string(part.size()));
                gkey.push_back(':');
                gkey.append(part);
                gkey.push_back('\x1f');
            }

            auto [it, inserted] = key_to_group.emplace(gkey, groups.size());
            if (inserted) {
                StreamGroup sg;
                sg.first_vals.resize(proj.size());
                sg.aggs.resize(proj.size());
                for (size_t i = 0; i < proj.size(); ++i) {
                    if (proj[i].agg_func.empty()) {
                        sg.first_vals[i] = row[static_cast<size_t>(proj_idxs[i])];
                    }
                }
                groups.push_back(std::move(sg));
            }
            StreamGroup& grp = groups[it->second];
            ++grp.row_count;

            for (size_t i = 0; i < proj.size(); ++i) {
                const auto& si = proj[i];
                if (si.agg_func.empty() || si.count_star) continue;
                const size_t col_i = static_cast<size_t>(proj_idxs[i]);
                const CellValue& cv = row[col_i];
                if (cv.is_empty()) continue;
                AggSlot& slot = grp.aggs[i];
                ++slot.non_empty;
                if (si.agg_func == "COUNT") continue;
                slot.num.add(cv);
            }
        }

        if (groups.empty() && gb_idxs.empty()) {
            StreamGroup sg;
            sg.first_vals.resize(proj.size(), CellValue::empty());
            sg.aggs.resize(proj.size());
            groups.push_back(std::move(sg));
        }

        res.rows.reserve(groups.size());
        for (const auto& grp : groups) {
            std::vector<CellValue> out_row;
            out_row.reserve(proj.size());
            for (size_t i = 0; i < proj.size(); ++i) {
                const auto& si = proj[i];
                if (si.agg_func.empty()) {
                    out_row.push_back(grp.first_vals[i]);
                } else if (si.count_star) {
                    out_row.push_back(CellValue::from_int(static_cast<int64_t>(grp.row_count)));
                } else if (si.agg_func == "COUNT") {
                    out_row.push_back(CellValue::from_int(grp.aggs[i].non_empty));
                } else {
                    const size_t col_i = static_cast<size_t>(proj_idxs[i]);
                    out_row.push_back(grp.aggs[i].num.result(si.agg_func, schema[col_i].meta.type, schema[col_i].meta.unit));
                }
            }
            res.rows.push_back(std::move(out_row));
        }

        if (!parsed->order_by.empty()) {
            std::vector<std::pair<int, bool>> sort_keys;
            for (const auto& ob : parsed->order_by) {
                int found = -1;
                for (size_t i = 0; i < res.columns.size(); ++i) {
                    if (ascii_upper(res.columns[i].name) == ascii_upper(ob.ref.col) ||
                        ascii_upper(res.columns[i].name) == ascii_upper(ob.ref.full_name())) {
                        found = static_cast<int>(i);
                        break;
                    }
                }
                if (found < 0) {
                    res.ok = false;
                    res.error = "ORDER BY column must appear in aggregated SELECT list: " + ob.ref.full_name();
                    return res;
                }
                sort_keys.push_back({found, ob.desc});
            }
            std::sort(res.rows.begin(), res.rows.end(), [&](const auto& a, const auto& b) {
                for (auto [idx, desc] : sort_keys) {
                    int c = compare_cell_values(a[static_cast<size_t>(idx)], b[static_cast<size_t>(idx)]);
                    if (c != 0) return desc ? (c > 0) : (c < 0);
                }
                return false;
            });
        }

        if (parsed->offset > 0) {
            if (parsed->offset >= res.rows.size()) res.rows.clear();
            else res.rows.erase(res.rows.begin(), res.rows.begin() + static_cast<ptrdiff_t>(parsed->offset));
        }
        if (parsed->limit.has_value() && res.rows.size() > *parsed->limit) {
            res.rows.resize(*parsed->limit);
        }

        auto t1 = std::chrono::steady_clock::now();
        res.elapsed_ms = std::chrono::duration<double, std::milli>(t1 - t0).count();
        return res;
    }

    JoinedTable table = load_sheet_table(wb, parsed->from_sheet, parsed->from_alias, opts, res.rows_scanned, err);
    if (!err.empty()) {
        res.ok = false;
        res.error = err;
        return res;
    }

    // Execute JOINs
    for (const auto& jc : parsed->joins) {
        JoinedTable rhs = load_sheet_table(wb, jc.sheet, jc.alias, opts, res.rows_scanned, err);
        if (!err.empty()) {
            res.ok = false;
            res.error = err;
            return res;
        }

        size_t left_width = table.schema.size();
        std::vector<SchemaEntry> combined_schema = table.schema;
        combined_schema.insert(combined_schema.end(), rhs.schema.begin(), rhs.schema.end());

        // Resolve join keys
        int l_key = resolve_col_index(table.schema, jc.left_key, err);
        int r_key = -1;
        if (l_key < 0) {
            err.clear();
            l_key = resolve_col_index(table.schema, jc.right_key, err);
            r_key = resolve_col_index(rhs.schema, jc.left_key, err);
        } else {
            r_key = resolve_col_index(rhs.schema, jc.right_key, err);
        }
        if (l_key < 0 || r_key < 0 || !err.empty()) {
            res.ok = false;
            res.error = err.empty() ? "Invalid JOIN key" : err;
            return res;
        }

        if (opts.forbid_encrypted_predicates &&
            (table.schema[static_cast<size_t>(l_key)].meta.encrypted ||
             rhs.schema[static_cast<size_t>(r_key)].meta.encrypted)) {
            res.ok = false;
            res.error = "Security policy forbids JOIN on encrypted column";
            return res;
        }

        // Hash-join index on rhs
        std::map<std::string, std::vector<size_t>> rhs_index;
        for (size_t ri = 0; ri < rhs.rows.size(); ++ri) {
            const CellValue& kv = rhs.rows[ri][static_cast<size_t>(r_key)];
            if (!kv.is_empty()) {
                rhs_index[kv.to_raw_string()].push_back(ri);
            }
        }

        std::vector<std::vector<CellValue>> joined_rows;
        for (const auto& lrow : table.rows) {
            const CellValue& lv = lrow[static_cast<size_t>(l_key)];
            auto it = lv.is_empty() ? rhs_index.end() : rhs_index.find(lv.to_raw_string());
            if (it != rhs_index.end()) {
                for (size_t ri : it->second) {
                    std::vector<CellValue> merged = lrow;
                    merged.insert(merged.end(), rhs.rows[ri].begin(), rhs.rows[ri].end());
                    joined_rows.push_back(std::move(merged));
                }
            } else if (jc.is_left) {
                std::vector<CellValue> merged = lrow;
                merged.resize(left_width + rhs.schema.size(), CellValue::empty());
                joined_rows.push_back(std::move(merged));
            }
        }
        table.schema = std::move(combined_schema);
        table.rows = std::move(joined_rows);
    }

    // Apply WHERE filter
    if (parsed->where) {
        std::vector<std::vector<CellValue>> filtered;
        for (auto& row : table.rows) {
            if (eval_where(*parsed->where, table.schema, row, opts, err)) {
                filtered.push_back(std::move(row));
            }
            if (!err.empty()) {
                res.ok = false;
                res.error = err;
                return res;
            }
        }
        table.rows = std::move(filtered);
    }

    // Expand '*' into explicit schema items when non-aggregate
    std::vector<SelectItem> proj;
    for (const auto& item : parsed->select_items) {
        if (item.is_star) {
            if (has_agg) {
                res.ok = false;
                res.error = "SELECT * cannot be combined with aggregates/GROUP BY";
                return res;
            }
            for (const auto& se : table.schema) {
                SelectItem si;
                si.ref = ColRef{se.table_alias, se.meta.name};
                si.alias = se.meta.name;
                proj.push_back(std::move(si));
            }
        } else {
            proj.push_back(item);
        }
    }

    if (has_agg) {
        std::vector<int> gb_idxs;
        for (const auto& gb : parsed->group_by) {
            int idx = resolve_col_index(table.schema, gb, err);
            if (idx < 0) { res.ok = false; res.error = err; return res; }
            if (opts.forbid_encrypted_predicates && table.schema[static_cast<size_t>(idx)].meta.encrypted) {
                res.ok = false;
                res.error = "Security policy forbids GROUP BY on encrypted column";
                return res;
            }
            gb_idxs.push_back(idx);
        }

        // Resolve projection column indices & block aggregates on encrypted columns
        std::vector<int> proj_idxs(proj.size(), -1);
        for (size_t i = 0; i < proj.size(); ++i) {
            if (!proj[i].count_star) {
                int idx = resolve_col_index(table.schema, proj[i].ref, err);
                if (idx < 0) { res.ok = false; res.error = err; return res; }
                if (!proj[i].agg_func.empty() && table.schema[static_cast<size_t>(idx)].meta.encrypted &&
                    (opts.mask_encrypted || opts.forbid_encrypted_predicates)) {
                    res.ok = false;
                    res.error = "Security policy forbids aggregate functions on encrypted column";
                    return res;
                }
                proj_idxs[i] = idx;
            }
        }

        // Group rows
        std::map<std::vector<std::string>, std::vector<size_t>> groups;
        if (table.rows.empty() && gb_idxs.empty()) {
            groups[{}] = {};
        } else {
            for (size_t r = 0; r < table.rows.size(); ++r) {
                std::vector<std::string> key;
                key.reserve(gb_idxs.size());
                for (int gi : gb_idxs) {
                    key.push_back(table.rows[r][static_cast<size_t>(gi)].to_raw_string());
                }
                groups[key].push_back(r);
            }
        }

        // Build output schema & aggregated rows
        res.columns.clear();
        for (size_t i = 0; i < proj.size(); ++i) {
            SqlColumnMeta meta;
            if (!proj[i].alias.empty()) meta.name = proj[i].alias;
            else if (proj[i].count_star) meta.name = "COUNT(*)";
            else if (!proj[i].agg_func.empty()) meta.name = proj[i].agg_func + "(" + proj[i].ref.col + ")";
            else meta.name = proj[i].ref.col;

            if (proj[i].agg_func == "COUNT") {
                meta.type = StrongType::Int64;
            } else if (!proj[i].agg_func.empty()) {
                const auto& src_meta = table.schema[static_cast<size_t>(proj_idxs[i])].meta;
                meta.type = aggregate_output_type(proj[i].agg_func, src_meta.type);
                meta.unit = src_meta.unit;
            } else {
                meta.type = table.schema[static_cast<size_t>(proj_idxs[i])].meta.type;
                meta.unit = table.schema[static_cast<size_t>(proj_idxs[i])].meta.unit;
                meta.encrypted = table.schema[static_cast<size_t>(proj_idxs[i])].meta.encrypted;
            }
            res.columns.push_back(std::move(meta));
        }

        for (const auto& [_, row_ids] : groups) {
            std::vector<CellValue> out_row;
            out_row.reserve(proj.size());
            for (size_t i = 0; i < proj.size(); ++i) {
                const auto& si = proj[i];
                if (si.agg_func.empty()) {
                    out_row.push_back(row_ids.empty()
                        ? CellValue::empty()
                        : table.rows[row_ids.front()][static_cast<size_t>(proj_idxs[i])]);
                } else if (si.count_star) {
                    out_row.push_back(CellValue::from_int(static_cast<int64_t>(row_ids.size())));
                } else {
                    size_t col_i = static_cast<size_t>(proj_idxs[i]);
                    const Unit& u = table.schema[col_i].meta.unit;
                    if (si.agg_func == "COUNT") {
                        int64_t cnt = 0;
                        for (size_t rid : row_ids) {
                            if (!table.rows[rid][col_i].is_empty()) ++cnt;
                        }
                        out_row.push_back(CellValue::from_int(cnt));
                    } else {
                        NumericAgg agg;
                        for (size_t rid : row_ids) {
                            const CellValue& cv = table.rows[rid][col_i];
                            if (!cv.is_empty()) agg.add(cv);
                        }
                        out_row.push_back(agg.result(si.agg_func, table.schema[col_i].meta.type, u));
                    }
                }
            }
            res.rows.push_back(std::move(out_row));
        }
    } else {
        // Non-aggregate projection
        std::vector<int> proj_idxs;
        for (const auto& si : proj) {
            int idx = resolve_col_index(table.schema, si.ref, err);
            if (idx < 0) { res.ok = false; res.error = err; return res; }
            proj_idxs.push_back(idx);
            SqlColumnMeta m = table.schema[static_cast<size_t>(idx)].meta;
            if (!si.alias.empty()) m.name = si.alias;
            res.columns.push_back(std::move(m));
        }

        // Order before projecting? Allow ORDER BY on either projected alias or source table schema
        if (!parsed->order_by.empty()) {
            std::vector<std::pair<int, bool>> sort_keys;
            for (const auto& ob : parsed->order_by) {
                int idx = resolve_col_index(table.schema, ob.ref, err);
                if (idx < 0) { res.ok = false; res.error = err; return res; }
                if (opts.forbid_encrypted_predicates && table.schema[static_cast<size_t>(idx)].meta.encrypted) {
                    res.ok = false;
                    res.error = "Security policy forbids ORDER BY on encrypted column";
                    return res;
                }
                sort_keys.push_back({idx, ob.desc});
            }
            std::sort(table.rows.begin(), table.rows.end(), [&](const auto& a, const auto& b) {
                for (auto [idx, desc] : sort_keys) {
                    int c = compare_cell_values(a[static_cast<size_t>(idx)], b[static_cast<size_t>(idx)]);
                    if (c != 0) return desc ? (c > 0) : (c < 0);
                }
                return false;
            });
        }

        for (const auto& r : table.rows) {
            std::vector<CellValue> out_row;
            out_row.reserve(proj_idxs.size());
            for (int idx : proj_idxs) {
                out_row.push_back(r[static_cast<size_t>(idx)]);
            }
            res.rows.push_back(std::move(out_row));
        }
    }

    // ORDER BY on aggregate output columns if has_agg
    if (has_agg && !parsed->order_by.empty()) {
        std::vector<std::pair<int, bool>> sort_keys;
        for (const auto& ob : parsed->order_by) {
            int found = -1;
            for (size_t i = 0; i < res.columns.size(); ++i) {
                if (ascii_upper(res.columns[i].name) == ascii_upper(ob.ref.col)) {
                    found = static_cast<int>(i);
                    break;
                }
            }
            if (found < 0) {
                res.ok = false;
                res.error = "ORDER BY column must appear in aggregated SELECT list: " + ob.ref.full_name();
                return res;
            }
            sort_keys.push_back({found, ob.desc});
        }
        std::sort(res.rows.begin(), res.rows.end(), [&](const auto& a, const auto& b) {
            for (auto [idx, desc] : sort_keys) {
                int c = compare_cell_values(a[static_cast<size_t>(idx)], b[static_cast<size_t>(idx)]);
                if (c != 0) return desc ? (c > 0) : (c < 0);
            }
            return false;
        });
    }

    // Apply OFFSET & LIMIT
    if (parsed->offset > 0) {
        if (parsed->offset >= res.rows.size()) {
            res.rows.clear();
        } else {
            res.rows.erase(res.rows.begin(), res.rows.begin() + static_cast<ptrdiff_t>(parsed->offset));
        }
    }
    if (parsed->limit.has_value() && res.rows.size() > *parsed->limit) {
        res.rows.resize(*parsed->limit);
    }

    auto t1 = std::chrono::steady_clock::now();
    res.elapsed_ms = std::chrono::duration<double, std::milli>(t1 - t0).count();
    return res;
}

SqlResult SqlEngine::materialize_query_sheet(
    Workbook& wb,
    const std::string& target_sheet,
    std::string_view sql,
    const SqlExecOptions& opts,
    const std::string& author) {
    SqlResult res = execute(wb, sql, opts);
    if (!res.ok) return res;

    std::vector<ColumnSchema> schemas;
    schemas.reserve(res.columns.size());
    for (const auto& c : res.columns) {
        schemas.push_back(ColumnSchema{c.name, c.type, c.unit, false, ""});
    }

    wb.create_or_replace_sheet(target_sheet, std::move(schemas));
    Sheet* sh = wb.get_sheet(target_sheet);
    if (!sh) {
        res.ok = false;
        res.error = "Failed to create materialized sheet";
        return res;
    }
    // Row-shaped state of the previous result would now cover the wrong rows: a merge would hide
    // new values, a filter would hide arbitrary rows. Formatting, rules and charts stay, like an
    // Excel query refresh.
    sh->merges.clear();
    sh->filter = AutoFilter{};
    sh->spills.clear();

    std::vector<CellChange> changes;
    for (uint64_t r = 0; r < res.rows.size(); ++r) {
        for (uint32_t c = 0; c < res.columns.size(); ++c) {
            const CellValue& val = res.rows[static_cast<size_t>(r)][c];
            if (!val.is_empty()) {
                sh->columns[c].set_value(r, val);
                sh->max_row = std::max(sh->max_row, r + 1);
            }
        }
    }

    wb.versioning().record_commit(
        "main",
        author,
        "sql_materialize",
        "Materialized SQL query into sheet '" + target_sheet + "' (" + std::to_string(res.rows.size()) + " rows)",
        std::move(changes));
    // Formulas elsewhere that read the view must see the new rows (this also bumps the revision)
    wb.rebuild_dag_and_recalc_all();
    return res;
}

SqlResult SqlEngine::bind_query_sheet(
    Workbook& wb,
    const std::string& target_sheet,
    std::string_view sql,
    const SqlExecOptions& opts,
    const std::string& author) {
    SqlResult res = materialize_query_sheet(wb, target_sheet, sql, opts, author);
    if (!res.ok) return res;
    if (Sheet* sh = wb.get_sheet(target_sheet)) {
        sh->sql_binding.active = true;
        sh->sql_binding.sql = std::string(sql);
        sh->sql_binding.last_rows = res.rows.size();
    }
    return res;
}

SqlResult SqlEngine::refresh_bound_view(
    Workbook& wb,
    const std::string& target_sheet,
    const SqlExecOptions& opts,
    const std::string& author) {
    SqlResult res;
    const Sheet* sh = wb.get_sheet(target_sheet);
    if (!sh) {
        res.ok = false;
        res.error = "Bound view sheet not found: " + target_sheet;
        return res;
    }
    if (!sh->sql_binding.active || sh->sql_binding.sql.empty()) {
        res.ok = false;
        res.error = "Sheet '" + target_sheet + "' is not dynamically bound to a SQL query";
        return res;
    }
    std::string query = sh->sql_binding.sql;
    return bind_query_sheet(wb, target_sheet, query, opts, author);
}

SqlRefreshReport SqlEngine::refresh_all_bound_views(
    Workbook& wb,
    const SqlExecOptions& opts,
    const std::string& author) {
    SqlRefreshReport report;
    std::vector<std::string> targets;
    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        if (sh && sh->sql_binding.active && !sh->sql_binding.sql.empty()) {
            targets.push_back(sname);
        }
    }
    for (const auto& target : targets) {
        SqlResult r = refresh_bound_view(wb, target, opts, author);
        if (r.ok) {
            ++report.refreshed_sheets;
        } else {
            ++report.failed_sheets;
            report.errors.push_back(target + ": " + r.error);
        }
    }
    return report;
}

} // namespace aegis
