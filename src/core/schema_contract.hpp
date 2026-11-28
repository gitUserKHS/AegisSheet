#pragma once

#include "core/regex_lite.hpp"
#include "core/storage.hpp"
#include "core/types.hpp"

#include <optional>
#include <string>
#include <string_view>
#include <unordered_set>
#include <vector>

namespace aegis {

// ============================================================================
// Column data contracts (Schema Contract)
//
// A contract column is a ColumnSchema whose type/unit plus not_null, unique,
// regex_pattern and min_val/max_val describe what a valid value looks like.
// Imports and pastes check every row; rows that break the contract are never
// coerced or silently stored - they are moved to a `_Quarantine_<Sheet>` sheet
// together with their source row number and the reason.
// ============================================================================

// Problems in the contract definition itself (invalid regex, bounds that do not parse)
[[nodiscard]] std::optional<std::string> validate_contract_definition(const ColumnSchema& col);

// Human-readable one-line summary ("Decimal128, 필수, 고유, 0 ~ 100")
[[nodiscard]] std::string describe_contract(const ColumnSchema& col);

class ContractValidator {
public:
    explicit ContractValidator(std::vector<ColumnSchema> columns);

    [[nodiscard]] bool ok() const noexcept { return error_.empty(); }
    [[nodiscard]] const std::string& error() const noexcept { return error_; }
    [[nodiscard]] const std::vector<ColumnSchema>& columns() const noexcept { return cols_; }

    // Value-level check of raw text against column `col` (type, not_null, regex, bounds).
    // `parsed` receives the strictly parsed value when the text is valid.
    [[nodiscard]] std::optional<std::string> check_value(size_t col, std::string_view raw, CellValue* parsed = nullptr) const;
    // Same checks for a value already parsed by the caller (e.g. Workbook::set_cell)
    [[nodiscard]] std::optional<std::string> check_parsed(size_t col, std::string_view raw, const CellValue& v) const;

    // Registers an existing value so later rows that repeat it violate `unique`
    void seed_unique(size_t col, const CellValue& v);
    [[nodiscard]] bool is_duplicate(size_t col, const CellValue& v) const;

    // Checks one row (fields[i] = raw text for contract column i; missing = blank).
    // Returns every violation; unique keys are recorded only when the row passes,
    // so a rejected row never makes a later valid row look like a duplicate.
    [[nodiscard]] std::vector<std::string> check_row(const std::vector<std::string_view>& fields);

    static std::string unique_key(const CellValue& v);

private:
    struct Compiled {
        std::optional<RegexLite> re;
        std::optional<Decimal128> dmin, dmax;
        std::optional<IsoDate> tmin, tmax;
        std::unordered_set<std::string> seen;
    };
    std::vector<ColumnSchema> cols_;
    std::vector<Compiled> compiled_;
    std::string error_;
};

// Maps data columns to contract columns by (trimmed, case-insensitive) header name.
// result[data_col] = contract column index or -1; `missing` lists contract columns absent from headers.
[[nodiscard]] std::vector<int> bind_contract_columns(
    const std::vector<ColumnSchema>& contract,
    const std::vector<std::string>& headers,
    std::vector<std::string>& missing);

// One rejected row on its way to the quarantine sheet
struct QuarantineRow {
    uint64_t source_row = 0;          // 1-based row number in the source (file line / sheet row)
    std::string reason;               // "; "-joined violations
    std::vector<std::string> fields;  // original raw text, one per source column
};

[[nodiscard]] std::string quarantine_sheet_name(std::string_view sheet);

} // namespace aegis
