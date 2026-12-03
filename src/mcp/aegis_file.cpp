#include "mcp/aegis_file.hpp"
#include "io/xlsx.hpp"
#include "mcp/json.hpp"
#include "security/platform_io.hpp"

#include <algorithm>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <sstream>
#include <tuple>
#include <unordered_map>
#include <vector>

namespace aegis::mcp {

namespace {

JsonValue style_to_json(const CellStyle& st) {
    JsonValue o = JsonValue::object();
    if (st.borders) {
        o["borders"] = int64_t(st.borders);
        JsonArray pens;
        for (const auto& p : st.pens)
            pens.emplace_back(JsonArray{int64_t(p.pattern), p.rgb ? JsonValue(int64_t(*p.rgb)) : JsonValue{}});
        o["border_pens"] = std::move(pens);
    }
    if (!st.font_name.empty()) o["font_name"] = st.font_name;
    if (st.font_tenths) o["font_tenths"] = int64_t(st.font_tenths);
    if (st.bold) o["b"] = true;
    if (st.italic) o["i"] = true;
    if (st.underline) o["u"] = true;
    if (st.font_color) o["fc"] = static_cast<int64_t>(*st.font_color);
    if (st.fill_color) o["bg"] = static_cast<int64_t>(*st.fill_color);
    if (st.align != HAlign::General) o["al"] = static_cast<int64_t>(st.align);
    if (!st.num_format.empty()) o["nf"] = st.num_format;
    if (st.wrap) o["wrap"] = true;
    return o;
}

// Sheets with at most this many styled cells keep the plain [row, col, style] list, which every
// AegisSheet version reads; bigger ones are written as a style table plus runs (see save).
constexpr size_t kStyleListLimit = 50'000;

// Byte key identifying a style, used to give each distinct style one table entry
std::string style_key(const CellStyle& st) {
    std::string k;
    k.reserve(48 + st.num_format.size());
    auto put32 = [&](uint32_t v) { k.append(reinterpret_cast<const char*>(&v), sizeof v); };
    k.push_back(static_cast<char>(st.borders));
    for (const auto& p : st.pens) {
        k.push_back(static_cast<char>(p.pattern));
        put32(p.rgb ? *p.rgb : 0xFF000000u);
    }
    k.push_back(static_cast<char>((st.bold ? 1 : 0) | (st.italic ? 2 : 0) | (st.underline ? 4 : 0) | (st.wrap ? 8 : 0)));
    put32(st.font_color ? *st.font_color : 0xFF000000u);
    put32(st.fill_color ? *st.fill_color : 0xFF000000u);
    k.push_back(static_cast<char>(st.align));
    put32(static_cast<uint32_t>(st.font_name.size()));
    k += st.font_name;
    put32(st.font_tenths);
    k += st.num_format;
    return k;
}

CellStyle style_from_json(const JsonValue& o) {
    CellStyle st;
    if (auto v = o.get("font_name"); v && v->as_string()) st.font_name = *v->as_string();
    if (auto v = o.get("font_tenths"); v && v->as_int()) st.font_tenths = int(std::clamp<int64_t>(*v->as_int(), 0, 4090));
    if (const auto* v = o.get("borders"); v && v->as_int()) st.borders = uint8_t(*v->as_int() & 15);
    if (auto v = o.get("border_pens"); v && v->as_array() && v->as_array()->size() == 4) {
        for (size_t i = 0; i < 4; ++i) {
            auto pen = (*v->as_array())[i].as_array();
            if (!pen || pen->size() != 2 || !(*pen)[0].as_int()) continue;
            st.pens[i].pattern = uint8_t(std::clamp<int64_t>(*(*pen)[0].as_int(), 1, 13));
            if (auto rgb = (*pen)[1].as_int()) st.pens[i].rgb = uint32_t(*rgb) & 0xffffff;
        }
    }
    if (const auto* v = o.get("b"); v && v->as_bool()) st.bold = *v->as_bool();
    if (const auto* v = o.get("i"); v && v->as_bool()) st.italic = *v->as_bool();
    if (const auto* v = o.get("u"); v && v->as_bool()) st.underline = *v->as_bool();
    if (const auto* v = o.get("fc"); v && v->as_int()) st.font_color = static_cast<uint32_t>(*v->as_int() & 0xFFFFFF);
    if (const auto* v = o.get("bg"); v && v->as_int()) st.fill_color = static_cast<uint32_t>(*v->as_int() & 0xFFFFFF);
    if (const auto* v = o.get("al"); v && v->as_int()) st.align = static_cast<HAlign>(std::clamp<int64_t>(*v->as_int(), 0, 3));
    if (const auto* v = o.get("nf"); v && v->as_string()) st.num_format = *v->as_string();
    if (const auto* v = o.get("wrap"); v && v->as_bool()) st.wrap = *v->as_bool();
    return st;
}

void contract_fields_to_json(const ColumnSchema& cs, JsonValue& co) {
    if (cs.not_null) co["not_null"] = true;
    if (cs.unique) co["unique"] = true;
    if (!cs.regex_pattern.empty()) co["regex"] = cs.regex_pattern;
    if (!cs.min_val.empty()) co["min"] = cs.min_val;
    if (!cs.max_val.empty()) co["max"] = cs.max_val;
}

// Bounds may be written as JSON numbers in hand-made schema files; keep their exact text
std::string bound_text(const JsonValue* v) {
    if (!v) return {};
    if (auto s = v->as_string()) return std::string(trim_sv(*s));
    if (auto i = v->as_int()) return std::to_string(*i);
    if (auto d = v->as_double()) return format_double_roundtrip(*d);
    return {};
}

void contract_fields_from_json(const JsonValue& cv, ColumnSchema& cs) {
    if (const auto* v = cv.get("not_null"); v && v->as_bool()) cs.not_null = *v->as_bool();
    if (const auto* v = cv.get("unique"); v && v->as_bool()) cs.unique = *v->as_bool();
    if (const auto* v = cv.get("regex"); v && v->as_string()) cs.regex_pattern = *v->as_string();
    else if (const auto* v2 = cv.get("regex_pattern"); v2 && v2->as_string()) cs.regex_pattern = *v2->as_string();
    cs.min_val = bound_text(cv.get("min") ? cv.get("min") : cv.get("min_val"));
    cs.max_val = bound_text(cv.get("max") ? cv.get("max") : cv.get("max_val"));
}

JsonValue coord_json(CellCoord c) {
    return JsonValue(c.to_a1());
}

std::optional<CellCoord> coord_from(const JsonValue* v) {
    if (!v || !v->as_string()) return std::nullopt;
    return CellCoord::from_a1(*v->as_string());
}

JsonValue scenario_snapshot_to_json(const ScenarioSnapshot& snap) {
    JsonArray sheets;
    for (const auto& ss : snap.sheets) {
        JsonValue so = JsonValue::object();
        so["name"] = ss.name;
        JsonArray cols;
        for (const auto& cs : ss.columns) {
            JsonValue co = JsonValue::object();
            co["name"] = cs.name;
            co["type"] = std::string(to_string(cs.type));
            co["unit"] = cs.unit.to_string();
            co["encrypted"] = cs.encrypted;
            co["key_id"] = cs.key_id;
            if (!cs.enc_uid.empty()) co["enc_uid"] = cs.enc_uid;
            co["width_px"] = static_cast<int64_t>(cs.width_px);
            contract_fields_to_json(cs, co);
            cols.push_back(std::move(co));
        }
        so["columns"] = std::move(cols);

        JsonArray cells;
        for (const auto& [coord, cd] : ss.cells) {
            JsonValue ce = JsonValue::object();
            ce["r"] = static_cast<int64_t>(coord.row);
            ce["c"] = static_cast<int64_t>(coord.col);
            if (cd.exists) ce["e"] = true;
            if (cd.is_formula) ce["f"] = true;
            if (!cd.encrypted && !cd.raw_input.empty()) ce["v"] = cd.raw_input;
            if (cd.force_text) ce["t"] = true;
            if (cd.is_error) ce["err"] = true;
            if (cd.style.has_value() && !cd.style->is_default()) ce["st"] = style_to_json(*cd.style);
            if (cd.encrypted) {
                ce["enc"] = true;
                if (cd.encrypted_blob.has_value()) {
                    JsonValue b = JsonValue::object();
                    b["n"] = security::to_hex(cd.encrypted_blob->nonce);
                    b["c"] = security::to_hex(cd.encrypted_blob->ciphertext);
                    b["t"] = security::to_hex(cd.encrypted_blob->tag);
                    ce["blob"] = std::move(b);
                }
            }
            cells.push_back(std::move(ce));
        }
        so["cells"] = std::move(cells);
        if (ss.has_merges) {
            JsonArray merges;
            for (const auto& [a, b] : ss.merges) merges.emplace_back(JsonArray{coord_json(a), coord_json(b)});
            so["merges"] = std::move(merges);
        }
        sheets.push_back(std::move(so));
    }
    return JsonValue(std::move(sheets));
}

ScenarioSnapshot scenario_snapshot_from_json(const JsonValue* arr_v) {
    ScenarioSnapshot snap;
    if (!arr_v || !arr_v->as_array()) return snap;
    for (const auto& so : *arr_v->as_array()) {
        const auto* sname = so.get("name");
        const auto* cols = so.get("columns");
        if (!sname || !sname->as_string() || !cols || !cols->as_array()) continue;
        ScenarioSheetSnapshot ss;
        ss.name = *sname->as_string();
        for (const auto& cv : *cols->as_array()) {
            ColumnSchema cs;
            if (const auto* n = cv.get("name"); n && n->as_string()) cs.name = *n->as_string();
            if (const auto* t = cv.get("type"); t && t->as_string()) cs.type = parse_strong_type(*t->as_string()).value_or(StrongType::Any);
            if (const auto* u = cv.get("unit"); u && u->as_string() && !u->as_string()->empty()) {
                if (auto pu = Unit::parse(*u->as_string())) cs.unit = *pu;
            }
            if (const auto* e = cv.get("encrypted"); e && e->as_bool()) cs.encrypted = *e->as_bool();
            if (const auto* k = cv.get("key_id"); k && k->as_string()) cs.key_id = *k->as_string();
            if (const auto* uid = cv.get("enc_uid"); uid && uid->as_string()) cs.enc_uid = *uid->as_string();
            if (const auto* w = cv.get("width_px"); w && w->as_int()) {
                cs.width_px = static_cast<uint32_t>(std::clamp<int64_t>(*w->as_int(), 40, 1790));
            }
            contract_fields_from_json(cv, cs);
            ss.columns.push_back(std::move(cs));
        }
        if (const auto* cells = so.get("cells"); cells && cells->as_array()) {
            for (const auto& ce : *cells->as_array()) {
                const auto* rv = ce.get("r");
                const auto* cv = ce.get("c");
                if (!rv || !rv->as_int() || !cv || !cv->as_int()) continue;
                if (*rv->as_int() < 0 || *rv->as_int() > static_cast<int64_t>(kWholeColumnLastRow)) continue;
                if (*cv->as_int() < 0 || *cv->as_int() >= 1024) continue;
                CellCoord coord{static_cast<uint64_t>(*rv->as_int()), static_cast<uint32_t>(*cv->as_int())};
                ScenarioCellData cd;
                if (const auto* e = ce.get("e"); e && e->as_bool()) cd.exists = *e->as_bool();
                if (const auto* f = ce.get("f"); f && f->as_bool()) cd.is_formula = *f->as_bool();
                if (const auto* v = ce.get("v"); v && v->as_string()) cd.raw_input = *v->as_string();
                if (const auto* t = ce.get("t"); t && t->as_bool()) cd.force_text = *t->as_bool();
                if (const auto* er = ce.get("err"); er && er->as_bool()) cd.is_error = *er->as_bool();
                if (const auto* st = ce.get("st"); st && st->is_object()) {
                    CellStyle s = style_from_json(*st);
                    if (!s.is_default()) cd.style = std::move(s);
                }
                if (const auto* enc = ce.get("enc"); enc && enc->as_bool() && *enc->as_bool()) {
                    cd.encrypted = true;
                    cd.raw_input.clear(); // Fail-closed: never restore plaintext on encrypted entry
                    if (const auto* bv = ce.get("blob"); bv && bv->is_object()) {
                        const auto *bn = bv->get("n"), *bc = bv->get("c"), *bt = bv->get("t");
                        if (bn && bn->as_string() && bc && bc->as_string() && bt && bt->as_string()) {
                            auto nb = security::from_hex(*bn->as_string());
                            auto cb = security::from_hex(*bc->as_string());
                            auto tb = security::from_hex(*bt->as_string());
                            if (nb && cb && tb) {
                                cd.encrypted_blob = EncryptedCellBlob{std::move(*nb), std::move(*cb), std::move(*tb)};
                                cd.exists = true;
                            }
                        }
                    }
                }
                if (!cd.is_empty_all()) ss.cells[coord] = std::move(cd);
            }
        }
        if (const auto* mv = so.get("merges"); mv && mv->as_array()) {
            ss.has_merges = true;
            for (const auto& item : *mv->as_array()) {
                const auto* pair = item.as_array();
                if (!pair || pair->size() != 2) continue;
                auto a = coord_from(&pair->front()), b = coord_from(&pair->back());
                if (a && b && a->row <= b->row && a->col <= b->col && b->col < 1024) ss.merges.emplace_back(*a, *b);
            }
        }
        snap.sheets.push_back(std::move(ss));
    }
    return snap;
}

} // namespace

namespace {
constexpr const char* kV3Mime = "application/vnd.aegissheet+zip";

bool looks_like_zip(std::string_view raw) {
    return raw.size() >= 4 && raw[0] == 'P' && raw[1] == 'K' && raw[2] == 3 && raw[3] == 4;
}

// v3 container -> the v2 root object (sheets get their "columns" back, "commits" its history)
std::optional<JsonValue> merge_v3_parts(std::string_view raw, std::string& out_error) {
    std::span<const uint8_t> bytes(reinterpret_cast<const uint8_t*>(raw.data()), raw.size());
    auto parts = io::zip_unpack(bytes, kMaxAegisV3Unpacked, out_error);
    if (!parts) return std::nullopt;
    std::map<std::string, std::string> by_name;
    for (auto& [n, c] : *parts) by_name[n] = std::move(c);
    auto mime = by_name.find("mimetype");
    if (mime == by_name.end() || mime->second != kV3Mime) {
        out_error = "Not an AegisSheet file (mimetype)";
        return std::nullopt;
    }
    auto wbp = by_name.find("workbook.json");
    if (wbp == by_name.end()) {
        out_error = "workbook.json is missing";
        return std::nullopt;
    }
    std::string perr;
    auto root = JsonValue::parse(wbp->second, perr);
    if (!root || !root->is_object()) {
        out_error = "Malformed workbook.json: " + perr;
        return std::nullopt;
    }
    if (auto* sheets = (*root)["sheets"].as_array_mut()) {
        for (auto& sh : *sheets) {
            auto* obj = sh.as_object_mut();
            if (!obj) continue;
            auto ref = obj->find("columns_part");
            if (ref == obj->end() || !ref->second.as_string()) continue;
            const std::string part_name = *ref->second.as_string();
            auto it = by_name.find(part_name);
            if (it == by_name.end()) {
                out_error = "Sheet part missing: " + part_name;
                return std::nullopt;
            }
            auto cols = JsonValue::parse(it->second, perr);
            if (!cols || !cols->as_array()) {
                out_error = "Malformed " + part_name + ": " + perr;
                return std::nullopt;
            }
            obj->erase(ref);
            (*obj)["columns"] = std::move(*cols);
            it->second.clear();
            it->second.shrink_to_fit();
        }
    }
    if (auto hp = by_name.find("history.json"); hp != by_name.end()) {
        auto commits = JsonValue::parse(hp->second, perr);
        if (!commits || !commits->as_array()) {
            out_error = "Malformed history.json: " + perr;
            return std::nullopt;
        }
        (*root)["commits"] = std::move(*commits);
    }
    return root;
}
} // namespace

std::optional<std::string> read_aegis_json_text(const std::string& utf8_path, std::string& out_error) {
    std::ifstream ifs(security::utf8_to_fs_path(utf8_path), std::ios::binary);
    if (!ifs) {
        out_error = "Unable to open " + utf8_path;
        return std::nullopt;
    }
    std::string raw((std::istreambuf_iterator<char>(ifs)), std::istreambuf_iterator<char>());
    if (!looks_like_zip(raw)) return raw;
    auto root = merge_v3_parts(raw, out_error);
    if (!root) return std::nullopt;
    return root->dump();
}

bool save_aegis_file(
    const Workbook& wb,
    const security::CryptoKeyStore& keystore,
    const std::string& utf8_path,
    std::string& out_error,
    std::filesystem::file_time_type* expected_version,
    const security::WasmSandbox* wasm,
    AegisFormat format) {
    JsonValue root = JsonValue::object();
    root["format"] = "AegisSheet-v1";
    root["version"] = 2; // v2: lossless numbers + per-column encryption IDs (AAD v2)

    if (!wb.vba_project.empty()) root["vba_project"] = security::to_hex(wb.vba_project);
    if (!wb.code_name.empty()) root["code_name"] = wb.code_name;
    // 1. Key metadata (salts, PBKDF2 iterations, GCM verifiers)
    JsonArray kmeta_arr;
    for (const auto& [kid, meta] : keystore.all_key_metadata()) {
        JsonValue km = JsonValue::object();
        km["key_id"] = kid;
        km["salt"] = security::to_hex(meta.salt);
        km["iterations"] = static_cast<int64_t>(meta.iterations);
        JsonValue ver = JsonValue::object();
        ver["nonce"] = security::to_hex(meta.verifier.nonce);
        ver["ct"] = security::to_hex(meta.verifier.ciphertext);
        ver["tag"] = security::to_hex(meta.verifier.tag);
        km["verifier"] = std::move(ver);
        kmeta_arr.push_back(std::move(km));
    }
    root["key_metadata"] = std::move(kmeta_arr);

    // 2. Sheets
    JsonArray sheets_arr;
    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        if (!sh) continue;
        JsonValue sh_obj = JsonValue::object();
        sh_obj["name"] = sh->name;
        if (sh->layer_link.layer != SheetLayer::Standard || !sh->layer_link.source_sheet.empty() || sh->layer_link.read_only) {
            JsonValue ll = JsonValue::object();
            ll["layer"] = static_cast<int64_t>(sh->layer_link.layer);
            ll["source"] = sh->layer_link.source_sheet;
            ll["read_only"] = sh->layer_link.read_only;
            sh_obj["layer_link"] = std::move(ll);
        }
        if (sh->sql_binding.active && !sh->sql_binding.sql.empty()) {
            JsonValue sb = JsonValue::object();
            sb["active"] = true;
            sb["sql"] = sh->sql_binding.sql;
            sb["last_rows"] = static_cast<int64_t>(sh->sql_binding.last_rows);
            sh_obj["sql_binding"] = std::move(sb);
        }
        sh_obj["frozen_rows"] = int64_t(sh->frozen_rows);
        sh_obj["frozen_cols"] = int64_t(sh->frozen_cols);
        if (!sh->code_name.empty()) sh_obj["code_name"] = sh->code_name;
        sh_obj["max_row"] = static_cast<int64_t>(sh->max_row);

        JsonArray cols_arr;
        for (const auto& col : sh->columns) {
            JsonValue co = JsonValue::object();
            co["name"] = col.schema.name;
            co["type"] = std::string(to_string(col.schema.type));
            co["unit"] = col.schema.unit.to_string();
            co["encrypted"] = col.schema.encrypted;
            co["key_id"] = col.schema.key_id;
            if (!col.schema.enc_uid.empty()) co["enc_uid"] = col.schema.enc_uid;
            co["width_px"] = static_cast<int64_t>(col.schema.width_px);
            contract_fields_to_json(col.schema, co);

            JsonArray vals_arr;
            JsonArray forms_arr;
            JsonArray blobs_arr;

            for (uint64_t r : col.occupied_rows()) {
                if (auto f = col.get_formula(r)) {
                    JsonArray entry;
                    entry.emplace_back(static_cast<int64_t>(r));
                    entry.emplace_back(*f);
                    forms_arr.push_back(std::move(entry));
                } else if (const auto* b = col.get_encrypted_blob(r)) {
                    JsonArray entry;
                    entry.emplace_back(static_cast<int64_t>(r));
                    entry.emplace_back(security::to_hex(b->nonce));
                    entry.emplace_back(security::to_hex(b->ciphertext));
                    entry.emplace_back(security::to_hex(b->tag));
                    blobs_arr.push_back(std::move(entry));
                } else {
                    CellValue v = col.get_raw_non_formula_value(r);
                    if (!v.is_empty()) {
                        JsonArray entry;
                        entry.emplace_back(static_cast<int64_t>(r));
                        entry.emplace_back(v.to_storage_string(true));
                        if (v.is_string() && !parse_strict_value(v.to_raw_string(),col.schema.type,col.schema.unit).value.is_string()) entry.emplace_back("text");
                        else if (v.is_error()) entry.emplace_back("error");
                        vals_arr.push_back(std::move(entry));
                    }
                }
            }

            co["values"] = std::move(vals_arr);
            co["formulas"] = std::move(forms_arr);
            co["encrypted_blobs"] = std::move(blobs_arr);
            cols_arr.push_back(std::move(co));
        }
        sh_obj["columns"] = std::move(cols_arr);

        // Presentation layer: formatting, conditional formats, filter, charts
        if (sh->styles.size() <= kStyleListLimit) {
            JsonArray styles_arr;
            for (const auto& [cc, st] : sh->styles) {
                JsonArray e;
                e.emplace_back(static_cast<int64_t>(cc.row));
                e.emplace_back(static_cast<int64_t>(cc.col));
                e.push_back(style_to_json(st));
                styles_arr.push_back(std::move(e));
            }
            sh_obj["styles"] = std::move(styles_arr);
        } else {
            // A big imported sheet repeats a few styles down whole columns (2 million entries for a
            // 540,000-row Excel export). Writing each distinct style once plus [col, first_row,
            // last_row, style] runs makes saving and opening such a file several times faster.
            std::unordered_map<std::string, int64_t> palette;
            JsonArray table;
            std::vector<std::tuple<uint32_t, uint64_t, int64_t>> cells;
            cells.reserve(sh->styles.size());
            for (const auto& [cc, st] : sh->styles) {
                auto [it, fresh] = palette.try_emplace(style_key(st), static_cast<int64_t>(table.size()));
                if (fresh) table.push_back(style_to_json(st));
                cells.emplace_back(cc.col, cc.row, it->second);
            }
            std::sort(cells.begin(), cells.end());
            JsonArray runs;
            for (size_t i = 0; i < cells.size();) {
                const auto [col, first, idx] = cells[i];
                uint64_t last = first;
                size_t j = i + 1;
                while (j < cells.size() && std::get<0>(cells[j]) == col && std::get<1>(cells[j]) == last + 1 &&
                       std::get<2>(cells[j]) == idx) {
                    ++last;
                    ++j;
                }
                runs.emplace_back(JsonArray{int64_t(col), int64_t(first), int64_t(last), idx});
                i = j;
            }
            sh_obj["style_table"] = std::move(table);
            sh_obj["style_runs"] = std::move(runs);
        }
        JsonArray macros;
        for (const auto& [name, m] : sh->macros) {
            JsonValue t = JsonValue::object();
            t["name"] = name;
            t["origin"] = coord_json(m.origin);
            t["columns"] = int64_t(m.columns);
            JsonArray inputs;
            for (const auto& s : m.inputs)
                inputs.emplace_back(s);
            t["inputs"] = std::move(inputs);
            macros.push_back(std::move(t));
        }
        sh_obj["cell_macros"] = std::move(macros);
        JsonArray pivots;
        for (const auto& p : sh->pivots) {
            JsonValue t = JsonValue::object();
            t["name"] = p.name;
            t["sheet"] = p.source_sheet;
            t["caption"] = p.caption;
            t["from"] = coord_json(p.source.start);
            t["to"] = coord_json(p.source.end);
            t["out_from"] = coord_json(p.output.start);
            t["out_to"] = coord_json(p.output.end);
            t["group"] = int64_t(p.group_col);
            t["value"] = int64_t(p.value_col);
            t["op"] = int64_t(p.op);
            pivots.push_back(std::move(t));
        }
        sh_obj["pivots"] = std::move(pivots);
        JsonArray merges;
        for (const auto& m : sh->merges)
            merges.emplace_back(JsonArray{coord_json(m.start), coord_json(m.end)});
        sh_obj["merges"] = std::move(merges);
        JsonArray rules_arr;
        for (const auto& r : sh->cond_rules) {
            JsonValue o = JsonValue::object();
            o["from"] = coord_json(r.start);
            o["to"] = coord_json(r.end);
            o["kind"] = static_cast<int64_t>(r.kind);
            if (r.midpoint_color) o["mid_color"] = int64_t(*r.midpoint_color);
            o["low_color"] = static_cast<int64_t>(r.low_color);
            o["criterion"] = r.criterion;
            o["style"] = style_to_json(r.style);
            rules_arr.push_back(std::move(o));
        }
        sh_obj["cond_rules"] = std::move(rules_arr);
        JsonArray heights_arr;
        for (const auto& [r, h] : sh->row_heights)
            heights_arr.emplace_back(JsonArray{static_cast<int64_t>(r), static_cast<int64_t>(h)});
        sh_obj["row_heights"] = std::move(heights_arr);
        if (!sh->hidden_rows.empty()) {
            JsonArray hr;
            for (uint64_t r : sh->hidden_rows) hr.emplace_back(static_cast<int64_t>(r));
            sh_obj["hidden_rows"] = std::move(hr);
        }
        if (!sh->hidden_cols.empty()) {
            JsonArray hc;
            for (uint32_t c : sh->hidden_cols) hc.emplace_back(static_cast<int64_t>(c));
            sh_obj["hidden_cols"] = std::move(hc);
        }
        auto text_map = [&](const std::map<CellCoord, std::string>& m) {
            JsonArray arr;
            for (const auto& [cc, t] : m) arr.emplace_back(JsonArray{coord_json(cc), t});
            return arr;
        };
        if (!sh->notes.empty()) sh_obj["notes"] = text_map(sh->notes);
        if (!sh->links.empty()) sh_obj["links"] = text_map(sh->links);
        JsonArray validations_arr;
        for (const auto& v : sh->validations) {
            JsonValue o = JsonValue::object();
            o["from"] = coord_json(v.range.start);
            o["to"] = coord_json(v.range.end);
            o["spec"] = validation_spec(v);
            validations_arr.push_back(std::move(o));
        }
        sh_obj["validations"] = std::move(validations_arr);
        if (sh->filter.active) {
            JsonValue f = JsonValue::object();
            f["header_row"] = static_cast<int64_t>(sh->filter.header_row);
            f["c0"] = static_cast<int64_t>(sh->filter.c0);
            f["c1"] = static_cast<int64_t>(sh->filter.c1);
            JsonArray crit;
            for (const auto& [c, t] : sh->filter.criteria) {
                JsonArray e;
                e.emplace_back(static_cast<int64_t>(c));
                e.emplace_back(t);
                if (auto it = sh->filter.second.find(c); it != sh->filter.second.end()) {
                    e.emplace_back(it->second.criterion);
                    e.emplace_back(it->second.conjunction);
                }
                if (auto it = sh->filter.values.find(c); it != sh->filter.values.end()) {
                    JsonArray values;
                    for (const auto& val : it->second) values.emplace_back(val);
                    e.emplace_back(std::move(values));
                }
                crit.push_back(std::move(e));
            }
            f["criteria"] = std::move(crit);
            sh_obj["filter"] = std::move(f);
        }
        JsonArray charts_arr;
        for (const auto& ch : sh->charts) {
            JsonValue o = JsonValue::object();
            o["type"] = static_cast<int64_t>(ch.type);
            o["title"] = ch.title;
            o["from"] = coord_json(ch.data_start);
            o["to"] = coord_json(ch.data_end);
            o["anchor"] = coord_json(ch.anchor);
            o["w"] = static_cast<int64_t>(ch.width_px);
            o["h"] = static_cast<int64_t>(ch.height_px);
            if (ch.show_data_labels) o["labels"] = true;
            if (!ch.show_legend) o["legend"] = false;
            if (!ch.show_gridlines) o["grid"] = false;
            if (!ch.series_names.empty()) {
                JsonArray names;
                for (const auto& name : ch.series_names) names.emplace_back(name);
                o["series_names"] = std::move(names);
            }
            if (ch.switch_row_col) o["switch_rc"] = true;
            charts_arr.push_back(std::move(o));
        }
        sh_obj["charts"] = std::move(charts_arr);
        sheets_arr.push_back(std::move(sh_obj));
    }
    root["sheets"] = std::move(sheets_arr);

