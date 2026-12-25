//! DB official package (`package = "db"`): registers `DB.*` relational helper functions into
//! `aegis-core`'s [`FunctionRegistry`] and exposes relational tables, PK/FK integrity checking,
//! saved queries, draft-branch writes, shared input forms and pivot/chart reports.

mod access_fn;
mod access_format;
mod common;
pub mod compat;
pub mod engine;
pub mod import;
pub mod query;
pub mod report;
pub mod schema;
mod secret;
pub mod sqlite_file;
pub mod write;

use aegis_core::formula::eval::{Evaluator, Rect, R};
use aegis_core::formula::parser::Expr;
use aegis_core::formula::registry::{register_default_provider, set_message, FunctionInfo, FunctionProvider, FunctionRegistry};
use aegis_core::value::{Array, CellCoord, ErrorCode, Value};
use std::borrow::Cow;
use std::fmt::Display;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

pub use common::{run_common, sql_options};
pub use engine::QueryResult;
pub use import::{import_access, import_database, Imported};
pub use query::{make_table, query_parameters, query_ranges, referenced_sheets, result_sheet, run_query, run_read_query};
pub use report::grouped_report;
pub use schema::{
    check_integrity, create_report, db_template, define_table, load_schema, record_edit_form, record_input_form, save_query, save_schema, stage_form_insert,
    stage_form_update, stage_record_delete, unregister_table, DbColumnDef, DbSchema, FkAction, ForeignKey, IntegrityReport, IntegrityViolation, SavedQuery,
    TableDef, DB_EXT_KEY,
};
pub use sqlite_file::{export_sqlite, import_sqlite};
pub use write::{plan_write, stage_sql_write, stage_sql_write_with, StagedWriteOutcome, WritePlan};

fn val_err(msg: impl Display) -> ErrorCode {
    set_message(msg);
    ErrorCode::Value
}

fn arg(a: &[Expr], i: usize) -> Result<&Expr, ErrorCode> {
    match a.get(i) {
        Some(e) if !matches!(e, Expr::Missing) => Ok(e),
        _ => Err(val_err(format!("missing required argument {}", i + 1))),
    }
}

fn present(a: &[Expr], i: usize) -> Option<&Expr> {
    a.get(i).filter(|e| !matches!(e, Expr::Missing))
}

enum TableSource {
    Sheet(String),
    Inline(Arc<Array>),
}

impl TableSource {
    fn from_expr(ev: &mut Evaluator, expr: &Expr) -> Result<TableSource, ErrorCode> {
        let v = ev.eval(expr);
        match v {
            Value::Error(e) => Err(e),
            Value::Array(_) => Ok(TableSource::Inline(ev.table(expr)?)),
            other => {
                let name = other.display();
                if !ev.host.has_sheet(&name) {
                    return Err(val_err(format!("table sheet '{name}' not found")));
                }
                Ok(TableSource::Sheet(name))
            }
        }
    }

    /// Tells the recalculation which column is read. The table is given by name, so the text of the
    /// formula does not show it, and the column may hold formulas that have to be calculated first.
    fn note_column(&self, ev: &mut Evaluator, col: u32) -> Result<(), ErrorCode> {
        let TableSource::Sheet(sheet) = self else { return Ok(()) };
        ev.note_dynamic(&Rect { sheet: sheet.clone(), r0: self.records(ev).start, c0: col, r1: u64::MAX, c1: col })
    }

    /// The same for titles that formulas give, up to the one that was found. When none was, a
    /// formula with a `DB.` function is no title: two of them next to each other are no circle.
    fn note_titles(ev: &mut Evaluator, sheet: &str, found: Option<u32>) -> Result<(), ErrorCode> {
        for c in 0..=found.unwrap_or(255) {
            let title = ev.host.formula_text(sheet, CellCoord::new(0, c)).is_some_and(|t| found.is_some() || !t.to_ascii_uppercase().contains("DB."));
            if title && !ev.host.is_encrypted(sheet, c) {
                ev.note_dynamic(&Rect { sheet: sheet.to_string(), r0: 0, c0: c, r1: 0, c1: c })?;
            }
        }
        Ok(())
    }

