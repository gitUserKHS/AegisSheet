//! Local transports for the MCP server, one JSON-RPC message per line:
//!
//! * Windows: the named pipe `\\.\pipe\<name>`, created once with `FIRST_PIPE_INSTANCE` (no
//!   moment where another process could squat the name), remote (SMB) clients rejected, and a
//!   protected DACL granting access to the current user's SID only.
//! * Unix: a socket `aegis_<name>.sock` in a private directory (`$XDG_RUNTIME_DIR`, or
//!   `/tmp/aegissheet-<uid>` created 0700 and checked for ownership), created 0600, with the
//!   peer's user id checked on every connection.
//!
//! The OS calls are declared by hand (no external crates).

use crate::server::{McpServer, MAX_REQUEST_BYTES};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Socket / pipe names: letters, digits, `_` and `-`, at most 64.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// Splits complete lines off `acc` and answers each; returns false when a write failed.
fn answer_lines(acc: &mut Vec<u8>, server: &McpServer, mut write: impl FnMut(&[u8]) -> bool) -> bool {
    while let Some(nl) = acc.iter().position(|b| *b == b'\n') {
        let line: Vec<u8> = acc.drain(..=nl).collect();
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            continue;
        }
        let mut reply = server.process(text);
        if reply.is_empty() {
            continue;
        }
        reply.push('\n');
        if !write(reply.as_bytes()) {
            return false;
        }
    }
    true
}

/// A running local server; `stop` ends it.
pub struct LocalServer {
    name: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    /// the access rule applied (Windows SDDL or the Unix socket mode)
    pub access: String,
    pub path: String,
}

