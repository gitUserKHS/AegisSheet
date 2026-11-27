#pragma once
#include <future>

#include "mcp/json.hpp"
#include "security/gatekeeper.hpp"

#include <atomic>
#include <functional>
#include <istream>
#include <ostream>
#include <string>
#include <string_view>
#include <thread>

namespace aegis::mcp {

class McpServer {
public:
    McpServer(security::SecurityGatekeeper& gatekeeper, security::CapabilityToken token);

    void set_token(security::CapabilityToken tok) { token_ = std::move(tok); }
    [[nodiscard]] const security::CapabilityToken& token() const noexcept { return token_; }

    void set_persist_callback(std::function<bool(std::string&)> cb) { persist_ = std::move(cb); }
    void set_on_change_callback(std::function<void(bool)> cb) { on_change_cb_ = std::move(cb); }

    [[nodiscard]] JsonValue handle_request(const JsonValue& req);
    [[nodiscard]] std::string process_json_message(std::string_view json_text);

    // Supports both newline-delimited JSON-RPC and Content-Length framed MCP stdio
    void run_stdio(std::istream& in, std::ostream& out);

private:
    security::SecurityGatekeeper& gk_;
    security::CapabilityToken token_;
    std::function<void(bool)> on_change_cb_;
    std::function<bool(std::string&)> persist_;

    [[nodiscard]] JsonValue build_tools_list() const;
    [[nodiscard]] JsonValue call_tool(const std::string& name, const JsonValue& args);
};

// ============================================================================
// Hardened Windows Named Pipe Server with Current-User-Only Protected DACL
// Pipe path: \\.\pipe\<name>
// ============================================================================
class NamedPipeMcpServer {
public:
    explicit NamedPipeMcpServer(McpServer& server);
    ~NamedPipeMcpServer();

    NamedPipeMcpServer(const NamedPipeMcpServer&) = delete;
    NamedPipeMcpServer& operator=(const NamedPipeMcpServer&) = delete;

    bool start(const std::string& pipe_name, std::string& out_error);
    void stop();

    [[nodiscard]] bool is_running() const noexcept { return running_.load(); }
    [[nodiscard]] std::string full_pipe_path() const;
    [[nodiscard]] const std::string& applied_sddl() const noexcept { return sddl_; }

private:
    McpServer& server_;
    std::string pipe_name_;
    std::string sddl_;
    std::atomic<bool> running_{false};
    void* stop_event_ = nullptr; // HANDLE
    std::thread worker_;

    void serve_loop(std::promise<std::string> ready);
};

void run_live_stdio(std::istream& in, std::ostream& out, uint32_t expected_pid = 0);

// Client helper for testing and verification over \\.\pipe\<name>
bool named_pipe_roundtrip(
    const std::string& pipe_name,
    std::string_view json_line,
    std::string& out_response,
    std::string& out_error, uint32_t expected_pid = 0);

// Inspects the live kernel DACL SDDL of \\.\pipe\<name>
bool inspect_pipe_sddl(const std::string& pipe_name, std::string& out_sddl, std::string& out_error);

} // namespace aegis::mcp
