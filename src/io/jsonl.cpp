#include "io/jsonl.hpp"
#include "security/platform_io.hpp"

#include <algorithm>
#include <cctype>
#include <charconv>
#include <chrono>
#include <cmath>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <limits>
#include <unordered_map>

namespace aegis::io {

namespace {

constexpr uint8_t kTypeInt     = 1 << 0;
constexpr uint8_t kTypeDouble  = 1 << 1;
constexpr uint8_t kTypeBool    = 1 << 2;
constexpr uint8_t kTypeString  = 1 << 3;
constexpr uint8_t kTypeDecimal = 1 << 4;
constexpr uint8_t kSeenBigInt  = 1 << 5; // an integer beyond 2^53 (not exact as a double)

constexpr int64_t kMaxExactDoubleInt = int64_t(1) << 53;

bool fits_double_exactly(int64_t v) noexcept {
    return v >= -kMaxExactDoubleInt && v <= kMaxExactDoubleInt;
}

// A JSON number such as 19.99 or -0.125 has an exact decimal value; keep it exact (Decimal128,
// 9 fraction digits) instead of rounding it to the nearest double. Exponents and longer
// fractions fall back to double.
bool is_exact_decimal_token(std::string_view tok) noexcept {
    const size_t dot = tok.find('.');
    if (dot == std::string_view::npos) return false;
    if (tok.find_first_of("eE") != std::string_view::npos) return false;
    const size_t int_digits = dot - (tok.front() == '-' ? 1 : 0);
    const size_t frac_digits = tok.size() - dot - 1;
    return frac_digits >= 1 && frac_digits <= 9 && int_digits >= 1 && int_digits <= 20;
}

// Bounded single-line reader that never allocates past max_line_bytes.
// Returns false on EOF (with no bytes read). Sets `oversized = true` if line exceeded limit.
bool read_bounded_line(std::istream& in, std::string& out, size_t max_bytes, bool& oversized) {
    out.clear();
    oversized = false;
    bool got_any = false;
    char ch = 0;
    while (in.get(ch)) {
        got_any = true;
        if (ch == '\n') break;
        if (ch == '\r' && in.peek() == '\n') {
            in.get();
            break;
        }
        if (out.size() < max_bytes) {
            out.push_back(ch);
        } else {
            oversized = true;
            // Drain rest of oversized line without buffering
            in.ignore(std::numeric_limits<std::streamsize>::max(), '\n');
            break;
        }
    }
    return got_any;
}

void append_utf8_codepoint(std::string& out, uint32_t cp) {
    if (cp <= 0x7F) {
        out.push_back(static_cast<char>(cp));
    } else if (cp <= 0x7FF) {
        out.push_back(static_cast<char>(0xC0 | ((cp >> 6) & 0x1F)));
        out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
    } else if (cp <= 0xFFFF) {
        out.push_back(static_cast<char>(0xE0 | ((cp >> 12) & 0x0F)));
        out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
        out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
    } else if (cp <= 0x10FFFF) {
        out.push_back(static_cast<char>(0xF0 | ((cp >> 18) & 0x07)));
        out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
        out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
        out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
    }
}

bool parse_hex4(std::string_view s, size_t pos, uint32_t& out) noexcept {
    if (pos + 4 > s.size()) return false;
    uint32_t v = 0;
    for (size_t i = 0; i < 4; ++i) {
        char c = s[pos + i];
        uint32_t d = 0;
        if (c >= '0' && c <= '9') d = static_cast<uint32_t>(c - '0');
        else if (c >= 'a' && c <= 'f') d = static_cast<uint32_t>(c - 'a' + 10);
        else if (c >= 'A' && c <= 'F') d = static_cast<uint32_t>(c - 'A' + 10);
        else return false;
        v = (v << 4) | d;
    }
    out = v;
    return true;
}

// Fast single-pass streaming JSON object line parser with reusable scratch buffers.
// Directly populates sparse Sheet columns with zero full-file buffering and zero DOM allocation.
class StreamingJsonLineParser {
public:
    StreamingJsonLineParser(
        Sheet& sheet,
        const JsonlImportOptions& opts,
        std::unordered_map<std::string, uint32_t>& col_map,
        std::vector<uint8_t>& col_types,
        bool& truncated_cols)
        : sheet_(sheet),
          opts_(opts),
          col_map_(col_map),
          col_types_(col_types),
          truncated_cols_(truncated_cols) {}

