#include "core/versioning.hpp"
#include "core/workbook.hpp"

#include <algorithm>
#include <array>
#include <cctype>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <set>
#include <sstream>

namespace aegis {

namespace {

// Self-contained SHA-256 for portable commit hashing inside pure C++20 core
std::string sha256_hex_core(std::string_view data) {
    static constexpr std::array<uint32_t, 64> K = {
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
    };
    auto rotr = [](uint32_t x, unsigned n) -> uint32_t { return (x >> n) | (x << (32 - n)); };

    std::vector<uint8_t> msg(data.begin(), data.end());
    uint64_t bit_len = static_cast<uint64_t>(msg.size()) * 8ULL;
    msg.push_back(0x80);
    while ((msg.size() % 64) != 56) msg.push_back(0x00);
    for (int i = 7; i >= 0; --i) {
        msg.push_back(static_cast<uint8_t>((bit_len >> (i * 8)) & 0xFF));
    }

    uint32_t H[8] = {
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19
    };

    for (size_t off = 0; off < msg.size(); off += 64) {
        uint32_t w[64]{};
        for (int i = 0; i < 16; ++i) {
            w[i] = (static_cast<uint32_t>(msg[off + i * 4]) << 24) |
                   (static_cast<uint32_t>(msg[off + i * 4 + 1]) << 16) |
                   (static_cast<uint32_t>(msg[off + i * 4 + 2]) << 8) |
                   (static_cast<uint32_t>(msg[off + i * 4 + 3]));
        }
        for (int i = 16; i < 64; ++i) {
            uint32_t s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
            uint32_t s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16] + s0 + w[i - 7] + s1;
        }
        uint32_t a = H[0], b = H[1], c = H[2], d = H[3], e = H[4], f = H[5], g = H[6], h = H[7];
        for (int i = 0; i < 64; ++i) {
            uint32_t S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
            uint32_t ch = (e & f) ^ ((~e) & g);
            uint32_t temp1 = h + S1 + ch + K[i] + w[i];
            uint32_t S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
            uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
            uint32_t temp2 = S0 + maj;
            h = g; g = f; f = e; e = d + temp1;
            d = c; c = b; b = a; a = temp1 + temp2;
        }
        H[0] += a; H[1] += b; H[2] += c; H[3] += d;
        H[4] += e; H[5] += f; H[6] += g; H[7] += h;
    }

    char buf[65]{};
    for (int i = 0; i < 8; ++i) {
        std::snprintf(buf + i * 8, 9, "%08x", H[i]);
    }
    return std::string(buf, 64);
}

void fill_diff_delta(DiffEntry& entry) {
    const CellValue& b = entry.before.value;
    const CellValue& a = entry.after.value;
    if (b.is_error() || a.is_error()) return;
    if (b.is_string() || a.is_string() || b.is_bool() || a.is_bool() || b.is_date() || a.is_date() ||
        b.is_array() || a.is_array()) return;

    const bool b_num = b.is_numeric();
    const bool a_num = a.is_numeric();
    if (!b_num && !a_num) return;

    // Only compute delta when units match (or one side is empty)
    Unit out_unit{};
    if (b_num && a_num) {
        if (!b.unit.is_dimensionless() || !a.unit.is_dimensionless()) {
            if (b.unit != a.unit) return; // incompatible or different units: omit raw numeric delta
            out_unit = a.unit;
        }
    } else if (a_num) {
        out_unit = a.unit;
    } else {
        out_unit = b.unit;
    }

    const std::string unit_suffix = out_unit.is_dimensionless() ? "" : (" " + out_unit.to_string());

    // Exact Decimal128 path when both sides are Decimal128 / Int64 / empty
    auto exact_dec = [](const CellValue& v) -> std::optional<Decimal128> {
        if (v.is_empty()) return Decimal128::from_int64(0);
        if (v.is_decimal() || v.is_int()) return v.as_decimal();
        return std::nullopt;
    };
    auto bd = exact_dec(b);
    auto ad = exact_dec(a);
    if (bd && ad) {
        Decimal128 diff = *ad - *bd;
        entry.delta_numeric = diff.to_double();
        std::string s = diff.to_string();
        if (!diff.is_zero() && !diff.neg) s = "+" + s;
        entry.delta_display = s + unit_suffix;
        return;
    }

    double bv = b_num ? b.as_double().value_or(0.0) : 0.0;
    double av = a_num ? a.as_double().value_or(0.0) : 0.0;
    double dv = av - bv;
    if (!std::isfinite(dv)) return;
    if (std::abs(dv) < 1e-12) dv = 0.0;
    entry.delta_numeric = dv;
    std::string s = format_double_roundtrip(dv);
    if (dv > 0.0) s = "+" + s;
    entry.delta_display = s + unit_suffix;
}

} // namespace

std::string core_sha256_hex(std::string_view data) {
    return sha256_hex_core(data);
}

std::string_view to_string(ActorKind k) noexcept {
    switch (k) {
        case ActorKind::User: return "User";
        case ActorKind::AI: return "AI";
        case ActorKind::System: return "System";
    }
    return "User";
}

std::optional<ActorKind> parse_actor_kind(std::string_view s) noexcept {
    std::string low = ascii_lower(trim_sv(s));
    if (low == "user" || low == "human") return ActorKind::User;
    if (low == "ai" || low == "agent" || low == "mcp") return ActorKind::AI;
    if (low == "system" || low == "init") return ActorKind::System;
    return std::nullopt;
}

ActorKind classify_actor_type(std::string_view actor_type, std::string_view author) noexcept {
    std::string low = ascii_lower(trim_sv(actor_type));
    if (low == "system" || low == "init") return ActorKind::System;
    if (low == "ai" || low.find("agent") != std::string::npos || low.find("mcp") != std::string::npos) {
        return ActorKind::AI;
    }
    std::string auth_low = ascii_lower(trim_sv(author));
    if (auth_low.rfind("agent:", 0) == 0 || auth_low.rfind("ai:", 0) == 0) return ActorKind::AI;
    if (auth_low == "system") return ActorKind::System;
    return ActorKind::User;
}

std::string format_utc_timestamp(int64_t timestamp_ms) {
    if (timestamp_ms < 0) timestamp_ms = 0;
    int64_t total_sec = timestamp_ms / 1000;
    int64_t ms = timestamp_ms % 1000;
    int64_t days = total_sec / 86400;
    int64_t rem = total_sec % 86400;
    int64_t hour = rem / 3600;
    rem %= 3600;
    int64_t minute = rem / 60;
    int64_t second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm (pure C++20, zero OS dependency)
    int64_t z = days + 719468;
    int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    uint64_t doe = static_cast<uint64_t>(z - era * 146097);
    uint64_t yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    int64_t y = static_cast<int64_t>(yoe) + era * 400;
    uint64_t doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    uint64_t mp = (5 * doy + 2) / 153;
    uint64_t d = doy - (153 * mp + 2) / 5 + 1;
    uint64_t m = mp + (mp < 10 ? 3 : -9);
    y += (m <= 2) ? 1 : 0;

    char buf[32]{};
    std::snprintf(buf, sizeof(buf), "%04lld-%02llu-%02lluT%02lld:%02lld:%02lld.%03lldZ",
                  static_cast<long long>(y),
                  static_cast<unsigned long long>(m),
                  static_cast<unsigned long long>(d),
                  static_cast<long long>(hour),
                  static_cast<long long>(minute),
                  static_cast<long long>(second),
                  static_cast<long long>(ms));
    return std::string(buf);
}

VersionControl::VersionControl() {
    Commit root;
    root.id = 0;
    root.parent_id = 0;
    root.branch = "main";
    root.author = "system";
    root.actor_type = "system";
    root.actor_kind = ActorKind::System;
    root.actor_id = "system";
    root.message = "Initial workbook root";
    root.timestamp_ms = now_ms();
    root.timestamp_utc = format_utc_timestamp(root.timestamp_ms);
    root.hash = compute_commit_hash(root);
    commits_.push_back(std::move(root));
}

int64_t VersionControl::now_ms() noexcept {
    return std::chrono::duration_cast<std::chrono::milliseconds>(
               std::chrono::system_clock::now().time_since_epoch())
        .count();
}