    // Workbook exchange rates (absent in files without currency conversion)
    if (!wb.fx_rates().empty() || wb.fx_rates().valuation_date) {
        JsonValue fx = JsonValue::object();
        if (wb.fx_rates().valuation_date) fx["valuation_date"] = wb.fx_rates().valuation_date->to_string();
        JsonArray rates;
        for (const auto& r : wb.fx_rates().rates()) {
            JsonValue o = JsonValue::object();
            o["date"] = r.date.to_string();
            o["base"] = std::string(to_string(r.base));
            o["quote"] = std::string(to_string(r.quote));
            o["rate"] = r.rate.to_string(); // exact Decimal128 text, never a JSON double
            rates.push_back(std::move(o));
        }
        fx["rates"] = std::move(rates);
        root["fx"] = std::move(fx);
    }
    if (const auto names = wb.defined_names(); !names.empty()) {
        JsonArray arr;
        for (const auto& d : names) {
            JsonValue o = JsonValue::object();
            o["name"] = d.name;
            o["formula"] = d.formula;
            if (!d.comment.empty()) o["comment"] = d.comment;
            arr.push_back(std::move(o));
        }
        root["names"] = std::move(arr);
    }

    // 3. Git commit history (with unified audit metadata)
    JsonArray commits_arr;
    for (const auto& c : wb.versioning().commits()) {
        JsonValue co = JsonValue::object();
        co["id"] = static_cast<int64_t>(c.id);
        co["hash"] = c.hash;
        co["parent_id"] = static_cast<int64_t>(c.parent_id);
        co["branch"] = c.branch;
        co["author"] = c.author;
        co["actor_type"] = c.actor_type;
        co["actor_kind"] = std::string(to_string(c.actor_kind));
        co["actor_id"] = c.actor_id.empty() ? c.author : c.actor_id;
        if (!c.capability_token_id.empty()) co["capability_token_id"] = c.capability_token_id;
        co["timestamp_utc"] = c.timestamp_utc.empty() ? format_utc_timestamp(c.timestamp_ms) : c.timestamp_utc;
        if (!c.rationale.empty()) co["rationale"] = c.rationale;
        co["message"] = c.message;
        co["timestamp_ms"] = c.timestamp_ms;

        JsonArray ch_arr;
        for (const auto& ch : c.changes) {
            JsonValue cho = JsonValue::object();
            cho["sheet"] = ch.sheet;
            cho["cell"] = ch.coord.to_a1();
            cho["be"] = ch.before.exists;
            cho["bf"] = ch.before.is_formula;
            cho["br"] = ch.before.raw_input;
            cho["ae"] = ch.after.exists;
            cho["af"] = ch.after.is_formula;
            cho["ar"] = ch.after.raw_input;
            if (ch.encrypted) {
                cho["enc"] = true;
                if (!ch.before_hash.empty()) cho["bhash"] = ch.before_hash;
                if (!ch.after_hash.empty()) cho["ahash"] = ch.after_hash;
            }
            ch_arr.push_back(std::move(cho));
        }
        co["changes"] = std::move(ch_arr);
        commits_arr.push_back(std::move(co));
    }
    root["commits"] = std::move(commits_arr);

