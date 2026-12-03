#include "core/workbook.hpp"

#include <iterator>
#include <algorithm>
#include <charconv>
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

std::string hash_encrypted_blob(const EncryptedCellBlob* blob) {
    if (!blob) return {};
    std::string raw;
    raw.reserve(blob->nonce.size() + blob->ciphertext.size() + blob->tag.size() + 8);
    raw.append("encblob:");
    raw.append(reinterpret_cast<const char*>(blob->nonce.data()), blob->nonce.size());
    raw.append(reinterpret_cast<const char*>(blob->ciphertext.data()), blob->ciphertext.size());
    raw.append(reinterpret_cast<const char*>(blob->tag.data()), blob->tag.size());
    return "enc:" + core_sha256_hex(raw).substr(0, 32);
}

// Excel sort order: numbers & dates < text (case-insensitive) < logical < errors; blanks always last
int sort_rank(const CellValue& v) {
    if (v.is_numeric() || v.is_date()) return 0;
    if (v.is_string()) return 1;
    if (v.is_bool()) return 2;
    return 3;
}

double sort_number(const CellValue& v) {
    if (v.is_date()) return std::get<IsoDate>(v.data).to_days_fraction();
    return v.as_double().value_or(0.0);
}

// Strict weak ordering over non-empty values (ascending)
bool sort_less(const CellValue& a, const CellValue& b) {
    const int ra = sort_rank(a);
    const int rb = sort_rank(b);
    if (ra != rb) return ra < rb;
    switch (ra) {
        case 0: {
            // Order by the double value first, then exactly among values that round to the same
            // double. Comparing two Decimals exactly but a Decimal and a Double approximately was
            // not transitive (0.1 == 0.1000000000000000000001 as doubles, yet the Decimals
            // differ), which std::stable_sort does not allow.
            const double da = sort_number(a), db = sort_number(b);
            if (da < db) return true;
            if (db < da) return false;
            auto exact = [](const CellValue& v) -> std::optional<Decimal128> {
                if (v.is_decimal()) return std::get<Decimal128>(v.data);
                if (v.is_int()) return Decimal128::from_int64(std::get<int64_t>(v.data));
                if (v.is_double()) return Decimal128::from_double(std::get<double>(v.data));
                return std::nullopt;
            };
            const auto ea = exact(a), eb = exact(b);
            if (ea && eb) return *ea < *eb;
            return !ea && eb.has_value();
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

const CellBlock* Sheet::merge_at(CellCoord coord) const {
    for (const auto& block : merges)
        if (block.contains(coord)) return &block;
    return nullptr;
}

const DataValidation* Sheet::validation_at(CellCoord coord) const {
    for (auto it = validations.rbegin(); it != validations.rend(); ++it)
        if (it->range.contains(coord)) return &*it;
    return nullptr;
}

std::optional<DataValidation> parse_validation_spec(std::string_view spec, CellBlock range) {
    std::string text(trim_sv(spec));
    if (text.empty()) return std::nullopt;
    DataValidation v;
    v.range = range;
    auto lower = ascii_lower(text);
    bool whole = false;
    for (std::string_view prefix : {"정수", "int", "whole"}) {
        if (lower.starts_with(prefix)) {
            whole = true;
            text = std::string(trim_sv(std::string_view(text).substr(prefix.size())));
            break;
        }
    }
    if (auto tilde = text.find('~'); tilde != std::string::npos) {
        auto number = [](std::string_view s) -> std::optional<double> {
            s = trim_sv(s);
            double out{};
            auto [end, ec] = std::from_chars(s.data(), s.data() + s.size(), out);
            if (s.empty() || ec != std::errc{} || end != s.data() + s.size() || !std::isfinite(out)) return std::nullopt;
            return out;
        };
        auto lo = number(std::string_view(text).substr(0, tilde));
        auto hi = number(std::string_view(text).substr(tilde + 1));
        if (lo && hi) {
            v.kind = whole ? ValidationKind::Whole : ValidationKind::Decimal;
            v.min = std::min(*lo, *hi);
            v.max = std::max(*lo, *hi);
            return v;
        }
    }
    if (whole) return std::nullopt;
    v.kind = ValidationKind::List;
    size_t pos = 0;
    while (pos <= text.size()) {
        auto comma = text.find(',', pos);
        auto item = trim_sv(std::string_view(text).substr(pos, comma == std::string::npos ? std::string::npos : comma - pos));
        if (!item.empty() && std::find(v.items.begin(), v.items.end(), item) == v.items.end()) v.items.emplace_back(item);
        if (comma == std::string::npos) break;
        pos = comma + 1;
    }
    if (v.items.empty() || v.items.size() > 1000) return std::nullopt;
    return v;
}

std::string validation_spec(const DataValidation& v) {
    if (v.kind == ValidationKind::List) {
        std::string out;
        for (const auto& item : v.items) out += (out.empty() ? "" : ",") + item;
        return out;
    }
    return std::string(v.kind == ValidationKind::Whole ? "정수 " : "") + format_double_roundtrip(v.min) + "~" +
           format_double_roundtrip(v.max);
}

Sheet Sheet::clone() const {
    Sheet s;
    s.name = name;
    s.layer_link = layer_link;
    s.sql_binding = sql_binding;
    s.code_name = code_name;
    s.max_row = max_row;
    s.styles = styles;
    s.macros = macros;
    s.pivots = pivots;
    s.merges = merges;
    s.cond_rules = cond_rules;
    s.frozen_rows = frozen_rows;
    s.frozen_cols = frozen_cols;
    s.filter = filter;
    s.charts = charts;
    s.spills = spills;
    s.row_heights = row_heights;
    s.validations = validations;
    s.hidden_rows = hidden_rows;
    s.hidden_cols = hidden_cols;
    s.notes = notes;
    s.links = links;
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
        st.raw_input = cell_input_text(v);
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
    ctx.fx = &fx_;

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

    ctx.resolve_spill = [find_sheet](std::string_view sheet, CellCoord coord) -> CellValue {
        const auto* sh = find_sheet(sheet);
        if (!sh) return CellValue::from_error(ErrorCode::Ref);
        const auto it = sh->spills.find(coord);
        if (it == sh->spills.end()) return CellValue::from_error(ErrorCode::Ref);
        const auto& info = it->second;
        if (info.blocked) return CellValue::from_error(ErrorCode::Spill);
        std::vector<CellValue> cells;
        cells.reserve(size_t(info.rows) * info.cols);
        for (uint32_t r = 0; r < info.rows; ++r)
            for (uint32_t c = 0; c < info.cols; ++c)
                cells.push_back(sh->columns[coord.col + c].get_value(coord.row + r));
        return CellValue::from_array(ArrayValue::make(info.rows, info.cols, std::move(cells)));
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

    ctx.row_visibility = [this, find_sheet](std::string_view sheet, uint64_t row) -> int {
        const Sheet* sh = find_sheet(sheet);
        if (!sh) return 0;
        if (row_hidden(*sh, row)) return 1;
        return sh->hidden_rows.count(row) ? 2 : 0;
    };
    ctx.is_subtotal_cell = [find_sheet](std::string_view sheet, CellCoord coord) -> bool {
        const Sheet* sh = find_sheet(sheet);
        if (!sh || coord.col >= sh->columns.size()) return false;
        auto cf = sh->columns[coord.col].get_compiled_formula(coord.row);
        return cf && cf->uses_visibility;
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

    ctx.agg_range = [this, overlay, overlay_computed](std::string_view sheet, uint32_t col_idx, uint64_t r0, uint64_t r1, AggOp op) -> RangeAggResult {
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
        if (res.error != ErrorCode::None) {
            return res;
        }
        const bool has_ov = (overlay && !overlay->empty()) || (overlay_computed && !overlay_computed->empty());
        if (!has_ov) {
            return res;
        }

        // Collect effective overlay values for this (sheet, col_idx, r0..r1) slice,
        // giving overlay_computed precedence over direct overlay values.
        std::map<uint64_t, CellValue> effective;
        if (overlay) {
            for (const auto& [k, st] : *overlay) {
                if (!iequals(k.sheet, sh->name) || k.coord.col != col_idx) continue;
                if (k.coord.row < r0 || k.coord.row > r1) continue;
                effective[k.coord.row] = st.exists ? st.value : CellValue::empty();
            }
        }
        if (overlay_computed) {
            for (const auto& [k, val] : *overlay_computed) {
                if (!iequals(k.sheet, sh->name) || k.coord.col != col_idx) continue;
                if (k.coord.row < r0 || k.coord.row > r1) continue;
                effective[k.coord.row] = val;
            }
        }
        if (effective.empty()) {
            return res;
        }
        // Extremes over proposed values: the general function reads every cell through the
        // overlay and keeps Decimal128 exact (dec_min/dec_max here describe the stored cells)
        if (op == AggOp::Min || op == AggOp::Max) {
            res.needs_general = true;
            return res;
        }

        // Apply staging + cascaded overlay delta on top of AVX2 column aggregate
        for (const auto& [row, new_val] : effective) {
            if (new_val.is_error()) {
                res.error = new_val.error();
                return res;
            }
            if (op == AggOp::Min || op == AggOp::Max) continue;

            CellValue old_val = col.get_value(row);
            if (!old_val.is_empty() && old_val.is_numeric()) {
                if (res.used_decimal && old_val.as_decimal()) res.dec_sum = res.dec_sum - *old_val.as_decimal();
                res.sum -= old_val.as_double().value_or(0.0);
                if (res.count > 0) --res.count;
            }
            if (!new_val.is_empty() && new_val.is_numeric()) {
                if (res.used_decimal && new_val.as_decimal()) {
                    auto next = res.dec_sum.checked_add(*new_val.as_decimal());
                    if (!next) { res.error = ErrorCode::Num; return res; }
                    res.dec_sum = *next;
                }
                else if (res.used_decimal) res.used_decimal = false;
                res.sum += new_val.as_double().value_or(0.0);
                ++res.count;
            }
        }

        if (op == AggOp::Min || op == AggOp::Max) {
            const uint64_t max_ov_row = effective.rbegin()->first;
            const uint64_t last = std::min<uint64_t>(r1, std::max(sh->max_row, max_ov_row + 1));
            const uint64_t span = (last >= r0) ? last - r0 + 1 : 0;
            if (span <= 100'000) {
                double mn = std::numeric_limits<double>::infinity();
                double mx = -std::numeric_limits<double>::infinity();
                uint64_t cnt = 0;
                for (uint64_t r = r0; r <= last && span > 0; ++r) {
                    auto eit = effective.find(r);
                    CellValue v = (eit != effective.end()) ? eit->second : col.get_value(r);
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
                for (const auto& [_, v] : effective) {
                    if (v.is_numeric()) {
                        double dv = *v.as_double();
                        res.min_val = std::min(res.min_val, dv);
                        res.max_val = std::max(res.max_val, dv);
                    }
                }
            }
        }
        return res;
    };

    ctx.call_wasm = [this](std::string_view mod, std::string_view fn, const std::vector<CellValue>& args) -> CellValue {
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
    return FormulaVM::evaluate_array(*cf, make_eval_context(nsh->name, nullptr, nullptr, node.coord));
}

// ============================================================================
// Dynamic-array spilling
// ============================================================================
std::vector<CellCoord> Workbook::anchors_covering(const Sheet& sh, CellCoord coord) const {
    std::vector<CellCoord> out;
    for (const auto& [a, info] : sh.spills) {
        if (a == coord) continue;
        if (coord.row >= a.row && coord.row < a.row + info.rows && coord.col >= a.col && coord.col < a.col + info.cols) {
            out.push_back(a);
        }
    }
    return out;
}

std::optional<CellCoord> Workbook::spill_anchor_of(std::string_view sheet_name, CellCoord coord) const {
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh) return std::nullopt;
    if (auto it = sh->spills.find(coord); it != sh->spills.end()) return coord;
    for (const auto& a : anchors_covering(*sh, coord)) {
        if (!sh->spills.at(a).blocked) return a;
    }
    return std::nullopt;
}

void Workbook::clear_spill(Sheet& sh, CellCoord anchor, std::vector<FullCellKey>* changes) {
    auto it = sh.spills.find(anchor);
    if (it == sh.spills.end()) return;
    const SpillInfo info = it->second;
    sh.spills.erase(it);
    if (info.blocked) return; // a blocked anchor never wrote anything (and must not erase its blocker's cells)
    for (uint32_t r = 0; r < info.rows; ++r) {
        for (uint32_t c = 0; c < info.cols; ++c) {
            if (r == 0 && c == 0) continue;
            CellCoord cc{anchor.row + r, anchor.col + c};
            if (cc.col >= sh.columns.size()) continue;
            Column& col = sh.columns[cc.col];
            if (col.has_spill(cc.row)) {
                col.clear_spill_value(cc.row);
                if (changes) changes->push_back(FullCellKey{sh.name, cc});
            }
        }
    }
}

void Workbook::apply_formula_result(const FullCellKey& node, const CellValue& val, std::vector<FullCellKey>& spill_changes) {
    Sheet* sh = get_sheet(node.sheet);
    if (!sh || node.coord.col >= sh->columns.size()) return;
    const CellCoord a = node.coord;
    const bool is_formula = sh->columns[a.col].has_formula(a.row);

    if (!val.is_array() || !is_formula) {
        if (sh->spills.count(a)) clear_spill(*sh, a, &spill_changes);
        CellValue v = val;
        if (v.is_array()) v = v.array().cells.empty() ? CellValue::empty() : v.array().cells[0];
        sh->columns[a.col].set_computed_value(a.row, v);
        return;
    }

    const ArrayValue& av = val.array();
    if (av.rows == 0 || av.cols == 0) {
        if (sh->spills.count(a)) clear_spill(*sh, a, &spill_changes);
        sh->columns[a.col].set_computed_value(a.row, CellValue::from_error(ErrorCode::ValueError));
        return;
    }

    // Is the target block free? Real cells, encrypted columns and other anchors' spills block it.
    CellBlock target{a, {a.row + av.rows - 1, a.col + av.cols - 1}};
    bool blocked = uint64_t(a.col) + av.cols > 1024 ||
                   std::any_of(sh->merges.begin(), sh->merges.end(), [&](const auto& m) { return m.overlaps(target); });
    for (uint32_t r = 0; r < av.rows && !blocked; ++r) {
        for (uint32_t c = 0; c < av.cols && !blocked; ++c) {
            if (r == 0 && c == 0) continue;
            CellCoord cc{a.row + r, a.col + c};
            if (cc.col >= sh->columns.size()) continue;
            const Column& col = sh->columns[cc.col];
            if (col.schema.encrypted || col.has_real_cell(cc.row)) { blocked = true; break; }
            if (col.has_spill(cc.row)) {
                for (const auto& other : anchors_covering(*sh, cc)) {
                    if (other != a && !sh->spills.at(other).blocked) { blocked = true; break; }
                }
            }
        }
    }

    clear_spill(*sh, a, &spill_changes);
    if (blocked) {
        sh->spills[a] = SpillInfo{av.rows, av.cols, true};
        sh->columns[a.col].set_computed_value(a.row, CellValue::from_error(ErrorCode::Spill));
        return;
    }
    while (sh->columns.size() < static_cast<size_t>(a.col) + av.cols) {
        uint32_t idx = static_cast<uint32_t>(sh->columns.size());
        sh->columns.emplace_back(ColumnSchema{default_column_label(idx), StrongType::Any, Unit{}, false, "", 110});
    }
    for (uint32_t r = 0; r < av.rows; ++r) {
        for (uint32_t c = 0; c < av.cols; ++c) {
            if (r == 0 && c == 0) continue;
            CellCoord cc{a.row + r, a.col + c};
            sh->columns[cc.col].set_spill_value(cc.row, av.at(r, c));
            spill_changes.push_back(FullCellKey{sh->name, cc});
        }
    }
    sh->spills[a] = SpillInfo{av.rows, av.cols, false};
    sh->columns[a.col].set_computed_value(a.row, av.cells[0]);
    sh->max_row = std::max<uint64_t>(sh->max_row, a.row + av.rows);
}

void Workbook::recalc_with_spills(std::vector<FullCellKey> changed) {
    // Spilled cells are not DAG nodes: after each pass, cells whose spill value changed become
    // the next pass's roots so formulas reading them recalculate too.
    for (int pass = 0; pass < 16 && !changed.empty(); ++pass) {
        std::vector<FullCellKey> spill_changes;
        dag_.recalculate_parallel(
            changed,
            [&](const FullCellKey& node) -> CellValue { return evaluate_node(node); },
            [&](const FullCellKey& node, const CellValue& val) { apply_formula_result(node, val, spill_changes); },
            pool());
        // A blocked anchor does not read the cells that block it, so the graph never wakes it when
        // they are freed (another array shrinking, for example) and it stayed #SPILL! for good.
        // Re-evaluate blocked anchors whose target area changed.
        std::vector<FullCellKey> wake;
        for (const auto& k : spill_changes) {
            const Sheet* sh = get_sheet(k.sheet);
            if (!sh || std::none_of(sh->spills.begin(), sh->spills.end(), [](const auto& s) { return s.second.blocked; }))
                continue;
            for (const auto& a : anchors_covering(*sh, k.coord))
                if (sh->spills.at(a).blocked) wake.push_back(FullCellKey{sh->name, a});
        }
        changed = std::move(spill_changes);
        changed.insert(changed.end(), wake.begin(), wake.end());
    }
    ++revision_;
}

EditResult Workbook::set_cell(
    const std::string& sheet_name,
    CellCoord coord,
    std::string_view raw_input,
    const std::string& author,
    const std::string& actor_type,
    const std::string& message,
    bool record_commit,
    AuditMetadata audit_meta) {
    EditResult res;
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        res.ok = false;
        res.value = CellValue::from_error(ErrorCode::Ref);
        res.error = "Sheet not found: " + sheet_name;
        return res;
    }
    if (sh->layer_link.read_only && actor_type != "human_undo" && actor_type != "human_redo" && actor_type != "system") {
        res.ok = false;
        res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
        res.error = "Sheet '" + sh->name + "' is a read-only Raw snapshot (edit the _Tidy_ sheet instead)";
        return res;
    }

    for (const auto& p : sh->pivots)
        if (p.output.contains(coord)) {
            res.ok = false;
            res.error = "Edit the pivot source and refresh the table";
            return res;
        }
    if (const auto* m = sh->merge_at(coord); m && coord != m->start) {
        res.ok = false;
        res.error = "Edit the top-left cell of the merged range";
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

    // Recalculation can spill a dynamic array past the last column and reallocate `columns`,
    // so the column is looked up again after every step instead of held by reference.
    auto col = [sh, c = coord.col]() -> Column& { return sh->columns[c]; };
    if (col().schema.encrypted && (!is_key_unlocked(col().schema.key_id) || !crypto_hooks_.encrypt_cell)) {
        res.ok = false;
        res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
        res.error = "Column '" + col().schema.name + "' is encrypted and locked";
        return res;
    }
    if (col().schema.encrypted && col().schema.enc_uid.empty()) {
        // Never mix legacy and v2 ciphertexts inside one column: upgrade first
        std::string up_err;
        ensure_column_uid(col());
        if (col().schema.enc_uid.empty() && !upgrade_legacy_encryption(up_err, sh->name)) {
            res.ok = false;
            res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
            res.error = up_err;
            return res;
        }
    }

    RawCellState before = capture_raw_state(sh->name, coord);
    const std::string before_blob_hash = col().schema.encrypted ? hash_encrypted_blob(col().get_encrypted_blob(coord.row)) : std::string{};
    std::optional<EncryptedCellBlob> before_blob;
    if (col().schema.encrypted) {
        if (const auto* b = col().get_encrypted_blob(coord.row)) before_blob = *b;
    }
    std::string_view trimmed = trim_sv(raw_input);
    FullCellKey fkey{sh->name, coord};

    auto recalc_roots = [&](std::vector<FullCellKey> roots) {
        if (roots.empty()) return;
        if (deferred_recalc_) {
            deferred_recalc_->insert(deferred_recalc_->end(), std::make_move_iterator(roots.begin()),
                                     std::make_move_iterator(roots.end()));
        } else {
            recalc_with_spills(std::move(roots));
        }
    };
    auto recalc_from = [&](const FullCellKey& changed) {
        std::vector<FullCellKey> roots{changed};
        // Editing a cell inside a spill block (or clearing a blocker) re-evaluates the anchor
        for (const auto& a : anchors_covering(*sh, coord)) roots.push_back(FullCellKey{sh->name, a});
        recalc_roots(std::move(roots));
    };
    auto drop_own_spill = [&]() {
        if (sh->spills.count(coord)) {
            std::vector<FullCellKey> ch;
            clear_spill(*sh, coord, &ch);
            recalc_roots(std::move(ch));
        }
    };

    if (col().schema.encrypted) {
        if (!trimmed.empty() && trimmed.front() == '=') {
            res.ok = false;
            res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
            res.error = "Formulas are not allowed inside encrypted columns";
            return res;
        }
        if (trimmed.empty()) {
            dag_.remove_formula(fkey);
            drop_own_spill();
            col().clear_cell(coord.row);
            recalc_from(fkey);
            res.value = CellValue::empty();
        } else {
            auto pr = parse_strict_value(raw_input, col().schema.type, col().schema.unit);
            if (!pr.ok) {
                res.ok = false;
                res.value = pr.value;
                res.error = pr.error_message;
                return res;
            }
            std::string plain_raw = pr.value.to_storage_string(true);
            auto blob = crypto_hooks_.encrypt_cell(col().schema, sh->name, coord.row, plain_raw);
            if (!blob) {
                res.ok = false;
                res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
                res.error = "Failed to AES-256-GCM encrypt cell";
                return res;
            }
            dag_.remove_formula(fkey);
            drop_own_spill();
            col().set_encrypted_blob(coord.row, std::move(*blob));
            sh->max_row = std::max(sh->max_row, coord.row + 1);
            recalc_from(fkey);
            res.value = pr.value;
        }
    } else if (!trimmed.empty() && trimmed.front() == '=') {
        auto compiled = compile_formula(trimmed, sh->name);
        if (!compiled->compile_ok) {
            res.ok = false;
            res.value = CellValue::from_error(compiled->fail_code);
            res.error = "Formula compile error: " + compiled->error_msg;
            return res;
        }

        col().set_formula(coord.row, std::string(trimmed), compiled);
        sh->max_row = std::max(sh->max_row, coord.row + 1);

        std::vector<FullCellKey> pts;
        std::vector<RangeSub> rngs;
        collect_deps(*compiled, sh->name, pts, rngs);
        dag_.set_formula_deps(fkey, std::move(pts), std::move(rngs));
        recalc_from(fkey);
        res.value = col().get_value(coord.row);
    } else {
        auto pr = parse_cell_input(raw_input, col().schema.type, col().schema.unit);
        if (!pr.ok) {
            res.ok = false;
            res.value = pr.value;
            res.error = pr.error_message;
            return res;
        }
        if (col().schema.has_contract() && actor_type != "human_undo" && actor_type != "human_redo") {
            if (auto why = check_contract(sh->name, coord, raw_input)) {
                res.ok = false;
                res.value = CellValue::from_error(ErrorCode::ValueError);
                res.error = *why;
                return res;
            }
        }
        dag_.remove_formula(fkey);
        drop_own_spill();
        col().set_value(coord.row, pr.value);
        if (!pr.value.is_empty()) {
            sh->max_row = std::max(sh->max_row, coord.row + 1);
        }
        recalc_from(fkey);
        res.value = pr.value;
    }

    if (record_commit) {
        RawCellState after = capture_raw_state(sh->name, coord);
        CellChange undo_change = col().schema.encrypted
            ? encrypted_undo_change(*sh, coord, before, after, before_blob)
            : CellChange{sh->name, coord, before, after};
        undo_stack_.push_back(UndoEntry{{std::move(undo_change)}, nullptr, "Edit " + coord.to_a1()});
        redo_stack_.clear();

        // Never persist plaintext of encrypted columns inside Git commit history
        RawCellState commit_before = before;
        RawCellState commit_after = after;
        std::string msg = message;
        CellChange ch{sh->name, coord, std::move(commit_before), std::move(commit_after)};
        if (col().schema.encrypted) {
            redact_state(ch.before);
            redact_state(ch.after);
            ch.encrypted = true;
            ch.before_hash = before_blob_hash;
            ch.after_hash = hash_encrypted_blob(col().get_encrypted_blob(coord.row));
            if (msg.empty()) {
                msg = "Set encrypted " + sh->name + "!" + coord.to_a1();
            }
            if (!trimmed.empty() && msg.find(trimmed) != std::string::npos) {
                msg = "Set encrypted " + sh->name + "!" + coord.to_a1();
            }
            if (!trimmed.empty() && audit_meta.rationale.find(trimmed) != std::string::npos) {
                audit_meta.rationale = "[redacted: encrypted column]";
            }
        } else if (msg.empty()) {
            msg = "Set " + sh->name + "!" + coord.to_a1() + " = " + std::string(raw_input);
        }
        res.commit_id = vc_.record_commit(
            "main",
            author,
            actor_type,
            std::move(msg),
            {std::move(ch)},
            std::move(audit_meta));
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
    if (auto m=sh->merge_at(coord); m && m->start!=coord) return {false,"Merged cell requires its top-left anchor"};
    for (const auto& p:sh->pivots) if (p.output.contains(coord)) return {false,"Pivot output is read-only"};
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
        auto compiled = compile_formula(trimmed, sh->name);
        if (!compiled->compile_ok) {
            return {false, "Formula compile error: " + compiled->error_msg};
        }
        out_state.exists = true;
        out_state.is_formula = true;
        out_state.raw_input = std::string(trimmed);
        out_state.value = FormulaVM::evaluate(*compiled, make_eval_context(sh->name, nullptr, nullptr, coord));
        return {true, ""};
    }

    auto pr = parse_cell_input(raw_input, col.schema.type, col.schema.unit);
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

FormulaLineage Workbook::formula_lineage(std::string_view sheet_name, CellCoord coord, int max_depth, size_t max_nodes) const {
    const Sheet* sh = get_sheet(sheet_name);
    std::string canonical = sh ? sh->name : std::string(sheet_name);
    return dag_.lineage(FullCellKey{canonical, coord}, std::clamp(max_depth, 1, 64), std::clamp<size_t>(max_nodes, 1, 20000));
}

// ============================================================================
// Column data contracts
// ============================================================================
std::optional<std::string> Workbook::check_contract(std::string_view sheet_name, CellCoord coord, std::string_view raw_input) const {
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh || coord.col >= sh->columns.size()) return std::nullopt;
    const ColumnSchema& schema = sh->columns[coord.col].schema;
    if (!schema.has_contract()) return std::nullopt;
    std::string_view text = trim_sv(raw_input);
    if (!text.empty() && text.front() == '=') return std::nullopt; // formulas are judged by their inputs
    ContractValidator v({schema});
    if (!v.ok()) return v.error();
    auto pr = parse_cell_input(raw_input, schema.type, schema.unit);
    if (!pr.ok) return schema.name + ": " + pr.error_message;
    if (auto why = v.check_parsed(0, raw_input, pr.value)) return why;
    if (schema.unique && !pr.value.is_empty() && !schema.encrypted) {
        const Column& col = sh->columns[coord.col];
        const std::string key = ContractValidator::unique_key(pr.value);
        for (uint64_t r : col.occupied_rows()) {
            if (r == coord.row) continue;
            if (ContractValidator::unique_key(col.get_value(r)) == key)
                return schema.name + ": 중복 값입니다 (" + CellCoord{r, coord.col}.to_a1() + "에 이미 있음)";
        }
    }
    return std::nullopt;
}

bool Workbook::write_quarantine(const std::string& sheet_name, const std::vector<std::string>& headers,
                                const std::vector<QuarantineRow>& rows, bool replace, std::string& out_error) {
    const std::string qname = quarantine_sheet_name(sheet_name);
    auto text_col = [](std::string name) {
        ColumnSchema cs;
        cs.name = std::move(name);
        cs.type = StrongType::String;
        return cs;
    };
    std::vector<ColumnSchema> cols;
    ColumnSchema src_row;
    src_row.name = "_src_row";
    src_row.type = StrongType::Int64;
    cols.push_back(src_row);
    cols.push_back(text_col("_reason"));
    for (const auto& h : headers) cols.push_back(text_col(h));

    Sheet* q = get_sheet(qname);
    if (!q || replace) {
        if (rows.empty()) {
            if (q && replace) {
                std::string err;
                delete_sheet(q->name, err); // a clean re-import leaves no stale quarantine behind
            }
            return true;
        }
        create_or_replace_sheet(qname, std::move(cols));
        q = get_sheet(qname);
    } else {
        // Appending: make room for columns the existing quarantine sheet does not have yet
        while (q->columns.size() < cols.size()) q->columns.emplace_back(text_col(cols[q->columns.size()].name));
    }
    if (!q) {
        out_error = "Cannot create quarantine sheet " + qname;
        return false;
    }
    uint64_t r = q->max_row;
    for (const auto& row : rows) {
        q->columns[0].set_value(r, CellValue::from_int(static_cast<int64_t>(row.source_row)));
        q->columns[1].set_value(r, CellValue::from_string(row.reason));
        for (size_t c = 0; c < row.fields.size() && c + 2 < q->columns.size(); ++c) {
            if (!row.fields[c].empty()) q->columns[c + 2].set_value(r, CellValue::from_string(row.fields[c]));
        }
        ++r;
    }
    q->max_row = r;
    q->frozen_rows = 0;
    ++revision_;
    return true;
}

bool Workbook::enforce_contract(const std::string& sheet_name, uint64_t header_rows, bool move_violations,
                                ContractReport& out, std::string& out_error,
                                const std::vector<ColumnSchema>* contract) {
    out = ContractReport{};
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    const std::string target = sh->name;
    const uint32_t ncols = static_cast<uint32_t>(sh->columns.size());

    // Header names: the first header row's text, or the column names
    std::vector<std::string> headers(ncols);
    for (uint32_t c = 0; c < ncols; ++c) {
        headers[c] = header_rows > 0 ? sh->columns[c].get_value(0).to_display_string(false) : sh->columns[c].schema.name;
        if (trim_sv(headers[c]).empty()) headers[c] = sh->columns[c].schema.name;
    }

    // Data column -> contract column
    std::vector<ColumnSchema> rules;
    std::vector<int> map(ncols, -1);
    if (contract) {
        rules = *contract;
        std::vector<std::string> missing;
        map = bind_contract_columns(rules, headers, missing);
        if (header_rows > 0 && !missing.empty()) {
            // Sheets imported from CSV keep their header as column names, not as a row:
            // fall back to the column names when they match the contract better
            std::vector<std::string> names(ncols), missing_by_name;
            for (uint32_t c = 0; c < ncols; ++c) names[c] = sh->columns[c].schema.name;
            auto by_name = bind_contract_columns(rules, names, missing_by_name);
            if (missing_by_name.size() < missing.size()) {
                map = std::move(by_name);
                missing = std::move(missing_by_name);
                headers = std::move(names);
                header_rows = 0;
                out.warnings.push_back("머리글 행 대신 열 이름으로 계약 열을 맞췄습니다");
            }
        }
        for (const auto& m : missing) {
            auto it = std::find_if(rules.begin(), rules.end(), [&](const ColumnSchema& r) { return r.name == m; });
            if (it != rules.end() && it->not_null) {
                out_error = "필수(not_null) 계약 열이 데이터에 없습니다: " + m;
                return false;
            }
            out.warnings.push_back("데이터에 없는 계약 열: " + m);
        }
    } else {
        for (uint32_t c = 0; c < ncols; ++c) {
            if (!sh->columns[c].schema.has_contract()) continue;
            ColumnSchema rule = sh->columns[c].schema;
            rule.encrypted = false;
            map[c] = static_cast<int>(rules.size());
            rules.push_back(std::move(rule));
        }
    }
    for (uint32_t c = 0; c < ncols; ++c) {
        // Encrypted cells are never decrypted for a contract scan; they are skipped and masked
        if (map[c] >= 0 && sh->columns[c].schema.encrypted) {
            out.warnings.push_back("암호화된 열은 계약 검사에서 제외됩니다: " + sh->columns[c].schema.name);
            map[c] = -1;
        }
    }
    ContractValidator validator(rules);
    if (!validator.ok()) {
        out_error = validator.error();
        return false;
    }

    std::vector<uint64_t> bad_rows;
    std::vector<std::string_view> fields(rules.size());
    std::vector<std::string> raw(ncols), checked_text(ncols);
    for (uint64_t r = header_rows; r < sh->max_row; ++r) {
        bool any = false;
        for (uint32_t c = 0; c < ncols; ++c) {
            RawCellState st = capture_raw_state(target, CellCoord{r, c});
            raw[c] = st.exists ? st.raw_input : std::string();
            if (sh->columns[c].schema.encrypted && st.exists) raw[c] = "****";
            // A formula is judged by its current result; the quarantine keeps the formula text
            checked_text[c] = st.is_formula ? cell_input_text(st.value) : raw[c];
            any = any || st.exists;
        }
        if (!any) continue; // fully blank rows are layout, not records
        ++out.checked;
        std::fill(fields.begin(), fields.end(), std::string_view{});
        for (uint32_t c = 0; c < ncols; ++c)
            if (map[c] >= 0) fields[static_cast<size_t>(map[c])] = checked_text[c];
        auto reasons = validator.check_row(fields);
        if (reasons.empty()) {
            ++out.passed;
            continue;
        }
        QuarantineRow q;
        q.source_row = r + 1;
        for (size_t i = 0; i < reasons.size(); ++i) {
            q.reason += (i ? "; " : "") + reasons[i];
            auto colon = reasons[i].find(':');
            ++out.column_counts[reasons[i].substr(0, colon)];
        }
        q.fields = raw;
        out.rows.push_back(std::move(q));
        bad_rows.push_back(r);
    }
    out.quarantined = out.rows.size();
    if (!move_violations || bad_rows.empty()) return true;

    // One undo step: the snapshot is taken before both the deletion and the quarantine write
    auto snap = capture_snapshot();
    const size_t undo_depth = undo_stack_.size();
    if (!delete_rows(target, bad_rows, out_error)) return false;
    if (!write_quarantine(target, headers, out.rows, false, out_error)) return false;
    undo_stack_.resize(std::min(undo_stack_.size(), undo_depth));
    push_structural_undo(std::move(snap), "계약 위반 행 격리 (" + std::to_string(bad_rows.size()) + "행)");
    out.quarantine_sheet = quarantine_sheet_name(target);
    return true;
}

std::map<FullCellKey, CellValue> Workbook::simulate_overlay_recalc(
    const std::map<FullCellKey, RawCellState>& overlay,
    const std::vector<FullCellKey>& changed_keys) const {
    std::map<FullCellKey, CellValue> overlay_computed;
    DependencyGraph temp_dag = dag_;

    for (const auto& [k, st] : overlay) {
        if (st.is_formula) {
            auto cf = compile_formula(st.raw_input, k.sheet);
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
                cf = compile_formula(oit->second.raw_input, node.sheet);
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
    // Defined names first (their references are sheet-qualified; a name has no host sheet), so the
    // cells compiled below see the new definitions
    for (auto& [_, d] : names_) {
        std::string nf = fn(d.formula, std::string());
        if (nf != d.formula) {
            d.formula = std::move(nf);
            ++names_gen_;
        }
    }
    for (auto& sh : sheets_) {
        for (auto& rule : sh.cond_rules) if (rule.kind == CondKind::Formula) rule.criterion = fn(rule.criterion, sh.name);
        for (auto& col : sh.columns) {
            std::vector<std::pair<uint64_t, std::string>> changed;
            for (const auto& [r, f] : col.formulas_map()) {
                std::string nf = fn(f, sh.name);
                if (nf != f) changed.emplace_back(r, std::move(nf));
            }
            for (auto& [r, nf] : changed) {
                auto cf = compile_formula(nf, sh.name);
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
    snap->fx = fx_;
    snap->names = names_;
    return snap;
}

void Workbook::push_structural_undo(std::shared_ptr<WorkbookSnapshot> before, std::string label) {
    if (!before) {
        ++revision_;
        clear_undo_history();
        return;
    }
    undo_stack_.push_back(UndoEntry{{}, std::move(before), std::move(label)});
    redo_stack_.clear();
    if (undo_stack_.size() > 500) undo_stack_.erase(undo_stack_.begin());
    ++revision_;
}

void Workbook::restore_snapshot(WorkbookSnapshot&& snap) {
    sheets_ = std::move(snap.sheets);
    if (snap.fx) fx_ = std::move(*snap.fx);
    if (snap.names) {
        const bool changed = *snap.names != names_;
        names_ = std::move(*snap.names);
        if (changed) {
            recompile_named_formulas();
            return;
        }
    }
    rebuild_dag_and_recalc_all();
}

NameScope Workbook::name_scope(const std::string& host_sheet) const {
    NameScope scope;
    scope.host_sheet = host_sheet;
    scope.name_formula = [this](std::string_view upper) -> std::optional<std::string> {
        auto it = names_.find(std::string(upper));
        if (it == names_.end()) return std::nullopt;
        return it->second.formula;
    };
    scope.column_index = [this](std::string_view sheet, std::string_view column) -> std::optional<uint32_t> {
        const Sheet* sh = get_sheet(sheet);
        if (!sh) return std::nullopt;
        const int idx = sh->find_column_index(column);
        if (idx < 0) return std::nullopt;
        return static_cast<uint32_t>(idx);
    };
    return scope;
}

std::shared_ptr<const CompiledFormula> Workbook::compile_formula(std::string_view formula, const std::string& host_sheet) const {
    const NameScope scope = name_scope(host_sheet);
    return FormulaCompiler::compile(formula, &scope);
}

const DefinedName* Workbook::find_name(std::string_view name) const {
    auto it = names_.find(ascii_upper(name));
    return it == names_.end() ? nullptr : &it->second;
}

std::vector<DefinedName> Workbook::defined_names() const {
    std::vector<DefinedName> out;
    out.reserve(names_.size());
    for (const auto& [_, d] : names_) out.push_back(d);
    return out;
}

void Workbook::load_defined_names(std::vector<DefinedName> names, bool replace) {
    if (replace) names_.clear();
    for (auto& d : names) {
        if (!valid_defined_name(d.name)) continue;
        const std::string key = ascii_upper(d.name);
        if (!replace && names_.contains(key)) continue; // keep this workbook's own definition
        names_[key] = std::move(d);
    }
    ++names_gen_;
}

bool Workbook::define_name(const std::string& name_in, const std::string& formula_in, std::string& out_error, const std::string& comment) {
    const std::string name(trim_sv(name_in));
    if (!valid_defined_name(name)) {
        out_error = "'" + name + "' cannot be a name: start with a letter or _, no spaces, and not a cell address or function name";
        return false;
    }
    std::string formula(trim_sv(formula_in));
    if (formula.empty()) {
        out_error = "The name needs a value or formula";
        return false;
    }
    if (formula.front() != '=') formula = "=" + formula;
    // The definition must parse; a name may still refer to names that are defined later
    {
        auto cf = compile_formula(formula, sheets_.empty() ? std::string() : sheets_.front().name);
        if (!cf->compile_ok && cf->fail_code != ErrorCode::NameError &&
            cf->error_msg.find("must be called") == std::string::npos) {
            out_error = "Formula error: " + cf->error_msg;
            return false;
        }
    }
    DefinedName def{name, formula, comment};
    const std::string key = ascii_upper(name);
    if (auto it = names_.find(key); it != names_.end() && it->second == def) return true;
    auto snap = capture_snapshot();
    names_[key] = std::move(def);
    push_structural_undo(std::move(snap), "이름 정의: " + name);
    recompile_named_formulas();
    return true;
}

bool Workbook::remove_name(const std::string& name, std::string& out_error) {
    auto it = names_.find(ascii_upper(name));
    if (it == names_.end()) {
        out_error = "No such name: " + name;
        return false;
    }
    auto snap = capture_snapshot();
    names_.erase(it);
    push_structural_undo(std::move(snap), "이름 삭제: " + name);
    recompile_named_formulas();
    return true;
}

void Workbook::recompile_named_formulas() {
    ++names_gen_;
    // Drop the compiled form of every formula that reads a name or a structured reference (and of
    // formulas that failed on an unknown name); rebuild_dag_and_recalc_all compiles them again
    for (auto& sh : sheets_) {
        for (auto& col : sh.columns) {
            std::vector<std::pair<uint64_t, std::string>> stale;
            for (const auto& [r, f] : col.formulas_map()) {
                auto cf = col.get_compiled_formula(r);
                if (!cf || cf->uses_names) stale.emplace_back(r, f);
            }
            for (auto& [r, f] : stale) col.set_formula(r, std::move(f), nullptr);
        }
    }
    rebuild_dag_and_recalc_all();
}

void Workbook::set_fx_rates(ExchangeRateTable table, const std::string& label) {
    if (table == fx_) return;
    auto snap = capture_snapshot();
    fx_ = std::move(table);
    push_structural_undo(std::move(snap), label);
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
    for (auto& sh : sheets_) for (auto& p : sh.pivots) if (iequals(p.source_sheet,old_exact)) p.source_sheet=new_exact;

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
            for (auto& other : sheets_) std::erase_if(other.pivots,[&](const PivotTable& p){ return iequals(p.source_sheet,exact); });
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
    if (auto why = validate_contract_definition(new_schema)) {
        out_error = *why;
        return false;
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

    const std::string old_name = sh->columns[col_idx].schema.name;
    sh->columns[col_idx] = std::move(fresh);
    if (!iequals(old_name, new_schema.name)) {
        // Structured references (Sheet[Old], [@Old]) follow the renamed column, in cells, format
        // rules and defined names
        const std::string target = sh->name;
        auto rename = [&](std::string_view f, const std::string& host) {
            return formula_after_column_rename(f, host, target, old_name, new_schema.name);
        };
        rewrite_all_formulas(rename);
        for (auto& [_, d] : names_) d.formula = rename(d.formula, target);
        ++names_gen_;
    }
    push_structural_undo(std::move(snap), "Change column " + default_column_label(col_idx));
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::insert_rows(const std::string& sheet_name, uint64_t at_row, uint64_t count, std::string& out_error) {
    if (count == 0) return true;
    if (count > 10'000) {
        out_error = "Insert at most 10,000 rows at once";
        return false;
    }
    if (!can_shift_pivots(sheet_name,at_row,true,true,out_error)) return false;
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
        for (uint64_t k = 0; k < count; ++k)
            if (!col.insert_row(at_row, out_error)) {
                if (snap) restore_snapshot(std::move(*snap));
                return false;
            }
    }
    const std::string target = sh->name;
    rewrite_all_formulas([&](std::string_view f, const std::string& host) {
        return formula_after_row_insert(f, host, target, at_row, count);
    });
    for (uint64_t k = 0; k < count; ++k) shift_annotations_rows(*sh, at_row, true);
    sh->max_row = 0;
    for (const auto& col : sh->columns) {
        if (col.cell_count() > 0) {
            sh->max_row = std::max(sh->max_row, col.max_row_index() + 1);
        }
    }
    vc_.reject_pending_touching_sheet(target, "rows inserted; please re-propose");
    push_structural_undo(std::move(snap), count == 1 ? "Insert row " + std::to_string(at_row + 1)
                                                     : "Insert row " + std::to_string(at_row + 1) + "-" +
                                                           std::to_string(at_row + count));
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::delete_rows(const std::string& sheet_name, std::vector<uint64_t> rows, std::string& out_error) {
    std::sort(rows.begin(), rows.end(), std::greater<>());
    rows.erase(std::unique(rows.begin(), rows.end()), rows.end());
    if (rows.empty()) return true;
    if (rows.size() > 100'000) {
        out_error = "Delete at most 100,000 rows at once";
        return false;
    }
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    for (auto& col : sh->columns) {
        if (col.cell_count() > 2'000'000) {
            out_error = "Row deletion blocked on sheet with >2,000,000 occupied cells in a column";
            return false;
        }
    }
    if (!prepare_encrypted_columns(sh->name, out_error)) return false;

    auto snap = capture_snapshot();
    const std::string target = sh->name;
    for (uint64_t at_row : rows) {
        if (!can_shift_pivots(sheet_name, at_row, true, false, out_error)) return false; // nothing changed yet
    }
    const std::vector<uint64_t> asc(rows.rbegin(), rows.rend());
    auto is_deleted = [&](uint64_t r) { return std::binary_search(asc.begin(), asc.end(), r); };
    auto mapped = [&](uint64_t r) {
        return r - static_cast<uint64_t>(std::lower_bound(asc.begin(), asc.end(), r) - asc.begin());
    };

    // A formula rule's criterion is written for the top-left cell of its range. When that row is
    // deleted the rule now starts at the next surviving row, so re-anchor the criterion there
    // first; otherwise "=B2>100" became "=#REF!>100" for the whole remaining range.
    for (auto& rule : sh->cond_rules) {
        if (rule.kind != CondKind::Formula || !is_deleted(rule.start.row)) continue;
        uint64_t first = rule.start.row;
        while (first <= rule.end.row && is_deleted(first)) ++first;
        if (first > rule.end.row) continue; // the whole range goes away below
        rule.criterion = offset_formula(rule.criterion, static_cast<int64_t>(first - rule.start.row), 0);
    }

    // One pass per column and one formula rewrite for all rows (was: every row reparsed every formula)
    for (auto& col : sh->columns) {
        if (!col.delete_rows(asc, out_error)) {
            if (snap) restore_snapshot(std::move(*snap));
            return false;
        }
    }
    rewrite_all_formulas([&](std::string_view f, const std::string& host) {
        return formula_after_rows_delete(f, host, target, asc);
    });
    // Ranges (merges, rules, filter, panes, validations, charts, pivots) shift row by row from the
    // bottom; cell styles and row heights are remapped once
    for (uint64_t at_row : rows) shift_annotations_rows(*sh, at_row, false, false);
    {
        StyleMap moved;
        for (const auto& [cc, st] : sh->styles) {
            if (is_deleted(cc.row)) continue;
            moved.set(CellCoord{mapped(cc.row), cc.col}, st);
        }
        sh->styles = std::move(moved);
        std::map<uint64_t, uint32_t> heights;
        for (auto [r, h] : sh->row_heights) {
            if (!is_deleted(r)) heights[mapped(r)] = h;
        }
        sh->row_heights = std::move(heights);
    }
    sh->max_row = 0;
    for (const auto& col : sh->columns) {
        if (col.cell_count() > 0) {
            sh->max_row = std::max(sh->max_row, col.max_row_index() + 1);
        }
    }
    vc_.reject_pending_touching_sheet(target, "rows deleted; please re-propose");
    std::string label = "Delete row " + std::to_string(rows.back() + 1);
    if (rows.size() > 1) label += " (" + std::to_string(rows.size()) + ")";
    push_structural_undo(std::move(snap), label);
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::sort_sheet_by_column(const std::string& sheet_name, uint32_t col_idx, bool ascending, std::string& out_error, uint64_t first_row) {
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
    for (const auto& m : sh->merges)
        if (m.end.row >= first_row) {
            out_error = "Unmerge the sort range first";
            return false;
        }
    for (const auto& p : sh->pivots)
        if (p.output.end.row >= first_row) {
            out_error = "Sort the pivot source and refresh the table";
            return false;
        }
    if (sh->max_row <= first_row) return true;
    if (!prepare_encrypted_columns(sh->name, out_error)) return false;
    std::unordered_map<uint64_t, std::vector<std::pair<uint32_t, CellStyle>>> row_styles;
    for (const auto& [cc, st] : sh->styles) {
        if (cc.row >= first_row && cc.row < sh->max_row) row_styles[cc.row].emplace_back(cc.col, st);
    }

    struct RowPack {
        uint64_t orig_row = 0;
        CellValue key_val{};
        std::vector<RawCellState> raw_cells;
        std::vector<std::optional<EncryptedCellBlob>> blobs;
    };

    std::vector<RowPack> rows;
    rows.reserve(static_cast<size_t>(sh->max_row));
    const uint32_t ncols = static_cast<uint32_t>(sh->columns.size());

    for (uint64_t r = first_row; r < sh->max_row; ++r) {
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
        if (any_used || row_styles.count(r) || sh->row_heights.count(r)) {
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
        for (uint64_t r : sh->columns[c].occupied_rows()) {
            if (r >= first_row) sh->columns[c].clear_cell(r);
        }
    }
    sh->styles.erase_if([&](CellCoord cc, const CellStyle&) { return cc.row >= first_row && cc.row < sh->max_row; });
    // Row heights move with their rows too (they stayed at their old row numbers)
    std::map<uint64_t, uint32_t> old_heights;
    for (auto it = sh->row_heights.lower_bound(first_row); it != sh->row_heights.end() && it->first < sh->max_row;) {
        old_heights.insert(*it);
        it = sh->row_heights.erase(it);
    }

    for (uint64_t idx = 0; idx < rows.size(); ++idx) {
        RowPack& rp = rows[static_cast<size_t>(idx)];
        const uint64_t new_r = first_row + idx;
        if (auto rs = row_styles.find(rp.orig_row); rs != row_styles.end()) {
            for (const auto& [c, st] : rs->second) sh->styles.set(CellCoord{new_r, c}, st); // formatting moves with its row
        }
        if (auto h = old_heights.find(rp.orig_row); h != old_heights.end()) sh->row_heights[new_r] = h->second;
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
                auto cf = compile_formula(nf, sh->name);
                col.set_formula(new_r, std::move(nf), std::move(cf));
            } else {
                col.set_value(new_r, st.value);
            }
        }
    }

    sh->max_row = first_row + rows.size();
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
    const std::string& message, const CellStyles& styles, const std::vector<std::pair<uint64_t, uint32_t>>& row_heights) {
    EditResult res;
    if (edits.empty() && styles.empty() && row_heights.empty()) return res;
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        res.ok = false;
        res.value = CellValue::from_error(ErrorCode::Ref);
        res.error = "Sheet not found: " + sheet_name;
        return res;
    }
    if (sh->layer_link.read_only) {
        res.ok = false;
        res.value = CellValue::from_error(ErrorCode::SecurityBlocked);
        res.error = "Sheet '" + sh->name + "' is a read-only Raw snapshot (edit the _Tidy_ sheet instead)";
        return res;
    }

    uint32_t max_col = 0;
    for (const auto& [coord, _] : edits) {
        for (const auto& p : sh->pivots)
            if (p.output.contains(coord)) {
                res.ok = false;
                res.error = "Edit the pivot source and refresh the table";
                return res;
            }
        if (const auto* m = sh->merge_at(coord); m && coord != m->start) {
            res.ok = false;
            res.error = "Edit the top-left cell of the merged range";
            return res;
        }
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
            auto cf = compile_formula(trimmed, sh->name);
            if (!cf->compile_ok) {
                res.ok = false;
                res.value = CellValue::from_error(ErrorCode::ValueError);
                res.error = "Cell " + coord.to_a1() + ": " + cf->error_msg;
                return res;
            }
        } else if (!trimmed.empty()) {
            auto pr = col.schema.encrypted ? parse_strict_value(raw,col.schema.type,col.schema.unit) : parse_cell_input(raw,col.schema.type,col.schema.unit);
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

    // Apply every edit first and recalculate the union of their dependents once at the end
    std::vector<FullCellKey> deferred;
    struct DeferGuard {
        Workbook& wb;
        std::vector<FullCellKey>& roots;
        ~DeferGuard() {
            wb.deferred_recalc_ = nullptr;
            if (!roots.empty()) wb.recalc_with_spills(std::move(roots));
        }
    };
    std::optional<DeferGuard> defer;
    if (!deferred_recalc_) {
        deferred_recalc_ = &deferred;
        defer.emplace(DeferGuard{*this, deferred});
    }

    for (const auto& [coord, raw] : edits) {
        RawCellState before = capture_raw_state(sh->name, coord);
        const std::string before_blob_hash = (coord.col < sh->columns.size() && sh->columns[coord.col].schema.encrypted)
            ? hash_encrypted_blob(sh->columns[coord.col].get_encrypted_blob(coord.row))
            : std::string{};
        std::optional<EncryptedCellBlob> before_blob;
        if (coord.col < sh->columns.size() && sh->columns[coord.col].schema.encrypted) {
            if (const auto* b = sh->columns[coord.col].get_encrypted_blob(coord.row)) before_blob = *b;
        }
        auto er = set_cell(sh->name, coord, raw, author, "human", "", false);
        if (!er.ok) {
            // Roll back what was applied so far: the batch is all-or-nothing
            for (auto it = undo_changes.rbegin(); it != undo_changes.rend(); ++it) {
                set_cell(it->sheet, it->coord, it->before.exists ? it->before.raw_input : "", author, "human_undo", "", false);
            }
            res = er;
            return res; // the guard recalculates what the rollback touched
        }
        RawCellState after = capture_raw_state(sh->name, coord);
        if (sh->columns[coord.col].schema.encrypted) {
            undo_changes.push_back(encrypted_undo_change(*sh, coord, before, after, before_blob));
        } else {
            undo_changes.push_back(CellChange{sh->name, coord, before, after});
        }

        const Column& col = sh->columns[coord.col];
        CellChange ch{sh->name, coord, before, after};
        if (col.schema.encrypted) {
            redact_state(ch.before);
            redact_state(ch.after);
            ch.encrypted = true;
            ch.before_hash = before_blob_hash;
            ch.after_hash = hash_encrypted_blob(col.get_encrypted_blob(coord.row));
        }
        commit_changes.push_back(std::move(ch));
        res.value = er.value;
    }
    defer.reset(); // recalculate now, before reading the last formula's result
    if (!edits.empty()) {
        const auto& [last, last_raw] = edits.back();
        const std::string_view t = trim_sv(last_raw);
        if (!t.empty() && t.front() == '=') res.value = sh->columns[last.col].get_value(last.row);
    }

    UndoEntry transaction{std::move(undo_changes), nullptr, message};
    transaction.sheet = sh->name;
    for (const auto& [coord, style] : styles) {
        const CellStyle* cur = sh->styles.get(coord);
        transaction.styles.push_back({coord, cur ? *cur : CellStyle{}, style});
        if (style.is_default()) sh->styles.erase(coord);
        else sh->styles.set(coord, style);
    }
    for (auto [row, height] : row_heights) {
        if (height == Sheet::kDefaultRowHeight) height = 0;
        if (height) height = std::clamp<uint32_t>(height, 8, 600);
        auto it = sh->row_heights.find(row);
        const uint32_t before = it == sh->row_heights.end() ? 0 : it->second;
        if (before == height) continue;
        transaction.heights.push_back({row, before, height});
        if (height) sh->row_heights[row] = height;
        else sh->row_heights.erase(row);
    }
    ++revision_;
    undo_stack_.push_back(std::move(transaction));
    redo_stack_.clear();
    res.commit_id = vc_.record_commit("main", author, "human", message, std::move(commit_changes));
    return res;
}

void Workbook::freeze_panes(const std::string& sheet, CellCoord split) {
    auto* sh = get_sheet(sheet);
    if (!sh) return;
    CellCoord old{sh->frozen_rows, sh->frozen_cols};
    if (old == split) return;
    UndoEntry tx{{}, nullptr, "틀 고정 변경"};
    tx.sheet = sheet;
    tx.panes = std::pair{old, split};
    sh->frozen_rows = split.row;
    sh->frozen_cols = split.col;
    undo_stack_.push_back(std::move(tx));
    redo_stack_.clear();
    ++revision_;
}

void Workbook::resize_column(const std::string& sheet, uint32_t col, uint32_t width) {
    auto* sh = get_sheet(sheet);
    if (!sh || col >= sh->columns.size()) return;
    auto& current = sh->columns[col].schema.width_px;
    if (current == width) return;
    UndoEntry tx{{}, nullptr, "열 너비 변경"};
    tx.sheet = sheet;
    tx.width = WidthChange{col, current, width};
    current = width;
    undo_stack_.push_back(std::move(tx));
    redo_stack_.clear();
    ++revision_;
}

bool Workbook::merge_last_undo_steps() {
    if (undo_stack_.size() < 2) return false;
    UndoEntry& later = undo_stack_.back();
    UndoEntry& earlier = undo_stack_[undo_stack_.size() - 2];
    auto plain = [](const UndoEntry& e) { return !e.snapshot && e.changes.empty() && !e.width && !e.panes; };
    if (!plain(earlier) || !plain(later) || earlier.sheet != later.sheet) return false;
    earlier.styles.insert(earlier.styles.end(), later.styles.begin(), later.styles.end());
    earlier.heights.insert(earlier.heights.end(), later.heights.begin(), later.heights.end());
    undo_stack_.pop_back();
    return true;
}

void Workbook::resize_rows(const std::string& sheet, const std::vector<std::pair<uint64_t, uint32_t>>& heights) {
    auto* sh = get_sheet(sheet);
    if (!sh) return;
    UndoEntry tx{{}, nullptr, "행 높이 변경"};
    tx.sheet = sheet;
    for (auto [row, height] : heights) {
        if (height == Sheet::kDefaultRowHeight) height = 0;
        if (height) height = std::clamp<uint32_t>(height, 8, 600);
        auto it = sh->row_heights.find(row);
        uint32_t before = it == sh->row_heights.end() ? 0 : it->second;
        if (before == height) continue;
        tx.heights.push_back({row, before, height});
        if (height) sh->row_heights[row] = height;
        else sh->row_heights.erase(row);
    }
    if (tx.heights.empty()) return;
    undo_stack_.push_back(std::move(tx));
    redo_stack_.clear();
    ++revision_;
}

static void replay_formatting(Sheet* sheet, const UndoEntry& tx, bool forward) {
    if (!sheet) return;
    if (tx.panes) {
        auto split = forward ? tx.panes->second : tx.panes->first;
        sheet->frozen_rows = split.row;
        sheet->frozen_cols = split.col;
    }
    if (tx.width && tx.width->col < sheet->columns.size())
        sheet->columns[tx.width->col].schema.width_px = forward ? tx.width->after : tx.width->before;
    for (const auto& h : tx.heights) {
        auto value = forward ? h.after : h.before;
        if (value) sheet->row_heights[h.row] = value;
        else sheet->row_heights.erase(h.row);
    }
    for (const auto& change : tx.styles) {
        const auto& style = forward ? change.after : change.before;
        if (style.is_default())
            sheet->styles.erase(change.coord);
        else
            sheet->styles.set(change.coord, style);
    }
}

void Workbook::push_cell_undo(std::vector<CellChange> changes, std::string label) {
    if (changes.empty()) return;
    undo_stack_.push_back(UndoEntry{std::move(changes), nullptr, std::move(label)});
    redo_stack_.clear();
}

CellChange Workbook::encrypted_undo_change(const Sheet& sh, CellCoord coord, RawCellState before, RawCellState after,
                                           std::optional<EncryptedCellBlob> before_blob) const {
    redact_state(before);
    redact_state(after);
    CellChange ch{sh.name, coord, std::move(before), std::move(after), true};
    ch.blob_undo = true;
    ch.before_blob = std::move(before_blob);
    if (coord.col < sh.columns.size()) {
        if (const auto* b = sh.columns[coord.col].get_encrypted_blob(coord.row)) ch.after_blob = *b;
    }
    return ch;
}

bool Workbook::restore_cell_blob(const std::string& sheet, CellCoord coord, const std::optional<EncryptedCellBlob>& blob) {
    Sheet* sh = get_sheet(sheet);
    if (!sh || coord.col >= sh->columns.size()) return false;
    Column& col = sh->columns[coord.col];
    if (!col.schema.encrypted) return false; // the column was decrypted since: the ciphertext no longer fits
    col.clear_cell(coord.row);
    if (blob) {
        col.set_encrypted_blob(coord.row, *blob);
        sh->max_row = std::max(sh->max_row, coord.row + 1);
    }
    recalc_with_spills({FullCellKey{sh->name, coord}});
    return true;
}

bool Workbook::undo(const std::string& author) {
    if (undo_stack_.empty()) return false;
    UndoEntry tx = std::move(undo_stack_.back());
    undo_stack_.pop_back();

    if (tx.snapshot) {
        auto current = std::make_shared<WorkbookSnapshot>();
        current->sheets = std::move(sheets_);
        current->fx = fx_;
        sheets_.clear();
        restore_snapshot(std::move(*tx.snapshot));
        redo_stack_.push_back(UndoEntry{{}, std::move(current), std::move(tx.label)});
        vc_.record_commit("main", author, "human_undo", "Undo: " + redo_stack_.back().label, {});
        return true;
    }

    std::vector<CellChange> commit_changes;
    for (auto it = tx.changes.rbegin(); it != tx.changes.rend(); ++it) {
        if (it->blob_undo) {
            if (!restore_cell_blob(it->sheet, it->coord, it->before_blob)) {
                undo_stack_.push_back(std::move(tx));
                return false;
            }
            commit_changes.push_back(CellChange{it->sheet, it->coord, it->after, it->before, true});
            continue;
        }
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
    replay_formatting(get_sheet(tx.sheet), tx, false);
    ++revision_;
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
        current->fx = fx_;
        sheets_.clear();
        restore_snapshot(std::move(*tx.snapshot));
        undo_stack_.push_back(UndoEntry{{}, std::move(current), std::move(tx.label)});
        vc_.record_commit("main", author, "human_redo", "Redo: " + undo_stack_.back().label, {});
        return true;
    }

    std::vector<CellChange> commit_changes;
    for (const auto& ch : tx.changes) {
        if (ch.blob_undo) {
            if (!restore_cell_blob(ch.sheet, ch.coord, ch.after_blob)) {
                redo_stack_.push_back(std::move(tx));
                return false;
            }
            commit_changes.push_back(CellChange{ch.sheet, ch.coord, ch.before, ch.after, true});
            continue;
        }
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
    replay_formatting(get_sheet(tx.sheet), tx, true);
    ++revision_;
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
        sh.spills.clear();
        for (auto& col : sh.columns) col.clear_all_spills();
    }
    for (auto& sh : sheets_) {
        for (uint32_t c = 0; c < sh.columns.size(); ++c) {
            Column& col = sh.columns[c];
            std::vector<std::pair<uint64_t, std::shared_ptr<const CompiledFormula>>> recompiled;
            for (const auto& [r, fstr] : col.formulas_map()) {
                auto cf = col.get_compiled_formula(r);
                if (!cf || cf->uses_names) { // names and columns may have changed since it was compiled
                    cf = compile_formula(fstr, sh.name);
                    recompiled.emplace_back(r, cf);
                }
                FullCellKey fkey{sh.name, CellCoord{r, c}};
                if (!cf->compile_ok) {
                    // Still a node, so it evaluates to its error (#NAME? after a name is deleted)
                    dag_.set_formula_deps(fkey, {}, {});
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
    if (all_formula_nodes.empty()) {
        ++revision_;
        return;
    }
    recalc_with_spills(std::move(all_formula_nodes));
}

// ============================================================================
// Columns
// ============================================================================
namespace {

// Adjusts an inclusive [lo, hi] span for an insert/delete of one line at `at`; nullopt = span deleted
std::optional<std::pair<uint64_t, uint64_t>> shift_span(uint64_t lo, uint64_t hi, uint64_t at, bool insert) {
    if (insert) {
        if (lo >= at) ++lo;
        if (hi >= at) ++hi;
        return std::make_pair(lo, hi);
    }
    if (lo == at && hi == at) return std::nullopt;
    if (lo > at) --lo;
    if (hi >= at && hi > 0 && (hi > at || lo < at)) --hi;
    if (hi < lo) return std::nullopt;
    return std::make_pair(lo, hi);
}

} // namespace

bool Workbook::can_shift_pivots(const std::string& name, uint64_t at, bool row, bool insert, std::string& error) const {
    for (const auto& sh : sheets_)
        for (const auto& p : sh.pivots) {
            auto start = row ? p.output.start.row : p.output.start.col;
            auto end = row ? p.output.end.row : p.output.end.col;
            if (iequals(sh.name, name) && at <= end && (at > start || (!insert && at == start))) {
                error = "Cannot change part of a pivot table";
                return false;
            }
            if (!insert && iequals(p.source_sheet, name) &&
                (row ? at == p.source.start.row || (p.source.end.row == p.source.start.row + 1 && at == p.source.end.row)
                     : at == p.group_col || at == p.value_col)) {
                error = "This row or field is required by a pivot table";
                return false;
            }
        }
    return true;
}

void Workbook::shift_annotations_rows(Sheet& sh, uint64_t at, bool insert, bool move_cell_formats) {
    {
        std::map<CellCoord, std::string> moved_map;
        for (auto& [cc, v] : sh.notes) {
            if (!insert && cc.row == at) continue;
            CellCoord n = cc;
            if (insert && cc.row >= at) ++n.row;
            if (!insert && cc.row > at) --n.row;
            moved_map[n] = std::move(v);
        }
        sh.notes = std::move(moved_map);
    }
    {
        std::map<CellCoord, std::string> moved_map;
        for (auto& [cc, v] : sh.links) {
            if (!insert && cc.row == at) continue;
            CellCoord n = cc;
            if (insert && cc.row >= at) ++n.row;
            if (!insert && cc.row > at) --n.row;
            moved_map[n] = std::move(v);
        }
        sh.links = std::move(moved_map);
    }
    {
        std::set<uint64_t> moved_hidden;
        for (uint64_t h : sh.hidden_rows) {
            if (!insert && h == at) continue;
            moved_hidden.insert(insert && h >= at ? h + 1 : !insert && h > at ? h - 1 : h);
        }
        sh.hidden_rows = std::move(moved_hidden);
    }
    for (auto& owner : sheets_) {
        std::erase_if(owner.pivots, [&](PivotTable& p) {
            if (iequals(p.source_sheet, sh.name)) {
                auto span = shift_span(p.source.start.row, p.source.end.row, at, insert);
                if (!span) return true;
                if (span->first == span->second) return true;
                p.source.start.row = static_cast<decltype(p.source.start.row)>(span->first);
                p.source.end.row = static_cast<decltype(p.source.end.row)>(span->second);
            }
            if (&owner == &sh) {
                if (at > p.output.start.row && at <= p.output.end.row) return true;
                if (!insert && at == p.output.start.row) return true;
                auto span = shift_span(p.output.start.row, p.output.end.row, at, insert);
                if (!span) return true;
                p.output.start.row = static_cast<decltype(p.output.start.row)>(span->first);
                p.output.end.row = static_cast<decltype(p.output.end.row)>(span->second);
            }
            return false;
        });
    }
    if (move_cell_formats) {
        StyleMap moved;
        for (const auto& [cc, st] : sh.styles) {
            if (!insert && cc.row == at) continue;
            CellCoord n = cc;
            if (insert && cc.row >= at) ++n.row;
            if (!insert && cc.row > at) --n.row;
            moved.set(n, st);
        }
        sh.styles = std::move(moved);
    }

    std::erase_if(sh.merges, [&](CellBlock& m) {
        auto span = shift_span(m.start.row, m.end.row, at, insert);
        if (!span) return true;
        m.start.row = static_cast<decltype(m.start.row)>(span->first);
        m.end.row = static_cast<decltype(m.end.row)>(span->second);
        return m.start == m.end;
    });
    std::vector<CondRule> rules;
    for (auto r : sh.cond_rules) {
        auto span = shift_span(r.start.row, r.end.row, at, insert);
        if (!span) continue;
        r.start.row = span->first;
        r.end.row = span->second;
        rules.push_back(std::move(r));
    }
    sh.cond_rules = std::move(rules);

    if (sh.filter.active) {
        if (insert && at <= sh.filter.header_row) ++sh.filter.header_row;
        else if (!insert && at == sh.filter.header_row) sh.filter = AutoFilter{};
        else if (!insert && at < sh.filter.header_row) --sh.filter.header_row;
    }
    // Frozen panes keep covering the same rows (Excel grows/shrinks the pane)
    if (at < sh.frozen_rows) {
        if (insert) ++sh.frozen_rows;
        else --sh.frozen_rows;
    }
    if (move_cell_formats) {
        std::map<uint64_t, uint32_t> heights;
        for (auto [r, h] : sh.row_heights) {
            if (!insert && r == at) continue;
            heights[insert && r >= at ? r + 1 : !insert && r > at ? r - 1 : r] = h;
        }
        sh.row_heights = std::move(heights);
    }
    std::erase_if(sh.validations, [&](DataValidation& v) {
        auto span = shift_span(v.range.start.row, v.range.end.row, at, insert);
        if (!span) return true;
        v.range.start.row = span->first;
        v.range.end.row = span->second;
        return false;
    });

    std::vector<ChartSpec> charts;
    for (auto c : sh.charts) {
        auto span = shift_span(c.data_start.row, c.data_end.row, at, insert);
        if (!span) continue;
        c.data_start.row = span->first;
        c.data_end.row = span->second;
        if (insert && c.anchor.row >= at) ++c.anchor.row;
        if (!insert && c.anchor.row > at) --c.anchor.row;
        charts.push_back(std::move(c));
    }
    sh.charts = std::move(charts);
}

void Workbook::shift_annotations_cols(Sheet& sh, uint32_t at, bool insert) {
    {
        std::map<CellCoord, std::string> moved_map;
        for (auto& [cc, v] : sh.notes) {
            if (!insert && cc.col == at) continue;
            CellCoord n = cc;
            if (insert && cc.col >= at) ++n.col;
            if (!insert && cc.col > at) --n.col;
            moved_map[n] = std::move(v);
        }
        sh.notes = std::move(moved_map);
    }
    {
        std::map<CellCoord, std::string> moved_map;
        for (auto& [cc, v] : sh.links) {
            if (!insert && cc.col == at) continue;
            CellCoord n = cc;
            if (insert && cc.col >= at) ++n.col;
            if (!insert && cc.col > at) --n.col;
            moved_map[n] = std::move(v);
        }
        sh.links = std::move(moved_map);
    }
    {
        std::set<uint32_t> moved_hidden;
        for (uint32_t h : sh.hidden_cols) {
            if (!insert && h == at) continue;
            moved_hidden.insert(insert && h >= at ? h + 1 : !insert && h > at ? h - 1 : h);
        }
        sh.hidden_cols = std::move(moved_hidden);
    }
    for (auto& owner : sheets_) {
        std::erase_if(owner.pivots, [&](PivotTable& p) {
            if (iequals(p.source_sheet, sh.name)) {
                auto span = shift_span(p.source.start.col, p.source.end.col, at, insert);
                if (!span) return true;
                if (!insert && (at == p.group_col || at == p.value_col)) return true;
                if (insert && at <= p.group_col) ++p.group_col;
                if (!insert && at < p.group_col) --p.group_col;
                if (insert && at <= p.value_col) ++p.value_col;
                if (!insert && at < p.value_col) --p.value_col;
                p.source.start.col = static_cast<decltype(p.source.start.col)>(span->first);
                p.source.end.col = static_cast<decltype(p.source.end.col)>(span->second);
            }
            if (&owner == &sh) {
                if (at > p.output.start.col && at <= p.output.end.col) return true;
                if (!insert && at == p.output.start.col) return true;
                auto span = shift_span(p.output.start.col, p.output.end.col, at, insert);
                if (!span) return true;
                p.output.start.col = static_cast<decltype(p.output.start.col)>(span->first);
                p.output.end.col = static_cast<decltype(p.output.end.col)>(span->second);
            }
            return false;
        });
    }
    StyleMap moved;
    for (const auto& [cc, st] : sh.styles) {
        if (!insert && cc.col == at) continue;
        CellCoord n = cc;
        if (insert && cc.col >= at) ++n.col;
        if (!insert && cc.col > at) --n.col;
        moved.set(n, st);
    }
    sh.styles = std::move(moved);

    std::erase_if(sh.merges, [&](CellBlock& m) {
        auto span = shift_span(m.start.col, m.end.col, at, insert);
        if (!span) return true;
        m.start.col = static_cast<decltype(m.start.col)>(span->first);
        m.end.col = static_cast<decltype(m.end.col)>(span->second);
        return m.start == m.end;
    });
    std::vector<CondRule> rules;
    for (auto r : sh.cond_rules) {
        auto span = shift_span(r.start.col, r.end.col, at, insert);
        if (!span) continue;
        r.start.col = static_cast<uint32_t>(span->first);
        r.end.col = static_cast<uint32_t>(span->second);
        rules.push_back(std::move(r));
    }
    sh.cond_rules = std::move(rules);

    if (sh.filter.active) {
        auto span = shift_span(sh.filter.c0, sh.filter.c1, at, insert);
        if (!span) {
            sh.filter = AutoFilter{};
        } else {
            sh.filter.c0 = static_cast<uint32_t>(span->first);
            sh.filter.c1 = static_cast<uint32_t>(span->second);
            std::map<uint32_t, std::string> crit;
            for (auto& [c, t] : sh.filter.criteria) {
                if (!insert && c == at) continue;
                uint32_t nc = c;
                if (insert && c >= at) ++nc;
                if (!insert && c > at) --nc;
                crit[nc] = t;
            }
            std::map<uint32_t, FilterClause> second;
            for (const auto& [c, t] : sh.filter.second) {
                if (!insert && c == at) continue;
                second[insert && c >= at ? c + 1 : !insert && c > at ? c - 1 : c] = t;
            }
            decltype(sh.filter.values) values;
            for (auto& [c, set] : sh.filter.values)
                if (insert || c != at) values[insert && c>=at ? c+1 : !insert && c>at ? c-1 : c] = std::move(set);
            sh.filter.values = std::move(values);
            sh.filter.second = std::move(second);
            sh.filter.criteria = std::move(crit);
        }
    }
    if (at < sh.frozen_cols) {
        if (insert) ++sh.frozen_cols;
        else --sh.frozen_cols;
    }
    std::erase_if(sh.validations, [&](DataValidation& v) {
        auto span = shift_span(v.range.start.col, v.range.end.col, at, insert);
        if (!span) return true;
        v.range.start.col = static_cast<uint32_t>(span->first);
        v.range.end.col = static_cast<uint32_t>(span->second);
        return false;
    });

    std::vector<ChartSpec> charts;
    for (auto c : sh.charts) {
        auto span = shift_span(c.data_start.col, c.data_end.col, at, insert);
        if (!span) continue;
        c.data_start.col = static_cast<uint32_t>(span->first);
        c.data_end.col = static_cast<uint32_t>(span->second);
        if (insert && c.anchor.col >= at) ++c.anchor.col;
        if (!insert && c.anchor.col > at) --c.anchor.col;
        charts.push_back(std::move(c));
    }
    sh.charts = std::move(charts);
}

bool Workbook::insert_columns(const std::string& sheet_name, uint32_t at_col, uint32_t count, std::string& out_error) {
    if (count == 0) return true;
    if (!can_shift_pivots(sheet_name,at_col,false,true,out_error)) return false;
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    if (sh->columns.size() + count > 1024) {
        out_error = "Column limit (1024) reached";
        return false;
    }
    if (!prepare_encrypted_columns(sh->name, out_error)) return false;
    at_col = std::min<uint32_t>(at_col, static_cast<uint32_t>(sh->columns.size()));

    auto snap = capture_snapshot();
    const std::string target = sh->name;
    for (uint32_t k = 0; k < count; ++k) {
        sh->columns.insert(sh->columns.begin() + at_col,
                           Column(ColumnSchema{default_column_label(at_col), StrongType::Any, Unit{}, false, "", 110}));
        // Columns that were simply named after their letter keep matching their new position
        for (uint32_t i = at_col + 1; i < sh->columns.size(); ++i) {
            if (sh->columns[i].schema.name == default_column_label(i - 1)) sh->columns[i].schema.name = default_column_label(i);
        }
        shift_annotations_cols(*sh, at_col, true);
    }
    for (uint32_t k = 0; k < count; ++k) sh->columns[at_col + k].schema.name = default_column_label(at_col + k);
    rewrite_all_formulas([&](std::string_view f, const std::string& host) {
        return formula_after_col_insert(f, host, target, at_col, count);
    });
    vc_.reject_pending_touching_sheet(target, "columns inserted; please re-propose");
    push_structural_undo(std::move(snap), count == 1 ? "Insert column " + default_column_label(at_col)
                                                     : "Insert column " + default_column_label(at_col) + "-" +
                                                           default_column_label(at_col + count - 1));
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::delete_columns(const std::string& sheet_name, uint32_t at_col, uint32_t count, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh || at_col >= sh->columns.size() || count == 0) {
        out_error = "Invalid sheet or column index";
        return false;
    }
    count = std::min<uint32_t>(count, static_cast<uint32_t>(sh->columns.size()) - at_col);
    if (sh->columns.size() <= count) {
        out_error = "Cannot delete the last column";
        return false;
    }
    for (uint32_t k = 0; k < count; ++k)
        if (!can_shift_pivots(sheet_name, at_col + k, false, false, out_error)) return false;
    if (!prepare_encrypted_columns(sh->name, out_error)) return false;

    auto snap = capture_snapshot();
    const std::string target = sh->name;
    for (uint32_t k = 0; k < count; ++k) {
        sh->columns.erase(sh->columns.begin() + at_col);
        for (uint32_t i = at_col; i < sh->columns.size(); ++i) {
            if (sh->columns[i].schema.name == default_column_label(i + 1)) sh->columns[i].schema.name = default_column_label(i);
        }
        rewrite_all_formulas([&](std::string_view f, const std::string& host) {
            return formula_after_col_delete(f, host, target, at_col, 1);
        });
        shift_annotations_cols(*sh, at_col, false);
    }
    sh->max_row = 0;
    for (const auto& col : sh->columns) {
        if (col.cell_count() > 0) sh->max_row = std::max(sh->max_row, col.max_row_index() + 1);
    }
    vc_.reject_pending_touching_sheet(target, "columns deleted; please re-propose");
    push_structural_undo(std::move(snap), "Delete column " + default_column_label(at_col));
    rebuild_dag_and_recalc_all();
    return true;
}

// ============================================================================
// Formatting & conditional formatting
// ============================================================================
const CellStyle* Workbook::cell_style(std::string_view sheet_name, CellCoord coord) const {
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh) return nullptr;
    return sh->styles.get(coord);
}

bool Workbook::apply_style(const std::string& sheet_name, CellCoord s, CellCoord e,
                           const std::function<void(CellStyle&)>& mutate, const std::string& label, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    const uint64_t cells = (e.row - s.row + 1) * static_cast<uint64_t>(e.col - s.col + 1);
    if (cells > 2'000'000) {
        out_error = "Formatting is limited to 2,000,000 cells at once";
        return false;
    }
    // Undo keeps only the cells whose format changed (was: a copy of the whole workbook for
    // every Bold click)
    UndoEntry tx{{}, nullptr, label};
    tx.sheet = sh->name;
    for (uint64_t r = s.row; r <= e.row; ++r) {
        for (uint32_t c = s.col; c <= e.col; ++c) {
            CellCoord cc{r, c};
            CellStyle before;
            if (const CellStyle* cur = sh->styles.get(cc)) before = *cur;
            CellStyle st = before;
            mutate(st);
            if (st == before) continue;
            if (st.is_default()) sh->styles.erase(cc);
            else sh->styles.set(cc, st);
            tx.styles.push_back({cc, std::move(before), std::move(st)});
        }
    }
    if (tx.styles.empty()) return true;
    undo_stack_.push_back(std::move(tx));
    redo_stack_.clear();
    if (undo_stack_.size() > 500) undo_stack_.erase(undo_stack_.begin());
    ++revision_;
    return true;
}

bool Workbook::clear_formatting(const std::string& sheet_name, CellCoord s, CellCoord e, std::string& out_error) {
    return apply_style(sheet_name, s, e, [](CellStyle& st) { st = CellStyle{}; }, "Clear formatting", out_error);
}

bool Workbook::record_cell_macro(const std::string& sheet, CellBlock range, const std::string& name, std::string& error) {
    Sheet* sh = get_sheet(sheet);
    if (!sh || name.empty() || range.end.col >= 1024 || range.end.col < range.start.col || range.end.row < range.start.row ||
        range.end.row - range.start.row >= 10000 || (range.end.row - range.start.row + 1) * (range.end.col - range.start.col + 1) > 10000) {
        error = "Select up to 10,000 cells and enter a macro name";
        return false;
    }
    CellMacro macro{range.start, range.end.col - range.start.col + 1};
    for (uint64_t i = 0; i <= range.end.row - range.start.row; ++i) {
        for (uint32_t c = range.start.col; c <= range.end.col; ++c) {
            if (c < sh->columns.size() && sh->columns[c].schema.encrypted) {
                error = "Encrypted inputs cannot be recorded";
                return false;
            }
            auto raw = capture_raw_state(sheet, {range.start.row + i, c});
            macro.inputs.push_back(raw.exists ? raw.raw_input : "");
        }
    }
    auto snap = capture_snapshot();
    sh->macros[name] = std::move(macro);
    push_structural_undo(std::move(snap), "Record cell macro");
    return true;
}
EditResult Workbook::run_cell_macro(const std::string& sheet, const std::string& name, CellCoord target) {
    auto* sh = get_sheet(sheet);
    if (!sh || !sh->macros.contains(name)) return {false, {}, "Unknown cell macro"};
    const auto& macro = sh->macros.at(name);
    if (!macro.columns || macro.inputs.empty() || macro.inputs.size() > 10000 || target.col >= 1024 || macro.columns > 1024 - target.col ||
        target.row > kWholeColumnLastRow || macro.inputs.size() / macro.columns > kWholeColumnLastRow - target.row + 1)
        return {false, {}, "Macro exceeds worksheet limits"};
    std::vector<std::pair<CellCoord, std::string>> edits;
    for (size_t i = 0; i < macro.inputs.size(); ++i) {
        auto input = macro.inputs[i];
        if (input.starts_with('='))
            input = offset_formula(input, int64_t(target.row) - int64_t(macro.origin.row), int64_t(target.col) - macro.origin.col);
        edits.emplace_back(CellCoord{target.row + i / macro.columns, target.col + uint32_t(i % macro.columns)}, std::move(input));
    }
    return set_cells_batch(sheet, edits, "human", "Run macro " + name);
}

CellValue PivotGroup::result(PivotOp op) const {
    if (op == PivotOp::Count) return CellValue::from_int(static_cast<int64_t>(present));
    if (op == PivotOp::Average && !numbers) return CellValue::from_error(ErrorCode::DivZero);
    return CellValue::from_double(op == PivotOp::Average ? total / numbers : total);
}

bool Workbook::pivot_data(const PivotTable& p, PivotData& data, std::string& error) const {
    const auto* src = get_sheet(p.source_sheet);
    if (!src || p.source.start.row >= p.source.end.row || p.source.end.row - p.source.start.row > 1048575 ||
        p.source.end.col >= (src ? src->columns.size() : 0) || p.group_col == p.value_col ||
        !p.source.contains({p.source.start.row, p.group_col}) || !p.source.contains({p.source.start.row, p.value_col})) {
        error = "Invalid pivot source or fields";
        return false;
    }
    for (uint32_t c = p.source.start.col; c <= p.source.end.col; ++c) {
        if (src->columns[c].schema.encrypted) {
            error = "Pivot sources must use unencrypted columns";
            return false;
        }
    }
    if ((p.source.end.row - p.source.start.row) * (uint64_t(p.source.end.col) - p.source.start.col + 1) > 2000000) {
        error = "Pivot cache exceeds 2,000,000 source cells";
        return false;
    }
    data = {};
    std::map<std::pair<size_t, std::string>, size_t> index;
    for (uint64_t r = p.source.start.row + 1; r <= p.source.end.row; ++r) {
        auto label = src->columns[p.group_col].get_value(r);
        auto value = src->columns[p.value_col].get_value(r);
        auto key = label.is_numeric() ? std::make_pair(size_t(0), format_double_roundtrip(*label.as_double()))
                                      : std::make_pair(label.data.index() + 1, label.to_storage_string(false));
        auto [it, inserted] = index.emplace(std::move(key), data.groups.size());
        if (inserted) data.groups.push_back({label});
        for (auto* group : {&data.groups[it->second], &data.grand}) {
            if (!value.is_empty()) ++group->present;
            if (value.is_numeric()) {
                group->total += *value.as_double();
                ++group->numbers;
            }
        }
    }
    return true;
}

namespace {
bool write_pivot_output(Sheet& sheet, PivotTable& p, const PivotData& data, std::string& error) {
    const auto start = p.output.start;
    if (start.col >= 1023 || start.row > 1048575 || data.groups.size() + 2 > 1048576 - start.row) {
        error = "Pivot result exceeds worksheet limits";
        return false;
    }
    const CellBlock next{start, {start.row + data.groups.size() + 1, start.col + 1}};
    for (const auto& m : sheet.merges)
        if (m.overlaps(next)) {
            error = "Pivot result overlaps merged cells";
            return false;
        }
    for (uint32_t c = start.col; c <= next.end.col && c < sheet.columns.size(); ++c) {
        if (sheet.columns[c].schema.encrypted || sheet.columns[c].schema.type != StrongType::Any) {
            error = "Pivot output needs general, unencrypted columns";
            return false;
        }
        for (uint64_t r = start.row; r <= next.end.row; ++r)
            if (!p.output.contains({r, c}) && (sheet.columns[c].has_real_cell(r) || sheet.columns[c].has_spill(r))) {
                error = "Move cells below the pivot before refreshing";
                return false;
            }
    }
    while (sheet.columns.size() <= next.end.col)
        sheet.columns.emplace_back(ColumnSchema{default_column_label(static_cast<uint32_t>(sheet.columns.size()))});
    for (uint32_t c = start.col; c <= next.end.col; ++c)
        for (uint64_t r = start.row; r <= p.output.end.row; ++r)
            sheet.columns[c].clear_cell(r);
    auto& labels = sheet.columns[start.col];
    auto& values = sheet.columns[start.col + 1];
    labels.set_value(start.row, CellValue::from_string("행 레이블"));
    values.set_value(start.row, CellValue::from_string(p.caption));
    uint64_t r = start.row + 1;
    for (const auto& g : data.groups) {
        labels.set_value(r, g.label.is_empty() ? CellValue::from_string("(빈 값)") : g.label);
        values.set_value(r++, g.result(p.op));
    }
    labels.set_value(r, CellValue::from_string("총합계"));
    values.set_value(r, data.grand.result(p.op));
    sheet.max_row = std::max(sheet.max_row, r + 1);
    p.output = next;
    return true;
}
}

bool Workbook::create_pivot(const std::string& output_sheet, PivotTable p, std::string& error) {
    PivotData data;
    if (!pivot_data(p, data, error)) return false;
    auto before = capture_snapshot();
    if (get_sheet(output_sheet) || !create_sheet(output_sheet)) {
        error = "Choose a new pivot sheet name";
        return false;
    }
    Sheet& result = *get_sheet(output_sheet);
    p.output = {};
    if (!write_pivot_output(result, p, data, error)) {
        sheets_.pop_back();
        return false;
    }
    result.pivots.push_back(std::move(p));
    push_structural_undo(std::move(before), "Create PivotTable");
    return true;
}

bool Workbook::refresh_pivot(const std::string& sheet, size_t index, std::string& error) {
    auto* sh = get_sheet(sheet);
    if (!sh || index >= sh->pivots.size()) {
        error = "Select a pivot table";
        return false;
    }
    auto& p = sh->pivots[index];
    PivotData data;
    if (!pivot_data(p, data, error)) return false;
    auto before = capture_snapshot();
    if (!write_pivot_output(*sh, p, data, error)) return false;
    push_structural_undo(std::move(before), "Refresh PivotTable");
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::merge_cells(const std::string& sheet, CellBlock range, bool unmerge, std::string& error) {
    auto* sh = get_sheet(sheet);
    if (!sh || range.end.col >= 1024 || range.start.row > range.end.row || range.start.col > range.end.col) {
        error = "Invalid merge range";
        return false;
    }
    auto overlaps = [&](const CellBlock& b) { return range.overlaps(b); };
    if (!unmerge)
        for (const auto& p : sh->pivots)
            if (range.overlaps(p.output)) {
                error = "Cannot merge cells in a pivot table";
                return false;
            }
    if (unmerge) {
        if (std::none_of(sh->merges.begin(), sh->merges.end(), overlaps)) return true;
    } else {
        if (range.start == range.end) {
            error = "Select two or more cells";
            return false;
        }
        if (std::any_of(sh->merges.begin(), sh->merges.end(), overlaps)) {
            error = "Unmerge the overlapping range first";
            return false;
        }
        for (const auto& [a, s] : sh->spills)
            if (range.overlaps({a, {a.row + s.rows - 1, a.col + s.cols - 1}})) {
                error = "Range overlaps a dynamic array";
                return false;
            }
        for (uint32_t c = range.start.col; c <= range.end.col && c < sh->columns.size(); ++c)
            for (auto r : sh->columns[c].occupied_rows())
                if (range.contains({r, c}) && CellCoord{r, c} != range.start) {
                    error = "Move other cell contents before merging";
                    return false;
                }
    }
    auto snap = capture_snapshot();
    if (unmerge)
        std::erase_if(sh->merges, overlaps);
    else
        sh->merges.push_back(range);
    push_structural_undo(std::move(snap), unmerge ? "Unmerge cells" : "Merge cells");
    rebuild_dag_and_recalc_all();
    return true;
}

bool Workbook::add_cond_rule(const std::string& sheet_name, CondRule rule, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    if (rule.kind == CondKind::Formula) {
        auto cf = compile_formula(rule.criterion, sh->name);
        if (!cf->compile_ok) {
            out_error = cf->error_msg;
            return false;
        }
    }
    if (trim_sv(rule.criterion).empty() && rule.criterion != "") {
        out_error = "Condition is empty";
        return false;
    }
    auto snap = capture_snapshot();
    sh->cond_rules.push_back(std::move(rule));
    push_structural_undo(std::move(snap), "Add conditional format");
    return true;
}

bool Workbook::clear_cond_rules(const std::string& sheet_name, CellCoord s, CellCoord e, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    auto snap = capture_snapshot();
    auto overlaps = [&](const CondRule& r) {
        return !(r.end.row < s.row || r.start.row > e.row || r.end.col < s.col || r.start.col > e.col);
    };
    const size_t before = sh->cond_rules.size();
    sh->cond_rules.erase(std::remove_if(sh->cond_rules.begin(), sh->cond_rules.end(), overlaps), sh->cond_rules.end());
    if (sh->cond_rules.size() == before) return true;
    push_structural_undo(std::move(snap), "Clear conditional formats");
    return true;
}

bool Workbook::add_validation(const std::string& sheet_name, DataValidation rule, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    if (rule.kind == ValidationKind::List && rule.items.empty()) {
        out_error = "The list has no entries";
        return false;
    }
    if (rule.kind != ValidationKind::List && !(rule.min <= rule.max)) {
        out_error = "Minimum must not exceed maximum";
        return false;
    }
    auto snap = capture_snapshot();
    // A new rule replaces older ones on the same cells (Excel keeps one rule per cell)
    std::vector<DataValidation> kept;
    for (auto& v : sh->validations) {
        if (!v.range.overlaps(rule.range)) {
            kept.push_back(std::move(v));
            continue;
        }
        // keep the parts of the old block outside the new one (up to four strips)
        const auto& a = v.range;
        const auto& b = rule.range;
        auto add = [&](CellCoord s, CellCoord e) {
            if (s.row > e.row || s.col > e.col) return;
            DataValidation part = v;
            part.range = {s, e};
            kept.push_back(std::move(part));
        };
        if (a.start.row < b.start.row) add(a.start, {b.start.row - 1, a.end.col});
        if (a.end.row > b.end.row) add({b.end.row + 1, a.start.col}, a.end);
        const uint64_t r0 = std::max(a.start.row, b.start.row), r1 = std::min(a.end.row, b.end.row);
        if (a.start.col < b.start.col) add({r0, a.start.col}, {r1, b.start.col - 1});
        if (a.end.col > b.end.col) add({r0, b.end.col + 1}, {r1, a.end.col});
    }
    kept.push_back(std::move(rule));
    sh->validations = std::move(kept);
    push_structural_undo(std::move(snap), "Add data validation");
    ++revision_;
    return true;
}

bool Workbook::clear_validations(const std::string& sheet_name, CellCoord s, CellCoord e, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    const CellBlock target{s, e};
    if (std::none_of(sh->validations.begin(), sh->validations.end(),
                     [&](const DataValidation& v) { return v.range.overlaps(target); }))
        return true;
    auto snap = capture_snapshot();
    std::erase_if(sh->validations, [&](const DataValidation& v) { return v.range.overlaps(target); });
    push_structural_undo(std::move(snap), "Clear data validation");
    ++revision_;
    return true;
}

std::optional<std::string> Workbook::check_validation(std::string_view sheet_name, CellCoord coord, std::string_view raw_input) const {
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh) return std::nullopt;
    const DataValidation* v = sh->validation_at(coord);
    auto text = trim_sv(raw_input);
    if (!v || text.empty()) return std::nullopt; // blanks are allowed, like Excel's default
    if (text.front() == '=') return std::nullopt; // formulas are checked by their result type, not here
    if (v->kind == ValidationKind::List) {
        for (const auto& item : v->items)
            if (item == text) return std::nullopt;
        std::string list;
        for (size_t i = 0; i < v->items.size() && i < 8; ++i) list += (i ? ", " : "") + v->items[i];
        if (v->items.size() > 8) list += ", ...";
        return "목록에 있는 값만 입력할 수 있습니다: " + list;
    }
    auto pr = parse_strict_value(text, StrongType::Any, Unit{});
    auto number = pr.ok ? pr.value.as_double() : std::nullopt;
    const bool whole = v->kind == ValidationKind::Whole;
    if (!number || (whole && std::floor(*number) != *number) || *number < v->min || *number > v->max)
        return std::string(whole ? "정수" : "숫자") + " " + format_double_roundtrip(v->min) + " ~ " +
               format_double_roundtrip(v->max) + " 사이만 입력할 수 있습니다";
    return std::nullopt;
}

std::optional<CellStyle> Workbook::cond_style(std::string_view sheet_name, CellCoord coord, const CellValue& v, std::optional<DataBar>* bar, CondExtentCache* extents) const {
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh || sh->cond_rules.empty()) return std::nullopt;
    std::optional<CellStyle> out;
    for (const auto& r : sh->cond_rules) {
        if (coord.row < r.start.row || coord.row > r.end.row || coord.col < r.start.col || coord.col > r.end.col) continue;
        if (r.kind == CondKind::Formula) {
            // Every painted cell used to re-parse, re-offset and re-compile the criterion. The
            // compiled form depends only on the text and the offset, so keep it per thread.
            thread_local std::unordered_map<std::string, std::shared_ptr<const CompiledFormula>> compiled_rules;
            const int64_t dr = static_cast<int64_t>(coord.row - r.start.row);
            const int64_t dc = static_cast<int64_t>(coord.col) - static_cast<int64_t>(r.start.col);
            std::string key = r.criterion;
            key += '\x1f';
            key += std::to_string(dr);
            key += ',';
            key += std::to_string(dc);
            key += '\x1f';
            key += sh->name;
            key += '\x1f';
            key += std::to_string(names_gen_);
            auto hit = compiled_rules.find(key);
            if (hit == compiled_rules.end()) {
                if (compiled_rules.size() > 20'000) compiled_rules.clear();
                hit = compiled_rules.emplace(std::move(key), compile_formula(offset_formula(r.criterion, dr, dc), sh->name)).first;
            }
            const auto& cf = hit->second;
            auto ctx = make_eval_context(sh->name, nullptr, nullptr, coord);
            ctx.call_wasm = {};
            auto result = FormulaVM::evaluate(*cf, ctx);
            if (!(result.is_bool() ? std::get<bool>(result.data) : result.as_double().value_or(0) != 0)) continue;
        } else if (r.kind == CondKind::ColorScale || r.kind == CondKind::DataBar) {
            if (!v.is_numeric()) continue;
            CondExtent extent;
            if (extents && extents->contains(&r))
                extent = extents->at(&r);
            else {
                extent.low = std::numeric_limits<double>::infinity();
                extent.high = -extent.low;
                std::vector<double> samples;
                for (uint32_t c = r.start.col; c <= r.end.col && c < sh->columns.size(); ++c)
                    sh->columns[c].visit_numbers(r.start.row, r.end.row, [&](double value) {
                        extent.low = std::min(extent.low, value);
                        extent.high = std::max(extent.high, value);
                        if (r.midpoint_color) samples.push_back(value);
                    });
                if (!samples.empty()) {
                    auto mid = samples.begin() + samples.size() / 2;
                    std::nth_element(samples.begin(), mid, samples.end());
                    extent.median = samples.size() % 2 ? *mid : *mid / 2 + *std::max_element(samples.begin(), mid) / 2;
                }
                if (extents) (*extents)[&r] = extent;
            }
            if (extent.high < extent.low) continue;
            auto color = r.style.fill_color.value_or(0x638EC6);
            auto low_color = r.low_color;
            double lo = extent.low, hi = extent.high;
            if (r.midpoint_color) {
                if (*v.as_double() <= extent.median) {
                    hi = extent.median;
                    color = *r.midpoint_color;
                } else {
                    lo = extent.median;
                    low_color = *r.midpoint_color;
                }
            }
            const double fraction = hi == lo ? 1 : std::clamp((*v.as_double() - lo) / (hi - lo), 0.0, 1.0);
            if (r.kind == CondKind::DataBar) {
                if (bar) *bar = DataBar{fraction, color, hi == lo ? 0 : std::clamp(-lo / (hi - lo), 0.0, 1.0)};
            } else {
                uint32_t rgb = 0;
                for (unsigned shift : {0, 8, 16}) {
                    const double a = (low_color >> shift) & 255, b = (color >> shift) & 255;
                    rgb |= uint32_t(std::lround(a + (b - a) * fraction)) << shift;
                }
                if (!out) out = CellStyle{};
                out->fill_color = rgb;
            }
            continue;
        } else if (!criteria_text_matches(r.criterion, v))
            continue;
        if (!out) out = CellStyle{};
        if (r.style.bold) out->bold = true;
        if (r.style.italic) out->italic = true;
        if (r.style.underline) out->underline = true;
        if (r.style.font_color) out->font_color = r.style.font_color;
        if (r.style.fill_color) out->fill_color = r.style.fill_color;
    }
    return out;
}

CellStyle Workbook::effective_style(std::string_view sheet_name, CellCoord coord, const CellValue& v, std::optional<DataBar>* bar, CondExtentCache* extents) const {
    CellStyle st;
    if (const CellStyle* base = cell_style(sheet_name, coord)) st = *base;
    if (auto cs = cond_style(sheet_name, coord, v, bar, extents)) {
        st.bold = st.bold || cs->bold;
        st.italic = st.italic || cs->italic;
        st.underline = st.underline || cs->underline;
        if (cs->font_color) st.font_color = cs->font_color;
        if (cs->fill_color) st.fill_color = cs->fill_color;
    }
    return st;
}

std::string Workbook::formatted_display(std::string_view sheet_name, CellCoord coord) const {
    CellValue v = get_cell_value(sheet_name, coord, false);
    const CellStyle* st = cell_style(sheet_name, coord);
    if (st && !st->num_format.empty()) return format_with_pattern(v, st->num_format);
    return v.to_display_string(true);
}

// ============================================================================
// AutoFilter
// ============================================================================
bool Workbook::set_filter(const std::string& sheet_name, uint64_t header_row, uint32_t c0, uint32_t c1, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    if (c1 < c0) std::swap(c0, c1);
    auto snap = capture_snapshot();
    sh->filter = AutoFilter{true, header_row, c0, c1, {}};
    push_structural_undo(std::move(snap), "Turn on filter");
    recalc_visibility_dependents();
    return true;
}

bool Workbook::set_filter_criterion(const std::string& sheet_name, uint32_t col, const std::string& criterion, std::string& out_error, std::optional<FilterClause> second, std::optional<std::set<std::string>> values) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh || !sh->filter.active) {
        out_error = "Turn on the filter first";
        return false;
    }
    if (col < sh->filter.c0 || col > sh->filter.c1) {
        out_error = "Column is outside the filter range";
        return false;
    }
    auto snap = capture_snapshot();
    sh->filter.second.erase(col);
    if (!criterion.empty() && second) sh->filter.second[col] = std::move(*second);
    sh->filter.values.erase(col);
    if (values) { sh->filter.values[col] = std::move(*values); sh->filter.criteria[col] = criterion; }
    else if (criterion.empty()) sh->filter.criteria.erase(col);
    else sh->filter.criteria[col] = criterion;
    push_structural_undo(std::move(snap), "Filter column " + default_column_label(col));
    recalc_visibility_dependents();
    return true;
}

bool Workbook::clear_filter(const std::string& sheet_name, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    if (!sh->filter.active) return true;
    auto snap = capture_snapshot();
    sh->filter = AutoFilter{};
    push_structural_undo(std::move(snap), "Turn off filter");
    recalc_visibility_dependents();
    return true;
}

bool Workbook::set_rows_hidden(const std::string& sheet_name, const std::vector<uint64_t>& rows, bool hidden, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    if (rows.size() > 2'000'000) {
        out_error = "Hide at most 2,000,000 rows at once";
        return false;
    }
    bool changes = false;
    for (uint64_t r : rows) changes = changes || (sh->hidden_rows.count(r) > 0) != hidden;
    if (!changes) return true;
    auto snap = capture_snapshot();
    for (uint64_t r : rows) {
        if (hidden) sh->hidden_rows.insert(r);
        else sh->hidden_rows.erase(r);
    }
    push_structural_undo(std::move(snap), hidden ? "행 숨기기" : "행 숨기기 취소");
    recalc_visibility_dependents();
    return true;
}

bool Workbook::set_cols_hidden(const std::string& sheet_name, const std::vector<uint32_t>& cols, bool hidden, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    bool changes = false;
    for (uint32_t c : cols) {
        if (c >= 1024) {
            out_error = "Column index exceeds limit";
            return false;
        }
        changes = changes || (sh->hidden_cols.count(c) > 0) != hidden;
    }
    if (!changes) return true;
    auto snap = capture_snapshot();
    for (uint32_t c : cols) {
        if (hidden) sh->hidden_cols.insert(c);
        else sh->hidden_cols.erase(c);
    }
    push_structural_undo(std::move(snap), hidden ? "열 숨기기" : "열 숨기기 취소");
    return true;
}

bool Workbook::link_allowed(std::string_view url) {
    const std::string low = ascii_lower(trim_sv(url));
    if (low.size() > 2048) return false;
    for (unsigned char ch : low)
        if (ch < 0x20 || ch == 0x7F) return false; // no control characters or line breaks
    return (low.rfind("https://", 0) == 0 && low.size() > 8) || (low.rfind("http://", 0) == 0 && low.size() > 7) ||
           (low.rfind("mailto:", 0) == 0 && low.size() > 7);
}

bool Workbook::set_note(const std::string& sheet_name, CellCoord coord, const std::string& text, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    if (text.size() > 32 * 1024) {
        out_error = "A note can hold at most 32 KB of text";
        return false;
    }
    auto it = sh->notes.find(coord);
    if ((it == sh->notes.end() && text.empty()) || (it != sh->notes.end() && it->second == text)) return true;
    auto snap = capture_snapshot();
    if (text.empty()) sh->notes.erase(coord);
    else sh->notes[coord] = text;
    push_structural_undo(std::move(snap), text.empty() ? "메모 삭제" : "메모 편집");
    return true;
}

bool Workbook::set_link(const std::string& sheet_name, CellCoord coord, const std::string& url_in, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    const std::string url(trim_sv(url_in));
    if (!url.empty() && !link_allowed(url)) {
        out_error = "링크는 http://, https:// 또는 mailto: 로 시작해야 합니다";
        return false;
    }
    auto it = sh->links.find(coord);
    if ((it == sh->links.end() && url.empty()) || (it != sh->links.end() && it->second == url)) return true;
    auto snap = capture_snapshot();
    if (url.empty()) sh->links.erase(coord);
    else sh->links[coord] = url;
    push_structural_undo(std::move(snap), url.empty() ? "링크 제거" : "링크 편집");
    return true;
}

void Workbook::recalc_visibility_dependents() {
    std::vector<FullCellKey> roots;
    for (const auto& sh : sheets_) {
        for (uint32_t c = 0; c < sh.columns.size(); ++c) {
            for (const auto& [r, _] : sh.columns[c].formulas_map()) {
                auto cf = sh.columns[c].get_compiled_formula(r);
                if (cf && cf->uses_visibility) roots.push_back(FullCellKey{sh.name, CellCoord{r, c}});
            }
        }
    }
    if (!roots.empty()) recalc_with_spills(std::move(roots));
}

bool Workbook::row_hidden(const Sheet& sh, uint64_t row) const {
    const AutoFilter& f = sh.filter;
    if (!f.active || f.criteria.empty() || row <= f.header_row || row >= sh.max_row) return false;
    for (const auto& [c, crit] : f.criteria) {
        auto value = get_cell_value(sh.name, {row, c}, false);
        if (auto it = f.values.find(c); it != f.values.end()) {
            if (!it->second.contains(value.to_raw_string())) return true;
            continue;
        }
        bool match = criteria_text_matches(crit, value);
        if (auto it = f.second.find(c); it != f.second.end()) {
            bool other = criteria_text_matches(it->second.criterion, value);
            match = it->second.conjunction ? match && other : match || other;
        }
        if (!match) return true;
    }
    return false;
}

uint64_t Workbook::view_row_bound(const Sheet& sh) const {
    uint64_t bound = sh.max_row;
    if (!sh.hidden_rows.empty()) bound = std::max(bound, *sh.hidden_rows.rbegin() + 1);
    return bound;
}

std::vector<uint64_t> Workbook::visible_rows(std::string_view sheet_name) const {
    std::vector<uint64_t> out;
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh) return out;
    const uint64_t bound = view_row_bound(*sh);
    out.reserve(static_cast<size_t>(std::min<uint64_t>(bound, 4'000'000)));
    for (uint64_t r = 0; r < bound; ++r) {
        if (sh->hidden_rows.count(r) || row_hidden(*sh, r)) continue; // hidden by hand or by the filter
        out.push_back(r);
    }
    return out;
}

bool Workbook::duplicate_sheet(const std::string& name, std::string& out_error, std::string* out_new_name) {
    const Sheet* src = get_sheet(name);
    if (!src) {
        out_error = "Sheet not found: " + name;
        return false;
    }
    for (const auto& col : src->columns) {
        if (col.schema.encrypted) {
            out_error = "암호화된 열이 있는 시트는 복제할 수 없습니다. 먼저 열의 암호화를 해제하세요.";
            return false;
        }
    }
    if (sheets_.size() >= 255) {
        out_error = "A workbook holds at most 255 sheets";
        return false;
    }
    std::string base = src->name;
    if (base.size() > 24) base = base.substr(0, 24);
    std::string candidate;
    for (int n = 2; n < 1000; ++n) {
        candidate = base + " (" + std::to_string(n) + ")";
        if (!get_sheet(candidate)) break;
    }
    auto snap = capture_snapshot();
    Sheet copy = src->clone();
    copy.name = candidate;
    copy.code_name.clear();
    copy.sql_binding = {};
    for (auto& col : copy.columns) col.schema.enc_uid.clear();
    const auto pos = static_cast<size_t>(src - sheets_.data()) + 1;
    sheets_.insert(sheets_.begin() + static_cast<std::ptrdiff_t>(pos), std::move(copy));
    push_structural_undo(std::move(snap), "시트 복제: " + candidate);
    rebuild_dag_and_recalc_all();
    if (out_new_name) *out_new_name = candidate;
    return true;
}

bool Workbook::move_sheet(const std::string& name, size_t index, std::string& out_error) {
    const Sheet* sh = get_sheet(name);
    if (!sh) {
        out_error = "Sheet not found: " + name;
        return false;
    }
    const auto from = static_cast<size_t>(sh - sheets_.data());
    index = std::min(index, sheets_.size() - 1);
    if (from == index) return true;
    auto snap = capture_snapshot();
    Sheet moving = std::move(sheets_[from]);
    sheets_.erase(sheets_.begin() + static_cast<std::ptrdiff_t>(from));
    sheets_.insert(sheets_.begin() + static_cast<std::ptrdiff_t>(index), std::move(moving));
    push_structural_undo(std::move(snap), "시트 이동: " + name);
    ++revision_;
    return true;
}

// ============================================================================
// Charts
// ============================================================================
bool Workbook::add_chart(const std::string& sheet_name, ChartSpec chart, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh) {
        out_error = "Sheet not found: " + sheet_name;
        return false;
    }
    if (chart.data_end.row < chart.data_start.row || chart.data_end.col < chart.data_start.col) {
        out_error = "Invalid chart data range";
        return false;
    }
    auto snap = capture_snapshot();
    sh->charts.push_back(std::move(chart));
    push_structural_undo(std::move(snap), "Insert chart");
    return true;
}

bool Workbook::update_chart(const std::string& sheet_name, size_t idx, ChartSpec chart, std::string& out_error, bool record_undo) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh || idx >= sh->charts.size()) {
        out_error = "Chart not found";
        return false;
    }
    auto snap = record_undo ? capture_snapshot() : nullptr;
    sh->charts[idx] = std::move(chart);
    if (record_undo) push_structural_undo(std::move(snap), "Edit chart");
    else ++revision_;
    return true;
}

bool Workbook::remove_chart(const std::string& sheet_name, size_t idx, std::string& out_error) {
    Sheet* sh = get_sheet(sheet_name);
    if (!sh || idx >= sh->charts.size()) {
        out_error = "Chart not found";
        return false;
    }
    auto snap = capture_snapshot();
    sh->charts.erase(sh->charts.begin() + static_cast<ptrdiff_t>(idx));
    push_structural_undo(std::move(snap), "Delete chart");
    return true;
}

ChartData Workbook::chart_data(std::string_view sheet_name, const ChartSpec& ch) const {
    ChartData out;
    const Sheet* sh = get_sheet(sheet_name);
    if (!sh) return out;
    const uint64_t r0 = ch.data_start.row;
    const uint64_t r1 = std::min<uint64_t>(ch.data_end.row, r0 + 5000);
    const uint32_t c0 = ch.data_start.col;
    const uint32_t c1 = std::min<uint32_t>(ch.data_end.col, c0 + 50);
    auto val = [&](uint64_t r, uint32_t c) { return get_cell_value(sheet_name, CellCoord{r, c}, false); };
    auto is_text = [](const CellValue& v) { return v.is_string(); };

    // Excel plotVisOnly: skip manually hidden rows and AutoFilter-hidden rows
    const bool filt_active = sh->filter.active && !sh->filter.criteria.empty();
    std::vector<uint64_t> vis_set;
    if (filt_active) vis_set = visible_rows(sheet_name);
    auto row_visible = [&](uint64_t r) -> bool {
        if (sh->hidden_rows.count(r)) return false;
        if (filt_active && r > sh->filter.header_row && r < sh->max_row) {
            return std::binary_search(vis_set.begin(), vis_set.end(), r);
        }
        return true;
    };
    auto col_visible = [&](uint32_t c) -> bool { return !sh->hidden_cols.count(c); };
    auto capture_fmt = [&](uint64_t r, uint32_t c, const CellValue& v) {
        if (out.value_format.empty()) {
            if (const CellStyle* st = cell_style(sheet_name, {r, c}); st && !st->num_format.empty()) {
                out.value_format = st->num_format;
            }
        }
        if (out.value_unit.empty()) {
            std::string u = v.unit.to_string();
            if (u.empty() && c < sh->columns.size()) u = sh->columns[c].schema.unit.to_string();
            if (!u.empty()) out.value_unit = std::move(u);
        }
    };

    if (ch.switch_row_col) {
        // Row-oriented mode: columns are categories, each data row is a series
        if (r1 > r0) {
            for (uint32_t c = c0 + 1; c <= c1 && !out.header_row; ++c) {
                if (!col_visible(c)) continue;
                CellValue v = val(r0, c);
                if (is_text(v) || v.is_date()) out.header_row = true;
            }
        }
        const uint64_t first_series_r = out.header_row ? r0 + 1 : r0;
        for (uint64_t r = first_series_r; r <= r1 && !out.category_col; ++r) {
            if (!row_visible(r)) continue;
            if (is_text(val(r, c0))) out.category_col = true;
        }
        const uint32_t first_cat_c = out.category_col ? c0 + 1 : c0;
        std::vector<uint32_t> cat_cols;
        for (uint32_t c = first_cat_c; c <= c1; ++c) {
            if (!col_visible(c)) continue;
            cat_cols.push_back(c);
            out.categories.push_back(out.header_row ? val(r0, c).to_display_string(false)
                                                    : std::to_string(cat_cols.size()));
        }
        size_t sidx = 0;
        for (uint64_t r = first_series_r; r <= r1; ++r) {
            if (!row_visible(r)) continue;
            ++sidx;
            ChartSeries s;
            s.col = first_cat_c;
            s.row = r;
            const auto index = r - first_series_r;
            s.name = index < ch.series_names.size() && !ch.series_names[index].empty() ? ch.series_names[index] : out.category_col ? val(r, c0).to_display_string(false) : ("계열" + std::to_string(sidx));
            for (uint32_t c : cat_cols) {
                if (c < sh->columns.size() && sh->columns[c].schema.encrypted) out.has_encrypted = true;
                CellValue v = val(r, c);
                if (v.is_numeric()) {
                    capture_fmt(r, c, v);
                    s.values.push_back(*v.as_double());
                } else {
                    s.values.push_back(std::nullopt);
                }
            }
            out.series.push_back(std::move(s));
        }
        return out;
    }

    if (c1 > c0) {
        for (uint64_t r = r0 + 1; r <= r1 && !out.category_col; ++r) {
            if (!row_visible(r)) continue;
            CellValue v = val(r, c0);
            if (is_text(v) || v.is_date()) out.category_col = true;
        }
        if (r1 == r0 && is_text(val(r0, c0))) out.category_col = true;
    }
    const uint32_t first_series = out.category_col ? c0 + 1 : c0;
    for (uint32_t c = first_series; c <= c1 && !out.header_row; ++c) {
        if (!col_visible(c)) continue;
        if (is_text(val(r0, c))) out.header_row = true;
    }
    const uint64_t first_data = out.header_row ? r0 + 1 : r0;
    std::vector<uint64_t> data_rows;
    data_rows.reserve(static_cast<size_t>(r1 - first_data + 1));
    for (uint64_t r = first_data; r <= r1; ++r) {
        if (row_visible(r)) data_rows.push_back(r);
    }
    if (out.category_col) {
        for (uint64_t r : data_rows) out.categories.push_back(val(r, c0).to_display_string(false));
    } else {
        for (size_t i = 0; i < data_rows.size(); ++i) out.categories.push_back(std::to_string(i + 1));
    }
    size_t sidx = 0;
    for (uint32_t c = first_series; c <= c1; ++c) {
        if (!col_visible(c)) continue;
        ++sidx;
        if (c < sh->columns.size() && sh->columns[c].schema.encrypted) out.has_encrypted = true;
        ChartSeries s;
        s.col = c;
        const auto index = c - first_series;
        if (index < ch.series_names.size() && !ch.series_names[index].empty()) {
            s.name = ch.series_names[index];
        } else if (!out.header_row && r0 && val(r0 - 1, c).is_string() && !val(r0 - 1, c).to_display_string(false).empty()) {
            s.name = val(r0 - 1, c).to_display_string(false);
        } else if (out.header_row) {
            s.name = val(r0, c).to_display_string(false);
        } else if (c < sh->columns.size() && !sh->columns[c].schema.name.empty() &&
                   sh->columns[c].schema.name != default_column_label(c)) {
            s.name = sh->columns[c].schema.name;
        } else {
            s.name = "계열" + std::to_string(sidx);
        }
        s.values.reserve(data_rows.size());
        for (uint64_t r : data_rows) {
            CellValue v = val(r, c);
            if (v.is_numeric()) {
                capture_fmt(r, c, v);
                s.values.push_back(*v.as_double());
            } else {
                s.values.push_back(std::nullopt);
            }
        }
        out.series.push_back(std::move(s));
    }
    return out;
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

    // 5. 대시보드: cell formatting, conditional formatting, AutoFilter, dynamic arrays and a chart
    wb.create_sheet("대시보드", {
        ColumnSchema{"A", StrongType::Any, Unit{}, false, "", 70},
        ColumnSchema{"B", StrongType::Any, Unit{}, false, "", 80},
        ColumnSchema{"C", StrongType::Any, Unit{}, false, "", 80},
        ColumnSchema{"D", StrongType::Any, Unit{}, false, "", 70},
        ColumnSchema{"E", StrongType::Any, Unit{}, false, "", 110},
        ColumnSchema{"F", StrongType::Any, Unit{}, false, "", 30},
        ColumnSchema{"G", StrongType::Any, Unit{}, false, "", 80},
        ColumnSchema{"H", StrongType::Any, Unit{}, false, "", 110},
        ColumnSchema{"I", StrongType::Any, Unit{}, false, "", 30},
        ColumnSchema{"J", StrongType::Any, Unit{}, false, "", 90},
    });
    const char* dash_hdr[] = {"월", "지역", "제품", "수량", "매출"};
    for (uint32_t c = 0; c < 5; ++c) put("대시보드", {0, c}, dash_hdr[c]);
    const char* regions[] = {"서울", "부산", "대구"};
    const char* products[] = {"노트북", "모니터", "키보드", "마우스"};
    const int prices[] = {1450000, 320000, 89000, 35000};
    for (uint64_t i = 0; i < 12; ++i) {
        const uint64_t r = i + 1;
        const size_t p = i % 4;
        const int qty = static_cast<int>((i * 7) % 9 + 1);
        put("대시보드", {r, 0}, std::to_string(i / 4 + 1) + "월");
        put("대시보드", {r, 1}, regions[(i * 5 + 1) % 3]);
        put("대시보드", {r, 2}, products[p]);
        put("대시보드", {r, 3}, std::to_string(qty));
        put("대시보드", {r, 4}, "=D" + std::to_string(r + 1) + "*" + std::to_string(prices[p]));
    }
    put("대시보드", {0, 6}, "지역");
    put("대시보드", {0, 7}, "매출 합계");
    put("대시보드", {1, 6}, "=SORT(UNIQUE(B2:B13))");
    for (uint64_t k = 1; k <= 3; ++k) {
        put("대시보드", {k, 7}, "=SUMIF($B$2:$B$13,G" + std::to_string(k + 1) + ",$E$2:$E$13)");
    }
    put("대시보드", {0, 9}, "매출순 제품");
    put("대시보드", {1, 9}, "=SORTBY(C2:C13,E2:E13,-1)");
    {
        std::string ignored;
        auto header = [](CellStyle& s) {
            s.bold = true;
            s.fill_color = 0x0F766E;
            s.font_color = 0xFFFFFF;
            s.align = HAlign::Center;
            s.borders = 15;
            for (auto& p : s.pens) { p.pattern = 1; p.rgb = 0x0D5E58; }
        };
        auto cell_grid = [](CellStyle& s) {
            s.borders = 15;
            for (auto& p : s.pens) { p.pattern = 1; p.rgb = 0xCBD5E1; }
        };
        wb.apply_style("대시보드", {0, 0}, {0, 4}, header, "", ignored);
        wb.apply_style("대시보드", {0, 6}, {0, 7}, header, "", ignored);
        wb.apply_style("대시보드", {0, 9}, {0, 9}, header, "", ignored);
        wb.apply_style("대시보드", {1, 0}, {12, 4}, cell_grid, "", ignored);
        wb.apply_style("대시보드", {1, 6}, {3, 7}, cell_grid, "", ignored);
        wb.apply_style("대시보드", {1, 9}, {12, 9}, cell_grid, "", ignored);
        wb.apply_style("대시보드", {1, 4}, {12, 4}, [](CellStyle& s) { s.num_format = "#,##0"; }, "", ignored);
        wb.apply_style("대시보드", {1, 7}, {3, 7}, [](CellStyle& s) { s.num_format = "₩#,##0"; s.bold = true; }, "", ignored);
        CondRule hi{{1, 4}, {12, 4}, ">=2500000", {}};
        hi.style.fill_color = 0xDCFCE7;
        hi.style.font_color = 0x166534;
        hi.style.bold = true;
        wb.add_cond_rule("대시보드", hi, ignored);
        CondRule lo{{1, 4}, {12, 4}, "<200000", {}};
        lo.style.fill_color = 0xFEE2E2;
        lo.style.font_color = 0xB91C1C;
        wb.add_cond_rule("대시보드", lo, ignored);
        wb.set_filter("대시보드", 0, 0, 4, ignored);
        ChartSpec chart;
        chart.type = ChartType::Column;
        chart.title = "지역별 매출";
        chart.data_start = {0, 6};
        chart.data_end = {3, 7};
        chart.anchor = {14, 0};
        chart.width_px = 520;
        chart.height_px = 280;
        chart.show_data_labels = true;
        chart.show_legend = false;
        wb.add_chart("대시보드", chart, ignored);
        wb.clear_undo_history();
    }

    wb.versioning().record_commit("main", "system", "init", "Loaded AegisSheet demo workbook", std::move(init_changes));
    return wb;
}

} // namespace aegis
