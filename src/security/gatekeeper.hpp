#pragma once

#include "core/optimizer.hpp"
#include "core/profiler.hpp"
#include "core/sql_engine.hpp"
#include "core/tidy_engine.hpp"
#include "core/workbook.hpp"
#include "security/crypto.hpp"
#include "security/wasm_sandbox.hpp"

#include <cstdint>
#include <functional>
#include <map>
#include <mutex>
#include <optional>
#include <string>
#include <vector>

namespace aegis::security {

// ============================================================================
// Capability Token (Least-Privilege AI Agent Permissions)
// ============================================================================
struct CapabilityToken {
    std::string session_id = "agent-default";
    std::string token_id; // Optional explicit capability token ID (defaults to session_id)
    bool read_only = false;
    std::vector<std::string> allowed_sheets; // empty = all sheets
    uint32_t max_cells_per_tx = 100;         // Blast radius cap
    bool allow_delete = false;
    bool allow_wasm = false;
    bool require_staging = false; // A restricted token can require review even when the host permits automatic changes.

    [[nodiscard]] std::string effective_token_id() const {
        return token_id.empty() ? session_id : token_id;
    }
};

// ============================================================================
// Immutable Hash-Chained Audit Log
// ============================================================================
struct AuditEntry {
    uint64_t seq = 0;
    int64_t timestamp_ms = 0;
    std::string timestamp_utc;
    ActorKind actor_kind = ActorKind::System;
    std::string actor;
    std::string actor_id;
    std::string capability_token_id;
    std::string rationale;
    std::string tool;
    std::string branch;
    std::string details;
    bool allowed = true;
    std::string prev_hash;
    std::string entry_hash;
};

class AuditLog {
public:
    void append(
        std::string actor,
        std::string tool,
        std::string branch,
        std::string details,
        bool allowed,
        ActorKind actor_kind = ActorKind::System,
        std::string capability_token_id = {},
        std::string rationale = {});

    [[nodiscard]] bool verify_integrity() const;
    [[nodiscard]] const std::vector<AuditEntry>& entries() const noexcept { return entries_; }

    // Test-only helper to verify tamper detection
    void tamper_entry_for_test(size_t idx, std::string new_details);

private:
    std::vector<AuditEntry> entries_;
    [[nodiscard]] static std::string hash_entry(const AuditEntry& e);
};

// ============================================================================
// Indirect Prompt-Injection Scanner
// ============================================================================
struct PromptInjectionWarning {
    std::string cell_ref;
    std::string matched_pattern;
};

class PromptInjectionScanner {
public:
    [[nodiscard]] static std::optional<std::string> detect_pattern(std::string_view text);
};

// ============================================================================
// Structured Responses for AI Gatekeeper Operations
// ============================================================================
struct SchemaColInfo {
    std::string name;
    StrongType type = StrongType::Any;
    std::string unit;
    bool encrypted = false;
    uint64_t non_empty_count = 0;
    uint64_t null_count = 0;
    std::optional<double> min_val;
    std::optional<double> max_val;
};

struct SheetSchemaInfo {
    std::string name;
    uint64_t row_count = 0;
    std::vector<SchemaColInfo> columns;
};

struct SchemaResponse {
    bool ok = true;
    std::string error;
    uint64_t head_commit_id = 0;
    size_t dag_formula_count = 0;
    size_t dag_edge_count = 0;
    std::vector<SheetSchemaInfo> sheets;
};

struct RangeReadResponse {
    bool ok = true;
    std::string error;
    std::string sheet;
    std::vector<std::string> headers;
    std::vector<std::vector<std::string>> rows;
    std::vector<PromptInjectionWarning> injection_warnings;
};

struct CellPatch {
    std::string sheet;
    CellCoord coord{};
    std::string raw_input;
};

struct BatchPatchResponse {
    bool applied = false;
    bool ok = true;
    std::string error;
    std::string branch_name;
    DiffReport diff{};
};

// ============================================================================
// Security & Policy Gatekeeper (Sits Between Workbook Core and GUI / AI MCP)
// ============================================================================
class SecurityGatekeeper {
public:
    bool auto_apply() { std::lock_guard<std::recursive_mutex> lock(mu_); return auto_apply_; }
    void set_auto_apply(bool enabled) { std::lock_guard<std::recursive_mutex> lock(mu_); auto_apply_ = enabled; }
    SecurityGatekeeper(Workbook& wb, CryptoKeyStore& keystore, WasmSandbox& wasm);

    [[nodiscard]] SchemaResponse get_schema(const CapabilityToken& tok, std::optional<std::string_view> sheet_opt);
    [[nodiscard]] RangeReadResponse read_range(
        const CapabilityToken& tok,
        const std::string& sheet,
        uint64_t r0,
        uint32_t c0,
        uint64_t r1,
        uint32_t c1);

    [[nodiscard]] SqlResult query_sql(const CapabilityToken& tok, std::string_view sql);
    [[nodiscard]] DagInspection inspect_dag(const CapabilityToken& tok, const std::string& sheet, CellCoord coord);
    [[nodiscard]] DebugEvalResult debug_formula(const CapabilityToken& tok, const std::string& sheet, CellCoord coord);