    // 4. Sandboxed WASM UDF modules & bindings (persisted with SHA-256 integrity hash)
    if (wasm) {
        JsonArray wmods;
        for (const auto& mname : wasm->list_modules()) {
            const auto* mod = wasm->get_module(mname);
            if (!mod || mod->raw_binary.empty()) continue;
            JsonValue mo = JsonValue::object();
            mo["name"] = mod->name;
            mo["sha256"] = mod->sha256_hex;
            mo["binary_hex"] = security::to_hex(mod->raw_binary);
            wmods.push_back(std::move(mo));
        }
        if (!wmods.empty()) root["wasm_modules"] = std::move(wmods);

        JsonArray wudfs;
        for (const auto& u : wasm->list_udfs()) {
            JsonValue uo = JsonValue::object();
            uo["udf_name"] = u.udf_name;
            uo["module"] = u.module_name;
            uo["func"] = u.export_func;
            uo["abi"] = std::string(security::to_string(u.abi));
            if (!u.description.empty()) uo["description"] = u.description;
            wudfs.push_back(std::move(uo));
        }
        if (!wudfs.empty()) root["wasm_udfs"] = std::move(wudfs);
    }

    // 4b. Pending AI drafts (staging branches awaiting human review). Encrypted columns never
    //     appear here: the gatekeeper refuses AI patches to them.
    {
        JsonArray drafts;
        for (const auto& b : wb.versioning().list_branches(true)) {
            JsonValue bo = JsonValue::object();
            bo["name"] = b.name;
            bo["base_commit_id"] = static_cast<int64_t>(b.base_commit_id);
            bo["author"] = b.author;
            bo["description"] = b.description;
            if (!b.capability_token_id.empty()) bo["capability_token_id"] = b.capability_token_id;
            if (!b.rationale.empty()) bo["rationale"] = b.rationale;
            bo["created_ms"] = b.created_ms;
            JsonArray cells;
            for (const auto& [k, st] : b.overlay) {
                JsonValue ce = JsonValue::object();
                ce["sheet"] = k.sheet;
                ce["cell"] = k.coord.to_a1();
                ce["raw"] = st.exists ? st.raw_input : std::string();
                cells.push_back(std::move(ce));
            }
            bo["cells"] = std::move(cells);
            drafts.push_back(std::move(bo));
        }
        if (!drafts.empty()) root["staging_branches"] = std::move(drafts);
    }

