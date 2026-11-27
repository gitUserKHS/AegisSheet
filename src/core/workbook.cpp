#include "core/workbook.hpp"

#include <algorithm>
#include <cmath>
#include <limits>

namespace aegis {

int Sheet::find_column_index(std::string_view col_name) const noexcept {
    std::string target = ascii_upper(col_name);
    for (size_t i = 0; i < columns.size(); ++i) {
        if (ascii_upper(columns[i].schema.name) == target) {
            return static_cast<int>(i);
        }
    }
    return -1;
}

Workbook::Workbook() : pool_(std::make_unique<ThreadPool>(0)) {}

bool Workbook::create_sheet(std::string name, std::vector<ColumnSchema> cols) {
    if (name.empty() || get_sheet(name) != nullptr) return false;
    Sheet s;
    s.name = std::move(name);
    for (auto& cs : cols) {
        s.columns.emplace_back(std::move(cs));
    }
    sheets_.push_back(std::move(s));
    return true;
}

void Workbook::create_or_replace_sheet(std::string name, std::vector<ColumnSchema> cols) {
    for (auto& s : sheets_) {
        if (ascii_upper(s.name) == ascii_upper(name)) {
            // Remove existing DAG formulas for this sheet
            for (uint32_t c = 0; c < s.columns.size(); ++c) {
                for (uint64_t r : s.columns[c].occupied_rows()) {
                    if (s.columns[c].has_formula(r)) {
                        dag_.remove_formula(FullCellKey{s.name, CellCoord{r, c}});
                    }
                }
            }
            s.columns.clear();
            for (auto& cs : cols) s.columns.emplace_back(std::move(cs));
            s.max_row = 0;
            return;
        }
    }
    create_sheet(std::move(name), std::move(cols));
}

Sheet* Workbook::get_sheet(std::string_view name) noexcept {
    std::string target = ascii_upper(name);
    for (auto& s : sheets_) {
        if (ascii_upper(s.name) == target) return &s;
    }
    return nullptr;
}

const Sheet* Workbook::get_sheet(std::string_view name) const noexcept {
    std::string target = ascii_upper(name);
    for (const auto& s : sheets_) {
        if (ascii_upper(s.name) == target) return &s;
    }
    return nullptr;
}

std::vector<std::string> Workbook::sheet_names() const {
    std::vector<std::string> names;
    names.reserve(sheets_.size());
    for (const auto& s : sheets_) names.push_back(s.name);
    return names;
}

bool Workbook::is_key_unlocked(std::string_view key_id) const {
    return crypto_hooks_.is_key_unlocked && crypto_hooks_.is_key_unlocked(key_id);
}

RawCellState Workbook::capture_raw_state(std::string_view sheet_name, CellCoord coord) const {
    RawCellState st;
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh || coord.col >= sh->columns.size()) return st;
    const Column& col = sh->columns[coord.col];

    if (col.schema.encrypted) {
        const EncryptedCellBlob* blob = col.get_encrypted_blob(coord.row);
        if (blob != nullptr) {
            st.exists = true;
            if (is_key_unlocked(col.schema.key_id) && crypto_hooks_.decrypt_cell) {
                auto plain = crypto_hooks_.decrypt_cell(col.schema.key_id, sh->name, col.schema.name, coord.row, *blob);
                if (plain.has_value()) {
                    st.raw_input = *plain;
                    auto pr = parse_strict_value(*plain, col.schema.type, col.schema.unit);
                    st.value = pr.ok ? pr.value : CellValue::from_string(*plain);
                    return st;
                }
            }
            st.raw_input = "****";
            st.value = CellValue::from_string("****");
        }
        return st;
    }

    if (auto f = col.get_formula(coord.row); f.has_value()) {
        st.exists = true;
        st.is_formula = true;
        st.raw_input = *f;
        st.value = col.get_value(coord.row);
        return st;
    }

    CellValue v = col.get_value(coord.row);
    if (!v.is_empty()) {
        st.exists = true;
        st.is_formula = false;
        st.value = v;
        st.raw_input = v.to_display_string(true);
    }
    return st;
}

CellValue Workbook::get_cell_value(std::string_view sheet_name, CellCoord coord, bool for_agent) const {
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh || coord.col >= sh->columns.size()) return CellValue::empty();
    const Column& col = sh->columns[coord.col];

    if (col.schema.encrypted) {
        const EncryptedCellBlob* blob = col.get_encrypted_blob(coord.row);
        if (for_agent) {
            if (blob != nullptr || !col.get_value(coord.row).is_empty()) {
                return CellValue::from_string("<REDACTED:ENCRYPTED>");
            }
            return CellValue::empty();
        }
        if (blob != nullptr) {
            if (crypto_hooks_.is_key_unlocked && crypto_hooks_.is_key_unlocked(col.schema.key_id) &&
                crypto_hooks_.decrypt_cell) {
                auto plain = crypto_hooks_.decrypt_cell(col.schema.key_id, sh->name, col.schema.name, coord.row, *blob);
                if (plain.has_value()) {
                    auto pr = parse_strict_value(*plain, col.schema.type, col.schema.unit);
                    if (pr.ok) return pr.value;
                    return CellValue::from_string(*plain);
                }
            }
            return CellValue::from_string("****");
        }
    }

    return col.get_value(coord.row);
}

std::string Workbook::get_display_value(std::string_view sheet_name, CellCoord coord, bool for_agent) const {
    CellValue v = get_cell_value(sheet_name, coord, for_agent);
    return v.to_display_string(true);
}

