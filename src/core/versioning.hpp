#pragma once

#include "core/dag.hpp"
#include "core/storage.hpp"
#include "core/types.hpp"

#include <cstdint>
#include <functional>
#include <map>
#include <optional>
#include <string>
#include <vector>

namespace aegis {

class Workbook;

enum class ActorKind : uint8_t {
    User = 0,
    AI,
    System
};

[[nodiscard]] std::string_view to_string(ActorKind k) noexcept;
[[nodiscard]] std::optional<ActorKind> parse_actor_kind(std::string_view s) noexcept;
[[nodiscard]] ActorKind classify_actor_type(std::string_view actor_type, std::string_view author = {}) noexcept;
[[nodiscard]] std::string format_utc_timestamp(int64_t timestamp_ms);
[[nodiscard]] std::string core_sha256_hex(std::string_view data);

struct AuditMetadata {
    std::optional<ActorKind> actor_kind;
    std::string actor_id;
    std::string capability_token_id;
    std::string rationale;
};

struct RawCellState {
    bool exists = false;
    bool is_formula = false;
    std::string raw_input;
    CellValue value{};

    bool operator==(const RawCellState& rhs) const noexcept {
        return exists == rhs.exists &&
               is_formula == rhs.is_formula &&
               raw_input == rhs.raw_input &&
               value == rhs.value;
    }
};

struct CellChange {
    std::string sheet;
    CellCoord coord{};
    RawCellState before{};
    RawCellState after{};
    bool encrypted = false;
    std::string before_hash; // SHA-256 metadata for encrypted columns (never plaintext)
    std::string after_hash;
    // Undo/redo of an encrypted cell restores ciphertext, so the in-memory undo stack never holds
    // plaintext (it would outlive lock_all()). Not persisted.
    bool blob_undo = false;
    std::optional<EncryptedCellBlob> before_blob;
    std::optional<EncryptedCellBlob> after_blob;
};

struct Commit {
    uint64_t id = 0;
    std::string hash;
    uint64_t parent_id = 0;
    std::string branch = "main";
    std::string author = "human";
    std::string actor_type = "human";
    ActorKind actor_kind = ActorKind::User;
    std::string actor_id;
    std::string capability_token_id;
    std::string timestamp_utc;
    std::string rationale;
    std::string message;
    int64_t timestamp_ms = 0;
    std::vector<CellChange> changes;
};

struct StagingBranch {
    std::string name;
    uint64_t base_commit_id = 0;
    std::string author;
    std::string description;
    std::string capability_token_id;
    std::string rationale;
    int64_t created_ms = 0;
    bool merged = false;
    bool rejected = false;
    std::map<FullCellKey, RawCellState> overlay;
};

struct DiffEntry {
    std::string sheet;
    CellCoord coord{};
    RawCellState before{};
    RawCellState after{};
    bool is_cascaded_formula = false;
    std::optional<std::string> delta_display;
    std::optional<double> delta_numeric;
};

struct DiffReport {
    bool ok = true;
    bool has_cycle = false;
    std::string error;
    std::string base_ref;
    std::string target_ref;
    std::vector<DiffEntry> direct_changes;
    std::vector<DiffEntry> cascaded_changes;
};

// ============================================================================
// Git-Style Local Scenario Branches & Structural 3-Way Merge (Values, Formulas, Styles)
// ============================================================================
struct ScenarioCellData {
    bool exists = false;
    bool is_formula = false;
    std::string raw_input;           // Lossless storage text or formula; always empty for encrypted cells
    bool force_text = false;         // Preserves anti-mangling text like "00123", "1-2"
    bool is_error = false;
    std::optional<CellStyle> style;  // nullopt = default style
    bool encrypted = false;
    std::optional<EncryptedCellBlob> encrypted_blob; // Ciphertext only (Fail-Closed: never plaintext)

