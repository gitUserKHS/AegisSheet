#include "core/tidy_engine.hpp"

#include <cstdio>
#include <algorithm>
#include <cctype>
#include <set>
#include <sstream>

namespace aegis {

namespace {

bool is_digit_ch(char c) noexcept { return c >= '0' && c <= '9'; }

// Reads cell value virtually unmerging merged regions without modifying the Raw sheet
CellValue virtual_cell(const Sheet& sh, uint64_t r, uint32_t c, bool& out_is_encrypted) {
    out_is_encrypted = false;
    CellCoord target{r, c};
    if (const CellBlock* m = sh.merge_at(target)) {
        target = m->start;
    }
    if (target.col >= sh.columns.size()) return CellValue::empty();
    const Column& col = sh.columns[target.col];
    if (col.schema.encrypted) {
        out_is_encrypted = true;
        return CellValue::from_string("****");
    }
    return col.get_value(target.row);
}

std::string virtual_text(const Sheet& sh, uint64_t r, uint32_t c) {
    bool enc = false;
    CellValue v = virtual_cell(sh, r, c, enc);
    if (enc) return "****";
    if (v.is_empty()) return {};
    return v.to_display_string(false);
}

bool contains_subtotal_keyword(std::string_view text) {
    std::string low = ascii_lower(trim_sv(text));
    if (low.empty()) return false;
    static constexpr std::string_view kExactOrPrefix[] = {
        "total", "subtotal", "sub-total", "grand total", "sum"
    };
    for (auto kw : kExactOrPrefix) {
        if (low == kw || low.rfind(std::string(kw) + " ", 0) == 0 ||
            low.rfind(std::string(kw) + ":", 0) == 0 ||
            (low.size() > kw.size() + 1 && low.substr(low.size() - kw.size()) == kw && low[low.size() - kw.size() - 1] == ' ')) {
            return true;
        }
    }
    // Korean subtotal / total keywords (UTF-8)
    if (text.find("합계") != std::string_view::npos ||
        text.find("소계") != std::string_view::npos ||
        text.find("총계") != std::string_view::npos ||
        text.find("총합") != std::string_view::npos) {
        return true;
    }
    return false;
}

bool is_grand_total_keyword(std::string_view text) {
    std::string low = ascii_lower(trim_sv(text));
    return low == "total" || low == "grand total" ||
           text.find("총계") != std::string_view::npos ||
           text.find("총합") != std::string_view::npos ||
           (text.find("합계") != std::string_view::npos && text.find("소계") == std::string_view::npos);
}

bool is_row_blank(const Sheet& sh, uint64_t r, uint32_t ncols) {
    for (uint32_t c = 0; c < ncols; ++c) {
        if (c < sh.columns.size() && sh.columns[c].has_real_cell(r)) return false;
    }
    return true;
}

uint32_t count_distinct_nonempty_in_row(const Sheet& sh, uint64_t r, uint32_t ncols) {
    std::set<std::string> uniq;
    for (uint32_t c = 0; c < ncols; ++c) {
        std::string t = std::string(trim_sv(virtual_text(sh, r, c)));
        if (!t.empty()) uniq.insert(t);
    }
    return static_cast<uint32_t>(uniq.size());
}

bool row_looks_like_data(const Sheet& sh, uint64_t r, uint32_t ncols) {
    uint32_t numeric_cnt = 0;
    uint32_t non_empty = 0;
    uint32_t period_cnt = 0;
    for (uint32_t c = 0; c < ncols; ++c) {
        bool enc = false;
        CellValue v = virtual_cell(sh, r, c, enc);
        if (v.is_empty()) continue;
        ++non_empty;
        if (v.is_numeric()) ++numeric_cnt;
        else if (v.is_string() && TidyEngine::is_period_header(std::get<std::string>(v.data))) ++period_cnt;
    }
    if (non_empty == 0) return false;
    if (period_cnt >= 3) return false; // period header row, not data!
    return numeric_cnt > 0 && static_cast<double>(numeric_cnt) / static_cast<double>(non_empty) >= 0.30;
}

bool row_has_horizontal_merge(const Sheet& sh, uint64_t r) {
    for (const auto& m : sh.merges) {
        if (m.start.row <= r && r <= m.end.row && m.end.col > m.start.col) return true;
    }
    return false;
}

bool row_has_vertical_sum_formula(const Sheet& sh, uint64_t r, const std::vector<uint32_t>& check_cols) {
    for (uint32_t c : check_cols) {
        if (c >= sh.columns.size()) continue;
        if (auto f = sh.columns[c].get_formula(r)) {
            std::string up = ascii_upper(*f);
            if (up.find("SUM(") != std::string::npos || up.find("SUBTOTAL(") != std::string::npos) {
                return true;
            }
        }
    }
    return false;
}

std::string json_escape(std::string_view s) {
    std::string out;
    out.reserve(s.size() + 2);
    out.push_back('"');
    for (unsigned char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8]{};
                    std::snprintf(buf, sizeof(buf), "\\u%04x", c);
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(c));
                }
        }
    }
    out.push_back('"');
    return out;
}

