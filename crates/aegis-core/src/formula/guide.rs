//! Help for people and AI agents meeting the function library for the first time: reads all
//! registered providers (`core`, `stem`, `econ`, `db`, `bi`, WASM and external process packages)
//! from a [`FunctionRegistry`], plus `preview` and `shape` for showing results as small grids.

use super::registry::{default_registry, FunctionInfo, FunctionRegistry};
use crate::value::Value;

/// Everything known about one function from the registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionDoc {
    pub name: String,
    /// Owning package ID (`"core"`, `"stem"`, `"econ"`, `"db"`, `"bi"`, `"wasm:..."`, `"proc:..."`).
    pub package: String,
    /// `"spreadsheet"` for core Excel functions, otherwise the package ID (e.g. `"stem"`, `"econ"`).
    pub kind: String,
    pub category: String,
    /// `NAME(arguments)` with optional arguments in brackets.
    pub signature: String,
    pub summary: String,
    pub example: Option<String>,
    pub returns: Option<String>,
    pub pure: bool,
}

impl From<&FunctionInfo> for FunctionDoc {
    fn from(info: &FunctionInfo) -> FunctionDoc {
        let kind = if info.package == "core" { "spreadsheet".to_string() } else { info.package.to_string() };
        FunctionDoc {
            name: info.name.to_string(),
            package: info.package.to_string(),
            kind,
            category: info.category.to_string(),
            signature: info.signature(),
            summary: info.summary.to_string(),
            example: info.example.as_ref().map(|s| s.to_string()),
            returns: info.returns.as_ref().map(|s| s.to_string()),
            pure: info.pure,
        }
    }
}

/// Signature, category, example and result shape of any function in `reg`; None for unknown names.
pub fn describe_in(reg: &FunctionRegistry, name: &str) -> Option<FunctionDoc> {
    reg.info(name).map(FunctionDoc::from)
}

/// Signature, category, example and result shape using the process-wide default registry.
pub fn describe(name: &str) -> Option<FunctionDoc> {
    describe_in(&default_registry(), name)
}

/// A value as rows of display text, at most `max_rows` x `max_cols` (a single value is 1 x 1).
pub fn preview(v: &Value, max_rows: usize, max_cols: usize) -> Vec<Vec<String>> {
    match v {
        Value::Array(a) => (0..a.rows.min(max_rows)).map(|r| a.row(r).iter().take(max_cols).map(Value::display).collect()).collect(),
        v => vec![vec![v.display()]],
    }
}

/// Rows x columns of a value (1 x 1 for a single value).
pub fn shape(v: &Value) -> (usize, usize) {
    match v {
        Value::Array(a) => (a.rows, a.cols),
        _ => (1, 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workbook;

    #[test]
    fn describe_core_function() {
        let reg = FunctionRegistry::core_only();
        let s = describe_in(&reg, "vlookup").unwrap();
        assert_eq!(s.kind, "spreadsheet");
        assert_eq!(s.package, "core");
        assert!(s.signature.starts_with("VLOOKUP(") && !s.signature.ends_with("(...)"));
        assert!(describe_in(&reg, "NOPE").is_none());
        let v = Workbook::with_registry(reg).evaluate("Sheet1", "=SEQUENCE(3,3)").unwrap();
        assert_eq!(shape(&v), (3, 3));
        assert_eq!(preview(&v, 2, 2), vec![vec!["1", "2"], vec!["4", "5"]]);
    }
}
