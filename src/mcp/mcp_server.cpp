#include "mcp/mcp_server.hpp"
#include "io/xlsx.hpp"

#include <algorithm>
#include <cmath>
#include <cctype>
#include <sstream>

namespace aegis::mcp {

namespace {

JsonValue make_rpc_result(const JsonValue& id, JsonValue result) {
    JsonValue resp = JsonValue::object();
    resp["jsonrpc"] = "2.0";
    resp["id"] = id;
    resp["result"] = std::move(result);
    return resp;
}

JsonValue make_rpc_error(const JsonValue& id, int code, const std::string& message) {
    JsonValue err = JsonValue::object();
    err["code"] = code;
    err["message"] = message;
    JsonValue resp = JsonValue::object();
    resp["jsonrpc"] = "2.0";
    resp["id"] = id;
    resp["error"] = std::move(err);
    return resp;
}

JsonValue make_tool_response(const JsonValue& payload, bool is_error) {
    JsonValue text_part = JsonValue::object();
    text_part["type"] = "text";
    text_part["text"] = payload.dump(2);

    JsonArray content;
    content.push_back(std::move(text_part));

    JsonValue res = JsonValue::object();
    res["content"] = std::move(content);
    res["isError"] = is_error;
    res["structuredContent"] = payload;
    return res;
}

JsonValue schema_to_json(const security::SchemaResponse& sr) {
    JsonValue obj = JsonValue::object();
    obj["ok"] = sr.ok;
    if (!sr.ok) {
        obj["error"] = sr.error;
        return obj;
    }
    obj["head_commit_id"] = static_cast<int64_t>(sr.head_commit_id);
    obj["dag_formula_count"] = static_cast<int64_t>(sr.dag_formula_count);
    obj["dag_edge_count"] = static_cast<int64_t>(sr.dag_edge_count);

    JsonArray sheets;
    for (const auto& sh : sr.sheets) {
        JsonValue s = JsonValue::object();
        s["name"] = sh.name;
        s["row_count"] = static_cast<int64_t>(sh.row_count);
        JsonArray cols;
        for (const auto& c : sh.columns) {
            JsonValue co = JsonValue::object();
            co["name"] = c.name;
            co["type"] = std::string(to_string(c.type));
            co["unit"] = c.unit;
            co["encrypted"] = c.encrypted;
            co["non_empty_count"] = static_cast<int64_t>(c.non_empty_count);
            co["null_count"] = static_cast<int64_t>(c.null_count);
            if (!c.encrypted) {
                if (c.min_val.has_value()) co["min"] = *c.min_val;
                if (c.max_val.has_value()) co["max"] = *c.max_val;
            } else {
                co["stats_redacted"] = true;
            }
            cols.push_back(std::move(co));
        }
        s["columns"] = std::move(cols);
        sheets.push_back(std::move(s));
    }
    obj["sheets"] = std::move(sheets);
    return obj;
}

// Patch items accept a JSON string, number or boolean as the value ({"cell":"C1","value":150});
// null clears the cell (subject to the token's allow_delete). Numbers keep their exact text.
bool parse_patches(const JsonValue& arr, std::vector<security::CellPatch>& out, std::string& err) {
    const auto* items = arr.as_array();
    if (!items) { err = "Missing 'patches' array"; return false; }
    for (const auto& pv : *items) {
        const auto* sh = pv.get("sheet");
        const auto* cell = pv.get("cell");
        const auto* val = pv.get("value");
        if (!sh || !sh->as_string() || !cell || !cell->as_string() || !val) {
            err = "Each patch requires {sheet, cell, value}";
            return false;
        }
        std::string text;
        if (auto s = val->as_string()) text = *s;
        else if (auto b = val->as_bool()) text = *b ? "TRUE" : "FALSE";
        else if (auto i = val->as_int()) text = std::to_string(*i);
        else if (auto d = val->as_double()) text = format_double_roundtrip(*d);
        else if (val->is_null()) text.clear();
        else { err = "Patch value must be a string, number, boolean or null"; return false; }
        auto coord = CellCoord::from_a1(*cell->as_string());
        if (!coord) { err = "Invalid cell coordinate: " + *cell->as_string(); return false; }
        out.push_back(security::CellPatch{*sh->as_string(), *coord, std::move(text)});
    }
    return true;
}

JsonValue diff_to_json(const DiffReport& diff) {
    JsonValue obj = JsonValue::object();
    obj["ok"] = diff.ok;
    if (!diff.ok) {
        obj["error"] = diff.error;
        return obj;
    }
    obj["base_ref"] = diff.base_ref;
    obj["target_ref"] = diff.target_ref;
    obj["has_cycle"] = diff.has_cycle;

    auto convert_entries = [](const std::vector<DiffEntry>& list) {
        JsonArray arr;
        for (const auto& e : list) {
            JsonValue d = JsonValue::object();
            d["sheet"] = e.sheet;
            d["cell"] = e.coord.to_a1();
            d["before_raw"] = e.before.raw_input;
            d["before_val"] = e.before.value.to_display_string(true);
            d["after_raw"] = e.after.raw_input;
            d["after_val"] = e.after.value.to_display_string(true);
            if (e.delta_display.has_value()) d["delta"] = *e.delta_display;
            if (e.delta_numeric.has_value()) d["delta_numeric"] = *e.delta_numeric;
            d["cascaded"] = e.is_cascaded_formula;
            arr.push_back(std::move(d));
        }
        return arr;
    };

    obj["direct_changes"] = convert_entries(diff.direct_changes);
    obj["cascaded_changes"] = convert_entries(diff.cascaded_changes);
    JsonValue summary = JsonValue::object();
    summary["direct_count"] = static_cast<int64_t>(diff.direct_changes.size());
    summary["cascaded_count"] = static_cast<int64_t>(diff.cascaded_changes.size());
    obj["summary"] = std::move(summary);
    return obj;
}

} // namespace

McpServer::McpServer(security::SecurityGatekeeper& gatekeeper, security::CapabilityToken token)
    : gk_(gatekeeper), token_(std::move(token)) {}

JsonValue McpServer::build_tools_list() const {
    auto make_prop = [](const std::string& type, const std::string& desc) {
        JsonValue p = JsonValue::object();
        p["type"] = type;
        p["description"] = desc;
        return p;
    };
    // Strict JSON-Schema clients reject an "array" property without "items"
    auto patch_array = [&](const std::string& desc) {
        JsonValue item_props = JsonValue::object();
        item_props["sheet"] = make_prop("string", "Sheet name");
        item_props["cell"] = make_prop("string", "A1 address");
        JsonValue value = JsonValue::object();
        JsonArray kinds;
        kinds.emplace_back(std::string("string"));
        kinds.emplace_back(std::string("number"));
        kinds.emplace_back(std::string("boolean"));
        value["type"] = JsonValue(std::move(kinds));
        value["description"] = "New cell input: text, a number, a boolean or a formula starting with =";
        item_props["value"] = std::move(value);
        JsonValue item = JsonValue::object();
        item["type"] = "object";
        item["properties"] = std::move(item_props);
        JsonArray req;
        req.emplace_back(std::string("sheet"));
        req.emplace_back(std::string("cell"));
        req.emplace_back(std::string("value"));
        item["required"] = JsonValue(std::move(req));
        JsonValue arr = make_prop("array", desc);
        arr["items"] = std::move(item);
        return arr;
    };
    auto make_tool = [](const std::string& name, const std::string& desc, JsonValue props, std::vector<std::string> req) {
        JsonValue t = JsonValue::object();
        t["name"] = name;
        t["description"] = desc;
        JsonValue schema = JsonValue::object();
        schema["type"] = "object";
        schema["properties"] = std::move(props);
        JsonArray req_arr;
        for (const auto& r : req) req_arr.emplace_back(r);
        schema["required"] = std::move(req_arr);
        t["inputSchema"] = std::move(schema);
        return t;
    };

    JsonArray tools;
    {
        JsonValue p = JsonValue::object();
        p["sheet"] = make_prop("string", "Optional sheet name filter");
        tools.push_back(make_tool("get_schema",
            "Token-efficient semantic schema summary: column names, strong types, units, stats, and DAG topology.",
            std::move(p), {}));
    }
    {
        JsonValue p = JsonValue::object();
        p["sheet"] = make_prop("string", "Sheet name");
        p["start_row"] = make_prop("integer", "0-based start row");
        p["start_col"] = make_prop("integer", "0-based start column");
        p["end_row"] = make_prop("integer", "0-based end row");
        p["end_col"] = make_prop("integer", "0-based end column");
        tools.push_back(make_tool("read_range",
            "Reads a bounded cell range with AEAD encrypted column redaction and prompt-injection scanning.",
            std::move(p), {"sheet"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["sql"] = make_prop("string", "SQL SELECT/JOIN/WHERE/GROUP BY/ORDER BY/LIMIT query over sheets (supports ISNUMERIC(col), TRY_CAST(col AS NUMBER), and type-safe mixed-column comparisons)");
        tools.push_back(make_tool("query_sql",
            "Executes a read-only SQL query over sheets with encrypted column side-channel protection and type-safe mixed-column comparison/sorting.",
            std::move(p), {"sql"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["sheet"] = make_prop("string", "Sheet name");
        p["cell"] = make_prop("string", "A1 coordinate (e.g. E1)");
        tools.push_back(make_tool("inspect_dag",
            "Inspects upstream precedents and downstream dependents in the formula DAG.",
            std::move(p), {"sheet", "cell"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["sheet"] = make_prop("string", "Sheet name");
        p["cell"] = make_prop("string", "A1 coordinate (e.g. E1)");
        p["max_depth"] = make_prop("integer", "Levels to follow in each direction (1-16, default 6)");
        tools.push_back(make_tool("inspect_formula_lineage",
            "Formula X-Ray: precedent and dependent trees (ranges expanded to the formulas inside them), "
            "the reference-cycle path through the cell, and per-cell last recalculation time in microseconds "
            "with the slowest 5% flagged as bottlenecks. Encrypted values are masked as ****.",
            std::move(p), {"sheet", "cell"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["sheet"] = make_prop("string", "Sheet name");
        p["cell"] = make_prop("string", "A1 formula cell coordinate");
        tools.push_back(make_tool("debug_formula",
            "Runs step-by-step bytecode VM evaluation trace on a formula cell.",
            std::move(p), {"sheet", "cell"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["description"] = make_prop("string", "Optional label for the dry-run simulation");
        p["rationale"] = make_prop("string", "Optional rationale recorded in the audit log");
        p["patches"] = patch_array("Array of {sheet, cell, value} candidate patch items");
        tools.push_back(make_tool("simulate_proposal",
            "Dry-run impact preview: simulates direct edits and all cascaded downstream formula recalculations (Before -> After + Delta) on an overlay without mutating the workbook or creating a staging branch.",
            std::move(p), {"patches"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["branch_name"] = make_prop("string", "Draft branch name (prefixed with draft/)");
        p["description"] = make_prop("string", "Human-readable explanation of proposed edits");
        p["rationale"] = make_prop("string", "Optional business/audit rationale recorded on commit");
        p["patches"] = patch_array("Array of {sheet, cell, value} atomic patch items");
        tools.push_back(make_tool("propose_batch_patch",
            "Validates a batch of edits. The host approval setting determines whether it is staged for review or applied immediately.",
            std::move(p), {"description", "patches"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["branch_name"] = make_prop("string", "Staging branch name");
        tools.push_back(make_tool("get_staging_diff",
            "Computes Git-style cell and cascaded formula diff between main and a staging branch.",
            std::move(p), {"branch_name"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["limit"] = make_prop("integer", "Max recent audit entries to return");
        tools.push_back(make_tool("list_audit_log",
            "Returns the SHA-256 hash-chained immutable audit log and verification status.",
            std::move(p), {}));
    }
    {
        JsonValue p = JsonValue::object();
        p["sheet"] = make_prop("string", "Sheet name to profile and brief");
        tools.push_back(make_tool("get_scientific_briefing",
            "Token-efficient scientific data briefing: 3-Layer schema provenance, AVX2 ColumnProfile (missing %, distinct, 5-number summary, IQR/MAD outliers, top-5), duplicate clusters, Pearson correlations, and bloat summary. Encrypted columns are always masked as ****.",
            std::move(p), {"sheet"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["sheet"] = make_prop("string", "Source sheet name to analyze or normalize");
        p["dry_run"] = make_prop("boolean", "If true, only analyze layout and return suggested TidyRecipe without modifying the workbook (works in read-only mode)");
        p["recipe_json"] = make_prop("string", "Optional TidyRecipe JSON from a prior dry_run or template; omitted = auto-detect");
        tools.push_back(make_tool("tidy_sheet",
            "Non-destructive 3-Layer Tidy Data normalization: skips title rows, flattens merged/multi-row headers, separates subtotals, unpivots wide period columns, marks source as read-only RawSnapshot, and builds _Tidy_<Sheet> + _Digest_<Sheet> with Decimal128 subtotal reconciliation.",
            std::move(p), {"sheet"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["path"] = make_prop("string", "Absolute or relative path to a local .xlsx or .xlsm Excel workbook");
        p["replace_workbook"] = make_prop("boolean", "If true, replaces existing sheets instead of appending (default false)");
        tools.push_back(make_tool("import_xlsx",
            "Imports sheets from an Excel (.xlsx/.xlsm) file directly into the session with zero-trust ZIP bomb, zip-slip, and XXE guards.",
            std::move(p), {"path"}));
    }
    {
        JsonValue p = JsonValue::object();
        p["module"] = make_prop("string", "Registered WASM module name");
        p["func"] = make_prop("string", "Exported function name");
        p["args"] = make_prop("array", "Numeric arguments");
        JsonValue num_item = JsonValue::object();
        num_item["type"] = "number";
        p["args"]["items"] = std::move(num_item);
        tools.push_back(make_tool("run_wasm_udf",
            "Executes a sandboxed fuel-metered WebAssembly UDF if permitted by capability token.",
            std::move(p), {"module", "func"}));
    }

    JsonValue res = JsonValue::object();
    res["tools"] = std::move(tools);
    return res;
}

JsonValue McpServer::call_tool(const std::string& name, const JsonValue& args) {
    if (name == "get_schema") {
        std::optional<std::string_view> sh;
        if (const auto* s = args.get("sheet"); s && s->as_string()) sh = *s->as_string();
        auto sr = gk_.get_schema(token_, sh);
        return make_tool_response(schema_to_json(sr), !sr.ok);
    }

    if (name == "read_range") {
        const auto* sh_v = args.get("sheet");
        if (!sh_v || !sh_v->as_string()) {
            JsonValue e = JsonValue::object();
            e["error"] = "Missing required 'sheet' string";
            return make_tool_response(e, true);
        }
        uint64_t r0 = static_cast<uint64_t>(args.get("start_row") && args.get("start_row")->as_int() ? *args.get("start_row")->as_int() : 0);
        uint32_t c0 = static_cast<uint32_t>(args.get("start_col") && args.get("start_col")->as_int() ? *args.get("start_col")->as_int() : 0);
        uint64_t r1 = static_cast<uint64_t>(args.get("end_row") && args.get("end_row")->as_int() ? *args.get("end_row")->as_int() : 50);
        uint32_t c1 = static_cast<uint32_t>(args.get("end_col") && args.get("end_col")->as_int() ? *args.get("end_col")->as_int() : 16);

        auto rr = gk_.read_range(token_, *sh_v->as_string(), r0, c0, r1, c1);
        JsonValue obj = JsonValue::object();
        obj["ok"] = rr.ok;
        if (!rr.ok) {
            obj["error"] = rr.error;
            return make_tool_response(obj, true);
        }
        obj["sheet"] = rr.sheet;
        JsonArray hdrs;
        for (const auto& h : rr.headers) hdrs.emplace_back(h);
        obj["headers"] = std::move(hdrs);

        JsonArray rows;
        for (const auto& r : rr.rows) {
            JsonArray row_arr;
            for (const auto& c : r) row_arr.emplace_back(c);
            rows.push_back(std::move(row_arr));
        }
        obj["rows"] = std::move(rows);

        JsonArray warns;
        for (const auto& w : rr.injection_warnings) {
            JsonValue wo = JsonValue::object();
            wo["cell"] = w.cell_ref;
            wo["pattern"] = w.matched_pattern;
            warns.push_back(std::move(wo));
        }
        obj["prompt_injection_warnings"] = std::move(warns);
        return make_tool_response(obj, false);
    }

    if (name == "query_sql") {
        const auto* sql_v = args.get("sql");
        if (!sql_v || !sql_v->as_string()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing 'sql'";
            return make_tool_response(e, true);
        }
        SqlResult sr = gk_.query_sql(token_, *sql_v->as_string());
        JsonValue obj = JsonValue::object();
        obj["ok"] = sr.ok;
        if (!sr.ok) {
            obj["error"] = sr.error;
            return make_tool_response(obj, true);
        }
        obj["rows_scanned"] = static_cast<int64_t>(sr.rows_scanned);
        obj["elapsed_ms"] = sr.elapsed_ms;
        JsonArray cols;
        for (const auto& c : sr.columns) {
            JsonValue co = JsonValue::object();
            co["name"] = c.name;
            co["type"] = std::string(to_string(c.type));
            co["unit"] = c.unit.to_string();
            cols.push_back(std::move(co));
        }
        obj["columns"] = std::move(cols);
        JsonArray rows;
        for (const auto& r : sr.rows) {
            JsonArray ra;
            for (const auto& cell : r) ra.emplace_back(cell.to_display_string(true));
            rows.push_back(std::move(ra));
        }
        obj["rows"] = std::move(rows);
        return make_tool_response(obj, false);
    }

    if (name == "inspect_dag") {
        const auto* sh_v = args.get("sheet");
        const auto* cell_v = args.get("cell");
        if (!sh_v || !sh_v->as_string() || !cell_v || !cell_v->as_string()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing 'sheet' or 'cell'";
            return make_tool_response(e, true);
        }
        auto coord = CellCoord::from_a1(*cell_v->as_string());
        if (!coord) {
            JsonValue e = JsonValue::object(); e["error"] = "Invalid A1 coordinate";
            return make_tool_response(e, true);
        }
        DagInspection insp = gk_.inspect_dag(token_, *sh_v->as_string(), *coord);
        JsonValue obj = JsonValue::object();
        obj["center"] = insp.center.label();
        obj["has_cycle"] = insp.has_cycle;
        JsonArray nodes;
        for (const auto& n : insp.nodes) nodes.emplace_back(n.label());
        obj["nodes"] = std::move(nodes);
        JsonArray edges;
        for (const auto& ed : insp.edges) {
            JsonValue eo = JsonValue::object();
            eo["from"] = ed.from.label();
            eo["to"] = ed.to.label();
            eo["is_range"] = ed.is_range;
            if (!ed.range_label.empty()) eo["range"] = ed.range_label;
            edges.push_back(std::move(eo));
        }
        obj["edges"] = std::move(edges);
        obj["dot"] = insp.to_dot();
        return make_tool_response(obj, false);
    }

    if (name == "inspect_formula_lineage") {
        const auto* sh_v = args.get("sheet");
        const auto* cell_v = args.get("cell");
        if (!sh_v || !sh_v->as_string() || !cell_v || !cell_v->as_string()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing 'sheet' or 'cell'";
            return make_tool_response(e, true);
        }
        auto coord = CellCoord::from_a1(*cell_v->as_string());
        if (!coord) {
            JsonValue e = JsonValue::object(); e["error"] = "Invalid A1 coordinate";
            return make_tool_response(e, true);
        }
        int depth = 6;
        if (const auto* d = args.get("max_depth"); d && d->as_int()) depth = static_cast<int>(std::clamp<int64_t>(*d->as_int(), 1, 16));
        auto view = gk_.inspect_formula_lineage(token_, *sh_v->as_string(), *coord, depth);
        if (!view.allowed) {
            JsonValue e = JsonValue::object(); e["error"] = "Sheet not found or not permitted by capability token";
            return make_tool_response(e, true);
        }
        auto us_json = [](double us) { return us < 0 ? JsonValue{} : JsonValue(std::round(us * 10.0) / 10.0); };
        auto nodes_json = [&](const std::vector<security::SecurityGatekeeper::LineageNodeView>& in) {
            JsonArray arr;
            for (const auto& v : in) {
                JsonValue o = JsonValue::object();
                o["cell"] = v.node.label;
                o["depth"] = static_cast<int64_t>(v.node.depth);
                if (v.node.is_range) {
                    o["range"] = true;
                } else {
                    if (!v.formula.empty()) o["formula"] = v.formula;
                    o["value"] = v.value;
                    if (v.node.last_eval_us >= 0) o["eval_us"] = us_json(v.node.last_eval_us);
                    if (v.bottleneck) o["bottleneck"] = true;
                }
                arr.push_back(std::move(o));
            }
            return arr;
        };
        const auto& L = view.lineage;
        JsonValue obj = JsonValue::object();
        obj["center"] = L.center.label();
        if (!view.center_formula.empty()) obj["formula"] = view.center_formula;
        obj["value"] = view.center_value;
        obj["eval_us"] = us_json(L.center_eval_us);
        obj["bottleneck"] = view.center_bottleneck;
        obj["bottleneck_threshold_us"] = us_json(view.bottleneck_threshold_us);
        obj["in_cycle"] = L.in_cycle;
        JsonArray cyc;
        for (const auto& k : L.cycle_path) cyc.emplace_back(k.label());
        obj["cycle_path"] = std::move(cyc);
        obj["precedents"] = nodes_json(view.precedents);
        obj["dependents"] = nodes_json(view.dependents);
        JsonArray edges;
        for (const auto& ed : L.edges) {
            JsonValue eo = JsonValue::object();
            eo["from"] = ed.from.label();
            eo["to"] = ed.to.label();
            if (ed.is_range) eo["via_range"] = ed.range_label;
            edges.push_back(std::move(eo));
        }
        obj["edges"] = std::move(edges);
        obj["truncated"] = L.truncated;
        obj["redacted_nodes"] = static_cast<int64_t>(view.redacted_nodes);
        return make_tool_response(obj, false);
    }

    if (name == "debug_formula") {
        const auto* sh_v = args.get("sheet");
        const auto* cell_v = args.get("cell");
        if (!sh_v || !sh_v->as_string() || !cell_v || !cell_v->as_string()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing 'sheet' or 'cell'";
            return make_tool_response(e, true);
        }
        auto coord = CellCoord::from_a1(*cell_v->as_string());
        if (!coord) {
            JsonValue e = JsonValue::object(); e["error"] = "Invalid A1 coordinate";
            return make_tool_response(e, true);
        }
        auto dbg = gk_.debug_formula(token_, *sh_v->as_string(), *coord);
        JsonValue obj = JsonValue::object();
        obj["result"] = dbg.value.to_display_string(true);
        JsonArray trace;
        for (const auto& st : dbg.trace) {
            JsonValue s = JsonValue::object();
            s["pc"] = static_cast<int64_t>(st.pc);
            s["opcode"] = st.opcode;
            s["detail"] = st.detail;
            s["stack_top"] = st.stack_top;
            trace.push_back(std::move(s));
        }
        obj["trace"] = std::move(trace);
        return make_tool_response(obj, false);
    }

    if (name == "simulate_proposal") {
        std::string desc = (args.get("description") && args.get("description")->as_string())
            ? *args.get("description")->as_string() : "dry-run";
        std::string rationale = (args.get("rationale") && args.get("rationale")->as_string())
            ? *args.get("rationale")->as_string() : "";
        const auto* patches_v = args.get("patches");
        if (!patches_v || !patches_v->as_array()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing 'patches' array";
            return make_tool_response(e, true);
        }
        std::vector<security::CellPatch> patches;
        std::string perr;
        if (!parse_patches(*patches_v, patches, perr)) {
            JsonValue e = JsonValue::object(); e["error"] = perr;
            return make_tool_response(e, true);
        }
        auto diff = gk_.simulate_proposal(token_, desc, patches, rationale);
        return make_tool_response(diff_to_json(diff), !diff.ok);
    }

    if (name == "propose_batch_patch") {
        std::string bname = (args.get("branch_name") && args.get("branch_name")->as_string())
            ? *args.get("branch_name")->as_string() : "";
        std::string desc = (args.get("description") && args.get("description")->as_string())
            ? *args.get("description")->as_string() : "AI proposed batch update";
        std::string rationale = (args.get("rationale") && args.get("rationale")->as_string())
            ? *args.get("rationale")->as_string() : "";
        const auto* patches_v = args.get("patches");
        if (!patches_v || !patches_v->as_array()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing 'patches' array";
            return make_tool_response(e, true);
        }
        std::vector<security::CellPatch> patches;
        std::string perr;
        if (!parse_patches(*patches_v, patches, perr)) {
            JsonValue e = JsonValue::object(); e["error"] = perr;
            return make_tool_response(e, true);
        }
        auto resp = gk_.propose_batch_patch(token_, bname, desc, patches, rationale);
        JsonValue obj = JsonValue::object();
        obj["ok"] = resp.ok;
        if (!resp.ok) {
            obj["error"] = resp.error;
            return make_tool_response(obj, true);
        }
        obj["branch_name"] = resp.branch_name;
        obj["status"] = resp.applied ? "applied" : "pending_human_approval";
        obj["diff"] = diff_to_json(resp.diff);
        if (on_change_cb_) on_change_cb_(resp.applied);
        // A staged proposal is saved as well: with --file the drafts must survive this process
        // so they can be reviewed later in the GUI
        if (persist_) {
            std::string error;
            if (!persist_(error)) {
                obj["status"] = "applied_in_memory_save_failed";
                obj["error"] = error;
                return make_tool_response(obj, true);
            }
        }
        return make_tool_response(obj, false);
    }

    if (name == "get_staging_diff") {
        const auto* bname = args.get("branch_name");
        if (!bname || !bname->as_string()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing 'branch_name'";
            return make_tool_response(e, true);
        }
        auto diff = gk_.get_staging_diff(token_, *bname->as_string());
        return make_tool_response(diff_to_json(diff), !diff.ok);
    }

    if (name == "list_audit_log") {
        auto entries = gk_.audit_entries();
        size_t limit = (args.get("limit") && args.get("limit")->as_int())
            ? static_cast<size_t>(std::max<int64_t>(1, *args.get("limit")->as_int())) : 50;
        size_t start = entries.size() > limit ? entries.size() - limit : 0;

        JsonValue obj = JsonValue::object();
        obj["chain_verified"] = gk_.verify_audit_integrity();
        JsonArray arr;
        for (size_t i = start; i < entries.size(); ++i) {
            const auto& e = entries[i];
            JsonValue eo = JsonValue::object();
            eo["seq"] = static_cast<int64_t>(e.seq);
            eo["timestamp_utc"] = e.timestamp_utc;
            eo["actor_type"] = std::string(to_string(e.actor_kind));
            eo["actor"] = e.actor;
            eo["actor_id"] = e.actor_id;
            if (!e.capability_token_id.empty()) eo["capability_token_id"] = e.capability_token_id;
            if (!e.rationale.empty()) eo["rationale"] = e.rationale;
            eo["tool"] = e.tool;
            eo["branch"] = e.branch;
            eo["details"] = e.details;
            eo["allowed"] = e.allowed;
            eo["hash"] = e.entry_hash.substr(0, 16);
            arr.push_back(std::move(eo));
        }
        obj["entries"] = std::move(arr);
        return make_tool_response(obj, false);
    }

    if (name == "get_scientific_briefing") {
        const auto* sh_v = args.get("sheet");
        if (!sh_v || !sh_v->as_string()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing required 'sheet' string";
            return make_tool_response(e, true);
        }
        auto br = gk_.get_scientific_briefing(token_, *sh_v->as_string());
        JsonValue obj = JsonValue::object();
        obj["ok"] = br.ok;
        if (!br.ok) {
            obj["error"] = br.error;
            return make_tool_response(obj, true);
        }
        obj["sheet"] = br.sheet;
        obj["layer"] = std::string(to_string(br.layer));
        if (!br.source_sheet.empty()) obj["source_sheet"] = br.source_sheet;
        obj["read_only"] = br.read_only;
        JsonArray linked;
        for (const auto& s : br.linked_sheets) linked.emplace_back(s);
        obj["linked_layers"] = std::move(linked);
        obj["row_count"] = static_cast<int64_t>(br.profile.row_count);
        obj["col_count"] = static_cast<int64_t>(br.profile.col_count);
        obj["elapsed_ms"] = std::round(br.profile.elapsed_ms * 100.0) / 100.0;

        auto round4 = [](double v) { return std::round(v * 10000.0) / 10000.0; };
        uint64_t total_iqr_out = 0, total_mad_out = 0;
        JsonArray cols;
        for (const auto& cp : br.profile.columns) {
            JsonValue co = JsonValue::object();
            co["name"] = cp.col_name;
            co["type"] = std::string(to_string(cp.schema_type));
            if (!cp.unit.empty()) co["unit"] = cp.unit;
            co["encrypted"] = cp.encrypted;
            if (cp.encrypted) {
                co["badge"] = "Encrypted (****)";
                co["values"] = "****";
                co["stats_redacted"] = true;
            } else {
                co["non_empty"] = static_cast<int64_t>(cp.non_empty_count);
                co["missing_pct"] = std::round(cp.missing_pct * 100.0) / 100.0;
                co["distinct_count"] = static_cast<int64_t>(cp.distinct_count);
                co["distinct_approx"] = cp.distinct_is_approx;
                JsonValue mix = JsonValue::object();
                mix["numeric"] = static_cast<int64_t>(cp.numeric_count);
                mix["string"] = static_cast<int64_t>(cp.string_count);
                mix["date"] = static_cast<int64_t>(cp.date_count);
                mix["bool"] = static_cast<int64_t>(cp.bool_count);
                mix["error"] = static_cast<int64_t>(cp.error_count);
                co["type_mix"] = std::move(mix);
                if (cp.has_numeric_stats) {
                    JsonValue st = JsonValue::object();
                    st["min"] = round4(cp.min_val);
                    st["q1"] = round4(cp.q1);
                    st["median"] = round4(cp.median);
                    st["q3"] = round4(cp.q3);
                    st["max"] = round4(cp.max_val);
                    st["iqr"] = round4(cp.iqr);
                    st["mean"] = round4(cp.mean);
                    st["stddev"] = round4(cp.stddev);
                    st["skewness"] = round4(cp.skewness);
                    st["mad"] = round4(cp.mad);
                    st["iqr_outliers"] = static_cast<int64_t>(cp.iqr_outlier_count);
                    st["mad_outliers"] = static_cast<int64_t>(cp.mad_outlier_count);
                    total_iqr_out += cp.iqr_outlier_count;
                    total_mad_out += cp.mad_outlier_count;
                    co["numeric_stats"] = std::move(st);
                }
                JsonArray top;
                for (const auto& tv : cp.top_values) {
                    JsonValue tvo = JsonValue::object();
                    tvo["value"] = tv.value;
                    tvo["count"] = static_cast<int64_t>(tv.count);
                    top.push_back(std::move(tvo));
                }
                co["top_values"] = std::move(top);
            }
            cols.push_back(std::move(co));
        }
        obj["columns"] = std::move(cols);

        JsonValue qual = JsonValue::object();
        qual["duplicate_rows"] = static_cast<int64_t>(br.profile.duplicate_row_count);
        qual["duplicate_clusters"] = static_cast<int64_t>(br.profile.duplicate_clusters.size());
        qual["total_iqr_outliers"] = static_cast<int64_t>(total_iqr_out);
        qual["total_mad_outliers"] = static_cast<int64_t>(total_mad_out);
        obj["quality"] = std::move(qual);

        JsonArray corrs;
        const size_t max_corr = std::min<size_t>(br.profile.correlations.size(), 25);
        for (size_t i = 0; i < max_corr; ++i) {
            const auto& ce = br.profile.correlations[i];
            JsonValue co = JsonValue::object();
            co["col_a"] = ce.name_a;
            co["col_b"] = ce.name_b;
            co["pearson_r"] = round4(ce.pearson_r);
            co["pairs"] = static_cast<int64_t>(ce.pair_count);
            corrs.push_back(std::move(co));
        }
        obj["correlations"] = std::move(corrs);

        JsonValue bloat = JsonValue::object();
        bloat["ghost_style_cells"] = static_cast<int64_t>(br.ghost_style_cells);
        bloat["bottleneck_formulas"] = static_cast<int64_t>(br.bottleneck_formula_count);
        obj["bloat"] = std::move(bloat);

        JsonArray warns;
        for (const auto& w : br.injection_warnings) {
            JsonValue wo = JsonValue::object();
            wo["source"] = w.cell_ref;
            wo["pattern"] = w.matched_pattern;
            warns.push_back(std::move(wo));
        }
        obj["prompt_injection_warnings"] = std::move(warns);
        return make_tool_response(obj, false);
    }

    if (name == "tidy_sheet") {
        const auto* sh_v = args.get("sheet");
        if (!sh_v || !sh_v->as_string()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing required 'sheet' string";
            return make_tool_response(e, true);
        }
        bool dry_run = false;
        if (const auto* dr = args.get("dry_run"); dr && dr->as_bool()) dry_run = *dr->as_bool();
        std::string recipe_json;
        if (const auto* rj = args.get("recipe_json"); rj && rj->as_string()) recipe_json = *rj->as_string();

        auto tr = gk_.tidy_sheet(token_, *sh_v->as_string(), dry_run, recipe_json);
        JsonValue obj = JsonValue::object();
        obj["ok"] = tr.ok;
        obj["dry_run"] = tr.dry_run;
        if (!tr.ok) {
            obj["error"] = tr.error;
            return make_tool_response(obj, true);
        }
        obj["raw_sheet"] = tr.analysis.source_sheet;
        obj["detected_wide_periods"] = tr.analysis.detected_wide_periods;
        obj["estimated_tidy_rows"] = static_cast<int64_t>(tr.analysis.estimated_tidy_rows);
        obj["subtotal_rows_detected"] = static_cast<int64_t>(tr.analysis.subtotal_rows.size());
        JsonArray skipped;
        for (uint64_t r : tr.analysis.skipped_title_rows) skipped.emplace_back(static_cast<int64_t>(r));
        obj["skipped_title_rows"] = std::move(skipped);
        if (dry_run) {
            obj["recipe_json"] = tr.analysis.suggested_recipe.to_json();
            return make_tool_response(obj, false);
        }
        obj["tidy_sheet"] = tr.result.tidy_sheet;
        obj["digest_sheet"] = tr.result.digest_sheet;
        obj["source_data_rows"] = static_cast<int64_t>(tr.result.source_data_rows);
        obj["subtotal_rows_excluded"] = static_cast<int64_t>(tr.result.subtotal_rows_excluded);
        obj["tidy_rows_written"] = static_cast<int64_t>(tr.result.tidy_rows_written);
        obj["tidy_grand_total"] = tr.result.tidy_grand_total.to_string();
        if (tr.result.raw_subtotal_grand_total.has_value()) {
            obj["raw_subtotal_grand_total"] = tr.result.raw_subtotal_grand_total->to_string();
        }
        obj["totals_match_exact"] = tr.result.totals_match_exact;
        JsonArray mismatched;
        for (uint32_t c : tr.result.mismatched_columns) mismatched.emplace_back(static_cast<int64_t>(c));
        obj["mismatched_columns"] = std::move(mismatched);
        obj["recipe_json"] = tr.result.applied_recipe.to_json();
        if (on_change_cb_) on_change_cb_(true);
        if (persist_) {
            std::string error;
            if (!persist_(error)) {
                obj["warning"] = "Applied in memory, save failed: " + error;
            }
        }
        return make_tool_response(obj, false);
    }

    if (name == "import_xlsx") {
        const auto* path_v = args.get("path");
        if (!path_v || !path_v->as_string() || path_v->as_string()->empty()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing required 'path' string";
            return make_tool_response(e, true);
        }
        bool replace_wb = false;
        if (const auto* rv = args.get("replace_workbook"); rv && rv->as_bool()) replace_wb = *rv->as_bool();

        io::XlsxImportReport rep;
        std::string gerr;
        bool ok = gk_.authorize_and_import_xlsx(
            token_,
            *path_v->as_string(),
            [&](Workbook& wb, std::string& summary, std::string& err) -> bool {
                if (replace_wb) {
                    Workbook fresh;
                    rep = io::import_xlsx_file(fresh, *path_v->as_string());
                    if (!rep.ok) { err = rep.error; return false; }
                    wb = std::move(fresh);
                } else {
                    rep = io::import_xlsx_file(wb, *path_v->as_string());
                    if (!rep.ok) { err = rep.error; return false; }
                }
                summary = "Imported " + std::to_string(rep.sheets.size()) + " sheet(s), " +
                          std::to_string(rep.cells) + " cells from " + *path_v->as_string();
                return true;
            },
            gerr);

        JsonValue obj = JsonValue::object();
        obj["ok"] = ok;
        if (!ok) {
            obj["error"] = gerr;
            return make_tool_response(obj, true);
        }
        JsonArray sheets;
        for (const auto& s : rep.sheets) sheets.emplace_back(s);
        obj["sheets"] = std::move(sheets);
        obj["cells"] = static_cast<int64_t>(rep.cells);
        obj["formulas"] = static_cast<int64_t>(rep.formulas);
        obj["formulas_as_values"] = static_cast<int64_t>(rep.formulas_as_values);
        JsonArray warns;
        for (const auto& w : rep.warnings) warns.emplace_back(w);
        obj["warnings"] = std::move(warns);
        if (on_change_cb_) on_change_cb_(true);
        if (persist_) {
            std::string error;
            if (!persist_(error)) {
                obj["warning"] = "Imported in memory, save failed: " + error;
            }
        }
        return make_tool_response(obj, false);
    }

    if (name == "run_wasm_udf") {
        const auto* mod = args.get("module");
        const auto* fn = args.get("func");
        if (!mod || !mod->as_string() || !fn || !fn->as_string()) {
            JsonValue e = JsonValue::object(); e["error"] = "Missing 'module' or 'func'";
            return make_tool_response(e, true);
        }
        std::vector<double> num_args;
        if (const auto* av = args.get("args"); av && av->as_array()) {
            for (const auto& item : *av->as_array()) {
                if (auto d = item.as_double()) num_args.push_back(*d);
            }
        }
        auto wr = gk_.run_wasm_udf(token_, *mod->as_string(), *fn->as_string(), num_args);
        JsonValue obj = JsonValue::object();
        obj["ok"] = wr.ok;
        obj["value"] = wr.value;
        obj["fuel_used"] = static_cast<int64_t>(wr.fuel_used);
        if (!wr.ok) obj["error"] = wr.error;
        return make_tool_response(obj, !wr.ok);
    }

    JsonValue e = JsonValue::object();
    e["error"] = "Unknown MCP tool: " + name;
    return make_tool_response(e, true);
}

JsonValue McpServer::handle_request(const JsonValue& req) {
    const JsonValue* id_ptr = req.get("id");
    const JsonValue id = id_ptr ? *id_ptr : JsonValue(nullptr);
    const JsonValue* method_ptr = req.get("method");
    if (!method_ptr || !method_ptr->as_string()) {
        return make_rpc_error(id, -32600, "Invalid JSON-RPC request: missing method");
    }
    const std::string& method = *method_ptr->as_string();

    // JSON-RPC notifications have no id
    if (!id_ptr) {
        return JsonValue(nullptr);
    }

    if (method == "initialize") {
        JsonValue info = JsonValue::object();
        info["name"] = "AegisSheet";
        info["version"] = AEGIS_VERSION_STRING;

        JsonValue caps = JsonValue::object();
        caps["tools"] = JsonValue::object();
        caps["resources"] = JsonValue::object();

        JsonValue res = JsonValue::object();
        res["protocolVersion"] = "2024-11-05";
        res["capabilities"] = std::move(caps);
        res["serverInfo"] = std::move(info);
        return make_rpc_result(id, std::move(res));
    }

    if (method == "ping") {
        return make_rpc_result(id, JsonValue::object());
    }

    if (method == "tools/list") {
        return make_rpc_result(id, build_tools_list());
    }

    if (method == "tools/call") {
        const JsonValue* params = req.get("params");
        const JsonValue* tname = params ? params->get("name") : nullptr;
        if (!tname || !tname->as_string()) {
            return make_rpc_error(id, -32602, "tools/call requires params.name");
        }
        const JsonValue* targs = params->get("arguments");
        JsonValue empty_obj = JsonValue::object();
        return make_rpc_result(id, call_tool(*tname->as_string(), targs ? *targs : empty_obj));
    }

    if (method == "resources/list") {
        JsonArray resources;
        {
            JsonValue r = JsonValue::object();
            r["uri"] = "aegis://schema";
            r["name"] = "Workbook Semantic Schema";
            r["mimeType"] = "application/json";
            resources.push_back(std::move(r));
        }
        {
            JsonValue r = JsonValue::object();
            r["uri"] = "aegis://audit";
            r["name"] = "SHA-256 Audit Log";
            r["mimeType"] = "application/json";
            resources.push_back(std::move(r));
        }
        JsonValue res = JsonValue::object();
        res["resources"] = std::move(resources);
        return make_rpc_result(id, std::move(res));
    }

    if (method == "resources/read") {
        const JsonValue* params = req.get("params");
        const JsonValue* uri = params ? params->get("uri") : nullptr;
        if (!uri || !uri->as_string()) {
            return make_rpc_error(id, -32602, "resources/read requires params.uri");
        }
        std::string text;
        if (*uri->as_string() == "aegis://schema") {
            text = schema_to_json(gk_.get_schema(token_, std::nullopt)).dump(2);
        } else if (*uri->as_string() == "aegis://audit") {
            text = call_tool("list_audit_log", JsonValue::object()).get("structuredContent")->dump(2);
        } else {
            return make_rpc_error(id, -32002, "Unknown resource URI: " + *uri->as_string());
        }
        JsonValue item = JsonValue::object();
        item["uri"] = *uri->as_string();
        item["mimeType"] = "application/json";
        item["text"] = std::move(text);
        JsonArray contents;
        contents.push_back(std::move(item));
        JsonValue res = JsonValue::object();
        res["contents"] = std::move(contents);
        return make_rpc_result(id, std::move(res));
    }

    return make_rpc_error(id, -32601, "Method not found: " + method);
}

std::string McpServer::process_json_message(std::string_view json_text) {
    if (json_text.size() >= 3 &&
        static_cast<unsigned char>(json_text[0]) == 0xEF &&
        static_cast<unsigned char>(json_text[1]) == 0xBB &&
        static_cast<unsigned char>(json_text[2]) == 0xBF) {
        json_text.remove_prefix(3);
    }
    std::string parse_err;
    auto parsed = JsonValue::parse(json_text, parse_err);
    if (!parsed) {
        return make_rpc_error(JsonValue(nullptr), -32700, "Parse error: " + parse_err).dump();
    }
    JsonValue resp = handle_request(*parsed);
    if (resp.is_null()) return "";
    return resp.dump();
}

static void serve_stdio(std::istream& in, std::ostream& out,
                        const std::function<std::string(std::string_view)>& process) {
    std::string line;
    while (std::getline(in, line)) {
        // Trim trailing '\r'
        if (!line.empty() && line.back() == '\r') line.pop_back();
        if (line.empty()) continue;

        // Support Content-Length framed transport as well as newline JSON-RPC
        if (line.rfind("Content-Length:", 0) == 0 || line.rfind("content-length:", 0) == 0) {
            size_t content_len = 0;
            try {
                content_len = std::stoull(line.substr(15));
            } catch (...) {
                return;
            }
            if (content_len > 8 * 1024 * 1024) return;
            std::string hdr;
            while (std::getline(in, hdr)) {
                if (!hdr.empty() && hdr.back() == '\r') hdr.pop_back();
                if (hdr.empty()) break;
            }
            std::string payload(content_len, '\0');
            if (!in.read(payload.data(), static_cast<std::streamsize>(content_len))) break;
            std::string resp = process(payload);
            if (!resp.empty()) {
                out << "Content-Length: " << resp.size() << "\r\n\r\n" << resp;
                out.flush();
            }
            continue;
        }

        std::string resp = process(line);
        if (!resp.empty()) {
            out << resp << '\n';
            out.flush();
        }
    }
}

void McpServer::run_stdio(std::istream& in, std::ostream& out) {
    serve_stdio(in, out, [this](std::string_view request) { return process_json_message(request); });
}

void run_live_stdio(std::istream& in, std::ostream& out, uint32_t expected_pid) {
    serve_stdio(in, out, [expected_pid](std::string_view request) -> std::string {
        std::string error, response;
        auto parsed = JsonValue::parse(request, error);
        // The live server has no notification handlers. Notifications have no reply.
        if (parsed && parsed->as_object() && !parsed->get("id")) return {};
        // Each GUI window serves its own pipe (AegisSheet_Live_<pid>); several windows can be live at once
        const std::string pipe = expected_pid ? "AegisSheet_Live_" + std::to_string(expected_pid) : std::string("AegisSheet_Live");
        if (named_pipe_roundtrip(pipe, request, response, error, expected_pid)) return response;
        JsonValue failure = JsonValue::object(), detail = JsonValue::object();
        failure["jsonrpc"] = "2.0";
        failure["id"] = parsed && parsed->get("id") ? *parsed->get("id") : JsonValue{};
        detail["code"] = int64_t(-32000);
        detail["message"] = "Start the MCP pipe in the open AegisSheet window. " + error;
        failure["error"] = std::move(detail);
        return failure.dump();
    });
}

} // namespace aegis::mcp
