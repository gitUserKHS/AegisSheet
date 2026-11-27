#include "core/workbook.hpp"

#include <algorithm>
#include <cmath>
#include <limits>

namespace aegis {

namespace {

bool iequals(std::string_view a, std::string_view b) noexcept {
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); ++i) {
        unsigned char x = static_cast<unsigned char>(a[i]);
        unsigned char y = static_cast<unsigned char>(b[i]);
        if (x >= 'a' && x <= 'z') x = static_cast<unsigned char>(x - 32);
        if (y >= 'a' && y <= 'z') y = static_cast<unsigned char>(y - 32);
        if (x != y) return false;
    }
    return true;
}

std::string default_column_label(uint32_t idx) {
    std::string lbl = CellCoord{0, idx}.to_a1();
    while (!lbl.empty() && lbl.back() >= '0' && lbl.back() <= '9') lbl.pop_back();
    return lbl;
}

void redact_state(RawCellState& st) {
    if (st.exists) {
        st.raw_input = "<ENCRYPTED>";
        st.value = CellValue::from_string("<ENCRYPTED>");
    }
}

// Excel sort order: numbers & dates < text (case-insensitive) < logical < errors; blanks always last
int sort_rank(const CellValue& v) {
    if (v.is_numeric() || v.is_date()) return 0;
    if (v.is_string()) return 1;
    if (v.is_bool()) return 2;
    return 3;
}

double sort_number(const CellValue& v) {
    if (v.is_date()) return static_cast<double>(std::get<IsoDate>(v.data).to_days());
    return v.as_double().value_or(0.0);
}

// Strict weak ordering over non-empty values (ascending)
bool sort_less(const CellValue& a, const CellValue& b) {
    const int ra = sort_rank(a);
    const int rb = sort_rank(b);
    if (ra != rb) return ra < rb;
    switch (ra) {
        case 0: {
            if (a.is_decimal() && b.is_decimal()) return std::get<Decimal128>(a.data) < std::get<Decimal128>(b.data);
            return sort_number(a) < sort_number(b);
        }
        case 1: return ascii_lower(std::get<std::string>(a.data)) < ascii_lower(std::get<std::string>(b.data));
        case 2: return !std::get<bool>(a.data) && std::get<bool>(b.data);
        default: return a.to_raw_string() < b.to_raw_string();
    }
}

constexpr uint64_t kMaxUndoSnapshotCells = 1'000'000;

} // namespace

int Sheet::find_column_index(std::string_view col_name) const noexcept {
    for (size_t i = 0; i < columns.size(); ++i) {
        if (iequals(columns[i].schema.name, col_name)) {
            return static_cast<int>(i);
        }
    }
    return -1;
}

Sheet Sheet::clone() const {
    Sheet s;
    s.name = name;
    s.max_row = max_row;
    s.columns.reserve(columns.size());
    for (const auto& c : columns) s.columns.push_back(c.clone());
    return s;
}

uint64_t Sheet::cell_count() const noexcept {
    uint64_t n = 0;
    for (const auto& c : columns) n += c.cell_count();
    return n;
}

Workbook::Workbook() : pool_(std::make_unique<ThreadPool>(0)) {}

bool Workbook::create_sheet(std::string name, std::vector<ColumnSchema> cols) {
    if (trim_sv(name).empty() || get_sheet(name) != nullptr) return false;
    Sheet s;
    s.name = std::move(name);
    for (auto& cs : cols) {
        s.columns.emplace_back(std::move(cs));
    }
    for (auto& c : s.columns) ensure_column_uid(c);
    sheets_.push_back(std::move(s));
    return true;
}

void Workbook::create_or_replace_sheet(std::string name, std::vector<ColumnSchema> cols) {
    for (auto& s : sheets_) {
        if (iequals(s.name, name)) {
            for (uint32_t c = 0; c < s.columns.size(); ++c) {
                for (const auto& [r, _] : s.columns[c].formulas_map()) {
                    dag_.remove_formula(FullCellKey{s.name, CellCoord{r, c}});
                }
            }
            s.columns.clear();
            for (auto& cs : cols) s.columns.emplace_back(std::move(cs));
            for (auto& c : s.columns) ensure_column_uid(c);
            s.max_row = 0;
            return;
        }
    }
    create_sheet(std::move(name), std::move(cols));
}

Sheet* Workbook::get_sheet(std::string_view name) noexcept {
    for (auto& s : sheets_) {
        if (iequals(s.name, name)) return &s;
    }
    return nullptr;
}

