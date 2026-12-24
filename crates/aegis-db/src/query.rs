//! Queries that read: select queries and saved queries (with parameters), crosstab queries
//! (`TRANSFORM ... PIVOT`) and make-table queries (`SELECT ... INTO`).

use crate::compat::{self, Kind};
use crate::engine::{self, Engine, QueryResult};
use crate::schema::{load_schema, DbSchema};
use aegis_core::changes::ChangeSet;
use aegis_core::present::{Area, CellStyle};
use aegis_core::sql::{SqlColumn, SqlResult};
use aegis_core::value::{CellCoord, Value};
use aegis_core::{StrongType, Workbook};
use std::collections::HashMap;

/// The SQL of a saved query, or the text itself.
pub fn resolve_sql<'a>(schema: &'a DbSchema, sql_or_name: &'a str) -> &'a str {
    schema.query(sql_or_name.trim()).map_or(sql_or_name, |q| q.sql.as_str())
}

/// Every sheet a statement, and the saved queries it uses, can read or write.
pub fn referenced_sheets(wb: &Workbook, sql_or_name: &str) -> Result<Vec<String>, String> {
    let schema = load_schema(wb);
    let mut pending = compat::mentioned_names(resolve_sql(&schema, sql_or_name))?;
    let mut seen = std::collections::HashSet::new();
    let mut sheets = Vec::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name.to_lowercase()) {
            continue;
        }
        if let Some(sheet) = wb.sheets().iter().find(|s| s.name.eq_ignore_ascii_case(&name)) {
            sheets.push(sheet.name.clone());
        } else if let Some(query) = schema.query(&name) {
            pending.extend(compat::mentioned_names(&query.sql)?);
        }
    }
    Ok(sheets)
}

/// Encrypted values read as a fixed mask. Filtering, grouping or sorting by one is refused.
fn refuse_encrypted_predicates(wb: &Workbook, sql: &str) -> Result<(), String> {
    let tokens = compat::tokenize(sql)?;
    let mut secret = Vec::new();
    let results = wb.secret_results();
    for sheet in wb.sheets() {
        if tokens.iter().filter_map(compat::Token::name).any(|n| n.eq_ignore_ascii_case(&sheet.name)) {
            for c in engine::table_layout(sheet, None, &results).columns.iter().filter(|c| c.encrypted) {
                secret.push(c.name.clone());
                secret.extend(sheet.column(c.col).map(|s| s.name.clone()));
            }
        }
    }
    let mut filtering = false;
    for t in &tokens {
        if t.kind == Kind::Word {
            match t.text.to_ascii_uppercase().as_str() {
                "WHERE" | "ON" | "GROUP" | "ORDER" | "HAVING" | "PIVOT" | "USING" => filtering = true,
                "SELECT" | "FROM" => filtering = false,
                _ => {}
            }
        }
        if let Some(name) = t.name() {
            if filtering && secret.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                return Err(format!("Security policy forbids predicates on encrypted column: {name}"));
            }
        }
    }
    Ok(())
}

fn run_select(db: &Engine, sql: &str, parameters: &[(String, Value)]) -> Result<QueryResult, String> {
    db.query(&db.translate(sql)?, parameters)
}

/// The number of expressions in a comma separated list.
fn list_length(text: &str) -> Result<usize, String> {
    let mut depth = 0i32;
    let mut n = 1;
    for t in compat::tokenize(text)? {
        match t.text.as_str() {
            "(" => depth += 1,
            ")" => depth -= 1,
            "," if depth == 0 => n += 1,
            _ => {}
        }
    }
    Ok(n)
}

fn run_crosstab(db: &Engine, c: &compat::Crosstab, parameters: &[(String, Value)]) -> Result<QueryResult, String> {
    let keys = list_length(&c.group_by)?;
    let rows = run_select(db, &format!("SELECT {}, {} {} GROUP BY {} {}", c.group_by, c.select, c.source, c.group_by, c.order_by), parameters)?;
    let cells = run_select(
        db,
        &format!("SELECT {}, {}, {}({}) {} GROUP BY {}, {}", c.group_by, c.pivot, c.aggregate, c.argument, c.source, c.group_by, c.pivot),
        parameters,
    )?;
    let key_of = |row: &[Value]| row.iter().map(|v| v.storage_string().to_lowercase()).collect::<Vec<_>>();
    let heading_of = |v: &Value| match v {
        Value::Bool(b) => if *b { "-1" } else { "0" }.to_string(),
        v if v.is_empty() => "<>".to_string(),
        v => v.display(),
    };
    let mut headings = c.headings.clone();
    if headings.is_empty() {
        let mut seen: Vec<Value> = Vec::new();
        let mut have = std::collections::HashSet::new();
        for row in &cells.rows {
            if have.insert(heading_of(&row[keys]).to_lowercase()) {
                seen.push(row[keys].clone());
            }
            if seen.len() > 500 {
                return Err("the crosstab would have more than 500 columns; add PIVOT ... IN (...)".into());
            }
        }
        seen.sort_by(|a, b| match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            _ => heading_of(a).to_lowercase().cmp(&heading_of(b).to_lowercase()),
        });
        headings = seen.iter().map(heading_of).collect();
    }
    let mut table: HashMap<(Vec<String>, String), Value> = HashMap::new();
    for row in &cells.rows {
        table.insert((key_of(&row[..keys]), heading_of(&row[keys]).to_lowercase()), row[keys + 1].clone());
    }
    let mut out = QueryResult { columns: rows.columns[keys..].to_vec(), rows: Vec::new() };
    out.columns.extend(headings.iter().cloned());
    if out.columns.len().saturating_mul(rows.rows.len()) > 2_000_000 {
        return Err("the result is too large".into());
    }
    for row in &rows.rows {
        let key = key_of(&row[..keys]);
        let mut line = row[keys..].to_vec();
        for h in &headings {
            line.push(table.get(&(key.clone(), h.to_lowercase())).cloned().unwrap_or(Value::Empty));
        }
        out.rows.push(line);
    }
    Ok(out)
}

