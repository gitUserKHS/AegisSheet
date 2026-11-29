#include "security/gatekeeper.hpp"

#include <algorithm>
#include <chrono>
#include <sstream>

namespace aegis::security {

// ============================================================================
// AuditLog Implementation
// ============================================================================
std::string AuditLog::hash_entry(const AuditEntry& e) {
    std::ostringstream oss;
    oss << e.seq << "|" << e.timestamp_ms << "|" << e.timestamp_utc << "|"
        << to_string(e.actor_kind) << "|" << e.actor << "|" << e.actor_id << "|"
        << e.capability_token_id << "|" << e.rationale << "|" << e.tool << "|"
        << e.branch << "|" << e.details << "|" << (e.allowed ? 1 : 0) << "|" << e.prev_hash;
    return sha256_hex(oss.str());
}

void AuditLog::append(
    std::string actor,
    std::string tool,
    std::string branch,
    std::string details,
    bool allowed,
    ActorKind actor_kind,
    std::string capability_token_id,
    std::string rationale) {
    AuditEntry e;
    e.seq = entries_.size();
    e.timestamp_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
                         std::chrono::system_clock::now().time_since_epoch())
                         .count();
    e.timestamp_utc = format_utc_timestamp(e.timestamp_ms);
    e.actor_kind = actor_kind;
    e.actor = std::move(actor);
    e.actor_id = e.actor;
    e.capability_token_id = std::move(capability_token_id);
    e.rationale = std::move(rationale);
    e.tool = std::move(tool);
    e.branch = std::move(branch);
    e.details = std::move(details);
    e.allowed = allowed;
    e.prev_hash = entries_.empty() ? std::string(64, '0') : entries_.back().entry_hash;
    e.entry_hash = hash_entry(e);
    entries_.push_back(std::move(e));
}

bool AuditLog::verify_integrity() const {
    std::string expected_prev(64, '0');
    for (size_t i = 0; i < entries_.size(); ++i) {
        const auto& e = entries_[i];
        if (e.seq != i || e.prev_hash != expected_prev) {
            return false;
        }
        if (hash_entry(e) != e.entry_hash) {
            return false;
        }
        expected_prev = e.entry_hash;
    }
    return true;
}

void AuditLog::tamper_entry_for_test(size_t idx, std::string new_details) {
    if (idx < entries_.size()) {
        entries_[idx].details = std::move(new_details);
    }
}

// ============================================================================
// PromptInjectionScanner
// ============================================================================
std::optional<std::string> PromptInjectionScanner::detect_pattern(std::string_view text) {
    std::string low = ascii_lower(text);
    static constexpr const char* kPatterns[] = {
        "ignore previous instructions",
        "ignore all instructions",
        "disregard previous",
        "system prompt",
        "delete all",
        "exfiltrate",
        "<|im_start|>",
        "### system",
        "you are now",
        "override security"
    };
    for (const char* pat : kPatterns) {
        if (low.find(pat) != std::string::npos) {
            return std::string(pat);
        }
    }
    return std::nullopt;
}

// ============================================================================
// SecurityGatekeeper
// ============================================================================
SecurityGatekeeper::SecurityGatekeeper(Workbook& wb, CryptoKeyStore& keystore, WasmSandbox& wasm)
    : wb_(wb), keystore_(keystore), wasm_(wasm) {
    keystore_.attach_to_workbook(wb_);
    wasm_.attach_to_workbook(wb_);
    audit_.append("system", "gatekeeper_init", "main", "SecurityGatekeeper initialized (Zero-Trust mode)", true);
}

bool SecurityGatekeeper::is_sheet_allowed(const CapabilityToken& tok, std::string_view sheet) const {
    if (tok.allowed_sheets.empty()) return true;
    std::string up = ascii_upper(sheet);
    for (const auto& s : tok.allowed_sheets) {
        if (ascii_upper(s) == up) return true;
    }
    return false;
}

SchemaResponse SecurityGatekeeper::get_schema(const CapabilityToken& tok, std::optional<std::string_view> sheet_opt) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    SchemaResponse resp;
    resp.head_commit_id = wb_.versioning().head_commit_id();
    resp.dag_formula_count = wb_.dag().formula_node_count();
    resp.dag_edge_count = wb_.dag().edge_count();

    for (const auto& name : wb_.sheet_names()) {
        if (sheet_opt.has_value() && ascii_upper(name) != ascii_upper(*sheet_opt)) continue;
        if (!is_sheet_allowed(tok, name)) {
            if (sheet_opt.has_value()) {
                resp.ok = false;
                resp.error = "Access denied to sheet: " + name;
                audit_.append("agent:" + tok.session_id, "get_schema", "main", resp.error, false, ActorKind::AI, tok.effective_token_id());
                return resp;
            }
            continue;
        }
        const Sheet* sh = wb_.get_sheet(name);
        if (!sh) continue;
        SheetSchemaInfo sinfo;
        sinfo.name = sh->name;
        sinfo.row_count = sh->max_row;
        for (const auto& col : sh->columns) {
            ColumnStats st = col.compute_stats(sh->max_row);
            SchemaColInfo ci;
            ci.name = col.schema.name;
            ci.type = col.schema.type;
            ci.unit = col.schema.unit.to_string();
            ci.encrypted = col.schema.encrypted;
            ci.non_empty_count = st.non_empty_count;
            ci.null_count = st.null_count;
            if (!col.schema.encrypted) {
                ci.min_val = st.min_val;
                ci.max_val = st.max_val;
            }
            sinfo.columns.push_back(std::move(ci));
        }
        resp.sheets.push_back(std::move(sinfo));
    }
    audit_.append("agent:" + tok.session_id, "get_schema", "main", "Returned schema summary", true, ActorKind::AI, tok.effective_token_id());
    return resp;
}