std::string VersionControl::compute_commit_hash(const Commit& c) {
    std::ostringstream oss;
    oss << c.id << "|" << c.parent_id << "|" << c.branch << "|" << c.author << "|"
        << c.actor_type << "|" << to_string(c.actor_kind) << "|" << c.actor_id << "|"
        << c.capability_token_id << "|" << c.timestamp_utc << "|" << c.rationale << "|"
        << c.message << "|" << c.timestamp_ms;
    for (const auto& ch : c.changes) {
        oss << ";" << ch.sheet << "!" << ch.coord.to_a1() << ":"
            << (ch.encrypted ? "E" : "P") << ":"
            << ch.before.raw_input << "->" << ch.after.raw_input;
        if (ch.encrypted) {
            oss << "[" << ch.before_hash << "|" << ch.after_hash << "]";
        }
    }
    return sha256_hex_core(oss.str()).substr(0, 16);
}

uint64_t VersionControl::record_commit(
    std::string branch,
    std::string author,
    std::string actor_type,
    std::string message,
    std::vector<CellChange> changes,
    AuditMetadata audit_meta) {
    Commit c;
    c.id = commits_.empty() ? 1 : (commits_.back().id + 1);
    c.parent_id = commits_.empty() ? 0 : commits_.back().id;
    c.branch = std::move(branch);
    c.author = std::move(author);
    c.actor_type = std::move(actor_type);
    c.actor_kind = audit_meta.actor_kind.value_or(classify_actor_type(c.actor_type, c.author));
    c.actor_id = audit_meta.actor_id.empty() ? c.author : std::move(audit_meta.actor_id);
    c.capability_token_id = std::move(audit_meta.capability_token_id);
    c.rationale = std::move(audit_meta.rationale);
    c.message = std::move(message);
    c.timestamp_ms = now_ms();
    c.timestamp_utc = format_utc_timestamp(c.timestamp_ms);
    c.changes = std::move(changes);
    c.hash = compute_commit_hash(c);
    commits_.push_back(std::move(c));
    return commits_.back().id;
}

void VersionControl::restore_commits(std::vector<Commit> commits) {
    if (!commits.empty()) {
        for (auto& c : commits) {
            if (c.actor_id.empty()) c.actor_id = c.author;
            if (c.timestamp_utc.empty()) c.timestamp_utc = format_utc_timestamp(c.timestamp_ms);
        }
        commits_ = std::move(commits);
    }
}

bool VersionControl::verify_commit_chain() const {
    for (size_t i = 0; i < commits_.size(); ++i) {
        const auto& c = commits_[i];
        if (i == 0) {
            if (c.parent_id != 0) return false;
        } else {
            if (c.parent_id != commits_[i - 1].id) return false;
        }
        if (compute_commit_hash(c) != c.hash) return false;
    }
    return true;
}

void VersionControl::restore_staging_branch(StagingBranch b) {
    if (b.name.empty()) return;
    std::string key = b.name;
    branches_[std::move(key)] = std::move(b);
}

bool VersionControl::create_staging_branch(
    const std::string& name,
    const std::string& author,
    const std::string& description,
    std::map<FullCellKey, RawCellState> overlay,
    std::string& out_error,
    std::string capability_token_id,
    std::string rationale) {
    if (name.empty()) {
        out_error = "Branch name cannot be empty";
        return false;
    }
    if (branches_.find(name) != branches_.end()) {
        out_error = "Staging branch already exists: " + name;
        return false;
    }
    StagingBranch b;
    b.name = name;
    b.base_commit_id = head_commit_id();
    b.author = author;
    b.description = description;
    b.capability_token_id = std::move(capability_token_id);
    b.rationale = std::move(rationale);
    b.created_ms = now_ms();
    b.overlay = std::move(overlay);
    branches_.emplace(name, std::move(b));
    return true;
}

const StagingBranch* VersionControl::find_branch(const std::string& name) const noexcept {
    auto it = branches_.find(name);
    return (it == branches_.end()) ? nullptr : &it->second;
}

StagingBranch* VersionControl::find_branch_mut(const std::string& name) noexcept {
    auto it = branches_.find(name);
    return (it == branches_.end()) ? nullptr : &it->second;
}

std::vector<StagingBranch> VersionControl::list_branches(bool pending_only) const {
    std::vector<StagingBranch> out;
    for (const auto& [_, b] : branches_) {
        if (pending_only && (b.merged || b.rejected)) continue;
        out.push_back(b);
    }
    return out;
}

DiffReport VersionControl::simulate_proposal(
    const Workbook& wb,
    const std::map<FullCellKey, RawCellState>& overlay,
    const std::string& label) const {
    DiffReport rep;
    rep.base_ref = "main@" + std::to_string(head_commit_id());
    rep.target_ref = label;

    std::vector<FullCellKey> changed_keys;
    changed_keys.reserve(overlay.size());
    for (const auto& [key, after_state] : overlay) {
        RawCellState before_state = wb.capture_raw_state(key.sheet, key.coord);
        if (!(before_state == after_state) || after_state.is_formula) {
            changed_keys.push_back(key);
        }
    }

    // Evaluate all direct formula edits and cascaded downstream formulas in the overlay layer
    auto cascaded = wb.simulate_overlay_recalc(overlay, changed_keys);

    for (const auto& [key, raw_after] : overlay) {
        RawCellState before_state = wb.capture_raw_state(key.sheet, key.coord);
        RawCellState after_state = raw_after;
        if (auto cit = cascaded.find(key); cit != cascaded.end()) {
            after_state.value = cit->second;
            if (cit->second.is_error() && cit->second.error() == ErrorCode::Cycle) {
                rep.has_cycle = true;
            }
        }
        if (!(before_state == after_state)) {
            DiffEntry entry{key.sheet, key.coord, before_state, after_state, false, std::nullopt, std::nullopt};
            fill_diff_delta(entry);
            rep.direct_changes.push_back(std::move(entry));
        }
    }

    for (const auto& [key, new_val] : cascaded) {
        if (new_val.is_error() && new_val.error() == ErrorCode::Cycle) {
            rep.has_cycle = true;
        }
        if (overlay.find(key) != overlay.end()) continue; // already listed as direct edit
        RawCellState before_state = wb.capture_raw_state(key.sheet, key.coord);
        if (!(before_state.value == new_val)) {
            RawCellState after_state = before_state;
            after_state.value = new_val;
            DiffEntry entry{key.sheet, key.coord, before_state, after_state, true, std::nullopt, std::nullopt};
            fill_diff_delta(entry);
            rep.cascaded_changes.push_back(std::move(entry));
        }
    }

    return rep;
}

DiffReport VersionControl::diff_branch(const Workbook& wb, const std::string& branch_name) const {
    const StagingBranch* br = find_branch(branch_name);
    if (!br) {
        DiffReport rep;
        rep.ok = false;
        rep.base_ref = "main@" + std::to_string(head_commit_id());
        rep.target_ref = branch_name;
        rep.error = "Staging branch not found: " + branch_name;
        return rep;
    }
    return simulate_proposal(wb, br->overlay, branch_name);
}

bool VersionControl::approve_and_merge(
    Workbook& wb,
    const std::string& branch_name,
    const std::string& human_reviewer,
    std::string& out_error, bool automatic) {
    StagingBranch* br = find_branch_mut(branch_name);
    if (!br) {
        out_error = "Branch not found: " + branch_name;
        return false;
    }
    if (br->merged) {
        out_error = "Branch already merged: " + branch_name;
        return false;
    }
    if (br->rejected) {
        out_error = "Branch was rejected: " + branch_name;
        return false;
    }

    for (const auto& [key, state] : br->overlay) {
        RawCellState validated;
        auto [valid, error] = wb.validate_patch_for_staging(key.sheet, key.coord, state.raw_input, validated);
        if (!valid) { out_error = key.label() + ": " + error; return false; }
    }
    std::vector<CellChange> changes;
    for (const auto& [key, after_state] : br->overlay) {
        RawCellState before_state = wb.capture_raw_state(key.sheet, key.coord);
        auto er = wb.set_cell(
            key.sheet,
            key.coord,
            after_state.raw_input,
            human_reviewer + " (via " + br->author + ")",
            automatic ? "agent_auto_merge" : "human_approved_merge",
            "Merge staging branch " + branch_name,
            false);
        if (!er.ok) {
            for (auto it = changes.rbegin(); it != changes.rend(); ++it)
                wb.set_cell(it->sheet, it->coord, it->before.raw_input, human_reviewer, "rollback", "", false);
            out_error = "Merge failed on " + key.label() + ": " + er.error;
            return false;
        }
        RawCellState actual_after = wb.capture_raw_state(key.sheet, key.coord);
        changes.push_back(CellChange{key.sheet, key.coord, before_state, actual_after});
    }

    br->merged = true;
    wb.push_cell_undo(changes, "Merge AI draft " + branch_name);
    AuditMetadata meta;
    meta.actor_kind = ActorKind::AI;
    meta.actor_id = br->author.empty() ? human_reviewer : br->author;
    meta.capability_token_id = br->capability_token_id;
    meta.rationale = br->rationale.empty() ? br->description : br->rationale;
    record_commit(
        "main",
        human_reviewer,
        automatic ? "agent_auto_applied" : "human_approved_agent",
        "Approved & merged '" + branch_name + "': " + br->description,
        std::move(changes),
        std::move(meta));
    return true;
}