// Minimal self-contained JSON parser for TidyRecipe (keeps aegis_core independent of aegis_mcp)
struct MiniJsonParser {
    std::string_view s;
    size_t pos = 0;

    void skip_ws() {
        while (pos < s.size() && (s[pos] == ' ' || s[pos] == '\t' || s[pos] == '\n' || s[pos] == '\r')) ++pos;
    }
    bool consume(char c) {
        skip_ws();
        if (pos < s.size() && s[pos] == c) { ++pos; return true; }
        return false;
    }
    std::optional<std::string> parse_string() {
        skip_ws();
        if (pos >= s.size() || s[pos] != '"') return std::nullopt;
        ++pos;
        std::string out;
        while (pos < s.size() && s[pos] != '"') {
            if (s[pos] == '\\') {
                ++pos;
                if (pos >= s.size()) return std::nullopt;
                switch (s[pos]) {
                    case '"': out.push_back('"'); break;
                    case '\\': out.push_back('\\'); break;
                    case '/': out.push_back('/'); break;
                    case 'n': out.push_back('\n'); break;
                    case 'r': out.push_back('\r'); break;
                    case 't': out.push_back('\t'); break;
                    default: out.push_back(s[pos]); break;
                }
                ++pos;
            } else {
                out.push_back(s[pos++]);
            }
        }
        if (pos >= s.size() || s[pos] != '"') return std::nullopt;
        ++pos;
        return out;
    }
    std::optional<int64_t> parse_int() {
        skip_ws();
        size_t start = pos;
        if (pos < s.size() && s[pos] == '-') ++pos;
        while (pos < s.size() && is_digit_ch(s[pos])) ++pos;
        if (pos == start || (pos == start + 1 && s[start] == '-')) return std::nullopt;
        if (pos - start > 18) return std::nullopt; // would overflow int64
        int64_t v = 0;
        for (size_t i = (s[start] == '-' ? start + 1 : start); i < pos; ++i) {
            v = v * 10 + (s[i] - '0');
        }
        return (s[start] == '-') ? -v : v;
    }
    std::optional<bool> parse_bool() {
        skip_ws();
        if (s.substr(pos, 4) == "true") { pos += 4; return true; }
        if (s.substr(pos, 5) == "false") { pos += 5; return false; }
        return std::nullopt;
    }
    std::optional<std::vector<uint32_t>> parse_u32_array() {
        if (!consume('[')) return std::nullopt;
        std::vector<uint32_t> out;
        skip_ws();
        if (consume(']')) return out;
        while (true) {
            auto v = parse_int();
            if (!v || *v < 0) return std::nullopt;
            out.push_back(static_cast<uint32_t>(*v));
            if (consume(']')) break;
            if (!consume(',')) return std::nullopt;
        }
        return out;
    }
    std::optional<std::vector<std::string>> parse_str_array() {
        if (!consume('[')) return std::nullopt;
        std::vector<std::string> out;
        skip_ws();
        if (consume(']')) return out;
        while (true) {
            auto v = parse_string();
            if (!v) return std::nullopt;
            out.push_back(std::move(*v));
            if (consume(']')) break;
            if (!consume(',')) return std::nullopt;
        }
        return out;
    }
    // Unknown keys are skipped recursively; nesting is capped so "[[[[..." cannot exhaust the stack
    bool skip_value(int depth = 0) {
        if (depth > 64) return false;
        skip_ws();
        if (pos >= s.size()) return false;
        if (s[pos] == '"') return parse_string().has_value();
        if (s[pos] == '{') {
            ++pos;
            if (consume('}')) return true;
            while (true) {
                if (!parse_string() || !consume(':') || !skip_value(depth + 1)) return false;
                if (consume('}')) return true;
                if (!consume(',')) return false;
            }
        }
        if (s[pos] == '[') {
            ++pos;
            if (consume(']')) return true;
            while (true) {
                if (!skip_value(depth + 1)) return false;
                if (consume(']')) return true;
                if (!consume(',')) return false;
            }
        }
        if (s.substr(pos, 4) == "true") { pos += 4; return true; }
        if (s.substr(pos, 5) == "false") { pos += 5; return true; }
        if (s.substr(pos, 4) == "null") { pos += 4; return true; }
        size_t start = pos;
        while (pos < s.size() && (is_digit_ch(s[pos]) || s[pos] == '-' || s[pos] == '+' || s[pos] == '.' || s[pos] == 'e' || s[pos] == 'E')) ++pos;
        return pos > start;
    }
};

} // namespace

std::string tidy_sheet_name(std::string_view raw_sheet) {
    return "_Tidy_" + std::string(raw_sheet);
}

std::string digest_sheet_name(std::string_view raw_sheet) {
    return "_Digest_" + std::string(raw_sheet);
}