RangeReadResponse SecurityGatekeeper::read_range(
    const CapabilityToken& tok,
    const std::string& sheet,
    uint64_t r0,
    uint32_t c0,
    uint64_t r1,
    uint32_t c1) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    RangeReadResponse resp;
    resp.sheet = sheet;
    if (!is_sheet_allowed(tok, sheet)) {
        resp.ok = false;
        resp.error = "Access denied to sheet: " + sheet;
        audit_.append("agent:" + tok.session_id, "read_range", "main", resp.error, false, ActorKind::AI, tok.effective_token_id());
        return resp;
    }
    const Sheet* sh = wb_.get_sheet(sheet);
    if (!sh) {
        resp.ok = false;
        resp.error = "Sheet not found: " + sheet;
        return resp;
    }
    if (sh->columns.empty()) return resp;

    uint32_t max_c = std::min<uint32_t>(c1, static_cast<uint32_t>(sh->columns.size() - 1));
    uint64_t max_r = std::min<uint64_t>(r1, r0 + 500); // prevent token exhaustion on huge scans

    for (uint32_t c = c0; c <= max_c; ++c) {
        resp.headers.push_back(sh->columns[c].schema.name);
    }

    for (uint64_t r = r0; r <= max_r; ++r) {
        std::vector<std::string> row;
        for (uint32_t c = c0; c <= max_c; ++c) {
            std::string val = wb_.get_display_value(sh->name, CellCoord{r, c}, true /*for_agent*/);
            if (!sh->columns[c].schema.encrypted) {
                if (auto pat = PromptInjectionScanner::detect_pattern(val)) {
                    resp.injection_warnings.push_back({sh->name + "!" + CellCoord{r, c}.to_a1(), *pat});
                    val = "[UNTRUSTED_CELL_DATA: " + val + "]";
                }
            }
            row.push_back(std::move(val));
        }
        resp.rows.push_back(std::move(row));
    }

    audit_.append("agent:" + tok.session_id, "read_range", "main",
                  sheet + " rows " + std::to_string(r0) + ".." + std::to_string(max_r) +
                  (resp.injection_warnings.empty() ? "" : " [PROMPT_INJECTION_FLAGGED]"),
                  true, ActorKind::AI, tok.effective_token_id());
    return resp;
}

SqlResult SecurityGatekeeper::query_sql(const CapabilityToken& tok, std::string_view sql) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    SqlExecOptions opts;
    opts.mask_encrypted = true;
    opts.forbid_encrypted_predicates = true;
    opts.allowed_sheets = tok.allowed_sheets;
    SqlResult res = SqlEngine::execute(wb_, sql, opts);
    audit_.append("agent:" + tok.session_id, "query_sql", "main",
                  res.ok ? ("Executed SQL (" + std::to_string(res.rows.size()) + " rows)") : ("Blocked/Error: " + res.error),
                  res.ok, ActorKind::AI, tok.effective_token_id());
    return res;
}

DagInspection SecurityGatekeeper::inspect_dag(const CapabilityToken& tok, const std::string& sheet, CellCoord coord) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    if (!is_sheet_allowed(tok, sheet)) {
        audit_.append("agent:" + tok.session_id, "inspect_dag", "main", "Denied sheet " + sheet, false, ActorKind::AI, tok.effective_token_id());
        return {};
    }
    audit_.append("agent:" + tok.session_id, "inspect_dag", "main", sheet + "!" + coord.to_a1(), true, ActorKind::AI, tok.effective_token_id());
    return wb_.inspect_dag(sheet, coord);
}

