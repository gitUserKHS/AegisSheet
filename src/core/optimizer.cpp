#include "core/optimizer.hpp"

#include <algorithm>
#include <chrono>
#include <map>
#include <optional>
#include <set>
#include <sstream>
#include <unordered_set>

namespace aegis {

namespace {

constexpr size_t kStyleMapEntryBytes = sizeof(CellCoord) + sizeof(CellStyle) + 48;
constexpr size_t kCondRuleBytes = sizeof(CondRule) + 64;
constexpr size_t kDagNodeBytes = 192;

struct ParsedSimpleVlookup {
    std::string key_sheet;
    CellCoord key_coord{};
    std::string table_sheet;
    CellCoord table_start{};
    CellCoord table_end{};
    bool table_whole_col = false;
    uint32_t col_index = 0; // 1-based VLOOKUP col_index_num
};

std::string col_letters(uint32_t col) {
    std::string s = CellCoord{0, col}.to_a1();
    while (!s.empty() && s.back() >= '0' && s.back() <= '9') s.pop_back();
    return s;
}

bool parse_a1_ref_part(std::string_view sv, std::string& out_sheet, CellCoord& out_coord) {
    sv = trim_sv(sv);
    if (sv.empty()) return false;
    out_sheet.clear();
    if (auto bang = sv.find('!'); bang != std::string_view::npos) {
        std::string_view sh = trim_sv(sv.substr(0, bang));
        if (sh.size() >= 2 && sh.front() == '\'' && sh.back() == '\'') {
            sh = sh.substr(1, sh.size() - 2);
        }
        out_sheet = std::string(sh);
        sv = trim_sv(sv.substr(bang + 1));
    }
    std::string clean;
    clean.reserve(sv.size());
    for (char c : sv) {
        if (c != '$') clean.push_back(c);
    }
    auto cc = CellCoord::from_a1(clean);
    if (!cc) return false;
    out_coord = *cc;
    return true;
}

bool parse_col_only(std::string_view sv, uint32_t& out_col) {
    sv = trim_sv(sv);
    std::string clean;
    for (char c : sv) {
        if (c == '$') continue;
        if ((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z')) clean.push_back(c);
        else return false;
    }
    if (clean.empty()) return false;
    auto cc = CellCoord::from_a1(clean + "1");
    if (!cc) return false;
    out_col = cc->col;
    return true;
}

bool parse_range_ref_part(
    std::string_view sv,
    std::string& out_sheet,
    CellCoord& out_start,
    CellCoord& out_end,
    bool& out_whole_col) {
    sv = trim_sv(sv);
    out_sheet.clear();
    out_whole_col = false;
    if (auto bang = sv.find('!'); bang != std::string_view::npos) {
        std::string_view sh = trim_sv(sv.substr(0, bang));
        if (sh.size() >= 2 && sh.front() == '\'' && sh.back() == '\'') {
            sh = sh.substr(1, sh.size() - 2);
        }
        out_sheet = std::string(sh);
        sv = trim_sv(sv.substr(bang + 1));
    }
    auto colon = sv.find(':');
    if (colon == std::string_view::npos) return false;
    std::string_view a = trim_sv(sv.substr(0, colon));
    std::string_view b = trim_sv(sv.substr(colon + 1));

    uint32_t c0 = 0, c1 = 0;
    if (parse_col_only(a, c0) && parse_col_only(b, c1)) {
        out_start = {0, std::min(c0, c1)};
        out_end = {kWholeColumnLastRow, std::max(c0, c1)};
        out_whole_col = true;
        return true;
    }

    std::string dummy1, dummy2;
    CellCoord ca{}, cb{};
    if (!parse_a1_ref_part(a, dummy1, ca) || !parse_a1_ref_part(b, dummy2, cb)) return false;
    if (!dummy1.empty() || !dummy2.empty()) return false;
    out_start = {std::min(ca.row, cb.row), std::min(ca.col, cb.col)};
    out_end = {std::max(ca.row, cb.row), std::max(ca.col, cb.col)};
    return true;
}

// Parses exact-match =VLOOKUP(key_cell, table_range, col_idx, FALSE|0)
std::optional<ParsedSimpleVlookup> parse_exact_vlookup(std::string_view formula) {
    std::string_view sv = trim_sv(formula);
    if (!sv.empty() && sv.front() == '=') sv = trim_sv(sv.substr(1));
    if (sv.size() < 12) return std::nullopt;
    if (ascii_upper(sv.substr(0, 7)) != "VLOOKUP") return std::nullopt;
    sv = trim_sv(sv.substr(7));
    if (sv.size() < 2 || sv.front() != '(' || sv.back() != ')') return std::nullopt;
    std::string_view body = sv.substr(1, sv.size() - 2);

    // Split top-level comma arguments
    std::vector<std::string_view> args;
    int depth = 0;
    bool in_sq = false, in_dq = false;
    size_t start = 0;
    for (size_t i = 0; i < body.size(); ++i) {
        char c = body[i];
        if (c == '"' && !in_sq) in_dq = !in_dq;
        else if (c == '\'' && !in_dq) in_sq = !in_sq;
        else if (!in_dq && !in_sq) {
            if (c == '(') ++depth;
            else if (c == ')') --depth;
            else if (c == ',' && depth == 0) {
                args.push_back(trim_sv(body.substr(start, i - start)));
                start = i + 1;
            }
        }
    }
    args.push_back(trim_sv(body.substr(start)));
    if (args.size() != 4) return std::nullopt;

    // Must be exact match: FALSE or 0
    std::string m = ascii_upper(args[3]);
    if (m != "FALSE" && m != "0") return std::nullopt;

    // Parse col_index_num (positive integer)
    uint32_t col_idx = 0;
    if (args[2].empty()) return std::nullopt;
    for (char c : args[2]) {
        if (c < '0' || c > '9') return std::nullopt;
        col_idx = col_idx * 10 + static_cast<uint32_t>(c - '0');
        if (col_idx > 1024) return std::nullopt;
    }
    if (col_idx < 1) return std::nullopt;

    ParsedSimpleVlookup out;
    out.col_index = col_idx;
    if (!parse_a1_ref_part(args[0], out.key_sheet, out.key_coord)) return std::nullopt;
    if (!parse_range_ref_part(args[1], out.table_sheet, out.table_start, out.table_end, out.table_whole_col)) return std::nullopt;
    if (col_idx > (out.table_end.col - out.table_start.col + 1)) return std::nullopt;
    return out;
}

uint64_t compute_actual_max_row(const Sheet& sh) {
    uint64_t actual = 0;
    for (const auto& col : sh.columns) {
        uint64_t mr = col.max_row_index();
        if (col.cell_count() > 0) {
            actual = std::max(actual, mr + 1);
        }
    }
    for (const auto& [anchor, sp] : sh.spills) {
        if (!sp.blocked) actual = std::max<uint64_t>(actual, anchor.row + sp.rows);
    }
    return actual;
}

// One past the last column holding a value, formula or spill
uint32_t compute_actual_data_cols(const Sheet& sh) {
    uint32_t cols = 0;
    for (uint32_t c = 0; c < static_cast<uint32_t>(sh.columns.size()); ++c) {
        if (sh.columns[c].cell_count() > 0) cols = c + 1;
    }
    for (const auto& [anchor, sp] : sh.spills) {
        if (!sp.blocked) cols = std::max<uint32_t>(cols, anchor.col + sp.cols);
    }
    return cols;
}

bool is_cell_in_merge(const Sheet& sh, CellCoord c) {
    return sh.merge_at(c) != nullptr;
}

// A ghost cell is formatting left outside the used data rectangle: the classic bloat of a
// fill or border dragged down to row 1,048,576. Empty cells inside the data area keep their
// format (table borders, input-cell fills and number formats are deliberate).
bool is_ghost_style_cell(const Sheet& sh, CellCoord c, uint64_t data_rows, uint32_t data_cols) {
    if (c.row < data_rows && c.col < data_cols) return false;
    if (c.col < sh.columns.size()) {
        const Column& col = sh.columns[c.col];
        if (col.has_real_cell(c.row) || col.has_spill(c.row)) return false;
    }
    if (is_cell_in_merge(sh, c)) return false;
    return true;
}

struct VlookupCluster {
    std::string host_sheet;
    uint32_t formula_col = 0;
    uint64_t start_row = 0;
    uint64_t end_row = 0;
    std::string key_sheet;
    uint32_t key_col = 0;
    uint64_t key_start_row = 0;
    std::string table_sheet;
    CellCoord table_start{};
    CellCoord table_end{};
    bool table_whole_col = false;
    uint32_t col_index = 0;
    std::string sample_formula;
    double total_eval_us = 0.0;
};

std::string build_xlookup_rewrite(const Workbook& wb, const VlookupCluster& cl) {
    const std::string tsheet = cl.table_sheet.empty() ? cl.host_sheet : cl.table_sheet;
    uint64_t tr0 = cl.table_start.row;
    uint64_t tr1 = cl.table_end.row;
    if (cl.table_whole_col || tr1 >= kWholeColumnLastRow) {
        const Sheet* tsh = wb.get_sheet(tsheet);
        uint64_t used = tsh ? compute_actual_max_row(*tsh) : 1;
        tr1 = (used > 0) ? (used - 1) : 0;
        if (tr1 < tr0) tr1 = tr0;
    }
    const uint32_t key_tcol = cl.table_start.col;
    const uint32_t val_tcol = cl.table_start.col + cl.col_index - 1;
    const uint64_t key_end_row = cl.key_start_row + (cl.end_row - cl.start_row);

    auto prefix = [&](const std::string& s) -> std::string {
        if (s.empty() || ascii_upper(s) == ascii_upper(cl.host_sheet)) return "";
        return quote_sheet_name_if_needed(s) + "!";
    };
    const std::string kp = prefix(cl.key_sheet);
    const std::string tp = prefix(cl.table_sheet);

    return "=XLOOKUP(" + kp + CellCoord{cl.key_start_row, cl.key_col}.to_a1() + ":" +
           CellCoord{key_end_row, cl.key_col}.to_a1() + ", " +
           tp + "$" + col_letters(key_tcol) + "$" + std::to_string(tr0 + 1) + ":$" +
           col_letters(key_tcol) + "$" + std::to_string(tr1 + 1) + ", " +
           tp + "$" + col_letters(val_tcol) + "$" + std::to_string(tr0 + 1) + ":$" +
           col_letters(val_tcol) + "$" + std::to_string(tr1 + 1) + ")";
}

std::string build_sql_join_suggestion(const Workbook& wb, const VlookupCluster& cl) {
    const Sheet* hsh = wb.get_sheet(cl.host_sheet);
    const std::string tsheet = cl.table_sheet.empty() ? cl.host_sheet : cl.table_sheet;
    const Sheet* tsh = wb.get_sheet(tsheet);
    std::string key_col_name = (hsh && cl.key_col < hsh->columns.size())
        ? hsh->columns[cl.key_col].schema.name : col_letters(cl.key_col);
    std::string tkey_name = (tsh && cl.table_start.col < tsh->columns.size())
        ? tsh->columns[cl.table_start.col].schema.name : col_letters(cl.table_start.col);
    const uint32_t vcol = cl.table_start.col + cl.col_index - 1;
    std::string tval_name = (tsh && vcol < tsh->columns.size())
        ? tsh->columns[vcol].schema.name : col_letters(vcol);
    return "SELECT a." + key_col_name + ", b." + tval_name + " FROM " + cl.host_sheet +
           " a JOIN " + tsheet + " b ON a." + key_col_name + " = b." + tkey_name;
}

std::vector<VlookupCluster> find_vlookup_clusters(const Workbook& wb, uint64_t min_cluster) {
    std::vector<VlookupCluster> clusters;
    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        if (!sh) continue;
        for (uint32_t c = 0; c < static_cast<uint32_t>(sh->columns.size()); ++c) {
            const Column& col = sh->columns[c];
            if (col.schema.encrypted || col.formulas_map().size() < min_cluster) continue;

            std::vector<std::pair<uint64_t, ParsedSimpleVlookup>> items;
            items.reserve(col.formulas_map().size());
            for (const auto& [r, ftext] : col.formulas_map()) {
                if (auto p = parse_exact_vlookup(ftext)) {
                    items.emplace_back(r, std::move(*p));
                }
            }
            if (items.size() < min_cluster) continue;
            std::sort(items.begin(), items.end(), [](const auto& a, const auto& b) { return a.first < b.first; });

            size_t i = 0;
            while (i < items.size()) {
                size_t j = i + 1;
                const auto& base = items[i].second;
                while (j < items.size()) {
                    const uint64_t expected_row = items[j - 1].first + 1;
                    const auto& cur = items[j].second;
                    const uint64_t expected_key_row = base.key_coord.row + (items[j].first - items[i].first);
                    if (items[j].first != expected_row ||
                        cur.key_coord.col != base.key_coord.col ||
                        cur.key_coord.row != expected_key_row ||
                        ascii_upper(cur.key_sheet) != ascii_upper(base.key_sheet) ||
                        ascii_upper(cur.table_sheet) != ascii_upper(base.table_sheet) ||
                        cur.table_start != base.table_start ||
                        cur.table_end != base.table_end ||
                        cur.table_whole_col != base.table_whole_col ||
                        cur.col_index != base.col_index) {
                        break;
                    }
                    ++j;
                }
                const size_t run_len = j - i;
                if (run_len >= min_cluster) {
                    VlookupCluster cl;
                    cl.host_sheet = sh->name;
                    cl.formula_col = c;
                    cl.start_row = items[i].first;
                    cl.end_row = items[j - 1].first;
                    cl.key_sheet = base.key_sheet;
                    cl.key_col = base.key_coord.col;
                    cl.key_start_row = base.key_coord.row;
                    cl.table_sheet = base.table_sheet;
                    cl.table_start = base.table_start;
                    cl.table_end = base.table_end;
                    cl.table_whole_col = base.table_whole_col;
                    cl.col_index = base.col_index;
                    if (auto sf = col.get_formula(cl.start_row)) cl.sample_formula = *sf;
                    for (size_t k = i; k < j; ++k) {
                        cl.total_eval_us += wb.dag().last_eval_us(FullCellKey{sh->name, {items[k].first, c}}).value_or(0.0);
                    }
                    clusters.push_back(std::move(cl));
                }
                i = j;
            }
        }
    }
    return clusters;
}

bool apply_optimizations_inplace(Workbook& wb, const OptimizeOptions& opts, OptimizationReport& rep) {
    // 1. Bloat cleanup per sheet
    for (const auto& sname : wb.sheet_names()) {
        Sheet* sh = wb.get_sheet(sname);
        if (!sh) continue;

        const uint64_t actual_max = compute_actual_max_row(*sh);
        const uint32_t data_cols = compute_actual_data_cols(*sh);

        if (opts.remove_ghost_styles && !sh->styles.empty()) {
            size_t removed = 0;
            for (auto it = sh->styles.begin(); it != sh->styles.end();) {
                if (it->second.is_default() || is_ghost_style_cell(*sh, it->first, actual_max, data_cols)) {
                    it = sh->styles.erase(it);
                    ++removed;
                } else {
                    ++it;
                }
            }
            if (removed > 0) {
                // Rehash to reclaim bucket memory after massive ghost style removal
                std::unordered_map<CellCoord, CellStyle, CellCoordHash> shrunk(sh->styles.begin(), sh->styles.end());
                sh->styles.swap(shrunk);
                rep.ghost_styles_removed += removed;
            }
        }

        if (opts.dedup_cond_rules && sh->cond_rules.size() > 1) {
            std::vector<CondRule> unique_rules;
            unique_rules.reserve(sh->cond_rules.size());
            for (const auto& r : sh->cond_rules) {
                if (std::find(unique_rules.begin(), unique_rules.end(), r) == unique_rules.end()) {
                    unique_rules.push_back(r);
                } else {
                    ++rep.duplicate_rules_removed;
                }
            }
            sh->cond_rules = std::move(unique_rules);
        }

        if (opts.trim_used_range) {
            if (sh->max_row > actual_max) {
                sh->max_row = actual_max;
            }
            // Remove orphan row_heights beyond actual data
            for (auto it = sh->row_heights.begin(); it != sh->row_heights.end();) {
                if (it->first >= actual_max && actual_max > 0) {
                    it = sh->row_heights.erase(it);
                    ++rep.orphan_heights_removed;
                } else {
                    ++it;
                }
            }
            // Trim trailing completely empty default-schema columns (keep at least 1 column)
            while (sh->columns.size() > 1) {
                const Column& back = sh->columns.back();
                const uint32_t idx = static_cast<uint32_t>(sh->columns.size() - 1);
                bool has_merge = std::any_of(sh->merges.begin(), sh->merges.end(),
                                             [idx](const CellBlock& m) { return m.end.col >= idx; });
                if (back.cell_count() == 0 && !back.schema.encrypted && !back.schema.has_contract() &&
                    back.schema.type == StrongType::Any && back.schema.unit.is_dimensionless() && !has_merge) {
                    sh->columns.pop_back();
                    ++rep.trailing_cols_trimmed;
                } else {
                    break;
                }
            }
        }

        if (opts.compact_chunks) {
            for (auto& col : sh->columns) {
                col.compact();
            }
        }
    }

    // 2. Collapse repeated VLOOKUP clusters into vectorized dynamic-array XLOOKUP anchors
    if (opts.vectorize_repeated_vlookup) {
        auto clusters = find_vlookup_clusters(wb, opts.min_vlookup_cluster);
        for (const auto& cl : clusters) {
            Sheet* sh = wb.get_sheet(cl.host_sheet);
            if (!sh || cl.formula_col >= sh->columns.size()) continue;
            Column& col = sh->columns[cl.formula_col];
            if (col.schema.encrypted) continue;

            // Verify no merge blocks the spill column
            CellBlock spill_blk{{cl.start_row, cl.formula_col}, {cl.end_row, cl.formula_col}};
            bool merge_conflict = std::any_of(sh->merges.begin(), sh->merges.end(),
                                              [&](const CellBlock& m) { return m.overlaps(spill_blk); });
            if (merge_conflict) continue;

            const std::string xlookup_formula = build_xlookup_rewrite(wb, cl);
            auto cf = FormulaCompiler::compile(xlookup_formula);
            if (!cf->compile_ok) continue;

            // Clear all individual VLOOKUP cells in the cluster and install ONE spilling XLOOKUP anchor
            for (uint64_t r = cl.start_row; r <= cl.end_row; ++r) {
                col.clear_cell(r);
            }
            col.set_formula(cl.start_row, xlookup_formula, std::move(cf));
            col.compact();
            rep.vlookup_formulas_collapsed += (cl.end_row - cl.start_row + 1);
            ++rep.vlookup_array_anchors_created;
        }
    }

    // 3. Tighten whole-column references (A:A -> A1:A<actual_max>) in remaining formulas
    if (opts.tighten_whole_column_refs) {
        for (const auto& sname : wb.sheet_names()) {
            Sheet* sh = wb.get_sheet(sname);
            if (!sh) continue;
            for (uint32_t c = 0; c < static_cast<uint32_t>(sh->columns.size()); ++c) {
                Column& col = sh->columns[c];
                if (col.schema.encrypted || col.formulas_map().empty()) continue;
                std::vector<std::pair<uint64_t, std::string>> updates;
                for (const auto& [r, ftext] : col.formulas_map()) {
                    auto cf = col.get_compiled_formula(r);
                    if (!cf) continue;
                    bool has_whole = std::any_of(cf->range_refs.begin(), cf->range_refs.end(),
                                                 [](const RangeRefSpec& rr) { return rr.end.row >= kWholeColumnLastRow; });
                    if (!has_whole) continue;
                    std::string rewritten = rewrite_formula_refs(ftext, [&](const ParsedRef& pr) -> std::optional<ParsedRef> {
                        if (!pr.is_range || !pr.whole_column) return pr;
                        const std::string target_sh = pr.sheet.value_or(sh->name);
                        const Sheet* tsh = wb.get_sheet(target_sh);
                        uint64_t used = tsh ? compute_actual_max_row(*tsh) : 1;
                        if (used == 0) used = 1;
                        ParsedRef bounded = pr;
                        bounded.whole_column = false;
                        bounded.a.row = 0;
                        bounded.a.row_abs = true;
                        bounded.b.row = used - 1;
                        bounded.b.row_abs = true;
                        return bounded;
                    });
                    if (rewritten != ftext) {
                        updates.emplace_back(r, std::move(rewritten));
                    }
                }
                for (auto& [r, nf] : updates) {
                    auto cf = FormulaCompiler::compile(nf);
                    if (cf->compile_ok) {
                        col.set_formula(r, std::move(nf), std::move(cf));
                        ++rep.whole_col_formulas_tightened;
                    }
                }
            }
        }
    }

    return true;
}

} // namespace

std::string_view to_string(FormulaBottleneckKind kind) noexcept {
    switch (kind) {
        case FormulaBottleneckKind::WholeColumnRef: return "WholeColumnRef";
        case FormulaBottleneckKind::RepeatedVlookup: return "RepeatedVlookup";
        case FormulaBottleneckKind::VolatileChain: return "VolatileChain";
    }
    return "Unknown";
}

size_t SheetOptimizer::estimate_workbook_memory(const Workbook& wb) {
    size_t total = 0;
    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        if (!sh) continue;
        for (const auto& col : sh->columns) {
            total += col.memory_bytes();
        }
        total += sh->styles.size() * kStyleMapEntryBytes;
        total += sh->styles.bucket_count() * sizeof(void*) * 2;
        total += sh->cond_rules.size() * kCondRuleBytes;
        total += sh->row_heights.size() * 48;
    }
    total += wb.dag().formula_node_count() * kDagNodeBytes;
    total += wb.dag().edge_count() * 48;
    return total;
}

OptimizationReport SheetOptimizer::analyze(const Workbook& wb, uint64_t min_vlookup_cluster) {
    OptimizationReport rep;
    rep.dry_run = true;
    rep.memory_before_bytes = estimate_workbook_memory(wb);
    size_t est_savings = 0;

    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        if (!sh) continue;

        BloatSummary bs;
        bs.sheet = sh->name;
        bs.declared_max_row = sh->max_row;
        bs.actual_max_row = compute_actual_max_row(*sh);
        const uint32_t data_cols = compute_actual_data_cols(*sh);

        for (const auto& [cc, st] : sh->styles) {
            if (st.is_default()) ++bs.default_style_cells;
            else if (is_ghost_style_cell(*sh, cc, bs.actual_max_row, data_cols)) ++bs.ghost_style_cells;
        }
        for (const auto& [r, _] : sh->row_heights) {
            if (bs.actual_max_row > 0 && r >= bs.actual_max_row) ++bs.orphan_row_heights;
        }
        // Count trailing empty default columns
        for (size_t i = sh->columns.size(); i > 1; --i) {
            const Column& col = sh->columns[i - 1];
            const uint32_t idx = static_cast<uint32_t>(i - 1);
            bool has_merge = std::any_of(sh->merges.begin(), sh->merges.end(),
                                         [idx](const CellBlock& m) { return m.end.col >= idx; });
            if (col.cell_count() == 0 && !col.schema.encrypted && !col.schema.has_contract() &&
                col.schema.type == StrongType::Any && col.schema.unit.is_dimensionless() && !has_merge) {
                ++bs.trailing_empty_cols;
            } else {
                break;
            }
        }
        // Duplicate conditional formatting rules
        std::vector<CondRule> seen_rules;
        for (const auto& r : sh->cond_rules) {
            if (std::find(seen_rules.begin(), seen_rules.end(), r) != seen_rules.end()) {
                ++bs.duplicate_cond_rules;
            } else {
                seen_rules.push_back(r);
            }
        }
        // Empty allocated chunks
        for (const auto& col : sh->columns) {
            col.for_each_chunk([&](uint64_t, const ColumnChunk& ch) {
                if (ch.non_empty_count == 0) ++bs.empty_chunks;
            });
        }

        bs.estimated_savings_bytes =
            (bs.ghost_style_cells + bs.default_style_cells) * kStyleMapEntryBytes +
            bs.duplicate_cond_rules * kCondRuleBytes +
            bs.orphan_row_heights * 48 +
            bs.empty_chunks * 32768;
        est_savings += bs.estimated_savings_bytes;
        rep.bloat_by_sheet.push_back(std::move(bs));

        // Formula bottlenecks: whole-column refs & volatile chains
        for (uint32_t c = 0; c < static_cast<uint32_t>(sh->columns.size()); ++c) {
            const Column& col = sh->columns[c];
            if (col.schema.encrypted) continue;
            for (const auto& [r, ftext] : col.formulas_map()) {
                auto cf = col.get_compiled_formula(r);
                if (!cf) continue;
                const FullCellKey fkey{sh->name, {r, c}};
                const double eval_us = wb.dag().last_eval_us(fkey).value_or(0.0);

                bool has_whole = std::any_of(cf->range_refs.begin(), cf->range_refs.end(),
                                             [](const RangeRefSpec& rr) { return rr.end.row >= kWholeColumnLastRow; });
                if (has_whole) {
                    FormulaBottleneck fb;
                    fb.kind = FormulaBottleneckKind::WholeColumnRef;
                    fb.sheet = sh->name;
                    fb.start = fb.end = {r, c};
                    fb.formula_count = 1;
                    fb.total_eval_us = eval_us;
                    fb.sample_formula = ftext;
                    fb.suggested_rewrite = rewrite_formula_refs(ftext, [&](const ParsedRef& pr) -> std::optional<ParsedRef> {
                        if (!pr.is_range || !pr.whole_column) return pr;
                        const Sheet* tsh = wb.get_sheet(pr.sheet.value_or(sh->name));
                        uint64_t used = tsh ? std::max<uint64_t>(1, compute_actual_max_row(*tsh)) : 1;
                        ParsedRef b = pr;
                        b.whole_column = false;
                        b.a.row = 0; b.a.row_abs = true;
                        b.b.row = used - 1; b.b.row_abs = true;
                        return b;
                    });
                    rep.bottlenecks.push_back(std::move(fb));
                }

                if (cf->volatile_fn) {
                    auto lin = wb.dag().lineage(fkey, 4, 256);
                    FormulaBottleneck fb;
                    fb.kind = FormulaBottleneckKind::VolatileChain;
                    fb.sheet = sh->name;
                    fb.start = fb.end = {r, c};
                    fb.formula_count = 1;
                    fb.total_eval_us = eval_us;
                    fb.downstream_dependents = lin.dependents.size();
                    fb.sample_formula = ftext;
                    fb.suggested_rewrite = "Replace volatile function with a fixed parameter cell or SQL snapshot";
                    rep.bottlenecks.push_back(std::move(fb));
                }
            }
        }
    }