impl LocalServer {
    pub fn stop(&mut self) {
        if self.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        // wake a blocked accept with a throwaway connection
        let woke = imp::wake(&self.name);
        if let Some(w) = self.worker.take() {
            if woke {
                let _ = w.join();
            }
        }
        imp::cleanup(&self.path);
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn start(name: &str, server: Arc<McpServer>) -> Result<LocalServer, String> {
    if !valid_name(name) {
        return Err("Pipe and socket names use letters, digits, '_' and '-' (at most 64)".into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (worker, path, access) = imp::start(name, server, stop.clone())?;
    Ok(LocalServer { name: name.to_string(), stop, worker: Some(worker), access, path })
}

/// Sends one message and returns the reply line. `expected_pid` (when non-zero) must be the
/// server's process id.
pub fn roundtrip(name: &str, line: &str, expected_pid: u32) -> Result<String, String> {
    if !valid_name(name) {
        return Err("Invalid pipe or socket name".into());
    }
    let mut msg = line.to_string();
    if !msg.ends_with('\n') {
        msg.push('\n');
    }
    imp::roundtrip(name, msg.as_bytes(), expected_pid)
}

/// The full path a name is served at.
pub fn path_for(name: &str) -> String {
    imp::path_for(name)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;

    type Handle = *mut c_void;
    const INVALID: Handle = -1isize as Handle;

    #[repr(C)]
    struct SecurityAttributes {
        len: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, max: u32, out_buf: u32, in_buf: u32, timeout: u32, sa: *const SecurityAttributes)
            -> Handle;
        fn ConnectNamedPipe(h: Handle, ov: *mut c_void) -> i32;
        fn DisconnectNamedPipe(h: Handle) -> i32;
        fn ReadFile(h: Handle, buf: *mut u8, n: u32, read: *mut u32, ov: *mut c_void) -> i32;
        fn WriteFile(h: Handle, buf: *const u8, n: u32, written: *mut u32, ov: *mut c_void) -> i32;
        fn FlushFileBuffers(h: Handle) -> i32;
        fn CloseHandle(h: Handle) -> i32;
        fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *const c_void, disposition: u32, flags: u32, template: Handle) -> Handle;
        fn GetNamedPipeServerProcessId(h: Handle, pid: *mut u32) -> i32;
        fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
        fn GetLastError() -> u32;
        fn GetCurrentProcess() -> Handle;
        fn LocalFree(p: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
        fn GetTokenInformation(token: Handle, class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, out: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl: *const u16, revision: u32, sd: *mut *mut c_void, size: *mut u32) -> i32;
    }

    const PIPE_ACCESS_DUPLEX: u32 = 3;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 8;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const ERROR_PIPE_BUSY: u32 = 231;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const TOKEN_QUERY: u32 = 8;
    const TOKEN_USER: u32 = 1;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn path_for(name: &str) -> String {
        format!(r"\\.\pipe\{name}")
    }

    /// `D:P(A;;GA;;;<current user SID>)`: a protected DACL for this user only.
    fn current_user_sddl() -> Result<String, String> {
        unsafe {
            let mut token: Handle = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err("OpenProcessToken failed".into());
            }
            let mut need = 0u32;
            GetTokenInformation(token, TOKEN_USER, std::ptr::null_mut(), 0, &mut need);
            // pointer-aligned buffer: TOKEN_USER starts with a SID pointer
            let mut buf = vec![0usize; (need as usize).div_ceil(std::mem::size_of::<usize>()).max(1)];
            let ok = GetTokenInformation(token, TOKEN_USER, buf.as_mut_ptr().cast(), need, &mut need);
            CloseHandle(token);
            if ok == 0 {
                return Err("GetTokenInformation(TokenUser) failed".into());
            }
            let sid = buf[0] as *mut c_void;
            let mut text: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(sid, &mut text) == 0 {
                return Err("ConvertSidToStringSidW failed".into());
            }
            let mut n = 0;
            while *text.add(n) != 0 {
                n += 1;
            }
            let sid_text = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            LocalFree(text.cast());
            Ok(format!("D:P(A;;GA;;;{sid_text})"))
        }
    }

    struct SendHandle(Handle);
    unsafe impl Send for SendHandle {}

    pub fn start(name: &str, server: Arc<McpServer>, stop: Arc<AtomicBool>) -> Result<(JoinHandle<()>, String, String), String> {
        let sddl = current_user_sddl()?;
        let path = path_for(name);
        let mut sd: *mut c_void = std::ptr::null_mut();
        let pipe = unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(&sddl).as_ptr(), 1, &mut sd, std::ptr::null_mut()) == 0 {
                return Err("Could not create pipe security descriptor".into());
            }
            let sa = SecurityAttributes { len: std::mem::size_of::<SecurityAttributes>() as u32, descriptor: sd, inherit: 0 };
            let h =
                CreateNamedPipeW(wide(&path).as_ptr(), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_REJECT_REMOTE_CLIENTS, 1, 65536, 65536, 0, &sa);
            LocalFree(sd);
            h
        };
        if pipe == INVALID {
            return Err("Cannot open the pipe. Another session may already be using this name.".into());
        }
        let h = SendHandle(pipe);
        let worker = std::thread::spawn(move || {
            let h = h;
            let pipe = h.0;
            while !stop.load(Ordering::SeqCst) {
                let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED };
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if connected {
                    let mut acc = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let mut n = 0u32;
                        let ok = unsafe { ReadFile(pipe, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) };
                        if ok == 0 || n == 0 {
                            break;
                        }
                        acc.extend_from_slice(&buf[..n as usize]);
                        if acc.len() > MAX_REQUEST_BYTES {
                            break;
                        }
                        let alive = answer_lines(&mut acc, &server, |out| {
                            let mut written = 0u32;
                            unsafe { WriteFile(pipe, out.as_ptr(), out.len() as u32, &mut written, std::ptr::null_mut()) != 0 }
                        });
                        if !alive || stop.load(Ordering::SeqCst) {
                            break;
                        }
                    }
                    unsafe { FlushFileBuffers(pipe) };
                }
                unsafe { DisconnectNamedPipe(pipe) };
            }
            unsafe { CloseHandle(pipe) };
        });
        Ok((worker, path, sddl))
    }

    fn connect(name: &str) -> Option<Handle> {
        let path = wide(&path_for(name));
        for _ in 0..20 {
            let h = unsafe { CreateFileW(path.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
            if h != INVALID {
                return Some(h);
            }
            if unsafe { GetLastError() } == ERROR_PIPE_BUSY {
                unsafe { WaitNamedPipeW(path.as_ptr(), 100) };
            } else {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
        None
    }

    pub fn wake(name: &str) -> bool {
        match connect(name) {
            Some(h) => {
                unsafe { CloseHandle(h) };
                true
            }
            None => false,
        }
    }

    pub fn cleanup(_path: &str) {}

    pub fn roundtrip(name: &str, msg: &[u8], expected_pid: u32) -> Result<String, String> {
        let h = connect(name).ok_or_else(|| format!("Failed to connect to named pipe: {name}"))?;
        let close = |e: String| {
            unsafe { CloseHandle(h) };
            Err(e)
        };
        if expected_pid != 0 {
            let mut pid = 0u32;
            if unsafe { GetNamedPipeServerProcessId(h, &mut pid) } == 0 || pid != expected_pid {
                return close("The copied connection belongs to a different application session".into());
            }
        }
        let mut written = 0u32;
        if unsafe { WriteFile(h, msg.as_ptr(), msg.len() as u32, &mut written, std::ptr::null_mut()) } == 0 {
            return close("WriteFile to named pipe failed".into());
        }
        let mut acc = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut n = 0u32;
            if unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) } == 0 || n == 0 {
                break;
            }
            acc.extend_from_slice(&buf[..n as usize]);
            if let Some(nl) = acc.iter().position(|b| *b == b'\n') {
                acc.truncate(nl);
                unsafe { CloseHandle(h) };
                return Ok(String::from_utf8_lossy(&acc).into_owned());
            }
            if acc.len() > 64 * 1024 * 1024 {
                break;
            }
        }
        close("Empty response from named pipe".into())
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Duration;

    #[cfg(target_os = "linux")]
    type ModeT = u32;
    #[cfg(not(target_os = "linux"))]
    type ModeT = u16;

    extern "C" {
        fn getuid() -> u32;
        fn umask(mask: ModeT) -> ModeT;
        #[cfg(target_os = "linux")]
        fn getsockopt(fd: i32, level: i32, name: i32, val: *mut std::ffi::c_void, len: *mut u32) -> i32;
        #[cfg(not(target_os = "linux"))]
        fn getpeereid(fd: i32, uid: *mut u32, gid: *mut u32) -> i32;
    }

    fn private_dir() -> Result<String, String> {
        let uid = unsafe { getuid() };
        let dir = match std::env::var("XDG_RUNTIME_DIR") {
            Ok(d) if !d.is_empty() => d,
            _ => {
                let d = format!("/tmp/aegissheet-{uid}");
                if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(&d) {
                    if e.kind() != std::io::ErrorKind::AlreadyExists {
                        return Err(format!("Cannot create {d}: {e}"));
                    }
                }
                d
            }
        };
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0 => Ok(dir),
            _ => Err(format!("Socket directory {dir} is not a private directory of this user")),
        }
    }

    pub fn path_for(name: &str) -> String {
        private_dir().map(|d| format!("{d}/aegis_{name}.sock")).unwrap_or_default()
    }

    /// The peer's (same user?, pid when the OS reports it).
    fn peer(stream: &UnixStream) -> (bool, u32) {
        let fd = stream.as_raw_fd();
        let me = unsafe { getuid() };
        #[cfg(target_os = "linux")]
        {
            #[repr(C)]
            struct Ucred {
                pid: i32,
                uid: u32,
                gid: u32,
            }
            let mut c = Ucred { pid: 0, uid: u32::MAX, gid: 0 };
            let mut len = std::mem::size_of::<Ucred>() as u32;
            // SOL_SOCKET = 1, SO_PEERCRED = 17
            let ok = unsafe { getsockopt(fd, 1, 17, (&mut c as *mut Ucred).cast(), &mut len) } == 0;
            (ok && c.uid == me, c.pid.max(0) as u32)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let (mut uid, mut gid) = (u32::MAX, 0u32);
            let ok = unsafe { getpeereid(fd, &mut uid, &mut gid) } == 0;
            (ok && uid == me, 0)
        }
    }

    pub fn start(name: &str, server: Arc<McpServer>, stop: Arc<AtomicBool>) -> Result<(JoinHandle<()>, String, String), String> {
        let dir = private_dir()?;
        let path = format!("{dir}/aegis_{name}.sock");
        if UnixStream::connect(&path).is_ok() {
            return Err(format!("Another session is already serving '{name}'"));
        }
        if let Ok(m) = std::fs::symlink_metadata(&path) {
            if !m.file_type().is_socket() || m.uid() != unsafe { getuid() } {
                return Err(format!("A file that is not this user's socket blocks the name: {path}"));
            }
            let _ = std::fs::remove_file(&path);
        }
        // the socket is created 0600 from the start
        let old = unsafe { umask(0o077) };
        let bound = UnixListener::bind(&path);
        unsafe { umask(old) };
        let listener = bound.map_err(|e| format!("Cannot listen on {path}: {e}"))?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        let access = format!("unix-socket mode=0600 uid={} (peer uid checked)", unsafe { getuid() });
        let worker = std::thread::spawn(move || {
            for conn in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut conn) = conn else { continue };
                if !peer(&conn).0 {
                    continue; // another account: refused without a reply
                }
                let _ = conn.set_read_timeout(Some(Duration::from_millis(500)));
                let mut acc = Vec::new();
                let mut buf = [0u8; 4096];
                while !stop.load(Ordering::SeqCst) {
                    match conn.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            acc.extend_from_slice(&buf[..n]);
                            if acc.len() > MAX_REQUEST_BYTES {
                                break;
                            }
                            let mut w = conn.try_clone().ok();
                            let alive = answer_lines(&mut acc, &server, |out| w.as_mut().is_some_and(|w| w.write_all(out).is_ok()));
                            if !alive {
                                break;
                            }
                        }
                        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
                        Err(_) => break,
                    }
                }
            }
        });
        Ok((worker, path, access))
    }

    pub fn wake(name: &str) -> bool {
        UnixStream::connect(path_for(name)).is_ok()
    }

    pub fn cleanup(path: &str) {
        if !path.is_empty() {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn roundtrip(name: &str, msg: &[u8], expected_pid: u32) -> Result<String, String> {
        let path = path_for(name);
        if path.is_empty() {
            return Err("No private socket directory for this user".into());
        }
        let mut stream = None;
        for _ in 0..20 {
            if let Ok(s) = UnixStream::connect(&path) {
                stream = Some(s);
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let mut s = stream.ok_or_else(|| format!("Failed to connect to local socket: {path}"))?;
        let (same, pid) = peer(&s);
        if !same || (expected_pid != 0 && pid != 0 && pid != expected_pid) {
            return Err("The socket belongs to a different user or application session".into());
        }
        s.write_all(msg).map_err(|_| "Writing to the local socket failed".to_string())?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
        let mut acc = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n) = s.read(&mut buf) {
            if n == 0 {
                break;
            }
            acc.extend_from_slice(&buf[..n]);
            if let Some(nl) = acc.iter().position(|b| *b == b'\n') {
                acc.truncate(nl);
                return Ok(String::from_utf8_lossy(&acc).into_owned());
            }
            if acc.len() > 64 * 1024 * 1024 {
                break;
            }
        }
        Err("Empty response from local socket".into())
    }
}

/// `--connect-live`: relays stdio to the pipe of a running AegisSheet window
/// (`AegisSheet_Live_<pid>`, or `AegisSheet_Live` without a pid).
pub fn run_live_stdio(input: impl std::io::BufRead, output: impl std::io::Write, expected_pid: u32) -> std::io::Result<()> {
    use aegis_core::json::Json;
    let pipe = if expected_pid != 0 { format!("AegisSheet_Live_{expected_pid}") } else { "AegisSheet_Live".to_string() };
    crate::server::serve_stdio(input, output, |req| {
        let parsed = Json::parse(req).ok();
        // notifications get no reply
        if parsed.as_ref().is_some_and(|p| p.as_obj().is_some() && p.get("id").is_none()) {
            return String::new();
        }
        match roundtrip(&pipe, req, expected_pid) {
            Ok(r) => r,
            Err(e) => {
                let id = parsed.as_ref().and_then(|p| p.get("id")).cloned().unwrap_or(Json::Null);
                crate::gatekeeper::obj(vec![
                    ("jsonrpc", Json::str("2.0")),
                    ("id", id),
                    (
                        "error",
                        crate::gatekeeper::obj(vec![
                            ("code", Json::Int(-32000)),
                            ("message", Json::str(format!("Start the MCP pipe in the open AegisSheet window. {e}"))),
                        ]),
                    ),
                ])
                .dump()
            }
        }
    })
}