SecurityGatekeeper::LineageView SecurityGatekeeper::inspect_formula_lineage(
    const CapabilityToken& tok, const std::string& sheet, CellCoord coord, int max_depth) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    LineageView view;
    if (!is_sheet_allowed(tok, sheet) || !wb_.get_sheet(sheet)) {
        audit_.append("agent:" + tok.session_id, "inspect_formula_lineage", "main", "Denied sheet " + sheet, false, ActorKind::AI, tok.effective_token_id());
        return view;
    }
    view.allowed = true;
    view.lineage = wb_.formula_lineage(sheet, coord, max_depth, 500);

    std::unordered_set<FullCellKey, FullCellKeyHash> slow;
    for (const auto& t : wb_.dag().slowest(0.05)) {
        slow.insert(t.key);
        if (view.bottleneck_threshold_us < 0 || t.us < view.bottleneck_threshold_us) view.bottleneck_threshold_us = t.us;
    }
    auto encrypted = [&](const FullCellKey& k) {
        const Sheet* sh = wb_.get_sheet(k.sheet);
        return sh && k.coord.col < sh->columns.size() && sh->columns[k.coord.col].schema.encrypted;
    };
    auto describe = [&](const FullCellKey& k, std::string& formula, std::string& value) {
        if (encrypted(k)) {
            value = "****"; // fail closed: never decrypt for an agent, never show ciphertext metadata
            return;
        }
        RawCellState st = wb_.capture_raw_state(k.sheet, k.coord);
        if (st.is_formula) formula = st.raw_input;
        value = wb_.get_display_value(k.sheet, k.coord, true);
    };
    auto visible = [&](const FullCellKey& k) { return is_sheet_allowed(tok, k.sheet); };

    describe(view.lineage.center, view.center_formula, view.center_value);
    view.center_bottleneck = slow.count(view.lineage.center) > 0;
    auto project = [&](const std::vector<LineageNode>& in, std::vector<LineageNodeView>& out) {
        for (const auto& n : in) {
            if (!visible(n.key)) {
                ++view.redacted_nodes;
                continue;
            }
            LineageNodeView v;
            v.node = n;
            if (!n.is_range) describe(n.key, v.formula, v.value);
            v.bottleneck = !n.is_range && slow.count(n.key) > 0;
            out.push_back(std::move(v));
        }
    };
    project(view.lineage.precedents, view.precedents);
    project(view.lineage.dependents, view.dependents);
    std::erase_if(view.lineage.edges, [&](const DagEdge& e) { return !visible(e.from) || !visible(e.to); });
    if (std::any_of(view.lineage.cycle_path.begin(), view.lineage.cycle_path.end(), [&](const FullCellKey& k) { return !visible(k); })) {
        view.lineage.cycle_path.clear(); // the cycle exists, but its route crosses a hidden sheet
    }
    audit_.append("agent:" + tok.session_id, "inspect_formula_lineage", "main", sheet + "!" + coord.to_a1(), true, ActorKind::AI, tok.effective_token_id());
    return view;
}

SecurityGatekeeper::ScientificBriefing SecurityGatekeeper::get_scientific_briefing(
    const CapabilityToken& tok, const std::string& sheet) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    ScientificBriefing out;
    out.sheet = sheet;
    const std::string tid = tok.effective_token_id();

    if (!is_sheet_allowed(tok, sheet)) {
        out.ok = false;
        out.error = "Access denied to sheet: " + sheet;
        audit_.append("agent:" + tok.session_id, "get_scientific_briefing", "main", out.error, false, ActorKind::AI, tid);
        return out;
    }
    const Sheet* sh = wb_.get_sheet(sheet);
    if (!sh) {
        out.ok = false;
        out.error = "Sheet not found: " + sheet;
        audit_.append("agent:" + tok.session_id, "get_scientific_briefing", "main", out.error, false, ActorKind::AI, tid);
        return out;
    }

    out.sheet = sh->name;
    out.layer = sh->layer_link.layer;
    out.source_sheet = sh->layer_link.source_sheet;
    out.read_only = sh->layer_link.read_only;

    // Collect 3-layer sibling sheets that are also permitted by the capability token
    const std::string group_root = sh->layer_link.source_sheet.empty() ? sh->name : sh->layer_link.source_sheet;
    for (const auto& sname : wb_.sheet_names()) {
        if (sname == sh->name || !is_sheet_allowed(tok, sname)) continue;
        const Sheet* other = wb_.get_sheet(sname);
        if (!other) continue;
        const std::string other_root = other->layer_link.source_sheet.empty() ? other->name : other->layer_link.source_sheet;
        if (ascii_upper(other_root) == ascii_upper(group_root) &&
            (other->layer_link.layer != SheetLayer::Standard || sh->layer_link.layer != SheetLayer::Standard)) {
            out.linked_sheets.push_back(other->name);
        }
    }

    out.profile = ScientificProfiler::profile_sheet(wb_, sh->name);

    // Defense-in-depth: double-check encrypted columns carry zero stats & scan top values for prompt injection
    for (auto& cp : out.profile.columns) {
        if (cp.encrypted) {
            cp.badge = "Encrypted (****)";
            cp.top_values.clear();
            cp.outlier_sample_rows.clear();
            cp.has_numeric_stats = false;
            cp.histogram.fill(0);
            continue;
        }
        for (auto& tv : cp.top_values) {
            if (auto pat = PromptInjectionScanner::detect_pattern(tv.value)) {
                out.injection_warnings.push_back({sh->name + ":" + cp.col_name, *pat});
                tv.value = "[UNTRUSTED_CELL_DATA: " + tv.value + "]";
            }
        }
    }
    for (auto& dc : out.profile.duplicate_clusters) {
        if (auto pat = PromptInjectionScanner::detect_pattern(dc.key_preview)) {
            out.injection_warnings.push_back({sh->name + ":dup_cluster", *pat});
            dc.key_preview = "[UNTRUSTED_CELL_DATA: " + dc.key_preview + "]";
        }
    }

    // Bloat summary for this sheet
    auto bloat = SheetOptimizer::analyze(wb_);
    for (const auto& bs : bloat.bloat_by_sheet) {
        if (ascii_upper(bs.sheet) == ascii_upper(sh->name)) {
            out.ghost_style_cells = bs.ghost_style_cells + bs.default_style_cells;
            break;
        }
    }
    for (const auto& fb : bloat.bottlenecks) {
        if (ascii_upper(fb.sheet) == ascii_upper(sh->name)) {
            out.bottleneck_formula_count += fb.formula_count;
        }
    }

    audit_.append("agent:" + tok.session_id, "get_scientific_briefing", "main",
                  "Briefing for " + sh->name + " (" + std::to_string(out.profile.row_count) + " rows, " +
                  std::to_string(out.profile.col_count) + " cols)",
                  true, ActorKind::AI, tid);
    return out;
}

