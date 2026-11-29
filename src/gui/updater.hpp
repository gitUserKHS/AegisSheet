#pragma once

#include "gui/update_logic.hpp"

#include <filesystem>
#include <string>

namespace aegis::gui {

struct UpdateCheckOutcome {
    bool ok = false;
    bool update_available = false;
    bool downloaded_verified = false;
    bool is_installer = true; // true = Setup.exe, false = portable ZIP
    std::string current_version;
    std::string latest_version;
    std::string html_url;
    std::string release_notes;
    std::filesystem::path downloaded_path;
    std::string sha256_hex;
    std::string error;
};

// Returns true if the current process appears to be an Inno Setup installation (unins000.exe beside exe)
[[nodiscard]] bool is_installed_copy();

// Queries GitHub Releases API (HTTPS via WinHTTP). If a newer release exists and auto_download is true,
// downloads the appropriate asset + SHA256SUMS.txt into download_dir and verifies its SHA-256 (fail-closed).
[[nodiscard]] UpdateCheckOutcome check_and_download_update(
    const std::string& current_version,
    const std::filesystem::path& download_dir,
    bool auto_download = true);

// Launches a verified downloaded Setup.exe installer with /SP- /SILENT /CLOSEAPPLICATIONS /AUTOUPDATE
// (or opens the folder containing a downloaded portable ZIP).
[[nodiscard]] bool launch_downloaded_update(const UpdateCheckOutcome& outcome, std::string& out_error);

} // namespace aegis::gui
