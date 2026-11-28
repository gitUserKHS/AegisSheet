#pragma once

#include "core/workbook.hpp"

#include <cstddef>
#include <cstdint>
#include <iosfwd>
#include <string>
#include <vector>

namespace aegis::io {

struct JsonlImportOptions {
    bool flatten_nested = true;           // Flatten nested JSON objects into dot notation (e.g. user.id)
    uint32_t max_flatten_depth = 8;       // Maximum nesting depth when flattening; deeper objects become JSON text
    uint32_t max_columns = 1024;          // Column safety cap
    size_t max_line_bytes = 4 * 1024 * 1024; // Per-line safety cap (4 MiB)
    uint64_t max_rows = 2'000'000;        // Maximum rows to stream-import
    bool replace_sheet = true;            // Create or replace target sheet
    bool infer_column_types = true;       // Infer StrongType per column without coercing strings
    bool skip_malformed_lines = true;     // Skip broken/non-object lines with a warning instead of aborting
};

struct JsonlImportReport {
    bool ok = true;
    std::string error;
    std::string sheet;
    uint64_t lines_read = 0;
    uint64_t rows_loaded = 0;
    uint64_t malformed_lines_skipped = 0;
    uint32_t cols_created = 0;
    double elapsed_ms = 0.0;
    std::vector<std::string> warnings;
};

// Stream-imports newline-delimited JSON (.jsonl / .ndjson) directly into sparse columnar storage
// without loading the full file into memory.
[[nodiscard]] JsonlImportReport import_jsonl_stream(
    Workbook& wb,
    const std::string& sheet_name,
    std::istream& in,
    const JsonlImportOptions& opts = {});

[[nodiscard]] JsonlImportReport import_jsonl_file(
    Workbook& wb,
    const std::string& sheet_name,
    const std::string& utf8_path,
    const JsonlImportOptions& opts = {});

} // namespace aegis::io