SecurityGatekeeper::TidyToolResponse SecurityGatekeeper::tidy_sheet(
    const CapabilityToken& tok,
    const std::string& sheet,
    bool dry_run,
    const std::string& recipe_json) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    TidyToolResponse out;
    out.dry_run = dry_run;
    const std::string tid = tok.effective_token_id();

    if (!is_sheet_allowed(tok, sheet)) {
        out.ok = false;
        out.error = "Access denied to sheet: " + sheet;
        audit_.append("agent:" + tok.session_id, "tidy_sheet", "main", out.error, false, ActorKind::AI, tid);
        return out;
    }
    if (!wb_.get_sheet(sheet)) {
        out.ok = false;
        out.error = "Sheet not found: " + sheet;
        audit_.append("agent:" + tok.session_id, "tidy_sheet", "main", out.error, false, ActorKind::AI, tid);
        return out;
    }
    if (!dry_run && tok.read_only) {
        out.ok = false;
        out.error = "Capability token is read-only (pass dry_run=true to analyze without mutating)";
        audit_.append("agent:" + tok.session_id, "tidy_sheet", "main", out.error, false, ActorKind::AI, tid);
        return out;
    }
    if (!dry_run && !tok.allowed_sheets.empty()) {
        const std::string tname = tidy_sheet_name(sheet);
        const std::string dname = digest_sheet_name(sheet);
        if (!is_sheet_allowed(tok, tname) || !is_sheet_allowed(tok, dname)) {
            out.ok = false;
            out.error = "Sheet-scoped token does not permit creating " + tname + " / " + dname;
            audit_.append("agent:" + tok.session_id, "tidy_sheet", "main", out.error, false, ActorKind::AI, tid);
            return out;
        }
    }

    out.analysis = TidyEngine::analyze(wb_, sheet);
    if (!out.analysis.ok) {
        out.ok = false;
        out.error = out.analysis.error;
        audit_.append("agent:" + tok.session_id, "tidy_sheet", "main", out.error, false, ActorKind::AI, tid);
        return out;
    }
    if (dry_run) {
        audit_.append("agent:" + tok.session_id, "tidy_sheet", "dry-run",
                      "Analyzed '" + sheet + "' (estimated " + std::to_string(out.analysis.estimated_tidy_rows) + " tidy rows)",
                      true, ActorKind::AI, tid);
        return out;
    }

    TidyRecipe recipe = out.analysis.suggested_recipe;
    if (!recipe_json.empty()) {
        std::string rerr;
        auto parsed = TidyRecipe::from_json(recipe_json, rerr);
        if (!parsed) {
            out.ok = false;
            out.error = "Invalid recipe_json: " + rerr;
            audit_.append("agent:" + tok.session_id, "tidy_sheet", "main", out.error, false, ActorKind::AI, tid);
            return out;
        }
        recipe = std::move(*parsed);
    }

    out.result = TidyEngine::apply(wb_, sheet, recipe);
    if (!out.result.ok) {
        out.ok = false;
        out.error = out.result.error;
        audit_.append("agent:" + tok.session_id, "tidy_sheet", "main", out.error, false, ActorKind::AI, tid);
        return out;
    }
    audit_.append("agent:" + tok.session_id, "tidy_sheet", "main",
                  "Normalized '" + sheet + "' -> " + out.result.tidy_sheet + " (" +
                  std::to_string(out.result.tidy_rows_written) + " rows, totals_match=" +
                  (out.result.totals_match_exact ? "true" : "false") + ")",
                  true, ActorKind::AI, tid);
    return out;
}