    [[nodiscard]] bool content_equals(const ScenarioCellData& o) const noexcept {
        if (encrypted || o.encrypted) {
            if (encrypted != o.encrypted) return false;
            if (encrypted_blob.has_value() != o.encrypted_blob.has_value()) return false;
            if (!encrypted_blob) return true;
            return encrypted_blob->nonce == o.encrypted_blob->nonce &&
                   encrypted_blob->ciphertext == o.encrypted_blob->ciphertext &&
                   encrypted_blob->tag == o.encrypted_blob->tag;
        }
        return exists == o.exists &&
               is_formula == o.is_formula &&
               raw_input == o.raw_input &&
               force_text == o.force_text &&
               is_error == o.is_error;
    }

    [[nodiscard]] bool style_equals(const ScenarioCellData& o) const noexcept {
        return style == o.style;
    }

    [[nodiscard]] bool is_empty_all() const noexcept {
        return !exists && !encrypted && !style.has_value();
    }

    bool operator==(const ScenarioCellData& o) const noexcept {
        return content_equals(o) && style_equals(o);
    }

    [[nodiscard]] std::string summary_text() const {
        if (encrypted) return "**** (encrypted)";
        if (!exists) return style.has_value() ? "(empty, styled)" : "(empty)";
        return raw_input;
    }
};

struct ScenarioSheetSnapshot {
    std::string name;
    std::vector<ColumnSchema> columns;
    std::map<CellCoord, ScenarioCellData> cells;
    // Merged ranges (start, end) belong to a branch too: a merge made in one branch must not hide
    // another branch's values after a switch. has_merges is false for snapshots from older files,
    // which then leave the sheet's merges as they are.
    std::vector<std::pair<CellCoord, CellCoord>> merges;
    bool has_merges = false;
};

struct ScenarioSnapshot {
    std::vector<ScenarioSheetSnapshot> sheets;

    [[nodiscard]] ScenarioCellData get_cell(std::string_view sheet, CellCoord coord) const;
    [[nodiscard]] const ScenarioSheetSnapshot* find_sheet(std::string_view sheet) const noexcept;
};

struct ScenarioBranch {
    std::string name;               // e.g. "main", "scenario_optimistic"
    std::string parent_branch;      // branch forked from (empty for "main")
    uint64_t base_commit_id = 0;
    std::string description;
    int64_t created_ms = 0;
    ScenarioSnapshot base_snapshot; // common ancestor snapshot captured at fork time
    ScenarioSnapshot head_snapshot; // latest saved state of this branch
};

enum class ThreeWayKind : uint8_t {
    OnlyOurs = 0,
    OnlyTheirs,
    Convergent,    // Both modified identically
    AutoCombined,  // One modified content only, the other modified style only
    Conflict       // Divergent edits to the same cell's content or style
};

[[nodiscard]] std::string_view to_string(ThreeWayKind k) noexcept;

struct ThreeWayEntry {
    std::string sheet;
    CellCoord coord{};
    ThreeWayKind kind = ThreeWayKind::OnlyOurs;
    ScenarioCellData base{};
    ScenarioCellData ours{};
    ScenarioCellData theirs{};
    bool content_conflict = false;
    bool style_conflict = false;
    bool encrypted = false;
};

struct ThreeWayDiffReport {
    bool ok = true;
    std::string error;
    std::string base_ref;
    std::string ours_ref;
    std::string theirs_ref;
    std::vector<ThreeWayEntry> entries;
    std::vector<ThreeWayEntry> conflicts;
    size_t only_ours_count = 0;
    size_t only_theirs_count = 0;
    size_t convergent_count = 0;
    size_t auto_combined_count = 0;
};

enum class MergeChoice : uint8_t {
    Ours = 0,
    Theirs,
    Manual
};

struct MergeResolution {
    MergeChoice choice = MergeChoice::Ours;
    std::optional<std::string> manual_input; // when choice == Manual ("" clears value/formula)
    std::optional<CellStyle> manual_style;   // optional style override when choice == Manual
};

struct MergeResult {
    bool ok = false;
    std::string error;
    uint64_t commit_id = 0;
    size_t auto_merged_count = 0;
    size_t resolved_conflict_count = 0;
    std::vector<ThreeWayEntry> unresolved_conflicts;
};

class VersionControl {
public:
    VersionControl();