EvalContext Workbook::make_eval_context(
    const std::string& current_sheet,
    const std::map<FullCellKey, RawCellState>* overlay,
    const std::map<FullCellKey, CellValue>* overlay_computed) const {
    EvalContext ctx;
    ctx.current_sheet = current_sheet;

    ctx.resolve_cell = [this, overlay, overlay_computed](std::string_view sheet, CellCoord coord) -> CellValue {
        const Sheet* sh = get_sheet(sheet);
        if (!sh || coord.col >= sh->columns.size()) {
            return CellValue::from_error(ErrorCode::Ref);
        }
        if (sh->columns[coord.col].schema.encrypted) {
            return CellValue::from_error(ErrorCode::SecurityBlocked);
        }
        FullCellKey key{sh->name, coord};
        if (overlay_computed) {
            if (auto it = overlay_computed->find(key); it != overlay_computed->end()) {
                return it->second;
            }
        }
        if (overlay) {
            if (auto it = overlay->find(key); it != overlay->end()) {
                return it->second.value;
            }
        }
        return sh->columns[coord.col].get_value(coord.row);
    };

    ctx.agg_range = [this, overlay](std::string_view sheet, uint32_t col_idx, uint64_t r0, uint64_t r1, AggOp op) -> RangeAggResult {
        const Sheet* sh = get_sheet(sheet);
        if (!sh || col_idx >= sh->columns.size()) {
            RangeAggResult err;
            err.error = ErrorCode::Ref;
            return err;
        }
        const Column& col = sh->columns[col_idx];
        RangeAggResult res = col.aggregate_range(r0, r1, true);
        if (res.error != ErrorCode::None || !overlay || overlay->empty()) {
            return res;
        }

        // Apply staging overlay delta on top of AVX2 column aggregate
        bool any_hit = false;
        for (const auto& [k, new_state] : *overlay) {
            if (ascii_upper(k.sheet) != ascii_upper(sh->name) || k.coord.col != col_idx) continue;
            if (k.coord.row < r0 || k.coord.row > r1) continue;
            any_hit = true;
            if (op == AggOp::Min || op == AggOp::Max) continue;

            CellValue old_val = col.get_value(k.coord.row);
            if (!old_val.is_empty() && old_val.is_numeric()) {
                if (res.used_decimal && old_val.as_decimal()) res.dec_sum = res.dec_sum - *old_val.as_decimal();
                res.sum -= old_val.as_double().value_or(0.0);
                if (res.count > 0) --res.count;
            }
            if (new_state.exists && !new_state.value.is_empty() && new_state.value.is_numeric()) {
                if (res.used_decimal && new_state.value.as_decimal()) res.dec_sum = res.dec_sum + *new_state.value.as_decimal();
                res.sum += new_state.value.as_double().value_or(0.0);
                ++res.count;
            }
        }

        if (any_hit && (op == AggOp::Min || op == AggOp::Max)) {
            // Recompute exact min/max across overlay-touched rows safely
            uint64_t span = r1 - r0 + 1;
            if (span <= 100'000) {
                double mn = std::numeric_limits<double>::infinity();
                double mx = -std::numeric_limits<double>::infinity();
                uint64_t cnt = 0;
                for (uint64_t r = r0; r <= r1; ++r) {
                    FullCellKey fk{sh->name, CellCoord{r, col_idx}};
                    CellValue v = overlay->count(fk) ? overlay->at(fk).value : col.get_value(r);
                    if (auto dv = v.as_double()) {
                        mn = std::min(mn, *dv);
                        mx = std::max(mx, *dv);
                        ++cnt;
                    }
                }
                res.count = cnt;
                res.min_val = (cnt > 0) ? mn : 0.0;
                res.max_val = (cnt > 0) ? mx : 0.0;
            } else {
                for (const auto& [k, new_state] : *overlay) {
                    if (ascii_upper(k.sheet) == ascii_upper(sh->name) && k.coord.col == col_idx &&
                        k.coord.row >= r0 && k.coord.row <= r1 && new_state.value.as_double()) {
                        double v = *new_state.value.as_double();
                        res.min_val = std::min(res.min_val, v);
                        res.max_val = std::max(res.max_val, v);
                    }
                }
            }
        }
        return res;
    };

    ctx.call_wasm = [this](std::string_view mod, std::string_view fn, const std::vector<double>& args) -> CellValue {
        if (!wasm_hook_) return CellValue::from_error(ErrorCode::SecurityBlocked);
        return wasm_hook_(mod, fn, args);
    };

    return ctx;
}