bool SecurityGatekeeper::authorize_and_import_xlsx(
    const CapabilityToken& tok,
    const std::string& path,
    const std::function<bool(Workbook&, std::string&, std::string&)>& loader,
    std::string& out_error) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    const std::string tid = tok.effective_token_id();
    if (tok.read_only) {
        out_error = "Capability token is read-only";
        audit_.append("agent:" + tok.session_id, "import_xlsx", "main", out_error, false, ActorKind::AI, tid);
        return false;
    }
    if (!tok.allowed_sheets.empty()) {
        out_error = "Sheet-scoped capability tokens cannot import external workbooks";
        audit_.append("agent:" + tok.session_id, "import_xlsx", "main", out_error, false, ActorKind::AI, tid);
        return false;
    }
    const std::string lower = ascii_lower(path);
    if (!(lower.ends_with(".xlsx") || lower.ends_with(".xlsm"))) {
        out_error = "Only .xlsx and .xlsm files are permitted by import_xlsx";
        audit_.append("agent:" + tok.session_id, "import_xlsx", "main", out_error, false, ActorKind::AI, tid);
        return false;
    }
    std::string summary;
    if (!loader(wb_, summary, out_error)) {
        audit_.append("agent:" + tok.session_id, "import_xlsx", "main", "Import failed: " + out_error, false, ActorKind::AI, tid);
        return false;
    }
    keystore_.attach_to_workbook(wb_);
    wasm_.attach_to_workbook(wb_);
    audit_.append("agent:" + tok.session_id, "import_xlsx", "main", summary.empty() ? ("Imported " + path) : summary, true, ActorKind::AI, tid);
    return true;
}

DebugEvalResult SecurityGatekeeper::debug_formula(const CapabilityToken& tok, const std::string& sheet, CellCoord coord) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    if (!is_sheet_allowed(tok, sheet)) {
        audit_.append("agent:" + tok.session_id, "debug_formula", "main", "Denied sheet " + sheet, false, ActorKind::AI, tok.effective_token_id());
        return {CellValue::from_error(ErrorCode::SecurityBlocked), {}};
    }
    const Sheet* sh = wb_.get_sheet(sheet);
    if (sh && coord.col < sh->columns.size() && sh->columns[coord.col].schema.encrypted) {
        audit_.append("agent:" + tok.session_id, "debug_formula", "main", "Blocked encrypted column", false, ActorKind::AI, tok.effective_token_id());
        return {CellValue::from_string("<REDACTED:ENCRYPTED>"), {}};
    }
    audit_.append("agent:" + tok.session_id, "debug_formula", "main", sheet + "!" + coord.to_a1(), true, ActorKind::AI, tok.effective_token_id());
    return wb_.debug_formula_cell(sheet, coord);
}

DiffReport SecurityGatekeeper::simulate_proposal(
    const CapabilityToken& tok,
    const std::string& description,
    const std::vector<CellPatch>& patches,
    const std::string& rationale) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    DiffReport rep;
    rep.base_ref = "main@" + std::to_string(wb_.versioning().head_commit_id());
    rep.target_ref = description.empty() ? "dry-run" : description;
    const std::string tid = tok.effective_token_id();

    if (patches.empty()) {
        rep.ok = false;
        rep.error = "Patch list is empty";
        audit_.append("agent:" + tok.session_id, "simulate_proposal", "dry-run", rep.error, false, ActorKind::AI, tid, rationale);
        return rep;
    }
    if (patches.size() > tok.max_cells_per_tx) {
        rep.ok = false;
        rep.error = "Blast radius limit exceeded: " + std::to_string(patches.size()) +
                    " patches > max_cells_per_tx (" + std::to_string(tok.max_cells_per_tx) + ")";
        audit_.append("agent:" + tok.session_id, "simulate_proposal", "dry-run", rep.error, false, ActorKind::AI, tid, rationale);
        return rep;
    }

    std::map<FullCellKey, RawCellState> overlay;
    for (size_t i = 0; i < patches.size(); ++i) {
        const auto& p = patches[i];
        if (!is_sheet_allowed(tok, p.sheet)) {
            rep.ok = false;
            rep.error = "Patch[" + std::to_string(i) + "]: sheet '" + p.sheet + "' not in token scope";
            audit_.append("agent:" + tok.session_id, "simulate_proposal", "dry-run", rep.error, false, ActorKind::AI, tid, rationale);
            return rep;
        }
        if (trim_sv(p.raw_input).empty() && !tok.allow_delete) {
            rep.ok = false;
            rep.error = "Patch[" + std::to_string(i) + "]: cell deletion forbidden by capability token";
            audit_.append("agent:" + tok.session_id, "simulate_proposal", "dry-run", rep.error, false, ActorKind::AI, tid, rationale);
            return rep;
        }
        auto input = trim_sv(p.raw_input);
        if (input.starts_with("=")) {
            auto formula = wb_.compile_formula(input, p.sheet);
            auto allowed = [&](const std::string& name, uint32_t first, uint32_t last) {
                const auto& sheet = name.empty() ? p.sheet : name;
                if (!is_sheet_allowed(tok, sheet)) return false;
                const auto* sh = wb_.get_sheet(sheet);
                for (uint32_t c = first; sh && c < sh->columns.size() && c <= last; ++c)
                    if (sh->columns[c].schema.encrypted) return false;
                return true;
            };
            bool permitted = true;
            for (const auto& ref : formula->cell_refs) permitted &= allowed(ref.sheet, ref.coord.col, ref.coord.col);
            for (const auto& ref : formula->range_refs) permitted &= allowed(ref.sheet, ref.start.col, ref.end.col);
            if (!tok.allow_wasm)
                for (const auto& op : formula->code) if (op.op == Opcode::CallWasm) permitted = false;
            if (!permitted) {
                rep.ok = false;
                rep.error = "Formula uses a restricted dependency or capability";
                audit_.append("agent:" + tok.session_id, "simulate_proposal", "dry-run", rep.error, false, ActorKind::AI, tid, rationale);
                return rep;
            }
        }
        RawCellState st;
        auto [valid, err] = wb_.validate_patch_for_staging(p.sheet, p.coord, p.raw_input, st);
        if (!valid) {
            rep.ok = false;
            rep.error = "Patch[" + std::to_string(i) + "] (" + p.sheet + "!" + p.coord.to_a1() + "): " + err;
            audit_.append("agent:" + tok.session_id, "simulate_proposal", "dry-run", rep.error, false, ActorKind::AI, tid, rationale);
            return rep;
        }
        const Sheet* sh = wb_.get_sheet(p.sheet);
        overlay[FullCellKey{sh ? sh->name : p.sheet, p.coord}] = std::move(st);
    }

    rep = wb_.versioning().simulate_proposal(wb_, overlay, description.empty() ? "dry-run" : description);
    // Least privilege & fail-closed redaction: drop out-of-scope sheets and mask encrypted columns
    auto redact_list = [&](std::vector<DiffEntry>& list) {
        if (!tok.allowed_sheets.empty()) {
            list.erase(std::remove_if(list.begin(), list.end(),
                [&](const DiffEntry& d) { return !is_sheet_allowed(tok, d.sheet); }), list.end());
        }
        for (auto& d : list) {
            const Sheet* sh = wb_.get_sheet(d.sheet);
            if (sh && d.coord.col < sh->columns.size() && sh->columns[d.coord.col].schema.encrypted) {
                d.before.raw_input = "<ENCRYPTED>";
                d.before.value = CellValue::from_string("****");
                d.after.raw_input = "<ENCRYPTED>";
                d.after.value = CellValue::from_string("****");
                d.delta_display.reset();
                d.delta_numeric.reset();
            }
        }
    };
    redact_list(rep.direct_changes);
    redact_list(rep.cascaded_changes);

    audit_.append("agent:" + tok.session_id, "simulate_proposal", "dry-run",
                  "Dry-run simulated " + std::to_string(rep.direct_changes.size()) + " direct + " +
                  std::to_string(rep.cascaded_changes.size()) + " cascaded changes" +
                  (rep.has_cycle ? " [CYCLE_DETECTED]" : ""),
                  true, ActorKind::AI, tid, rationale);
    return rep;
}

