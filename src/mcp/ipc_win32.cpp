#include "mcp/mcp_server.hpp"

#include <windows.h>
#include <sddl.h>

#include <vector>

namespace aegis::mcp {

namespace {

std::wstring utf8_to_wide(std::string_view s) {
    if (s.empty()) return {};
    int len = MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), nullptr, 0);
    std::wstring w(static_cast<size_t>(len), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), w.data(), len);
    return w;
}

std::string wide_to_utf8(const wchar_t* w) {
    if (!w || !*w) return {};
    int len = WideCharToMultiByte(CP_UTF8, 0, w, -1, nullptr, 0, nullptr, nullptr);
    if (len <= 1) return {};
    std::string out(static_cast<size_t>(len - 1), '\0');
    WideCharToMultiByte(CP_UTF8, 0, w, -1, out.data(), len, nullptr, nullptr);
    return out;
}

bool build_current_user_only_sddl(std::wstring& out_sddl, std::string& out_error) {
    HANDLE token = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) {
        out_error = "OpenProcessToken failed";
        return false;
    }
    DWORD needed = 0;
    GetTokenInformation(token, TokenUser, nullptr, 0, &needed);
    std::vector<uint8_t> buf(needed);
    if (!GetTokenInformation(token, TokenUser, buf.data(), needed, &needed)) {
        CloseHandle(token);
        out_error = "GetTokenInformation(TokenUser) failed";
        return false;
    }
    CloseHandle(token);

    auto* tu = reinterpret_cast<TOKEN_USER*>(buf.data());
    LPWSTR sid_str = nullptr;
    if (!ConvertSidToStringSidW(tu->User.Sid, &sid_str)) {
        out_error = "ConvertSidToStringSidW failed";
        return false;
    }
    // Protected DACL: grant Generic All ONLY to the current user SID
    out_sddl = L"D:P(A;;GA;;;" + std::wstring(sid_str) + L")";
    LocalFree(sid_str);
    return true;
}

} // namespace

// ============================================================================
// NamedPipeMcpServer (Windows Named Pipe + Current-User-Only Protected DACL)
// ============================================================================
NamedPipeMcpServer::NamedPipeMcpServer(McpServer& server) : server_(server) {}

NamedPipeMcpServer::~NamedPipeMcpServer() {
    stop();
}

std::string NamedPipeMcpServer::full_pipe_path() const {
    return "\\\\.\\pipe\\" + pipe_name_;
}

bool NamedPipeMcpServer::start(const std::string& pipe_name, std::string& out_error) {
    if (running_.load()) {
        out_error = "Named pipe server already running";
        return false;
    }
    pipe_name_ = pipe_name;

    std::wstring sddl_w;
    if (!build_current_user_only_sddl(sddl_w, out_error)) {
        return false;
    }
    sddl_ = wide_to_utf8(sddl_w.c_str());

    HANDLE ev = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!ev) {
        out_error = "CreateEventW failed";
        return false;
    }
    stop_event_ = ev;
    running_.store(true);
    std::promise<std::string> ready;
    auto started = ready.get_future();
    worker_ = std::thread(&NamedPipeMcpServer::serve_loop, this, std::move(ready));
    out_error = started.get();
    if (!out_error.empty()) {
        stop();
        return false;
    }
    return true;
}

void NamedPipeMcpServer::stop() {
    running_.store(false);
    if (stop_event_) {
        SetEvent(static_cast<HANDLE>(stop_event_));
    }
    if (worker_.joinable()) {
        worker_.join();
    }
    if (stop_event_) {
        CloseHandle(static_cast<HANDLE>(stop_event_));
        stop_event_ = nullptr;
    }
}