std::string TidyRecipe::to_json() const {
    std::ostringstream oss;
    oss << "{\n"
        << "  \"version\": 1,\n"
        << "  \"header_start_row\": " << header_start_row << ",\n"
        << "  \"header_row_count\": " << header_row_count << ",\n"
        << "  \"data_start_row\": " << data_start_row << ",\n"
        << "  \"unmerge_and_fill_down\": " << (unmerge_and_fill_down ? "true" : "false") << ",\n"
        << "  \"drop_subtotal_rows\": " << (drop_subtotal_rows ? "true" : "false") << ",\n"
        << "  \"unpivot\": " << (unpivot ? "true" : "false") << ",\n"
        << "  \"var_name\": " << json_escape(var_name) << ",\n"
        << "  \"val_name\": " << json_escape(val_name) << ",\n"
        << "  \"id_cols\": [";
    for (size_t i = 0; i < id_cols.size(); ++i) oss << (i ? ", " : "") << id_cols[i];
    oss << "],\n  \"value_cols\": [";
    for (size_t i = 0; i < value_cols.size(); ++i) oss << (i ? ", " : "") << value_cols[i];
    oss << "],\n  \"column_names\": [";
    for (size_t i = 0; i < column_names.size(); ++i) oss << (i ? ", " : "") << json_escape(column_names[i]);
    oss << "]\n}\n";
    return oss.str();
}

std::optional<TidyRecipe> TidyRecipe::from_json(std::string_view json, std::string& out_error) {
    MiniJsonParser p{json, 0};
    if (!p.consume('{')) {
        out_error = "TidyRecipe JSON must start with '{'";
        return std::nullopt;
    }
    TidyRecipe r;
    if (p.consume('}')) return r;
    while (true) {
        auto key = p.parse_string();
        if (!key || !p.consume(':')) {
            out_error = "Malformed key in TidyRecipe JSON";
            return std::nullopt;
        }
        if (*key == "header_start_row") {
            auto v = p.parse_int();
            if (!v || *v < 0) { out_error = "Invalid header_start_row"; return std::nullopt; }
            r.header_start_row = static_cast<uint64_t>(*v);
        } else if (*key == "header_row_count") {
            auto v = p.parse_int();
            if (!v || *v < 1 || *v > 10) { out_error = "Invalid header_row_count"; return std::nullopt; }
            r.header_row_count = static_cast<uint32_t>(*v);
        } else if (*key == "data_start_row") {
            auto v = p.parse_int();
            if (!v || *v < 0) { out_error = "Invalid data_start_row"; return std::nullopt; }
            r.data_start_row = static_cast<uint64_t>(*v);
        } else if (*key == "unmerge_and_fill_down") {
            auto v = p.parse_bool();
            if (!v) { out_error = "Invalid unmerge_and_fill_down"; return std::nullopt; }
            r.unmerge_and_fill_down = *v;
        } else if (*key == "drop_subtotal_rows") {
            auto v = p.parse_bool();
            if (!v) { out_error = "Invalid drop_subtotal_rows"; return std::nullopt; }
            r.drop_subtotal_rows = *v;
        } else if (*key == "unpivot") {
            auto v = p.parse_bool();
            if (!v) { out_error = "Invalid unpivot"; return std::nullopt; }
            r.unpivot = *v;
        } else if (*key == "var_name") {
            auto v = p.parse_string();
            if (!v) { out_error = "Invalid var_name"; return std::nullopt; }
            r.var_name = std::move(*v);
        } else if (*key == "val_name") {
            auto v = p.parse_string();
            if (!v) { out_error = "Invalid val_name"; return std::nullopt; }
            r.val_name = std::move(*v);
        } else if (*key == "id_cols") {
            auto v = p.parse_u32_array();
            if (!v) { out_error = "Invalid id_cols"; return std::nullopt; }
            r.id_cols = std::move(*v);
        } else if (*key == "value_cols") {
            auto v = p.parse_u32_array();
            if (!v) { out_error = "Invalid value_cols"; return std::nullopt; }
            r.value_cols = std::move(*v);
        } else if (*key == "column_names") {
            auto v = p.parse_str_array();
            if (!v) { out_error = "Invalid column_names"; return std::nullopt; }
            r.column_names = std::move(*v);
        } else {
            if (!p.skip_value()) { out_error = "Malformed value for key: " + *key; return std::nullopt; }
        }
        if (p.consume('}')) break;
        if (!p.consume(',')) {
            out_error = "Expected ',' or '}' in TidyRecipe JSON";
            return std::nullopt;
        }
    }
    return r;
}