bool VersionControl::approve_partial(
    Workbook& wb,
    const std::string& branch_name,
    const std::vector<FullCellKey>& selected_keys,
    const std::string& human_reviewer,
    std::string& out_error,
    bool reject_remaining) {
    StagingBranch* br = find_branch_mut(branch_name);
    if (!br) {
        out_error = "Branch not found: " + branch_name;
        return false;
    }
    if (br->merged) {
        out_error = "Branch already merged: " + branch_name;
        return false;
    }
    if (br->rejected) {
        out_error = "Branch was rejected: " + branch_name;
        return false;
    }
    if (selected_keys.empty()) {
        out_error = "No cells selected for partial approval";
        return false;
    }

    std::map<FullCellKey, RawCellState> subset;
    for (const auto& k : selected_keys) {
        auto it = br->overlay.find(k);
        if (it == br->overlay.end()) {
            out_error = "Selected cell not present in staging branch: " + k.label();
            return false;
        }
        subset.emplace(it->first, it->second);
    }

    // Validate selected patches and verify the subset introduces no cycles
    for (const auto& [key, state] : subset) {
        RawCellState validated;
        auto [valid, error] = wb.validate_patch_for_staging(key.sheet, key.coord, state.raw_input, validated);
        if (!valid) { out_error = key.label() + ": " + error; return false; }
    }
    auto sim = simulate_proposal(wb, subset, branch_name + "#partial");
    if (sim.has_cycle) {
        out_error = "Selected subset introduces a circular dependency";
        return false;
    }

    std::vector<CellChange> changes;
    for (const auto& [key, after_state] : subset) {
        RawCellState before_state = wb.capture_raw_state(key.sheet, key.coord);
        auto er = wb.set_cell(
            key.sheet,
            key.coord,
            after_state.raw_input,
            human_reviewer + " (via " + br->author + ")",
            "human_partial_approved_merge",
            "Partial merge of " + branch_name,
            false);
        if (!er.ok) {
            for (auto it = changes.rbegin(); it != changes.rend(); ++it)
                wb.set_cell(it->sheet, it->coord, it->before.raw_input, human_reviewer, "rollback", "", false);
            out_error = "Partial merge failed on " + key.label() + ": " + er.error;
            return false;
        }
        RawCellState actual_after = wb.capture_raw_state(key.sheet, key.coord);
        changes.push_back(CellChange{key.sheet, key.coord, before_state, actual_after});
    }

    const size_t approved_count = subset.size();
    const size_t total_count = br->overlay.size();
    const size_t remaining_count = total_count - approved_count;

    for (const auto& [k, _] : subset) {
        br->overlay.erase(k);
    }
    if (reject_remaining || br->overlay.empty()) {
        br->merged = true;
        if (remaining_count > 0) {
            br->description += " [Partial: " + std::to_string(approved_count) + " approved, " +
                               std::to_string(remaining_count) + " rejected]";
            br->overlay.clear();
        }
    } else {
        br->description += " [Partial: " + std::to_string(approved_count) + " approved, " +
                           std::to_string(remaining_count) + " pending]";
    }

    wb.push_cell_undo(changes, "Partial merge AI draft " + branch_name + " (" + std::to_string(approved_count) + " cells)");
    AuditMetadata meta;
    meta.actor_kind = ActorKind::AI;
    meta.actor_id = br->author.empty() ? human_reviewer : br->author;
    meta.capability_token_id = br->capability_token_id;
    meta.rationale = br->rationale.empty() ? br->description : br->rationale;
    record_commit(
        "main",
        human_reviewer,
        "human_partial_approved_agent",
        "Partially approved & merged '" + branch_name + "' (" + std::to_string(approved_count) + "/" +
            std::to_string(total_count) + " cells)",
        std::move(changes),
        std::move(meta));
    return true;
}

bool VersionControl::reject_partial(
    const std::string& branch_name,
    const std::vector<FullCellKey>& rejected_keys,
    const std::string& reason,
    std::string& out_error) {
    StagingBranch* br = find_branch_mut(branch_name);
    if (!br) {
        out_error = "Branch not found: " + branch_name;
        return false;
    }
    if (br->merged || br->rejected) {
        out_error = "Branch is already closed";
        return false;
    }
    if (rejected_keys.empty()) {
        out_error = "No cells specified to reject";
        return false;
    }
    size_t removed = 0;
    for (const auto& k : rejected_keys) {
        removed += br->overlay.erase(k);
    }
    if (removed == 0) {
        out_error = "None of the specified cells exist in branch";
        return false;
    }
    if (br->overlay.empty()) {
        br->rejected = true;
    }
    if (!reason.empty()) {
        br->description += " [Rejected " + std::to_string(removed) + " cell(s): " + reason + "]";
    }
    return true;
}

bool VersionControl::reject_branch(const std::string& branch_name, const std::string& reason, std::string& out_error) {
    StagingBranch* br = find_branch_mut(branch_name);
    if (!br) {
        out_error = "Branch not found: " + branch_name;
        return false;
    }
    if (br->merged) {
        out_error = "Cannot reject already merged branch";
        return false;
    }
    br->rejected = true;
    if (!reason.empty()) {
        br->description += " [Rejected: " + reason + "]";
    }
    return true;
}

DiffReport VersionControl::diff_commits(uint64_t from_commit_id, uint64_t to_commit_id) const {
    DiffReport rep;
    rep.base_ref = "commit@" + std::to_string(from_commit_id);
    rep.target_ref = "commit@" + std::to_string(to_commit_id);

    if (from_commit_id >= commits_.size() || to_commit_id >= commits_.size()) {
        rep.ok = false;
        rep.error = "Commit ID out of range";
        return rep;
    }

    std::map<FullCellKey, RawCellState> state_a;
    std::map<FullCellKey, RawCellState> state_b;

    for (uint64_t i = 0; i <= from_commit_id; ++i) {
        for (const auto& ch : commits_[static_cast<size_t>(i)].changes) {
            state_a[FullCellKey{ch.sheet, ch.coord}] = ch.after;
        }
    }
    for (uint64_t i = 0; i <= to_commit_id; ++i) {
        for (const auto& ch : commits_[static_cast<size_t>(i)].changes) {
            state_b[FullCellKey{ch.sheet, ch.coord}] = ch.after;
        }
    }

    std::map<FullCellKey, bool> keys;
    for (const auto& [k, _] : state_a) keys[k] = true;
    for (const auto& [k, _] : state_b) keys[k] = true;

    for (const auto& [k, _] : keys) {
        RawCellState a = state_a.count(k) ? state_a[k] : RawCellState{};
        RawCellState b = state_b.count(k) ? state_b[k] : RawCellState{};
        if (!(a == b)) {
            rep.direct_changes.push_back(DiffEntry{k.sheet, k.coord, a, b, false});
        }
    }
    return rep;
}

std::vector<Commit> VersionControl::history_for_cell(std::string_view sheet, CellCoord coord) const {
    std::vector<Commit> out;
    for (const auto& c : commits_) {
        for (const auto& ch : c.changes) {
            if (ch.sheet == sheet && ch.coord == coord) {
                out.push_back(c);
                break;
            }
        }
    }
    return out;
}

