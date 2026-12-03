#include "cli/utf8_args.hpp"
#include "core/optimizer.hpp"
#include "core/simd_kernels.hpp"
#include "core/sql_engine.hpp"
#include "core/workbook.hpp"
#include "io/jsonl.hpp"
#include "io/xlsx.hpp"
#include "mcp/aegis_file.hpp"
#include "mcp/json.hpp"
#include "security/crypto.hpp"
#include "security/gatekeeper.hpp"
#include "security/platform_io.hpp"
#include "security/safe_io.hpp"
#include "security/wasm_sandbox.hpp"

#ifdef _WIN32
#include <windows.h>
#endif

#include <algorithm>
#include <chrono>
#include <cmath>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <sstream>
#include <string>
#include <vector>

namespace {

void print_table(const aegis::SqlResult& sr) {
    if (!sr.ok) {
        std::cerr << "  SQL Error: " << sr.error << "\n";
        return;
    }
    for (size_t c = 0; c < sr.columns.size(); ++c) {
        std::cout << (c == 0 ? "  " : " | ") << std::setw(14) << std::left << sr.columns[c].name;
    }
    std::cout << "\n  " << std::string(sr.columns.size() * 17, '-') << "\n";
    for (const auto& r : sr.rows) {
        for (size_t c = 0; c < r.size(); ++c) {
            std::cout << (c == 0 ? "  " : " | ") << std::setw(14) << std::left << r[c].to_display_string(true);
        }
        std::cout << "\n";
    }
}

int run_benchmark_and_showcase() {
    using clock = std::chrono::steady_clock;

    std::cout << "====================================================================\n";
    std::cout << " AegisSheet C++20 Engine Benchmark & Zero-Trust AI Showcase\n";
    std::cout << "====================================================================\n\n";

    // 1. 2,000,000-row Sparse Columnar + AVX2 SIMD Benchmark
    constexpr uint64_t N_ROWS = 2'000'000;
    aegis::Workbook wb = aegis::create_demo_workbook();
    wb.create_sheet("BigData", {
        aegis::ColumnSchema{"Metric", aegis::StrongType::Double, aegis::Unit::parse("KRW").value(), false, ""},
        aegis::ColumnSchema{"Summary", aegis::StrongType::Double, aegis::Unit::parse("KRW").value(), false, ""}
    });

    std::vector<double> data(N_ROWS);
    for (uint64_t i = 0; i < N_ROWS; ++i) {
        data[static_cast<size_t>(i)] = static_cast<double>((i % 1000) + 1) * 1.25;
    }

    auto t_load0 = clock::now();
    wb.bulk_load_doubles("BigData", 0, 0, data);
    auto t_load1 = clock::now();
    double load_ms = std::chrono::duration<double, std::milli>(t_load1 - t_load0).count();

    const aegis::Sheet* big_sh = wb.get_sheet("BigData");
    const auto stats = big_sh->columns[0].compute_stats(big_sh->max_row);

    // Measure Scalar vs AVX2 across 2,000,000 rows (10 iterations for stable timing)
    constexpr int ITERS = 10;
    volatile double sink = 0.0;

    auto t_sc0 = clock::now();
    aegis::RangeAggResult sc_res{};
    for (int it = 0; it < ITERS; ++it) {
        sc_res = big_sh->columns[0].aggregate_range(0, N_ROWS - 1, false);
        sink = sc_res.sum;
    }
    auto t_sc1 = clock::now();

    auto t_avx0 = clock::now();
    aegis::RangeAggResult avx_res{};
    for (int it = 0; it < ITERS; ++it) {
        avx_res = big_sh->columns[0].aggregate_range(0, N_ROWS - 1, true);
        sink = avx_res.sum;
    }
    auto t_avx1 = clock::now();
    (void)sink;

    double sc_ms = std::chrono::duration<double, std::milli>(t_sc1 - t_sc0).count() / ITERS;
    double avx_ms = std::chrono::duration<double, std::milli>(t_avx1 - t_avx0).count() / ITERS;
    double speedup = (avx_ms > 0.0) ? (sc_ms / avx_ms) : 1.0;

    std::cout << "[1] 2,000,000-Row Columnar Storage & AVX2 SIMD Benchmark\n";
    std::cout << "  CPU AVX2 Supported : " << (aegis::simd::cpu_supports_avx2() ? "YES" : "NO (Scalar Fallback)") << "\n";
    std::cout << "  Bulk Load 2M Rows  : " << std::fixed << std::setprecision(2) << load_ms << " ms\n";
    std::cout << "  Allocated Chunks   : " << stats.allocated_chunks << " (4096 rows/chunk)\n";
    std::cout << "  Memory Footprint   : " << (stats.memory_bytes / (1024.0 * 1024.0)) << " MiB\n";
    std::cout << "  Scalar Agg (avg)   : " << std::setprecision(3) << sc_ms << " ms | Sum=" << std::setprecision(2) << sc_res.sum << "\n";
    std::cout << "  AVX2 Agg (avg)     : " << std::setprecision(3) << avx_ms << " ms | Sum=" << std::setprecision(2) << avx_res.sum
              << " | Min=" << avx_res.min_val << " | Max=" << avx_res.max_val << "\n";
    std::cout << "  Speedup            : " << std::setprecision(2) << speedup << "x\n\n";

    // Formula pushdown on 2M range
    wb.set_cell("BigData", {0, 1}, "=SUM(A1:A2000000)", "bench", "human");
    std::cout << "  Formula =SUM(A1:A2000000) -> " << wb.get_display_value("BigData", {0, 1}) << "\n\n";

    // 2. Strong Typing, Decimal128 & Physical Units
    std::cout << "[2] Strong Typing, Decimal128 & Unit Dimensional Analysis\n";
    auto d_exact = aegis::Decimal128::from_string("0.1") + aegis::Decimal128::from_string("0.2");
    std::cout << "  Decimal128(0.1) + Decimal128(0.2) = " << d_exact.to_string() << " (exact!)\n";
    std::cout << "  Preserved OrderCode A1 = '" << wb.get_display_value("Sales", {0, 0})
              << "', A5 = '" << wb.get_display_value("Sales", {4, 0}) << "'\n";
    std::cout << "  Logistics Speed (325 km / 2.5 h) = " << wb.get_display_value("Logistics", {0, 3}) << "\n";
    auto bad_unit = wb.set_cell("Logistics", {2, 3}, "=B1+C1");
    std::cout << "  Adding Distance(m) + Time(s) (=B1+C1) -> " << bad_unit.value.to_display_string() << "\n\n";

    // 3. Built-in SQL Engine
    std::cout << "[3] Native SQL Engine (GROUP BY over Sales)\n";
    auto sql_res = aegis::SqlEngine::execute(wb,
        "SELECT Region, COUNT(*) AS Orders, SUM(Revenue) AS TotalRevenue FROM Sales GROUP BY Region ORDER BY TotalRevenue DESC");
    print_table(sql_res);
    std::cout << "\n";

    // 4. Security: AES-256-GCM + WASM Sandbox + AI Gatekeeper Staging
    std::cout << "[4] Security & Zero-Trust AI Agent Staging\n";
    aegis::security::CryptoKeyStore ks;
    aegis::security::WasmSandbox wasm;
    std::string werr;
    wasm.register_module("finance", aegis::security::WasmModuleBuilder::build_tax_calculator(), werr);
    static constexpr uint8_t kSalt[] = {'A', 'e', 'g', 'i', 's'};
    ks.unlock_with_passphrase("hr-key", "demo-pass", kSalt, 5000);
    ks.attach_to_workbook(wb);
    ks.encrypt_cell(wb, "Employees", 3, 0, "58000000");
    ks.lock_all();

    std::cout << "  Human view (locked Employees!D1): " << wb.get_display_value("Employees", {0, 3}, false) << "\n";
    std::cout << "  Agent view (Employees!D1)       : " << wb.get_display_value("Employees", {0, 3}, true) << "\n";

    aegis::security::SecurityGatekeeper gk(wb, ks, wasm);
    aegis::security::CapabilityToken agent_tok;
    agent_tok.session_id = "antigravity-cli";
    agent_tok.max_cells_per_tx = 20;

    auto prop = gk.propose_batch_patch(agent_tok, "draft/adjust-qty", "Increase Seoul order qty", {
        {"Sales", {0, 2}, "150"}
    });
    std::cout << "  Staged branch: " << prop.branch_name
              << " | Direct edits=" << prop.diff.direct_changes.size()
              << " | Cascaded formula impacts=" << prop.diff.cascaded_changes.size() << "\n";
    for (const auto& c : prop.diff.cascaded_changes) {
        std::cout << "    Cascaded " << c.sheet << "!" << c.coord.to_a1() << ": "
                  << c.before.value.to_display_string() << " -> " << c.after.value.to_display_string() << "\n";
    }
    std::string merr;
    gk.approve_staging_branch("HumanReviewer", prop.branch_name, merr);
    std::cout << "  After Human Approve -> Sales!E1 = " << wb.get_display_value("Sales", {0, 4}) << "\n";
    std::cout << "  Audit Log SHA-256 Chain Verified: " << (gk.verify_audit_integrity() ? "YES" : "NO") << "\n";
    return 0;
}

bool ends_with_ci(const std::string& s, const std::string& suffix) {
    return s.size() >= suffix.size() && aegis::ascii_lower(s.substr(s.size() - suffix.size())) == suffix;
}

void print_usage(std::ostream& out = std::cout) {
    out << "AegisSheet CLI\n"
                 "  aegis_cli --bench                       2,000,000-row SIMD benchmark & showcase\n"
                 "  aegis_cli --xlsx-info <file.xlsx>       import an Excel file and print a summary\n"
                 "  aegis_cli --to-xlsx <in.aegis|--demo> <out.xlsx>   export to Excel\n"
                 "  aegis_cli --from-xlsx <in.xlsx> <out.aegis> [--fail-on-formula-loss]\n"
                 "                                          convert Excel to .aegis (strict exit 2 on formula loss)\n"
                 "  aegis_cli --validate-schema <schema.json> <data.csv|.xlsx|.xlsm|.aegis>\n"
                 "            [--sheet NAME] [--output out.aegis|out.xlsx] [--report report.json]\n"
                 "                                          check a column contract; rows that break it are\n"
                 "                                          moved to _Quarantine_<Sheet> in the output.\n"
                 "                                          exit 0 = all rows valid, 2 = violations, 1 = error\n"
                 "  aegis_cli export-audit <file.aegis> [--format json|csv] [--output <path>] [--actor User|AI|System]\n"
                 "                                          export the workbook audit trail (encrypted columns redacted)\n"
                 "  aegis_cli optimize <input.xlsx|.aegis> [--dry-run] [--output <out.aegis>]\n"
                 "                                          clean ghost styles/bloat and optimize bottleneck formulas\n"
                 "  aegis_cli import-jsonl <in.jsonl|.ndjson> [--output <out.aegis>] [--sheet NAME]\n"
                 "            [--no-flatten] [--sql \"SELECT ...\"] [--sql-sheet NAME]\n"
                 "                                          stream-import JSONL/NDJSON and optionally bind a SQL view\n"
                 "  aegis_cli branch <file.aegis> [list | create <name> [desc] | checkout <name> | delete <name>]\n"
                 "                                          manage Git-style local scenario branches inside a workbook\n"
                 "  aegis_cli diff <left.aegis> <right.aegis>\n"
                 "                                          structural diff (values, formulas, styles) of two .aegis files\n"
                 "  aegis_cli merge <base.aegis> <ours.aegis> <theirs.aegis> --output <out.aegis> [--strategy ours|theirs]\n"
                 "                                          3-way merge of .aegis files (exit 2 if unresolved conflicts)\n";
}

std::filesystem::path cli_path(const std::string& s) {
    return aegis::security::utf8_to_fs_path(s);
}

int cmd_validate_schema(const std::vector<std::string>& args, size_t first) {
    if (first + 1 >= args.size()) {
        print_usage(std::cerr);
        return 1;
    }
    const std::string schema_path = args[first];
    const std::string data_path = args[first + 1];
    std::string sheet_opt, output, report_path;
    for (size_t i = first + 2; i < args.size(); ++i) {
        if (args[i] == "--sheet" && i + 1 < args.size()) sheet_opt = args[++i];
        else if (args[i] == "--output" && i + 1 < args.size()) output = args[++i];
        else if (args[i] == "--report" && i + 1 < args.size()) report_path = args[++i];
        else {
            std::cerr << "Unknown option: " << args[i] << "\n";
            return 1;
        }
    }

    std::string err;
    auto contract = aegis::mcp::load_schema_contract_file(schema_path, err);
    if (!contract) {
        std::cerr << "Schema error: " << err << "\n";
        return 1;
    }
    if (!sheet_opt.empty()) contract->sheet = sheet_opt;

    aegis::Workbook wb;
    aegis::security::CryptoKeyStore ks;
    aegis::ContractReport rep;
    std::string sheet;
    const auto t0 = std::chrono::steady_clock::now();

    if (ends_with_ci(data_path, ".csv")) {
        if (!contract->sheet.empty()) {
            sheet = contract->sheet;
        } else {
            const auto stem = cli_path(data_path).stem().u8string();
            sheet.assign(stem.begin(), stem.end());
        }
        if (sheet.empty()) sheet = "Data";
        aegis::security::CsvImportOptions opts;
        opts.contract = contract->columns;
        opts.has_header = contract->header_rows > 0;
        if (contract->header_rows > 1) {
            std::cout << "CSV input supports at most one header row\n";
            return 1;
        }
        auto csv = aegis::security::import_csv_file_safe(wb, sheet, data_path, opts);
        if (!csv.ok) {
            std::cerr << "Import failed: " << csv.error << "\n";
            return 1;
        }
        rep.passed = csv.rows_loaded;
        rep.quarantined = csv.rows_quarantined;
        rep.checked = rep.passed + rep.quarantined;
        rep.rows = std::move(csv.quarantined);
        rep.column_counts = std::move(csv.violation_counts);
        rep.quarantine_sheet = csv.quarantine_sheet;
        for (const auto& w : csv.warnings) rep.warnings.push_back(w);
    } else {
        if (ends_with_ci(data_path, ".aegis")) {
            if (!aegis::mcp::load_aegis_file(wb, ks, data_path, err)) {
                std::cerr << "Load failed: " << err << "\n";
                return 1;
            }
        } else {
            auto x = aegis::io::import_xlsx_file(wb, data_path);
            if (!x.ok) {
                std::cerr << "Import failed: " << x.error << "\n";
                return 1;
            }
            ks.attach_to_workbook(wb);
        }
        sheet = contract->sheet;
        if (sheet.empty()) {
            auto names = wb.sheet_names();
            if (names.empty()) {
                std::cout << "Workbook has no sheets\n";
                return 1;
            }
            sheet = names.front();
        }
        if (!wb.get_sheet(sheet)) {
            std::cerr << "Sheet not found: " << sheet << "\n";
            return 1;
        }
        if (!wb.enforce_contract(sheet, contract->header_rows, true, rep, err, &contract->columns)) {
            std::cerr << "Validation failed: " << err << "\n";
            return 1;
        }
    }
    const double ms = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();

    std::cout << "Schema contract check: " << data_path << " [" << sheet << "]\n";
    for (const auto& c : contract->columns) std::cout << "  " << c.name << ": " << aegis::describe_contract(c) << "\n";
    for (const auto& w : rep.warnings) std::cout << "  warning: " << w << "\n";
    std::cout << "  rows checked     : " << rep.checked << "\n"
              << "  rows valid       : " << rep.passed << "\n"
              << "  rows quarantined : " << rep.quarantined << "\n"
              << "  elapsed          : " << std::fixed << std::setprecision(1) << ms << " ms\n";
    for (const auto& [col, n] : rep.column_counts) std::cout << "    " << col << ": " << n << " violation(s)\n";
    const size_t shown = std::min<size_t>(rep.rows.size(), 20);
    for (size_t i = 0; i < shown; ++i) std::cout << "  row " << rep.rows[i].source_row << ": " << rep.rows[i].reason << "\n";
    if (rep.rows.size() > shown) std::cout << "  ... " << (rep.rows.size() - shown) << " more\n";

    if (!report_path.empty()) {
        aegis::mcp::JsonValue root = aegis::mcp::JsonValue::object();
        root["input"] = data_path;
        root["sheet"] = sheet;
        root["checked"] = static_cast<int64_t>(rep.checked);
        root["valid"] = static_cast<int64_t>(rep.passed);
        root["quarantined"] = static_cast<int64_t>(rep.quarantined);
        aegis::mcp::JsonValue counts = aegis::mcp::JsonValue::object();
        for (const auto& [col, n] : rep.column_counts) counts[col] = static_cast<int64_t>(n);
        root["violations_by_column"] = std::move(counts);
        aegis::mcp::JsonArray rows;
        for (const auto& q : rep.rows) {
            aegis::mcp::JsonValue o = aegis::mcp::JsonValue::object();
            o["source_row"] = static_cast<int64_t>(q.source_row);
            o["reason"] = q.reason;
            rows.push_back(std::move(o));
        }
        root["violations"] = std::move(rows);
        aegis::mcp::JsonArray warns;
        for (const auto& w : rep.warnings) warns.emplace_back(w);
        root["warnings"] = std::move(warns);
        std::ofstream out(cli_path(report_path), std::ios::binary);
        out << root.dump(2) << "\n";
        if (!out) {
            std::cerr << "Cannot write report: " << report_path << "\n";
            return 1;
        }
    }

    if (!output.empty()) {
        if (ends_with_ci(output, ".xlsx") || ends_with_ci(output, ".xlsm")) {
            auto x = aegis::io::export_xlsx_file(wb, output);
            if (!x.ok) {
                std::cerr << "Export failed: " << x.error << "\n";
                return 1;
            }
        } else {
            ks.attach_to_workbook(wb);
            if (!aegis::mcp::save_aegis_file(wb, ks, output, err)) {
                std::cerr << "Save failed: " << err << "\n";
                return 1;
            }
        }
        std::cout << "  wrote " << output;
        if (!rep.quarantine_sheet.empty()) std::cout << " (quarantine sheet: " << rep.quarantine_sheet << ")";
        std::cout << "\n";
    }
    return rep.quarantined > 0 ? 2 : 0;
}

int cmd_xlsx_info(const std::string& path) {
    aegis::Workbook wb;
    auto rep = aegis::io::import_xlsx_file(wb, path);
    if (!rep.ok) {
        std::cerr << "Import failed: " << rep.error << "\n";
        return 1;
    }
    std::cout << "Imported " << rep.sheets.size() << " sheet(s), " << rep.cells << " cells, " << rep.formulas
              << " live formulas, " << rep.formulas_as_values << " formulas kept as values\n";
    for (const auto& w : rep.warnings) std::cout << "  warning: " << w << "\n";
    for (const auto& name : rep.sheets) {
        const aegis::Sheet* sh = wb.get_sheet(name);
        std::cout << "\n[" << name << "] rows=" << sh->max_row << " cols=" << sh->columns.size() << "\n";
        for (uint64_t r = 0; r < std::min<uint64_t>(sh->max_row, 8); ++r) {
            std::cout << "  " << r + 1 << ":";
            for (uint32_t c = 0; c < std::min<uint32_t>(static_cast<uint32_t>(sh->columns.size()), 8); ++c) {
                auto st = wb.capture_raw_state(name, {r, c});
                std::string shown = wb.get_display_value(name, {r, c});
                if (st.is_formula) shown += " {" + st.raw_input + "}";
                std::cout << " | " << shown;
            }
            std::cout << "\n";
        }
    }
    return 0;
}

int cmd_to_xlsx(const std::string& in, const std::string& out) {
    aegis::Workbook wb;
    aegis::security::CryptoKeyStore ks;
    if (in == "--demo") {
        wb = aegis::create_demo_workbook();
    } else {
        std::string err;
        if (!aegis::mcp::load_aegis_file(wb, ks, in, err)) {
            std::cerr << "Load failed: " << err << "\n";
            return 1;
        }
    }
    auto rep = aegis::io::export_xlsx_file(wb, out);
    if (!rep.ok) {
        std::cerr << "Export failed: " << rep.error << "\n";
        return 1;
    }
    std::cout << "Wrote " << out << " (" << rep.cells << " cells)\n";
    for (const auto& w : rep.warnings) std::cout << "  warning: " << w << "\n";
    return 0;
}

int cmd_from_xlsx(const std::string& in, const std::string& out, bool fail_on_formula_loss) {
    aegis::Workbook wb;
    auto rep = aegis::io::import_xlsx_file(wb, in);
    if (!rep.ok) {
        std::cerr << "Import failed: " << rep.error << "\n";
        return 1;
    }
    for (const auto& warning : rep.warnings) std::cerr << "  warning: " << warning << "\n";
    if (rep.formulas_as_values && fail_on_formula_loss) {
        std::cerr << "Conversion stopped: " << rep.formulas_as_values
                  << " formula(s) would be replaced by cached values. Output was not written.\n";
        return 2;
    }
    aegis::security::CryptoKeyStore ks;
    ks.attach_to_workbook(wb);
    std::string err;
    if (!aegis::mcp::save_aegis_file(wb, ks, out, err)) {
        std::cerr << "Save failed: " << err << "\n";
        return 1;
    }
    std::cout << "Converted " << rep.cells << " cells into " << out
              << " (" << rep.formulas_as_values << " formulas kept as values)\n";
    return 0;
}

int cmd_export_audit(const std::vector<std::string>& args, size_t first) {
    if (first >= args.size()) {
        print_usage(std::cerr);
        return 1;
    }
    const std::string in_path = args[first];
    std::string fmt;
    std::string output;
    std::optional<aegis::ActorKind> actor_filter;
    for (size_t i = first + 1; i < args.size(); ++i) {
        if (args[i] == "--format" && i + 1 < args.size()) fmt = aegis::ascii_lower(args[++i]);
        else if (args[i] == "--output" && i + 1 < args.size()) output = args[++i];
        else if (args[i] == "--actor" && i + 1 < args.size()) {
            actor_filter = aegis::parse_actor_kind(args[++i]);
            if (!actor_filter) {
                std::cerr << "Unknown actor filter (use User, AI, or System)\n";
                return 1;
            }
        } else {
            std::cerr << "Unknown option: " << args[i] << "\n";
            return 1;
        }
    }
    if (fmt.empty()) {
        fmt = ends_with_ci(output, ".csv") ? "csv" : "json";
    }
    if (fmt != "json" && fmt != "csv") {
        std::cerr << "Unsupported audit format '" << fmt << "' (use json or csv)\n";
        return 1;
    }

    aegis::Workbook wb;
    aegis::security::CryptoKeyStore ks;
    std::string err;
    if (!aegis::mcp::load_aegis_file(wb, ks, in_path, err)) {
        std::cerr << "Load failed: " << err << "\n";
        return 1;
    }

    const std::string payload = (fmt == "csv")
        ? aegis::mcp::export_audit_trail_csv(wb, actor_filter)
        : aegis::mcp::export_audit_trail_json(wb, actor_filter);

    if (output.empty()) {
        std::cout << payload << (payload.empty() || payload.back() == '\n' ? "" : "\n");
        return 0;
    }
    std::ofstream out(cli_path(output), std::ios::binary | std::ios::trunc);
    out.write(payload.data(), static_cast<std::streamsize>(payload.size()));
    if (payload.empty() || payload.back() != '\n') out.put('\n');
    if (!out) {
        std::cerr << "Cannot write audit output: " << output << "\n";
        return 1;
    }
    std::cout << "Exported audit trail (" << fmt << ") to " << output << "\n";
    return 0;
}

int cmd_optimize(const std::vector<std::string>& args, size_t first) {
    if (first >= args.size()) {
        print_usage(std::cerr);
        return 1;
    }
    const std::string in_path = args[first];
    bool dry_run = false;
    std::string output;
    for (size_t i = first + 1; i < args.size(); ++i) {
        if (args[i] == "--dry-run") dry_run = true;
        else if (args[i] == "--output" && i + 1 < args.size()) output = args[++i];
        else {
            std::cerr << "Unknown option: " << args[i] << "\n";
            return 1;
        }
    }
    if (output.empty()) dry_run = true; // default to non-destructive dry-run when no output specified

    aegis::Workbook wb;
    aegis::security::CryptoKeyStore ks;
    aegis::security::WasmSandbox wasm; // keeps the workbook's WASM UDFs evaluating and saved
    std::string err;
    if (ends_with_ci(in_path, ".aegis")) {
        if (!aegis::mcp::load_aegis_file(wb, ks, in_path, err, &wasm)) {
            std::cerr << "Load failed: " << err << "\n";
            return 1;
        }
    } else {
        auto x = aegis::io::import_xlsx_file(wb, in_path);
        if (!x.ok) {
            std::cerr << "Import failed: " << x.error << "\n";
            return 1;
        }
        ks.attach_to_workbook(wb);
    }

    aegis::OptimizeOptions opts;
    opts.dry_run = dry_run;
    opts.verify_values = true;
    auto rep = aegis::SheetOptimizer::run(wb, opts);

    const double before_kb = static_cast<double>(rep.memory_before_bytes) / 1024.0;
    const double after_kb = static_cast<double>(rep.memory_after_bytes) / 1024.0;
    const double saved_kb = std::max(0.0, before_kb - after_kb);

    std::cout << "AegisSheet Optimizer (" << (dry_run ? "DRY-RUN" : "APPLY") << "): " << in_path << "\n"
              << std::fixed << std::setprecision(2)
              << "  memory before          : " << before_kb << " KB (" << (before_kb / 1024.0) << " MB)\n"
              << "  memory after           : " << after_kb << " KB (" << (after_kb / 1024.0) << " MB)\n"
              << "  memory saved           : " << saved_kb << " KB (" << (saved_kb / 1024.0) << " MB)\n"
              << "  recalc time            : " << rep.recalc_before_ms << " ms -> " << rep.recalc_after_ms << " ms\n"
              << "  ghost styles removed   : " << rep.ghost_styles_removed << "\n"
              << "  duplicate rules removed: " << rep.duplicate_rules_removed << "\n"
              << "  trailing cols trimmed  : " << rep.trailing_cols_trimmed << "\n"
              << "  whole-col refs shrunk  : " << rep.whole_col_formulas_tightened << "\n"
              << "  VLOOKUPs collapsed     : " << rep.vlookup_formulas_collapsed
              << " (into " << rep.vlookup_array_anchors_created << " dynamic array anchor(s))\n"
              << "  value verification     : " << (rep.all_values_match ? "100% MATCH" : "MISMATCH")
              << " (" << rep.verified_cells << " verified, " << rep.mismatched_cells << " mismatched, "
              << rep.volatile_cells_skipped << " volatile skipped)\n";
    for (const auto& k : rep.mismatch_samples) std::cout << "  would change: " << k.label() << "\n";
    if (!rep.ok) std::cerr << "  " << rep.error << "\n";

    for (const auto& b : rep.bottlenecks) {
        std::cout << "  [" << aegis::to_string(b.kind) << "] " << b.sheet << "!" << b.start.to_a1()
                  << (b.start == b.end ? "" : (":" + b.end.to_a1()))
                  << " (" << b.formula_count << " formula(s)) -> " << b.suggested_rewrite << "\n";
        if (!b.sql_alternative.empty()) {
            std::cout << "      SQL alternative: " << b.sql_alternative << "\n";
        }
    }

    if (!rep.ok || !rep.all_values_match) return 2;
    if (!dry_run && !output.empty()) {
        if (!aegis::mcp::save_aegis_file(wb, ks, output, err, nullptr, &wasm)) {
            std::cerr << "Save failed: " << err << "\n";
            return 1;
        }
        std::cout << "  wrote optimized workbook: " << output << "\n";
    }
    return 0;
}

int cmd_import_jsonl(const std::vector<std::string>& args, size_t first) {
    if (first >= args.size()) {
        print_usage(std::cerr);
        return 1;
    }
    const std::string in_path = args[first];
    std::string output;
    std::string sheet_name;
    std::string sql_query;
    std::string sql_sheet = "SqlView";
    aegis::io::JsonlImportOptions opts;

    for (size_t i = first + 1; i < args.size(); ++i) {
        if (args[i] == "--output" && i + 1 < args.size()) output = args[++i];
        else if (args[i] == "--sheet" && i + 1 < args.size()) sheet_name = args[++i];
        else if (args[i] == "--no-flatten") opts.flatten_nested = false;
        else if (args[i] == "--sql" && i + 1 < args.size()) sql_query = args[++i];
        else if (args[i] == "--sql-sheet" && i + 1 < args.size()) sql_sheet = args[++i];
        else {
            std::cerr << "Unknown option: " << args[i] << "\n";
            return 1;
        }
    }
    if (sheet_name.empty()) {
        const auto stem = cli_path(in_path).stem().u8string();
        sheet_name.assign(stem.begin(), stem.end());
        if (sheet_name.empty()) sheet_name = "JsonlData";
    }

    aegis::Workbook wb;
    aegis::security::CryptoKeyStore ks;
    auto rep = aegis::io::import_jsonl_file(wb, sheet_name, in_path, opts);
    if (!rep.ok) {
        std::cerr << "JSONL import failed: " << rep.error << "\n";
        return 1;
    }
    std::cout << "Stream-imported JSONL '" << in_path << "' -> [" << rep.sheet << "]\n"
              << std::fixed << std::setprecision(1)
              << "  rows loaded      : " << rep.rows_loaded << "\n"
              << "  columns created  : " << rep.cols_created << "\n"
              << "  malformed skipped: " << rep.malformed_lines_skipped << "\n"
              << "  elapsed          : " << rep.elapsed_ms << " ms\n";
    for (const auto& w : rep.warnings) std::cout << "  warning: " << w << "\n";

    if (!sql_query.empty()) {
        auto sr = aegis::SqlEngine::bind_query_sheet(wb, sql_sheet, sql_query);
        if (!sr.ok) {
            std::cerr << "SQL error: " << sr.error << "\n";
            return 1;
        }
        std::cout << "\nSQL Bound View [" << sql_sheet << "] (" << sr.rows.size()
                  << " rows, scanned " << sr.rows_scanned << " in " << sr.elapsed_ms << " ms):\n";
        print_table(sr);
    }

    if (!output.empty()) {
        std::string err;
        ks.attach_to_workbook(wb);
        if (!aegis::mcp::save_aegis_file(wb, ks, output, err)) {
            std::cerr << "Save failed: " << err << "\n";
            return 1;
        }
        std::cout << "Wrote " << output << "\n";
    }
    return 0;
}

int cmd_branch(const std::vector<std::string>& args, size_t first) {
    if (first >= args.size()) {
        print_usage(std::cerr);
        return 1;
    }
    const std::string path = args[first];
    const std::string sub = (first + 1 < args.size()) ? aegis::ascii_lower(args[first + 1]) : "list";

    aegis::Workbook wb;
    aegis::security::CryptoKeyStore ks;
    aegis::security::WasmSandbox wasm;
    std::string err;
    if (!aegis::mcp::load_aegis_file(wb, ks, path, err, &wasm)) {
        std::cerr << "Load failed: " << err << "\n";
        return 1;
    }

    if (sub == "list") {
        const auto& active = wb.versioning().active_scenario_branch();
        const auto list = wb.versioning().list_scenario_branches();
        std::cout << "Active scenario branch: " << active << "\n";
        if (list.empty()) {
            std::cout << "  * " << active << " (default)\n";
        } else {
            for (const auto& b : list) {
                std::cout << (b.name == active ? "  * " : "    ") << b.name;
                if (!b.parent_branch.empty()) std::cout << " (from " << b.parent_branch << ")";
                if (!b.description.empty()) std::cout << " - " << b.description;
                std::cout << "\n";
            }
        }
        return 0;
    }

    if (first + 2 >= args.size()) {
        print_usage(std::cerr);
        return 1;
    }
    const std::string bname = args[first + 2];
    if (sub == "create") {
        const std::string desc = (first + 3 < args.size()) ? args[first + 3] : "";
        if (!wb.versioning().create_scenario_branch(wb, bname, desc, err)) {
            std::cerr << "Branch create failed: " << err << "\n";
            return 1;
        }
    } else if (sub == "checkout") {
        if (!wb.versioning().checkout_scenario_branch(wb, bname, err)) {
            std::cerr << "Branch checkout failed: " << err << "\n";
            return 1;
        }
    } else if (sub == "delete") {
        if (!wb.versioning().delete_scenario_branch(bname, err)) {
            std::cerr << "Branch delete failed: " << err << "\n";
            return 1;
        }
    } else {
        std::cerr << "Unknown branch subcommand: " << sub << "\n";
        return 1;
    }

    if (!aegis::mcp::save_aegis_file(wb, ks, path, err, nullptr, &wasm)) {
        std::cerr << "Save failed: " << err << "\n";
        return 1;
    }
    std::cout << "Updated scenario branches in " << path
              << " (active: " << wb.versioning().active_scenario_branch() << ")\n";
    return 0;
}

int cmd_diff(const std::string& left_path, const std::string& right_path) {
    aegis::Workbook wl, wr;
    aegis::security::CryptoKeyStore ksl, ksr;
    std::string err;
    if (!aegis::mcp::load_aegis_file(wl, ksl, left_path, err)) {
        std::cerr << "Load failed (" << left_path << "): " << err << "\n";
        return 1;
    }
    if (!aegis::mcp::load_aegis_file(wr, ksr, right_path, err)) {
        std::cerr << "Load failed (" << right_path << "): " << err << "\n";
        return 1;
    }
    auto rep = aegis::VersionControl::diff_workbooks_2way(wl, wr, left_path, right_path);
    std::cout << "Structural Diff: " << left_path << " -> " << right_path << "\n"
              << "  changed cells: " << rep.entries.size() << "\n";
    for (const auto& e : rep.entries) {
        const bool content_chg = !e.ours.content_equals(e.theirs);
        const bool style_chg = !e.ours.style_equals(e.theirs);
        std::cout << "  " << e.sheet << "!" << e.coord.to_a1() << ": "
                  << e.ours.summary_text() << " -> " << e.theirs.summary_text();
        if (content_chg && style_chg) std::cout << " [value+style]";
        else if (style_chg) std::cout << " [style]";
        std::cout << "\n";
    }
    return 0;
}

int cmd_merge(const std::vector<std::string>& args, size_t first) {
    if (first + 2 >= args.size()) {
        print_usage(std::cerr);
        return 1;
    }
    const std::string base_path = args[first];
    const std::string ours_path = args[first + 1];
    const std::string theirs_path = args[first + 2];
    std::string output;
    std::optional<aegis::MergeChoice> strategy;
    for (size_t i = first + 3; i < args.size(); ++i) {
        if (args[i] == "--output" && i + 1 < args.size()) output = args[++i];
        else if (args[i] == "--strategy" && i + 1 < args.size()) {
            std::string s = aegis::ascii_lower(args[++i]);
            if (s == "ours") strategy = aegis::MergeChoice::Ours;
            else if (s == "theirs") strategy = aegis::MergeChoice::Theirs;
            else {
                std::cerr << "Unknown merge strategy (use ours or theirs): " << s << "\n";
                return 1;
            }
        } else {
            std::cerr << "Unknown option: " << args[i] << "\n";
            return 1;
        }
    }

    aegis::Workbook wb_base, wb_ours, wb_theirs;
    aegis::security::CryptoKeyStore ksb, kso, kst;
    aegis::security::WasmSandbox wasm_ours;
    std::string err;
    if (!aegis::mcp::load_aegis_file(wb_base, ksb, base_path, err)) {
        std::cerr << "Load failed (" << base_path << "): " << err << "\n";
        return 1;
    }
    if (!aegis::mcp::load_aegis_file(wb_ours, kso, ours_path, err, &wasm_ours)) {
        std::cerr << "Load failed (" << ours_path << "): " << err << "\n";
        return 1;
    }
    if (!aegis::mcp::load_aegis_file(wb_theirs, kst, theirs_path, err)) {
        std::cerr << "Load failed (" << theirs_path << "): " << err << "\n";
        return 1;
    }

    auto mres = aegis::VersionControl::merge_workbooks_3way(wb_base, wb_ours, wb_theirs, {}, "cli_merge", strategy);
    if (!mres.ok) {
        std::cerr << "Merge failed: " << mres.error << "\n";
        for (const auto& c : mres.unresolved_conflicts) {
            std::cout << "  CONFLICT " << c.sheet << "!" << c.coord.to_a1()
                      << " | base=" << c.base.summary_text()
                      << " | ours=" << c.ours.summary_text()
                      << " | theirs=" << c.theirs.summary_text() << "\n";
        }
        return mres.unresolved_conflicts.empty() ? 1 : 2;
    }
    std::cout << "3-Way Merge OK: auto-merged=" << mres.auto_merged_count
              << ", resolved-conflicts=" << mres.resolved_conflict_count << "\n";
    if (!output.empty()) {
        if (!aegis::mcp::save_aegis_file(wb_ours, kso, output, err, nullptr, &wasm_ours)) {
            std::cerr << "Save failed: " << err << "\n";
            return 1;
        }
        std::cout << "Wrote merged workbook: " << output << "\n";
    }
    return 0;
}

} // namespace