void NamedPipeMcpServer::serve_loop(std::promise<std::string> ready) {
    std::wstring pipe_w = utf8_to_wide(full_pipe_path());
    std::wstring sddl_w = utf8_to_wide(sddl_);

    PSECURITY_DESCRIPTOR p_sd = nullptr;
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.c_str(), SDDL_REVISION_1, &p_sd, nullptr)) {
        ready.set_value("Could not create pipe security descriptor");
        running_.store(false);
        return;
    }

    SECURITY_ATTRIBUTES sa{};
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = p_sd;
    sa.bInheritHandle = FALSE;

    // One instance, created once with FIRST_PIPE_INSTANCE and reused for every client via
    // DisconnectNamedPipe: there is never a moment where the name is free for another process
    // to squat. Remote (SMB) clients are rejected outright.
    HANDLE h_pipe = CreateNamedPipeW(
        pipe_w.c_str(),
        PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
        1,
        65536,
        65536,
        0,
        &sa);
    if (h_pipe == INVALID_HANDLE_VALUE) {
        ready.set_value("Cannot open the pipe. Another session may already be using this name.");
        running_.store(false);
        LocalFree(p_sd);
        return;
    }
    ready.set_value({});
    constexpr size_t kMaxPendingRequestBytes = 8 * 1024 * 1024;

    while (running_.load()) {
        HANDLE conn_ev = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        OVERLAPPED ov{};
        ov.hEvent = conn_ev;

        BOOL connected = ConnectNamedPipe(h_pipe, &ov);
        if (!connected) {
            DWORD err = GetLastError();
            if (err == ERROR_IO_PENDING) {
                HANDLE waits[2] = {conn_ev, static_cast<HANDLE>(stop_event_)};
                DWORD wres = WaitForMultipleObjects(2, waits, FALSE, INFINITE);
                if (wres == WAIT_OBJECT_0 + 1 || !running_.load()) {
                    CancelIo(h_pipe);
                    CloseHandle(conn_ev);
                    break;
                }
                DWORD dummy = 0;
                connected = GetOverlappedResult(h_pipe, &ov, &dummy, FALSE);
            } else if (err == ERROR_PIPE_CONNECTED) {
                connected = TRUE;
            }
        }
        CloseHandle(conn_ev);

        if (connected && running_.load()) {
            std::string acc;
            char buf[4096]{};
            while (running_.load()) {
                HANDLE r_ev = CreateEventW(nullptr, TRUE, FALSE, nullptr);
                OVERLAPPED rov{};
                rov.hEvent = r_ev;
                DWORD nread = 0;
                BOOL ok = ReadFile(h_pipe, buf, sizeof(buf), &nread, &rov);
                if (!ok) {
                    DWORD rerr = GetLastError();
                    if (rerr == ERROR_IO_PENDING) {
                        HANDLE waits[2] = {r_ev, static_cast<HANDLE>(stop_event_)};
                        DWORD wres = WaitForMultipleObjects(2, waits, FALSE, INFINITE);
                        if (wres == WAIT_OBJECT_0 + 1 || !running_.load()) {
                            CancelIo(h_pipe);
                            CloseHandle(r_ev);
                            break;
                        }
                        ok = GetOverlappedResult(h_pipe, &rov, &nread, FALSE);
                    }
                }
                CloseHandle(r_ev);
                if (!ok || nread == 0) break;

                acc.append(buf, nread);
                if (acc.size() > kMaxPendingRequestBytes) break;
                size_t nl = std::string::npos;
                while ((nl = acc.find('\n')) != std::string::npos) {
                    std::string req_line = acc.substr(0, nl);
                    acc.erase(0, nl + 1);
                    if (!req_line.empty() && req_line.back() == '\r') req_line.pop_back();
                    if (req_line.empty()) continue;

                    std::string resp = server_.process_json_message(req_line);
                    if (!resp.empty()) {
                        resp.push_back('\n');
                        OVERLAPPED wov{};
                        HANDLE w_ev = CreateEventW(nullptr, TRUE, FALSE, nullptr);
                        wov.hEvent = w_ev;
                        DWORD written = 0;
                        BOOL wok = WriteFile(h_pipe, resp.data(), static_cast<DWORD>(resp.size()), &written, &wov);
                        if (!wok && GetLastError() == ERROR_IO_PENDING) {
                            GetOverlappedResult(h_pipe, &wov, &written, TRUE);
                        }
                        CloseHandle(w_ev);
                    }
                }
            }
            FlushFileBuffers(h_pipe);
        }
        DisconnectNamedPipe(h_pipe);
    }

    CloseHandle(h_pipe);
    LocalFree(p_sd);
}