    fn find_col(&self, ev: &mut Evaluator, col_name: &str) -> Result<u32, ErrorCode> {
        let target = col_name.trim();
        match self {
            TableSource::Sheet(sheet) => {
                let ci = if let Some(c) = ev.host.column_index(sheet, target) {
                    Some(c)
                } else {
                    let mut found = None;
                    for c in 0..256 {
                        if ev.host.is_encrypted(sheet, c) {
                            continue;
                        }
                        let v = ev.host.cell(sheet, CellCoord::new(0, c));
                        if v.is_empty() && c > 32 {
                            break;
                        }
                        if v.display().eq_ignore_ascii_case(target) {
                            found = Some(c);
                            break;
                        }
                    }
                    Self::note_titles(ev, sheet, found)?;
                    found
                };
                let c = ci.ok_or_else(|| val_err(format!("column '{target}' not found in '{sheet}'")))?;
                if ev.host.is_encrypted(sheet, c) {
                    return Err(val_err(format!("cannot access encrypted column '{target}' in DB function")));
                }
                self.note_column(ev, c)?;
                Ok(c)
            }
            TableSource::Inline(arr) => {
                if arr.rows == 0 || arr.cols == 0 {
                    return Err(val_err(format!("column '{target}' not found in empty table")));
                }
                for c in 0..arr.cols {
                    if arr.at(0, c).display().eq_ignore_ascii_case(target) {
                        return Ok(c as u32);
                    }
                }
                Err(val_err(format!("column '{target}' not found in inline table")))
            }
        }
    }

    fn check_col(&self, ev: &mut Evaluator, col: u32) -> Result<(), ErrorCode> {
        if let TableSource::Sheet(sheet) = self {
            if ev.host.is_encrypted(sheet, col) {
                return Err(val_err("cannot access encrypted column in DB function"));
            }
        }
        self.note_column(ev, col)
    }

    /// The named key column, or the first one.
    fn key_col(&self, ev: &mut Evaluator, name: Option<&Expr>) -> Result<u32, ErrorCode> {
        match name {
            Some(e) => {
                let name = ev.text(e)?;
                self.find_col(ev, &name)
            }
            None => self.check_col(ev, 0).map(|()| 0),
        }
    }

    fn row_count(&self, ev: &Evaluator) -> u64 {
        match self {
            TableSource::Sheet(sheet) => ev.host.used_rows(sheet),
            TableSource::Inline(arr) => arr.rows as u64,
        }
    }

    /// The rows of records: below the title row, or all of them when the titles are the names of
    /// the sheet's columns.
    fn records(&self, ev: &Evaluator) -> Range<u64> {
        let first = match self {
            TableSource::Sheet(sheet) if ev.host.titled_by_names(sheet, 0, 0, ev.host.used_cols(sheet).saturating_sub(1)) => 0,
            _ => 1,
        };
        first..self.row_count(ev)
    }

    fn cell(&self, ev: &Evaluator, row: u64, col: u32) -> Value {
        match self {
            TableSource::Sheet(sheet) => ev.host.cell(sheet, CellCoord::new(row, col)),
            TableSource::Inline(arr) => {
                let (r, c) = (row as usize, col as usize);
                if r < arr.rows && c < arr.cols {
                    arr.at(r, c).clone()
                } else {
                    Value::Empty
                }
            }
        }
    }
}

fn rows_of(a: &Array) -> Vec<Vec<Value>> {
    (0..a.rows).map(|r| a.row(r).to_vec()).collect()
}

fn table_value(result: QueryResult) -> R {
    if result.columns.is_empty() {
        return Err(val_err("the query returns no columns"));
    }
    Ok(Value::array(Array::from_rows(result.to_table())))
}

