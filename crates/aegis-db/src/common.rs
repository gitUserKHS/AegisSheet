//! Queries over sheets that `aegis_core::sql` has no syntax for: subqueries, `UNION`, `WITH`, `CASE`,
//! window functions, more functions... They run in the query engine, over the same tables and with
//! the same rules for encrypted columns.

use crate::compat;
use crate::engine::{Engine, EngineColumn, EngineTable};
use crate::schema::DbSchema;
use crate::secret::Secrets;
use aegis_core::sql::{table_head, SqlColumn, SqlOptions, SqlResult};
use aegis_core::{StrongType, Workbook};

/// The engine for `SqlOptions::other`.
pub fn run_common(wb: &Workbook, sql: &str, opts: &SqlOptions) -> Result<SqlResult, String> {
    let started = std::time::Instant::now();
    let sql = compat::from_sqlite(sql);
    if !matches!(compat::statement_kind(&sql)?.as_str(), "SELECT" | "WITH" | "VALUES") {
        return Err("SQL query must start with SELECT".into());
    }
    let (secrets, _) = Secrets::collect_for(wb, &DbSchema::default(), &sql, true)?;
    secrets.check(&sql)?;
    run(wb, &sql, opts, true, started).or_else(|e| {
        // the query may name the columns by their letters, over a title row
        let again = if e.contains("no such column") { run(wb, &sql, opts, false, started).ok() } else { None };
        again.ok_or(e)
    })
}

fn run(wb: &Workbook, sql: &str, opts: &SqlOptions, titles: bool, started: std::time::Instant) -> Result<SqlResult, String> {
    let secret = wb.secret_results();
    let mut db = Engine::common()?;
    let mut denied = None;
    let mut rows_scanned = 0;
    for name in compat::mentioned_names(sql)? {
        let Some(sheet) = wb.sheets().iter().find(|s| s.name.eq_ignore_ascii_case(&name)) else { continue };
        if db.tables.iter().any(|t| t.name == sheet.name) {
            continue;
        }
        if !opts.allowed_sheets.is_empty() && !opts.allowed_sheets.iter().any(|s| s.eq_ignore_ascii_case(&sheet.name)) {
            denied = Some(format!("Access denied to sheet: {name}"));
            continue;
        }
        let (first_row, names) = table_head(sheet, &secret, titles);
        let results = secret.columns(sheet);
        let mut seen = std::collections::HashSet::new();
        let columns: Vec<EngineColumn> = names
            .into_iter()
            .zip(0u32..)
            .map(|(mut name, col)| {
                while !seen.insert(name.to_lowercase()) {
                    name.push('_');
                }
                let ty = sheet.column(col).map_or(StrongType::Any, |c| c.ty);
                EngineColumn { name, col, ty, encrypted: sheet.is_encrypted(col) || results.contains(&col) }
            })
            .collect();
        let has_encrypted = columns.iter().any(|c| c.encrypted);
        rows_scanned += sheet.used_size().0.saturating_sub(first_row);
        db.load_table(sheet, EngineTable { name: sheet.name.clone(), columns, first_row, has_encrypted }, None, false)?;
    }
    db.lock(false);
    let result = db.translate(sql).and_then(|t| db.query(&t, &[])).map_err(|e| denied.filter(|_| e.contains("no such table")).unwrap_or(e))?;
    let columns = result.columns.into_iter().map(|name| SqlColumn { name, ty: StrongType::Any, unit: None, encrypted: false }).collect();
    Ok(SqlResult { columns, rows: result.rows, rows_scanned, elapsed_ms: started.elapsed().as_secs_f64() * 1000.0 })
}

/// Options for queries over sheets, with this engine for what the plain one cannot read.
pub fn sql_options() -> SqlOptions {
    SqlOptions { mask_encrypted: true, other: Some(run_common), ..Default::default() }
}
