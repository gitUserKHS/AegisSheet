#include "core/versioning.hpp"
#include "core/workbook.hpp"

#include <algorithm>
#include <array>
#include <cctype>
#include <chrono>
#include <cstdio>
#include <cstring>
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

} // namespace

VersionControl::VersionControl() {
    Commit root;
    root.id = 0;
    root.parent_id = 0;
    root.branch = "main";
    root.author = "system";
    root.actor_type = "system";
    root.message = "Initial workbook root";
    root.timestamp_ms = now_ms();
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
        << c.actor_type << "|" << c.message << "|" << c.timestamp_ms;
    for (const auto& ch : c.changes) {
        oss << ";" << ch.sheet << "!" << ch.coord.to_a1() << ":"
            << ch.before.raw_input << "->" << ch.after.raw_input;
    }
    return sha256_hex_core(oss.str()).substr(0, 16);
}

uint64_t VersionControl::record_commit(
    std::string branch,
    std::string author,
    std::string actor_type,
    std::string message,
    std::vector<CellChange> changes) {
    Commit c;
    c.id = commits_.empty() ? 1 : (commits_.back().id + 1);
    c.parent_id = commits_.empty() ? 0 : commits_.back().id;
    c.branch = std::move(branch);
    c.author = std::move(author);
    c.actor_type = std::move(actor_type);
    c.message = std::move(message);
    c.timestamp_ms = now_ms();
    c.changes = std::move(changes);
    c.hash = compute_commit_hash(c);
    commits_.push_back(std::move(c));
    return commits_.back().id;
}

void VersionControl::restore_commits(std::vector<Commit> commits) {
    if (!commits.empty()) {
        commits_ = std::move(commits);
    }
}

bool VersionControl::create_staging_branch(
    const std::string& name,
    const std::string& author,
    const std::string& description,
    std::map<FullCellKey, RawCellState> overlay,
    std::string& out_error) {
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

DiffReport VersionControl::diff_branch(const Workbook& wb, const std::string& branch_name) const {
    DiffReport rep;
    rep.base_ref = "main@" + std::to_string(head_commit_id());
    rep.target_ref = branch_name;

    const StagingBranch* br = find_branch(branch_name);
    if (!br) {
        rep.ok = false;
        rep.error = "Staging branch not found: " + branch_name;
        return rep;
    }

    // Record direct edits and simulate formula re-evaluation against the overlay
    std::map<FullCellKey, RawCellState> sim_overlay = br->overlay;
    std::vector<FullCellKey> changed_keys;

    for (const auto& [key, after_state] : br->overlay) {
        RawCellState before_state = wb.capture_raw_state(key.sheet, key.coord);
        if (!(before_state == after_state)) {
            rep.direct_changes.push_back(DiffEntry{
                key.sheet, key.coord, before_state, after_state, false
            });
            changed_keys.push_back(key);
        }
    }

    // Evaluate formulas whose inputs changed in the overlay
    auto cascaded = wb.simulate_overlay_recalc(sim_overlay, changed_keys);
    for (const auto& [key, new_val] : cascaded) {
        if (br->overlay.find(key) != br->overlay.end()) continue; // already listed as direct edit
        RawCellState before_state = wb.capture_raw_state(key.sheet, key.coord);
        if (!(before_state.value == new_val)) {
            RawCellState after_state = before_state;
            after_state.value = new_val;
            rep.cascaded_changes.push_back(DiffEntry{
                key.sheet, key.coord, before_state, after_state, true
            });
        }
    }

    return rep;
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

    for (const auto& [key,state]:br->overlay) {
        RawCellState validated;
        auto [valid,error]=wb.validate_patch_for_staging(key.sheet,key.coord,state.raw_input,validated);
        if (!valid) { out_error=key.label()+": "+error; return false; }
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
    record_commit(
        "main",
        human_reviewer,
        automatic ? "agent_auto_applied" : "human_approved_agent",
        "Approved & merged '" + branch_name + "': " + br->description,
        std::move(changes));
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
    auto redact = [](RawCellState& st, std::vector<std::string>& leaked) {
        if (!st.exists) return;
        if (!st.raw_input.empty() && st.raw_input != "<ENCRYPTED>") leaked.push_back(st.raw_input);
        st.raw_input = "<ENCRYPTED>";
        st.value = CellValue::from_string("<ENCRYPTED>");
    };
    for (auto& c : commits_) {
        std::vector<std::string> leaked;
        for (auto& ch : c.changes) {
            if (ch.coord.col != col || !sheet_iequals(ch.sheet, sheet)) continue;
            redact(ch.before, leaked);
            redact(ch.after, leaked);
        }
        if (leaked.empty()) continue;
        // Auto-generated messages ("Set Sheet1!A1 = 5000000") may also carry the plaintext
        for (const auto& p : leaked) {
            if (!p.empty() && c.message.find(p) != std::string::npos) {
                c.message = "[redacted: column encrypted after this edit]";
                break;
            }
        }
        c.hash = compute_commit_hash(c);
    }
    for (auto& [_, b] : branches_) {
        for (auto& [k, st] : b.overlay) {
            if (k.coord.col == col && sheet_iequals(k.sheet, sheet)) {
                std::vector<std::string> ignored;
                redact(st, ignored);
            }
        }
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

} // namespace aegis