fn call_db(ev: &mut Evaluator, name: &str, a: &[Expr]) -> Option<Value> {
    let r: R = match name {
        "DB.LOOKUP" => (|| {
            let src = TableSource::from_expr(ev, arg(a, 0)?)?;
            let key_val = ev.scalar(arg(a, 1)?);
            // before anything can fail: what is read must not depend on the values
            let ret_c = ev.text(arg(a, 2)?).and_then(|n| src.find_col(ev, &n));
            let pk_c = src.key_col(ev, present(a, 3));
            if let Value::Error(e) = key_val {
                return Err(e);
            }
            let (ret_c, pk_c) = (ret_c?, pk_c?);
            let key_str = key_val.display();
            for r in src.records(ev) {
                let cell = src.cell(ev, r, pk_c);
                if cell.display().eq_ignore_ascii_case(&key_str) {
                    return Ok(src.cell(ev, r, ret_c));
                }
            }
            Err(ErrorCode::NA)
        })(),
        "DB.COUNT" => (|| {
            let src = TableSource::from_expr(ev, arg(a, 0)?)?;
            let filter_col = match present(a, 1) {
                Some(e) => {
                    let cname = ev.text(e)?;
                    Some(src.find_col(ev, &cname)?)
                }
                None => {
                    src.check_col(ev, 0)?;
                    None
                }
            };
            let filter_val = present(a, 2).map(|e| ev.scalar(e).display());
            let mut count = 0i64;
            for r in src.records(ev) {
                match (filter_col, &filter_val) {
                    (Some(fc), Some(fv)) => {
                        if src.cell(ev, r, fc).display().eq_ignore_ascii_case(fv) {
                            count += 1;
                        }
                    }
                    (Some(fc), None) => {
                        if !src.cell(ev, r, fc).is_empty() {
                            count += 1;
                        }
                    }
                    _ => {
                        if !src.cell(ev, r, 0).is_empty() {
                            count += 1;
                        }
                    }
                }
            }
            Ok(Value::int(count))
        })(),
        "DB.SUM" => (|| {
            let src = TableSource::from_expr(ev, arg(a, 0)?)?;
            let sum_col_name = ev.text(arg(a, 1)?)?;
            let sum_c = src.find_col(ev, &sum_col_name)?;
            let filter_col = match present(a, 2) {
                Some(e) => {
                    let cname = ev.text(e)?;
                    Some(src.find_col(ev, &cname)?)
                }
                None => None,
            };
            let filter_val = present(a, 3).map(|e| ev.scalar(e).display());
            let mut total = 0.0;
            for r in src.records(ev) {
                if let (Some(fc), Some(fv)) = (filter_col, &filter_val) {
                    if !src.cell(ev, r, fc).display().eq_ignore_ascii_case(fv) {
                        continue;
                    }
                }
                if let Some(x) = src.cell(ev, r, sum_c).as_f64() {
                    total += x;
                }
            }
            Ok(Value::num(total))
        })(),
        "DB.EXISTS" => (|| {
            let src = TableSource::from_expr(ev, arg(a, 0)?)?;
            let key_val = ev.scalar(arg(a, 1)?);
            let pk_c = src.key_col(ev, present(a, 2));
            if let Value::Error(e) = key_val {
                return Err(e);
            }
            let pk_c = pk_c?;
            let key_str = key_val.display();
            for r in src.records(ev) {
                if src.cell(ev, r, pk_c).display().eq_ignore_ascii_case(&key_str) {
                    return Ok(Value::Bool(true));
                }
            }
            Ok(Value::Bool(false))
        })(),
        "DB.UNIQUE_CHECK" => (|| {
            let src = TableSource::from_expr(ev, arg(a, 0)?)?;
            let col_name = ev.text(arg(a, 1)?)?;
            let ci = src.find_col(ev, &col_name)?;
            let mut seen = std::collections::HashSet::new();
            let mut dupes = 0i64;
            let mut blanks = 0i64;
            for r in src.records(ev) {
                let v = src.cell(ev, r, ci);
                if v.is_empty() {
                    blanks += 1;
                } else if !seen.insert(v.display()) {
                    dupes += 1;
                }
            }
            let rows = vec![
                vec![Value::text("metric"), Value::text("value")],
                vec![Value::text("unique_values"), Value::int(seen.len() as i64)],
                vec![Value::text("duplicates"), Value::int(dupes)],
                vec![Value::text("blanks"), Value::int(blanks)],
                vec![Value::text("valid_pk"), Value::Bool(dupes == 0 && blanks == 0)],
            ];
            Ok(Value::array(Array::from_rows(rows)))
        })(),
        "DB.SQL" => (|| {
            let sql = ev.text(arg(a, 0)?)?;
            if a.len() < 2 || a.len() > 9 {
                return Err(val_err("give the query and 1 to 8 table ranges (named t1, t2, ... in the query)"));
            }
            let mut tables = Vec::new();
            for i in 1..a.len() {
                tables.push(rows_of(&*ev.table(arg(a, i)?)?));
            }
            table_value(query_ranges(&sql, &tables).map_err(val_err)?)
        })(),
        "DB.CROSSTAB" => (|| {
            let table = rows_of(&*ev.table(arg(a, 0)?)?);
            let name = |s: String| format!("`{}`", s.trim().replace('`', "``"));
            let row = name(ev.text(arg(a, 1)?)?);
            let column = name(ev.text(arg(a, 2)?)?);
            let value = name(ev.text(arg(a, 3)?)?);
            let aggregate = match present(a, 4) {
                Some(e) => ev.text(e)?.trim().to_ascii_uppercase(),
                None => "SUM".to_string(),
            };
            if !["SUM", "COUNT", "AVG", "MIN", "MAX", "FIRST", "LAST", "STDEV", "VAR"].contains(&aggregate.as_str()) {
                return Err(val_err("the aggregate is SUM, COUNT, AVG, MIN, MAX, FIRST, LAST, STDEV or VAR"));
            }
            let header = table.first().ok_or_else(|| val_err("the table is empty"))?;
            for field in [&row, &column, &value] {
                if !header.iter().any(|h| name(h.display()).eq_ignore_ascii_case(field)) {
                    return Err(val_err(format!("the table has no column {field}")));
                }
            }
            let sql = format!("TRANSFORM {aggregate}({value}) SELECT {row} FROM t GROUP BY {row} ORDER BY {row} PIVOT {column}");
            table_value(query_ranges(&sql, std::slice::from_ref(&table)).map_err(val_err)?)
        })(),
        _ => return None,
    };
    Some(r.unwrap_or_else(Value::Error))
}

