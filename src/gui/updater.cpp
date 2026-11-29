#include "gui/updater.hpp"

#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <shellapi.h>
#include <winhttp.h>

#include "gui/dialogs.hpp"
#include "security/platform_crypto.hpp"

#include <fstream>
#include <vector>

namespace aegis::gui {

namespace {

constexpr const wchar_t* kLatestApiUrl = L"https://api.github.com/repos/gitUserKHS/AegisSheet/releases/latest";
constexpr size_t kMaxApiBytes = 4 * 1024 * 1024;        // 4 MiB
constexpr size_t kMaxAssetBytes = 256 * 1024 * 1024;    // 256 MiB

struct WinHttpHandle {
    HINTERNET h = nullptr;
    WinHttpHandle() = default;
    explicit WinHttpHandle(HINTERNET handle) : h(handle) {}
    ~WinHttpHandle() { if (h) WinHttpCloseHandle(h); }
    WinHttpHandle(const WinHttpHandle&) = delete;
    WinHttpHandle& operator=(const WinHttpHandle&) = delete;
    operator HINTERNET() const noexcept { return h; }
    explicit operator bool() const noexcept { return h != nullptr; }
};

bool https_get_bytes(
    const std::wstring& url,
    const std::wstring& user_agent,
    const wchar_t* extra_headers,
    size_t max_bytes,
    std::vector<uint8_t>& out_bytes,
    std::string& out_error) {
    out_bytes.clear();

    URL_COMPONENTSW uc{};
    uc.dwStructSize = sizeof(uc);
    wchar_t host[256]{};
    wchar_t path[2048]{};
    uc.lpszHostName = host;
    uc.dwHostNameLength = static_cast<DWORD>(std::size(host));
    uc.lpszUrlPath = path;
    uc.dwUrlPathLength = static_cast<DWORD>(std::size(path));
    if (!WinHttpCrackUrl(url.c_str(), static_cast<DWORD>(url.size()), 0, &uc) ||
        uc.nScheme != INTERNET_SCHEME_HTTPS) {
        out_error = "Only HTTPS URLs are permitted";
        return false;
    }

    WinHttpHandle session(WinHttpOpen(
        user_agent.c_str(),
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_NO_PROXY_NAME,
        WINHTTP_NO_PROXY_BYPASS,
        0));
    if (!session) {
        out_error = "WinHttpOpen failed";
        return false;
    }
    // Fail fast when offline or blocked; allow comfortable receive timeout for binary download
    WinHttpSetTimeouts(session, 8000, 8000, 15000, 60000);
    // Secure redirect policy: never downgrade HTTPS -> HTTP
    DWORD redir = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
    WinHttpSetOption(session, WINHTTP_OPTION_REDIRECT_POLICY, &redir, sizeof(redir));

    WinHttpHandle conn(WinHttpConnect(session, host, uc.nPort, 0));
    if (!conn) {
        out_error = "WinHttpConnect failed";
        return false;
    }

    WinHttpHandle req(WinHttpOpenRequest(
        conn, L"GET", path, nullptr, WINHTTP_NO_REFERER,
        WINHTTP_DEFAULT_ACCEPT_TYPES, WINHTTP_FLAG_SECURE));
    if (!req) {
        out_error = "WinHttpOpenRequest failed";
        return false;
    }

    if (extra_headers && *extra_headers) {
        WinHttpAddRequestHeaders(req, extra_headers, static_cast<DWORD>(-1), WINHTTP_ADDREQ_FLAG_ADD);
    }

    if (!WinHttpSendRequest(req, WINHTTP_NO_ADDITIONAL_HEADERS, 0, WINHTTP_NO_REQUEST_DATA, 0, 0, 0) ||
        !WinHttpReceiveResponse(req, nullptr)) {
        out_error = "Network request failed (offline or GitHub unreachable)";
        return false;
    }

    DWORD status = 0;
    DWORD status_sz = sizeof(status);
    if (!WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                             WINHTTP_HEADER_NAME_BY_INDEX, &status, &status_sz, WINHTTP_NO_HEADER_INDEX) ||
        status != 200) {
        out_error = "HTTP status " + std::to_string(status);
        return false;
    }

