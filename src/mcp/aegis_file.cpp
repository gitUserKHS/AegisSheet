#include "mcp/aegis_file.hpp"
#include "mcp/json.hpp"

#ifdef _WIN32
#include <windows.h>
#endif

#include <filesystem>
#include <fstream>
#include <sstream>

namespace aegis::mcp {

namespace {

std::wstring utf8_to_wide_path(std::string_view s) {
#ifdef _WIN32
    if (s.empty()) return {};
    int len = MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), nullptr, 0);
    if (len <= 0) return {};
    std::wstring w(static_cast<size_t>(len), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), w.data(), len);
    return w;
#else
    return std::wstring(s.begin(), s.end());
#endif
}

JsonValue style_to_json(const CellStyle& st) {
    JsonValue o = JsonValue::object();
    if (st.borders) {
        o["borders"] = int64_t(st.borders);
        JsonArray pens;
        for (const auto& p : st.pens)
            pens.emplace_back(JsonArray{int64_t(p.pattern), p.rgb ? JsonValue(int64_t(*p.rgb)) : JsonValue{}});
        o["border_pens"] = std::move(pens);
    }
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

CellStyle style_from_json(const JsonValue& o) {
    CellStyle st;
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

JsonValue coord_json(CellCoord c) {
    return JsonValue(c.to_a1());
}

std::optional<CellCoord> coord_from(const JsonValue* v) {
    if (!v || !v->as_string()) return std::nullopt;
    return CellCoord::from_a1(*v->as_string());
}

} // namespace

bool save_aegis_file(
    const Workbook& wb,
    const security::CryptoKeyStore& keystore,
    const std::string& utf8_path,
    std::string& out_error, std::filesystem::file_time_type* expected_version) {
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
        JsonArray styles_arr;
        for (const auto& [cc, st] : sh->styles) {
            JsonArray e;
            e.emplace_back(static_cast<int64_t>(cc.row));
            e.emplace_back(static_cast<int64_t>(cc.col));
            e.push_back(style_to_json(st));
            styles_arr.push_back(std::move(e));
        }
        sh_obj["styles"] = std::move(styles_arr);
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
            charts_arr.push_back(std::move(o));
        }
        sh_obj["charts"] = std::move(charts_arr);
        sheets_arr.push_back(std::move(sh_obj));
    }
    root["sheets"] = std::move(sheets_arr);

    // 3. Git commit history
    JsonArray commits_arr;
    for (const auto& c : wb.versioning().commits()) {
        JsonValue co = JsonValue::object();
        co["id"] = static_cast<int64_t>(c.id);
        co["hash"] = c.hash;
        co["parent_id"] = static_cast<int64_t>(c.parent_id);
        co["branch"] = c.branch;
        co["author"] = c.author;
        co["actor_type"] = c.actor_type;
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
            ch_arr.push_back(std::move(cho));
        }
        co["changes"] = std::move(ch_arr);
        commits_arr.push_back(std::move(co));
    }
    root["commits"] = std::move(commits_arr);

    const std::string payload = root.dump(2);
    const std::string tmp_utf8 = utf8_path + ".tmp";

    std::filesystem::path tmp_p(utf8_to_wide_path(tmp_utf8));
    std::filesystem::path dst_p(utf8_to_wide_path(utf8_path));
#ifdef _WIN32
    // Serialize the version check and replacement across GUI and MCP processes.
    // CREATE_NEW preserves an existing lock. Windows removes this one on close or process exit.
    struct WriteLock {
        HANDLE handle;
        ~WriteLock() { if (handle != INVALID_HANDLE_VALUE) CloseHandle(handle); }
    } lock{CreateFileW((dst_p.wstring() + L".aegis-writelock").c_str(), GENERIC_WRITE | DELETE, 0, nullptr,
                       CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE, nullptr)};
    if (lock.handle == INVALID_HANDLE_VALUE) {
        out_error = "Could not acquire the workbook write lock (Win32 error " + std::to_string(GetLastError()) + ")";
        return false;
    }