    // 5. Local scenario branches (Git-style lightweight branches for 3-way diff & merge)
    const auto scen_branches = wb.versioning().list_scenario_branches();
    if (!scen_branches.empty() || wb.versioning().active_scenario_branch() != "main") {
        root["active_scenario_branch"] = wb.versioning().active_scenario_branch();
        JsonArray sbarr;
        for (const auto& sb : scen_branches) {
            JsonValue bo = JsonValue::object();
            bo["name"] = sb.name;
            bo["parent"] = sb.parent_branch;
            bo["base_commit_id"] = static_cast<int64_t>(sb.base_commit_id);
            if (!sb.description.empty()) bo["description"] = sb.description;
            bo["created_ms"] = sb.created_ms;
            bo["base_snapshot"] = scenario_snapshot_to_json(sb.base_snapshot);
            // Sync active branch head snapshot to live workbook state on save
            if (sb.name == wb.versioning().active_scenario_branch()) {
                bo["head_snapshot"] = scenario_snapshot_to_json(VersionControl::capture_scenario_snapshot(wb));
            } else {
                bo["head_snapshot"] = scenario_snapshot_to_json(sb.head_snapshot);
            }
            sbarr.push_back(std::move(bo));
        }
        root["scenario_branches"] = std::move(sbarr);
    }

    if (format == AegisFormat::V3) {
        // v3: a ZIP container. Each sheet's cells and the edit history are parts of their own, so no
        // single JSON text has to hold the whole workbook, and the file is compressed.
        root["version"] = 3;
        std::vector<std::pair<std::string, std::string>> parts;
        parts.emplace_back("mimetype", kV3Mime);
        if (auto* sheets = root["sheets"].as_array_mut()) {
            for (size_t i = 0; i < sheets->size(); ++i) {
                auto* obj = (*sheets)[i].as_object_mut();
                if (!obj) continue;
                auto cols = obj->find("columns");
                if (cols == obj->end()) continue;
                const std::string part_name = "sheets/" + std::to_string(i) + ".json";
                std::string body = cols->second.dump();
                if (body.size() > kMaxAegisFileBytes) {
                    out_error = "Sheet " + std::to_string(i + 1) + " is too large for one part (" + std::to_string(body.size() >> 20) + " MiB)";
                    return false;
                }
                obj->erase(cols);
                (*obj)["columns_part"] = part_name;
                parts.emplace_back(part_name, std::move(body));
            }
        }
        if (auto* top = root.as_object_mut()) {
            if (auto hist = top->find("commits"); hist != top->end()) {
                parts.emplace_back("history.json", hist->second.dump());
                top->erase(hist);
            }
        }
        std::string head = root.dump();
        if (head.size() > kMaxAegisFileBytes || parts.back().second.size() > kMaxAegisFileBytes) {
            out_error = "Workbook metadata or history too large for one part";
            return false;
        }
        parts.insert(parts.begin() + 1, {"workbook.json", std::move(head)});
        auto zip = io::zip_pack(parts, out_error);
        if (!zip) return false;
        const std::string_view payload(reinterpret_cast<const char*>(zip->data()), zip->size());
        return security::atomic_write_file_utf8(utf8_path, payload, out_error, expected_version);
    }

    // v2 (older readers): one compact JSON text. Indenting put every [row, value] pair on four
    // lines and made a 2-million-row sheet larger than the reader accepts. A file the reader would
    // refuse is never written.
    const std::string payload = root.dump();
    if (payload.size() > kMaxAegisFileBytes) {
        out_error = "Workbook too large for one .aegis file (" + std::to_string(payload.size() >> 20) +
                    " MiB > " + std::to_string(kMaxAegisFileBytes >> 20) + " MiB); split it into several workbooks";
        return false;
    }
    return security::atomic_write_file_utf8(utf8_path, payload, out_error, expected_version);
}