    bool parse_line(std::string_view line, uint64_t row_idx) {
        s_ = line;
        pos_ = 0;
        row_idx_ = row_idx;
        prefix_buf_.clear();
        row_.clear();
        staged_name_bytes_ = 0;
        expanded_too_far_ = false;
        skip_ws();
        bool ok = pos_ < s_.size() && s_[pos_] == '{' && parse_object(0);
        if (ok) {
            skip_ws();
            ok = pos_ == s_.size() && !expanded_too_far_;
        }
        if (ok) {
            for (const auto& field : row_) {
                commit_cell(field.name, field.value, field.type_bit);
            }
        }
        return ok;
    }

private:
    static constexpr uint32_t kMaxRawSkipDepth = 64;

    void skip_ws() noexcept {
        while (pos_ < s_.size()) {
            char c = s_[pos_];
            if (c == ' ' || c == '\t' || c == '\r' || c == '\n') ++pos_;
            else break;
        }
    }

    bool parse_json_string(std::string& out) {
        out.clear();
        if (pos_ >= s_.size() || s_[pos_] != '"') return false;
        ++pos_;
        while (pos_ < s_.size()) {
            char c = s_[pos_++];
            if (c == '"') return true;
            if (static_cast<unsigned char>(c) < 0x20) return false;
            if (c != '\\') {
                out.push_back(c);
                continue;
            }
            if (pos_ >= s_.size()) return false;
            char esc = s_[pos_++];
            switch (esc) {
                case '"': out.push_back('"'); break;
                case '\\': out.push_back('\\'); break;
                case '/': out.push_back('/'); break;
                case 'b': out.push_back('\b'); break;
                case 'f': out.push_back('\f'); break;
                case 'n': out.push_back('\n'); break;
                case 'r': out.push_back('\r'); break;
                case 't': out.push_back('\t'); break;
                case 'u': {
                    uint32_t cp = 0;
                    if (!parse_hex4(s_, pos_, cp)) return false;
                    pos_ += 4;
                    if (cp >= 0xD800 && cp <= 0xDBFF) {
                        if (pos_ + 6 <= s_.size() && s_[pos_] == '\\' && s_[pos_ + 1] == 'u') {
                            uint32_t lo = 0;
                            if (parse_hex4(s_, pos_ + 2, lo) && lo >= 0xDC00 && lo <= 0xDFFF) {
                                pos_ += 6;
                                cp = 0x10000 + (((cp - 0xD800) << 10) | (lo - 0xDC00));
                            }
                        }
                    }
                    if (cp >= 0xD800 && cp <= 0xDFFF) cp = 0xFFFD; // unpaired surrogate: not encodable in UTF-8
                    append_utf8_codepoint(out, cp);
                    break;
                }
                default:
                    return false;
            }
        }
        return false;
    }

    bool skip_string_raw() noexcept {
        if (pos_ >= s_.size() || s_[pos_] != '"') return false;
        ++pos_;
        while (pos_ < s_.size()) {
            char c = s_[pos_++];
            if (c == '"') return true;
            if (static_cast<unsigned char>(c) < 0x20) return false;
            if (c == '\\') {
                if (pos_ >= s_.size()) return false;
                char esc = s_[pos_++];
                if (esc == 'u') {
                    uint32_t dummy = 0;
                    if (!parse_hex4(s_, pos_, dummy)) return false;
                    pos_ += 4;
                } else if (esc != '"' && esc != '\\' && esc != '/' && esc != 'b' &&
                           esc != 'f' && esc != 'n' && esc != 'r' && esc != 't') {
                    return false;
                }
            }
        }
        return false;
    }