std::optional<RawCellState> VersionControl::cell_state_at_commit(
    std::string_view sheet,
    CellCoord coord,
    uint64_t target_commit_id) const {
    if (target_commit_id >= commits_.size()) return std::nullopt;
    RawCellState state{};
    for (uint64_t i = 0; i <= target_commit_id; ++i) {
        for (const auto& ch : commits_[static_cast<size_t>(i)].changes) {
            if (ch.sheet == sheet && ch.coord == coord) {
                state = ch.after;
            }
        }
    }
    return state;
}

bool VersionControl::rollback_cell(
    Workbook& wb,
    const std::string& sheet,
    CellCoord coord,
    uint64_t target_commit_id,
    const std::string& author,
    std::string& out_error) {
    auto state = cell_state_at_commit(sheet, coord, target_commit_id);
    if (!state) {
        out_error = "Invalid target commit id";
        return false;
    }
    if (state->exists && state->raw_input == "<ENCRYPTED>") {
        out_error = "History of encrypted cells is redacted; it cannot be rolled back";
        return false;
    }
    auto er = wb.set_cell(
        sheet,
        coord,
        state->exists ? state->raw_input : "",
        author,
        "human_rollback",
        "Time-travel rollback " + sheet + "!" + coord.to_a1() + " to commit #" + std::to_string(target_commit_id),
        true);
    if (!er.ok) {
        out_error = er.error;
        return false;
    }
    return true;
}

namespace {
bool sheet_iequals(std::string_view a, std::string_view b) {
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); ++i) {
        if (std::toupper(static_cast<unsigned char>(a[i])) != std::toupper(static_cast<unsigned char>(b[i]))) return false;
    }
    return true;
}
} // namespace

void VersionControl::redact_column(std::string_view sheet, uint32_t col) {
    // History written before the column was encrypted only ever held plaintext. A hash of it
    // would be metadata an attacker can brute-force (salaries, RRNs and card numbers are small
    // search spaces and the salt would be public), so those entries keep no digest at all.
    // Edits made while the column is encrypted carry a digest of the ciphertext (see set_cell).
    auto redact = [](RawCellState& st, std::vector<std::string>& leaked) {
        if (!st.exists) return;
        if (!st.raw_input.empty() && st.raw_input != "<ENCRYPTED>") leaked.push_back(st.raw_input);
        st.raw_input = "<ENCRYPTED>";
        st.value = CellValue::from_string("<ENCRYPTED>");
    };
    auto plaintext_digest = [](const std::string& h) { return !h.empty() && h.rfind("enc:", 0) != 0; };
    for (auto& c : commits_) {
        std::vector<std::string> leaked;
        bool touched = false;
        for (auto& ch : c.changes) {
            if (ch.coord.col != col || !sheet_iequals(ch.sheet, sheet)) continue;
            touched = true;
            ch.encrypted = true;
            if (plaintext_digest(ch.before_hash)) ch.before_hash.clear();
            if (plaintext_digest(ch.after_hash)) ch.after_hash.clear();
            redact(ch.before, leaked);
            redact(ch.after, leaked);
        }
        if (!touched) continue;
        // Auto-generated messages or rationales may also carry the plaintext
        for (const auto& p : leaked) {
            if (!p.empty() && c.message.find(p) != std::string::npos) {
                c.message = "[redacted: column encrypted after this edit]";
            }
            if (!p.empty() && c.rationale.find(p) != std::string::npos) {
                c.rationale = "[redacted: column encrypted after this edit]";
            }
        }
        c.hash = compute_commit_hash(c);
    }
    for (auto& [_, b] : branches_) {
        std::vector<std::string> leaked;
        for (auto& [k, st] : b.overlay) {
            if (k.coord.col == col && sheet_iequals(k.sheet, sheet)) redact(st, leaked);
        }
        for (const auto& p : leaked) {
            if (!p.empty() && b.description.find(p) != std::string::npos) {
                b.description = "[redacted: column encrypted]";
            }
            if (!p.empty() && b.rationale.find(p) != std::string::npos) {
                b.rationale = "[redacted: column encrypted]";
            }
        }
    }
    auto scrub_snap = [&](ScenarioSnapshot& snap) {
        for (auto& ss : snap.sheets) {
            if (!sheet_iequals(ss.name, sheet)) continue;
            if (col < ss.columns.size()) ss.columns[col].encrypted = true;
            for (auto& [coord, cd] : ss.cells) {
                if (coord.col != col) continue;
                cd.raw_input.clear();
                cd.is_formula = false;
                cd.force_text = false;
                cd.is_error = false;
                cd.encrypted = true;
            }
        }
    };
    for (auto& [_, sb] : scenario_branches_) {
        scrub_snap(sb.base_snapshot);
        scrub_snap(sb.head_snapshot);
    }
}

void VersionControl::encrypt_scenario_column(
    std::string_view sheet,
    uint32_t col,
    const ColumnSchema& encrypted_schema,
    const std::function<std::optional<EncryptedCellBlob>(uint64_t row, std::string_view plaintext)>& encrypt) {
    auto convert = [&](ScenarioSnapshot& snap) {
        for (auto& ss : snap.sheets) {
            if (!sheet_iequals(ss.name, sheet) || col >= ss.columns.size()) continue;
            if (ss.columns[col].encrypted) continue; // this snapshot already holds ciphertext only
            ColumnSchema& cs = ss.columns[col];
            cs.encrypted = true;
            cs.key_id = encrypted_schema.key_id;
            cs.enc_uid = encrypted_schema.enc_uid;
            for (auto it = ss.cells.begin(); it != ss.cells.end();) {
                if (it->first.col != col) { ++it; continue; }
                ScenarioCellData& cd = it->second;
                std::optional<EncryptedCellBlob> blob;
                if (cd.exists && !cd.is_formula && !cd.raw_input.empty()) blob = encrypt(it->first.row, cd.raw_input);
                cd.raw_input.clear();
                cd.is_formula = cd.force_text = cd.is_error = false;
                cd.encrypted = true;
                cd.exists = blob.has_value();
                cd.encrypted_blob = std::move(blob);
                if (!cd.exists && !cd.style.has_value()) it = ss.cells.erase(it);
                else ++it;
            }
        }
    };
    for (auto& [_, sb] : scenario_branches_) {
        convert(sb.base_snapshot);
        convert(sb.head_snapshot);
    }
}

void VersionControl::decrypt_scenario_column(
    std::string_view sheet,
    uint32_t col,
    const ColumnSchema& encrypted_schema,
    const std::function<std::optional<std::string>(uint64_t row, const EncryptedCellBlob& blob)>& decrypt) {
    auto convert = [&](ScenarioSnapshot& snap) {
        for (auto& ss : snap.sheets) {
            if (!sheet_iequals(ss.name, sheet) || col >= ss.columns.size()) continue;
            ColumnSchema& cs = ss.columns[col];
            if (!cs.encrypted || cs.key_id != encrypted_schema.key_id || cs.enc_uid != encrypted_schema.enc_uid) continue;
            // Decrypt every cell first; a single failure leaves this snapshot untouched
            std::map<CellCoord, std::string> plain;
            bool all_ok = true;
            for (const auto& [coord, cd] : ss.cells) {
                if (coord.col != col || !cd.encrypted_blob) continue;
                auto text = decrypt(coord.row, *cd.encrypted_blob);
                if (!text) { all_ok = false; break; }
                plain[coord] = std::move(*text);
            }
            if (!all_ok) continue;
            cs.encrypted = false;
            cs.key_id.clear();
            cs.enc_uid.clear();
            for (auto& [coord, cd] : ss.cells) {
                if (coord.col != col) continue;
                cd.encrypted = false;
                cd.encrypted_blob.reset();
                auto it = plain.find(coord);
                cd.exists = it != plain.end();
                cd.raw_input = cd.exists ? it->second : std::string();
            }
        }
    };
    for (auto& [_, sb] : scenario_branches_) {
        convert(sb.base_snapshot);
        convert(sb.head_snapshot);
    }
}