    uint64_t record_commit(
        std::string branch,
        std::string author,
        std::string actor_type,
        std::string message,
        std::vector<CellChange> changes,
        AuditMetadata audit_meta = {});

    [[nodiscard]] const std::vector<Commit>& commits() const noexcept { return commits_; }
    [[nodiscard]] uint64_t head_commit_id() const noexcept {
        return commits_.empty() ? 0 : commits_.back().id;
    }
    void restore_commits(std::vector<Commit> commits);
    [[nodiscard]] bool verify_commit_chain() const;

    // Staging branches for AI-Native Human-in-the-Loop (HITL)
    bool create_staging_branch(
        const std::string& name,
        const std::string& author,
        const std::string& description,
        std::map<FullCellKey, RawCellState> overlay,
        std::string& out_error,
        std::string capability_token_id = {},
        std::string rationale = {});

    [[nodiscard]] const StagingBranch* find_branch(const std::string& name) const noexcept;
    [[nodiscard]] StagingBranch* find_branch_mut(const std::string& name) noexcept;
    [[nodiscard]] std::vector<StagingBranch> list_branches(bool pending_only = false) const;
    // Restores a pending AI draft read from a .aegis file (replaces one of the same name)
    void restore_staging_branch(StagingBranch b);

    // Dry-run simulation of an overlay without mutating main (direct edits + cascaded formulas + deltas)
    [[nodiscard]] DiffReport simulate_proposal(
        const Workbook& wb,
        const std::map<FullCellKey, RawCellState>& overlay,
        const std::string& label = "dry-run") const;

    // Diff between main and a staging branch (including cascaded formula recalculations and deltas)
    [[nodiscard]] DiffReport diff_branch(const Workbook& wb, const std::string& branch_name) const;

    // Merge or reject staging branch (full or partial cell/range selection)
    bool approve_and_merge(
        Workbook& wb,
        const std::string& branch_name,
        const std::string& human_reviewer,
        std::string& out_error, bool automatic = false);

    bool approve_partial(
        Workbook& wb,
        const std::string& branch_name,
        const std::vector<FullCellKey>& selected_keys,
        const std::string& human_reviewer,
        std::string& out_error,
        bool reject_remaining = true);

    bool reject_partial(
        const std::string& branch_name,
        const std::vector<FullCellKey>& rejected_keys,
        const std::string& reason,
        std::string& out_error);

    bool reject_branch(const std::string& branch_name, const std::string& reason, std::string& out_error);

    // Git-style diff between two commits for a sheet
    [[nodiscard]] DiffReport diff_commits(uint64_t from_commit_id, uint64_t to_commit_id) const;

    // Single-cell history & time-travel rollback
    [[nodiscard]] std::vector<Commit> history_for_cell(std::string_view sheet, CellCoord coord) const;
    [[nodiscard]] std::optional<RawCellState> cell_state_at_commit(
        std::string_view sheet,
        CellCoord coord,
        uint64_t target_commit_id) const;

    bool rollback_cell(
        Workbook& wb,
        const std::string& sheet,
        CellCoord coord,
        uint64_t target_commit_id,
        const std::string& author,
        std::string& out_error);

    // Scrubs plaintext of a column that just became encrypted from all history & drafts
    void redact_column(std::string_view sheet, uint32_t col);
    // Keeps per-cell history reachable after a sheet rename
    void rename_sheet_refs(std::string_view old_name, const std::string& new_name);
    // Structural edits invalidate the coordinates of pending AI drafts on that sheet
    size_t reject_pending_touching_sheet(std::string_view sheet, const std::string& reason);

    // ---- Local Scenario Branching & Structural 3-Way Merge ----
    [[nodiscard]] const std::string& active_scenario_branch() const noexcept { return active_scenario_branch_; }
    [[nodiscard]] std::vector<ScenarioBranch> list_scenario_branches() const;
    [[nodiscard]] const ScenarioBranch* find_scenario_branch(std::string_view name) const noexcept;
    void restore_scenario_state(std::string active_branch, std::vector<ScenarioBranch> branches);

