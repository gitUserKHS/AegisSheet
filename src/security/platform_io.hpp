#pragma once

#include <filesystem>
#include <optional>
#include <string>
#include <string_view>

namespace aegis::security {

// Platform-abstracted UTF-8 path conversion and atomic write with cross-process locking.
// Implemented in platform_io_win32.cpp (Windows) and platform_io_posix.cpp (POSIX).
[[nodiscard]] std::filesystem::path utf8_to_fs_path(std::string_view utf8_path);
[[nodiscard]] std::string fs_path_to_utf8(const std::filesystem::path& path);

// Converts text in the system ANSI code page (CP949 on Korean Windows) to UTF-8.
// nullopt when the bytes are not valid in that code page or no conversion is available.
[[nodiscard]] std::optional<std::string> ansi_to_utf8(std::string_view bytes);

// Atomically replaces `utf8_path` with `payload`, holding an exclusive cross-process write lock
// and verifying `expected_version` (optimistic concurrency check) when non-null.
bool atomic_write_file_utf8(
    std::string_view utf8_path,
    std::string_view payload,
    std::string& out_error,
    std::filesystem::file_time_type* expected_version = nullptr);

} // namespace aegis::security
