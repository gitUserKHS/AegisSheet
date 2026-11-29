#pragma once

#include "core/workbook.hpp"

#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <vector>

namespace aegis::io {

// ============================================================================
// Excel .xlsx interoperability (Office Open XML SpreadsheetML)
//  - Import: values, shared strings, rich text, booleans, errors, dates (via number
//    formats), formulas incl. shared formulas, column widths. Formulas the engine
//    cannot compile fall back to Excel's cached value and are reported.
//  - Export: values, dates, units (as number formats), formulas with cached results,
//    column widths, optional header row with column names.
// Zero-trust: ZIP bomb / zip-slip pre-check, bounded DEFLATE output, DOCTYPE/ENTITY
// rejection - no external libraries are involved.
// ============================================================================
struct XlsxImportOptions {
    uint64_t max_cells = 20'000'000;
    uint64_t max_uncompressed_bytes = 1024ULL * 1024 * 1024;
    bool keep_formulas = true;
};

struct XlsxImportReport {
    bool ok = true;
    std::string error;
    std::vector<std::string> sheets;
    uint64_t cells = 0;
    uint64_t formulas = 0;
    uint64_t formulas_as_values = 0; // formulas we could not compile (cached value kept)
    std::vector<std::string> warnings;
};

struct XlsxExportOptions {
    bool include_decrypted = false;         // write plaintext of unlocked encrypted columns
    bool header_row_for_named_columns = true; // emit schema names as row 1 when customised
    bool macro_enabled = false;
};

struct XlsxExportReport {
    bool ok = true;
    std::string error;
    uint64_t cells = 0;
    std::vector<std::string> warnings;
};

// Imports every worksheet of the archive into wb (sheet names are de-duplicated).
XlsxImportReport import_xlsx(Workbook& wb, std::span<const uint8_t> bytes, const XlsxImportOptions& opts = {});
XlsxImportReport import_xlsx_file(Workbook& wb, const std::string& utf8_path, const XlsxImportOptions& opts = {});

XlsxExportReport export_xlsx(const Workbook& wb, std::vector<uint8_t>& out, const XlsxExportOptions& opts = {});
XlsxExportReport export_xlsx_file(const Workbook& wb, const std::string& utf8_path, const XlsxExportOptions& opts = {});

// Exposed for tests
[[nodiscard]] uint32_t crc32(std::span<const uint8_t> data);
[[nodiscard]] std::vector<uint8_t> deflate_raw(std::span<const uint8_t> in);
[[nodiscard]] std::optional<std::vector<uint8_t>> inflate_raw(std::span<const uint8_t> in, size_t max_out, std::string* err = nullptr);
// Minimal ZIP container (deflate, CRC-32, ZIP32 limits): the .aegis v3 file format uses it.
// zip_pack fails when an entry or the archive would exceed 4 GiB. zip_unpack runs the same
// zero-trust checks as an .xlsx import and stops at `max_total` uncompressed bytes.
[[nodiscard]] std::optional<std::vector<uint8_t>> zip_pack(const std::vector<std::pair<std::string, std::string>>& entries,
                                                           std::string& err);
[[nodiscard]] std::optional<std::vector<std::pair<std::string, std::string>>> zip_unpack(
    std::span<const uint8_t> bytes, uint64_t max_total, std::string& err);
// Excel requires the "_xlfn." prefix for post-2007 functions inside the file format
[[nodiscard]] std::string formula_to_ooxml(std::string_view formula_without_eq);

} // namespace aegis::io