void VersionControl::rename_sheet_refs(std::string_view old_name, const std::string& new_name) {
    for (auto& c : commits_) {
        bool touched = false;
        for (auto& ch : c.changes) {
            if (sheet_iequals(ch.sheet, old_name)) {
                ch.sheet = new_name;
                touched = true;
            }
        }
        if (touched) c.hash = compute_commit_hash(c);
    }
    auto rename_snap = [&](ScenarioSnapshot& snap) {
        for (auto& ss : snap.sheets) {
            if (sheet_iequals(ss.name, old_name)) ss.name = new_name;
        }
    };
    for (auto& [_, sb] : scenario_branches_) {
        rename_snap(sb.base_snapshot);
        rename_snap(sb.head_snapshot);
    }
}

size_t VersionControl::reject_pending_touching_sheet(std::string_view sheet, const std::string& reason) {
    size_t n = 0;
    for (auto& [_, b] : branches_) {
        if (b.merged || b.rejected) continue;
        bool touches = false;
        for (const auto& [k, st] : b.overlay) {
            if (sheet_iequals(k.sheet, sheet)) { touches = true; break; }
            if (st.is_formula && ascii_upper(st.raw_input).find(ascii_upper(sheet)) != std::string::npos) { touches = true; break; }
        }
        if (!touches) continue;
        b.rejected = true;
        b.description += " [Auto-rejected: " + reason + "]";
        ++n;
    }
    return n;
}

// ============================================================================
// Git-Style Local Scenario Branches & Structural 3-Way Merge
// ============================================================================
std::string_view to_string(ThreeWayKind k) noexcept {
    switch (k) {
        case ThreeWayKind::OnlyOurs: return "OnlyOurs";
        case ThreeWayKind::OnlyTheirs: return "OnlyTheirs";
        case ThreeWayKind::Convergent: return "Convergent";
        case ThreeWayKind::AutoCombined: return "AutoCombined";
        case ThreeWayKind::Conflict: return "Conflict";
    }
    return "Conflict";
}

const ScenarioSheetSnapshot* ScenarioSnapshot::find_sheet(std::string_view sheet) const noexcept {
    for (const auto& s : sheets) {
        if (sheet_iequals(s.name, sheet)) return &s;
    }
    return nullptr;
}

ScenarioCellData ScenarioSnapshot::get_cell(std::string_view sheet, CellCoord coord) const {
    const ScenarioSheetSnapshot* ss = find_sheet(sheet);
    if (!ss) return ScenarioCellData{};
    auto it = ss->cells.find(coord);
    return (it == ss->cells.end()) ? ScenarioCellData{} : it->second;
}

ScenarioSnapshot VersionControl::capture_scenario_snapshot(const Workbook& wb) {
    ScenarioSnapshot snap;
    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        if (!sh) continue;
        ScenarioSheetSnapshot ss;
        ss.name = sh->name;
        ss.columns.reserve(sh->columns.size());
        for (uint32_t ci = 0; ci < sh->columns.size(); ++ci) {
            const Column& col = sh->columns[ci];
            ss.columns.push_back(col.schema);
            for (uint64_t r : col.occupied_rows()) {
                ScenarioCellData& cd = ss.cells[CellCoord{r, ci}];
                if (col.schema.encrypted) {
                    cd.encrypted = true;
                    if (const auto* b = col.get_encrypted_blob(r)) {
                        cd.exists = true;
                        cd.encrypted_blob = *b;
                    }
                } else if (auto f = col.get_formula(r)) {
                    cd.exists = true;
                    cd.is_formula = true;
                    cd.raw_input = *f;
                } else {
                    CellValue v = col.get_raw_non_formula_value(r);
                    if (!v.is_empty()) {
                        cd.exists = true;
                        cd.raw_input = v.to_storage_string(true);
                        if (v.is_string() && !parse_strict_value(v.to_raw_string(), col.schema.type, col.schema.unit).value.is_string()) {
                            cd.force_text = true;
                        } else if (v.is_error()) {
                            cd.is_error = true;
                        }
                    }
                }
            }
        }
        for (const auto& [coord, st] : sh->styles) {
            if (!st.is_default()) {
                ss.cells[coord].style = st;
            }
        }
        ss.has_merges = true;
        for (const auto& m : sh->merges) ss.merges.emplace_back(m.start, m.end);
        // Drop any completely empty entries
        for (auto it = ss.cells.begin(); it != ss.cells.end();) {
            if (it->second.is_empty_all()) it = ss.cells.erase(it);
            else ++it;
        }
        snap.sheets.push_back(std::move(ss));
    }
    return snap;
}

bool VersionControl::apply_scenario_snapshot(Workbook& wb, const ScenarioSnapshot& snap, std::string& out_error) {
    if (snap.sheets.empty()) {
        out_error = "Scenario snapshot has no sheets";
        return false;
    }

    // Track sheets present in target snapshot so extra sheets can be removed cleanly after creation.
    // create_or_replace_sheet swaps the columns of an existing sheet and keeps the rest of it
    // (merges, rules, filters, charts, panes, row heights, validations).
    std::set<std::string> keep_upper;
    for (const auto& ss : snap.sheets) {
        keep_upper.insert(ascii_upper(ss.name));
        std::vector<ColumnSchema> schemas = ss.columns;
        std::vector<std::string> saved_uids;
        saved_uids.reserve(schemas.size());
        for (const auto& cs : schemas) saved_uids.push_back(cs.enc_uid);

        wb.create_or_replace_sheet(ss.name, std::move(schemas));
        Sheet* sh = wb.get_sheet(ss.name);
        if (!sh) {
            out_error = "Failed to materialize sheet '" + ss.name + "'";
            return false;
        }
        sh->styles.clear();
        if (ss.has_merges) {
            sh->merges.clear();
            for (const auto& [a, b] : ss.merges) sh->merges.push_back(CellBlock{a, b});
        }
        for (size_t ci = 0; ci < sh->columns.size() && ci < saved_uids.size(); ++ci) {
            if (sh->columns[ci].schema.encrypted) sh->columns[ci].schema.enc_uid = saved_uids[ci];
        }

        for (const auto& [coord, cd] : ss.cells) {
            if (coord.col >= sh->columns.size()) continue;
            Column& col = sh->columns[coord.col];
            if (col.schema.encrypted || cd.encrypted) {
                // Fail-closed: an encrypted column only ever receives ciphertext, and ciphertext
                // is never placed into a plaintext column
                if (col.schema.encrypted && cd.encrypted && cd.encrypted_blob.has_value()) {
                    col.set_encrypted_blob(coord.row, *cd.encrypted_blob);
                    sh->max_row = std::max(sh->max_row, coord.row + 1);
                }
            } else if (cd.exists) {
                if (cd.is_formula) {
                    auto cf = wb.compile_formula(cd.raw_input, sh->name);
                    col.set_formula(coord.row, cd.raw_input, std::move(cf));
                } else if (cd.force_text && (col.schema.type == StrongType::Any || col.schema.type == StrongType::String)) {
                    col.set_value(coord.row, CellValue::from_string(cd.raw_input));
                } else if (cd.is_error) {
                    auto err = parse_error_literal(cd.raw_input);
                    col.set_value(coord.row, err ? CellValue::from_error(*err) : CellValue::from_string(cd.raw_input));
                } else {
                    auto pr = parse_strict_value(cd.raw_input, col.schema.type, col.schema.unit);
                    col.set_value(coord.row, pr.ok ? pr.value : CellValue::from_string(cd.raw_input));
                }
                sh->max_row = std::max(sh->max_row, coord.row + 1);
            }
            if (cd.style.has_value() && !cd.style->is_default()) {
                sh->styles.set(coord, *cd.style);
            }
        }
    }

    for (const auto& existing : wb.sheet_names()) {
        if (!keep_upper.count(ascii_upper(existing))) {
            std::string ignored;
            (void)wb.delete_sheet(existing, ignored);
        }
    }

    wb.rebuild_dag_and_recalc_all();
    return true;
}

std::vector<ScenarioBranch> VersionControl::list_scenario_branches() const {
    std::vector<ScenarioBranch> out;
    out.reserve(scenario_branches_.size());
    for (const auto& [_, b] : scenario_branches_) out.push_back(b);
    return out;
}

const ScenarioBranch* VersionControl::find_scenario_branch(std::string_view name) const noexcept {
    auto it = scenario_branches_.find(std::string(name));
    return (it == scenario_branches_.end()) ? nullptr : &it->second;
}

