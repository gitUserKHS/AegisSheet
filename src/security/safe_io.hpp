#pragma once

#include "core/workbook.hpp"

#include <cstdint>
#include <functional>
#include <map>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace aegis::security {

// ============================================================================
// Hardened CSV Parser & Formula Injection Neutralization
// ============================================================================
struct CsvImportOptions {
    size_t max_file_bytes = 512ULL * 1024 * 1024;
    size_t max_field_bytes = 65536;
    uint32_t max_columns = 1024;
    bool has_header = true;
    // Imported fields are stored as values and never compiled, so a field such as "=cmd|...",
    // "+82-10-..." or "@user" stays exactly as written (as text). This only counts them;
    // export_csv_safe() neutralises them when the data is written back to a CSV file.
    bool neutralize_formula_injection = true;
    bool infer_schema = true;
    // Column contracts, matched to the CSV header by name. When empty and reuse_sheet_contract is
    // set, the contracts of an existing sheet with the same name are used. Rows that break a
    // contract are not loaded; they go to `_Quarantine_<Sheet>` with their record number and reason.
    std::vector<ColumnSchema> contract;
    bool reuse_sheet_contract = true;
    // Zero-based column indexes. Explicit types are checked before replacing the target sheet.
    std::map<uint32_t, StrongType> column_types;
};

struct CsvImportReport {
    bool ok = true;
    std::string error;
    uint64_t rows_loaded = 0;
    uint32_t cols_loaded = 0;
    uint64_t neutralized_injections = 0; // formula-like fields, kept verbatim as text
    bool converted_from_ansi = false;    // the file was not UTF-8 (e.g. CP949 from Korean Excel)
    std::vector<std::string> warnings;
    // Schema contract results (zero / empty when no contract applied)
    bool contract_applied = false;
    uint64_t rows_quarantined = 0;
    std::string quarantine_sheet;
    std::vector<QuarantineRow> quarantined;           // record numbers are 1-based, header = 1
    std::map<std::string, uint64_t> violation_counts; // per contract column
};

[[nodiscard]] bool is_formula_injection_payload(std::string_view field) noexcept;
[[nodiscard]] std::string neutralize_csv_field(std::string_view field);

// Preview complete records from a bounded file prefix, including the possible header.
[[nodiscard]] std::vector<std::vector<std::string>> preview_csv_file(const std::string& file_path);

CsvImportReport import_csv_safe(
    Workbook& wb,
    const std::string& sheet_name,
    std::span<const char> bytes,
    const CsvImportOptions& opts = {});

CsvImportReport import_csv_file_safe(
    Workbook& wb,
    const std::string& sheet_name,
    const std::string& file_path,
    const CsvImportOptions& opts = {});

[[nodiscard]] std::string export_csv_safe(
    const Workbook& wb,
    const std::string& sheet_name,
    bool escape_formula_injection = true,
    bool for_agent = false);

// ============================================================================
// ZIP Bomb & Zip-Slip Path Traversal Validator (Zero-Trust XLSX Pre-Check)
// ============================================================================
struct ZipSecurityOptions {
    uint64_t max_uncompressed_bytes = 100ULL * 1024 * 1024;
    double max_compression_ratio = 100.0;
    uint32_t max_entries = 1000;
};

struct ZipValidationResult {
    bool safe = true;
    std::string reason;
    uint32_t entry_count = 0;
    uint64_t total_compressed = 0;
    uint64_t declared_uncompressed = 0;
};

[[nodiscard]] ZipValidationResult validate_zip_archive_safe(
    std::span<const uint8_t> data,
    const ZipSecurityOptions& opts = {});

// ============================================================================
// XXE / Billion-Laughs XML Defense
// ============================================================================
struct XmlValidationResult {
    bool safe = true;
    std::string reason;
};

[[nodiscard]] XmlValidationResult validate_xml_safe(std::string_view xml);

// ============================================================================
// Zero-Trust External Data Policy (Default Deny unless Allowlisted + Approved)
// ============================================================================
class ExternalDataPolicy {
public:
    void add_allowed_domain(std::string domain);
    void clear_allowed_domains();
    void set_approval_callback(std::function<bool(std::string_view url)> cb);

    struct Decision {
        bool allowed = false;
        std::string reason;
    };

    [[nodiscard]] Decision check_access(std::string_view url) const;

private:
    std::vector<std::string> allowed_domains_;
    std::function<bool(std::string_view url)> approval_cb_;
};

} // namespace aegis::security