bool named_pipe_roundtrip(
    const std::string& pipe_name,
    std::string_view json_line,
    std::string& out_response,
    std::string& out_error,
    uint32_t expected_pid) {
    std::wstring path_w = utf8_to_wide("\\\\.\\pipe\\" + pipe_name);
    HANDLE h = INVALID_HANDLE_VALUE;
    for (int attempt = 0; attempt < 20; ++attempt) {
        h = CreateFileW(path_w.c_str(), GENERIC_READ | GENERIC_WRITE, 0, nullptr, OPEN_EXISTING, 0, nullptr);
        if (h != INVALID_HANDLE_VALUE) break;
        if (GetLastError() == ERROR_PIPE_BUSY) {
            WaitNamedPipeW(path_w.c_str(), 100);
        } else {
            Sleep(25);
        }
    }
    if (h == INVALID_HANDLE_VALUE) {
        out_error = "Failed to connect to named pipe: " + pipe_name;
        return false;
    }

    ULONG actual_pid = 0;
    if (expected_pid && (!GetNamedPipeServerProcessId(h, &actual_pid) || actual_pid != expected_pid)) {
        CloseHandle(h);
        out_error = "The copied connection belongs to a different application session";
        return false;
    }
    std::string msg(json_line);
    if (msg.empty() || msg.back() != '\n') msg.push_back('\n');

    DWORD written = 0;
    if (!WriteFile(h, msg.data(), static_cast<DWORD>(msg.size()), &written, nullptr)) {
        CloseHandle(h);
        out_error = "WriteFile to named pipe failed";
        return false;
    }

    std::string acc;
    char buf[4096]{};
    while (true) {
        DWORD nread = 0;
        if (!ReadFile(h, buf, sizeof(buf), &nread, nullptr) || nread == 0) {
            break;
        }
        acc.append(buf, nread);
        if (auto nl = acc.find('\n'); nl != std::string::npos) {
            out_response = acc.substr(0, nl);
            break;
        }
    }
    CloseHandle(h);
    if (out_response.empty()) {
        out_error = "Empty response from named pipe";
        return false;
    }
    return true;
}

bool inspect_pipe_sddl(const std::string& pipe_name, std::string& out_sddl, std::string& out_error) {
    std::wstring path_w = utf8_to_wide("\\\\.\\pipe\\" + pipe_name);
    HANDLE h = CreateFileW(path_w.c_str(), READ_CONTROL, 0, nullptr, OPEN_EXISTING, 0, nullptr);
    if (h == INVALID_HANDLE_VALUE) {
        out_error = "CreateFileW(READ_CONTROL) failed on pipe";
        return false;
    }
    DWORD needed = 0;
    GetKernelObjectSecurity(h, DACL_SECURITY_INFORMATION, nullptr, 0, &needed);
    std::vector<uint8_t> sd_buf(needed);
    if (!GetKernelObjectSecurity(h, DACL_SECURITY_INFORMATION, sd_buf.data(), needed, &needed)) {
        CloseHandle(h);
        out_error = "GetKernelObjectSecurity failed";
        return false;
    }
    CloseHandle(h);

    LPWSTR sddl_w = nullptr;
    ULONG sddl_len = 0;
    if (!ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd_buf.data(), SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &sddl_w, &sddl_len)) {
        out_error = "ConvertSecurityDescriptorToStringSecurityDescriptorW failed";
        return false;
    }
    out_sddl = wide_to_utf8(sddl_w);
    LocalFree(sddl_w);
    return true;
}

} // namespace aegis::mcp
