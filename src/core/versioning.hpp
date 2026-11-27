#pragma once

#include "core/dag.hpp"
#include "core/types.hpp"

#include <cstdint>
#include <map>
#include <optional>
#include <string>
#include <vector>

namespace aegis {

class Workbook;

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
};

struct Commit {
    uint64_t id = 0;
    std::string hash;
    uint64_t parent_id = 0;
    std::string branch = "main";
    std::string author = "human";
    std::string actor_type = "human";
    std::string message;
    int64_t timestamp_ms = 0;
    std::vector<CellChange> changes;
};

struct StagingBranch {
    std::string name;
    uint64_t base_commit_id = 0;
    std::string author;
    std::string description;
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
};

struct DiffReport {
    bool ok = true;
    std::string error;
    std::string base_ref;
    std::string target_ref;
    std::vector<DiffEntry> direct_changes;
    std::vector<DiffEntry> cascaded_changes;
};

class VersionControl {
public:
    VersionControl();

    uint64_t record_commit(
        std::string branch,
        std::string author,
        std::string actor_type,
        std::string message,
        std::vector<CellChange> changes);

    [[nodiscard]] const std::vector<Commit>& commits() const noexcept { return commits_; }
    [[nodiscard]] uint64_t head_commit_id() const noexcept {
        return commits_.empty() ? 0 : commits_.back().id;
    }
    void restore_commits(std::vector<Commit> commits);

    // Staging branches for AI-Native Human-in-the-Loop (HITL)
    bool create_staging_branch(
        const std::string& name,
        const std::string& author,
        const std::string& description,
        std::map<FullCellKey, RawCellState> overlay,
        std::string& out_error);

    [[nodiscard]] const StagingBranch* find_branch(const std::string& name) const noexcept;
    [[nodiscard]] StagingBranch* find_branch_mut(const std::string& name) noexcept;
    [[nodiscard]] std::vector<StagingBranch> list_branches(bool pending_only = false) const;

    // Diff between main and a staging branch (including cascaded formula recalculations!)
    [[nodiscard]] DiffReport diff_branch(const Workbook& wb, const std::string& branch_name) const;

    // Merge or reject staging branch
    bool approve_and_merge(
        Workbook& wb,
        const std::string& branch_name,
        const std::string& human_reviewer,
        std::string& out_error, bool automatic = false);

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

private:
    std::vector<Commit> commits_;
    std::map<std::string, StagingBranch> branches_;

    [[nodiscard]] static int64_t now_ms() noexcept;
    [[nodiscard]] static std::string compute_commit_hash(const Commit& c);
};

} // namespace aegis
