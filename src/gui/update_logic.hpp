#pragma once

#include "core/types.hpp"
#include "mcp/json.hpp"

#include <charconv>
#include <cctype>
#include <compare>
#include <optional>
#include <string>
#include <string_view>

namespace aegis::gui {

struct SemVer {
    int major = 0;
    int minor = 0;
    int patch = 0;

    bool operator==(const SemVer&) const = default;
    auto operator<=>(const SemVer&) const = default;
};

struct ReleaseAssetInfo {
    std::string tag;
    std::string html_url;
    std::string setup_name;
    std::string setup_url;
    std::string portable_name;
    std::string portable_url;
    std::string sha256sums_url;
    std::string release_notes;
};

[[nodiscard]] inline std::optional<SemVer> parse_semver(std::string_view raw) {
    raw = trim_sv(raw);
    if (!raw.empty() && (raw.front() == 'v' || raw.front() == 'V')) raw.remove_prefix(1);
    if (raw.empty()) return std::nullopt;
    // Strip optional pre-release/build suffix (e.g. "-rc1", "+build")
    if (auto cut = raw.find_first_of("-+"); cut != std::string_view::npos) raw = raw.substr(0, cut);
    SemVer v{};
    int* parts[3] = {&v.major, &v.minor, &v.patch};
    size_t pos = 0;
    for (int i = 0; i < 3; ++i) {
        size_t dot = raw.find('.', pos);
        std::string_view seg = (dot == std::string_view::npos) ? raw.substr(pos) : raw.substr(pos, dot - pos);
        if (seg.empty()) return std::nullopt;
        int val = -1;
        auto [p, ec] = std::from_chars(seg.data(), seg.data() + seg.size(), val);
        if (ec != std::errc{} || p != seg.data() + seg.size() || val < 0) return std::nullopt;
        *parts[i] = val;
        if (i < 2) {
            if (dot == std::string_view::npos) return std::nullopt;
            pos = dot + 1;
        } else if (dot != std::string_view::npos) {
            return std::nullopt;
        }
    }
    return v;
}

[[nodiscard]] inline bool is_newer_version(std::string_view current, std::string_view candidate) {
    auto cur = parse_semver(current);
    auto cand = parse_semver(candidate);
    if (!cur || !cand) return false;
    return *cand > *cur;
}

// Strict HTTPS-only allowlist for GitHub Releases download endpoints
[[nodiscard]] inline bool is_trusted_release_url(std::string_view url) {
    return url.starts_with("https://github.com/gitUserKHS/AegisSheet/") ||
           url.starts_with("https://api.github.com/repos/gitUserKHS/AegisSheet/") ||
           url.starts_with("https://objects.githubusercontent.com/") ||
           url.starts_with("https://release-assets.githubusercontent.com/");
}

[[nodiscard]] inline std::optional<ReleaseAssetInfo> parse_github_latest_release(
    std::string_view json_text,
    std::string& out_error) {
    auto root = mcp::JsonValue::parse(json_text, out_error);
    if (!root || !root->is_object()) {
        if (out_error.empty()) out_error = "Invalid GitHub release JSON";
        return std::nullopt;
    }
    if (const auto* draft = root->get("draft"); draft && draft->as_bool().value_or(false)) {
        out_error = "Release is a draft";
        return std::nullopt;
    }
    if (const auto* pre = root->get("prerelease"); pre && pre->as_bool().value_or(false)) {
        out_error = "Release is a prerelease";
        return std::nullopt;
    }

    const auto* tag_v = root->get("tag_name");
    if (!tag_v || !tag_v->as_string() || !parse_semver(*tag_v->as_string())) {
        out_error = "Missing or invalid tag_name";
        return std::nullopt;
    }

    ReleaseAssetInfo info;
    info.tag = *tag_v->as_string();
    if (const auto* html_v = root->get("html_url"); html_v && html_v->as_string() && is_trusted_release_url(*html_v->as_string())) {
        info.html_url = *html_v->as_string();
    } else {
        info.html_url = "https://github.com/gitUserKHS/AegisSheet/releases/tag/" + info.tag;
    }
    if (const auto* body_v = root->get("body"); body_v && body_v->as_string()) {
        info.release_notes = *body_v->as_string();
    }

    if (const auto* assets_v = root->get("assets"); assets_v && assets_v->as_array()) {
        for (const auto& a : *assets_v->as_array()) {
            const auto* name_v = a.get("name");
            const auto* url_v = a.get("browser_download_url");
            if (!name_v || !name_v->as_string() || !url_v || !url_v->as_string()) continue;
            const std::string& name = *name_v->as_string();
            const std::string& url = *url_v->as_string();
            if (!is_trusted_release_url(url)) continue;
            const std::string lower = ascii_lower(name);
            if (lower.ends_with("-win-x64-setup.exe")) {
                info.setup_name = name;
                info.setup_url = url;
            } else if (lower.ends_with("-win-x64-portable.zip")) {
                info.portable_name = name;
                info.portable_url = url;
            } else if (lower.ends_with("sha256sums.txt")) {
                info.sha256sums_url = url;
            }
        }
    }
    return info;
}

// Parses standard "<64-hex>  <filename>" lines from AegisSheet-*-SHA256SUMS.txt
[[nodiscard]] inline std::optional<std::string> parse_sha256sum_for_file(
    std::string_view sums_text,
    std::string_view filename) {
    size_t pos = 0;
    while (pos < sums_text.size()) {
        size_t nl = sums_text.find('\n', pos);
        std::string_view line = (nl == std::string_view::npos) ? sums_text.substr(pos) : sums_text.substr(pos, nl - pos);
        pos = (nl == std::string_view::npos) ? sums_text.size() : nl + 1;
        line = trim_sv(line);
        if (line.size() < 66) continue;
        std::string hex;
        hex.reserve(64);
        bool hex_ok = true;
        for (size_t i = 0; i < 64; ++i) {
            unsigned char ch = static_cast<unsigned char>(line[i]);
            if (!std::isxdigit(ch)) { hex_ok = false; break; }
            hex.push_back(static_cast<char>(std::tolower(ch)));
        }
        if (!hex_ok) continue;
        if (!std::isspace(static_cast<unsigned char>(line[64]))) continue;
        std::string_view rest = trim_sv(line.substr(64));
        if (!rest.empty() && rest.front() == '*') rest.remove_prefix(1);
        if (rest == filename) return hex;
    }
    return std::nullopt;
}

} // namespace aegis::gui