bool TidyEngine::is_period_header(std::string_view header) noexcept {
    std::string_view sv = trim_sv(header);
    if (sv.empty()) return false;
    // Handle flattened multi-row header like "2026_1월" or "H1_2026-01": check last token after '_' too
    if (auto us = sv.rfind('_'); us != std::string_view::npos && us + 1 < sv.size()) {
        if (is_period_header(sv.substr(us + 1))) return true;
    }

    std::string up = ascii_upper(sv);
    // YYYY-MM or YYYY/MM or YYYY.MM
    if (sv.size() == 7 && is_digit_ch(sv[0]) && is_digit_ch(sv[1]) && is_digit_ch(sv[2]) && is_digit_ch(sv[3]) &&
        (sv[4] == '-' || sv[4] == '/' || sv[4] == '.') && is_digit_ch(sv[5]) && is_digit_ch(sv[6])) {
        int mm = (sv[5] - '0') * 10 + (sv[6] - '0');
        return mm >= 1 && mm <= 12;
    }
    // YYYY-MM-DD
    if (IsoDate::parse(sv).has_value()) return true;
    // Q1..Q4 or YYYY-Q1..YYYY-Q4 or YYYYQ1
    if (up.size() == 2 && up[0] == 'Q' && up[1] >= '1' && up[1] <= '4') return true;
    if (up.size() == 7 && is_digit_ch(up[0]) && is_digit_ch(up[1]) && is_digit_ch(up[2]) && is_digit_ch(up[3]) &&
        (up[4] == '-' || up[4] == ' ') && up[5] == 'Q' && up[6] >= '1' && up[6] <= '4') return true;
    if (up.size() == 6 && is_digit_ch(up[0]) && is_digit_ch(up[1]) && is_digit_ch(up[2]) && is_digit_ch(up[3]) &&
        up[4] == 'Q' && up[5] >= '1' && up[5] <= '4') return true;
    // M1..M12 / M01..M12
    if ((up.size() == 2 || up.size() == 3) && up[0] == 'M' && is_digit_ch(up[1]) &&
        (up.size() == 2 || is_digit_ch(up[2]))) {
        int m = (up.size() == 2) ? (up[1] - '0') : ((up[1] - '0') * 10 + (up[2] - '0'));
        if (m >= 1 && m <= 12) return true;
    }
    // English month names
    static constexpr std::string_view kMonths[] = {
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
        "JANUARY", "FEBRUARY", "MARCH", "APRIL", "JUNE", "JULY", "AUGUST",
        "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER"
    };
    for (auto m : kMonths) {
        if (up == m) return true;
    }
    // Korean month: "1월".."12월", "01월".."12월", or "YYYY년 N월"
    if (sv.size() >= 4 && sv.substr(sv.size() - 3) == "\xEC\x9B\x94") { // "월" in UTF-8
        std::string_view pre = trim_sv(sv.substr(0, sv.size() - 3));
        if (auto sp = pre.rfind(' '); sp != std::string_view::npos) pre = trim_sv(pre.substr(sp + 1));
        if (pre.size() == 1 && is_digit_ch(pre[0]) && pre[0] >= '1') return true;
        if (pre.size() == 2 && is_digit_ch(pre[0]) && is_digit_ch(pre[1])) {
            int m = (pre[0] - '0') * 10 + (pre[1] - '0');
            if (m >= 1 && m <= 12) return true;
        }
    }
    // Korean quarter: "1분기".."4분기"
    if (sv.size() == 7 && sv[0] >= '1' && sv[0] <= '4' && sv.substr(1) == "\xEB\xB6\x84\xEA\xB8\xB0") {
        return true;
    }
    return false;
}