bool load_aegis_file(
    Workbook& out_wb,
    security::CryptoKeyStore& out_keystore,
    const std::string& utf8_path,
    std::string& out_error,
    security::WasmSandbox* out_wasm) {
    std::filesystem::path p = security::utf8_to_fs_path(utf8_path);
    std::ifstream ifs(p, std::ios::binary | std::ios::ate);
    if (!ifs) {
        out_error = "Unable to open .aegis file: " + utf8_path;
        return false;
    }
    auto sz = ifs.tellg();
    if (sz <= 0 || static_cast<uint64_t>(sz) > kMaxAegisV3FileBytes) {
        out_error = "Invalid .aegis file size";
        return false;
    }
    std::string raw(static_cast<size_t>(sz), '\0');
    ifs.seekg(0);
    if (!ifs.read(raw.data(), sz)) {
        out_error = "Failed reading .aegis file";
        return false;
    }

    std::string perr;
    std::optional<JsonValue> root_opt;
    if (looks_like_zip(raw)) { // v3 container
        root_opt = merge_v3_parts(raw, out_error);
        if (!root_opt) return false;
    } else {
        if (static_cast<uint64_t>(sz) > kMaxAegisFileBytes) {
            out_error = "Invalid .aegis file size";
            return false;
        }
        root_opt = JsonValue::parse(raw, perr);
    }
    raw.clear();
    raw.shrink_to_fit();
    if (!root_opt || !root_opt->is_object()) {
        out_error = "Malformed .aegis JSON: " + perr;
        return false;
    }
    const JsonValue& root = *root_opt;
    const auto* fmt = root.get("format");
    if (!fmt || !fmt->as_string() || *fmt->as_string() != "AegisSheet-v1") {
        out_error = "Unsupported .aegis format";
        return false;
    }

    Workbook wb;
    if (auto v = root.get("vba_project"); v && v->as_string()) {
        auto bytes = security::from_hex(*v->as_string());
        if (!bytes) {
            out_error = "Invalid embedded VBA project";
            return false;
        }
        wb.vba_project = std::move(*bytes);
    }
    if (auto v = root.get("code_name"); v && v->as_string()) wb.code_name = *v->as_string();
    out_keystore.lock_all();
    out_keystore.clear_all_metadata();

    // 1. Restore key metadata (keys stay locked until user enters passphrase!)
    if (const auto* kmeta = root.get("key_metadata"); kmeta && kmeta->as_array()) {
        for (const auto& km : *kmeta->as_array()) {
            const auto* kid = km.get("key_id");
            const auto* salt_hex = km.get("salt");
            const auto* iter_v = km.get("iterations");
            const auto* ver = km.get("verifier");
            if (!kid || !kid->as_string() || !salt_hex || !salt_hex->as_string() || !ver) continue;

            security::KeyMetadata meta;
            auto sbytes = security::from_hex(*salt_hex->as_string());
            if (!sbytes) continue;
            meta.salt = std::move(*sbytes);
            // A hostile file must not choose the KDF cost: -1 became ~4.3 billion rounds (unlocking
            // hangs the GUI and MCP for an hour), 1 would make the passphrase cheap to brute-force.
            // 50,000 is what the oldest files used; 600,000 is today's default.
            const int64_t iterations = (iter_v && iter_v->as_int()) ? *iter_v->as_int() : 50'000;
            if (iterations < security::CryptoKeyStore::kMinKdfIterations ||
                iterations > security::CryptoKeyStore::kMaxKdfIterations) {
                out_error = "Key '" + *kid->as_string() + "' has an invalid PBKDF2 iteration count (" +
                            std::to_string(iterations) + "; allowed 50,000 - 10,000,000)";
                return false;
            }
            meta.iterations = static_cast<uint32_t>(iterations);

            const auto* vn = ver->get("nonce");
            const auto* vc = ver->get("ct");
            const auto* vt = ver->get("tag");
            if (vn && vn->as_string() && vc && vc->as_string() && vt && vt->as_string()) {
                auto nb = security::from_hex(*vn->as_string());
                auto cb = security::from_hex(*vc->as_string());
                auto tb = security::from_hex(*vt->as_string());
                if (nb && cb && tb) {
                    meta.verifier.nonce = std::move(*nb);
                    meta.verifier.ciphertext = std::move(*cb);
                    meta.verifier.tag = std::move(*tb);
                    out_keystore.set_key_metadata(*kid->as_string(), std::move(meta));
                }
            }
        }
    }

    // 2. Restore sheets
    const auto* sheets_v = root.get("sheets");
    if (!sheets_v || !sheets_v->as_array() || sheets_v->as_array()->empty()) {
        out_error = "No sheets found in .aegis file";
        return false;
    }

    for (const auto& sh_v : *sheets_v->as_array()) {
        const auto* sname_v = sh_v.get("name");
        const auto* cols_v = sh_v.get("columns");
        if (!sname_v || !sname_v->as_string() || !cols_v || !cols_v->as_array()) continue;

        std::vector<ColumnSchema> schemas;
        for (const auto& cv : *cols_v->as_array()) {
            ColumnSchema cs;
            if (const auto* n = cv.get("name"); n && n->as_string()) cs.name = *n->as_string();
            if (const auto* t = cv.get("type"); t && t->as_string()) {
                cs.type = parse_strong_type(*t->as_string()).value_or(StrongType::Any);
            }
            if (const auto* u = cv.get("unit"); u && u->as_string() && !u->as_string()->empty()) {
                if (auto parsed_u = Unit::parse(*u->as_string())) cs.unit = *parsed_u;
            }
            if (const auto* e = cv.get("encrypted"); e && e->as_bool()) cs.encrypted = *e->as_bool();
            if (const auto* k = cv.get("key_id"); k && k->as_string()) cs.key_id = *k->as_string();
            if (const auto* u2 = cv.get("enc_uid"); u2 && u2->as_string()) cs.enc_uid = *u2->as_string();
            if (const auto* w = cv.get("width_px"); w && w->as_int()) {
                cs.width_px = static_cast<uint32_t>(std::clamp<int64_t>(*w->as_int(), 40, 1790));
            }
            contract_fields_from_json(cv, cs);
            if (validate_contract_definition(cs)) {
                // A damaged contract must not block opening the data: drop the rules, keep the cells
                cs.not_null = cs.unique = false;
                cs.regex_pattern.clear();
                cs.min_val.clear();
                cs.max_val.clear();
            }
            schemas.push_back(std::move(cs));
        }

        std::vector<std::string> file_uids;
        for (const auto& cs : schemas) file_uids.push_back(cs.enc_uid);
        if (!wb.create_sheet(*sname_v->as_string(), std::move(schemas))) continue;
        Sheet* sh = wb.get_sheet(*sname_v->as_string());
        if (!sh) continue;
        if (auto* v = sh_v.get("frozen_rows"); v && v->as_int()) sh->frozen_rows = std::clamp<int64_t>(*v->as_int(),0,2000000);
        if (auto* v = sh_v.get("frozen_cols"); v && v->as_int()) sh->frozen_cols = uint32_t(std::clamp<int64_t>(*v->as_int(),0,1024));
        if (auto v = sh_v.get("code_name"); v && v->as_string()) sh->code_name = *v->as_string();
        if (const auto* ll = sh_v.get("layer_link"); ll && ll->is_object()) {
            if (const auto* l = ll->get("layer"); l && l->as_int()) {
                sh->layer_link.layer = static_cast<SheetLayer>(std::clamp<int64_t>(*l->as_int(), 0, 3));
            }
            if (const auto* s = ll->get("source"); s && s->as_string()) sh->layer_link.source_sheet = *s->as_string();
            if (const auto* ro = ll->get("read_only"); ro && ro->as_bool()) sh->layer_link.read_only = *ro->as_bool();
        }
        if (const auto* sb = sh_v.get("sql_binding"); sb && sb->is_object()) {
            if (const auto* act = sb->get("active"); act && act->as_bool()) sh->sql_binding.active = *act->as_bool();
            if (const auto* q = sb->get("sql"); q && q->as_string()) sh->sql_binding.sql = *q->as_string();
            if (const auto* lr = sb->get("last_rows"); lr && lr->as_int()) {
                sh->sql_binding.last_rows = static_cast<uint64_t>(std::max<int64_t>(0, *lr->as_int()));
            }
        }
        // Keep the stored encryption identity exactly (empty = legacy v1 AAD, upgraded on unlock)
        for (size_t ci = 0; ci < sh->columns.size() && ci < file_uids.size(); ++ci) {
            if (sh->columns[ci].schema.encrypted) sh->columns[ci].schema.enc_uid = file_uids[ci];
        }
        if (const auto* mr = sh_v.get("max_row"); mr && mr->as_int()) {
            sh->max_row = static_cast<uint64_t>(std::max<int64_t>(0, *mr->as_int()));
        }

        const auto& col_arr = *cols_v->as_array();
        for (size_t ci = 0; ci < col_arr.size() && ci < sh->columns.size(); ++ci) {
            Column& col = sh->columns[ci];
            const JsonValue& cv = col_arr[ci];

            if (const auto* vals = cv.get("values"); vals && vals->as_array()) {
                for (const auto& entry : *vals->as_array()) {
                    const auto* ea = entry.as_array();
                    if (!ea || ea->size() < 2 || !(*ea)[0].as_int() || !(*ea)[1].as_string()) continue;
                    if (*(*ea)[0].as_int() < 0 || *(*ea)[0].as_int() > static_cast<int64_t>(kWholeColumnLastRow)) continue;
                    uint64_t r = static_cast<uint64_t>(*(*ea)[0].as_int());
                    auto pr = parse_strict_value(*(*ea)[1].as_string(), col.schema.type, col.schema.unit);
                    const auto& stored_text=*(*ea)[1].as_string();
                    if (ea->size()>=3 && (*ea)[2].as_string() && *(*ea)[2].as_string()=="text" &&
                        (col.schema.type==StrongType::Any || col.schema.type==StrongType::String))
                        col.set_value(r,CellValue::from_string(stored_text));
                    else if (ea->size()>=3 && (*ea)[2].as_string() && *(*ea)[2].as_string()=="error" && parse_error_literal(stored_text))
                        col.set_value(r,CellValue::from_error(*parse_error_literal(stored_text)));
                    else col.set_value(r, pr.ok ? pr.value : CellValue::from_string(stored_text));
                    sh->max_row = std::max(sh->max_row, r + 1);
                }
            }

            if (const auto* forms = cv.get("formulas"); forms && forms->as_array()) {
                for (const auto& entry : *forms->as_array()) {
                    const auto* ea = entry.as_array();
                    if (!ea || ea->size() < 2 || !(*ea)[0].as_int() || !(*ea)[1].as_string()) continue;
                    if (*(*ea)[0].as_int() < 0 || *(*ea)[0].as_int() > static_cast<int64_t>(kWholeColumnLastRow)) continue;
                    uint64_t r = static_cast<uint64_t>(*(*ea)[0].as_int());
                    auto cf = FormulaCompiler::compile(*(*ea)[1].as_string());
                    col.set_formula(r, *(*ea)[1].as_string(), std::move(cf));
                    sh->max_row = std::max(sh->max_row, r + 1);
                }
            }

            if (const auto* blobs = cv.get("encrypted_blobs"); blobs && blobs->as_array()) {
                for (const auto& entry : *blobs->as_array()) {
                    const auto* ea = entry.as_array();
                    if (!ea || ea->size() < 4 || !(*ea)[0].as_int() ||
                        !(*ea)[1].as_string() || !(*ea)[2].as_string() || !(*ea)[3].as_string()) continue;
                    if (*(*ea)[0].as_int() < 0 || *(*ea)[0].as_int() > static_cast<int64_t>(kWholeColumnLastRow)) continue;
                    uint64_t r = static_cast<uint64_t>(*(*ea)[0].as_int());
                    auto nb = security::from_hex(*(*ea)[1].as_string());
                    auto cb = security::from_hex(*(*ea)[2].as_string());
                    auto tb = security::from_hex(*(*ea)[3].as_string());
                    if (nb && cb && tb) {
                        col.set_encrypted_blob(r, EncryptedCellBlob{std::move(*nb), std::move(*cb), std::move(*tb)});
                        sh->max_row = std::max(sh->max_row, r + 1);
                    }
                }
            }
        }

        if (const auto* sv = sh_v.get("styles"); sv && sv->as_array()) {
            for (const auto& e : *sv->as_array()) {
                const auto* ea = e.as_array();
                if (!ea || ea->size() < 3 || !(*ea)[0].as_int() || !(*ea)[1].as_int()) continue;
                if (*(*ea)[0].as_int() < 0 || *(*ea)[1].as_int() < 0 || *(*ea)[1].as_int() >= 1024) continue;
                CellStyle st = style_from_json((*ea)[2]);
                if (!st.is_default()) {
                    sh->styles.set(CellCoord{static_cast<uint64_t>(*(*ea)[0].as_int()), static_cast<uint32_t>(*(*ea)[1].as_int())}, st);
                }
            }
        }
        // Compact form written for very large sheets: a style table and [col, first, last, index] runs
        if (const auto* tv = sh_v.get("style_table"), *rv = sh_v.get("style_runs"); tv && rv && tv->as_array() && rv->as_array()) {
            std::vector<CellStyle> table;
            table.reserve(tv->as_array()->size());
            for (const auto& s : *tv->as_array()) table.push_back(style_from_json(s));
            uint64_t total = 0;
            for (const auto& e : *rv->as_array()) {
                const auto* ea = e.as_array();
                if (!ea || ea->size() < 4) continue;
                const auto col = (*ea)[0].as_int(), first = (*ea)[1].as_int(), last = (*ea)[2].as_int(), idx = (*ea)[3].as_int();
                if (!col || !first || !last || !idx || *col < 0 || *col >= 1024 || *first < 0 || *last < *first ||
                    *last >= 1048576 || *idx < 0 || static_cast<size_t>(*idx) >= table.size())
                    continue;
                const CellStyle& st = table[static_cast<size_t>(*idx)];
                if (st.is_default()) continue;
                total += static_cast<uint64_t>(*last - *first + 1);
                if (total > 64'000'000) break; // a forged file cannot make us allocate without bound
                for (int64_t r = *first; r <= *last; ++r)
                    sh->styles.set(CellCoord{static_cast<uint64_t>(r), static_cast<uint32_t>(*col)}, st);
            }
        }
        if (auto list = sh_v.get("cell_macros"); list && list->as_array())
            for (const auto& t : *list->as_array()) {
                auto a = coord_from(t.get("origin"));
                auto c = t.get("columns"), n = t.get("name"), cells = t.get("inputs");
                if (!a || !c || !c->as_int() || *c->as_int() < 1 || *c->as_int() > 1024 || !n || !n->as_string() || !cells ||
                    !cells->as_array() || cells->as_array()->empty() || cells->as_array()->size() > 10000)
                    continue;
                CellMacro m{*a, uint32_t(*c->as_int())};
                for (const auto& v : *cells->as_array())
                    if (v.as_string()) m.inputs.push_back(*v.as_string());
                if (m.inputs.size() == cells->as_array()->size() && m.inputs.size() % m.columns == 0)
                    sh->macros[*n->as_string()] = std::move(m);
            }
        if (auto list = sh_v.get("pivots"); list && list->as_array())
            for (const auto& t : *list->as_array()) {
                auto a = coord_from(t.get("from")), b = coord_from(t.get("to")), x = coord_from(t.get("out_from")),
                     y = coord_from(t.get("out_to"));
                auto str = [&](const char* k) {
                    auto v = t.get(k);
                    return v && v->as_string() ? *v->as_string() : std::string{};
                };
                auto num = [&](const char* k) {
                    auto v = t.get(k);
                    return v && v->as_int() ? *v->as_int() : -1LL;
                };
                if (!a || !b || !x || !y || a->row >= b->row || b->row >= 1048576 || b->col >= 1024 || x->col >= 1023 ||
                    y->col != x->col + 1 || y->row < x->row || y->row >= 1048576 || num("group") < a->col || num("group") > b->col ||
                    num("value") < a->col || num("value") > b->col || num("op") < 0 || num("op") > 2)
                    continue;
                sh->pivots.push_back({str("name"),
                                      str("sheet"),
                                      {*a, *b},
                                      {*x, *y},
                                      uint32_t(num("group")),
                                      uint32_t(num("value")),
                                      PivotOp(num("op")),
                                      str("caption")});
            }
        if (const auto* ranges = sh_v.get("merges"); ranges && ranges->as_array()) {
            for (const auto& item : *ranges->as_array()) {
                auto pair = item.as_array();
                if (!pair || pair->size() != 2) continue;
                auto a = coord_from(&pair->front()), b = coord_from(&pair->back());
                if (a && b && a->row <= b->row && a->col <= b->col && b->col < 1024) sh->merges.push_back({*a, *b});
            }
        }
        if (const auto* rv = sh_v.get("cond_rules"); rv && rv->as_array()) {
            for (const auto& o : *rv->as_array()) {
                auto a = coord_from(o.get("from"));
                auto b = coord_from(o.get("to"));
                const auto* crit = o.get("criterion");
                if (!a || !b || !crit || !crit->as_string()) continue;
                CondRule r;
                r.start = *a;
                r.end = *b;
                if (auto v = o.get("kind"); v && v->as_int()) r.kind = static_cast<CondKind>(std::clamp<int64_t>(*v->as_int(), 0, 3));
                if (auto v = o.get("mid_color"); v && v->as_int()) r.midpoint_color = uint32_t(*v->as_int()) & 0xffffff;
                if (auto v = o.get("low_color"); v && v->as_int()) r.low_color = uint32_t(*v->as_int()) & 0xffffff;
                r.criterion = *crit->as_string();
                if (const auto* stv = o.get("style")) r.style = style_from_json(*stv);
                sh->cond_rules.push_back(std::move(r));
            }
        }
        if (const auto* hv = sh_v.get("row_heights"); hv && hv->as_array()) {
            for (const auto& e : *hv->as_array()) {
                const auto* ea = e.as_array();
                if (!ea || ea->size() != 2 || !(*ea)[0].as_int() || !(*ea)[1].as_int()) continue;
                const int64_t r = *(*ea)[0].as_int(), h = *(*ea)[1].as_int();
                if (r < 0 || r > static_cast<int64_t>(kWholeColumnLastRow) || h < 8 || h > 600) continue;
                sh->row_heights[static_cast<uint64_t>(r)] = static_cast<uint32_t>(h);
            }
        }
        if (const auto* hv = sh_v.get("hidden_rows"); hv && hv->as_array()) {
            for (const auto& e : *hv->as_array())
                if (auto r = e.as_int(); r && *r >= 0 && *r <= static_cast<int64_t>(kWholeColumnLastRow))
                    sh->hidden_rows.insert(static_cast<uint64_t>(*r));
        }
        auto read_text_map = [&](const char* key, std::map<CellCoord, std::string>& out, bool links) {
            const auto* v = sh_v.get(key);
            if (!v || !v->as_array()) return;
            for (const auto& e : *v->as_array()) {
                const auto* pair = e.as_array();
                if (!pair || pair->size() != 2 || !(*pair)[1].as_string()) continue;
                auto cc = coord_from(&(*pair)[0]);
                const std::string& t = *(*pair)[1].as_string();
                if (!cc || cc->col >= 1024 || t.empty() || t.size() > 32 * 1024) continue;
                if (links && !Workbook::link_allowed(t)) continue; // a file may not plant other link types
                out[*cc] = t;
            }
        };
        read_text_map("notes", sh->notes, false);
        read_text_map("links", sh->links, true);
        if (const auto* hv = sh_v.get("hidden_cols"); hv && hv->as_array()) {
            for (const auto& e : *hv->as_array())
                if (auto c = e.as_int(); c && *c >= 0 && *c < 1024) sh->hidden_cols.insert(static_cast<uint32_t>(*c));
        }
        if (const auto* vv = sh_v.get("validations"); vv && vv->as_array()) {
            for (const auto& o : *vv->as_array()) {
                auto a = coord_from(o.get("from"));
                auto b = coord_from(o.get("to"));
                const auto* spec = o.get("spec");
                if (!a || !b || a->row > b->row || a->col > b->col || b->col >= 1024 || !spec || !spec->as_string()) continue;
                if (auto v = parse_validation_spec(*spec->as_string(), {*a, *b})) sh->validations.push_back(std::move(*v));
            }
        }
        if (const auto* fv = sh_v.get("filter"); fv && fv->as_object()) {
            AutoFilter f;
            f.active = true;
            if (const auto* v = fv->get("header_row"); v && v->as_int()) f.header_row = static_cast<uint64_t>(std::max<int64_t>(0, *v->as_int()));
            if (const auto* v = fv->get("c0"); v && v->as_int()) f.c0 = static_cast<uint32_t>(std::clamp<int64_t>(*v->as_int(), 0, 1023));
            if (const auto* v = fv->get("c1"); v && v->as_int()) f.c1 = static_cast<uint32_t>(std::clamp<int64_t>(*v->as_int(), 0, 1023));
            if (const auto* cv2 = fv->get("criteria"); cv2 && cv2->as_array()) {
                for (const auto& e : *cv2->as_array()) {
                    const auto* ea = e.as_array();
                    if (ea && ea->size() >= 2 && (*ea)[0].as_int() && (*ea)[1].as_string()) {
                        auto c = static_cast<uint32_t>(std::clamp<int64_t>(*(*ea)[0].as_int(), 0, 1023));
                        f.criteria[c] = *(*ea)[1].as_string();
                        if (ea->size() == 3 && (*ea)[2].as_array()) {
                            auto& values = f.values[c];
                            for (auto& val : *(*ea)[2].as_array()) if (val.as_string()) values.insert(*val.as_string());
                        }
                        if (ea->size() >= 4 && (*ea)[2].as_string() && (*ea)[3].as_bool())
                            f.second[c] = {*(*ea)[2].as_string(), *(*ea)[3].as_bool()};
                    }
                }
            }
            sh->filter = std::move(f);
        }
        if (const auto* chv = sh_v.get("charts"); chv && chv->as_array()) {
            for (const auto& o : *chv->as_array()) {
                auto a = coord_from(o.get("from"));
                auto b = coord_from(o.get("to"));
                auto an = coord_from(o.get("anchor"));
                if (!a || !b || !an) continue;
                ChartSpec ch;
                ch.data_start = *a;
                ch.data_end = *b;
                ch.anchor = *an;
                if (const auto* v = o.get("type"); v && v->as_int()) ch.type = static_cast<ChartType>(std::clamp<int64_t>(*v->as_int(), 0, 6));
                if (const auto* v = o.get("title"); v && v->as_string()) ch.title = *v->as_string();
                if (const auto* v = o.get("w"); v && v->as_int()) ch.width_px = static_cast<uint32_t>(std::clamp<int64_t>(*v->as_int(), 160, 2000));
                if (const auto* v = o.get("h"); v && v->as_int()) ch.height_px = static_cast<uint32_t>(std::clamp<int64_t>(*v->as_int(), 120, 1500));
                if (const auto* v = o.get("labels"); v && v->as_bool()) ch.show_data_labels = *v->as_bool();
                if (const auto* v = o.get("legend"); v && v->as_bool()) ch.show_legend = *v->as_bool();
                if (const auto* v = o.get("grid"); v && v->as_bool()) ch.show_gridlines = *v->as_bool();
                if (auto v = o.get("series_names"); v && v->as_array())
                    for (const auto& name : *v->as_array()) ch.series_names.push_back(name.as_string() ? *name.as_string() : "");
                if (const auto* v = o.get("switch_rc"); v && v->as_bool()) ch.switch_row_col = *v->as_bool();
                sh->charts.push_back(std::move(ch));
            }
        }
    }

    // 3. Restore Git commits
    if (const auto* commits_v = root.get("commits"); commits_v && commits_v->as_array()) {
        std::vector<Commit> commits;
        for (const auto& cv : *commits_v->as_array()) {
            Commit c;
            if (const auto* v = cv.get("id"); v && v->as_int()) c.id = static_cast<uint64_t>(*v->as_int());
            if (const auto* v = cv.get("hash"); v && v->as_string()) c.hash = *v->as_string();
            if (const auto* v = cv.get("parent_id"); v && v->as_int()) c.parent_id = static_cast<uint64_t>(*v->as_int());
            if (const auto* v = cv.get("branch"); v && v->as_string()) c.branch = *v->as_string();
            if (const auto* v = cv.get("author"); v && v->as_string()) c.author = *v->as_string();
            if (const auto* v = cv.get("actor_type"); v && v->as_string()) c.actor_type = *v->as_string();
            if (const auto* v = cv.get("actor_kind"); v && v->as_string()) {
                c.actor_kind = parse_actor_kind(*v->as_string()).value_or(classify_actor_type(c.actor_type, c.author));
            } else {
                c.actor_kind = classify_actor_type(c.actor_type, c.author);
            }
            if (const auto* v = cv.get("actor_id"); v && v->as_string()) c.actor_id = *v->as_string();
            else c.actor_id = c.author;
            if (const auto* v = cv.get("capability_token_id"); v && v->as_string()) c.capability_token_id = *v->as_string();
            if (const auto* v = cv.get("rationale"); v && v->as_string()) c.rationale = *v->as_string();
            if (const auto* v = cv.get("message"); v && v->as_string()) c.message = *v->as_string();
            if (const auto* v = cv.get("timestamp_ms"); v && v->as_int()) c.timestamp_ms = *v->as_int();
            if (const auto* v = cv.get("timestamp_utc"); v && v->as_string()) c.timestamp_utc = *v->as_string();
            else c.timestamp_utc = format_utc_timestamp(c.timestamp_ms);

            if (const auto* chs = cv.get("changes"); chs && chs->as_array()) {
                for (const auto& cho : *chs->as_array()) {
                    CellChange ch;
                    if (const auto* v = cho.get("sheet"); v && v->as_string()) ch.sheet = *v->as_string();
                    if (const auto* v = cho.get("cell"); v && v->as_string()) {
                        if (auto coord = CellCoord::from_a1(*v->as_string())) ch.coord = *coord;
                    }
                    if (const auto* v = cho.get("be"); v && v->as_bool()) ch.before.exists = *v->as_bool();
                    if (const auto* v = cho.get("bf"); v && v->as_bool()) ch.before.is_formula = *v->as_bool();
                    if (const auto* v = cho.get("br"); v && v->as_string()) ch.before.raw_input = *v->as_string();
                    if (const auto* v = cho.get("ae"); v && v->as_bool()) ch.after.exists = *v->as_bool();
                    if (const auto* v = cho.get("af"); v && v->as_bool()) ch.after.is_formula = *v->as_bool();
                    if (const auto* v = cho.get("ar"); v && v->as_string()) ch.after.raw_input = *v->as_string();
                    if (const auto* v = cho.get("enc"); v && v->as_bool()) ch.encrypted = *v->as_bool();
                    // Only ciphertext digests ("enc:...") are kept; a digest of plaintext (written by
                    // early Phase 2 builds) is brute-forceable metadata and is dropped on load.
                    if (const auto* v = cho.get("bhash"); v && v->as_string() && v->as_string()->rfind("enc:", 0) == 0)
                        ch.before_hash = *v->as_string();
                    if (const auto* v = cho.get("ahash"); v && v->as_string() && v->as_string()->rfind("enc:", 0) == 0)
                        ch.after_hash = *v->as_string();
                    c.changes.push_back(std::move(ch));
                }
            }
            commits.push_back(std::move(c));
        }
        wb.versioning().restore_commits(std::move(commits));
    }

    // 3a. Pending AI drafts: each cell is validated again against the loaded workbook (a draft that
    //     no longer fits, e.g. its column became encrypted, is dropped rather than trusted)
    if (const auto* drafts = root.get("staging_branches"); drafts && drafts->as_array()) {
        for (const auto& bo : *drafts->as_array()) {
            const auto* bn = bo.get("name");
            const auto* cells = bo.get("cells");
            if (!bn || !bn->as_string() || bn->as_string()->empty() || !cells || !cells->as_array()) continue;
            StagingBranch b;
            b.name = *bn->as_string();
            if (const auto* v = bo.get("base_commit_id"); v && v->as_int()) b.base_commit_id = static_cast<uint64_t>(std::max<int64_t>(0, *v->as_int()));
            if (const auto* v = bo.get("author"); v && v->as_string()) b.author = *v->as_string();
            if (const auto* v = bo.get("description"); v && v->as_string()) b.description = *v->as_string();
            if (const auto* v = bo.get("capability_token_id"); v && v->as_string()) b.capability_token_id = *v->as_string();
            if (const auto* v = bo.get("rationale"); v && v->as_string()) b.rationale = *v->as_string();
            if (const auto* v = bo.get("created_ms"); v && v->as_int()) b.created_ms = *v->as_int();
            bool all_ok = true;
            for (const auto& ce : *cells->as_array()) {
                const auto* sh = ce.get("sheet");
                const auto* cell = ce.get("cell");
                const auto* rawv = ce.get("raw");
                if (!sh || !sh->as_string() || !cell || !cell->as_string() || !rawv || !rawv->as_string()) { all_ok = false; break; }
                auto coord = CellCoord::from_a1(*cell->as_string());
                if (!coord) { all_ok = false; break; }
                RawCellState st;
                if (!wb.validate_patch_for_staging(*sh->as_string(), *coord, *rawv->as_string(), st).first) { all_ok = false; break; }
                const Sheet* target = wb.get_sheet(*sh->as_string());
                b.overlay[FullCellKey{target ? target->name : *sh->as_string(), *coord}] = std::move(st);
            }
            if (all_ok && !b.overlay.empty()) wb.versioning().restore_staging_branch(std::move(b));
        }
    }

    // 3b. Restore local scenario branches (before column redaction so encrypted columns are scrubbed too)
    {
        std::string active_br = "main";
        if (const auto* ab = root.get("active_scenario_branch"); ab && ab->as_string() && !ab->as_string()->empty()) {
            active_br = *ab->as_string();
        }
        std::vector<ScenarioBranch> sbs;
        if (const auto* sbv = root.get("scenario_branches"); sbv && sbv->as_array()) {
            for (const auto& bo : *sbv->as_array()) {
                const auto* bn = bo.get("name");
                if (!bn || !bn->as_string() || bn->as_string()->empty()) continue;
                ScenarioBranch sb;
                sb.name = *bn->as_string();
                if (const auto* par = bo.get("parent"); par && par->as_string()) sb.parent_branch = *par->as_string();
                if (const auto* bc = bo.get("base_commit_id"); bc && bc->as_int()) {
                    sb.base_commit_id = static_cast<uint64_t>(std::max<int64_t>(0, *bc->as_int()));
                }
                if (const auto* d = bo.get("description"); d && d->as_string()) sb.description = *d->as_string();
                if (const auto* cm = bo.get("created_ms"); cm && cm->as_int()) sb.created_ms = *cm->as_int();
                sb.base_snapshot = scenario_snapshot_from_json(bo.get("base_snapshot"));
                sb.head_snapshot = scenario_snapshot_from_json(bo.get("head_snapshot"));
                sbs.push_back(std::move(sb));
            }
        }
        if (!sbs.empty() || active_br != "main") {
            wb.versioning().restore_scenario_state(std::move(active_br), std::move(sbs));
        }
    }

    // Files written by older versions could hold plaintext of later-encrypted columns in their history
    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        for (uint32_t ci = 0; sh && ci < sh->columns.size(); ++ci) {
            if (sh->columns[ci].schema.encrypted) wb.versioning().redact_column(sh->name, ci);
        }
    }

    if (const auto* nv = root.get("names"); nv && nv->as_array()) {
        std::vector<DefinedName> names;
        for (const auto& o : *nv->as_array()) {
            const auto* n = o.get("name");
            const auto* f = o.get("formula");
            if (!n || !f || !n->as_string() || !f->as_string() || f->as_string()->size() > 64 * 1024) continue;
            DefinedName d{*n->as_string(), *f->as_string(), {}};
            if (const auto* c = o.get("comment"); c && c->as_string()) d.comment = *c->as_string();
            names.push_back(std::move(d));
        }
        wb.load_defined_names(std::move(names));
    }
    if (const auto* fx = root.get("fx"); fx && fx->is_object()) {
        ExchangeRateTable table;
        if (const auto* vd = fx->get("valuation_date"); vd && vd->as_string()) table.valuation_date = IsoDate::parse(*vd->as_string());
        if (const auto* rates = fx->get("rates"); rates && rates->as_array()) {
            for (const auto& o : *rates->as_array()) {
                const auto *d = o.get("date"), *b = o.get("base"), *q = o.get("quote"), *r = o.get("rate");
                if (!d || !d->as_string() || !b || !b->as_string() || !q || !q->as_string() || !r || !r->as_string()) continue;
                auto date = IsoDate::parse(*d->as_string());
                auto base = parse_currency(*b->as_string());
                auto quote = parse_currency(*q->as_string());
                auto rate = Decimal128::parse(*r->as_string());
                if (!date || !base || !quote || !rate) continue;
                std::string ignored;
                table.set_rate(FxRate{*date, *base, *quote, *rate}, ignored);
            }
        }
        wb.load_fx_rates(std::move(table));
    }

    // 4. Verify & restore persisted WASM UDF modules (fail-closed on SHA-256 mismatch).
    //    Everything is staged in a scratch sandbox first: a file that fails verification
    //    must not leave the caller's sandbox emptied or half-replaced.
    const auto* wmods = root.get("wasm_modules");
    const auto* wudfs = root.get("wasm_udfs");
    const bool file_has_wasm = (wmods && wmods->as_array()) || (wudfs && wudfs->as_array());
    security::WasmSandbox staged(out_wasm ? out_wasm->policy() : security::WasmPolicy{});
    if (wmods && wmods->as_array()) {
        for (const auto& mo : *wmods->as_array()) {
            const auto* name_v = mo.get("name");
            const auto* sha_v = mo.get("sha256");
            const auto* bin_v = mo.get("binary_hex");
            if (!name_v || !name_v->as_string() || !sha_v || !sha_v->as_string() || !bin_v || !bin_v->as_string()) {
                out_error = "Malformed WASM module entry in .aegis file";
                return false;
            }
            auto bytes = security::from_hex(*bin_v->as_string());
            if (!bytes) {
                out_error = "Corrupt WASM binary hex for module: " + *name_v->as_string();
                return false;
            }
            const std::string actual_sha = security::sha256_hex(*bytes);
            if (ascii_lower(actual_sha) != ascii_lower(*sha_v->as_string())) {
                out_error = "WASM SHA-256 integrity verification failed for module '" + *name_v->as_string() + "'";
                return false;
            }
            std::string werr;
            if (!staged.register_module_verified(*name_v->as_string(), *bytes, *sha_v->as_string(), werr)) {
                out_error = "Failed to restore WASM module '" + *name_v->as_string() + "': " + werr;
                return false;
            }
        }
    }
    if (out_wasm) {
        if (wudfs && wudfs->as_array()) {
            for (const auto& uo : *wudfs->as_array()) {
                const auto* uname = uo.get("udf_name");
                const auto* mod = uo.get("module");
                const auto* fn = uo.get("func");
                if (!uname || !uname->as_string() || !mod || !mod->as_string() || !fn || !fn->as_string()) continue;
                security::WasmAbi abi = security::WasmAbi::Float64;
                if (const auto* abiv = uo.get("abi"); abiv && abiv->as_string()) {
                    abi = security::parse_wasm_abi(*abiv->as_string()).value_or(security::WasmAbi::Float64);
                }
                std::string desc;
                if (const auto* dv = uo.get("description"); dv && dv->as_string()) desc = *dv->as_string();
                std::string uerr;
                (void)staged.register_udf(*uname->as_string(), *mod->as_string(), *fn->as_string(), abi, uerr, std::move(desc));
            }
        }
        // A file without WASM entries leaves the caller's modules (e.g. built-in UDFs) alone
        if (file_has_wasm) *out_wasm = std::move(staged);
        out_wasm->attach_to_workbook(wb);
    }

    out_keystore.attach_to_workbook(wb);
    wb.rebuild_dag_and_recalc_all();
    out_wb = std::move(wb);
    return true;
}

