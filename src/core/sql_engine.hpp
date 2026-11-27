#pragma once

#include "core/types.hpp"

#include <cstdint>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace aegis {

class Workbook;

struct SqlColumnMeta {
    std::string name;
    StrongType type = StrongType::Any;
    Unit unit{};
    bool encrypted = false;
};

struct SqlExecOptions {
    bool mask_encrypted = false;
    bool forbid_encrypted_predicates = true;
    std::vector<std::string> allowed_sheets; // empty = all sheets permitted
    size_t max_scan_rows = 200'000;
};

struct SqlResult {
    bool ok = true;
    std::string error;
    std::vector<SqlColumnMeta> columns;
    std::vector<std::vector<CellValue>> rows;
    uint64_t rows_scanned = 0;
    double elapsed_ms = 0.0;
};

class SqlEngine {
public:
    [[nodiscard]] static SqlResult execute(
        const Workbook& wb,
        std::string_view sql,
        const SqlExecOptions& opts = {});

    [[nodiscard]] static SqlResult materialize_query_sheet(
        Workbook& wb,
        const std::string& target_sheet,
        std::string_view sql,
        const SqlExecOptions& opts = {},
        const std::string& author = "human");
};

} // namespace aegis