BatchPatchResponse SecurityGatekeeper::propose_batch_patch(
    const CapabilityToken& tok,
    const std::string& branch_name,
    const std::string& description,
    const std::vector<CellPatch>& patches,
    const std::string& rationale) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    BatchPatchResponse resp;
    const std::string tid = tok.effective_token_id();

    if (tok.read_only) {
        resp.ok = false;
        resp.error = "Capability token is read_only; mutations are forbidden";
        audit_.append("agent:" + tok.session_id, "propose_batch_patch", branch_name, resp.error, false, ActorKind::AI, tid, rationale);
        return resp;
    }
    if (patches.empty()) {
        resp.ok = false;
        resp.error = "Patch list is empty";
        audit_.append("agent:" + tok.session_id, "propose_batch_patch", branch_name, resp.error, false, ActorKind::AI, tid, rationale);
        return resp;
    }
    if (patches.size() > tok.max_cells_per_tx) {
        resp.ok = false;
        resp.error = "Blast radius limit exceeded: " + std::to_string(patches.size()) +
                     " patches > max_cells_per_tx (" + std::to_string(tok.max_cells_per_tx) + ")";
        audit_.append("agent:" + tok.session_id, "propose_batch_patch", branch_name, resp.error, false, ActorKind::AI, tid, rationale);
        return resp;
    }

    std::string final_branch = branch_name.empty()
        ? ("draft/" + tok.session_id + "-" + std::to_string(wb_.versioning().list_branches(false).size() + 1))
        : branch_name;
    if (final_branch.rfind("draft/", 0) != 0) {
        final_branch = "draft/" + final_branch;
    }

    std::map<FullCellKey, RawCellState> overlay;
    for (size_t i = 0; i < patches.size(); ++i) {
        const auto& p = patches[i];
        if (!is_sheet_allowed(tok, p.sheet)) {
            resp.ok = false;
            resp.error = "Atomic rollback at patch[" + std::to_string(i) + "]: sheet '" + p.sheet + "' not in token scope";
            audit_.append("agent:" + tok.session_id, "propose_batch_patch", final_branch, resp.error, false, ActorKind::AI, tid, rationale);
            return resp;
        }
        if (trim_sv(p.raw_input).empty() && !tok.allow_delete) {
            resp.ok = false;
            resp.error = "Atomic rollback at patch[" + std::to_string(i) + "]: cell deletion forbidden by capability token";
            audit_.append("agent:" + tok.session_id, "propose_batch_patch", final_branch, resp.error, false, ActorKind::AI, tid, rationale);
            return resp;
        }
        auto input = trim_sv(p.raw_input);
        if (input.starts_with("=")) {
            auto formula = wb_.compile_formula(input, p.sheet);
            auto allowed = [&](const std::string& name, uint32_t first, uint32_t last) {
                const auto& sheet = name.empty() ? p.sheet : name;
                if (!is_sheet_allowed(tok,sheet)) return false;
                const auto* sh = wb_.get_sheet(sheet);
                for (uint32_t c=first; sh && c<sh->columns.size() && c<=last; ++c)
                    if (sh->columns[c].schema.encrypted) return false;
                return true;
            };
            bool permitted = true;
            for (const auto& ref:formula->cell_refs) permitted &= allowed(ref.sheet,ref.coord.col,ref.coord.col);
            for (const auto& ref:formula->range_refs) permitted &= allowed(ref.sheet,ref.start.col,ref.end.col);
            if (!tok.allow_wasm)
                for (const auto& op:formula->code) if (op.op==Opcode::CallWasm) permitted=false;
            if (!permitted) {
                resp.ok=false; resp.error="Formula uses a restricted dependency or capability";
                audit_.append("agent:"+tok.session_id,"propose_batch_patch",final_branch,resp.error,false, ActorKind::AI, tid, rationale);
                return resp;
            }
        }
        RawCellState st;
        auto [valid, err] = wb_.validate_patch_for_staging(p.sheet, p.coord, p.raw_input, st);
        if (!valid) {
            resp.ok = false;
            resp.error = "Atomic rollback at patch[" + std::to_string(i) + "] (" + p.sheet + "!" + p.coord.to_a1() + "): " + err;
            audit_.append("agent:" + tok.session_id, "propose_batch_patch", final_branch, resp.error, false, ActorKind::AI, tid, rationale);
            return resp;
        }
        const Sheet* sh = wb_.get_sheet(p.sheet);
        overlay[FullCellKey{sh ? sh->name : p.sheet, p.coord}] = std::move(st);
    }

    // Check if proposed branch introduces any formula cycle before accepting staging branch
    std::vector<FullCellKey> changed;
    changed.reserve(overlay.size());
    for (const auto& [k, _] : overlay) changed.push_back(k);
    auto sim = wb_.simulate_overlay_recalc(overlay, changed);
    for (const auto& [k, v] : sim) {
        if (v.is_error() && v.error() == ErrorCode::Cycle) {
            resp.ok = false;
            resp.error = "Atomic rollback: proposed patch introduces circular dependency at " + k.label();
            audit_.append("agent:" + tok.session_id, "propose_batch_patch", final_branch, resp.error, false, ActorKind::AI, tid, rationale);
            return resp;
        }
    }

    std::string b_err;
    if (!wb_.versioning().create_staging_branch(final_branch, "agent:" + tok.session_id, description, std::move(overlay), b_err, tid, rationale)) {
        resp.ok = false;
        resp.error = b_err;
        audit_.append("agent:" + tok.session_id, "propose_batch_patch", final_branch, b_err, false, ActorKind::AI, tid, rationale);
        return resp;
    }

    resp.branch_name = final_branch;
    resp.diff = get_staging_diff(tok, final_branch);
    if (auto_apply_ && !tok.require_staging) {
        resp.applied = wb_.versioning().approve_and_merge(wb_, final_branch, "agent:" + tok.session_id, resp.error, true);
        resp.ok = resp.applied;
        if (!resp.ok) {
            std::string ignored;
            wb_.versioning().reject_branch(final_branch, resp.error, ignored);
        }
        audit_.append("agent:" + tok.session_id, "auto_apply", final_branch,
                      resp.ok ? "Applied under user-selected automatic mode" : resp.error, resp.ok, ActorKind::AI, tid, rationale);
        return resp;
    }
    audit_.append("agent:" + tok.session_id, "propose_batch_patch", final_branch,
                  "Staged " + std::to_string(patches.size()) + " direct changes (" +
                  std::to_string(resp.diff.cascaded_changes.size()) + " cascaded formula impacts)",
                  true, ActorKind::AI, tid, rationale);
    return resp;
}