EditResult Workbook::set_cell(
    const std::string& sheet_name,
    CellCoord coord,
    std::string_view raw_input,
    const std::string& author,
    const std::string& actor_type,
    const std::string& message,
    bool record_commit) {
    EditResult res;
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        res.ok = false;
        res.value = CellValue::from_error(ErrorCode::Ref);
        res.error = "Sheet not found: " + sheet_name;
        return res;
    }

    if (coord.col >= sh->columns.size()) {
        if (coord.col >= 1024) {
            res.ok = false;
            res.value = CellValue::from_error(ErrorCode::Ref);
            res.error = "Column index exceeds limit";
            return res;
        }
        while (sh->columns.size() <= coord.col) {
            uint32_t idx = static_cast<uint32_t>(sh->columns.size());
            std::string col_label = CellCoord{0, idx}.to_a1();
            col_label.pop_back(); // strip '1'
            sh->columns.emplace_back(ColumnSchema{col_label, StrongType::Any, Unit{}, false, ""});
        }
    }

    Column& col = sh->columns[coord.col];
    if (col.schema.encrypted && (!is_key_unlocked(col.schema.key_id) || !crypto_hooks_.encrypt_cell)) {
        res.ok = false;
        res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
        res.error = "Column '" + col.schema.name + "' is encrypted and locked";
        return res;
    }

    RawCellState before = capture_raw_state(sh->name, coord);
    std::string_view trimmed = trim_sv(raw_input);
    FullCellKey fkey{sh->name, coord};

    if (col.schema.encrypted) {
        if (!trimmed.empty() && trimmed.front() == '=') {
            res.ok = false;
            res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
            res.error = "Formulas are not allowed inside encrypted columns";
            return res;
        }
        if (trimmed.empty()) {
            dag_.remove_formula(fkey);
            col.clear_cell(coord.row);
            res.value = CellValue::empty();
        } else {
            auto pr = parse_strict_value(raw_input, col.schema.type, col.schema.unit);
            if (!pr.ok) {
                res.ok = false;
                res.value = pr.value;
                res.error = pr.error_message;
                return res;
            }
            std::string plain_raw = pr.value.to_raw_string();
            auto blob = crypto_hooks_.encrypt_cell(col.schema.key_id, sh->name, col.schema.name, coord.row, plain_raw);
            if (!blob) {
                res.ok = false;
                res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
                res.error = "Failed to AES-256-GCM encrypt cell";
                return res;
            }
            dag_.remove_formula(fkey);
            col.set_encrypted_blob(coord.row, std::move(*blob));
            sh->max_row = std::max(sh->max_row, coord.row + 1);
            res.value = pr.value;
        }
    } else if (!trimmed.empty() && trimmed.front() == '=') {
        auto compiled = FormulaCompiler::compile(trimmed);
        if (!compiled->compile_ok) {
            res.ok = false;
            res.value = CellValue::from_error(ErrorCode::ValueError);
            res.error = "Formula compile error: " + compiled->error_msg;
            return res;
        }

        col.set_formula(coord.row, std::string(trimmed), compiled);
        sh->max_row = std::max(sh->max_row, coord.row + 1);

        std::vector<FullCellKey> pts;
        for (const auto& pr : compiled->cell_refs) {
            pts.push_back(FullCellKey{pr.sheet.empty() ? sh->name : pr.sheet, pr.coord});
        }
        std::vector<RangeSub> rngs;
        for (const auto& rr : compiled->range_refs) {
            std::string target_sh = rr.sheet.empty() ? sh->name : rr.sheet;
            for (uint32_t c = rr.start.col; c <= rr.end.col; ++c) {
                rngs.push_back(RangeSub{target_sh, c, rr.start.row, rr.end.row});
            }
        }
        dag_.set_formula_deps(fkey, std::move(pts), std::move(rngs));

        dag_.recalculate_parallel(
            {fkey},
            [&](const FullCellKey& node) -> CellValue {
                const Sheet* nsh = get_sheet(node.sheet);
                if (!nsh || node.coord.col >= nsh->columns.size()) return CellValue::from_error(ErrorCode::Ref);
                auto cf = nsh->columns[node.coord.col].get_compiled_formula(node.coord.row);
                if (!cf) return nsh->columns[node.coord.col].get_value(node.coord.row);
                return FormulaVM::evaluate(*cf, make_eval_context(nsh->name));
            },
            [&](const FullCellKey& node, const CellValue& val) {
                if (Sheet* nsh = get_sheet(node.sheet); nsh && node.coord.col < nsh->columns.size()) {
                    nsh->columns[node.coord.col].set_computed_value(node.coord.row, val);
                }
            },
            pool());

        res.value = col.get_value(coord.row);
    } else {
        auto pr = parse_strict_value(raw_input, col.schema.type, col.schema.unit);
        if (!pr.ok) {
            res.ok = false;
            res.value = pr.value;
            res.error = pr.error_message;
            return res;
        }
        dag_.remove_formula(fkey);
        col.set_value(coord.row, pr.value);
        if (!pr.value.is_empty()) {
            sh->max_row = std::max(sh->max_row, coord.row + 1);
        }

        dag_.recalculate_parallel(
            {fkey},
            [&](const FullCellKey& node) -> CellValue {
                const Sheet* nsh = get_sheet(node.sheet);
                if (!nsh || node.coord.col >= nsh->columns.size()) return CellValue::from_error(ErrorCode::Ref);
                auto cf = nsh->columns[node.coord.col].get_compiled_formula(node.coord.row);
                if (!cf) return nsh->columns[node.coord.col].get_value(node.coord.row);
                return FormulaVM::evaluate(*cf, make_eval_context(nsh->name));
            },
            [&](const FullCellKey& node, const CellValue& val) {
                if (Sheet* nsh = get_sheet(node.sheet); nsh && node.coord.col < nsh->columns.size()) {
                    nsh->columns[node.coord.col].set_computed_value(node.coord.row, val);
                }
            },
            pool());

        res.value = pr.value;
    }

    if (record_commit) {
        RawCellState after = capture_raw_state(sh->name, coord);
        undo_stack_.push_back({CellChange{sh->name, coord, before, after}});
        redo_stack_.clear();

        // Never persist plaintext of encrypted columns inside Git commit history
        RawCellState commit_before = before;
        RawCellState commit_after = after;
        std::string msg = message;
        if (col.schema.encrypted) {
            if (commit_before.exists) {
                commit_before.raw_input = "<ENCRYPTED>";
                commit_before.value = CellValue::from_string("<ENCRYPTED>");
            }
            if (commit_after.exists) {
                commit_after.raw_input = "<ENCRYPTED>";
                commit_after.value = CellValue::from_string("<ENCRYPTED>");
            }
            if (msg.empty()) {
                msg = "Set encrypted " + sh->name + "!" + coord.to_a1();
            }
        } else if (msg.empty()) {
            msg = "Set " + sh->name + "!" + coord.to_a1() + " = " + std::string(raw_input);
        }
        res.commit_id = vc_.record_commit(
            "main",
            author,
            actor_type,
            std::move(msg),
            {CellChange{sh->name, coord, std::move(commit_before), std::move(commit_after)}});
    }
    return res;
}