    // Repeated VLOOKUP clusters
    auto clusters = find_vlookup_clusters(wb, min_vlookup_cluster);
    for (const auto& cl : clusters) {
        const uint64_t cnt = cl.end_row - cl.start_row + 1;
        FormulaBottleneck fb;
        fb.kind = FormulaBottleneckKind::RepeatedVlookup;
        fb.sheet = cl.host_sheet;
        fb.start = {cl.start_row, cl.formula_col};
        fb.end = {cl.end_row, cl.formula_col};
        fb.formula_count = cnt;
        fb.total_eval_us = cl.total_eval_us;
        fb.sample_formula = cl.sample_formula;
        fb.suggested_rewrite = build_xlookup_rewrite(wb, cl);
        fb.sql_alternative = build_sql_join_suggestion(wb, cl);
        est_savings += (cnt > 1 ? (cnt - 1) : 0) * (256 + kDagNodeBytes + 80);
        rep.bottlenecks.push_back(std::move(fb));
    }

    rep.memory_after_bytes = (rep.memory_before_bytes > est_savings) ? (rep.memory_before_bytes - est_savings) : 0;
    return rep;
}

OptimizationReport SheetOptimizer::run(Workbook& wb, const OptimizeOptions& opts) {
    using clock = std::chrono::steady_clock;

    OptimizationReport rep = analyze(wb, opts.min_vlookup_cluster);
    rep.dry_run = opts.dry_run;
    rep.memory_before_bytes = estimate_workbook_memory(wb);

    // Baseline recalculation time and the value of every formula, for the parity check
    auto t0 = clock::now();
    wb.rebuild_dag_and_recalc_all();
    rep.recalc_before_ms = std::chrono::duration<double, std::milli>(clock::now() - t0).count();

    // Cells driven by NOW()/RAND()/... legitimately differ between two recalculations, so they
    // (and every formula downstream of them) are excluded from the comparison and counted.
    std::set<FullCellKey> volatile_keys;
    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        if (!sh) continue;
        for (uint32_t c = 0; c < static_cast<uint32_t>(sh->columns.size()); ++c) {
            const Column& col = sh->columns[c];
            for (const auto& [r, _] : col.formulas_map()) {
                auto cf = col.get_compiled_formula(r);
                if (!cf || !cf->volatile_fn) continue;
                const FullCellKey key{sh->name, {r, c}};
                if (!volatile_keys.insert(key).second) continue;
                for (const auto& dep : wb.dag().lineage(key, 64, 100'000).dependents) volatile_keys.insert(dep.key);
            }
        }
    }

    std::vector<std::pair<FullCellKey, CellValue>> expected_outputs;
    if (opts.verify_values) {
        for (const auto& sname : wb.sheet_names()) {
            const Sheet* sh = wb.get_sheet(sname);
            if (!sh) continue;
            for (uint32_t c = 0; c < static_cast<uint32_t>(sh->columns.size()); ++c) {
                const Column& col = sh->columns[c];
                if (col.schema.encrypted) continue; // Fail-closed: never inspect encrypted cells
                for (const auto& [r, _] : col.formulas_map()) {
                    const FullCellKey key{sh->name, {r, c}};
                    if (volatile_keys.count(key)) {
                        ++rep.volatile_cells_skipped;
                        continue;
                    }
                    expected_outputs.emplace_back(key, col.get_value(r));
                }
            }
        }
    }

    auto verify = [&](const Workbook& target, OptimizationReport& out) {
        if (!opts.verify_values) return;
        out.verified_cells = expected_outputs.size();
        out.mismatched_cells = 0;
        out.mismatch_samples.clear();
        for (const auto& [k, exp_val] : expected_outputs) {
            CellValue got = target.get_cell_value(k.sheet, k.coord, false);
            if (!(got == exp_val)) {
                ++out.mismatched_cells;
                if (out.mismatch_samples.size() < 20) out.mismatch_samples.push_back(k);
            }
        }
        out.all_values_match = (out.mismatched_cells == 0);
    };

    if (!opts.dry_run && opts.candidate_already_verified) {
        rep.all_values_match = true;
        rep.verified_cells = expected_outputs.size();
    } else {
    // 1. Optimize a scratch copy. It shares the exchange rates and the crypto/WASM hooks, so
    //    formulas over encrypted columns or WASM UDFs evaluate exactly as in the original.
    Workbook candidate;
    candidate.load_fx_rates(wb.fx_rates());
    candidate.set_crypto_hooks(wb.crypto_hooks());
    candidate.set_wasm_hook(wb.wasm_hook());
    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        if (!sh) continue;
        std::vector<ColumnSchema> schemas;
        schemas.reserve(sh->columns.size());
        for (const auto& col : sh->columns) schemas.push_back(col.schema);
        candidate.create_sheet(sh->name, std::move(schemas));
        Sheet* dst = candidate.get_sheet(sh->name);
        if (dst) *dst = sh->clone();
    }
    apply_optimizations_inplace(candidate, opts, rep);

    auto t1 = clock::now();
    candidate.rebuild_dag_and_recalc_all();
    rep.recalc_after_ms = std::chrono::duration<double, std::milli>(clock::now() - t1).count();
    rep.memory_after_bytes = estimate_workbook_memory(candidate);
    verify(candidate, rep);

    if (opts.dry_run) return rep;
    }

    // 2. Apply to the real workbook only when the copy reproduced every value exactly
    if (!rep.all_values_match) {
        rep.ok = false;
        rep.error = "Optimization not applied: " + std::to_string(rep.mismatched_cells) +
                    " formula value(s) would change";
        return rep;
    }

    OptimizationReport applied = rep;
    applied.ghost_styles_removed = applied.duplicate_rules_removed = applied.trailing_cols_trimmed = 0;
    applied.orphan_heights_removed = applied.whole_col_formulas_tightened = 0;
    applied.vlookup_formulas_collapsed = applied.vlookup_array_anchors_created = 0;
    apply_optimizations_inplace(wb, opts, applied);
    auto t2 = clock::now();
    wb.rebuild_dag_and_recalc_all();
    applied.recalc_after_ms = std::chrono::duration<double, std::milli>(clock::now() - t2).count();
    applied.memory_after_bytes = estimate_workbook_memory(wb);
    verify(wb, applied);
    if (!applied.all_values_match) {
        applied.ok = false;
        applied.error = "Values changed after applying the optimization (undo restores the workbook)";
    }
    return applied;
}

} // namespace aegis
