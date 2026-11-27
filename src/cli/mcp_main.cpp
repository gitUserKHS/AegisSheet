#include "core/workbook.hpp"
#include "mcp/aegis_file.hpp"
#include "mcp/mcp_server.hpp"
#include "security/crypto.hpp"
#include "security/gatekeeper.hpp"
#include "security/safe_io.hpp"
#include "security/wasm_sandbox.hpp"

#include <atomic>
#include <csignal>
#include <iostream>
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
    bool load_demo = true;
    std::string csv_arg;
    std::string aegis_file;

    aegis::security::CapabilityToken token;
    token.session_id = "mcp-agent-1";
    token.max_cells_per_tx = 100;

    for (int i = 1; i < argc; ++i) {
        std::string arg = argv[i];
        if (arg == "--stdio") {
            use_stdio = true;
        } else if (arg == "--pipe" && i + 1 < argc) {
            pipe_name = argv[++i];
            use_stdio = false;
        } else if (arg == "--file" && i + 1 < argc) {
            aegis_file = argv[++i];
            load_demo = false;
        } else if (arg == "--demo") {
            load_demo = true;
        } else if (arg == "--empty") {
            load_demo = false;
        } else if (arg == "--csv" && i + 1 < argc) {
            csv_arg = argv[++i];
            load_demo = false;
        } else if (arg == "--read-only") {
            token.read_only = true;
        } else if (arg == "--max-cells" && i + 1 < argc) {
            token.max_cells_per_tx = static_cast<uint32_t>(std::stoul(argv[++i]));
        } else if (arg == "--allow-wasm") {
            token.allow_wasm = true;
        } else if (arg == "--session" && i + 1 < argc) {
            token.session_id = argv[++i];
        } else if (arg == "--sheets" && i + 1 < argc) {
            std::string list = argv[++i];
            std::stringstream ss(list);
            std::string item;
            while (std::getline(ss, item, ',')) {
                if (!item.empty()) token.allowed_sheets.push_back(item);
            }
        }
    }

    aegis::Workbook wb = load_demo ? aegis::create_demo_workbook() : aegis::create_blank_workbook();
    aegis::security::CryptoKeyStore keystore;
    aegis::security::WasmSandbox wasm;

    // Register built-in sandboxed finance WASM module
    std::string wasm_err;
    wasm.register_module("finance", aegis::security::WasmModuleBuilder::build_tax_calculator(), wasm_err);

    if (!aegis_file.empty()) {
        std::string ferr;
        if (!aegis::mcp::load_aegis_file(wb, keystore, aegis_file, ferr)) {
            std::cerr << "[AegisMCP] Failed to load .aegis file: " << ferr << "\n";
            return 1;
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
