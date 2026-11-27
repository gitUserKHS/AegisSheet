#pragma once

#include "core/workbook.hpp"
#include "security/crypto.hpp"

#include <string>
#include <filesystem>

namespace aegis::mcp {

bool save_aegis_file(
    const Workbook& wb,
    const security::CryptoKeyStore& keystore,
    const std::string& utf8_path,
    std::string& out_error,
    std::filesystem::file_time_type* expected_version = nullptr);

bool load_aegis_file(
    Workbook& out_wb,
    security::CryptoKeyStore& out_keystore,
    const std::string& utf8_path,
    std::string& out_error);

} // namespace aegis::mcp