const Sheet* Workbook::get_sheet(std::string_view name) const noexcept {
    for (const auto& s : sheets_) {
        if (iequals(s.name, name)) return &s;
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

void Workbook::ensure_column_uid(Column& col) const {
    if (col.schema.encrypted && col.schema.enc_uid.empty() && col.encrypted_blobs_map().empty()) {
        col.schema.enc_uid = generate_column_uid();
    }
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
                auto plain = crypto_hooks_.decrypt_cell(col.schema, sh->name, coord.row, *blob);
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
        st.raw_input = v.to_storage_string(true);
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
            if (is_key_unlocked(col.schema.key_id) && crypto_hooks_.decrypt_cell) {
                auto plain = crypto_hooks_.decrypt_cell(col.schema, sh->name, coord.row, *blob);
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
    const std::map<FullCellKey, CellValue>* overlay_computed,
    std::optional<CellCoord> current_cell) const {
    EvalContext ctx;
    ctx.current_sheet = current_sheet;
    ctx.current_cell = current_cell;

    // Per-evaluation cache of the last resolved sheet (range scans hit the same sheet repeatedly)
    struct SheetCache {
        std::string name;
        const Sheet* sheet = nullptr;
    };
    auto cache = std::make_shared<SheetCache>();
    auto find_sheet = [this, cache](std::string_view name) -> const Sheet* {
        if (cache->sheet && cache->name == name) return cache->sheet;
        const Sheet* s = get_sheet(name);
        cache->name = std::string(name);
        cache->sheet = s;
        return s;
    };

    ctx.resolve_cell = [find_sheet, overlay, overlay_computed](std::string_view sheet, CellCoord coord) -> CellValue {
        const Sheet* sh = find_sheet(sheet);
        if (!sh) {
            return CellValue::from_error(ErrorCode::Ref);
        }
        if (coord.col >= sh->columns.size()) {
            return CellValue::empty(); // unused column inside the grid
        }
        if (sh->columns[coord.col].schema.encrypted) {
            return CellValue::from_error(ErrorCode::SecurityBlocked);
        }
        if (overlay_computed || overlay) {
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
        }
        return sh->columns[coord.col].get_value(coord.row);
    };

    ctx.sheet_rows = [find_sheet, overlay](std::string_view sheet) -> uint64_t {
        const Sheet* sh = find_sheet(sheet);
        if (!sh) return 0;
        uint64_t rows = sh->max_row;
        if (overlay) {
            for (const auto& [k, _] : *overlay) {
                if (iequals(k.sheet, sh->name)) rows = std::max(rows, k.coord.row + 1);
            }
        }
        return rows;
    };

    ctx.agg_range = [this, overlay](std::string_view sheet, uint32_t col_idx, uint64_t r0, uint64_t r1, AggOp op) -> RangeAggResult {
        const Sheet* sh = get_sheet(sheet);
        if (!sh) {
            RangeAggResult err;
            err.error = ErrorCode::Ref;
            return err;
        }
        if (col_idx >= sh->columns.size()) {
            return RangeAggResult{}; // empty column
        }
        const Column& col = sh->columns[col_idx];
        RangeAggResult res = col.aggregate_range(r0, r1, true);
        if (res.error != ErrorCode::None || !overlay || overlay->empty()) {
            return res;
        }

        // Apply staging overlay delta on top of AVX2 column aggregate
        bool any_hit = false;
        for (const auto& [k, new_state] : *overlay) {
            if (!iequals(k.sheet, sh->name) || k.coord.col != col_idx) continue;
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
            const uint64_t last = std::min<uint64_t>(r1, sh->max_row + overlay->size());
            const uint64_t span = (last >= r0) ? last - r0 + 1 : 0;
            if (span <= 100'000) {
                double mn = std::numeric_limits<double>::infinity();
                double mx = -std::numeric_limits<double>::infinity();
                uint64_t cnt = 0;
                for (uint64_t r = r0; r <= last && span > 0; ++r) {
                    FullCellKey fk{sh->name, CellCoord{r, col_idx}};
                    auto oit = overlay->find(fk);
                    CellValue v = (oit != overlay->end()) ? oit->second.value : col.get_value(r);
                    if (v.is_numeric()) {
                        double dv = *v.as_double();
                        mn = std::min(mn, dv);
                        mx = std::max(mx, dv);
                        ++cnt;
                    }
                }
                res.count = cnt;
                res.min_val = (cnt > 0) ? mn : 0.0;
                res.max_val = (cnt > 0) ? mx : 0.0;
            } else {
                for (const auto& [k, new_state] : *overlay) {
                    if (iequals(k.sheet, sh->name) && k.coord.col == col_idx &&
                        k.coord.row >= r0 && k.coord.row <= r1 && new_state.value.is_numeric()) {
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

void Workbook::collect_deps(const CompiledFormula& cf, const std::string& host_sheet,
                            std::vector<FullCellKey>& pts, std::vector<RangeSub>& rngs) const {
    // Canonicalise sheet names so "data!A1" and "Data!A1" hit the same DAG node
    auto canon = [&](const std::string& written) -> std::string {
        if (written.empty()) return host_sheet;
        if (const Sheet* s = get_sheet(written)) return s->name;
        return written;
    };
    for (const auto& pr : cf.cell_refs) {
        pts.push_back(FullCellKey{canon(pr.sheet), pr.coord});
    }
    for (const auto& rr : cf.range_refs) {
        std::string ts = canon(rr.sheet);
        for (uint32_t c = rr.start.col; c <= rr.end.col; ++c) {
            rngs.push_back(RangeSub{ts, c, rr.start.row, rr.end.row});
        }
    }
}

CellValue Workbook::evaluate_node(const FullCellKey& node) const {
    const Sheet* nsh = get_sheet(node.sheet);
    if (!nsh || node.coord.col >= nsh->columns.size()) return CellValue::from_error(ErrorCode::Ref);
    auto cf = nsh->columns[node.coord.col].get_compiled_formula(node.coord.row);
    if (!cf) return nsh->columns[node.coord.col].get_value(node.coord.row);
    return FormulaVM::evaluate(*cf, make_eval_context(nsh->name, nullptr, nullptr, node.coord));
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
            sh->columns.emplace_back(ColumnSchema{default_column_label(idx), StrongType::Any, Unit{}, false, ""});
        }
    }

    Column& col = sh->columns[coord.col];
    if (col.schema.encrypted && (!is_key_unlocked(col.schema.key_id) || !crypto_hooks_.encrypt_cell)) {
        res.ok = false;
        res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
        res.error = "Column '" + col.schema.name + "' is encrypted and locked";
        return res;
    }
    if (col.schema.encrypted && col.schema.enc_uid.empty()) {
        // Never mix legacy and v2 ciphertexts inside one column: upgrade first
        std::string up_err;
        ensure_column_uid(col);
        if (col.schema.enc_uid.empty() && !upgrade_legacy_encryption(up_err, sh->name)) {
            res.ok = false;
            res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
            res.error = up_err;
            return res;
        }
    }

    RawCellState before = capture_raw_state(sh->name, coord);
    std::string_view trimmed = trim_sv(raw_input);
    FullCellKey fkey{sh->name, coord};

    auto recalc_from = [&](const FullCellKey& changed) {
        dag_.recalculate_parallel(
            {changed},
            [&](const FullCellKey& node) -> CellValue { return evaluate_node(node); },
            [&](const FullCellKey& node, const CellValue& val) {
                if (Sheet* nsh = get_sheet(node.sheet); nsh && node.coord.col < nsh->columns.size()) {
                    nsh->columns[node.coord.col].set_computed_value(node.coord.row, val);
                }
            },
            pool());
    };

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
            std::string plain_raw = pr.value.to_storage_string(true);
            auto blob = crypto_hooks_.encrypt_cell(col.schema, sh->name, coord.row, plain_raw);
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
        std::vector<RangeSub> rngs;
        collect_deps(*compiled, sh->name, pts, rngs);
        dag_.set_formula_deps(fkey, std::move(pts), std::move(rngs));
        recalc_from(fkey);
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
        recalc_from(fkey);
        res.value = pr.value;
    }

    if (record_commit) {
        RawCellState after = capture_raw_state(sh->name, coord);
        undo_stack_.push_back(UndoEntry{{CellChange{sh->name, coord, before, after}}, nullptr, "Edit " + coord.to_a1()});
        redo_stack_.clear();

        // Never persist plaintext of encrypted columns inside Git commit history
        RawCellState commit_before = before;
        RawCellState commit_after = after;
        std::string msg = message;
        if (col.schema.encrypted) {
            redact_state(commit_before);
            redact_state(commit_after);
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
        out_state.value = FormulaVM::evaluate(*compiled, make_eval_context(sh->name, nullptr, nullptr, coord));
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
    return FormulaVM::evaluate_with_trace(*cf, make_eval_context(sh->name, nullptr, nullptr, coord));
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
                std::vector<RangeSub> rngs;
                collect_deps(*cf, k.sheet, pts, rngs);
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
                    *cf, make_eval_context(node.sheet, &overlay, &overlay_computed, node.coord));
            }
        }
    }
    for (const auto& cn : plan.cycle_nodes) {
        overlay_computed[cn] = CellValue::from_error(ErrorCode::Cycle);
    }
    return overlay_computed;
}

// ============================================================================
// Structural edits (all undoable, all keep formulas and encrypted data intact)
// ============================================================================
void Workbook::rewrite_all_formulas(const std::function<std::string(std::string_view, const std::string&)>& fn) {
    for (auto& sh : sheets_) {
        for (auto& col : sh.columns) {
            std::vector<std::pair<uint64_t, std::string>> changed;
            for (const auto& [r, f] : col.formulas_map()) {
                std::string nf = fn(f, sh.name);
                if (nf != f) changed.emplace_back(r, std::move(nf));
            }
            for (auto& [r, nf] : changed) {
                auto cf = FormulaCompiler::compile(nf);
                col.set_formula(r, std::move(nf), std::move(cf));
            }
        }
    }
}

bool Workbook::prepare_encrypted_columns(const std::string& sheet_name, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) return true;
    for (auto& col : sh->columns) ensure_column_uid(col);
    std::string up_err;
    upgrade_legacy_encryption(up_err, sh->name);
    for (const auto& col : sh->columns) {
        if (col.schema.encrypted && col.schema.enc_uid.empty() && !col.encrypted_blobs_map().empty()) {
            out_error = "Encrypted column '" + col.schema.name +
                        "' was saved by an older AegisSheet version. Unlock its key once (it is upgraded automatically) "
                        "before renaming, sorting or inserting/deleting rows on this sheet.";
            if (!up_err.empty()) out_error += " (" + up_err + ")";
            return false;
        }
    }
    return true;
}

bool Workbook::upgrade_legacy_encryption(std::string& out_error, std::string_view only_sheet) {
    bool all_ok = true;
    for (auto& sh : sheets_) {
        if (!only_sheet.empty() && !iequals(sh.name, only_sheet)) continue;
        for (auto& col : sh.columns) {
            if (!col.schema.encrypted || !col.schema.enc_uid.empty()) continue;
            if (col.encrypted_blobs_map().empty()) {
                col.schema.enc_uid = generate_column_uid();
                continue;
            }
            if (!is_key_unlocked(col.schema.key_id) || !crypto_hooks_.decrypt_cell || !crypto_hooks_.encrypt_cell) continue;

            ColumnSchema legacy = col.schema;
            ColumnSchema upgraded = col.schema;
            upgraded.enc_uid = generate_column_uid();
            std::vector<std::pair<uint64_t, EncryptedCellBlob>> fresh;
            bool ok = true;
            for (const auto& [r, blob] : col.encrypted_blobs_map()) {
                auto plain = crypto_hooks_.decrypt_cell(legacy, sh.name, r, blob);
                if (!plain) {
                    ok = false;
                    out_error = "AEAD verification failed while upgrading " + sh.name + "!" + col.schema.name +
                                " row " + std::to_string(r + 1);
                    break;
                }
                auto nb = crypto_hooks_.encrypt_cell(upgraded, sh.name, r, *plain);
                if (!nb) {
                    ok = false;
                    out_error = "Re-encryption failed while upgrading column " + col.schema.name;
                    break;
                }
                fresh.emplace_back(r, std::move(*nb));
            }
            if (!ok) {
                all_ok = false;
                continue;
            }
            col.schema.enc_uid = upgraded.enc_uid;
            for (auto& [r, b] : fresh) col.set_encrypted_blob(r, std::move(b));
        }
    }
    return all_ok;
}

bool Workbook::has_locked_legacy_encryption(std::string_view sheet_name) const {
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh) return false;
    for (const auto& col : sh->columns) {
        if (col.schema.encrypted && col.schema.enc_uid.empty() && !col.encrypted_blobs_map().empty() &&
            !is_key_unlocked(col.schema.key_id)) {
            return true;
        }
    }
    return false;
}

std::shared_ptr<WorkbookSnapshot> Workbook::capture_snapshot() const {
    uint64_t cells = 0;
    for (const auto& s : sheets_) cells += s.cell_count();
    if (cells > kMaxUndoSnapshotCells) return nullptr;
    auto snap = std::make_shared<WorkbookSnapshot>();
    snap->sheets.reserve(sheets_.size());
    for (const auto& s : sheets_) snap->sheets.push_back(s.clone());
    return snap;
}

void Workbook::push_structural_undo(std::shared_ptr<WorkbookSnapshot> before, std::string label) {
    if (!before) {
        clear_undo_history();
        return;
    }
    undo_stack_.push_back(UndoEntry{{}, std::move(before), std::move(label)});
    redo_stack_.clear();
    if (undo_stack_.size() > 500) undo_stack_.erase(undo_stack_.begin());
}

void Workbook::restore_snapshot(WorkbookSnapshot&& snap) {
    sheets_ = std::move(snap.sheets);
    rebuild_dag_and_recalc_all();
}

bool Workbook::rename_sheet(const std::string& old_name, const std::string& new_name, std::string& out_error) {
    std::string_view trimmed = trim_sv(new_name);
    if (trimmed.empty()) {
        out_error = "Sheet name cannot be empty";
        return false;
    }
    if (trimmed.find_first_of("[]:*?/\\") != std::string_view::npos) {
        out_error = "Sheet name cannot contain [ ] : * ? / \\";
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
    if (!prepare_encrypted_columns(target->name, out_error)) return false;

    auto snap = capture_snapshot();
    std::string old_exact = target->name;
    std::string new_exact(trimmed);
    target->name = new_exact;

    rewrite_all_formulas([&](std::string_view f, const std::string&) {
        return formula_after_sheet_rename(f, old_exact, new_exact);
    });
    vc_.rename_sheet_refs(old_exact, new_exact);
    vc_.reject_pending_touching_sheet(old_exact, "sheet renamed; please re-propose");
    push_structural_undo(std::move(snap), "Rename sheet '" + old_exact + "'");
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::delete_sheet(const std::string& name, std::string& out_error) {
    if (sheets_.size() <= 1) {
        out_error = "Cannot delete the last remaining sheet";
        return false;
    }
    for (size_t i = 0; i < sheets_.size(); ++i) {
        if (iequals(sheets_[i].name, name)) {
            auto snap = capture_snapshot();
            std::string exact = sheets_[i].name;
            sheets_.erase(sheets_.begin() + static_cast<ptrdiff_t>(i));
            rewrite_all_formulas([&](std::string_view f, const std::string&) {
                return formula_after_sheet_delete(f, exact);
            });
            vc_.reject_pending_touching_sheet(exact, "sheet deleted");
            push_structural_undo(std::move(snap), "Delete sheet '" + exact + "'");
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
    if (sh->columns.size() >= 1024) {
        out_error = "Column limit (1024) reached";
        return false;
    }
    auto snap = capture_snapshot();
    if (trim_sv(schema.name).empty()) {
        schema.name = default_column_label(static_cast<uint32_t>(sh->columns.size()));
    }
    sh->columns.emplace_back(std::move(schema));
    ensure_column_uid(sh->columns.back());
    push_structural_undo(std::move(snap), "Add column");
    return true;
}

bool Workbook::update_column_schema(
    const std::string& sheet_name,
    uint32_t col_idx,
    const ColumnSchema& requested,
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
    if (old_col.schema.encrypted && !prepare_encrypted_columns(sh->name, out_error)) return false;

    // The encryption identity is owned by the crypto layer: never lose it through a schema edit
    ColumnSchema new_schema = requested;
    if (old_col.schema.encrypted) {
        new_schema.encrypted = true;
        new_schema.key_id = old_col.schema.key_id;
        new_schema.enc_uid = old_col.schema.enc_uid;
    } else {
        new_schema.encrypted = false;
        new_schema.key_id.clear();
        new_schema.enc_uid.clear();
    }

    if (old_col.cell_count() > 250'000) {
        out_error = "Schema conversion guarded for >250,000 occupied cells";
        return false;
    }

    std::vector<std::pair<uint64_t, CellValue>> converted;
    for (uint64_t r : old_col.occupied_rows()) {
        if (old_col.has_formula(r) || old_col.get_encrypted_blob(r) != nullptr) continue;
        CellValue cur = old_col.get_raw_non_formula_value(r);
        if (cur.is_empty()) continue;
        std::string raw = cur.to_storage_string(true);
        auto pr = parse_strict_value(raw, new_schema.type, new_schema.unit);
        if (!pr.ok) {
            out_error = "Cell " + CellCoord{r, col_idx}.to_a1() + " ('" + cur.to_display_string(true) + "') incompatible: " + pr.error_message;
            return false;
        }
        converted.emplace_back(r, pr.value);
    }

    auto snap = capture_snapshot();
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
    push_structural_undo(std::move(snap), "Change column " + default_column_label(col_idx));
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
        if (col.cell_count() > 250'000) {
            out_error = "Row insertion blocked on sheet with >250,000 occupied cells";
            return false;
        }
    }
    if (!prepare_encrypted_columns(sh->name, out_error)) return false;

    auto snap = capture_snapshot();
    for (auto& col : sh->columns) {
        if (!col.insert_row(at_row, out_error)) return false;
    }
    const std::string target = sh->name;
    rewrite_all_formulas([&](std::string_view f, const std::string& host) {
        return formula_after_row_insert(f, host, target, at_row, 1);
    });
    sh->max_row = 0;
    for (const auto& col : sh->columns) {
        if (col.cell_count() > 0) {
            sh->max_row = std::max(sh->max_row, col.max_row_index() + 1);
        }
    }
    vc_.reject_pending_touching_sheet(target, "rows inserted; please re-propose");
    push_structural_undo(std::move(snap), "Insert row " + std::to_string(at_row + 1));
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
        if (col.cell_count() > 250'000) {
            out_error = "Row deletion blocked on sheet with >250,000 occupied cells";
            return false;
        }
    }
    if (!prepare_encrypted_columns(sh->name, out_error)) return false;

    auto snap = capture_snapshot();
    for (auto& col : sh->columns) {
        if (!col.delete_row(at_row, out_error)) return false;
    }
    const std::string target = sh->name;
    rewrite_all_formulas([&](std::string_view f, const std::string& host) {
        return formula_after_row_delete(f, host, target, at_row, 1);
    });
    sh->max_row = 0;
    for (const auto& col : sh->columns) {
        if (col.cell_count() > 0) {
            sh->max_row = std::max(sh->max_row, col.max_row_index() + 1);
        }
    }
    vc_.reject_pending_touching_sheet(target, "rows deleted; please re-propose");
    push_structural_undo(std::move(snap), "Delete row " + std::to_string(at_row + 1));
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
    if (!prepare_encrypted_columns(sh->name, out_error)) return false;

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
                RawCellState st;
                if (auto f = col.get_formula(r)) {
                    st.exists = true;
                    st.is_formula = true;
                    st.raw_input = *f;
                } else {
                    CellValue v = col.get_raw_non_formula_value(r);
                    if (!v.is_empty()) {
                        st.exists = true;
                        st.value = v;
                    }
                }
                rp.raw_cells[c] = std::move(st);
                if (rp.raw_cells[c].exists) any_used = true;
            }
        }
        if (any_used) {
            rp.key_val = get_cell_value(sh->name, {r, col_idx}, false);
            rows.push_back(std::move(rp));
        }
    }

    std::stable_sort(rows.begin(), rows.end(), [&](const RowPack& a, const RowPack& b) {
        const bool ae = a.key_val.is_empty();
        const bool be = b.key_val.is_empty();
        if (ae != be) return !ae; // blanks always at the bottom
        if (ae) return false;
        return ascending ? sort_less(a.key_val, b.key_val) : sort_less(b.key_val, a.key_val);
    });

    auto snap = capture_snapshot();
    for (uint32_t c = 0; c < ncols; ++c) {
        for (uint64_t r : sh->columns[c].occupied_rows()) sh->columns[c].clear_cell(r);
    }

    for (uint64_t new_r = 0; new_r < rows.size(); ++new_r) {
        RowPack& rp = rows[static_cast<size_t>(new_r)];
        const int64_t delta = static_cast<int64_t>(new_r) - static_cast<int64_t>(rp.orig_row);
        for (uint32_t c = 0; c < ncols; ++c) {
            Column& col = sh->columns[c];
            if (col.schema.encrypted) {
                // v2 AAD binds the column ID, not the row: ciphertext moves with its row as-is
                if (rp.blobs[c].has_value()) col.set_encrypted_blob(new_r, std::move(*rp.blobs[c]));
                continue;
            }
            const auto& st = rp.raw_cells[c];
            if (!st.exists) continue;
            if (st.is_formula) {
                // Excel semantics: moved formulas behave as if copied (relative refs shift)
                std::string nf = offset_formula(st.raw_input, delta, 0);
                auto cf = FormulaCompiler::compile(nf);
                col.set_formula(new_r, std::move(nf), std::move(cf));
            } else {
                col.set_value(new_r, st.value);
            }
        }
    }

    sh->max_row = rows.size();
    vc_.reject_pending_touching_sheet(sh->name, "sheet re-sorted; please re-propose");
    push_structural_undo(std::move(snap), std::string("Sort by ") + sh->columns[col_idx].schema.name + (ascending ? " (A-Z)" : " (Z-A)"));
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
                if (matches.size() >= max_results) {
                    std::sort(matches.begin(), matches.end());
                    return matches;
                }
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
        sh->columns.emplace_back(ColumnSchema{default_column_label(idx), StrongType::Any, Unit{}, false, ""});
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
    undo_changes.reserve(edits.size());
    commit_changes.reserve(edits.size());

    for (const auto& [coord, raw] : edits) {
        RawCellState before = capture_raw_state(sh->name, coord);
        auto er = set_cell(sh->name, coord, raw, author, "human", "", false);
        if (!er.ok) {
            // Roll back what was applied so far: the batch is all-or-nothing
            for (auto it = undo_changes.rbegin(); it != undo_changes.rend(); ++it) {
                set_cell(it->sheet, it->coord, it->before.exists ? it->before.raw_input : "", author, "human_undo", "", false);
            }
            res = er;
            return res;
        }
        RawCellState after = capture_raw_state(sh->name, coord);
        undo_changes.push_back(CellChange{sh->name, coord, before, after});

        const Column& col = sh->columns[coord.col];
        RawCellState cb = before, ca = after;
        if (col.schema.encrypted) {
            redact_state(cb);
            redact_state(ca);
        }
        commit_changes.push_back(CellChange{sh->name, coord, std::move(cb), std::move(ca)});
        res.value = er.value;
    }

    undo_stack_.push_back(UndoEntry{std::move(undo_changes), nullptr, message});
    redo_stack_.clear();
    res.commit_id = vc_.record_commit("main", author, "human", message, std::move(commit_changes));
    return res;
}

void Workbook::push_cell_undo(std::vector<CellChange> changes, std::string label) {
    if (changes.empty()) return;
    undo_stack_.push_back(UndoEntry{std::move(changes), nullptr, std::move(label)});
    redo_stack_.clear();
}

bool Workbook::undo(const std::string& author) {
    if (undo_stack_.empty()) return false;
    UndoEntry tx = std::move(undo_stack_.back());
    undo_stack_.pop_back();

    if (tx.snapshot) {
        auto current = std::make_shared<WorkbookSnapshot>();
        current->sheets = std::move(sheets_);
        sheets_.clear();
        restore_snapshot(std::move(*tx.snapshot));
        redo_stack_.push_back(UndoEntry{{}, std::move(current), std::move(tx.label)});
        vc_.record_commit("main", author, "human_undo", "Undo: " + redo_stack_.back().label, {});
        return true;
    }

    std::vector<CellChange> commit_changes;
    for (auto it = tx.changes.rbegin(); it != tx.changes.rend(); ++it) {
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
            redact_state(cb);
            redact_state(ca);
        }
        commit_changes.push_back(CellChange{it->sheet, it->coord, std::move(cb), std::move(ca)});
    }
    redo_stack_.push_back(std::move(tx));
    vc_.record_commit("main", author, "human_undo", "Undo edit", std::move(commit_changes));
    return true;
}

