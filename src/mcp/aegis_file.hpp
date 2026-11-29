#pragma once

#include "core/workbook.hpp"
#include "security/crypto.hpp"
#include "security/wasm_sandbox.hpp"

#include <filesystem>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace aegis::mcp {

// Largest .aegis document save_aegis_file writes and load_aegis_file reads (compact JSON)
inline constexpr uint64_t kMaxAegisFileBytes = 2ULL * 1024 * 1024 * 1024 - 1;

// Column-contract file used by `aegis_cli --validate-schema` and contract imports:
// {
//   "sheet": "Orders",          (optional: sheet to check inside an .xlsx/.aegis workbook)
//   "header_rows": 1,           (optional, default 1)
//   "columns": [
//     {"name": "order_id", "type": "Text", "not_null": true, "unique": true, "regex": "ORD-\\d{6}"},
//     {"name": "amount", "type": "Unit", "unit": "USD", "min": "0", "max": "1000000"},
//     {"name": "ordered", "type": "Date", "min": "2020-01-01"}
//   ]
// }
// type: Text | Decimal128 | Int64 | Double | Date | Bool | Unit (Decimal128 + unit) | Any
struct SchemaContractFile {
    std::string sheet;
    uint64_t header_rows = 1;
    std::vector<ColumnSchema> columns;
};

[[nodiscard]] std::optional<SchemaContractFile> parse_schema_contract(std::string_view json_text, std::string& out_error);
[[nodiscard]] std::optional<SchemaContractFile> load_schema_contract_file(const std::string& utf8_path, std::string& out_error);

bool save_aegis_file(
    const Workbook& wb,
    const security::CryptoKeyStore& keystore,
    const std::string& utf8_path,
    std::string& out_error,
    std::filesystem::file_time_type* expected_version = nullptr,
    const security::WasmSandbox* wasm = nullptr);

bool load_aegis_file(
    Workbook& out_wb,
    security::CryptoKeyStore& out_keystore,
    const std::string& utf8_path,
    std::string& out_error,
    security::WasmSandbox* out_wasm = nullptr);

// Exports the workbook's versioned audit trail as JSON or CSV.
// Fail-closed: encrypted columns are always masked ("<ENCRYPTED>") with hash metadata only.
[[nodiscard]] std::string export_audit_trail_json(
    const Workbook& wb,
    std::optional<ActorKind> actor_filter = std::nullopt);

[[nodiscard]] std::string export_audit_trail_csv(
    const Workbook& wb,
    std::optional<ActorKind> actor_filter = std::nullopt);

} // namespace aegis::mcp