int main(int argc, char** argv) {
#ifdef _WIN32
    SetConsoleOutputCP(CP_UTF8);
#endif
    const auto args = aegis::cli::utf8_args(argc, argv);
    // The first argument is the command; everything after it belongs to that command. Scanning
    // every argument let "--from-xlsx in.xlsx" (output missing) fall through to the positional
    // .xlsx rule and print a summary with exit code 0.
    if (args.size() < 2) {
        print_usage();
        return 0;
    }
    const std::string& a = args[1];
    auto need = [&](size_t operands) {
        if (args.size() >= 2 + operands) return true;
        std::cerr << a << ": missing argument(s)\n";
        print_usage(std::cerr);
        return false;
    };
    if (a == "--help" || a == "-h") { print_usage(); return 0; }
    if (a == "--bench" || a == "--demo") return run_benchmark_and_showcase();
    if (a == "--xlsx-info") return need(1) ? cmd_xlsx_info(args[2]) : 1;
    if (a == "--to-xlsx") return need(2) ? cmd_to_xlsx(args[2], args[3]) : 1;
    if (a == "--from-xlsx") {
        if (!need(2)) return 1;
        if (args.size() == 4) return cmd_from_xlsx(args[2], args[3], false);
        if (args.size() == 5 && args[4] == "--fail-on-formula-loss") return cmd_from_xlsx(args[2], args[3], true);
        std::cerr << "--from-xlsx: expected optional --fail-on-formula-loss after the output path\n";
        return 1;
    }
    if (a == "--validate-schema") return cmd_validate_schema(args, 2);
    if (a == "export-audit" || a == "--export-audit") return cmd_export_audit(args, 2);
    if (a == "optimize" || a == "--optimize") return cmd_optimize(args, 2);
    if (a == "import-jsonl" || a == "--from-jsonl") return cmd_import_jsonl(args, 2);
    if (a == "branch") return cmd_branch(args, 2);
    if (a == "diff") return need(2) ? cmd_diff(args[2], args[3]) : 1;
    if (a == "merge") return cmd_merge(args, 2);
    if (args.size() == 2 && (ends_with_ci(a, ".xlsx") || ends_with_ci(a, ".xlsm"))) return cmd_xlsx_info(a);
    std::cerr << "Unknown command: " << a << "\n";
    print_usage(std::cerr);
    return 1;
}
