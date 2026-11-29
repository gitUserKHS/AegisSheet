#include "mcp/mcp_server.hpp"

// Local MCP transport on POSIX: a Unix domain socket in a directory only the user can enter
// ($XDG_RUNTIME_DIR, or /tmp/aegissheet-<uid> created with mode 0700 and checked for ownership).
// The socket itself is 0600 and every connection is checked for the peer's user id, so another
// account cannot talk to the workbook. One JSON-RPC message per line, as on the Windows pipe.

#include <cctype>
#include <cerrno>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/un.h>
#include <unistd.h>

namespace aegis::mcp {

namespace {
struct PosixPipeState {
    int listen_fd = -1;
    int wake[2] = {-1, -1}; // stop() writes here to end poll()
    std::string path;
};

bool valid_pipe_name(const std::string& name) {
    if (name.empty() || name.size() > 64) return false;
    for (unsigned char c : name)
        if (!(std::isalnum(c) || c == '_' || c == '-')) return false;
    return true;
}

// A private directory for the socket: refuse anything another user could have prepared
bool private_dir(std::string& out_dir, std::string& out_error) {
    const char* xdg = std::getenv("XDG_RUNTIME_DIR");
    std::string dir = (xdg && *xdg) ? std::string(xdg) : "/tmp/aegissheet-" + std::to_string(::getuid());
    if (!(xdg && *xdg)) {
        if (::mkdir(dir.c_str(), 0700) != 0 && errno != EEXIST) {
            out_error = "Cannot create " + dir + ": " + std::strerror(errno);
            return false;
        }
    }
    struct stat st{};
    if (::lstat(dir.c_str(), &st) != 0 || !S_ISDIR(st.st_mode) || st.st_uid != ::getuid() || (st.st_mode & 077) != 0) {
        out_error = "Socket directory " + dir + " is not a private directory of this user";
        return false;
    }
    out_dir = std::move(dir);
    return true;
}

std::string socket_path_for(const std::string& name) {
    std::string dir, err;
    if (!private_dir(dir, err)) return {};
    return dir + "/aegis_" + name + ".sock";
}

bool peer_is_same_user(int fd, uint32_t* out_pid = nullptr) {
#if defined(__linux__)
    struct ucred cred{};
    socklen_t len = sizeof(cred);
    if (::getsockopt(fd, SOL_SOCKET, SO_PEERCRED, &cred, &len) != 0) return false;
    if (out_pid) *out_pid = static_cast<uint32_t>(cred.pid);
    return cred.uid == ::getuid();
#else
    uid_t uid = 0;
    gid_t gid = 0;
    if (::getpeereid(fd, &uid, &gid) != 0) return false;
    if (out_pid) *out_pid = 0; // not reported on BSD/macOS
    return uid == ::getuid();
#endif
}

bool write_all(int fd, const std::string& data) {
    size_t off = 0;
    while (off < data.size()) {
        const ssize_t n = ::send(fd, data.data() + off, data.size() - off, MSG_NOSIGNAL);
        if (n < 0) {
            if (errno == EINTR) continue;
            return false;
        }
        off += static_cast<size_t>(n);
    }
    return true;
}
} // namespace

NamedPipeMcpServer::NamedPipeMcpServer(McpServer& server) : server_(server) {}

NamedPipeMcpServer::~NamedPipeMcpServer() {
    stop();
}

std::string NamedPipeMcpServer::full_pipe_path() const {
    return socket_path_for(pipe_name_);
}

bool NamedPipeMcpServer::start(const std::string& pipe_name, std::string& out_error) {
    if (running_.load()) {
        out_error = "Local socket server already running";
        return false;
    }
    if (!valid_pipe_name(pipe_name)) {
        out_error = "Socket names use letters, digits, '_' and '-' (at most 64)";
        return false;
    }
    std::string dir;
    if (!private_dir(dir, out_error)) return false;
    pipe_name_ = pipe_name;
    auto* st = new PosixPipeState;
    st->path = dir + "/aegis_" + pipe_name + ".sock";
    sockaddr_un addr{};
    addr.sun_family = AF_UNIX;
    if (st->path.size() >= sizeof(addr.sun_path)) {
        out_error = "Socket path too long: " + st->path;
        delete st;
        return false;
    }
    std::memcpy(addr.sun_path, st->path.c_str(), st->path.size() + 1);

    // A socket file left by a crashed server is removed; a live one means the name is taken
    {
        const int probe = ::socket(AF_UNIX, SOCK_STREAM, 0);
        if (probe >= 0) {
            if (::connect(probe, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0) {
                ::close(probe);
                delete st;
                out_error = "Another session is already serving '" + pipe_name + "'";
                return false;
            }
            ::close(probe);
        }
        struct stat lst{};
        if (::lstat(st->path.c_str(), &lst) == 0) {
            if (!S_ISSOCK(lst.st_mode) || lst.st_uid != ::getuid()) {
                out_error = "A file that is not this user's socket blocks the name: " + st->path;
                delete st;
                return false;
            }
            ::unlink(st->path.c_str());
        }
    }
    st->listen_fd = ::socket(AF_UNIX, SOCK_STREAM, 0);
    if (st->listen_fd < 0) {
        out_error = std::string("socket() failed: ") + std::strerror(errno);
        delete st;
        return false;
    }
    ::fcntl(st->listen_fd, F_SETFD, FD_CLOEXEC);
    const mode_t old_mask = ::umask(077); // the socket is created 0600 from the start
    const int bound = ::bind(st->listen_fd, reinterpret_cast<sockaddr*>(&addr), sizeof(addr));
    ::umask(old_mask);
    if (bound != 0 || ::listen(st->listen_fd, 4) != 0 || ::pipe(st->wake) != 0) {
        out_error = std::string("Cannot listen on ") + st->path + ": " + std::strerror(errno);
        ::close(st->listen_fd);
        ::unlink(st->path.c_str());
        delete st;
        return false;
    }
    ::chmod(st->path.c_str(), 0600);
    sddl_ = "unix-socket mode=0600 uid=" + std::to_string(::getuid()) + " (peer uid checked)";
    stop_event_ = st;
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
    auto* st = static_cast<PosixPipeState*>(stop_event_);
    const bool was_running = running_.exchange(false);
    if (st && st->wake[1] >= 0 && was_running) {
        const char b = 1;
        (void)!::write(st->wake[1], &b, 1);
    }
    if (worker_.joinable()) worker_.join();
    if (st) {
        if (st->listen_fd >= 0) ::close(st->listen_fd);
        if (st->wake[0] >= 0) ::close(st->wake[0]);
        if (st->wake[1] >= 0) ::close(st->wake[1]);
        if (!st->path.empty()) ::unlink(st->path.c_str());
        delete st;
        stop_event_ = nullptr;
    }
}

void NamedPipeMcpServer::serve_loop(std::promise<std::string> ready) {
    auto* st = static_cast<PosixPipeState*>(stop_event_);
    ready.set_value({});
    constexpr size_t kMaxPendingRequestBytes = 8 * 1024 * 1024;
    while (running_.load()) {
        pollfd fds[2] = {{st->listen_fd, POLLIN, 0}, {st->wake[0], POLLIN, 0}};
        if (::poll(fds, 2, -1) < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (fds[1].revents || !running_.load()) break;
        if (!(fds[0].revents & POLLIN)) continue;
        const int conn = ::accept(st->listen_fd, nullptr, nullptr);
        if (conn < 0) continue;
        if (!peer_is_same_user(conn)) { // another account: refused without a reply
            ::close(conn);
            continue;
        }
        std::string acc;
        char buf[4096];
        bool open = true;
        while (open && running_.load()) {
            pollfd cf[2] = {{conn, POLLIN, 0}, {st->wake[0], POLLIN, 0}};
            if (::poll(cf, 2, -1) < 0) {
                if (errno == EINTR) continue;
                break;
            }
            if (cf[1].revents) break;
            const ssize_t n = ::recv(conn, buf, sizeof(buf), 0);
            if (n <= 0) break;
            acc.append(buf, static_cast<size_t>(n));
            if (acc.size() > kMaxPendingRequestBytes) break;
            size_t nl = std::string::npos;
            while ((nl = acc.find('\n')) != std::string::npos) {
                std::string line = acc.substr(0, nl);
                acc.erase(0, nl + 1);
                if (!line.empty() && line.back() == '\r') line.pop_back();
                if (line.empty()) continue;
                std::string resp = server_.process_json_message(line);
                if (resp.empty()) continue;
                resp.push_back('\n');
                if (!write_all(conn, resp)) {
                    open = false;
                    break;
                }
            }
        }
        ::close(conn);
    }
}

bool named_pipe_roundtrip(
    const std::string& pipe_name,
    std::string_view json_line,
    std::string& out_response,
    std::string& out_error,
    uint32_t expected_pid) {
    if (!valid_pipe_name(pipe_name)) {
        out_error = "Invalid socket name";
        return false;
    }
    const std::string path = socket_path_for(pipe_name);
    sockaddr_un addr{};
    addr.sun_family = AF_UNIX;
    if (path.empty() || path.size() >= sizeof(addr.sun_path)) {
        out_error = "No private socket directory for this user";
        return false;
    }
    std::memcpy(addr.sun_path, path.c_str(), path.size() + 1);
    int fd = -1;
    for (int attempt = 0; attempt < 20; ++attempt) {
        fd = ::socket(AF_UNIX, SOCK_STREAM, 0);
        if (fd >= 0 && ::connect(fd, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0) break;
        if (fd >= 0) ::close(fd);
        fd = -1;
        ::usleep(25'000);
    }
    if (fd < 0) {
        out_error = "Failed to connect to local socket: " + path;
        return false;
    }
    uint32_t server_pid = 0;
    if (!peer_is_same_user(fd, &server_pid) || (expected_pid && server_pid && server_pid != expected_pid)) {
        ::close(fd);
        out_error = "The socket belongs to a different user or application session";
        return false;
    }
    std::string msg(json_line);
    if (msg.empty() || msg.back() != '\n') msg.push_back('\n');
    if (!write_all(fd, msg)) {
        ::close(fd);
        out_error = "Writing to the local socket failed";
        return false;
    }
    std::string acc;
    char buf[4096];
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(60);
    while (std::chrono::steady_clock::now() < deadline) {
        pollfd pf{fd, POLLIN, 0};
        if (::poll(&pf, 1, 1000) <= 0) continue;
        const ssize_t n = ::recv(fd, buf, sizeof(buf), 0);
        if (n <= 0) break;
        acc.append(buf, static_cast<size_t>(n));
        if (auto nl = acc.find('\n'); nl != std::string::npos) {
            out_response = acc.substr(0, nl);
            break;
        }
        if (acc.size() > 64 * 1024 * 1024) break;
    }
    ::close(fd);
    if (out_response.empty()) {
        out_error = "Empty response from local socket";
        return false;
    }
    return true;
}

bool inspect_pipe_sddl(const std::string& pipe_name, std::string& out_sddl, std::string& out_error) {
    const std::string path = socket_path_for(pipe_name);
    struct stat st{};
    if (path.empty() || ::lstat(path.c_str(), &st) != 0) {
        out_error = "Socket not found: " + path;
        return false;
    }
    char mode[8];
    std::snprintf(mode, sizeof(mode), "%04o", static_cast<unsigned>(st.st_mode & 07777));
    out_sddl = std::string("unix-socket mode=") + mode + " uid=" + std::to_string(st.st_uid);
    return true;
}

} // namespace aegis::mcp