void VersionControl::restore_scenario_state(std::string active_branch, std::vector<ScenarioBranch> branches) {
    active_scenario_branch_ = active_branch.empty() ? "main" : std::move(active_branch);
    scenario_branches_.clear();
    for (auto& b : branches) {
        if (b.name.empty()) continue;
        std::string key = b.name;
        scenario_branches_[std::move(key)] = std::move(b);
    }
}

namespace {

bool is_valid_branch_name(std::string_view name) noexcept {
    if (name.empty() || name.size() > 64) return false;
    for (char ch : name) {
        unsigned char c = static_cast<unsigned char>(ch);
        if (!(std::isalnum(c) || ch == '_' || ch == '-' || ch == '/' || ch == '.')) return false;
    }
    return true;
}

ScenarioSheetSnapshot* find_sheet_mut(ScenarioSnapshot& snap, std::string_view name) {
    for (auto& s : snap.sheets) {
        if (sheet_iequals(s.name, name)) return &s;
    }
    return nullptr;
}

void ensure_sheet_and_col(ScenarioSnapshot& dst, const ScenarioSnapshot& src_hint, std::string_view sheet, uint32_t col) {
    ScenarioSheetSnapshot* ds = find_sheet_mut(dst, sheet);
    const ScenarioSheetSnapshot* ss = src_hint.find_sheet(sheet);
    if (!ds) {
        ScenarioSheetSnapshot created;
        created.name = ss ? ss->name : std::string(sheet);
        if (ss) created.columns = ss->columns;
        dst.sheets.push_back(std::move(created));
        ds = &dst.sheets.back();
    }
    while (ds->columns.size() <= col) {
        uint32_t ci = static_cast<uint32_t>(ds->columns.size());
        if (ss && ci < ss->columns.size()) {
            ds->columns.push_back(ss->columns[ci]);
        } else {
            ColumnSchema cs;
            cs.name = "Col" + std::to_string(ci + 1);
            ds->columns.push_back(std::move(cs));
        }
    }
}

void set_snapshot_cell(ScenarioSnapshot& snap, const ScenarioSnapshot& src_hint, std::string_view sheet, CellCoord coord, const ScenarioCellData& cd) {
    ensure_sheet_and_col(snap, src_hint, sheet, coord.col);
    ScenarioSheetSnapshot* ds = find_sheet_mut(snap, sheet);
    if (!ds) return;
    if (cd.is_empty_all()) ds->cells.erase(coord);
    else ds->cells[coord] = cd;
}

// Ciphertext is bound to its column (AAD v2 = enc_uid + key_id) and an encrypted column never takes
// plaintext. Content may only move from `src` into `dst` when that column has the same encryption
// identity on both sides (or does not exist yet in `dst`, which then copies `src`'s schema).
bool column_encryption_compatible(const ScenarioSnapshot& dst, const ScenarioSnapshot& src,
                                  std::string_view sheet, uint32_t col) {
    const ScenarioSheetSnapshot* d = dst.find_sheet(sheet);
    const ScenarioSheetSnapshot* s = src.find_sheet(sheet);
    const ColumnSchema* dc = (d && col < d->columns.size()) ? &d->columns[col] : nullptr;
    const ColumnSchema* sc = (s && col < s->columns.size()) ? &s->columns[col] : nullptr;
    if (!dc || !sc) return true;
    if (dc->encrypted != sc->encrypted) return false;
    return !dc->encrypted || (dc->key_id == sc->key_id && dc->enc_uid == sc->enc_uid);
}

MergeResult execute_three_way_merge_impl(
    const ScenarioSnapshot& base_snap,
    const ScenarioSnapshot& ours_snap,
    const ScenarioSnapshot& theirs_snap,
    const std::string& base_ref,
    const std::string& ours_ref,
    const std::string& theirs_ref,
    Workbook& target_wb,
    const std::map<FullCellKey, MergeResolution>& resolutions,
    const std::string& author,
    const std::string& commit_branch,
    std::optional<MergeChoice> default_conflict_choice,
    ScenarioSnapshot& out_merged_snap) {
    MergeResult res;
    ThreeWayDiffReport diff = VersionControl::diff_snapshots_3way(
        base_snap, ours_snap, theirs_snap, base_ref, ours_ref, theirs_ref);
    if (!diff.ok) {
        res.ok = false;
        res.error = diff.error;
        return res;
    }

    ScenarioSnapshot merged = ours_snap;
    std::vector<CellChange> commit_changes;

    auto make_raw_state = [](const ScenarioCellData& cd) -> RawCellState {
        RawCellState rs;
        rs.exists = cd.exists;
        rs.is_formula = cd.is_formula;
        rs.raw_input = cd.encrypted ? "<ENCRYPTED>" : cd.raw_input;
        return rs;
    };

    // Refuses (before anything is written) to move content across differently encrypted columns
    auto encryption_guard = [&](const ThreeWayEntry& e) -> bool {
        if (column_encryption_compatible(merged, theirs_snap, e.sheet, e.coord.col)) return true;
        res.ok = false;
        res.error = "Cannot merge " + e.sheet + "!" + e.coord.to_a1() +
                    ": the column is encrypted differently on the two sides (ciphertext opens only in the "
                    "column it was written for, and an encrypted column never takes plaintext)";
        return false;
    };

    for (const auto& entry : diff.entries) {
        FullCellKey key{entry.sheet, entry.coord};
        if (entry.kind == ThreeWayKind::OnlyOurs || entry.kind == ThreeWayKind::Convergent) {
            continue;
        }
        if (entry.kind == ThreeWayKind::OnlyTheirs) {
            if (!entry.theirs.content_equals(entry.ours) && !encryption_guard(entry)) return res;
            set_snapshot_cell(merged, theirs_snap, entry.sheet, entry.coord, entry.theirs);
            ++res.auto_merged_count;
            CellChange ch;
            ch.sheet = entry.sheet;
            ch.coord = entry.coord;
            ch.before = make_raw_state(entry.ours);
            ch.after = make_raw_state(entry.theirs);
            ch.encrypted = entry.encrypted;
            commit_changes.push_back(std::move(ch));
            continue;
        }
        if (entry.kind == ThreeWayKind::AutoCombined) {
            // One side changed content only, the other changed style only: combine losslessly
            ScenarioCellData combined = entry.ours;
            const bool ours_content_chg = !entry.ours.content_equals(entry.base);
            const bool theirs_content_chg = !entry.theirs.content_equals(entry.base);
            if (!ours_content_chg && theirs_content_chg) {
                if (!encryption_guard(entry)) return res;
                combined.exists = entry.theirs.exists;
                combined.is_formula = entry.theirs.is_formula;
                combined.raw_input = entry.theirs.raw_input;
                combined.force_text = entry.theirs.force_text;
                combined.is_error = entry.theirs.is_error;
                combined.encrypted = entry.theirs.encrypted;
                combined.encrypted_blob = entry.theirs.encrypted_blob;
            } else {
                combined.style = entry.theirs.style;
            }
            set_snapshot_cell(merged, theirs_snap, entry.sheet, entry.coord, combined);
            ++res.auto_merged_count;
            CellChange ch;
            ch.sheet = entry.sheet;
            ch.coord = entry.coord;
            ch.before = make_raw_state(entry.ours);
            ch.after = make_raw_state(combined);
            ch.encrypted = entry.encrypted;
            commit_changes.push_back(std::move(ch));
            continue;
        }

        // Conflict resolution
        std::optional<MergeResolution> mr;
        if (auto it = resolutions.find(key); it != resolutions.end()) {
            mr = it->second;
        } else if (default_conflict_choice.has_value()) {
            MergeResolution def;
            def.choice = *default_conflict_choice;
            mr = def;
        }
        if (!mr) {
            res.unresolved_conflicts.push_back(entry);
            continue;
        }

        if (mr->choice == MergeChoice::Ours) {
            ++res.resolved_conflict_count;
            continue;
        }
        if (mr->choice == MergeChoice::Theirs) {
            if (!entry.theirs.content_equals(entry.ours) && !encryption_guard(entry)) return res;
            set_snapshot_cell(merged, theirs_snap, entry.sheet, entry.coord, entry.theirs);
            ++res.resolved_conflict_count;
            CellChange ch;
            ch.sheet = entry.sheet;
            ch.coord = entry.coord;
            ch.before = make_raw_state(entry.ours);
            ch.after = make_raw_state(entry.theirs);
            ch.encrypted = entry.encrypted;
            commit_changes.push_back(std::move(ch));
            continue;
        }

        // MergeChoice::Manual
        const ScenarioSheetSnapshot* manual_sheet = merged.find_sheet(entry.sheet);
        const bool manual_col_encrypted = manual_sheet && entry.coord.col < manual_sheet->columns.size() &&
                                          manual_sheet->columns[entry.coord.col].encrypted;
        if (entry.encrypted || (manual_col_encrypted && mr->manual_input.has_value())) {
            res.ok = false;
            res.error = "Security policy forbids plaintext manual merge resolution on encrypted cell " +
                        entry.sheet + "!" + entry.coord.to_a1();
            return res;
        }
        ScenarioCellData manual_cd = entry.ours;
        if (mr->manual_input.has_value()) {
            const std::string& inp = *mr->manual_input;
            if (inp.empty()) {
                manual_cd.exists = false;
                manual_cd.is_formula = false;
                manual_cd.raw_input.clear();
                manual_cd.force_text = false;
                manual_cd.is_error = false;
            } else if (inp[0] == '=') {
                auto cf = FormulaCompiler::compile(inp);
                if (!cf || !cf->compile_ok) {
                    res.ok = false;
                    res.error = "Invalid manual merge formula at " + entry.sheet + "!" + entry.coord.to_a1() +
                                ": " + (cf ? cf->error_msg : "compile error");
                    return res;
                }
                manual_cd.exists = true;
                manual_cd.is_formula = true;
                manual_cd.raw_input = inp;
                manual_cd.force_text = false;
                manual_cd.is_error = false;
            } else {
                StrongType stype = StrongType::Any;
                Unit sunit{};
                if (const ScenarioSheetSnapshot* ss = merged.find_sheet(entry.sheet);
                    ss && entry.coord.col < ss->columns.size()) {
                    stype = ss->columns[entry.coord.col].type;
                    sunit = ss->columns[entry.coord.col].unit;
                }
                auto pr = parse_cell_input(inp, stype, sunit);
                if (!pr.ok) {
                    res.ok = false;
                    res.error = "Manual merge value rejected at " + entry.sheet + "!" + entry.coord.to_a1() +
                                ": " + pr.error_message;
                    return res;
                }
                manual_cd.exists = !pr.value.is_empty();
                manual_cd.is_formula = false;
                manual_cd.raw_input = pr.value.to_storage_string(true);
                manual_cd.force_text = pr.value.is_string() &&
                    !parse_strict_value(pr.value.to_raw_string(), stype, sunit).value.is_string();
                manual_cd.is_error = pr.value.is_error();
            }
        }
        if (mr->manual_style.has_value()) {
            manual_cd.style = mr->manual_style->is_default() ? std::nullopt : mr->manual_style;
        }
        set_snapshot_cell(merged, theirs_snap, entry.sheet, entry.coord, manual_cd);
        ++res.resolved_conflict_count;
        CellChange ch;
        ch.sheet = entry.sheet;
        ch.coord = entry.coord;
        ch.before = make_raw_state(entry.ours);
        ch.after = make_raw_state(manual_cd);
        commit_changes.push_back(std::move(ch));
    }

    if (!res.unresolved_conflicts.empty()) {
        res.ok = false;
        res.error = std::to_string(res.unresolved_conflicts.size()) +
                    " merge conflict(s) require resolution (Ours / Theirs / Manual)";
        return res;
    }

    std::string apply_err;
    if (!VersionControl::apply_scenario_snapshot(target_wb, merged, apply_err)) {
        res.ok = false;
        res.error = apply_err;
        return res;
    }

    out_merged_snap = std::move(merged);
    res.commit_id = target_wb.versioning().record_commit(
        commit_branch,
        author,
        "merge",
        "3-way merge '" + theirs_ref + "' into '" + ours_ref + "' (" +
            std::to_string(res.auto_merged_count) + " auto-merged, " +
            std::to_string(res.resolved_conflict_count) + " conflict(s) resolved)",
        std::move(commit_changes));
    res.ok = true;
    return res;
}

} // namespace

