//! Excel-compatible formulas: lexer/parser, operators, evaluator, the core function library
//! and the extensible [`registry::FunctionProvider`] registry for optional packages.

pub mod eval;
pub mod functions;
pub(crate) mod functions_db;
mod functions_eng;
mod functions_finance;
mod functions_more;
pub mod guide;
pub mod legacy;
pub mod math;
pub mod numfmt;
pub mod ops;
pub mod parser;
pub mod registry;
pub mod rewrite;
pub mod signatures;

pub use eval::{Evaluator, Host};
pub use parser::{parse_formula, Expr, ParseError};
pub use registry::{clear_message, default_registry, last_message, register_default_provider, set_message, FunctionInfo, FunctionProvider, FunctionRegistry};