std::optional<SchemaContractFile> parse_schema_contract(std::string_view json_text, std::string& out_error) {
    std::string perr;
    auto root = JsonValue::parse(json_text, perr);
    if (!root || !root->is_object()) {
        out_error = "Malformed schema JSON: " + perr;
        return std::nullopt;
    }
    SchemaContractFile f;
    if (const auto* s = root->get("sheet"); s && s->as_string()) f.sheet = *s->as_string();
    if (const auto* h = root->get("header_rows"); h && h->as_int()) f.header_rows = static_cast<uint64_t>(std::clamp<int64_t>(*h->as_int(), 0, 100));
    const auto* cols = root->get("columns");
    if (!cols || !cols->as_array() || cols->as_array()->empty()) {
        out_error = "Schema needs a non-empty \"columns\" array";
        return std::nullopt;
    }
    for (const auto& cv : *cols->as_array()) {
        ColumnSchema cs;
        const auto* n = cv.get("name");
        if (!n || !n->as_string() || trim_sv(*n->as_string()).empty()) {
            out_error = "Every schema column needs a \"name\"";
            return std::nullopt;
        }
        cs.name = std::string(trim_sv(*n->as_string()));
        bool unit_type = false;
        if (const auto* t = cv.get("type"); t && t->as_string()) {
            const std::string up = ascii_upper(trim_sv(*t->as_string()));
            if (up == "UNIT" || up == "CURRENCY") {
                cs.type = StrongType::Decimal128;
                unit_type = true;
            } else if (auto st = parse_strong_type(up)) {
                cs.type = *st;
            } else {
                out_error = cs.name + ": unknown type '" + *t->as_string() + "' (Text, Decimal128, Int64, Double, Date, Bool, Unit, Any)";
                return std::nullopt;
            }
        }
        if (const auto* u = cv.get("unit"); u && u->as_string() && !trim_sv(*u->as_string()).empty()) {
            auto parsed = Unit::parse(*u->as_string());
            if (!parsed) {
                out_error = cs.name + ": unknown unit '" + *u->as_string() + "'";
                return std::nullopt;
            }
            cs.unit = *parsed;
        } else if (unit_type) {
            out_error = cs.name + ": type Unit needs a \"unit\" (e.g. \"USD\", \"kg\")";
            return std::nullopt;
        }
        contract_fields_from_json(cv, cs);
        if (auto why = validate_contract_definition(cs)) {
            out_error = cs.name + ": " + *why;
            return std::nullopt;
        }
        f.columns.push_back(std::move(cs));
    }
    return f;
}