    bool skip_number_raw() noexcept {
        if (pos_ >= s_.size()) return false;
        if (s_[pos_] == '-') ++pos_;
        if (pos_ >= s_.size()) return false;
        if (s_[pos_] == '0') {
            ++pos_;
        } else if (s_[pos_] >= '1' && s_[pos_] <= '9') {
            while (pos_ < s_.size() && s_[pos_] >= '0' && s_[pos_] <= '9') ++pos_;
        } else {
            return false;
        }
        if (pos_ < s_.size() && s_[pos_] == '.') {
            ++pos_;
            if (pos_ >= s_.size() || s_[pos_] < '0' || s_[pos_] > '9') return false;
            while (pos_ < s_.size() && s_[pos_] >= '0' && s_[pos_] <= '9') ++pos_;
        }
        if (pos_ < s_.size() && (s_[pos_] == 'e' || s_[pos_] == 'E')) {
            ++pos_;
            if (pos_ < s_.size() && (s_[pos_] == '+' || s_[pos_] == '-')) ++pos_;
            if (pos_ >= s_.size() || s_[pos_] < '0' || s_[pos_] > '9') return false;
            while (pos_ < s_.size() && s_[pos_] >= '0' && s_[pos_] <= '9') ++pos_;
        }
        return true;
    }

    bool skip_value_raw(uint32_t depth) noexcept {
        if (depth > kMaxRawSkipDepth) return false;
        skip_ws();
        if (pos_ >= s_.size()) return false;
        char c = s_[pos_];
        if (c == '"') return skip_string_raw();
        if (c == '{') {
            ++pos_;
            skip_ws();
            if (pos_ < s_.size() && s_[pos_] == '}') { ++pos_; return true; }
            while (true) {
                skip_ws();
                if (!skip_string_raw()) return false;
                skip_ws();
                if (pos_ >= s_.size() || s_[pos_] != ':') return false;
                ++pos_;
                if (!skip_value_raw(depth + 1)) return false;
                skip_ws();
                if (pos_ >= s_.size()) return false;
                if (s_[pos_] == ',') { ++pos_; continue; }
                if (s_[pos_] == '}') { ++pos_; return true; }
                return false;
            }
        }
        if (c == '[') {
            ++pos_;
            skip_ws();
            if (pos_ < s_.size() && s_[pos_] == ']') { ++pos_; return true; }
            while (true) {
                if (!skip_value_raw(depth + 1)) return false;
                skip_ws();
                if (pos_ >= s_.size()) return false;
                if (s_[pos_] == ',') { ++pos_; continue; }
                if (s_[pos_] == ']') { ++pos_; return true; }
                return false;
            }
        }
        if (c == 't') {
            if (s_.substr(pos_, 4) == "true") { pos_ += 4; return true; }
            return false;
        }
        if (c == 'f') {
            if (s_.substr(pos_, 5) == "false") { pos_ += 5; return true; }
            return false;
        }
        if (c == 'n') {
            if (s_.substr(pos_, 4) == "null") { pos_ += 4; return true; }
            return false;
        }
        return skip_number_raw();
    }

    int32_t get_or_create_column(const std::string& col_name, StrongType initial_type = StrongType::Any) {
        auto it = col_map_.find(col_name);
        if (it != col_map_.end()) return static_cast<int32_t>(it->second);
        if (sheet_.columns.size() >= opts_.max_columns) {
            truncated_cols_ = true;
            return -1;
        }
        uint32_t idx = static_cast<uint32_t>(sheet_.columns.size());
        ColumnSchema cs;
        cs.name = col_name.empty() ? ("Col_" + std::to_string(idx + 1)) : col_name;
        cs.type = opts_.infer_column_types ? initial_type : StrongType::Any;
        sheet_.columns.emplace_back(std::move(cs));
        col_types_.push_back(0);
        col_map_.emplace(col_name, idx);
        return static_cast<int32_t>(idx);
    }

    static void migrate_column_type(Column& col, StrongType new_type) {
        if (col.schema.type == new_type) return;
        ColumnSchema next_schema = col.schema;
        next_schema.type = new_type;
        Column rebuilt(std::move(next_schema));
        for (uint64_t r : col.occupied_rows()) {
            CellValue v = col.get_raw_non_formula_value(r);
            if (!v.is_empty()) rebuilt.set_value(r, v);
        }
        col = std::move(rebuilt);
    }

    static StrongType type_for_bit(uint8_t type_bit) noexcept {
        switch (type_bit) {
            case kTypeInt: return StrongType::Int64;
            case kTypeDouble: return StrongType::Double;
            case kTypeBool: return StrongType::Bool;
            case kTypeString: return StrongType::String;
            case kTypeDecimal: return StrongType::Decimal128;
            default: return StrongType::Any;
        }
    }

