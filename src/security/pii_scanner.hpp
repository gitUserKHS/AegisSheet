#pragma once

#include "core/workbook.hpp"

#include <cstdint>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace aegis::security {

enum class PiiKind : uint8_t {
    KoreanRrn = 0, // Korean Resident Registration Number (주민등록번호)
    CreditCard,    // Payment card number (IIN prefix + Luhn checksum)
    Email,         // Email address
    PhoneNumber,   // Korean / international phone number
    ApiKey         // Common secret / API key prefixes (sk-, ghp_, AKIA, AIza, xoxb-, etc.)
};

[[nodiscard]] std::string_view to_string(PiiKind kind) noexcept;
[[nodiscard]] std::string_view display_name_ko(PiiKind kind) noexcept;

struct PiiScanOptions {
    double match_threshold = 0.30;      // Column flagged when matched / non_empty >= threshold
    uint64_t min_matches = 1;           // Minimum matching cells in a column
    uint64_t max_rows_to_scan = 50'000; // Upper bound on rows scanned per column
    bool skip_header_row = true;        // Exclude row 0 if it looks like a non-PII text header
    // Resident registration numbers, card numbers and API keys are flagged as soon as one is found,
    // whatever the ratio: a single secret in a notes column is already a leak
    bool always_flag_high_risk = true;
};

struct ColumnPiiFinding {
    std::string sheet;
    uint32_t col_idx = 0;
    std::string col_name;
    PiiKind dominant_kind = PiiKind::Email;
    std::map<PiiKind, uint64_t> kind_counts;
    uint64_t non_empty_scanned = 0;
    uint64_t matched_cells = 0;
    double match_ratio = 0.0;
};

struct PiiScanReport {
    std::string sheet;
    std::vector<ColumnPiiFinding> findings;
};

// Dependency-free, linear-time PII detector for import / bulk-paste protection.
// Fail-closed: already-encrypted columns are never decrypted or scanned.
class PiiScanner {
public:
    [[nodiscard]] static bool luhn_valid(std::string_view digits) noexcept;
    [[nodiscard]] static bool korean_rrn_checksum_valid(std::string_view digits13) noexcept;
    // 법인등록번호 check digit (weights 1,2,1,2,...): tells corporate numbers apart from RRNs
    [[nodiscard]] static bool korean_corporate_checksum_valid(std::string_view digits13) noexcept;
    [[nodiscard]] static bool ean13_valid(std::string_view digits13) noexcept;

    [[nodiscard]] static bool has_korean_rrn(std::string_view text) noexcept;
    [[nodiscard]] static bool has_credit_card(std::string_view text) noexcept;
    [[nodiscard]] static bool has_email(std::string_view text) noexcept;
    [[nodiscard]] static bool has_phone_number(std::string_view text) noexcept;
    [[nodiscard]] static bool has_api_key(std::string_view text) noexcept;

    [[nodiscard]] static std::optional<PiiKind> detect_cell_pii(std::string_view text) noexcept;

    [[nodiscard]] static PiiScanReport scan_sheet(
        const Workbook& wb,
        std::string_view sheet_name,
        const PiiScanOptions& opts = {});

    [[nodiscard]] static PiiScanReport scan_columns(
        const Workbook& wb,
        std::string_view sheet_name,
        const std::vector<uint32_t>& col_indices,
        const PiiScanOptions& opts = {});
};

} // namespace aegis::security