bool VersionControl::create_scenario_branch(
    const Workbook& wb,
    const std::string& name,
    const std::string& description,
    std::string& out_error) {
    if (!is_valid_branch_name(name)) {
        out_error = "Invalid scenario branch name (use 1-64 chars: letters, digits, '_', '-', '/', '.')";
        return false;
    }
    if (scenario_branches_.count(name)) {
        out_error = "Scenario branch already exists: " + name;
        return false;
    }

    ScenarioSnapshot cur = capture_scenario_snapshot(wb);

    // Ensure the active branch exists and is synced before forking
    auto& active_ref = scenario_branches_[active_scenario_branch_];
    if (active_ref.name.empty()) {
        active_ref.name = active_scenario_branch_;
        active_ref.base_commit_id = head_commit_id();
        active_ref.created_ms = now_ms();
        active_ref.base_snapshot = cur;
    }
    active_ref.head_snapshot = cur;

    ScenarioBranch nb;
    nb.name = name;
    nb.parent_branch = active_scenario_branch_;
    nb.base_commit_id = head_commit_id();
    nb.description = description;
    nb.created_ms = now_ms();
    nb.base_snapshot = cur;
    nb.head_snapshot = std::move(cur);
    scenario_branches_[name] = std::move(nb);
    return true;
}

bool VersionControl::checkout_scenario_branch(
    Workbook& wb,
    const std::string& name,
    std::string& out_error) {
    auto it = scenario_branches_.find(name);
    if (it == scenario_branches_.end()) {
        out_error = "Scenario branch not found: " + name;
        return false;
    }
    if (name == active_scenario_branch_) return true;

    // Persist live edits into current active branch before switching
    ScenarioSnapshot cur = capture_scenario_snapshot(wb);
    auto& active_ref = scenario_branches_[active_scenario_branch_];
    if (active_ref.name.empty()) {
        active_ref.name = active_scenario_branch_;
        active_ref.base_commit_id = head_commit_id();
        active_ref.created_ms = now_ms();
        active_ref.base_snapshot = cur;
    }
    active_ref.head_snapshot = std::move(cur);

    // Apply target branch head snapshot into workbook
    std::string apply_err;
    if (!apply_scenario_snapshot(wb, it->second.head_snapshot, apply_err)) {
        out_error = apply_err;
        return false;
    }
    active_scenario_branch_ = name;
    wb.clear_undo_history();
    return true;
}

bool VersionControl::delete_scenario_branch(
    const std::string& name,
    std::string& out_error) {
    if (name == "main") {
        out_error = "Cannot delete the default 'main' branch";
        return false;
    }
    if (name == active_scenario_branch_) {
        out_error = "Cannot delete the currently active branch '" + name + "'; switch branches first";
        return false;
    }
    if (scenario_branches_.erase(name) == 0) {
        out_error = "Scenario branch not found: " + name;
        return false;
    }
    return true;
}