    // Formula X-Ray for agents. Nodes on sheets the token may not read are removed
    // (counted in redacted_nodes); values are masked exactly like read_range.
    struct LineageNodeView {
        LineageNode node;
        std::string formula;   // formula text (formula cells only)
        std::string value;     // agent-visible display value ("****" for encrypted columns)
        bool bottleneck = false;
    };
    struct LineageView {
        bool allowed = false;
        FormulaLineage lineage;
        std::string center_formula;
        std::string center_value;
        bool center_bottleneck = false;
        std::vector<LineageNodeView> precedents, dependents;
        size_t redacted_nodes = 0;
        double bottleneck_threshold_us = -1.0; // slowest 5% of timed formulas start here
    };
    [[nodiscard]] LineageView inspect_formula_lineage(const CapabilityToken& tok, const std::string& sheet, CellCoord coord, int max_depth = 6);

    // Token-efficient 3-Layer + ColumnProfile + Quality + Correlation briefing for AI agents.
    // Fail-closed: encrypted columns are excluded from all statistics and masked as ****.
    struct ScientificBriefing {
        bool ok = true;
        std::string error;
        std::string sheet;
        SheetLayer layer = SheetLayer::Standard;
        std::string source_sheet;
        bool read_only = false;
        std::vector<std::string> linked_sheets;
        SheetProfile profile;
        uint64_t ghost_style_cells = 0;
        uint64_t bottleneck_formula_count = 0;
        std::vector<PromptInjectionWarning> injection_warnings;
    };
    [[nodiscard]] ScientificBriefing get_scientific_briefing(const CapabilityToken& tok, const std::string& sheet);

    // 3-Layer Tidy Data analysis (dry_run=true, allowed in read-only mode) or non-destructive
    // normalization (RawSnapshot + _Tidy_<Sheet> + _Digest_<Sheet> with Decimal128 reconciliation).
    struct TidyToolResponse {
        bool ok = true;
        bool dry_run = false;
        std::string error;
        TidyAnalysis analysis;
        TidyResult result;
    };
    [[nodiscard]] TidyToolResponse tidy_sheet(
        const CapabilityToken& tok,
        const std::string& sheet,
        bool dry_run = false,
        const std::string& recipe_json = "");

    // Zero-trust guarded Excel (.xlsx/.xlsm) import callback executed under the gatekeeper lock
    // and recorded in the immutable audit log.
    bool authorize_and_import_xlsx(
        const CapabilityToken& tok,
        const std::string& path,
        const std::function<bool(Workbook&, std::string& /*summary*/, std::string& /*err*/)>& loader,
        std::string& out_error);

    // Dry-run impact simulation without mutating workbook or creating a staging branch
    [[nodiscard]] DiffReport simulate_proposal(
        const CapabilityToken& tok,
        const std::string& description,
        const std::vector<CellPatch>& patches,
        const std::string& rationale = "");

    [[nodiscard]] BatchPatchResponse propose_batch_patch(
        const CapabilityToken& tok,
        const std::string& branch_name,
        const std::string& description,
        const std::vector<CellPatch>& patches,
        const std::string& rationale = "");

    [[nodiscard]] DiffReport get_staging_diff(const CapabilityToken& tok, const std::string& branch_name);

    bool approve_staging_branch(const std::string& human_reviewer, const std::string& branch_name, std::string& out_error);
    bool approve_staging_partial(
        const std::string& human_reviewer,
        const std::string& branch_name,
        const std::vector<FullCellKey>& selected_keys,
        std::string& out_error,
        bool reject_remaining = true);
    bool reject_staging_partial(
        const std::string& human_reviewer,
        const std::string& branch_name,
        const std::vector<FullCellKey>& rejected_keys,
        const std::string& reason,
        std::string& out_error);
    bool reject_staging_branch(const std::string& human_reviewer, const std::string& branch_name, const std::string& reason, std::string& out_error);

    [[nodiscard]] WasmResult run_wasm_udf(
        const CapabilityToken& tok,
        const std::string& module_name,
        const std::string& func_name,
        const std::vector<double>& args);

    [[nodiscard]] std::vector<StagingBranch> list_pending_branches() const;
    [[nodiscard]] std::vector<AuditEntry> audit_entries() const;
    [[nodiscard]] bool verify_audit_integrity() const;

    [[nodiscard]] Workbook& workbook() noexcept { return wb_; }
    [[nodiscard]] const Workbook& workbook() const noexcept { return wb_; }
    [[nodiscard]] CryptoKeyStore& keystore() noexcept { return keystore_; }
    [[nodiscard]] WasmSandbox& wasm() noexcept { return wasm_; }
    [[nodiscard]] std::recursive_mutex& mutex() const noexcept { return mu_; }

private:
    bool auto_apply_ = false;
    Workbook& wb_;
    CryptoKeyStore& keystore_;
    WasmSandbox& wasm_;
    AuditLog audit_;
    mutable std::recursive_mutex mu_;

    [[nodiscard]] bool is_sheet_allowed(const CapabilityToken& tok, std::string_view sheet) const;
};

} // namespace aegis::security