    // Verify final redirected URL is still HTTPS on a trusted GitHub host
    DWORD final_len = 0;
    WinHttpQueryOption(req, WINHTTP_OPTION_URL, nullptr, &final_len);
    if (final_len > sizeof(wchar_t)) {
        std::wstring final_url(final_len / sizeof(wchar_t), L'\0');
        if (WinHttpQueryOption(req, WINHTTP_OPTION_URL, final_url.data(), &final_len)) {
            while (!final_url.empty() && final_url.back() == L'\0') final_url.pop_back();
            if (!is_trusted_release_url(wide_to_utf8(final_url))) {
                out_error = "Redirected URL left trusted GitHub release hosts";
                return false;
            }
        }
    }

    for (;;) {
        DWORD avail = 0;
        if (!WinHttpQueryDataAvailable(req, &avail)) {
            out_error = "WinHttpQueryDataAvailable failed";
            return false;
        }
        if (avail == 0) break;
        if (out_bytes.size() + avail > max_bytes) {
            out_error = "Download exceeded maximum allowed size";
            return false;
        }
        const size_t old_sz = out_bytes.size();
        out_bytes.resize(old_sz + avail);
        DWORD read_now = 0;
        if (!WinHttpReadData(req, out_bytes.data() + old_sz, avail, &read_now)) {
            out_error = "WinHttpReadData failed";
            return false;
        }
        out_bytes.resize(old_sz + read_now);
    }
    return true;
}

bool read_file_bytes(const std::filesystem::path& p, std::vector<uint8_t>& out, size_t max_bytes) {
    std::error_code ec;
    auto sz = std::filesystem::file_size(p, ec);
    if (ec || sz == 0 || sz > max_bytes) return false;
    std::ifstream in(p, std::ios::binary);
    if (!in) return false;
    out.resize(static_cast<size_t>(sz));
    return static_cast<bool>(in.read(reinterpret_cast<char*>(out.data()), static_cast<std::streamsize>(sz)));
}

bool write_file_atomic(const std::filesystem::path& target, const std::vector<uint8_t>& bytes, std::string& err) {
    std::error_code ec;
    std::filesystem::create_directories(target.parent_path(), ec);
    std::filesystem::path part = target;
    part += L".part";
    {
        std::ofstream out(part, std::ios::binary | std::ios::trunc);
        if (!out || !out.write(reinterpret_cast<const char*>(bytes.data()), static_cast<std::streamsize>(bytes.size()))) {
            err = "Failed to write update file to disk";
            std::filesystem::remove(part, ec);
            return false;
        }
    }
    if (!MoveFileExW(part.c_str(), target.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
        err = "Failed to finalize downloaded update file";
        std::filesystem::remove(part, ec);
        return false;
    }
    return true;
}

} // namespace

bool is_installed_copy() {
    wchar_t exe_buf[MAX_PATH]{};
    if (!GetModuleFileNameW(nullptr, exe_buf, MAX_PATH)) return false;
    std::filesystem::path dir = std::filesystem::path(exe_buf).parent_path();
    std::error_code ec;
    return std::filesystem::exists(dir / L"unins000.exe", ec);
}

UpdateCheckOutcome check_and_download_update(
    const std::string& current_version,
    const std::filesystem::path& download_dir,
    bool auto_download) {
    UpdateCheckOutcome out;
    out.current_version = current_version;
    const std::wstring ua = L"AegisSheet/" + utf8_to_wide(current_version);

    std::vector<uint8_t> api_bytes;
    std::string err;
    if (!https_get_bytes(kLatestApiUrl, ua, L"Accept: application/vnd.github+json\r\n", kMaxApiBytes, api_bytes, err)) {
        out.error = err;
        return out;
    }

    std::string_view api_sv(reinterpret_cast<const char*>(api_bytes.data()), api_bytes.size());
    auto rel = parse_github_latest_release(api_sv, err);
    if (!rel) {
        out.error = err;
        return out;
    }

    out.ok = true;
    out.latest_version = rel->tag;
    out.html_url = rel->html_url;
    out.release_notes = rel->release_notes;
    if (!is_newer_version(current_version, rel->tag)) {
        out.update_available = false;
        return out;
    }
    out.update_available = true;
    if (!auto_download) return out;

    // Prefer Setup.exe when installed (or when portable ZIP isn't present); portable ZIP for portable copies
    const bool installed = is_installed_copy();
    std::string asset_name;
    std::string asset_url;
    if ((installed || rel->portable_url.empty()) && !rel->setup_url.empty()) {
        out.is_installer = true;
        asset_name = rel->setup_name;
        asset_url = rel->setup_url;
    } else if (!rel->portable_url.empty()) {
        out.is_installer = false;
        asset_name = rel->portable_name;
        asset_url = rel->portable_url;
    } else {
        out.error = "No compatible Windows x64 asset found in release " + rel->tag;
        return out;
    }

    // Fail-closed: require SHA256SUMS.txt before downloading or trusting any executable
    if (rel->sha256sums_url.empty()) {
        out.error = "Release " + rel->tag + " is missing SHA256SUMS.txt (refusing unverified update)";
        return out;
    }
    std::vector<uint8_t> sums_bytes;
    if (!https_get_bytes(utf8_to_wide(rel->sha256sums_url), ua, nullptr, kMaxApiBytes, sums_bytes, err)) {
        out.error = "Failed to fetch SHA256SUMS.txt: " + err;
        return out;
    }
    std::string_view sums_sv(reinterpret_cast<const char*>(sums_bytes.data()), sums_bytes.size());
    auto expected_hash = parse_sha256sum_for_file(sums_sv, asset_name);
    if (!expected_hash) {
        out.error = "No SHA-256 entry found for " + asset_name + " in SHA256SUMS.txt";
        return out;
    }

    const std::filesystem::path target_path = download_dir / utf8_to_wide(asset_name);

    // Reuse an already-downloaded file if its SHA-256 matches the release manifest exactly
    std::vector<uint8_t> existing;
    if (read_file_bytes(target_path, existing, kMaxAssetBytes)) {
        if (security::sha256_hex(existing) == *expected_hash) {
            out.downloaded_verified = true;
            out.downloaded_path = target_path;
            out.sha256_hex = *expected_hash;
            return out;
        }
    }

    std::vector<uint8_t> payload;
    if (!https_get_bytes(utf8_to_wide(asset_url), ua, nullptr, kMaxAssetBytes, payload, err)) {
        out.error = "Failed to download " + asset_name + ": " + err;
        return out;
    }
    const std::string actual_hash = security::sha256_hex(payload);
    if (actual_hash != *expected_hash) {
        out.error = "SHA-256 verification failed for " + asset_name + " (download discarded)";
        return out;
    }
    if (!write_file_atomic(target_path, payload, err)) {
        out.error = err;
        return out;
    }

    out.downloaded_verified = true;
    out.downloaded_path = target_path;
    out.sha256_hex = actual_hash;
    return out;
}

bool launch_downloaded_update(const UpdateCheckOutcome& outcome, std::string& out_error) {
    if (!outcome.downloaded_verified || outcome.downloaded_path.empty()) {
        out_error = "No verified update file available";
        return false;
    }
    // Re-verify SHA-256 right before execution (TOCTOU defense)
    std::vector<uint8_t> bytes;
    if (!read_file_bytes(outcome.downloaded_path, bytes, kMaxAssetBytes) ||
        security::sha256_hex(bytes) != outcome.sha256_hex) {
        out_error = "Downloaded update file failed pre-launch SHA-256 re-verification";
        return false;
    }

    if (outcome.is_installer) {
        const std::wstring exe = outcome.downloaded_path.wstring();
        const std::wstring params = L"/SP- /SILENT /CLOSEAPPLICATIONS /AUTOUPDATE";
        HINSTANCE r = ShellExecuteW(nullptr, L"open", exe.c_str(), params.c_str(), nullptr, SW_SHOWNORMAL);
        if (reinterpret_cast<INT_PTR>(r) <= 32) {
            out_error = "Failed to start installer (ShellExecute error)";
            return false;
        }
        return true;
    } else {
        // Portable ZIP: reveal in Explorer so the user can extract cleanly
        const std::wstring arg = L"/select,\"" + outcome.downloaded_path.wstring() + L"\"";
        HINSTANCE r = ShellExecuteW(nullptr, L"open", L"explorer.exe", arg.c_str(), nullptr, SW_SHOWNORMAL);
        if (reinterpret_cast<INT_PTR>(r) <= 32) {
            out_error = "Failed to open download folder";
            return false;
        }
        return true;
    }
}

} // namespace aegis::gui