bool Workbook::redo(const std::string& author) {
    if (redo_stack_.empty()) return false;
    UndoEntry tx = std::move(redo_stack_.back());
    redo_stack_.pop_back();

    if (tx.snapshot) {
        auto current = std::make_shared<WorkbookSnapshot>();
        current->sheets = std::move(sheets_);
        sheets_.clear();
        restore_snapshot(std::move(*tx.snapshot));
        undo_stack_.push_back(UndoEntry{{}, std::move(current), std::move(tx.label)});
        vc_.record_commit("main", author, "human_redo", "Redo: " + undo_stack_.back().label, {});
        return true;
    }

    std::vector<CellChange> commit_changes;
    for (const auto& ch : tx.changes) {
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
            redact_state(cb);
            redact_state(ca);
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
    for (auto& sh : sheets_) {
        for (uint32_t c = 0; c < sh.columns.size(); ++c) {
            Column& col = sh.columns[c];
            std::vector<std::pair<uint64_t, std::shared_ptr<const CompiledFormula>>> recompiled;
            for (const auto& [r, fstr] : col.formulas_map()) {
                auto cf = col.get_compiled_formula(r);
                if (!cf) {
                    cf = FormulaCompiler::compile(fstr);
                    recompiled.emplace_back(r, cf);
                }
                FullCellKey fkey{sh.name, CellCoord{r, c}};
                if (!cf->compile_ok) {
                    all_formula_nodes.push_back(fkey);
                    continue;
                }
                std::vector<FullCellKey> pts;
                std::vector<RangeSub> rngs;
                collect_deps(*cf, sh.name, pts, rngs);
                dag_.set_formula_deps(fkey, std::move(pts), std::move(rngs));
                all_formula_nodes.push_back(fkey);
            }
            for (auto& [r, cf] : recompiled) {
                std::string f = *col.get_formula(r);
                col.set_formula(r, std::move(f), std::move(cf));
            }
        }
    }
    if (all_formula_nodes.empty()) return;

    dag_.recalculate_parallel(
        all_formula_nodes,
        [&](const FullCellKey& node) -> CellValue { return evaluate_node(node); },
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
    cols.reserve(26);
    for (uint32_t c = 0; c < 26; ++c) {
        cols.push_back(ColumnSchema{default_column_label(c), StrongType::Any, Unit{}, false, "", 110});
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

    // 4. 실무 함수 (Everyday Excel functions): lookups, conditional sums, text & dates
    wb.create_sheet("Functions", {
        ColumnSchema{"A", StrongType::Any, Unit{}, false, "", 120},
        ColumnSchema{"B", StrongType::Any, Unit{}, false, "", 100},
        ColumnSchema{"C", StrongType::Any, Unit{}, false, "", 100},
        ColumnSchema{"D", StrongType::Any, Unit{}, false, "", 100},
        ColumnSchema{"E", StrongType::Any, Unit{}, false, "", 260},
        ColumnSchema{"F", StrongType::Any, Unit{}, false, "", 180},
    });
    const char* items[][3] = {
        {"사과", "과일", "1200"}, {"배", "과일", "2500"}, {"우유", "유제품", "1800"},
        {"치즈", "유제품", "4300"}, {"당근", "채소", "900"},
    };
    put("Functions", {0, 0}, "품목");
    put("Functions", {0, 1}, "분류");
    put("Functions", {0, 2}, "단가");
    put("Functions", {0, 3}, "수량");
    for (uint64_t i = 0; i < 5; ++i) {
        put("Functions", {i + 1, 0}, items[i][0]);
        put("Functions", {i + 1, 1}, items[i][1]);
        put("Functions", {i + 1, 2}, items[i][2]);
        put("Functions", {i + 1, 3}, std::to_string(3 + i * 2));
    }
    const char* demos[][2] = {
        {"VLOOKUP 치즈 단가", "=VLOOKUP(\"치즈\",A2:C6,3,FALSE)"},
        {"XLOOKUP 우유 분류", "=XLOOKUP(\"우유\",A2:A6,B2:B6,\"없음\")"},
        {"INDEX/MATCH 당근", "=INDEX(C2:C6,MATCH(\"당근\",A2:A6,0))"},
        {"과일 단가 합 SUMIFS", "=SUMIFS(C2:C6,B2:B6,\"과일\")"},
        {"과일 품목 수", "=COUNTIF(B2:B6,\"과일\")"},
        {"2000원 이상 합계", "=SUMIF(C2:C6,\">=2000\")"},
        {"평균 단가 (반올림)", "=ROUND(AVERAGE(C2:C6),0)"},
        {"텍스트 결합", "=A2&\" / \"&TEXT(C2,\"#,##0\")&\"원\""},
        {"글자 수 (한글)", "=LEN(\"안녕하세요\")"},
        {"날짜 계산", "=DATE(2026,12,31)-DATE(2026,1,1)"},
        {"오류 처리", "=IFERROR(1/0,\"0으로 나눔\")"},
    };
    for (uint64_t i = 0; i < std::size(demos); ++i) {
        put("Functions", {i, 4}, demos[i][0]);
        put("Functions", {i, 5}, demos[i][1]);
    }
    put("Functions", {12, 4}, "매출 합계 SUMPRODUCT");
    put("Functions", {12, 5}, "=SUMPRODUCT(C2:C6,D2:D6)");

    wb.versioning().record_commit("main", "system", "init", "Loaded AegisSheet demo workbook", std::move(init_changes));
    return wb;
}

} // namespace aegis