std::pair<bool, std::string> Workbook::validate_patch_for_staging(
    const std::string& sheet_name,
    CellCoord coord,
    std::string_view raw_input,
    RawCellState& out_state) const {
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh) return {false, "Sheet not found: " + sheet_name};
    if (coord.col >= sh->columns.size()) {
        return {false, "Column out of bounds for schema of '" + sh->name + "'"};
    }
    const Column& col = sh->columns[coord.col];
    if (col.schema.encrypted) {
        return {false, "Security policy forbids AI patch to encrypted column '" + col.schema.name + "'"};
    }

    std::string_view trimmed = trim_sv(raw_input);
    out_state = RawCellState{};
    if (trimmed.empty()) {
        out_state.exists = false;
        return {true, ""};
    }

    if (trimmed.front() == '=') {
        auto compiled = FormulaCompiler::compile(trimmed);
        if (!compiled->compile_ok) {
            return {false, "Formula compile error: " + compiled->error_msg};
        }
        out_state.exists = true;
        out_state.is_formula = true;
        out_state.raw_input = std::string(trimmed);
        out_state.value = FormulaVM::evaluate(*compiled, make_eval_context(sh->name));
        return {true, ""};
    }

    auto pr = parse_strict_value(raw_input, col.schema.type, col.schema.unit);
    if (!pr.ok) {
        return {false, pr.error_message};
    }
    out_state.exists = true;
    out_state.is_formula = false;
    out_state.raw_input = std::string(raw_input);
    out_state.value = pr.value;
    return {true, ""};
}

bool Workbook::bulk_load_doubles(
    const std::string& sheet_name,
    uint32_t col,
    uint64_t start_row,
    std::span<const double> values) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh || col >= sh->columns.size()) return false;
    sh->columns[col].bulk_load_doubles(start_row, values);
    sh->max_row = std::max(sh->max_row, start_row + values.size());
    return true;
}

bool Workbook::bulk_load_ints(
    const std::string& sheet_name,
    uint32_t col,
    uint64_t start_row,
    std::span<const int64_t> values) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh || col >= sh->columns.size()) return false;
    sh->columns[col].bulk_load_ints(start_row, values);
    sh->max_row = std::max(sh->max_row, start_row + values.size());
    return true;
}

DebugEvalResult Workbook::debug_formula_cell(std::string_view sheet_name, CellCoord coord) const {
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh || coord.col >= sh->columns.size()) {
        return {CellValue::from_error(ErrorCode::Ref), {}};
    }
    auto cf = sh->columns[coord.col].get_compiled_formula(coord.row);
    if (!cf) {
        return {get_cell_value(sh->name, coord, false), {}};
    }
    return FormulaVM::evaluate_with_trace(*cf, make_eval_context(sh->name));
}

DagInspection Workbook::inspect_dag(std::string_view sheet_name, CellCoord coord, int max_depth) const {
    const Sheet* sh = get_sheet(sheet_name);
    std::string canonical = sh ? sh->name : std::string(sheet_name);
    return dag_.inspect_node(FullCellKey{canonical, coord}, max_depth);
}

std::map<FullCellKey, CellValue> Workbook::simulate_overlay_recalc(
    const std::map<FullCellKey, RawCellState>& overlay,
    const std::vector<FullCellKey>& changed_keys) const {
    std::map<FullCellKey, CellValue> overlay_computed;
    DependencyGraph temp_dag = dag_;

    for (const auto& [k, st] : overlay) {
        if (st.is_formula) {
            auto cf = FormulaCompiler::compile(st.raw_input);
            if (cf->compile_ok) {
                std::vector<FullCellKey> pts;
                for (const auto& pr : cf->cell_refs) {
                    pts.push_back(FullCellKey{pr.sheet.empty() ? k.sheet : pr.sheet, pr.coord});
                }
                std::vector<RangeSub> rngs;
                for (const auto& rr : cf->range_refs) {
                    std::string ts = rr.sheet.empty() ? k.sheet : rr.sheet;
                    for (uint32_t c = rr.start.col; c <= rr.end.col; ++c) {
                        rngs.push_back(RangeSub{ts, c, rr.start.row, rr.end.row});
                    }
                }
                temp_dag.set_formula_deps(k, std::move(pts), std::move(rngs));
            }
        } else {
            temp_dag.remove_formula(k);
        }
    }

    RecalcPlan plan = temp_dag.collect_dirty_and_plan(changed_keys);
    for (const auto& level : plan.levels) {
        for (const auto& node : level) {
            std::shared_ptr<const CompiledFormula> cf;
            if (auto oit = overlay.find(node); oit != overlay.end() && oit->second.is_formula) {
                cf = FormulaCompiler::compile(oit->second.raw_input);
            } else if (const Sheet* nsh = get_sheet(node.sheet); nsh && node.coord.col < nsh->columns.size()) {
                cf = nsh->columns[node.coord.col].get_compiled_formula(node.coord.row);
            }
            if (cf) {
                overlay_computed[node] = FormulaVM::evaluate(
                    *cf, make_eval_context(node.sheet, &overlay, &overlay_computed));
            }
        }
    }
    for (const auto& cn : plan.cycle_nodes) {
        overlay_computed[cn] = CellValue::from_error(ErrorCode::Cycle);
    }
    return overlay_computed;
}

