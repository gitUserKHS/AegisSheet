//! AegisSheet file IO: the .aegis workbook file (v2 JSON / v3 ZIP), Excel .xlsx, CSV, JSONL
//! and the audit trail export. JSON, DEFLATE, ZIP and XML are implemented here on the Rust
//! standard library alone.

pub mod aegis;
pub mod audit;
pub mod csv;
pub mod deflate;
pub mod history_json;
pub use aegis_core::json;
pub mod jsonl;
pub mod xlsx;
mod xlsx_extra;
mod xlsx_style;
pub mod xml;
pub mod zip;
