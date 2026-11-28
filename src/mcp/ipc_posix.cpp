#include "mcp/mcp_server.hpp"

namespace aegis::mcp {

NamedPipeMcpServer::NamedPipeMcpServer(McpServer& server) : server_(server) {}

NamedPipeMcpServer::~NamedPipeMcpServer() {
    stop();
}

std::string NamedPipeMcpServer::full_pipe_path() const {
    return "/tmp/aegis_" + pipe_name_ + ".sock";
}

bool NamedPipeMcpServer::start(const std::string& /*pipe_name*/, std::string& out_error) {
    out_error = "Local IPC socket server is not yet enabled on POSIX (use --stdio)";
    return false;
}

void NamedPipeMcpServer::stop() {
    running_.store(false);
}

void NamedPipeMcpServer::serve_loop(std::promise<std::string> ready) {
    ready.set_value("Local IPC socket server is not yet enabled on POSIX");
}

bool named_pipe_roundtrip(
    const std::string& /*pipe_name*/,
    std::string_view /*json_line*/,
    std::string& /*out_response*/,
    std::string& out_error,
    uint32_t /*expected_pid*/) {
    out_error = "Named pipe IPC is Windows-only; use stdio transport on POSIX";
    return false;
}

bool inspect_pipe_sddl(const std::string& /*pipe_name*/, std::string& /*out_sddl*/, std::string& out_error) {
    out_error = "Named pipe DACL inspection is Windows-only";
    return false;
}

} // namespace aegis::mcp