pub struct DbProvider {
    infos: Vec<FunctionInfo>,
}

impl DbProvider {
    pub fn new() -> DbProvider {
        let info = |name: &'static str, params: &'static str, summary: &'static str, example: &'static str, returns: &'static str| FunctionInfo {
            name: Cow::Borrowed(name),
            package: Cow::Borrowed("db"),
            category: Cow::Borrowed("database"),
            params: Cow::Borrowed(params),
            summary: Cow::Borrowed(summary),
            example: Some(Cow::Borrowed(example)),
            returns: Some(Cow::Borrowed(returns)),
            pure: true,
        };
        DbProvider {
            infos: vec![
                info(
                    "DB.LOOKUP",
                    "table_sheet_or_range, key_value, return_col, [key_col]",
                    "Looks up a column value in a relational table sheet (or 2D range) by key column",
                    "=DB.LOOKUP({\"CustomerID\",\"Name\";1,\"한빛상사\";2,\"푸른물산\"}, 1, \"Name\", \"CustomerID\")",
                    "matched cell value (or #N/A)",
                ),
                info(
                    "DB.COUNT",
                    "table_sheet_or_range, [where_col], [where_val]",
                    "Counts records in a relational table sheet (or 2D range), optionally filtered by column=value",
                    "=DB.COUNT({\"ID\",\"Region\";1,\"서울\";2,\"부산\";3,\"서울\"}, \"Region\", \"서울\")",
                    "record count",
                ),
                info(
                    "DB.SUM",
                    "table_sheet_or_range, sum_col, [where_col], [where_val]",
                    "Sums a numeric column of a relational table sheet (or 2D range) with an optional filter",
                    "=DB.SUM({\"CustomerID\",\"Amount\";1,150000;2,240000;1,95000}, \"Amount\", \"CustomerID\", 1)",
                    "sum",
                ),
                info(
                    "DB.EXISTS",
                    "table_sheet_or_range, key_value, [key_col]",
                    "Returns TRUE if a foreign/primary key exists in the target relational table",
                    "=DB.EXISTS({\"CustomerID\",\"Name\";1,\"한빛상사\";2,\"푸른물산\"}, 2, \"CustomerID\")",
                    "TRUE or FALSE",
                ),
                info(
                    "DB.UNIQUE_CHECK",
                    "table_sheet_or_range, column_name",
                    "Checks uniqueness and non-nullness of a key column in a table sheet (or 2D range)",
                    "=DB.UNIQUE_CHECK({\"CustomerID\",\"Name\";1,\"한빛상사\";2,\"푸른물산\"}, \"CustomerID\")",
                    "summary table with unique count, duplicates, blanks and valid_pk",
                ),
                info(
                    "DB.SQL",
                    "query, table_range, [table_range2], ...",
                    "Runs an SQL query (Access syntax accepted: TOP, #date#, &, TRANSFORM...PIVOT) over ranges named t1, t2, ... (t = t1); row 1 of each range holds the column names",
                    "=DB.SQL(\"SELECT name, SUM(amt) AS total FROM t GROUP BY name ORDER BY name\", {\"name\",\"amt\";\"a\",1;\"b\",2;\"a\",3})",
                    "table with a header row",
                ),
                info(
                    "DB.CROSSTAB",
                    "table_range, row_field, column_field, value_field, [aggregate]",
                    "Access-style crosstab: one row per row_field value, one column per column_field value",
                    "=DB.CROSSTAB({\"who\",\"year\",\"amt\";\"a\",2023,1;\"a\",2024,2;\"b\",2023,3}, \"who\", \"year\", \"amt\", \"SUM\")",
                    "crosstab table with a header row",
                ),
            ],
        }
    }

    pub fn shared() -> Arc<DbProvider> {
        static DB: OnceLock<Arc<DbProvider>> = OnceLock::new();
        DB.get_or_init(|| Arc::new(DbProvider::new())).clone()
    }
}

