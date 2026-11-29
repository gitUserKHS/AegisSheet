#include "cli/utf8_args.hpp"
#include "core/workbook.hpp"
#include "io/xlsx.hpp"
#include "mcp/aegis_file.hpp"
#include "mcp/mcp_server.hpp"
#include "security/crypto.hpp"
#include "security/gatekeeper.hpp"
#include "security/safe_io.hpp"
#include "security/wasm_sandbox.hpp"

#include <chrono>
#include <atomic>
#include <csignal>
#include <charconv>
#include <iostream>
#include <filesystem>
#include <sstream>
#include <string>
#include <thread>
#include <vector>

#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

namespace {
std::atomic<bool> g_stop_requested{false};
void handle_sigint(int) {
    g_stop_requested.store(true);
}
} // namespace

int main(int argc, char** argv) {
#ifdef _WIN32
    _setmode(_fileno(stdin), _O_BINARY);
    _setmode(_fileno(stdout), _O_BINARY);
#endif
    bool use_stdio = true;
    std::string pipe_name;
    bool auto_apply = false;
    bool load_demo = true;
    std::string csv_arg;
    std::string aegis_file;

    aegis::security::CapabilityToken token;
    token.session_id = "mcp-agent-1";
    token.max_cells_per_tx = 100;

    auto args=aegis::cli::utf8_args(argc,argv);
    for (size_t i=1; i<args.size(); ++i) {
        std::string arg = args[i];
        if (arg == "--connect-live") {
            uint32_t expected=0;
            if (i+1<args.size()) {
                const auto& pid=args[i+1];
                auto [end,ec]=std::from_chars(pid.data(),pid.data()+pid.size(),expected);
                if (ec!=std::errc{} || end!=pid.data()+pid.size() || !expected) return 2;
            }
            aegis::mcp::run_live_stdio(std::cin,std::cout,expected);
            return 0;
        }
        if (arg == "--help" || arg == "-h") {
            std::cout << "aegis_mcp_server [--stdio | --pipe <name>] [--file <path.aegis|path.xlsx|path.xlsm> | --demo | --empty | --csv <sheet>:<path>]\n"
                         "                 [--auto-approve] [--read-only] [--max-cells N] [--allow-wasm]\n"
                         "                 [--session <id>] [--sheets A,B]\n"
                         "aegis_mcp_server --connect-live <gui-pid>   relay stdio to a running AegisSheet window\n";
            return 0;
        }
        if (arg == "--stdio") {
            use_stdio = true;
        } else if (arg == "--pipe" && i + 1 < args.size()) {
            pipe_name = args[++i];
            use_stdio = false;
        } else if (arg == "--file" && i + 1 < args.size()) {
            aegis_file = args[++i];
            load_demo = false;
        } else if (arg == "--demo") {
            load_demo = true;
        } else if (arg == "--empty") {
            load_demo = false;
        } else if (arg == "--csv" && i + 1 < args.size()) {
            csv_arg = args[++i];
            load_demo = false;
        } else if (arg == "--auto-approve") {
            auto_apply = true;
        } else if (arg == "--read-only") {
            token.read_only = true;
        } else if (arg == "--max-cells" && i + 1 < args.size()) {
            const std::string& v = args[++i];
            uint32_t n = 0;
            auto [end, ec] = std::from_chars(v.data(), v.data() + v.size(), n);
            if (ec != std::errc{} || end != v.data() + v.size() || n == 0) {
                std::cerr << "--max-cells needs a positive whole number, got '" << v << "'\n";
                return 2;
            }
            token.max_cells_per_tx = n;
        } else if (arg == "--allow-wasm") {
            token.allow_wasm = true;
        } else if (arg == "--session" && i + 1 < args.size()) {
            token.session_id = args[++i];
        } else if (arg == "--sheets" && i + 1 < args.size()) {
            std::string list = args[++i];
            std::stringstream ss(list);
            std::string item;
            while (std::getline(ss, item, ',')) {
                if (!item.empty()) token.allowed_sheets.push_back(item);
            }
        } else {
            std::cerr << "Unknown or incomplete option: " << arg << " (see --help)\n";
            return 2;
        }
    }

    const std::string lower_file = aegis::ascii_lower(aegis_file);
    const bool file_is_xlsx = lower_file.ends_with(".xlsx") || lower_file.ends_with(".xlsm");
    aegis::Workbook wb = load_demo ? aegis::create_demo_workbook()
                                   : (file_is_xlsx ? aegis::Workbook{} : aegis::create_blank_workbook());
    aegis::security::CryptoKeyStore keystore;
    aegis::security::WasmSandbox wasm;

    // Register built-in sandboxed finance WASM module
    std::string wasm_err;
    wasm.register_module("finance", aegis::security::WasmModuleBuilder::build_tax_calculator(), wasm_err);

    std::filesystem::file_time_type file_version{};
    auto file_path = std::filesystem::path(std::u8string(aegis_file.begin(),aegis_file.end()));
    if (!aegis_file.empty()) {
        std::error_code ec;
        file_version = std::filesystem::last_write_time(file_path,ec);
        if (file_is_xlsx) {
            auto rep = aegis::io::import_xlsx_file(wb, aegis_file);
            if (!rep.ok) {
                std::cerr << "[AegisMCP] Failed to load Excel file: " << rep.error << "\n";
                return 1;
            }
            keystore.attach_to_workbook(wb);
            wasm.attach_to_workbook(wb);
        } else {
            std::string ferr;
            // Restores the workbook's own WASM UDF modules (SHA-256 verified) so =WASM.<NAME>(...) works
            if (!aegis::mcp::load_aegis_file(wb, keystore, aegis_file, ferr, &wasm)) {
                std::cerr << "[AegisMCP] Failed to load .aegis file: " << ferr << "\n";
                return 1;
            }
        }
    } else if (load_demo) {
        static constexpr uint8_t kSalt[] = {'A', 'e', 'g', 'i', 's', 'D', 'e', 'm', 'o'};
        keystore.unlock_with_passphrase("hr-key", "aegis-demo-secret", kSalt, 10000);
        keystore.attach_to_workbook(wb);
        keystore.encrypt_cell(wb, "Employees", 3, 0, "58000000");
        keystore.encrypt_cell(wb, "Employees", 3, 1, "64000000");
        // Lock key before exposing MCP server to AI agent!
        keystore.lock_all();
    }

    if (!csv_arg.empty()) {
        std::string sheet = "Imported";
        std::string path = csv_arg;
        if (auto colon = csv_arg.find(':'); colon != std::string::npos && colon > 1) {
            sheet = csv_arg.substr(0, colon);
            path = csv_arg.substr(colon + 1);
        }
        auto rep = aegis::security::import_csv_file_safe(wb, sheet, path);
        if (!rep.ok) {
            std::cerr << "[AegisMCP] CSV load error: " << rep.error << "\n";
            return 1;
        }
    }

    aegis::security::SecurityGatekeeper gk(wb, keystore, wasm);
    aegis::mcp::McpServer server(gk, token);

    gk.set_auto_apply(auto_apply);
    if (!aegis_file.empty()) // applied changes and staged drafts are both written to the file
        server.set_persist_callback([&](std::string& error) {
            std::lock_guard<std::recursive_mutex> lock(gk.mutex());
            if (file_is_xlsx) {
                aegis::io::XlsxExportOptions opts;
                opts.include_decrypted = false;
                opts.macro_enabled = lower_file.ends_with(".xlsm");
                auto rep = aegis::io::export_xlsx_file(wb, aegis_file, opts);
                if (!rep.ok) { error = rep.error; return false; }
                return true;
            }
            return aegis::mcp::save_aegis_file(wb, keystore, aegis_file, error, &file_version, &wasm);
        });
    if (use_stdio) {
        server.run_stdio(std::cin, std::cout);
        return 0;
    }

    std::signal(SIGINT, handle_sigint);
    aegis::mcp::NamedPipeMcpServer pipe_server(server);
    std::string err;
    if (!pipe_server.start(pipe_name, err)) {
        std::cerr << "[AegisMCP] Failed to start Named Pipe server: " << err << "\n";
        return 1;
    }
    std::cerr << "[AegisMCP] Listening on " << pipe_server.full_pipe_path()
              << " (Protected DACL: " << pipe_server.applied_sddl() << ")\n";
    while (!g_stop_requested.load()) {
        std::this_thread::sleep_for(std::chrono::milliseconds(100));
    }
    pipe_server.stop();
    return 0;
}