    // Called when a live column is encrypted: the same column in every stored branch snapshot is
    // encrypted too (with `encrypted_schema`'s key identity), so switching back to a branch keeps
    // its values instead of losing them. A value `encrypt` cannot encrypt (and any formula text)
    // is dropped, never kept as plaintext. redact_column() afterwards scrubs whatever remains.
    void encrypt_scenario_column(
        std::string_view sheet,
        uint32_t col,
        const ColumnSchema& encrypted_schema,
        const std::function<std::optional<EncryptedCellBlob>(uint64_t row, std::string_view plaintext)>& encrypt);

    // Called when a live column is decrypted back to plaintext: stored branch snapshots whose column
    // has the same key identity (key_id + enc_uid) are decrypted too, so a later 3-way merge sees
    // the same kind of column on both sides. `decrypt` returns nullopt for ciphertext it cannot
    // open; such a snapshot keeps its ciphertext and stays encrypted (fail-closed).
    void decrypt_scenario_column(
        std::string_view sheet,
        uint32_t col,
        const ColumnSchema& encrypted_schema,
        const std::function<std::optional<std::string>(uint64_t row, const EncryptedCellBlob& blob)>& decrypt);

    [[nodiscard]] static ScenarioSnapshot capture_scenario_snapshot(const Workbook& wb);
    static bool apply_scenario_snapshot(Workbook& wb, const ScenarioSnapshot& snap, std::string& out_error);

    bool create_scenario_branch(
        const Workbook& wb,
        const std::string& name,
        const std::string& description,
        std::string& out_error);

    bool checkout_scenario_branch(
        Workbook& wb,
        const std::string& name,
        std::string& out_error);

    bool delete_scenario_branch(
        const std::string& name,
        std::string& out_error);

    [[nodiscard]] ThreeWayDiffReport diff_scenario_branches(
        const Workbook& wb,
        const std::string& ours_branch,
        const std::string& theirs_branch) const;

    [[nodiscard]] MergeResult merge_scenario_branch(
        Workbook& wb,
        const std::string& source_branch,
        const std::map<FullCellKey, MergeResolution>& resolutions = {},
        const std::string& author = "human",
        std::optional<MergeChoice> default_conflict_choice = std::nullopt);

    // Structural 2-Way / 3-Way diff & merge across arbitrary Workbook instances (e.g. two/three .aegis files)
    [[nodiscard]] static ThreeWayDiffReport diff_snapshots_3way(
        const ScenarioSnapshot& base,
        const ScenarioSnapshot& ours,
        const ScenarioSnapshot& theirs,
        std::string base_ref = "base",
        std::string ours_ref = "ours",
        std::string theirs_ref = "theirs");

    [[nodiscard]] static ThreeWayDiffReport diff_workbooks_2way(
        const Workbook& left,
        const Workbook& right,
        std::string left_ref = "left",
        std::string right_ref = "right");

    [[nodiscard]] static ThreeWayDiffReport diff_workbooks_3way(
        const Workbook& base,
        const Workbook& ours,
        const Workbook& theirs,
        std::string base_ref = "base",
        std::string ours_ref = "ours",
        std::string theirs_ref = "theirs");

    [[nodiscard]] static MergeResult merge_workbooks_3way(
        const Workbook& base,
        Workbook& ours,
        const Workbook& theirs,
        const std::map<FullCellKey, MergeResolution>& resolutions = {},
        const std::string& author = "merge",
        std::optional<MergeChoice> default_conflict_choice = std::nullopt);

private:
    std::vector<Commit> commits_;
    std::map<std::string, StagingBranch> branches_;
    std::string active_scenario_branch_ = "main";
    std::map<std::string, ScenarioBranch> scenario_branches_;

    [[nodiscard]] static int64_t now_ms() noexcept;
    [[nodiscard]] static std::string compute_commit_hash(const Commit& c);
};

} // namespace aegis
