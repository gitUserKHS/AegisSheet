#include "mcp/json.hpp"

#include "core/types.hpp"

#include <cctype>
#include <charconv>
#include <cmath>
#include <cstdio>
#include <sstream>

namespace aegis::mcp {

std::optional<bool> JsonValue::as_bool() const noexcept {
    if (is_bool()) return std::get<bool>(data);
    return std::nullopt;
}

std::optional<int64_t> JsonValue::as_int() const noexcept {
    if (is_int()) return std::get<int64_t>(data);
    if (is_double()) {
        double d = std::get<double>(data);
        if (std::floor(d) == d && d >= -9e18 && d <= 9e18) {
            return static_cast<int64_t>(d);
        }
    }
    return std::nullopt;
}

std::optional<double> JsonValue::as_double() const noexcept {
    if (is_double()) return std::get<double>(data);
    if (is_int()) return static_cast<double>(std::get<int64_t>(data));
    return std::nullopt;
}

const std::string* JsonValue::as_string() const noexcept {
    return std::get_if<std::string>(&data);
}

const JsonArray* JsonValue::as_array() const noexcept {
    return std::get_if<JsonArray>(&data);
}

const JsonObject* JsonValue::as_object() const noexcept {
    return std::get_if<JsonObject>(&data);
}

JsonArray* JsonValue::as_array_mut() noexcept {
    return std::get_if<JsonArray>(&data);
}

JsonObject* JsonValue::as_object_mut() noexcept {
    return std::get_if<JsonObject>(&data);
}

const JsonValue* JsonValue::get(std::string_view key) const noexcept {
    const auto* obj = as_object();
    if (!obj) return nullptr;
    auto it = obj->find(std::string(key));
    return (it == obj->end()) ? nullptr : &it->second;
}

JsonValue& JsonValue::operator[](const std::string& key) {
    if (!is_object()) {
        data = JsonObject{};
    }
    return std::get<JsonObject>(data)[key];
}

namespace {

// Appends straight into one std::string: a stream wrote big workbooks (millions of cells) several
// times slower. The text is byte-for-byte what the stream produced.
void escape_json_string(std::string& out, std::string_view s) {
    out += '"';
    size_t plain = 0; // start of the run of bytes that need no escaping
    for (size_t i = 0; i < s.size(); ++i) {
        const unsigned char c = static_cast<unsigned char>(s[i]);
        const char* esc = nullptr;
        switch (c) {
            case '"': esc = "\\\""; break;
            case '\\': esc = "\\\\"; break;
            case '\b': esc = "\\b"; break;
            case '\f': esc = "\\f"; break;
            case '\n': esc = "\\n"; break;
            case '\r': esc = "\\r"; break;
            case '\t': esc = "\\t"; break;
            default:
                if (c >= 0x20) continue;
        }
        out.append(s.data() + plain, i - plain);
        plain = i + 1;
        if (esc) {
            out += esc;
        } else {
            char buf[8]{};
            std::snprintf(buf, sizeof(buf), "\\u%04x", c);
            out += buf;
        }
    }
    out.append(s.data() + plain, s.size() - plain);
    out += '"';
}

void dump_impl(std::string& out, const JsonValue& v, int indent, int depth) {
    auto nl = [&](int d) {
        if (indent >= 0) {
            out += '\n';
            out.append(static_cast<size_t>(d * indent), ' ');
        }
    };

    if (v.is_null()) {
        out += "null";
    } else if (v.is_bool()) {
        out += std::get<bool>(v.data) ? "true" : "false";
    } else if (v.is_int()) {
        char buf[24];
        auto [p, ec] = std::to_chars(buf, buf + sizeof buf, std::get<int64_t>(v.data));
        out.append(buf, p);
    } else if (v.is_double()) {
        double d = std::get<double>(v.data);
        if (!std::isfinite(d)) out += "null";
        else {
            char buf[64]{};
            std::snprintf(buf, sizeof(buf), "%.12g", d);
            out += buf;
        }
    } else if (v.is_string()) {
        escape_json_string(out, std::get<std::string>(v.data));
    } else if (v.is_array()) {
        const auto& arr = std::get<JsonArray>(v.data);
        if (arr.empty()) { out += "[]"; return; }
        out += '[';
        for (size_t i = 0; i < arr.size(); ++i) {
            if (i > 0) out += ',';
            nl(depth + 1);
            dump_impl(out, arr[i], indent, depth + 1);
        }
        nl(depth);
        out += ']';
    } else if (v.is_object()) {
        const auto& obj = std::get<JsonObject>(v.data);
        if (obj.empty()) { out += "{}"; return; }
        out += '{';
        size_t i = 0;
        for (const auto& [k, val] : obj) {
            if (i++ > 0) out += ',';
            nl(depth + 1);
            escape_json_string(out, k);
            out += indent >= 0 ? ": " : ":";
            dump_impl(out, val, indent, depth + 1);
        }
        nl(depth);
        out += '}';
    }
}

class JsonParser {
public:
    static constexpr int MAX_DEPTH = 64;

