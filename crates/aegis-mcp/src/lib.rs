//! AegisSheet MCP server for AI agents. Every agent call passes the [`gatekeeper`]: the
//! capability token decides what the agent may read and change, encrypted columns never leave
//! as plaintext, cell text that tries to instruct the agent is flagged, edits become drafts a
//! person reviews, and every call lands in a SHA-256 hash-chained audit log.

pub mod gatekeeper;
pub mod help;
pub mod server;
pub mod transport;

pub use gatekeeper::{CapabilityToken, CellPatch, Gatekeeper};
pub use server::McpServer;