bool Workbook::rename_sheet(const std::string& old_name, const std::string& new_name, std::string& out_error) {
    std::string_view trimmed = trim_sv(new_name);
    if (trimmed.empty()) {
        out_error = "Sheet name cannot be empty";
        return false;
    }
    Sheet* target = get_sheet(old_name);
    if (!target) {
        out_error = "Sheet not found: " + old_name;
        return false;
    }
    if (const Sheet* existing = get_sheet(trimmed); existing && existing != target) {
        out_error = "Sheet already exists: " + std::string(trimmed);
        return false;
    }
    std::string old_exact = target->name;
    std::string new_exact(trimmed);
    target->name = new_exact;

    for (auto& tx : undo_stack_) {
        for (auto& ch : tx) {
            if (ch.sheet == old_exact) ch.sheet = new_exact;
        }
    }
    for (auto& tx : redo_stack_) {
        for (auto& ch : tx) {
            if (ch.sheet == old_exact) ch.sheet = new_exact;
        }
    }
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::delete_sheet(const std::string& name, std::string& out_error) {
    if (sheets_.size() <= 1) {
        out_error = "Cannot delete the last remaining sheet";
        return false;
    }
    std::string up = ascii_upper(name);
    for (size_t i = 0; i < sheets_.size(); ++i) {
        if (ascii_upper(sheets_[i].name) == up) {
            sheets_.erase(sheets_.begin() + static_cast<ptrdiff_t>(i));
            clear_undo_history();
            rebuild_dag_and_recalc_all();
            return true;
        }
    }
    out_error = "Sheet not found: " + name;
    return false;
}

bool Workbook::add_column(const std::string& sheet_name, ColumnSchema schema, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    if (trim_sv(schema.name).empty()) {
        uint32_t idx = static_cast<uint32_t>(sh->columns.size());
        std::string lbl = CellCoord{0, idx}.to_a1();
        lbl.pop_back();
        schema.name = lbl;
    }
    sh->columns.emplace_back(std::move(schema));
    return true;
}

bool Workbook::update_column_schema(
    const std::string& sheet_name,
    uint32_t col_idx,
    const ColumnSchema& new_schema,
    std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh || col_idx >= sh->columns.size()) {
        out_error = "Invalid sheet or column index";
        return false;
    }
    Column& old_col = sh->columns[col_idx];
    if (old_col.schema.encrypted && !is_key_unlocked(old_col.schema.key_id)) {
        out_error = "Unlock encrypted column before modifying its schema";
        return false;
    }

    auto rows = old_col.occupied_rows();
    if (rows.size() > 250'000) {
        out_error = "Schema conversion guarded for >250,000 occupied cells";
        return false;
    }

    std::vector<std::pair<uint64_t, CellValue>> converted;
    converted.reserve(rows.size());
    for (uint64_t r : rows) {
        if (old_col.has_formula(r) || old_col.get_encrypted_blob(r) != nullptr) continue;
        CellValue cur = old_col.get_raw_non_formula_value(r);
        if (cur.is_empty()) continue;
        std::string raw = cur.to_display_string(true);
        auto pr = parse_strict_value(raw, new_schema.type, new_schema.unit);
        if (!pr.ok) {
            out_error = "Cell " + CellCoord{r, col_idx}.to_a1() + " ('" + raw + "') incompatible: " + pr.error_message;
            return false;
        }
        converted.emplace_back(r, pr.value);
    }

    Column fresh(new_schema);
    for (const auto& [r, val] : converted) {
        fresh.set_value(r, val);
    }
    for (const auto& [r, fstr] : old_col.formulas_map()) {
        fresh.set_formula(r, fstr, old_col.get_compiled_formula(r));
    }
    for (const auto& [r, blob] : old_col.encrypted_blobs_map()) {
        fresh.set_encrypted_blob(r, blob);
    }

    sh->columns[col_idx] = std::move(fresh);
    clear_undo_history();
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::insert_row(const std::string& sheet_name, uint64_t at_row, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    for (auto& col : sh->columns) {
        if (col.occupied_rows().size() > 250'000) {
            out_error = "Row insertion blocked on sheet with >250,000 occupied cells";
            return false;
        }
    }
    for (auto& col : sh->columns) {
        if (!col.insert_row(at_row, out_error)) return false;
    }
    sh->max_row = 0;
    for (const auto& col : sh->columns) {
        if (!col.occupied_rows().empty()) {
            sh->max_row = std::max(sh->max_row, col.max_row_index() + 1);
        }
    }
    clear_undo_history();
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::delete_row(const std::string& sheet_name, uint64_t at_row, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    for (auto& col : sh->columns) {
        if (col.occupied_rows().size() > 250'000) {
            out_error = "Row deletion blocked on sheet with >250,000 occupied cells";
            return false;
        }
    }
    for (auto& col : sh->columns) {
        if (!col.delete_row(at_row, out_error)) return false;
    }
    sh->max_row = 0;
    for (const auto& col : sh->columns) {
        if (!col.occupied_rows().empty()) {
            sh->max_row = std::max(sh->max_row, col.max_row_index() + 1);
        }
    }
    clear_undo_history();
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::sort_sheet_by_column(const std::string& sheet_name, uint32_t col_idx, bool ascending, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh || col_idx >= sh->columns.size()) {
        out_error = "Invalid sheet or column index";
        return false;
    }
    if (sh->max_row > 100'000) {
        out_error = "Interactive sort guarded for >100k rows (use SQL ORDER BY)";
        return false;
    }
    if (sh->columns[col_idx].schema.encrypted && !is_key_unlocked(sh->columns[col_idx].schema.key_id)) {
        out_error = "Cannot sort by a locked encrypted column";
        return false;
    }
    if (sh->max_row == 0) return true;

    struct RowPack {
        uint64_t orig_row = 0;
        CellValue key_val{};
        std::vector<RawCellState> raw_cells;
        std::vector<std::optional<EncryptedCellBlob>> blobs;
    };

    std::vector<RowPack> rows;
    rows.reserve(static_cast<size_t>(sh->max_row));
    const uint32_t ncols = static_cast<uint32_t>(sh->columns.size());

    for (uint64_t r = 0; r < sh->max_row; ++r) {
        RowPack rp;
        rp.orig_row = r;
        rp.raw_cells.resize(ncols);
        rp.blobs.resize(ncols);
        bool any_used = false;
        for (uint32_t c = 0; c < ncols; ++c) {
            const auto& col = sh->columns[c];
            if (col.schema.encrypted) {
                if (const auto* b = col.get_encrypted_blob(r)) {
                    rp.blobs[c] = *b;
                    any_used = true;
                }
            } else {
                rp.raw_cells[c] = capture_raw_state(sh->name, {r, c});
                if (rp.raw_cells[c].exists) any_used = true;
            }
        }
        if (any_used) {
            rp.key_val = get_cell_value(sh->name, {r, col_idx}, false);
            rows.push_back(std::move(rp));
        }
    }

    std::stable_sort(rows.begin(), rows.end(), [&](const RowPack& a, const RowPack& b) {
        bool ae = a.key_val.is_empty();
        bool be = b.key_val.is_empty();
        if (ae != be) return !ae; // empties always at bottom
        if (ae && be) return false;
        if (a.key_val.is_numeric() && b.key_val.is_numeric()) {
            double da = *a.key_val.as_double();
            double db = *b.key_val.as_double();
            if (std::abs(da - db) > 1e-12) return ascending ? (da < db) : (da > db);
            return false;
        }
        std::string sa = a.key_val.to_raw_string();
        std::string sb = b.key_val.to_raw_string();
        return ascending ? (sa < sb) : (sa > sb);
    });

    for (uint32_t c = 0; c < ncols; ++c) {
        auto occ = sh->columns[c].occupied_rows();
        for (uint64_t r : occ) sh->columns[c].clear_cell(r);
    }

    for (uint64_t new_r = 0; new_r < rows.size(); ++new_r) {
        for (uint32_t c = 0; c < ncols; ++c) {
            Column& col = sh->columns[c];
            if (col.schema.encrypted) {
                if (rows[static_cast<size_t>(new_r)].blobs[c].has_value()) {
                    // Note: AAD binds row index, so re-encrypt if unlocked to preserve exact row AAD
                    if (is_key_unlocked(col.schema.key_id) && crypto_hooks_.decrypt_cell && crypto_hooks_.encrypt_cell) {
                        auto plain = crypto_hooks_.decrypt_cell(
                            col.schema.key_id, sh->name, col.schema.name,
                            rows[static_cast<size_t>(new_r)].orig_row,
                            *rows[static_cast<size_t>(new_r)].blobs[c]);
                        if (plain) {
                            if (auto nb = crypto_hooks_.encrypt_cell(col.schema.key_id, sh->name, col.schema.name, new_r, *plain)) {
                                col.set_encrypted_blob(new_r, std::move(*nb));
                            }
                        }
                    } else {
                        col.set_encrypted_blob(new_r, std::move(*rows[static_cast<size_t>(new_r)].blobs[c]));
                    }
                }
            } else {
                const auto& st = rows[static_cast<size_t>(new_r)].raw_cells[c];
                if (!st.exists) continue;
                if (st.is_formula) {
                    auto cf = FormulaCompiler::compile(st.raw_input);
                    col.set_formula(new_r, st.raw_input, std::move(cf));
                } else {
                    auto pr = parse_strict_value(st.raw_input, col.schema.type, col.schema.unit);
                    col.set_value(new_r, pr.ok ? pr.value : st.value);
                }
            }
        }
    }

    sh->max_row = rows.size();
    clear_undo_history();
    rebuild_dag_and_recalc_all();
    return true;
}

std::vector<CellCoord> Workbook::find_cells(
    std::string_view sheet_name,
    std::string_view query,
    bool case_sensitive,
    size_t max_results) const {
    std::vector<CellCoord> matches;
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh || query.empty()) return matches;

    std::string needle = case_sensitive ? std::string(query) : ascii_lower(query);
    for (uint32_t c = 0; c < sh->columns.size(); ++c) {
        const auto& col = sh->columns[c];
        if (col.schema.encrypted && !is_key_unlocked(col.schema.key_id)) continue;
        for (uint64_t r : col.occupied_rows()) {
            std::string hay = get_display_value(sh->name, {r, c}, false);
            if (!case_sensitive) hay = ascii_lower(hay);
            if (hay.find(needle) != std::string::npos) {
                matches.push_back(CellCoord{r, c});
                if (matches.size() >= max_results) return matches;
            }
        }
    }
    std::sort(matches.begin(), matches.end());
    return matches;
}

EditResult Workbook::set_cells_batch(
    const std::string& sheet_name,
    const std::vector<std::pair<CellCoord, std::string>>& edits,
    const std::string& author,
    const std::string& message) {
    EditResult res;
    if (edits.empty()) return res;
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        res.ok = false;
        res.value = CellValue::from_error(ErrorCode::Ref);
        res.error = "Sheet not found: " + sheet_name;
        return res;
    }

    uint32_t max_col = 0;
    for (const auto& [coord, _] : edits) {
        if (coord.col >= 1024) {
            res.ok = false;
            res.value = CellValue::from_error(ErrorCode::Ref);
            res.error = "Column index exceeds 1024 limit";
            return res;
        }
        max_col = std::max(max_col, coord.col);
    }
    while (sh->columns.size() <= max_col) {
        uint32_t idx = static_cast<uint32_t>(sh->columns.size());
        std::string col_label = CellCoord{0, idx}.to_a1();
        col_label.pop_back();
        sh->columns.emplace_back(ColumnSchema{col_label, StrongType::Any, Unit{}, false, ""});
    }

    // Validate ALL edits atomically first before applying any
    for (size_t i = 0; i < edits.size(); ++i) {
        const auto& [coord, raw] = edits[i];
        const Column& col = sh->columns[coord.col];
        std::string_view trimmed = trim_sv(raw);
        if (col.schema.encrypted) {
            if (!is_key_unlocked(col.schema.key_id) || !crypto_hooks_.encrypt_cell) {
                res.ok = false;
                res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
                res.error = "Encrypted column '" + col.schema.name + "' is locked";
                return res;
            }
            if (!trimmed.empty() && trimmed.front() == '=') {
                res.ok = false;
                res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
                res.error = "Formulas are not allowed in encrypted column";
                return res;
            }
        }
        if (!trimmed.empty() && trimmed.front() == '=') {
            auto cf = FormulaCompiler::compile(trimmed);
            if (!cf->compile_ok) {
                res.ok = false;
                res.value = CellValue::from_error(ErrorCode::ValueError);
                res.error = "Cell " + coord.to_a1() + ": " + cf->error_msg;
                return res;
            }
        } else if (!trimmed.empty()) {
            auto pr = parse_strict_value(raw, col.schema.type, col.schema.unit);
            if (!pr.ok) {
                res.ok = false;
                res.value = pr.value;
                res.error = "Cell " + coord.to_a1() + ": " + pr.error_message;
                return res;
            }
        }
    }

    std::vector<CellChange> undo_changes;
    std::vector<CellChange> commit_changes;
    std::vector<FullCellKey> changed_keys;
    undo_changes.reserve(edits.size());
    commit_changes.reserve(edits.size());
    changed_keys.reserve(edits.size());

    for (const auto& [coord, raw] : edits) {
        RawCellState before = capture_raw_state(sh->name, coord);
        auto er = set_cell(sh->name, coord, raw, author, "human", "", false);
        if (!er.ok) {
            res = er;
            return res;
        }
        RawCellState after = capture_raw_state(sh->name, coord);
        undo_changes.push_back(CellChange{sh->name, coord, before, after});

        const Column& col = sh->columns[coord.col];
        RawCellState cb = before, ca = after;
        if (col.schema.encrypted) {
            if (cb.exists) { cb.raw_input = "<ENCRYPTED>"; cb.value = CellValue::from_string("<ENCRYPTED>"); }
            if (ca.exists) { ca.raw_input = "<ENCRYPTED>"; ca.value = CellValue::from_string("<ENCRYPTED>"); }
        }
        commit_changes.push_back(CellChange{sh->name, coord, std::move(cb), std::move(ca)});
        changed_keys.push_back(FullCellKey{sh->name, coord});
        res.value = er.value;
    }

    undo_stack_.push_back(std::move(undo_changes));
    redo_stack_.clear();
    res.commit_id = vc_.record_commit("main", author, "human", message, std::move(commit_changes));
    return res;
}