/// Runs any query that only reads, including crosstabs.
pub(crate) fn run_on(db: &Engine, sql: &str, parameters: &[(String, Value)]) -> Result<QueryResult, String> {
    let with_declared = compat::translate_parameters(sql)?;
    match compat::crosstab(&with_declared)? {
        Some(c) => run_crosstab(db, &c, parameters),
        None => run_select(db, &with_declared, parameters),
    }
}

/// Runs a select or crosstab query (or a saved query by name).
pub fn run_query(wb: &Workbook, sql_or_name: &str, parameters: &[(String, Value)]) -> Result<QueryResult, String> {
    let schema = load_schema(wb);
    let sql = resolve_sql(&schema, sql_or_name);
    match compat::statement_kind(sql)?.as_str() {
        "INSERT" | "UPDATE" | "DELETE" => return Err("this is an action query: run it with `db write`, which stages a draft".into()),
        "SELECT" if compat::make_table(sql)?.is_some() => return Err("this is a make-table query (SELECT ... INTO): run it with make-table".into()),
        _ => {}
    }
    refuse_encrypted_predicates(wb, sql)?;
    let db = engine::load_for(wb, &schema, sql, false)?;
    db.lock(false);
    run_on(&db, sql, parameters)
}

/// Like [`run_query`], in the shape of the core SQL results.
pub fn run_read_query(wb: &Workbook, sql_or_name: &str) -> Result<SqlResult, String> {
    let started = std::time::Instant::now();
    let result = run_query(wb, sql_or_name, &[])?;
    let columns = result.columns.into_iter().map(|name| SqlColumn { name, ty: StrongType::Any, unit: None, encrypted: false }).collect();
    Ok(SqlResult { columns, rows_scanned: result.rows.len() as u64, rows: result.rows, elapsed_ms: started.elapsed().as_secs_f64() * 1000.0 })
}

/// The parameter names a query asks for, in order of appearance.
pub fn query_parameters(wb: &Workbook, sql_or_name: &str) -> Result<Vec<String>, String> {
    let schema = load_schema(wb);
    let sql = resolve_sql(&schema, sql_or_name);
    let translated = compat::translate(&compat::translate_parameters(sql)?)?;
    let mut names: Vec<String> = Vec::new();
    for t in compat::tokenize(&translated.sql)?.windows(2) {
        if t[0].text == ":" && t[1].kind == Kind::Word && !names.iter().any(|n| n.eq_ignore_ascii_case(&t[1].text)) {
            names.push(t[1].text.clone());
        }
    }
    Ok(names)
}

/// `SELECT ... INTO name`: the result as a new sheet.
pub fn make_table(wb: &Workbook, sql_or_name: &str, parameters: &[(String, Value)]) -> Result<ChangeSet, String> {
    let schema = load_schema(wb);
    let sql = resolve_sql(&schema, sql_or_name);
    let (select, name) = compat::make_table(&compat::translate_parameters(sql)?)?.ok_or("a make-table query looks like SELECT ... INTO NewTable FROM ...")?;
    if wb.sheet_index(&name).is_some() {
        return Err(format!("sheet '{name}' already exists"));
    }
    let result = run_query(wb, &select, parameters)?;
    Ok(result_sheet(&name, &result))
}

/// A new sheet holding a query result, with a bold header row.
pub fn result_sheet(name: &str, result: &QueryResult) -> ChangeSet {
    let mut changes = ChangeSet { new_sheets: vec![name.to_string()], ..Default::default() };
    changes.write_rows(name, CellCoord::new(0, 0), &result.to_table());
    if !result.columns.is_empty() {
        let header = Area::new(CellCoord::new(0, 0), CellCoord::new(0, result.columns.len() as u32 - 1));
        changes.styles.push((name.to_string(), header, CellStyle { bold: true, ..Default::default() }));
    }
    changes
}

/// Runs a query over tables given as ranges, named `t1`, `t2`, ... (and `t` for the first).
pub fn query_ranges(sql: &str, tables: &[Vec<Vec<Value>>]) -> Result<QueryResult, String> {
    let load = || {
        let mut db = Engine::new()?;
        for (i, rows) in tables.iter().enumerate() {
            db.load_values(&format!("t{}", i + 1), rows)?;
        }
        if !tables.is_empty() {
            db.create_view("t", "SELECT * FROM t1")?;
        }
        Ok::<Engine, String>(db)
    };
    let mut db = load()?;
    if compat::uses_domains(sql)? {
        db.attach_domains(load()?)?;
    }
    db.lock(false);
    run_on(&db, sql, &[])
}