    explicit JsonParser(std::string_view src) : src_(src) {}

    std::string error;

    std::optional<JsonValue> parse_root() {
        skip_ws();
        auto val = parse_value(0);
        if (!val) return std::nullopt;
        skip_ws();
        if (pos_ != src_.size()) {
            error = "Trailing characters after JSON document";
            return std::nullopt;
        }
        return val;
    }

private:
    std::string_view src_;
    size_t pos_ = 0;

    void skip_ws() noexcept {
        while (pos_ < src_.size() &&
               (src_[pos_] == ' ' || src_[pos_] == '\t' || src_[pos_] == '\r' || src_[pos_] == '\n')) {
            ++pos_;
        }
    }

    char peek() const noexcept { return (pos_ < src_.size()) ? src_[pos_] : '\0'; }

    std::optional<JsonValue> parse_value(int depth) {
        if (depth > MAX_DEPTH) {
            error = "JSON nesting depth exceeds security limit (64)";
            return std::nullopt;
        }
        skip_ws();
        if (pos_ >= src_.size()) {
            error = "Unexpected end of JSON input";
            return std::nullopt;
        }
        char c = src_[pos_];
        if (c == 'n') return parse_null();
        if (c == 't' || c == 'f') return parse_bool();
        if (c == '"') {
            auto s = parse_string();
            if (!s) return std::nullopt;
            return JsonValue(std::move(*s));
        }
        if (c == '[') return parse_array(depth + 1);
        if (c == '{') return parse_object(depth + 1);
        if (c == '-' || (c >= '0' && c <= '9')) return parse_number();

        error = std::string("Unexpected JSON token: ") + c;
        return std::nullopt;
    }

    std::optional<JsonValue> parse_null() {
        if (src_.substr(pos_, 4) == "null") {
            pos_ += 4;
            return JsonValue(nullptr);
        }
        error = "Invalid literal (expected null)";
        return std::nullopt;
    }

    std::optional<JsonValue> parse_bool() {
        if (src_.substr(pos_, 4) == "true") {
            pos_ += 4;
            return JsonValue(true);
        }
        if (src_.substr(pos_, 5) == "false") {
            pos_ += 5;
            return JsonValue(false);
        }
        error = "Invalid boolean literal";
        return std::nullopt;
    }

    static bool hex4(std::string_view sv, uint32_t& out) {
        if (sv.size() < 4) return false;
        uint32_t v = 0;
        for (int i = 0; i < 4; ++i) {
            char c = sv[static_cast<size_t>(i)];
            v <<= 4;
            if (c >= '0' && c <= '9') v |= static_cast<uint32_t>(c - '0');
            else if (c >= 'a' && c <= 'f') v |= static_cast<uint32_t>(c - 'a' + 10);
            else if (c >= 'A' && c <= 'F') v |= static_cast<uint32_t>(c - 'A' + 10);
            else return false;
        }
        out = v;
        return true;
    }