    // Widens a column's type without ever rounding a value already stored in it:
    // Int64 -> Decimal128 is exact; Int64 -> Double only while every integer is below 2^53;
    // anything else becomes Any, which keeps each cell's own exact value.
    void widen_for(Column& col, uint8_t seen, StrongType incoming, const CellValue& val) {
        const StrongType cur = col.schema.type;
        if (cur == StrongType::Any || cur == incoming) return;
        if (cur == StrongType::Int64 && incoming == StrongType::Decimal128) {
            migrate_column_type(col, StrongType::Decimal128);
        } else if (cur == StrongType::Decimal128 && incoming == StrongType::Int64) {
            // Decimal128 holds every int64 exactly
        } else if (cur == StrongType::Int64 && incoming == StrongType::Double) {
            migrate_column_type(col, (seen & kSeenBigInt) ? StrongType::Any : StrongType::Double);
        } else if (cur == StrongType::Double && incoming == StrongType::Int64) {
            if (val.is_int() && !fits_double_exactly(std::get<int64_t>(val.data))) migrate_column_type(col, StrongType::Any);
        } else {
            migrate_column_type(col, StrongType::Any);
        }
    }

    void stage_cell(const std::string& name, CellValue value, uint8_t type_bit) {
        // Repeating a long object prefix must not inflate a bounded input line without limit.
        if (name.size() > opts_.max_line_bytes - staged_name_bytes_) {
            expanded_too_far_ = true;
            return;
        }
        staged_name_bytes_ += name.size();
        row_.push_back({name, std::move(value), type_bit});
    }

    void commit_cell(const std::string& col_name, const CellValue& val, uint8_t type_bit) {
        const StrongType incoming = type_for_bit(type_bit);
        int32_t ci = get_or_create_column(col_name, incoming);
        if (ci < 0 || type_bit == 0) return; // null creates the column and leaves the cell empty
        Column& col = sheet_.columns[static_cast<size_t>(ci)];
        uint8_t& seen = col_types_[static_cast<size_t>(ci)];

        if (opts_.infer_column_types) {
            if (seen == 0 && col.cell_count() == 0) {
                col.schema.type = incoming;
            } else {
                widen_for(col, seen, incoming, val);
            }
        }

        col.set_value(row_idx_, val);
        seen |= type_bit;
        if (val.is_int() && !fits_double_exactly(std::get<int64_t>(val.data))) seen |= kSeenBigInt;
    }

    bool parse_number_value(const std::string& col_name) {
        size_t start = pos_;
        if (!skip_number_raw()) return false;
        std::string_view tok = s_.substr(start, pos_ - start);
        bool is_float = (tok.find('.') != std::string_view::npos ||
                         tok.find('e') != std::string_view::npos ||
                         tok.find('E') != std::string_view::npos);
        if (!is_float) {
            int64_t iv = 0;
            auto [p, ec] = std::from_chars(tok.data(), tok.data() + tok.size(), iv);
            if (ec == std::errc{} && p == tok.data() + tok.size()) {
                stage_cell(col_name, CellValue::from_int(iv), kTypeInt);
                return true;
            }
        }
        if (is_exact_decimal_token(tok)) {
            stage_cell(col_name, CellValue::from_decimal(Decimal128::from_string(tok)), kTypeDecimal);
            return true;
        }
        double dv = 0.0;
        auto [p, ec] = std::from_chars(tok.data(), tok.data() + tok.size(), dv);
        if (ec != std::errc{} || p != tok.data() + tok.size() || !std::isfinite(dv)) {
            return false;
        }
        stage_cell(col_name, CellValue::from_double(dv), kTypeDouble);
        return true;
    }