std::optional<SchemaContractFile> load_schema_contract_file(const std::string& utf8_path, std::string& out_error) {
    std::ifstream in(security::utf8_to_fs_path(utf8_path), std::ios::binary);
    if (!in) {
        out_error = "Cannot open schema file: " + utf8_path;
        return std::nullopt;
    }
    std::string text((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
    if (text.size() > 4 * 1024 * 1024) {
        out_error = "Schema file too large";
        return std::nullopt;
    }
    if (text.size() >= 3 && static_cast<unsigned char>(text[0]) == 0xEF && static_cast<unsigned char>(text[1]) == 0xBB &&
        static_cast<unsigned char>(text[2]) == 0xBF)
        text.erase(0, 3);
    return parse_schema_contract(text, out_error);
}

namespace {

bool is_cell_encrypted_in_wb(const Workbook& wb, std::string_view sheet_name, uint32_t col) {
    const Sheet* sh = wb.get_sheet(sheet_name);
    return sh && col < sh->columns.size() && sh->columns[col].schema.encrypted;
}

// A field that starts like a formula would run when the CSV is opened in a spreadsheet
// (CSV/formula injection): audit rows carry user and AI supplied text such as "=HYPERLINK(...)".
// Such fields get a leading apostrophe, the usual neutralisation; plain negative numbers stay as is.
bool csv_field_needs_guard(std::string_view s) {
    if (s.empty()) return false;
    const char c = s.front();
    if (c == '=' || c == '+' || c == '@' || c == '\t' || c == '\r') return true;
    if (c == '-') {
        if (s.size() == 1) return false;
        for (size_t i = 1; i < s.size(); ++i) {
            if (!((s[i] >= '0' && s[i] <= '9') || s[i] == '.')) return true;
        }
    }
    return false;
}

std::string csv_escape_field(std::string_view raw) {
    std::string guarded;
    if (csv_field_needs_guard(raw)) {
        guarded = "'" + std::string(raw);
        raw = guarded;
    }
    std::string_view s = raw;
    bool need_quotes = false;
    for (char c : s) {
        if (c == ',' || c == '"' || c == '\n' || c == '\r') {
            need_quotes = true;
            break;
        }
    }
    if (!need_quotes) return std::string(s);
    std::string out;
    out.reserve(s.size() + 4);
    out.push_back('"');
    for (char c : s) {
        if (c == '"') out.push_back('"');
        out.push_back(c);
    }
    out.push_back('"');
    return out;
}

} // namespace

std::string export_audit_trail_json(const Workbook& wb, std::optional<ActorKind> actor_filter) {
    JsonValue root = JsonValue::object();
    root["format"] = "AegisSheet-AuditTrail-v1";
    root["chain_verified"] = wb.versioning().verify_commit_chain();
    root["head_commit_id"] = static_cast<int64_t>(wb.versioning().head_commit_id());

    JsonArray records;
    for (const auto& c : wb.versioning().commits()) {
        if (actor_filter.has_value() && c.actor_kind != *actor_filter) continue;
        JsonValue co = JsonValue::object();
        co["commit_id"] = static_cast<int64_t>(c.id);
        co["commit_hash"] = c.hash;
        co["parent_id"] = static_cast<int64_t>(c.parent_id);
        co["branch"] = c.branch;
        co["actor_type"] = std::string(to_string(c.actor_kind));
        co["actor_detail"] = c.actor_type;
        co["actor_id"] = c.actor_id.empty() ? c.author : c.actor_id;
        co["author"] = c.author;
        co["capability_token_id"] = c.capability_token_id;
        co["timestamp_ms"] = c.timestamp_ms;
        co["timestamp_utc"] = c.timestamp_utc.empty() ? format_utc_timestamp(c.timestamp_ms) : c.timestamp_utc;

        bool any_encrypted = false;
        JsonArray changes;
        for (const auto& ch : c.changes) {
            const bool enc = ch.encrypted || is_cell_encrypted_in_wb(wb, ch.sheet, ch.coord.col);
            if (enc) any_encrypted = true;
            JsonValue cho = JsonValue::object();
            cho["sheet"] = ch.sheet;
            cho["cell"] = ch.coord.to_a1();
            cho["encrypted"] = enc;
            if (enc) {
                cho["before"] = ch.before.exists ? "<ENCRYPTED>" : "";
                cho["after"] = ch.after.exists ? "<ENCRYPTED>" : "";
                if (!ch.before_hash.empty()) cho["before_hash"] = ch.before_hash;
                if (!ch.after_hash.empty()) cho["after_hash"] = ch.after_hash;
            } else {
                cho["before"] = ch.before.exists ? ch.before.raw_input : "";
                cho["after"] = ch.after.exists ? ch.after.raw_input : "";
            }
            changes.push_back(std::move(cho));
        }

        // Fail-closed: if any change touched an encrypted column, never risk leaking plaintext via message/rationale
        if (any_encrypted && c.message.find(" = ") != std::string::npos) {
            co["message"] = "[redacted: encrypted column]";
        } else {
            co["message"] = c.message;
        }
        co["rationale"] = c.rationale;
        co["changes"] = std::move(changes);
        records.push_back(std::move(co));
    }
    root["count"] = static_cast<int64_t>(records.size());
    root["records"] = std::move(records);
    return root.dump(2);
}

std::string export_audit_trail_csv(const Workbook& wb, std::optional<ActorKind> actor_filter) {
    std::ostringstream oss;
    oss << "commit_id,commit_hash,timestamp_utc,branch,actor_type,actor_id,author,capability_token_id,"
           "rationale,message,sheet,cell,encrypted,before,after,before_hash,after_hash\n";
    for (const auto& c : wb.versioning().commits()) {
        if (actor_filter.has_value() && c.actor_kind != *actor_filter) continue;
        const std::string ts = c.timestamp_utc.empty() ? format_utc_timestamp(c.timestamp_ms) : c.timestamp_utc;
        const std::string aid = c.actor_id.empty() ? c.author : c.actor_id;

        auto write_row = [&](const std::string& sheet, const std::string& cell, bool enc,
                             const std::string& before, const std::string& after,
                             const std::string& bhash, const std::string& ahash,
                             const std::string& msg) {
            oss << c.id << ','
                << csv_escape_field(c.hash) << ','
                << csv_escape_field(ts) << ','
                << csv_escape_field(c.branch) << ','
                << csv_escape_field(to_string(c.actor_kind)) << ','
                << csv_escape_field(aid) << ','
                << csv_escape_field(c.author) << ','
                << csv_escape_field(c.capability_token_id) << ','
                << csv_escape_field(c.rationale) << ','
                << csv_escape_field(msg) << ','
                << csv_escape_field(sheet) << ','
                << csv_escape_field(cell) << ','
                << (enc ? "true" : "false") << ','
                << csv_escape_field(before) << ','
                << csv_escape_field(after) << ','
                << csv_escape_field(bhash) << ','
                << csv_escape_field(ahash) << '\n';
        };

        if (c.changes.empty()) {
            write_row("", "", false, "", "", "", "", c.message);
            continue;
        }
        for (const auto& ch : c.changes) {
            const bool enc = ch.encrypted || is_cell_encrypted_in_wb(wb, ch.sheet, ch.coord.col);
            const std::string msg = (enc && c.message.find(" = ") != std::string::npos)
                ? "[redacted: encrypted column]" : c.message;
            if (enc) {
                write_row(ch.sheet, ch.coord.to_a1(), true,
                          ch.before.exists ? "<ENCRYPTED>" : "",
                          ch.after.exists ? "<ENCRYPTED>" : "",
                          ch.before_hash, ch.after_hash, msg);
            } else {
                write_row(ch.sheet, ch.coord.to_a1(), false,
                          ch.before.exists ? ch.before.raw_input : "",
                          ch.after.exists ? ch.after.raw_input : "",
                          "", "", msg);
            }
        }
    }
    return oss.str();
}

} // namespace aegis::mcp