    static void append_utf8(std::string& out, uint32_t cp) {
        if (cp <= 0x7F) {
            out.push_back(static_cast<char>(cp));
        } else if (cp <= 0x7FF) {
            out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else if (cp <= 0xFFFF) {
            out.push_back(static_cast<char>(0xE0 | (cp >> 12)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else {
            out.push_back(static_cast<char>(0xF0 | (cp >> 18)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        }
    }

    std::optional<std::string> parse_string() {
        if (src_[pos_] != '"') return std::nullopt;
        ++pos_;
        std::string out;
        while (pos_ < src_.size()) {
            // Copy the run of ordinary bytes up to the next quote, escape or control byte in one go
            // (byte-by-byte push_back made opening a big workbook several seconds slower)
            size_t run = pos_;
            while (run < src_.size()) {
                const auto u = static_cast<unsigned char>(src_[run]);
                if (u == '"' || u == '\\' || u < 0x20) break;
                ++run;
            }
            out.append(src_.data() + pos_, run - pos_);
            pos_ = run;
            if (pos_ >= src_.size()) break;
            char c = src_[pos_++];
            if (c == '"') return out;
            if (static_cast<unsigned char>(c) < 0x20) {
                error = "Unescaped control character in JSON string";
                return std::nullopt;
            }
            if (c == '\\') {
                if (pos_ >= src_.size()) { error = "Unterminated escape"; return std::nullopt; }
                char esc = src_[pos_++];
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
                        if (pos_ + 4 > src_.size()) { error = "Bad \\u escape"; return std::nullopt; }
                        uint32_t cp = 0;
                        if (!hex4(src_.substr(pos_, 4), cp)) { error = "Invalid hex in \\u"; return std::nullopt; }
                        pos_ += 4;
                        if (cp >= 0xD800 && cp <= 0xDBFF && pos_ + 6 <= src_.size() &&
                            src_[pos_] == '\\' && src_[pos_ + 1] == 'u') {
                            uint32_t low = 0;
                            if (hex4(src_.substr(pos_ + 2, 4), low) && low >= 0xDC00 && low <= 0xDFFF) {
                                pos_ += 6;
                                cp = 0x10000 + (((cp - 0xD800) << 10) | (low - 0xDC00));
                            }
                        }
                        // An unpaired surrogate escape has no UTF-8 form: store U+FFFD instead of CESU bytes
                        if (cp >= 0xD800 && cp <= 0xDFFF) cp = 0xFFFD;
                        append_utf8(out, cp);
                        break;
                    }
                    default:
                        error = "Invalid JSON escape character";
                        return std::nullopt;
                }
            } else {
                out.push_back(c);
            }
        }
        error = "Unterminated JSON string";
        return std::nullopt;
    }

    std::optional<JsonValue> parse_number() {
        size_t start = pos_;
        if (src_[pos_] == '-') ++pos_;
        bool is_float = false;
        while (pos_ < src_.size() && std::isdigit(static_cast<unsigned char>(src_[pos_]))) ++pos_;
        if (pos_ < src_.size() && src_[pos_] == '.') {
            is_float = true;
            ++pos_;
            while (pos_ < src_.size() && std::isdigit(static_cast<unsigned char>(src_[pos_]))) ++pos_;
        }
        if (pos_ < src_.size() && (src_[pos_] == 'e' || src_[pos_] == 'E')) {
            is_float = true;
            ++pos_;
            if (pos_ < src_.size() && (src_[pos_] == '+' || src_[pos_] == '-')) ++pos_;
            while (pos_ < src_.size() && std::isdigit(static_cast<unsigned char>(src_[pos_]))) ++pos_;
        }
        std::string_view sv = src_.substr(start, pos_ - start);
        if (!is_float) {
            int64_t iv = 0;
            auto [ptr, ec] = std::from_chars(sv.data(), sv.data() + sv.size(), iv);
            if (ec == std::errc{} && ptr == sv.data() + sv.size()) {
                return JsonValue(iv);
            }
        }
        double dv = 0.0;
        auto [ptr, ec] = std::from_chars(sv.data(), sv.data() + sv.size(), dv);
        if (ec != std::errc{} || ptr != sv.data() + sv.size()) {
            error = "Invalid JSON number";
            return std::nullopt;
        }
        return JsonValue(dv);
    }

    std::optional<JsonValue> parse_array(int depth) {
        ++pos_; // '['
        JsonArray arr;
        arr.reserve(4); // most arrays in a workbook are [row, value] pairs: no regrowth for those
        skip_ws();
        if (peek() == ']') { ++pos_; return JsonValue(std::move(arr)); }
        while (true) {
            auto elem = parse_value(depth);
            if (!elem) return std::nullopt;
            arr.push_back(std::move(*elem));
            skip_ws();
            if (peek() == ',') { ++pos_; continue; }
            if (peek() == ']') { ++pos_; break; }
            error = "Expected ',' or ']' in JSON array";
            return std::nullopt;
        }
        return JsonValue(std::move(arr));
    }

    std::optional<JsonValue> parse_object(int depth) {
        ++pos_; // '{'
        JsonObject obj;
        skip_ws();
        if (peek() == '}') { ++pos_; return JsonValue(std::move(obj)); }
        while (true) {
            skip_ws();
            if (peek() != '"') {
                error = "Expected string key in JSON object";
                return std::nullopt;
            }
            auto key = parse_string();
            if (!key) return std::nullopt;
            skip_ws();
            if (peek() != ':') {
                error = "Expected ':' after JSON object key";
                return std::nullopt;
            }
            ++pos_;
            auto val = parse_value(depth);
            if (!val) return std::nullopt;
            obj[*key] = std::move(*val);
            skip_ws();
            if (peek() == ',') { ++pos_; continue; }
            if (peek() == '}') { ++pos_; break; }
            error = "Expected ',' or '}' in JSON object";
            return std::nullopt;
        }
        return JsonValue(std::move(obj));
    }
};

} // namespace

std::string JsonValue::dump(int indent) const {
    std::string out;
    dump_impl(out, *this, indent, 0);
    return out;
}

std::optional<JsonValue> JsonValue::parse(std::string_view input, std::string& out_error) {
    // RFC 8259 §8.1: JSON exchanged between systems must be UTF-8. Rejecting malformed bytes up front
    // keeps invalid sequences out of cell values, file names and MCP responses.
    if (!is_valid_utf8(input)) {
        out_error = "Invalid UTF-8 in JSON input";
        return std::nullopt;
    }
    JsonParser p(input);
    auto res = p.parse_root();
    if (!res) out_error = p.error;
    return res;
}

} // namespace aegis::mcp