bool Workbook::undo(const std::string& author) {
    if (undo_stack_.empty()) return false;
    auto tx = std::move(undo_stack_.back());
    undo_stack_.pop_back();

    std::vector<CellChange> commit_changes;
    for (auto it = tx.rbegin(); it != tx.rend(); ++it) {
        const std::string target_raw = it->before.exists ? it->before.raw_input : "";
        auto er = set_cell(it->sheet, it->coord, target_raw, author, "human_undo", "", false);
        if (!er.ok) {
            undo_stack_.push_back(std::move(tx));
            return false;
        }
        const Sheet* sh = get_sheet(it->sheet);
        bool enc = (sh && it->coord.col < sh->columns.size() && sh->columns[it->coord.col].schema.encrypted);
        RawCellState cb = it->after, ca = it->before;
        if (enc) {
            if (cb.exists) { cb.raw_input = "<ENCRYPTED>"; cb.value = CellValue::from_string("<ENCRYPTED>"); }
            if (ca.exists) { ca.raw_input = "<ENCRYPTED>"; ca.value = CellValue::from_string("<ENCRYPTED>"); }
        }
        commit_changes.push_back(CellChange{it->sheet, it->coord, std::move(cb), std::move(ca)});
    }
    redo_stack_.push_back(std::move(tx));
    vc_.record_commit("main", author, "human_undo", "Undo edit", std::move(commit_changes));
    return true;
}