TidyAnalysis TidyEngine::analyze(const Workbook& wb, std::string_view sheet_name) {
    TidyAnalysis out;
    const Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh) {
        out.ok = false;
        out.error = "Sheet not found: " + std::string(sheet_name);
        return out;
    }
    out.source_sheet = sh->name;
    const uint32_t ncols = static_cast<uint32_t>(sh->columns.size());
    const uint64_t nrows = sh->max_row;
    if (ncols == 0 || nrows == 0) {
        out.ok = false;
        out.error = "Sheet is empty";
        return out;
    }

    // 1. Detect table header start by skipping leading blank / title / metadata banner rows
    uint64_t max_scan = std::min<uint64_t>(nrows, 20);
    uint32_t max_distinct_seen = 0;
    for (uint64_t r = 0; r < max_scan; ++r) {
        max_distinct_seen = std::max(max_distinct_seen, count_distinct_nonempty_in_row(*sh, r, ncols));
    }

    uint64_t hdr_start = 0;
    for (uint64_t r = 0; r < max_scan; ++r) {
        if (is_row_blank(*sh, r, ncols)) {
            out.skipped_title_rows.push_back(r);
            hdr_start = r + 1;
            continue;
        }
        uint32_t distinct = count_distinct_nonempty_in_row(*sh, r, ncols);
        // Single-value banner/title row above a multi-column table
        if (distinct <= 1 && max_distinct_seen >= 3) {
            out.skipped_title_rows.push_back(r);
            hdr_start = r + 1;
            continue;
        }
        // Key-value metadata row like "작성일 | 2026-11-29" above a wider table (>=4 cols)
        if (distinct == 2 && max_distinct_seen >= 4 && !row_has_horizontal_merge(*sh, r)) {
            std::string first = virtual_text(*sh, r, 0);
            if (first.find(':') != std::string::npos || first.find("작성") != std::string::npos ||
                first.find("단위") != std::string::npos || ascii_lower(first).find("report") != std::string::npos) {
                out.skipped_title_rows.push_back(r);
                hdr_start = r + 1;
                continue;
            }
        }
        break;
    }
    if (hdr_start >= nrows) hdr_start = 0;

    // 2. Detect multi-row header depth (1..3 rows)
    uint32_t hdr_count = 1;
    while (hdr_count < 3 && (hdr_start + hdr_count) < nrows) {
        const uint64_t next_r = hdr_start + hdr_count;
        if (is_row_blank(*sh, next_r, ncols)) break;
        if (row_looks_like_data(*sh, next_r, ncols)) break;
        // Include next_r if previous row had horizontal merges OR next_r has period headers / text sub-headers
        bool prev_merged = row_has_horizontal_merge(*sh, next_r - 1);
        uint32_t next_periods = 0;
        for (uint32_t c = 0; c < ncols; ++c) {
            if (is_period_header(virtual_text(*sh, next_r, c))) ++next_periods;
        }
        if (prev_merged || next_periods >= 3 || row_has_horizontal_merge(*sh, next_r)) {
            ++hdr_count;
        } else {
            break;
        }
    }

    // 3. Flatten multi-row headers into 상위헤더_하위헤더 (deduplicating vertically merged identical labels)
    TidyRecipe recipe;
    recipe.header_start_row = hdr_start;
    recipe.header_row_count = hdr_count;
    recipe.data_start_row = hdr_start + hdr_count;
    recipe.unmerge_and_fill_down = true;
    recipe.drop_subtotal_rows = true;

    recipe.column_names.resize(ncols);
    std::map<std::string, uint32_t> name_freq;
    for (uint32_t c = 0; c < ncols; ++c) {
        std::vector<std::string> parts;
        for (uint32_t h = 0; h < hdr_count; ++h) {
            std::string tok = std::string(trim_sv(virtual_text(*sh, hdr_start + h, c)));
            if (tok.empty()) continue;
            if (!parts.empty() && parts.back() == tok) continue;
            parts.push_back(std::move(tok));
        }
        std::string combined;
        for (size_t i = 0; i < parts.size(); ++i) {
            if (i > 0) combined.push_back('_');
            combined += parts[i];
        }
        if (combined.empty()) {
            combined = sh->columns[c].schema.name.empty() ? ("Col" + std::to_string(c + 1)) : sh->columns[c].schema.name;
        }
        uint32_t& cnt = name_freq[combined];
        if (cnt > 0) combined += "_" + std::to_string(cnt + 1);
        ++cnt;
        recipe.column_names[c] = std::move(combined);
    }

    // 4. Detect consecutive Wide period columns (>= 3) for Unpivot (Melt) proposal
    uint32_t best_start = 0, best_len = 0;
    uint32_t cur_start = 0, cur_len = 0;
    for (uint32_t c = 0; c < ncols; ++c) {
        if (is_period_header(recipe.column_names[c])) {
            if (cur_len == 0) cur_start = c;
            ++cur_len;
            if (cur_len > best_len) {
                best_start = cur_start;
                best_len = cur_len;
            }
        } else {
            cur_len = 0;
        }
    }

    if (best_len >= 3) {
        out.detected_wide_periods = true;
        recipe.unpivot = true;
        for (uint32_t c = best_start; c < best_start + best_len; ++c) {
            out.detected_period_cols.push_back(c);
            recipe.value_cols.push_back(c);
        }
        for (uint32_t c = 0; c < ncols; ++c) {
            if (c >= best_start && c < best_start + best_len) continue;
            // Exclude right-hand row-total summary column from id_cols/value_cols
            if (c >= best_start + best_len && contains_subtotal_keyword(recipe.column_names[c])) {
                out.excluded_total_cols.push_back(c);
                continue;
            }
            if (c < best_start) {
                recipe.id_cols.push_back(c);
            }
        }
    } else {
        for (uint32_t c = 0; c < ncols; ++c) {
            recipe.id_cols.push_back(c);
        }
    }

    // 5. Identify subtotal / total rows in data region and capture Decimal128 totals for reconciliation
    uint64_t clean_data_rows = 0;
    const auto& sum_check_cols = recipe.unpivot ? recipe.value_cols : recipe.id_cols;
    for (uint64_t r = recipe.data_start_row; r < nrows; ++r) {
        if (is_row_blank(*sh, r, ncols)) continue;
        bool is_sub = row_has_vertical_sum_formula(*sh, r, sum_check_cols);
        std::string sub_label;
        const uint32_t label_limit = std::min<uint32_t>(ncols, std::max<uint32_t>(2, static_cast<uint32_t>(recipe.id_cols.size())));
        for (uint32_t c = 0; c < label_limit; ++c) {
            std::string t = virtual_text(*sh, r, c);
            if (contains_subtotal_keyword(t)) {
                is_sub = true;
                sub_label = t;
                break;
            }
        }
        if (is_sub) {
            SubtotalRecord sr;
            sr.source_row = r + 1;
            sr.label = sub_label.empty() ? "Subtotal/SUM row" : sub_label;
            sr.is_grand_total = is_grand_total_keyword(sr.label);
            const auto& sum_cols = recipe.unpivot ? recipe.value_cols : recipe.id_cols;
            for (uint32_t c : sum_cols) {
                bool enc = false;
                CellValue v = virtual_cell(*sh, r, c, enc);
                if (!enc && v.is_numeric()) {
                    Decimal128 d = v.as_decimal().value_or(Decimal128::from_double(v.as_double().value_or(0.0)).value_or(Decimal128{}));
                    sr.col_totals[c] = d;
                    if (auto next = sr.row_sum.checked_add(d)) sr.row_sum = *next;
                }
            }
            out.subtotal_rows.push_back(std::move(sr));
        } else {
            ++clean_data_rows;
        }
    }

    out.estimated_tidy_rows = recipe.unpivot ? (clean_data_rows * recipe.value_cols.size()) : clean_data_rows;
    out.suggested_recipe = std::move(recipe);
    return out;
}