    bool parse_object(uint32_t depth) {
        if (pos_ >= s_.size() || s_[pos_] != '{') return false;
        ++pos_;
        skip_ws();
        if (pos_ < s_.size() && s_[pos_] == '}') {
            ++pos_;
            return true;
        }

        const size_t saved_prefix_len = prefix_buf_.size();
        while (true) {
            skip_ws();
            if (!parse_json_string(key_buf_)) {
                prefix_buf_.resize(saved_prefix_len);
                return false;
            }
            skip_ws();
            if (pos_ >= s_.size() || s_[pos_] != ':') {
                prefix_buf_.resize(saved_prefix_len);
                return false;
            }
            ++pos_;
            skip_ws();
            if (pos_ >= s_.size()) {
                prefix_buf_.resize(saved_prefix_len);
                return false;
            }

            if (depth > 0) prefix_buf_.push_back('.');
            if (opts_.flatten_nested) {
                // Unescaped dots delimit segments. Escape literal dots and backslashes in keys.
                if (key_buf_.empty()) prefix_buf_ += "\\0";
                for (char ch : key_buf_) {
                    if (ch == '.' || ch == '\\') prefix_buf_.push_back('\\');
                    prefix_buf_.push_back(ch);
                }
            } else {
                prefix_buf_.append(key_buf_);
            }

            char c = s_[pos_];
            bool ok = true;
            if (c == '{') {
                if (opts_.flatten_nested && depth < opts_.max_flatten_depth) {
                    ok = parse_object(depth + 1);
                } else {
                    size_t raw_start = pos_;
                    ok = skip_value_raw(0);
                    if (ok) {
                        val_buf_.assign(s_.data() + raw_start, pos_ - raw_start);
                        stage_cell(prefix_buf_, CellValue::from_string(val_buf_), kTypeString);
                    }
                }
            } else if (c == '[') {
                size_t raw_start = pos_;
                ok = skip_value_raw(0);
                if (ok) {
                    val_buf_.assign(s_.data() + raw_start, pos_ - raw_start);
                    stage_cell(prefix_buf_, CellValue::from_string(val_buf_), kTypeString);
                }
            } else if (c == '"') {
                ok = parse_json_string(val_buf_);
                if (ok) {
                    // Preserve exact string without anti-mangling coercion ("00123", "1-2", etc.)
                    stage_cell(prefix_buf_, CellValue::from_string(val_buf_), kTypeString);
                }
            } else if (c == 't') {
                if (s_.substr(pos_, 4) == "true") {
                    pos_ += 4;
                    stage_cell(prefix_buf_, CellValue::from_bool(true), kTypeBool);
                } else {
                    ok = false;
                }
            } else if (c == 'f') {
                if (s_.substr(pos_, 5) == "false") {
                    pos_ += 5;
                    stage_cell(prefix_buf_, CellValue::from_bool(false), kTypeBool);
                } else {
                    ok = false;
                }
            } else if (c == 'n') {
                if (s_.substr(pos_, 4) == "null") {
                    pos_ += 4;
                    stage_cell(prefix_buf_, CellValue::empty(), 0);
                } else {
                    ok = false;
                }
            } else {
                ok = parse_number_value(prefix_buf_);
            }

            prefix_buf_.resize(saved_prefix_len);
            if (!ok) return false;

            skip_ws();
            if (pos_ >= s_.size()) return false;
            if (s_[pos_] == ',') {
                ++pos_;
                continue;
            }
            if (s_[pos_] == '}') {
                ++pos_;
                return true;
            }
            return false;
        }
    }

    Sheet& sheet_;
    const JsonlImportOptions& opts_;
    std::unordered_map<std::string, uint32_t>& col_map_;
    std::vector<uint8_t>& col_types_;
    bool& truncated_cols_;

