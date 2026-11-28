#include "core/schema_contract.hpp"

#include <algorithm>

namespace aegis {

namespace {

bool bounds_are_dates(const ColumnSchema& col) {
    return col.type == StrongType::IsoDate;
}

std::string column_label(const ColumnSchema& col) {
    return col.name.empty() ? std::string("(이름 없는 열)") : col.name;
}

std::string clip(std::string_view s, size_t max_bytes = 40) {
    if (s.size() <= max_bytes) return std::string(s);
    size_t cut = max_bytes;
    while (cut > 0 && (static_cast<unsigned char>(s[cut]) & 0xC0) == 0x80) --cut; // keep UTF-8 whole
    return std::string(s.substr(0, cut)) + "...";
}

} // namespace

std::optional<std::string> validate_contract_definition(const ColumnSchema& col) {
    if (!col.regex_pattern.empty()) {
        std::string err;
        if (!RegexLite::compile(col.regex_pattern, err)) return "정규식 오류: " + err;
    }
    for (const std::string* b : {&col.min_val, &col.max_val}) {
        if (b->empty()) continue;
        if (col.type == StrongType::String || col.type == StrongType::Bool)
            return "텍스트/논리 형식 열에는 최소·최대값을 둘 수 없습니다";
        if (bounds_are_dates(col)) {
            if (!IsoDate::parse(*b)) return "날짜 열의 최소·최대값은 YYYY-MM-DD 형식이어야 합니다: " + *b;
        } else if (!Decimal128::parse(trim_sv(*b))) {
            return "최소·최대값이 숫자가 아닙니다: " + *b;
        }
    }
    if (!col.min_val.empty() && !col.max_val.empty()) {
        if (bounds_are_dates(col)) {
            if (*IsoDate::parse(col.max_val) < *IsoDate::parse(col.min_val)) return "최대값이 최소값보다 작습니다";
        } else if (*Decimal128::parse(trim_sv(col.max_val)) < *Decimal128::parse(trim_sv(col.min_val))) {
            return "최대값이 최소값보다 작습니다";
        }
    }
    return std::nullopt;
}

std::string describe_contract(const ColumnSchema& col) {
    std::string out(to_string(col.type));
    if (!col.unit.is_empty()) out += " [" + col.unit.to_string() + "]";
    if (col.not_null) out += ", 필수";
    if (col.unique) out += ", 고유";
    if (!col.min_val.empty() || !col.max_val.empty())
        out += ", " + (col.min_val.empty() ? std::string("-inf") : col.min_val) + " ~ " +
               (col.max_val.empty() ? std::string("+inf") : col.max_val);
    if (!col.regex_pattern.empty()) out += ", /" + col.regex_pattern + "/";
    return out;
}

ContractValidator::ContractValidator(std::vector<ColumnSchema> columns) : cols_(std::move(columns)) {
    compiled_.resize(cols_.size());
    for (size_t i = 0; i < cols_.size(); ++i) {
        const ColumnSchema& c = cols_[i];
        if (auto why = validate_contract_definition(c)) {
            error_ = column_label(c) + ": " + *why;
            return;
        }
        Compiled& k = compiled_[i];
        if (!c.regex_pattern.empty()) {
            std::string err;
            k.re = RegexLite::compile(c.regex_pattern, err);
        }
        if (bounds_are_dates(c)) {
            if (!c.min_val.empty()) k.tmin = IsoDate::parse(c.min_val);
            if (!c.max_val.empty()) k.tmax = IsoDate::parse(c.max_val);
        } else {
            if (!c.min_val.empty()) k.dmin = Decimal128::parse(trim_sv(c.min_val));
            if (!c.max_val.empty()) k.dmax = Decimal128::parse(trim_sv(c.max_val));
        }
    }
}

std::string ContractValidator::unique_key(const CellValue& v) {
    if (v.is_string()) return "s:" + std::get<std::string>(v.data);
    if (v.is_numeric()) {
        if (auto d = v.as_decimal()) return "n:" + d->to_string() + "|" + v.unit.to_string();
    }
    return "v:" + v.to_storage_string(true);
}

std::optional<std::string> ContractValidator::check_parsed(size_t col, std::string_view raw, const CellValue& v) const {
    if (col >= cols_.size()) return std::nullopt;
    const ColumnSchema& c = cols_[col];
    const Compiled& k = compiled_[col];
    const std::string name = column_label(c);
    std::string_view text = trim_sv(raw);
    if (v.is_empty() && text.empty()) {
        if (c.not_null) return name + ": 빈 값은 허용되지 않습니다";
        return std::nullopt;
    }
    if (k.re && !k.re->full_match(text)) return name + ": 형식 규칙(/" + c.regex_pattern + "/)에 맞지 않습니다 ('" + clip(text) + "')";
    if (k.tmin || k.tmax) {
        if (!v.is_date()) return name + ": 날짜가 아닙니다 ('" + clip(text) + "')";
        const IsoDate d = std::get<IsoDate>(v.data);
        if (k.tmin && d < *k.tmin) return name + ": " + c.min_val + " 이전 날짜입니다 (" + d.to_string() + ")";
        if (k.tmax && *k.tmax < d) return name + ": " + c.max_val + " 이후 날짜입니다 (" + d.to_string() + ")";
    }
    if (k.dmin || k.dmax) {
        auto d = v.is_numeric() ? v.as_decimal() : std::nullopt;
        if (!d) return name + ": 숫자가 아닙니다 ('" + clip(text) + "')";
        if (k.dmin && *d < *k.dmin) return name + ": 최소값 " + c.min_val + "보다 작습니다 (" + d->to_string() + ")";
        if (k.dmax && *k.dmax < *d) return name + ": 최대값 " + c.max_val + "보다 큽니다 (" + d->to_string() + ")";
    }
    return std::nullopt;
}

std::optional<std::string> ContractValidator::check_value(size_t col, std::string_view raw, CellValue* parsed) const {
    if (col >= cols_.size()) return std::nullopt;
    const ColumnSchema& c = cols_[col];
    std::string_view text = trim_sv(raw);
    if (text.empty()) return check_parsed(col, raw, CellValue::empty());
    // A formula is judged by its result once calculated (Workbook::enforce_contract does that)
    if (text.front() == '=') return std::nullopt;
    auto pr = parse_strict_value(raw, c.type, c.unit);
    if (!pr.ok) return column_label(c) + ": 형식 오류 - " + pr.error_message;
    if (auto why = check_parsed(col, raw, pr.value)) return why;
    if (parsed) *parsed = std::move(pr.value);
    return std::nullopt;
}

void ContractValidator::seed_unique(size_t col, const CellValue& v) {
    if (col >= cols_.size() || !cols_[col].unique || v.is_empty()) return;
    compiled_[col].seen.insert(unique_key(v));
}

bool ContractValidator::is_duplicate(size_t col, const CellValue& v) const {
    if (col >= cols_.size() || !cols_[col].unique || v.is_empty()) return false;
    return compiled_[col].seen.count(unique_key(v)) > 0;
}

std::vector<std::string> ContractValidator::check_row(const std::vector<std::string_view>& fields) {
    std::vector<std::string> reasons;
    std::vector<std::pair<size_t, std::string>> keys;
    for (size_t i = 0; i < cols_.size(); ++i) {
        std::string_view raw = i < fields.size() ? fields[i] : std::string_view{};
        CellValue v;
        if (auto why = check_value(i, raw, &v)) {
            reasons.push_back(std::move(*why));
            continue;
        }
        if (cols_[i].unique && !v.is_empty()) {
            std::string key = unique_key(v);
            const bool dup = compiled_[i].seen.count(key) > 0 ||
                             std::any_of(keys.begin(), keys.end(), [&](const auto& p) { return p.first == i && p.second == key; });
            if (dup) {
                reasons.push_back(column_label(cols_[i]) + ": 중복 값입니다 ('" + clip(trim_sv(raw)) + "')");
                continue;
            }
            keys.emplace_back(i, std::move(key));
        }
    }
    if (reasons.empty()) {
        for (auto& [i, key] : keys) compiled_[i].seen.insert(std::move(key));
    }
    return reasons;
}

std::vector<int> bind_contract_columns(
    const std::vector<ColumnSchema>& contract,
    const std::vector<std::string>& headers,
    std::vector<std::string>& missing) {
    std::vector<int> map(headers.size(), -1);
    missing.clear();
    for (size_t ci = 0; ci < contract.size(); ++ci) {
        const std::string want = ascii_lower(trim_sv(contract[ci].name));
        bool found = false;
        for (size_t h = 0; h < headers.size(); ++h) {
            if (map[h] < 0 && ascii_lower(trim_sv(headers[h])) == want) {
                map[h] = static_cast<int>(ci);
                found = true;
                break;
            }
        }
        if (!found) missing.push_back(contract[ci].name);
    }
    return map;
}

std::string quarantine_sheet_name(std::string_view sheet) {
    return "_Quarantine_" + std::string(sheet);
}

} // namespace aegis
