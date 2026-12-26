//! AegisSheet core: exact Decimal128 numbers, SI/currency units, ISO dates, typed values, the
//! formula engine and the workbook with dependency-ordered recalculation.
//!
//! The crate uses only the Rust standard library.

// NaN-aware guards such as `!(x > 0.0)` are deliberate (they also reject NaN), published
// coefficients keep their full printed precision, and solver entry points mirror the
// mathematical signature (S, K, T, r, sigma, q, ...).
#![allow(clippy::neg_cmp_op_on_partial_ord, clippy::excessive_precision, clippy::too_many_arguments, clippy::type_complexity, clippy::manual_range_contains)]

pub mod autofill;
pub mod autofilter;
pub mod changes;
pub mod codepage;
pub mod contract;
pub mod data_table;
pub mod date;
pub mod decimal;
pub mod formula;
pub mod fx;
pub mod history;
pub mod icons;
pub mod iterate;
pub mod json;
pub mod keep;
pub mod lineage;
pub mod optimize;
pub mod outline;
pub mod packages;
pub mod page;
pub mod pivot;
pub mod present;
pub mod profile;
pub mod regex;
pub mod rpc;
pub mod samples;
pub mod sha256;
pub mod sql;
pub mod structure;
pub mod table;
pub mod tidy;
pub mod unit;
pub mod value;
pub mod wasm;
pub mod workbook;

pub use date::IsoDate;
pub use decimal::Decimal128;
pub use unit::Unit;
pub use value::{Array, CellCoord, ErrorCode, StrongType, Value};
pub use workbook::{ColumnSchema, DefinedName, EncryptedBlob, SecretResults, Sheet, Workbook, LOCKED_TEXT};