ThreeWayDiffReport VersionControl::diff_snapshots_3way(
    const ScenarioSnapshot& base,
    const ScenarioSnapshot& ours,
    const ScenarioSnapshot& theirs,
    std::string base_ref,
    std::string ours_ref,
    std::string theirs_ref) {
    ThreeWayDiffReport rep;
    rep.base_ref = std::move(base_ref);
    rep.ours_ref = std::move(ours_ref);
    rep.theirs_ref = std::move(theirs_ref);

    // Collect union of all sheet names (ordered deterministically)
    std::vector<std::string> sheet_order;
    std::set<std::string> seen_sheets;
    auto add_sheets = [&](const ScenarioSnapshot& snap) {
        for (const auto& s : snap.sheets) {
            std::string up = ascii_upper(s.name);
            if (seen_sheets.insert(up).second) sheet_order.push_back(s.name);
        }
    };
    add_sheets(base);
    add_sheets(ours);
    add_sheets(theirs);

    for (const auto& sname : sheet_order) {
        std::set<CellCoord> coords;
        auto collect = [&](const ScenarioSnapshot& snap) {
            if (const ScenarioSheetSnapshot* ss = snap.find_sheet(sname)) {
                for (const auto& [coord, _] : ss->cells) coords.insert(coord);
            }
        };
        collect(base);
        collect(ours);
        collect(theirs);

        for (CellCoord coord : coords) {
            ScenarioCellData b = base.get_cell(sname, coord);
            ScenarioCellData o = ours.get_cell(sname, coord);
            ScenarioCellData t = theirs.get_cell(sname, coord);

            const bool o_chg = !(o == b);
            const bool t_chg = !(t == b);
            if (!o_chg && !t_chg) continue;

            ThreeWayEntry e;
            e.sheet = sname;
            e.coord = coord;
            e.base = std::move(b);
            e.ours = std::move(o);
            e.theirs = std::move(t);
            e.encrypted = e.base.encrypted || e.ours.encrypted || e.theirs.encrypted;

            if (o_chg && !t_chg) {
                e.kind = ThreeWayKind::OnlyOurs;
                ++rep.only_ours_count;
            } else if (!o_chg && t_chg) {
                e.kind = ThreeWayKind::OnlyTheirs;
                ++rep.only_theirs_count;
            } else if (e.ours == e.theirs) {
                e.kind = ThreeWayKind::Convergent;
                ++rep.convergent_count;
            } else {
                const bool o_content = !e.ours.content_equals(e.base);
                const bool t_content = !e.theirs.content_equals(e.base);
                const bool o_style = !e.ours.style_equals(e.base);
                const bool t_style = !e.theirs.style_equals(e.base);

                const bool content_conflict = o_content && t_content && !e.ours.content_equals(e.theirs);
                const bool style_conflict = o_style && t_style && !e.ours.style_equals(e.theirs);

                if (!content_conflict && !style_conflict) {
                    e.kind = ThreeWayKind::AutoCombined;
                    ++rep.auto_combined_count;
                } else {
                    e.kind = ThreeWayKind::Conflict;
                    e.content_conflict = content_conflict;
                    e.style_conflict = style_conflict;
                    rep.conflicts.push_back(e);
                }
            }
            rep.entries.push_back(std::move(e));
        }
    }
    return rep;
}

ThreeWayDiffReport VersionControl::diff_scenario_branches(
    const Workbook& wb,
    const std::string& ours_branch,
    const std::string& theirs_branch) const {
    ThreeWayDiffReport rep;
    const ScenarioBranch* ob = find_scenario_branch(ours_branch);
    const ScenarioBranch* tb = find_scenario_branch(theirs_branch);
    if (!ob && ours_branch != active_scenario_branch_) {
        rep.ok = false;
        rep.error = "Scenario branch not found: " + ours_branch;
        return rep;
    }
    if (!tb && theirs_branch != active_scenario_branch_) {
        rep.ok = false;
        rep.error = "Scenario branch not found: " + theirs_branch;
        return rep;
    }

    ScenarioSnapshot ours_snap = (ours_branch == active_scenario_branch_)
        ? capture_scenario_snapshot(wb)
        : ob->head_snapshot;
    ScenarioSnapshot theirs_snap = (theirs_branch == active_scenario_branch_)
        ? capture_scenario_snapshot(wb)
        : tb->head_snapshot;

    // Pick the common ancestor snapshot between ours and theirs
    const ScenarioSnapshot* base_ptr = nullptr;
    if (tb && tb->parent_branch == ours_branch) {
        base_ptr = &tb->base_snapshot;
    } else if (ob && ob->parent_branch == theirs_branch) {
        base_ptr = &ob->base_snapshot;
    } else if (ob && tb) {
        base_ptr = (ob->base_commit_id <= tb->base_commit_id) ? &ob->base_snapshot : &tb->base_snapshot;
    } else if (tb) {
        base_ptr = &tb->base_snapshot;
    } else if (ob) {
        base_ptr = &ob->base_snapshot;
    }

    if (!base_ptr) {
        return diff_snapshots_3way(ours_snap, ours_snap, theirs_snap, ours_branch, ours_branch, theirs_branch);
    }
    return diff_snapshots_3way(*base_ptr, ours_snap, theirs_snap, "base", ours_branch, theirs_branch);
}

MergeResult VersionControl::merge_scenario_branch(
    Workbook& wb,
    const std::string& source_branch,
    const std::map<FullCellKey, MergeResolution>& resolutions,
    const std::string& author,
    std::optional<MergeChoice> default_conflict_choice) {
    MergeResult res;
    if (source_branch == active_scenario_branch_) {
        res.ok = false;
        res.error = "Cannot merge active branch '" + source_branch + "' into itself";
        return res;
    }
    auto sit = scenario_branches_.find(source_branch);
    if (sit == scenario_branches_.end()) {
        res.ok = false;
        res.error = "Source scenario branch not found: " + source_branch;
        return res;
    }

    ScenarioSnapshot ours_snap = capture_scenario_snapshot(wb);
    auto& active_ref = scenario_branches_[active_scenario_branch_];
    if (active_ref.name.empty()) {
        active_ref.name = active_scenario_branch_;
        active_ref.base_commit_id = head_commit_id();
        active_ref.created_ms = now_ms();
        active_ref.base_snapshot = ours_snap;
    }
    active_ref.head_snapshot = ours_snap;

    const ScenarioBranch& theirs_b = sit->second;
    const ScenarioSnapshot& base_snap =
        (theirs_b.parent_branch == active_scenario_branch_) ? theirs_b.base_snapshot
        : (active_ref.parent_branch == source_branch) ? active_ref.base_snapshot
        : (active_ref.base_commit_id <= theirs_b.base_commit_id ? active_ref.base_snapshot : theirs_b.base_snapshot);

    ScenarioSnapshot merged_snap;
    res = execute_three_way_merge_impl(
        base_snap,
        ours_snap,
        theirs_b.head_snapshot,
        "base",
        active_scenario_branch_,
        source_branch,
        wb,
        resolutions,
        author,
        active_scenario_branch_,
        default_conflict_choice,
        merged_snap);

    if (res.ok) {
        scenario_branches_[active_scenario_branch_].head_snapshot = merged_snap;
        // Advance common ancestor so subsequent merges from the same branch don't replay merged edits
        if (auto sit2 = scenario_branches_.find(source_branch); sit2 != scenario_branches_.end()) {
            sit2->second.base_snapshot = sit2->second.head_snapshot;
            sit2->second.base_commit_id = head_commit_id();
        }
        wb.clear_undo_history();
    }
    return res;
}

ThreeWayDiffReport VersionControl::diff_workbooks_2way(
    const Workbook& left,
    const Workbook& right,
    std::string left_ref,
    std::string right_ref) {
    ScenarioSnapshot ls = capture_scenario_snapshot(left);
    ScenarioSnapshot rs = capture_scenario_snapshot(right);
    return diff_snapshots_3way(ls, ls, rs, left_ref, left_ref, std::move(right_ref));
}

ThreeWayDiffReport VersionControl::diff_workbooks_3way(
    const Workbook& base,
    const Workbook& ours,
    const Workbook& theirs,
    std::string base_ref,
    std::string ours_ref,
    std::string theirs_ref) {
    return diff_snapshots_3way(
        capture_scenario_snapshot(base),
        capture_scenario_snapshot(ours),
        capture_scenario_snapshot(theirs),
        std::move(base_ref),
        std::move(ours_ref),
        std::move(theirs_ref));
}

MergeResult VersionControl::merge_workbooks_3way(
    const Workbook& base,
    Workbook& ours,
    const Workbook& theirs,
    const std::map<FullCellKey, MergeResolution>& resolutions,
    const std::string& author,
    std::optional<MergeChoice> default_conflict_choice) {
    ScenarioSnapshot merged_snap;
    MergeResult res = execute_three_way_merge_impl(
        capture_scenario_snapshot(base),
        capture_scenario_snapshot(ours),
        capture_scenario_snapshot(theirs),
        "base",
        "ours",
        "theirs",
        ours,
        resolutions,
        author,
        ours.versioning().active_scenario_branch(),
        default_conflict_choice,
        merged_snap);
    if (res.ok) {
        ours.clear_undo_history();
    }
    return res;
}

} // namespace aegis