TidyResult TidyEngine::apply(Workbook& wb, std::string_view sheet_name, const TidyRecipe& recipe) {
    TidyResult res;
    Sheet* raw = wb.get_sheet(sheet_name);
    if (!raw) {
        res.ok = false;
        res.error = "Sheet not found: " + std::string(sheet_name);
        return res;
    }

    // Re-analyze to capture subtotal verification metadata
    TidyAnalysis ana = analyze(wb, raw->name);
    std::set<uint64_t> subtotal_row_set;
    for (const auto& sr : ana.subtotal_rows) {
        subtotal_row_set.insert(sr.source_row - 1);
    }

    const std::string raw_name = raw->name;
    const uint32_t ncols = static_cast<uint32_t>(raw->columns.size());
    const uint64_t nrows = raw->max_row;
    const std::string tname = tidy_sheet_name(raw_name);
    const std::string dname = digest_sheet_name(raw_name);

    res.raw_sheet = raw_name;
    res.tidy_sheet = tname;
    res.digest_sheet = dname;
    res.applied_recipe = recipe;

    // Build column names fallback if caller didn't populate all
    auto col_title = [&](uint32_t c) -> std::string {
        if (c < recipe.column_names.size() && !recipe.column_names[c].empty()) return recipe.column_names[c];
        if (c < raw->columns.size() && !raw->columns[c].schema.name.empty()) return raw->columns[c].schema.name;
        return "Col" + std::to_string(c + 1);
    };

    // Detect if value_cols share a common unit
    Unit common_val_unit{};
    bool first_val_unit = true;
    for (uint32_t c : recipe.value_cols) {
        if (c >= ncols) continue;
        if (first_val_unit) {
            common_val_unit = raw->columns[c].schema.unit;
            first_val_unit = false;
        } else if (raw->columns[c].schema.unit != common_val_unit) {
            common_val_unit = Unit{};
        }
    }

    // Prepare Tidy sheet schema: _src_row + id_cols + (unpivot ? [var_name, val_name] : remaining)
    std::vector<ColumnSchema> tidy_cols;
    tidy_cols.push_back(ColumnSchema{"_src_row", StrongType::Int64, {}, false, "", 88});
    for (uint32_t c : recipe.id_cols) {
        if (c >= ncols) continue;
        ColumnSchema cs;
        cs.name = col_title(c);
        cs.type = raw->columns[c].schema.encrypted ? StrongType::String : StrongType::Any;
        cs.unit = raw->columns[c].schema.encrypted ? Unit{} : raw->columns[c].schema.unit;
        tidy_cols.push_back(std::move(cs));
    }
    if (recipe.unpivot) {
        tidy_cols.push_back(ColumnSchema{recipe.var_name.empty() ? "Period" : recipe.var_name, StrongType::String, {}, false, "", 120});
        tidy_cols.push_back(ColumnSchema{recipe.val_name.empty() ? "Value" : recipe.val_name, StrongType::Decimal128, common_val_unit, false, "", 132});
    }

    // Capture raw data BEFORE creating new sheets (which may reallocate wb.sheets_)
    struct ExtractedRow {
        uint64_t src_row_1based = 0;
        std::vector<CellValue> id_vals;
        std::vector<std::pair<std::string, CellValue>> period_vals;
    };
    std::vector<ExtractedRow> extracted;
    std::vector<CellValue> last_id_vals(recipe.id_cols.size(), CellValue::empty());

    // Fill-down restores hierarchical labels (a region written once above its rows). It must
    // never invent measures: an empty amount stays empty. Only the leading id columns up to the
    // first mostly-numeric one are treated as labels.
    std::vector<bool> fill_ok(recipe.id_cols.size(), false);
    {
        std::vector<uint64_t> numeric(recipe.id_cols.size(), 0), non_empty(recipe.id_cols.size(), 0);
        for (uint64_t r = recipe.data_start_row; r < nrows; ++r) {
            if (subtotal_row_set.count(r) || is_row_blank(*raw, r, ncols)) continue;
            for (size_t i = 0; i < recipe.id_cols.size(); ++i) {
                const uint32_t c = recipe.id_cols[i];
                if (c >= ncols) continue;
                bool enc = false;
                CellValue v = virtual_cell(*raw, r, c, enc);
                if (enc || v.is_empty()) continue;
                ++non_empty[i];
                if (v.is_numeric()) ++numeric[i];
            }
        }
        for (size_t i = 0; i < recipe.id_cols.size(); ++i) {
            if (non_empty[i] > 0 && numeric[i] * 2 >= non_empty[i]) break;
            fill_ok[i] = true;
        }
    }

    // Exact per-column totals of the data rows, reconciled column by column against the
    // sheet's own subtotal rows. A merged numeric block counts once (at its anchor).
    std::map<uint32_t, Decimal128> data_sums;
    bool sum_overflow = false;
    auto add_measure = [&](uint64_t r, uint32_t c, const CellValue& v) {
        if (!v.is_numeric()) return;
        if (const CellBlock* m = raw->merge_at({r, c}); m && !(m->start == CellCoord{r, c})) return;
        const Decimal128 d = v.as_decimal().value_or(Decimal128::from_double(v.as_double().value_or(0.0)).value_or(Decimal128{}));
        if (auto next = data_sums[c].checked_add(d)) data_sums[c] = *next;
        else sum_overflow = true;
    };

    for (uint64_t r = recipe.data_start_row; r < nrows; ++r) {
        if (is_row_blank(*raw, r, ncols)) continue;
        if (recipe.drop_subtotal_rows && subtotal_row_set.count(r) > 0) {
            ++res.subtotal_rows_excluded;
            continue;
        }
        ++res.source_data_rows;

        ExtractedRow er;
        er.src_row_1based = r + 1;
        er.id_vals.reserve(recipe.id_cols.size());
        for (size_t i = 0; i < recipe.id_cols.size(); ++i) {
            uint32_t c = recipe.id_cols[i];
            if (c >= ncols) { er.id_vals.push_back(CellValue::empty()); continue; }
            bool enc = false;
            CellValue v = virtual_cell(*raw, r, c, enc);
            if (!enc && !recipe.unpivot) add_measure(r, c, v);
            if (enc) {
                v = CellValue::from_string("****");
            } else if (v.is_empty() && recipe.unmerge_and_fill_down && fill_ok[i] && !last_id_vals[i].is_empty()) {
                // Fill-down hierarchical ID column values
                v = last_id_vals[i];
            } else if (!v.is_empty()) {
                last_id_vals[i] = v;
            }
            er.id_vals.push_back(std::move(v));
        }

        if (recipe.unpivot) {
            for (uint32_t vc : recipe.value_cols) {
                if (vc >= ncols) continue;
                bool enc = false;
                CellValue v = virtual_cell(*raw, r, vc, enc);
                if (enc) v = CellValue::from_string("****");
                if (!v.is_empty()) {
                    if (!enc) add_measure(r, vc, v);
                    if (v.is_numeric()) {
                        Decimal128 d = v.as_decimal().value_or(Decimal128::from_double(v.as_double().value_or(0.0)).value_or(Decimal128{}));
                        v = CellValue::from_decimal(d, common_val_unit);
                    }
                    er.period_vals.emplace_back(col_title(vc), std::move(v));
                }
            }
        }
        extracted.push_back(std::move(er));
    }

    // Reconcile column by column against the original subtotal rows: an explicit grand-total
    // row when there is one, otherwise the sum of the subtotal rows. Columns the subtotal rows
    // leave empty (labels, years, IDs) are not compared.
    std::map<uint32_t, Decimal128> reference;
    const SubtotalRecord* grand = nullptr;
    for (const auto& sr : ana.subtotal_rows) {
        if (sr.is_grand_total) grand = &sr;
    }
    if (grand) {
        reference = grand->col_totals;
    } else {
        for (const auto& sr : ana.subtotal_rows) {
            for (const auto& [c, d] : sr.col_totals) {
                if (auto next = reference[c].checked_add(d)) reference[c] = *next;
                else sum_overflow = true;
            }
        }
    }
    Decimal128 tidy_total{};
    if (reference.empty()) {
        for (const auto& [_, d] : data_sums) {
            if (auto next = tidy_total.checked_add(d)) tidy_total = *next;
            else sum_overflow = true;
        }
        res.totals_match_exact = true;
    } else {
        Decimal128 ref_total{};
        bool all_match = true;
        for (const auto& [c, d] : reference) {
            const auto it = data_sums.find(c);
            const Decimal128 got = (it == data_sums.end()) ? Decimal128{} : it->second;
            if (auto next = tidy_total.checked_add(got)) tidy_total = *next; else sum_overflow = true;
            if (auto next = ref_total.checked_add(d)) ref_total = *next; else sum_overflow = true;
            if (!(got == d)) {
                all_match = false;
                res.mismatched_columns.push_back(c);
            }
        }
        res.raw_subtotal_grand_total = ref_total;
        res.totals_match_exact = all_match;
    }
    res.tidy_grand_total = tidy_total;
    if (sum_overflow) res.totals_match_exact = false; // a total beyond Decimal128 cannot be reconciled
    // Built now: `raw` (and col_title) must not be used once new sheets are created below
    std::string mismatch_note;
    for (uint32_t c : res.mismatched_columns) mismatch_note += (mismatch_note.empty() ? "" : ", ") + col_title(c);

    // Create _Tidy_<Sheet> and write normalized records (row 0 = header row, rows 1.. = data)
    wb.create_or_replace_sheet(tname, tidy_cols);
    Sheet* tidy_sh = wb.get_sheet(tname);
    if (!tidy_sh) {
        res.ok = false;
        res.error = "Failed to create tidy sheet: " + tname;
        return res;
    }
    for (uint32_t c = 0; c < static_cast<uint32_t>(tidy_sh->columns.size()); ++c) {
        tidy_sh->columns[c].set_value(0, CellValue::from_string(tidy_sh->columns[c].schema.name));
    }
    uint64_t out_row = 1;
    for (const auto& er : extracted) {
        if (recipe.unpivot) {
            for (const auto& [period_lbl, val] : er.period_vals) {
                tidy_sh->columns[0].set_value(out_row, CellValue::from_int(static_cast<int64_t>(er.src_row_1based)));
                for (size_t i = 0; i < er.id_vals.size() && (i + 1) < tidy_sh->columns.size(); ++i) {
                    tidy_sh->columns[i + 1].set_value(out_row, er.id_vals[i]);
                }
                const size_t var_col = er.id_vals.size() + 1;
                const size_t val_col = var_col + 1;
                if (val_col < tidy_sh->columns.size()) {
                    tidy_sh->columns[var_col].set_value(out_row, CellValue::from_string(period_lbl));
                    tidy_sh->columns[val_col].set_value(out_row, val);
                }
                ++out_row;
            }
        } else {
            tidy_sh->columns[0].set_value(out_row, CellValue::from_int(static_cast<int64_t>(er.src_row_1based)));
            for (size_t i = 0; i < er.id_vals.size() && (i + 1) < tidy_sh->columns.size(); ++i) {
                tidy_sh->columns[i + 1].set_value(out_row, er.id_vals[i]);
            }
            ++out_row;
        }
    }
    tidy_sh->max_row = out_row;
    tidy_sh->frozen_rows = 1;
    res.tidy_rows_written = out_row - 1;

    // Create _Digest_<Sheet> summary report with 3-Layer provenance and Decimal128 reconciliation
    wb.create_or_replace_sheet(dname, {
        ColumnSchema{"Metric", StrongType::String, {}, false, "", 220},
        ColumnSchema{"Value", StrongType::Any, {}, false, "", 320},
        ColumnSchema{"Notes", StrongType::String, {}, false, "", 280}
    });
    Sheet* dig_sh = wb.get_sheet(dname);
    if (dig_sh) {
        uint64_t dr = 0;
        auto add_digest = [&](const std::string& k, const CellValue& v, const std::string& note = "") {
            dig_sh->columns[0].set_value(dr, CellValue::from_string(k));
            dig_sh->columns[1].set_value(dr, v);
            if (!note.empty()) dig_sh->columns[2].set_value(dr, CellValue::from_string(note));
            ++dr;
        };
        add_digest("Metric", CellValue::from_string("Value"), "Notes");
        add_digest("Layer Architecture", CellValue::from_string("3-Layer Non-Destructive"), raw_name + " -> " + tname + " -> " + dname);
        add_digest("Raw Sheet (Read-Only)", CellValue::from_string(raw_name), "Original layout preserved intact");
        add_digest("Tidy Sheet", CellValue::from_string(tname), "Includes _src_row provenance");
        add_digest("Source Data Rows", CellValue::from_int(static_cast<int64_t>(res.source_data_rows)), "Excluding title/header/subtotal rows");
        add_digest("Subtotal Rows Separated", CellValue::from_int(static_cast<int64_t>(res.subtotal_rows_excluded)), "Kept for reconciliation");
        add_digest("Tidy Rows Generated", CellValue::from_int(static_cast<int64_t>(res.tidy_rows_written)), recipe.unpivot ? "Unpivoted (Wide -> Long)" : "Normalized");
        add_digest("Tidy Grand Total (Decimal128)", CellValue::from_decimal(res.tidy_grand_total, common_val_unit), "Exact fixed-scale sum");
        if (res.raw_subtotal_grand_total) {
            add_digest("Original Subtotal Total", CellValue::from_decimal(*res.raw_subtotal_grand_total, common_val_unit),
                       res.totals_match_exact ? "EXACT MATCH (error = 0)" : "DIFF DETECTED");
            Decimal128 delta = res.tidy_grand_total - *res.raw_subtotal_grand_total;
            add_digest("Reconciliation Error", CellValue::from_decimal(delta, common_val_unit),
                       res.totals_match_exact ? "PASS" : ("CHECK: " + mismatch_note));
        }
        add_digest("Tidy Recipe JSON", CellValue::from_string(recipe.to_json()), "Reusable for next month's report");
        dig_sh->max_row = dr;
        dig_sh->frozen_rows = 1;
    }

    // Link all 3 layers (re-lookup pointers because create_or_replace_sheet may reallocate sheets_)
    if (Sheet* raw_again = wb.get_sheet(raw_name)) {
        raw_again->layer_link = LayerLink{SheetLayer::RawSnapshot, raw_name, true};
    }
    if (Sheet* tidy_again = wb.get_sheet(tname)) {
        tidy_again->layer_link = LayerLink{SheetLayer::Tidy, raw_name, false};
    }
    if (Sheet* dig_again = wb.get_sheet(dname)) {
        dig_again->layer_link = LayerLink{SheetLayer::Digest, raw_name, false};
    }

    wb.rebuild_dag_and_recalc_all();
    return res;
}

TidyResult TidyEngine::normalize_auto(Workbook& wb, std::string_view sheet_name) {
    TidyAnalysis ana = analyze(wb, sheet_name);
    if (!ana.ok) {
        TidyResult r;
        r.ok = false;
        r.error = ana.error;
        return r;
    }
    return apply(wb, sheet_name, ana.suggested_recipe);
}

} // namespace aegis