    std::string_view s_;
    size_t pos_ = 0;
    uint64_t row_idx_ = 0;
    std::string prefix_buf_;
    std::string key_buf_;
    std::string val_buf_;
    struct Field {
        std::string name;
        CellValue value;
        uint8_t type_bit;
    };
    std::vector<Field> row_;
    size_t staged_name_bytes_ = 0;
    bool expanded_too_far_ = false;
};

} // namespace

JsonlImportReport import_jsonl_stream(
    Workbook& wb,
    const std::string& sheet_name,
    std::istream& in,
    const JsonlImportOptions& opts) {
    auto t0 = std::chrono::steady_clock::now();
    JsonlImportReport rep;
    rep.sheet = sheet_name.empty() ? "JsonlData" : sheet_name;

    if (opts.replace_sheet) {
        wb.create_or_replace_sheet(rep.sheet, {});
    } else if (!wb.get_sheet(rep.sheet)) {
        wb.create_sheet(rep.sheet, {});
    }
    Sheet* sh = wb.get_sheet(rep.sheet);
    if (!sh) {
        rep.ok = false;
        rep.error = "Failed to create target sheet: " + rep.sheet;
        return rep;
    }

    std::unordered_map<std::string, uint32_t> col_map;
    std::vector<uint8_t> col_types;
    col_map.reserve(64);
    col_types.reserve(64);
    for (uint32_t ci = 0; ci < sh->columns.size(); ++ci) {
        col_map[sh->columns[ci].schema.name] = ci;
        col_types.push_back(0);
    }

    bool truncated_cols = false;
    StreamingJsonLineParser parser(*sh, opts, col_map, col_types, truncated_cols);

    std::string line;
    line.reserve(4096);
    uint64_t row_idx = opts.replace_sheet ? 0 : sh->max_row;

    while (true) {
        bool oversized = false;
        if (!read_bounded_line(in, line, opts.max_line_bytes, oversized)) break;
        ++rep.lines_read;

        if (oversized) {
            ++rep.malformed_lines_skipped;
            if (!opts.skip_malformed_lines) {
                rep.ok = false;
                rep.error = "JSONL line " + std::to_string(rep.lines_read) + " exceeded max_line_bytes";
                break;
            }
            if (rep.warnings.size() < 20) {
                rep.warnings.push_back("Skipped oversized JSONL line " + std::to_string(rep.lines_read));
            }
            continue;
        }

        std::string_view sv(line);
        if (rep.lines_read == 1) {
            // Strip UTF-8 BOM if present
            if (sv.size() >= 3 &&
                static_cast<unsigned char>(sv[0]) == 0xEF &&
                static_cast<unsigned char>(sv[1]) == 0xBB &&
                static_cast<unsigned char>(sv[2]) == 0xBF) {
                sv.remove_prefix(3);
            }
        }
        sv = trim_sv(sv);
        if (sv.empty()) continue;
        if (!is_valid_utf8(sv)) { // stored as is it would make the saved .aegis unreadable
            ++rep.malformed_lines_skipped;
            if (!opts.skip_malformed_lines) {
                rep.ok = false;
                rep.error = "JSONL line " + std::to_string(rep.lines_read) + " is not valid UTF-8";
                break;
            }
            if (rep.warnings.size() < 20) rep.warnings.push_back("Skipped non-UTF-8 JSONL line " + std::to_string(rep.lines_read));
            continue;
        }

        if (rep.rows_loaded >= opts.max_rows) {
            rep.warnings.push_back("Stopped at max_rows cap (" + std::to_string(opts.max_rows) + ")");
            break;
        }

        if (!parser.parse_line(sv, row_idx)) {
            ++rep.malformed_lines_skipped;
            if (!opts.skip_malformed_lines) {
                rep.ok = false;
                rep.error = "Malformed JSON object on line " + std::to_string(rep.lines_read);
                break;
            }
            if (rep.warnings.size() < 20) {
                rep.warnings.push_back("Skipped malformed JSONL line " + std::to_string(rep.lines_read));
            }
            continue;
        }

        ++row_idx;
        ++rep.rows_loaded;
        sh->max_row = std::max(sh->max_row, row_idx);
    }

    if (truncated_cols) {
        rep.warnings.push_back("Columns exceeded max_columns cap (" + std::to_string(opts.max_columns) + "); extra keys ignored");
    }

    rep.cols_created = static_cast<uint32_t>(sh->columns.size());
    auto t1 = std::chrono::steady_clock::now();
    rep.elapsed_ms = std::chrono::duration<double, std::milli>(t1 - t0).count();
    return rep;
}

JsonlImportReport import_jsonl_file(
    Workbook& wb,
    const std::string& sheet_name,
    const std::string& utf8_path,
    const JsonlImportOptions& opts) {
    JsonlImportReport rep;
    rep.sheet = sheet_name;

    std::filesystem::path p = aegis::security::utf8_to_fs_path(utf8_path);
    // Declare io_buf BEFORE ifs so ifs closes and detaches from the buffer before io_buf is freed
    std::vector<char> io_buf(256 * 1024);
    std::ifstream ifs;
    ifs.rdbuf()->pubsetbuf(io_buf.data(), static_cast<std::streamsize>(io_buf.size()));
    ifs.open(p, std::ios::binary);
    if (!ifs) {
        rep.ok = false;
        rep.error = "Unable to open JSONL file: " + utf8_path;
        return rep;
    }
    return import_jsonl_stream(wb, sheet_name, ifs, opts);
}

} // namespace aegis::io