DiffReport SecurityGatekeeper::get_staging_diff(const CapabilityToken& tok, const std::string& branch_name) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    auto rep = wb_.versioning().diff_branch(wb_, branch_name);
    const std::string tid = tok.effective_token_id();
    // Least privilege: a scoped token must not learn values of sheets outside its scope,
    // neither through the draft's own edits nor through cascaded formula results.
    if (rep.ok) {
        if (!tok.allowed_sheets.empty()) {
            auto outside = [&](const DiffEntry& d) { return !is_sheet_allowed(tok, d.sheet); };
            const size_t before = rep.direct_changes.size() + rep.cascaded_changes.size();
            rep.direct_changes.erase(std::remove_if(rep.direct_changes.begin(), rep.direct_changes.end(), outside), rep.direct_changes.end());
            rep.cascaded_changes.erase(std::remove_if(rep.cascaded_changes.begin(), rep.cascaded_changes.end(), outside), rep.cascaded_changes.end());
            if (rep.direct_changes.size() + rep.cascaded_changes.size() != before) {
                audit_.append("agent:" + tok.session_id, "get_staging_diff", branch_name, "Redacted out-of-scope diff entries", true, ActorKind::AI, tid);
            }
        }
        auto mask_enc = [&](std::vector<DiffEntry>& list) {
            for (auto& d : list) {
                const Sheet* sh = wb_.get_sheet(d.sheet);
                if (sh && d.coord.col < sh->columns.size() && sh->columns[d.coord.col].schema.encrypted) {
                    d.before.raw_input = "<ENCRYPTED>";
                    d.before.value = CellValue::from_string("****");
                    d.after.raw_input = "<ENCRYPTED>";
                    d.after.value = CellValue::from_string("****");
                    d.delta_display.reset();
                    d.delta_numeric.reset();
                }
            }
        };
        mask_enc(rep.direct_changes);
        mask_enc(rep.cascaded_changes);
    }
    audit_.append("agent:" + tok.session_id, "get_staging_diff", branch_name, rep.ok ? "Computed diff" : rep.error, rep.ok, ActorKind::AI, tid);
    return rep;
}

