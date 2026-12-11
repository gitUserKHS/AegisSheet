//! Shared JSON-RPC 2.0 stdio framing (newline-delimited and `Content-Length:` framed),
//! reused by both the MCP server (`aegis-mcp`) and external process packages (`aegis-packages`).

use std::io::{self, BufRead, Write};

/// Largest single JSON-RPC message accepted on stdio (8 MiB).
pub const MAX_RPC_BYTES: usize = 8 * 1024 * 1024;

/// Framing style detected or used for a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    Newline,
    ContentLength,
}

/// Reads one JSON-RPC message from `input`, returning `Ok(None)` on EOF.
pub fn read_message(input: &mut impl BufRead, max_bytes: usize) -> io::Result<Option<(String, Framing)>> {
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            continue;
        }
        if l.len() > 15 && l.as_bytes()[..15].eq_ignore_ascii_case(b"content-length:") {
            let Ok(n) = l[15..].trim().parse::<usize>() else { return Ok(None) };
            if n > max_bytes {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "JSON-RPC message exceeds size limit"));
            }
            loop {
                let mut h = String::new();
                if input.read_line(&mut h)? == 0 || h.trim_end_matches(['\r', '\n']).is_empty() {
                    break;
                }
            }
            let mut body = vec![0u8; n];
            input.read_exact(&mut body)?;
            return Ok(Some((String::from_utf8_lossy(&body).into_owned(), Framing::ContentLength)));
        }
        if l.len() > max_bytes {
            continue;
        }
        return Ok(Some((l.to_string(), Framing::Newline)));
    }
}

/// Writes one JSON-RPC message using the requested framing.
pub fn write_message(out: &mut impl Write, payload: &str, framing: Framing) -> io::Result<()> {
    match framing {
        Framing::ContentLength => write!(out, "Content-Length: {}\r\n\r\n{payload}", payload.len())?,
        Framing::Newline => writeln!(out, "{payload}")?,
    }
    out.flush()
}

/// Serves JSON-RPC requests over stdio until EOF, replying in the same framing each request used.
pub fn serve_stdio(mut input: impl BufRead, mut out: impl Write, process: impl Fn(&str) -> String) -> io::Result<()> {
    while let Some((msg, framing)) = read_message(&mut input, MAX_RPC_BYTES)? {
        let reply = process(&msg);
        if !reply.is_empty() {
            write_message(&mut out, &reply, framing)?;
        }
    }
    Ok(())
}
