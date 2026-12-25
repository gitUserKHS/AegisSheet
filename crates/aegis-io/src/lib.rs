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
mod xlsx_filter;
mod xlsx_fx;
mod xlsx_style;
mod xlsx_table;
pub mod xml;
pub mod zip;

/// Marks what an older version saved over sheets whose titles are the names of their columns;
/// returns a note when pivot tables lack a record until they are refreshed.
fn adopt_column_titles(wb: &mut aegis_core::Workbook) -> Option<String> {
    let found = wb.adopt_column_titles();
    let which = match found.as_slice() {
        [] => return None,
        [one] => format!("피벗 테이블 '{one}'"),
        [one, ..] => format!("피벗 테이블 '{one}' 등 {}개", found.len()),
    };
    Some(format!("{which}에 첫 데이터 행이 빠져 있습니다. 데이터 > 피벗 테이블 모두 새로 고침을 누르면 들어갑니다"))
}