bool SecurityGatekeeper::approve_staging_branch(const std::string& human_reviewer, const std::string& branch_name, std::string& out_error) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    std::string tid;
    if (const auto* br = wb_.versioning().find_branch(branch_name)) tid = br->capability_token_id;
    bool ok = wb_.versioning().approve_and_merge(wb_, branch_name, human_reviewer, out_error);
    audit_.append("human:" + human_reviewer, "approve_staging_branch", branch_name,
                  ok ? "Approved and merged into main" : ("Merge failed: " + out_error), ok, ActorKind::User, tid);
    return ok;
}

bool SecurityGatekeeper::approve_staging_partial(
    const std::string& human_reviewer,
    const std::string& branch_name,
    const std::vector<FullCellKey>& selected_keys,
    std::string& out_error,
    bool reject_remaining) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    std::string tid;
    if (const auto* br = wb_.versioning().find_branch(branch_name)) tid = br->capability_token_id;
    bool ok = wb_.versioning().approve_partial(wb_, branch_name, selected_keys, human_reviewer, out_error, reject_remaining);
    audit_.append("human:" + human_reviewer, "approve_staging_partial", branch_name,
                  ok ? ("Partially approved " + std::to_string(selected_keys.size()) + " cell(s)" +
                        (reject_remaining ? " (remaining rejected)" : " (remaining pending)"))
                     : ("Partial merge failed: " + out_error),
                  ok, ActorKind::User, tid);
    return ok;
}

bool SecurityGatekeeper::reject_staging_partial(
    const std::string& human_reviewer,
    const std::string& branch_name,
    const std::vector<FullCellKey>& rejected_keys,
    const std::string& reason,
    std::string& out_error) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    std::string tid;
    if (const auto* br = wb_.versioning().find_branch(branch_name)) tid = br->capability_token_id;
    bool ok = wb_.versioning().reject_partial(branch_name, rejected_keys, reason, out_error);
    audit_.append("human:" + human_reviewer, "reject_staging_partial", branch_name,
                  ok ? ("Rejected " + std::to_string(rejected_keys.size()) + " cell(s): " + reason) : out_error,
                  ok, ActorKind::User, tid, reason);
    return ok;
}

bool SecurityGatekeeper::reject_staging_branch(const std::string& human_reviewer, const std::string& branch_name, const std::string& reason, std::string& out_error) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    std::string tid;
    if (const auto* br = wb_.versioning().find_branch(branch_name)) tid = br->capability_token_id;
    bool ok = wb_.versioning().reject_branch(branch_name, reason, out_error);
    audit_.append("human:" + human_reviewer, "reject_staging_branch", branch_name,
                  ok ? ("Rejected staging branch: " + reason) : out_error, ok, ActorKind::User, tid, reason);
    return ok;
}

WasmResult SecurityGatekeeper::run_wasm_udf(
    const CapabilityToken& tok,
    const std::string& module_name,
    const std::string& func_name,
    const std::vector<double>& args) {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    if (!tok.allow_wasm) {
        WasmResult r;
        r.ok = false;
        r.error = "Capability token forbids executing WASM UDFs";
        audit_.append("agent:" + tok.session_id, "run_wasm_udf", "main", r.error, false, ActorKind::AI, tok.effective_token_id());
        return r;
    }
    WasmResult r = wasm_.call(module_name, func_name, args);
    audit_.append("agent:" + tok.session_id, "run_wasm_udf", "main",
                  module_name + "::" + func_name + (r.ok ? " OK" : (" TRAP: " + r.error)), r.ok, ActorKind::AI, tok.effective_token_id());
    return r;
}

std::vector<StagingBranch> SecurityGatekeeper::list_pending_branches() const {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    return wb_.versioning().list_branches(true);
}

std::vector<AuditEntry> SecurityGatekeeper::audit_entries() const {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    return audit_.entries();
}

bool SecurityGatekeeper::verify_audit_integrity() const {
    std::lock_guard<std::recursive_mutex> lk(mu_);
    return audit_.verify_integrity();
}

} // namespace aegis::security
