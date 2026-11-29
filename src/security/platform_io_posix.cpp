#include "security/platform_io.hpp"

#include <fstream>

namespace aegis::security {

std::optional<std::string> ansi_to_utf8(std::string_view /*bytes*/) {
    return std::nullopt; // POSIX systems are UTF-8; legacy code pages need an iconv backend
}

std::filesystem::path utf8_to_fs_path(std::string_view utf8_path) {
    return std::filesystem::path(std::u8string(utf8_path.begin(), utf8_path.end()));
}

std::string fs_path_to_utf8(const std::filesystem::path& path) {
    const auto u8 = path.u8string();
    return std::string(u8.begin(), u8.end());
}

bool atomic_write_file_utf8(
    std::string_view utf8_path,
    std::string_view payload,
    std::string& out_error,
    std::filesystem::file_time_type* expected_version) {
    const std::string tmp_utf8 = std::string(utf8_path) + ".tmp";
    std::filesystem::path tmp_p = utf8_to_fs_path(tmp_utf8);
    std::filesystem::path dst_p = utf8_to_fs_path(utf8_path);

    if (expected_version) {
        std::error_code error;
        auto current = std::filesystem::last_write_time(dst_p, error);
        if (error || current != *expected_version) {
            out_error = "Workbook changed on disk. Reopen the current file before retrying.";
            return false;
        }
    }

    {
        std::ofstream ofs(tmp_p, std::ios::binary | std::ios::trunc);
        if (!ofs) {
            out_error = "Failed to open temporary file for writing: " + tmp_utf8;
            return false;
        }
        ofs.write(payload.data(), static_cast<std::streamsize>(payload.size()));
        ofs.flush();
        if (!ofs) {
            out_error = "Failed writing file payload";
            return false;
        }
    }

    std::error_code ec;
    std::filesystem::rename(tmp_p, dst_p, ec);
    if (ec) {
        out_error = "Atomic rename failed: " + ec.message();
        return false;
    }

    if (expected_version) {
        std::error_code error;
        *expected_version = std::filesystem::last_write_time(dst_p, error);
        if (error) {
            out_error = "Workbook saved, but its new timestamp could not be read";
            return false;
        }
    }
    return true;
}

} // namespace aegis::security