#endif
    if (expected_version) {
        std::error_code error;
        auto current = std::filesystem::last_write_time(dst_p, error);
        if (error || current != *expected_version) {
            out_error = "Workbook changed on disk. Reopen the current file before retrying.";
            return false;
        }
    }
    {
        std::ofstream ofs(tmp_p, std::ios::binary | std::ios::trunc);
        if (!ofs) {
            out_error = "Failed to open temporary file for writing: " + tmp_utf8;
            return false;
        }
        ofs.write(payload.data(), static_cast<std::streamsize>(payload.size()));
        ofs.flush();
        if (!ofs) {
            out_error = "Failed writing .aegis file payload";
            return false;
        }
    }

#ifdef _WIN32
    if (!MoveFileExW(tmp_p.c_str(), dst_p.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
        out_error = "Atomic file replace failed (Win32 error " + std::to_string(GetLastError()) + ")";
        return false;
    }
#else
    std::error_code ec;
    std::filesystem::rename(tmp_p, dst_p, ec);
    if (ec) {
        out_error = "Rename failed: " + ec.message();
        return false;
    }
#endif
    if (expected_version) {
        std::error_code error;
        *expected_version = std::filesystem::last_write_time(dst_p, error);
        if (error) { out_error = "Workbook saved, but its new timestamp could not be read"; return false; }
    }
    return true;
}

bool load_aegis_file(
    Workbook& out_wb,
    security::CryptoKeyStore& out_keystore,
    const std::string& utf8_path,
    std::string& out_error) {
    std::filesystem::path p(utf8_to_wide_path(utf8_path));
    std::ifstream ifs(p, std::ios::binary | std::ios::ate);
    if (!ifs) {
        out_error = "Unable to open .aegis file: " + utf8_path;
        return false;
    }
    auto sz = ifs.tellg();
    if (sz <= 0 || sz > 512LL * 1024 * 1024) {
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
    auto root_opt = JsonValue::parse(raw, perr);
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
            meta.iterations = iter_v && iter_v->as_int()
                ? static_cast<uint32_t>(*iter_v->as_int()) : 50'000U;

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
                    sh->styles[CellCoord{static_cast<uint64_t>(*(*ea)[0].as_int()), static_cast<uint32_t>(*(*ea)[1].as_int())}] = st;
                }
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
                if (const auto* v = o.get("type"); v && v->as_int()) ch.type = static_cast<ChartType>(std::clamp<int64_t>(*v->as_int(), 0, 3));
                if (const auto* v = o.get("title"); v && v->as_string()) ch.title = *v->as_string();
                if (const auto* v = o.get("w"); v && v->as_int()) ch.width_px = static_cast<uint32_t>(std::clamp<int64_t>(*v->as_int(), 160, 2000));
                if (const auto* v = o.get("h"); v && v->as_int()) ch.height_px = static_cast<uint32_t>(std::clamp<int64_t>(*v->as_int(), 120, 1500));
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
            if (const auto* v = cv.get("message"); v && v->as_string()) c.message = *v->as_string();
            if (const auto* v = cv.get("timestamp_ms"); v && v->as_int()) c.timestamp_ms = *v->as_int();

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
                    c.changes.push_back(std::move(ch));
                }
            }
            commits.push_back(std::move(c));
        }
        wb.versioning().restore_commits(std::move(commits));
    }

    // Files written by older versions could hold plaintext of later-encrypted columns in their history
    for (const auto& sname : wb.sheet_names()) {
        const Sheet* sh = wb.get_sheet(sname);
        for (uint32_t ci = 0; sh && ci < sh->columns.size(); ++ci) {
            if (sh->columns[ci].schema.encrypted) wb.versioning().redact_column(sh->name, ci);
        }
    }

    out_keystore.attach_to_workbook(wb);
    wb.rebuild_dag_and_recalc_all();
    out_wb = std::move(wb);
    return true;
}

} // namespace aegis::mcp
