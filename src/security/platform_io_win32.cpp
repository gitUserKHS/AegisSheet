#include "security/platform_io.hpp"

#include <windows.h>

#include <fstream>

namespace aegis::security {

std::optional<std::string> ansi_to_utf8(std::string_view bytes) {
    if (bytes.empty()) return std::string();
    if (bytes.size() > static_cast<size_t>(INT_MAX)) return std::nullopt;
    const int wlen = MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes.data(), static_cast<int>(bytes.size()), nullptr, 0);
    if (wlen <= 0) return std::nullopt;
    std::wstring w(static_cast<size_t>(wlen), L'\0');
    MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes.data(), static_cast<int>(bytes.size()), w.data(), wlen);
    const int u8len = WideCharToMultiByte(CP_UTF8, 0, w.data(), wlen, nullptr, 0, nullptr, nullptr);
    if (u8len <= 0) return std::nullopt;
    std::string out(static_cast<size_t>(u8len), '\0');
    WideCharToMultiByte(CP_UTF8, 0, w.data(), wlen, out.data(), u8len, nullptr, nullptr);
    return out;
}

namespace {

std::wstring utf8_to_wide(std::string_view s) {
    if (s.empty()) return {};
    int len = MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), nullptr, 0);
    if (len <= 0) return {};
    std::wstring w(static_cast<size_t>(len), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), w.data(), len);
    return w;
}

} // namespace

std::filesystem::path utf8_to_fs_path(std::string_view utf8_path) {
    return std::filesystem::path(utf8_to_wide(utf8_path));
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

    // Serialize the version check and replacement across GUI and MCP processes.
    // CREATE_NEW preserves an existing lock; Windows removes this one on close or process exit.
    struct WriteLock {
        HANDLE handle;
        ~WriteLock() {
            if (handle != INVALID_HANDLE_VALUE) CloseHandle(handle);
        }
    } lock{CreateFileW(
        (dst_p.wstring() + L".aegis-writelock").c_str(),
        GENERIC_WRITE | DELETE,
        0,
        nullptr,
        CREATE_NEW,
        FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE,
        nullptr)};
    if (lock.handle == INVALID_HANDLE_VALUE) {
        out_error = "Could not acquire the workbook write lock (Win32 error " + std::to_string(GetLastError()) + ")";
        return false;
    }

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

    if (!MoveFileExW(tmp_p.c_str(), dst_p.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
        out_error = "Atomic file replace failed (Win32 error " + std::to_string(GetLastError()) + ")";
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