impl Default for DbProvider {
    fn default() -> DbProvider {
        DbProvider::new()
    }
}

impl FunctionProvider for DbProvider {
    fn package(&self) -> &str {
        "db"
    }

    fn functions(&self) -> &[FunctionInfo] {
        &self.infos
    }

    fn call(&self, ev: &mut Evaluator, name: &str, args: &[Expr]) -> Option<Value> {
        call_db(ev, name, args)
    }
}

pub fn provider() -> Arc<dyn FunctionProvider> {
    DbProvider::shared()
}

pub fn register_default() {
    register_default_provider(provider());
    aegis_core::sql::register_other_engine(run_common);
}

pub fn registry_with_db() -> FunctionRegistry {
    FunctionRegistry::with_providers([provider()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_core::json::Json;
    use aegis_core::present::ChartKind;
    use aegis_packages::forms::FormSubmission;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    #[test]
    fn relational_integrity_draft_writes_forms_and_reports() {
        let mut wb = db_template();
        wb.register_provider(provider());

        // 1. Clean template passes integrity check
        let rep = check_integrity(&wb, None);
        assert!(rep.ok && rep.tables_checked == 2 && rep.rows_checked == 5, "{rep:?}");

        // 2. Saved query runs cleanly via core SQL engine
        let q = run_read_query(&wb, "CustomerTotals").unwrap();
        assert_eq!(q.rows.len(), 2, "{q:?}");

        // 3. DB formula functions work against relational tables
        wb.set_a1("Orders", "E2", "=DB.LOOKUP(\"Customers\", B2, \"Name\", \"CustomerID\")").unwrap();
        wb.set_a1("Orders", "E3", "=DB.SUM(\"Orders\", \"Amount\", \"CustomerID\", 1)").unwrap();
        wb.set_a1("Orders", "E4", "=DB.EXISTS(\"Customers\", 2, \"CustomerID\")").unwrap();
        wb.recalc();
        assert_eq!(wb.value_a1("Orders", "E2").display(), "한빛상사");
        assert_eq!(wb.value_a1("Orders", "E3").display(), "245000");
        assert_eq!(wb.value_a1("Orders", "E4").display(), "TRUE");

        // 4. Write query violating FK is REFUSED before staging!
        assert!(stage_sql_write(&mut wb, "INSERT INTO Orders (OrderID, CustomerID, Amount) VALUES (104, 999, 50000)", "alice").unwrap_err().contains("FK"));
        // Write query violating PK is REFUSED!
        assert!(stage_sql_write(&mut wb, "INSERT INTO Orders (OrderID, CustomerID, Amount) VALUES (101, 1, 50000)", "alice").unwrap_err().contains("PK"));
        // DELETE parent referenced by FK (RESTRICT) is REFUSED!
        assert!(stage_sql_write(&mut wb, "DELETE FROM Customers WHERE CustomerID = 1", "alice").unwrap_err().contains("FK"));

        // 5. Valid INSERT via shared FormSpec stages onto a draft branch, then approving applies & audits it!
        let form = record_input_form(&wb, "Orders").unwrap();
        assert_eq!(form.title, "DB 레코드 입력 — Orders");
        let mut sub = FormSubmission::default();
        sub.values.insert("OrderID".into(), Json::Str("104".into()));
        sub.values.insert("CustomerID".into(), Json::Str("2".into()));
        sub.values.insert("Amount".into(), Json::Str("77000".into()));
        let staged = stage_form_insert(&mut wb, "Orders", &sub, "alice").unwrap();
        assert!(staged.branch_name.starts_with("draft/db-insert-"));
        assert_eq!(wb.value_a1("Orders", "A5").display(), "", "not applied until approved");
        wb.approve_branch(&staged.branch_name, "reviewer", false).unwrap();
        wb.recalc();
        assert_eq!(wb.value_a1("Orders", "A5").display(), "104");
        assert_eq!(wb.value_a1("Orders", "C5").display(), "77000");

        // 6. Report = Pivot + Chart
        let msg = create_report(&mut wb, "Orders", 1, 2, "OrdersReport", ChartKind::Column).unwrap();
        assert!(msg.contains("OrdersReport"));
        assert_eq!(wb.sheet("OrdersReport").unwrap().look.charts.len(), 1);
    }

    #[test]
    fn every_db_function_works_in_scratch_workbook_and_survives_arity_fuzz() {
        // Scratch workbook (no Customers/Orders sheets!) — matches `aegis function` and MCP `describe_function`
        let scratch = aegis_core::Workbook::with_registry(registry_with_db());
        for info in DbProvider::shared().functions() {
            let ex = info.example.as_deref().unwrap();
            let v = scratch.evaluate("Sheet1", ex).unwrap();
            let failed = match &v {
                Value::Array(a) => a.data.iter().any(Value::is_error),
                v => v.is_error(),
            };
            assert!(!failed, "{}: {ex} gave {}", info.name, v.display());
        }
        let mut base = db_template();
        base.register_provider(provider());
        let args = ["", "1", "\"Customers\"", "\"Customers\",1", "\"Orders\",\"Amount\",1,2,3"];
        for info in DbProvider::shared().functions() {
            for a in args {
                let f = format!("={}({a})", info.name);
                let mut wb = base.clone();
                let r = catch_unwind(AssertUnwindSafe(|| {
                    if wb.set_a1("Customers", "E5", &f).is_ok() {
                        wb.recalc();
                    }
                }));
                assert!(r.is_ok(), "DB formula panicked: {f}");
            }
        }
    }

    #[test]
    fn db_sql_edge_cases_typed_overlay_defaults_and_encryption_guard() {
        let mut wb = db_template();
        wb.register_provider(provider());

        // 1. Omitted column applies table default_value ("서울") AND overlay stores typed Int64 (not Text)
        let staged = stage_sql_write(&mut wb, "INSERT INTO Customers (CustomerID, Name) VALUES (9, 'O''Brien')", "tester").unwrap();
        let branch = wb.history.staging(&staged.branch_name).unwrap();
        assert_eq!(branch.overlay.get(&("Customers".into(), CellCoord::new(3, 0))).unwrap().value, Value::int(9));
        assert_eq!(branch.overlay.get(&("Customers".into(), CellCoord::new(3, 1))).unwrap().value, Value::text("O'Brien"));
        assert_eq!(branch.overlay.get(&("Customers".into(), CellCoord::new(3, 2))).unwrap().value, Value::text("서울"));
        wb.approve_branch(&staged.branch_name, "reviewer", false).unwrap();

        // 2. Quoted WHERE / AND inside string literals do not break parser; single-char quote never panics
        let up = stage_sql_write(&mut wb, "UPDATE Customers SET Name = 'A WHERE B AND C' WHERE CustomerID = 9", "tester").unwrap();
        wb.approve_branch(&up.branch_name, "reviewer", false).unwrap();
        assert_eq!(wb.value_a1("Customers", "B4").display(), "A WHERE B AND C");
        let _ = stage_sql_write(&mut wb, "UPDATE Customers SET Name = ' WHERE CustomerID = 9", "tester");

        // 3. Encrypted column is blocked in DB.* functions and record_input_form FK choices
        if let Some(sh) = wb.sheet_mut("Customers") {
            sh.columns[1].encrypted = true;
        }
        assert!(wb.evaluate("Orders", "=DB.LOOKUP(\"Customers\", 1, \"Name\", \"CustomerID\")").unwrap().is_error());
        assert!(wb.evaluate("Orders", "=DB.COUNT(\"Customers\", \"Name\", \"한빛상사\")").unwrap().is_error());
    }

    #[test]
    fn titles_in_the_column_names_leave_the_first_row_a_record() {
        let mut wb = aegis_core::Workbook::with_registry(registry_with_db());
        for (a, t) in [("A1", "부산"), ("B1", "김"), ("C1", "5"), ("A2", "서울"), ("B2", "이"), ("C2", "7"), ("A3", "서울"), ("B3", "이"), ("C3", "1")]
        {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        for (c, n) in ["지역", "담당", "매출"].iter().enumerate() {
            wb.sheet_mut("Sheet1").unwrap().column_mut(c as u32).name = n.to_string();
        }
        let v = |f: &str| match wb.evaluate("Sheet1", f).unwrap() {
            Value::Array(a) => a.data.iter().map(Value::display).collect::<Vec<_>>().join(","),
            v => v.display(),
        };
        for t in ["\"Sheet1\"", "A1:C3"] {
            assert_eq!(v(&format!("=DB.COUNT({t})")), "3", "{t}");
            assert_eq!(v(&format!("=DB.SUM({t}, \"매출\")")), "13", "{t}");
            assert_eq!(v(&format!("=DB.LOOKUP({t}, \"부산\", \"매출\")")), "5", "{t}");
            assert_eq!(v(&format!("=DB.EXISTS({t}, \"부산\")")), "TRUE", "{t}");
            assert!(v(&format!("=DB.UNIQUE_CHECK({t}, \"지역\")")).contains("unique_values,2,duplicates,1"), "{t}");
        }
        assert_eq!(v("=DB.SQL(\"SELECT 지역, SUM(매출) AS 합 FROM t1 GROUP BY 지역 ORDER BY 지역\", A1:C3)"), "지역,합,부산,5,서울,8");
        assert_eq!(v("=DB.SQL(\"SELECT SUM(매출) AS 합 FROM t1\", A2:C3)"), "합,8", "a block further down");
        assert_eq!(v("=DB.CROSSTAB(A1:C3, \"지역\", \"담당\", \"매출\")"), "지역,김,이,부산,5,,서울,,8");

        create_report(&mut wb, "Sheet1", 0, 2, "R", ChartKind::Column).unwrap();
        assert_eq!((wb.value_a1("R", "B1").display(), wb.value_a1("R", "B4").display()), ("합계: 매출".into(), "13".into()));
        // made a database table, the names become its title row and the report follows
        let column = |n: &&str| DbColumnDef {
            name: n.to_string(),
            ty: aegis_core::StrongType::Any,
            not_null: false,
            unique: false,
            default_value: String::new(),
            auto_number: false,
        };
        let columns = ["지역", "담당", "매출"].iter().map(column).collect();
        define_table(&mut wb, TableDef { sheet: "Sheet1".into(), columns, primary_key: Vec::new(), foreign_keys: Vec::new() }).unwrap();
        wb.refresh_pivot("R", 0).unwrap();
        assert_eq!((wb.value_a1("Sheet1", "C1").display(), wb.value_a1("R", "B4").display()), ("매출".into(), "13".into()));
        assert_eq!(wb.evaluate("Sheet1", "=DB.COUNT(\"Sheet1\")").unwrap().display(), "3");
    }
}