bool Workbook::redo(const std::string& author) {
    if (redo_stack_.empty()) return false;
    auto tx = std::move(redo_stack_.back());
    redo_stack_.pop_back();

    std::vector<CellChange> commit_changes;
    for (const auto& ch : tx) {
        const std::string target_raw = ch.after.exists ? ch.after.raw_input : "";
        auto er = set_cell(ch.sheet, ch.coord, target_raw, author, "human_redo", "", false);
        if (!er.ok) {
            redo_stack_.push_back(std::move(tx));
            return false;
        }
        const Sheet* sh = get_sheet(ch.sheet);
        bool enc = (sh && ch.coord.col < sh->columns.size() && sh->columns[ch.coord.col].schema.encrypted);
        RawCellState cb = ch.before, ca = ch.after;
        if (enc) {
            if (cb.exists) { cb.raw_input = "<ENCRYPTED>"; cb.value = CellValue::from_string("<ENCRYPTED>"); }
            if (ca.exists) { ca.raw_input = "<ENCRYPTED>"; ca.value = CellValue::from_string("<ENCRYPTED>"); }
        }
        commit_changes.push_back(CellChange{ch.sheet, ch.coord, std::move(cb), std::move(ca)});
    }
    undo_stack_.push_back(std::move(tx));
    vc_.record_commit("main", author, "human_redo", "Redo edit", std::move(commit_changes));
    return true;
}

void Workbook::clear_undo_history() {
    undo_stack_.clear();
    redo_stack_.clear();
}

void Workbook::rebuild_dag_and_recalc_all() {
    dag_.clear();
    std::vector<FullCellKey> all_formula_nodes;
    for (const auto& sh : sheets_) {
        for (uint32_t c = 0; c < sh.columns.size(); ++c) {
            for (const auto& [r, fstr] : sh.columns[c].formulas_map()) {
                auto cf = sh.columns[c].get_compiled_formula(r);
                if (!cf) cf = FormulaCompiler::compile(fstr);
                if (!cf->compile_ok) continue;
                FullCellKey fkey{sh.name, CellCoord{r, c}};
                std::vector<FullCellKey> pts;
                for (const auto& pr : cf->cell_refs) {
                    pts.push_back(FullCellKey{pr.sheet.empty() ? sh.name : pr.sheet, pr.coord});
                }
                std::vector<RangeSub> rngs;
                for (const auto& rr : cf->range_refs) {
                    std::string ts = rr.sheet.empty() ? sh.name : rr.sheet;
                    for (uint32_t rc = rr.start.col; rc <= rr.end.col; ++rc) {
                        rngs.push_back(RangeSub{ts, rc, rr.start.row, rr.end.row});
                    }
                }
                dag_.set_formula_deps(fkey, std::move(pts), std::move(rngs));
                all_formula_nodes.push_back(fkey);
            }
        }
    }
    if (all_formula_nodes.empty()) return;

    dag_.recalculate_parallel(
        all_formula_nodes,
        [&](const FullCellKey& node) -> CellValue {
            const Sheet* nsh = get_sheet(node.sheet);
            if (!nsh || node.coord.col >= nsh->columns.size()) return CellValue::from_error(ErrorCode::Ref);
            auto cf = nsh->columns[node.coord.col].get_compiled_formula(node.coord.row);
            if (!cf) return nsh->columns[node.coord.col].get_value(node.coord.row);
            return FormulaVM::evaluate(*cf, make_eval_context(nsh->name));
        },
        [&](const FullCellKey& node, const CellValue& val) {
            if (Sheet* nsh = get_sheet(node.sheet); nsh && node.coord.col < nsh->columns.size()) {
                nsh->columns[node.coord.col].set_computed_value(node.coord.row, val);
            }
        },
        pool());
}

Workbook create_blank_workbook() {
    Workbook wb;
    std::vector<ColumnSchema> cols;
    cols.reserve(12);
    for (uint32_t c = 0; c < 12; ++c) {
        std::string lbl = CellCoord{0, c}.to_a1();
        lbl.pop_back();
        cols.push_back(ColumnSchema{lbl, StrongType::Any, Unit{}, false, "", 132});
    }
    wb.create_sheet("Sheet1", std::move(cols));
    return wb;
}

Workbook create_demo_workbook() {
    Workbook wb;

    // 1. Sales Sheet: Demonstrates Strong Types, Anti-Mangling, Decimal128, Units, Formulas & DAG
    wb.create_sheet("Sales", {
        ColumnSchema{"OrderCode", StrongType::String, Unit{}, false, ""},
        ColumnSchema{"Region", StrongType::String, Unit{}, false, ""},
        ColumnSchema{"Qty", StrongType::Double, Unit::parse("kg").value(), false, ""},
        ColumnSchema{"UnitPrice", StrongType::Decimal128, Unit::parse("KRW/kg").value(), false, ""},
        ColumnSchema{"Revenue", StrongType::Decimal128, Unit::parse("KRW").value(), false, ""},
        ColumnSchema{"Tax", StrongType::Decimal128, Unit::parse("KRW").value(), false, ""},
        ColumnSchema{"OrderDate", StrongType::IsoDate, Unit{}, false, ""},
    });

    struct SaleRow { const char* code; const char* reg; const char* qty; const char* price; const char* date; };
    const SaleRow rows[] = {
        {"00101", "Seoul", "120", "15000.25", "2026-11-01"},
        {"00102", "Busan", "85", "18200.50", "2026-11-03"},
        {"00103", "Seoul", "200", "14500.10", "2026-11-07"},
        {"00104", "Incheon", "500 g", "22000.00", "2026-11-12"},
        {"1-2", "Busan", "60", "19000.00", "2026-11-18"}
    };

    std::vector<CellChange> init_changes;
    auto put = [&](const std::string& sh, CellCoord coord, std::string_view raw) {
        wb.set_cell(sh, coord, raw, "system", "init", "", false);
        init_changes.push_back(CellChange{sh, coord, RawCellState{}, wb.capture_raw_state(sh, coord)});
    };

    for (uint64_t r = 0; r < 5; ++r) {
        put("Sales", {r, 0}, rows[r].code);
        put("Sales", {r, 1}, rows[r].reg);
        put("Sales", {r, 2}, rows[r].qty);
        put("Sales", {r, 3}, rows[r].price);
        std::string r_1 = std::to_string(r + 1);
        put("Sales", {r, 4}, "=C" + r_1 + "*D" + r_1);
        put("Sales", {r, 5}, "=E" + r_1 + "*0.1");
        put("Sales", {r, 6}, rows[r].date);
    }
    // Row 5 (A6..F6): Summary Totals
    put("Sales", {5, 0}, "TOTAL");
    put("Sales", {5, 1}, "ALL");
    put("Sales", {5, 2}, "=SUM(C1:C5)");
    put("Sales", {5, 4}, "=SUM(E1:E5)");
    put("Sales", {5, 5}, "=SUM(F1:F5)");

    // 2. Logistics Sheet: Physical Units (Distance km/m, Time h/s, Velocity m/s)
    wb.create_sheet("Logistics", {
        ColumnSchema{"Route", StrongType::String, Unit{}, false, ""},
        ColumnSchema{"Distance", StrongType::Double, Unit::parse("m").value(), false, ""},
        ColumnSchema{"Duration", StrongType::Double, Unit::parse("s").value(), false, ""},
        ColumnSchema{"Speed", StrongType::Double, Unit::parse("m/s").value(), false, ""},
    });
    put("Logistics", {0, 0}, "Seoul-Busan");
    put("Logistics", {0, 1}, "325 km");
    put("Logistics", {0, 2}, "2.5 h");
    put("Logistics", {0, 3}, "=B1/C1");

    put("Logistics", {1, 0}, "Incheon-Pangyo");
    put("Logistics", {1, 1}, "42 km");
    put("Logistics", {1, 2}, "45 min");
    put("Logistics", {1, 3}, "=B2/C2");

    // 3. Employees Sheet: Includes encrypted Salary column (encrypted by CryptoKeyStore when attached)
    wb.create_sheet("Employees", {
        ColumnSchema{"EmpID", StrongType::String, Unit{}, false, ""},
        ColumnSchema{"Name", StrongType::String, Unit{}, false, ""},
        ColumnSchema{"Region", StrongType::String, Unit{}, false, ""},
        ColumnSchema{"Salary", StrongType::Decimal128, Unit::parse("KRW").value(), true, "hr-key"},
    });
    put("Employees", {0, 0}, "0001");
    put("Employees", {0, 1}, "Alice Kim");
    put("Employees", {0, 2}, "Seoul");
    put("Employees", {1, 0}, "0002");
    put("Employees", {1, 1}, "Bob Park");
    put("Employees", {1, 2}, "Busan");

    wb.versioning().record_commit("main", "system", "init", "Loaded AegisSheet demo workbook", std::move(init_changes));
    return wb;
}

} // namespace aegis
