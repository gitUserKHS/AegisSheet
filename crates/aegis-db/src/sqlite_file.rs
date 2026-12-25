//! SQLite database files: import (read only) and export.

use crate::compat;
use crate::engine::{self, sql_value};
use crate::import::{assemble, column, text_input, Imported, Link, Source};
use crate::schema::{check_integrity, load_schema, FkAction, SavedQuery, TableDef};
use aegis_core::changes::MAX_CHANGE_CELLS;
use aegis_core::value::{format_roundtrip, parse_typed, CellCoord, Value};
use aegis_core::{SecretResults, StrongType, Workbook};
use rusqlite::limits::Limit;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn fail(e: rusqlite::Error) -> String {
    format!("SQLite error: {e}")
}

fn open_read_only(path: &Path) -> Result<Connection, String> {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(fail)?;
    c.set_limit(Limit::SQLITE_LIMIT_LENGTH, 10_000_000).map_err(fail)?;
    c.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0).map_err(fail)?;
    // the file is data from outside: its schema may not run anything
    c.execute_batch("PRAGMA trusted_schema = OFF").map_err(fail)?;
    let started = Instant::now();
    c.progress_handler(10_000, Some(move || started.elapsed() > Duration::from_secs(60)));
    Ok(c)
}

fn declared_type(declared: &str) -> StrongType {
    let t = declared.to_ascii_uppercase();
    let has = |s: &str| t.contains(s);
    if has("BOOL") {
        StrongType::Bool
    } else if has("INT") {
        StrongType::Int64
    } else if has("CHAR") || has("CLOB") || has("TEXT") {
        StrongType::String
    } else if has("REAL") || has("FLOA") || has("DOUB") {
        StrongType::Double
    } else if has("DEC") || has("NUMERIC") || has("MONEY") {
        StrongType::Decimal128
    } else if has("DATE") || has("TIME") {
        StrongType::IsoDate
    } else {
        StrongType::Any
    }
}

fn action(text: &str) -> FkAction {
    FkAction::parse(text)
}

pub fn import_sqlite(wb: &Workbook, path: &Path) -> Result<Imported, String> {
    let c = open_read_only(path)?;
    let objects: Vec<(String, String, String)> = {
        let mut s = c
            .prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY rowid")
            .map_err(fail)?;
        let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(fail)?;
        rows.collect::<rusqlite::Result<_>>().map_err(fail)?
    };
    let mut out = Imported::default();
    let mut sources = Vec::new();
    let mut links = Vec::new();
    let mut cells = 0usize;
    for (kind, name, sql) in &objects {
        if kind == "view" {
            // the view becomes a saved query: the text after AS
            let upper = sql.to_ascii_uppercase();
            if let Some(at) = upper.find(" AS ").or_else(|| upper.find("\nAS ")) {
                out.queries.push(SavedQuery { name: name.clone(), sql: compat::from_sqlite(sql[at + 4..].trim()), description: "SQLite view".into() });
            }
            continue;
        }
        if sql.to_ascii_uppercase().starts_with("CREATE VIRTUAL") {
            out.notes.push(format!("virtual table '{name}' was not imported"));
            continue;
        }
        let info: Vec<(String, String, bool, Option<String>, i64)> = {
            let mut s = c.prepare(&format!("PRAGMA table_info({})", quote(name))).map_err(fail)?;
            let rows = s.query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).map_err(fail)?;
            rows.collect::<rusqlite::Result<_>>().map_err(fail)?
        };
        if info.is_empty() || info.len() > 1000 {
            out.notes.push(format!("table '{name}' has no columns that can be imported"));
            continue;
        }
        let mut columns: Vec<_> = info
            .iter()
            .map(|(n, t, not_null, default, pk)| {
                let mut col = column(n, declared_type(t));
                col.not_null = *not_null || *pk > 0;
                // only plain literals are kept as defaults
                if let Some(d) = default {
                    let literal = d.starts_with('\'') && d.ends_with('\'') && d.len() >= 2;
                    if literal {
                        col.default_value = d[1..d.len() - 1].replace("''", "'");
                    } else if d.parse::<f64>().is_ok() {
                        col.default_value = d.clone();
                    }
                }
                col
            })
            .collect();
        let mut keyed: Vec<(i64, String)> = info.iter().filter(|i| i.4 > 0).map(|i| (i.4, i.0.clone())).collect();
        keyed.sort();
        let primary_key: Vec<String> = keyed.into_iter().map(|k| k.1).collect();
        // SQLite numbers the records of an INTEGER PRIMARY KEY itself
        if let [key] = primary_key.as_slice() {
            for (col, i) in columns.iter_mut().zip(&info) {
                col.auto_number = col.name == *key && i.1.eq_ignore_ascii_case("integer");
            }
        }
        // unique single-column indexes
        let uniques: Vec<String> = {
            let mut s = c.prepare(&format!("PRAGMA index_list({})", quote(name))).map_err(fail)?;
            let rows = s.query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, bool>(2)?))).map_err(fail)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(fail)?.into_iter().filter(|r| r.1).map(|r| r.0).collect()
        };
        for index in uniques {
            let mut s = c.prepare(&format!("PRAGMA index_info({})", quote(&index))).map_err(fail)?;
            let names: Vec<Option<String>> = s.query_map([], |r| r.get(2)).map_err(fail)?.collect::<rusqlite::Result<_>>().map_err(fail)?;
            if let [Some(only)] = names.as_slice() {
                for col in columns.iter_mut().filter(|x| x.name == *only) {
                    col.unique = true;
                }
            }
        }
        let foreign: Vec<(i64, String, String, Option<String>, String, String)> = {
            let mut s = c.prepare(&format!("PRAGMA foreign_key_list({})", quote(name))).map_err(fail)?;
            let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).map_err(fail)?;
            rows.collect::<rusqlite::Result<_>>().map_err(fail)?
        };
        let mut ids: Vec<i64> = foreign.iter().map(|f| f.0).collect();
        ids.dedup();
        for id in ids {
            let parts: Vec<_> = foreign.iter().filter(|f| f.0 == id).collect();
            let (parent, on_update, on_delete) = (parts[0].1.clone(), action(&parts[0].4), action(&parts[0].5));
            // SQLite returns NULL for each target column when REFERENCES omits the primary key.
            let ref_columns = parts.iter().map(|p| p.3.clone()).collect::<Option<Vec<_>>>().unwrap_or_default();
            let columns = parts.iter().map(|p| p.2.clone()).collect();
            links.push(Link { name: format!("fk_{name}_{id}"), child: name.clone(), columns, parent, ref_columns, on_delete, on_update });
        }
        let list: Vec<String> = columns.iter().map(|x| quote(&x.name)).collect();
        let mut statement = c.prepare(&format!("SELECT {} FROM {}", list.join(", "), quote(name))).map_err(fail)?;
        let mut found = statement.query([]).map_err(fail)?;
        let mut rows = Vec::new();
        let mut blobs = false;
        while let Some(row) = found.next().map_err(fail)? {
            cells += columns.len();
            if cells > MAX_CHANGE_CELLS {
                return Err(format!("the database is too large (the limit is {MAX_CHANGE_CELLS} cells)"));
            }
            let mut line = Vec::with_capacity(columns.len());
            for (i, col) in columns.iter().enumerate() {
                line.push(match crate::engine::stored(row.get_ref(i).map_err(fail)?) {
                    Sql::Null => String::new(),
                    Sql::Integer(x) if col.ty == StrongType::Bool => if x == 0 { "FALSE" } else { "TRUE" }.into(),
                    Sql::Integer(x) => x.to_string(),
                    Sql::Real(x) => format_roundtrip(x),
                    Sql::Text(s) if matches!(col.ty, StrongType::IsoDate | StrongType::Decimal128) && parse_typed(&s, col.ty, None).is_ok() => s,
                    Sql::Text(s) => text_input(&s),
                    Sql::Blob(b) => {
                        blobs = true;
                        format!("<binary {} bytes>", b.len())
                    }
                });
            }
            rows.push(line);
        }
        if blobs {
            out.notes.push(format!("binary values in '{name}' were replaced by their size"));
        }
        sources.push(Source { name: name.clone(), columns, primary_key, rows });
    }
    links.retain_mut(|link| {
        if !link.ref_columns.is_empty() {
            return true;
        }
        let key = sources.iter().find(|s| s.name.eq_ignore_ascii_case(&link.parent)).map(|s| &s.primary_key);
        if let Some(key) = key.filter(|key| key.len() == link.columns.len()) {
            link.ref_columns.clone_from(key);
            true
        } else {
            out.notes.push(format!("a foreign key of '{}' to the primary key of '{}' could not be resolved", link.child, link.parent));
            false
        }
    });
    assemble(wb, sources, links, out)
}

/// The tables to export: the DB tables, or every sheet with data when none is defined.
fn export_tables(wb: &Workbook) -> Vec<(String, Option<TableDef>)> {
    let schema = load_schema(wb);
    if schema.tables.is_empty() {
        return wb.sheets().iter().filter(|s| s.used_size().0 > 0).map(|s| (s.name.clone(), None)).collect();
    }
    schema.tables.iter().filter(|t| wb.sheet(&t.sheet).is_some()).map(|t| (t.sheet.clone(), Some(t.clone()))).collect()
}

fn type_name(ty: StrongType) -> &'static str {
    match ty {
        StrongType::Any => "",
        StrongType::Int64 => "INTEGER",
        StrongType::Double => "REAL",
        StrongType::Decimal128 => "DECIMAL",
        StrongType::String => "TEXT",
        StrongType::IsoDate => "DATE",
        StrongType::Bool => "BOOLEAN",
    }
}

fn write_database(wb: &Workbook, path: &Path) -> Result<Vec<String>, String> {
    let schema = load_schema(wb);
    let mut notes = Vec::new();
    let mut c = Connection::open(path).map_err(fail)?;
    c.execute_batch("PRAGMA foreign_keys = OFF").map_err(fail)?;
    // constraints are written only for tables whose data obeys them
    let broken: HashSet<String> = check_integrity(wb, None).violations.into_iter().map(|v| v.table.to_lowercase()).collect();
    let tx = c.transaction().map_err(fail)?;
    let mut written = Vec::new();
    let secret = wb.secret_results();
    for (name, def) in export_tables(wb) {
        let Some(sheet) = wb.sheet(&name) else { continue };
        // single results are hidden below, so that the rest of their column is kept
        let layout = engine::table_layout(sheet, def.as_ref(), &SecretResults::default());
        if layout.columns.is_empty() {
            continue;
        }
        if layout.has_encrypted {
            notes.push(format!("{name}: encrypted columns were written as ****"));
        }
        let constrained = def.as_ref().filter(|_| !broken.contains(&name.to_lowercase()) && !layout.has_encrypted);
        if def.is_some() && constrained.is_none() {
            notes.push(format!("{name}: keys and constraints were left out because the data does not satisfy them or is encrypted"));
        }
        let mut parts: Vec<String> = layout
            .columns
            .iter()
            .map(|col| {
                let mut text = format!("{} {}", quote(&col.name), type_name(col.ty));
                if let Some(d) = constrained.and_then(|t| t.columns.iter().find(|x| x.name.eq_ignore_ascii_case(&col.name))) {
                    if d.not_null {
                        text.push_str(" NOT NULL");
                    }
                    if d.unique {
                        text.push_str(" UNIQUE");
                    }
                    if !d.default_value.is_empty() {
                        text.push_str(&format!(" DEFAULT '{}'", d.default_value.replace('\'', "''")));
                    }
                }
                text
            })
            .collect();
        if let Some(t) = constrained {
            let list = |names: &[String]| names.iter().map(|n| quote(n)).collect::<Vec<_>>().join(", ");
            if !t.primary_key.is_empty() {
                parts.push(format!("PRIMARY KEY ({})", list(&t.primary_key)));
            }
            for fk in &t.foreign_keys {
                parts.push(format!(
                    "FOREIGN KEY ({}) REFERENCES {} ({}) ON DELETE {} ON UPDATE {}",
                    list(&fk.columns),
                    quote(&fk.ref_sheet),
                    list(&fk.ref_columns),
                    fk.on_delete.as_str(),
                    fk.on_update.as_str()
                ));
            }
        }
        tx.execute_batch(&format!("CREATE TABLE {} ({})", quote(&name), parts.join(", "))).map_err(fail)?;
        let marks = vec!["?"; layout.columns.len()].join(", ");
        let mut masked = 0u64;
        let mut insert = tx.prepare(&format!("INSERT INTO {} VALUES ({marks})", quote(&name))).map_err(fail)?;
        for r in layout.first_row..sheet.used_size().0 {
            let mut values: Vec<Value> = layout.columns.iter().map(|col| sheet.value(CellCoord::new(r, col.col))).collect();
            if values.iter().all(Value::is_empty) {
                continue;
            }
            for (v, col) in values.iter_mut().zip(&layout.columns).filter(|(v, _)| !v.is_empty()) {
                if secret.has(sheet, CellCoord::new(r, col.col)) {
                    *v = Value::text("****");
                    masked += 1;
                }
            }
            let bound = values.iter().zip(&layout.columns).map(|(v, col)| match v {
                v if col.encrypted && !v.is_empty() => Sql::Text("****".into()),
                // other programs that read SQLite files expect 1 for true
                Value::Bool(b) => Sql::Integer(i64::from(*b)),
                v => sql_value(v),
            });
            insert.execute(rusqlite::params_from_iter(bound)).map_err(|e| format!("{name} row {}: {e}", r + 1))?;
        }
        if masked > 0 {
            notes.push(format!("{name}: {masked} formula result(s) that come from encrypted columns were written as ****"));
        }
        written.push(name);
    }
    if written.is_empty() {
        return Err("there is no table to export".into());
    }
    for query in &schema.queries {
        let view = compat::translate_for_sqlite(&query.sql)
            .and_then(|t| tx.execute_batch(&format!("CREATE VIEW {} AS {}", quote(&query.name), t.sql.trim().trim_end_matches(';'))).map_err(fail));
        // views that use this program's own functions would not open elsewhere
        let usable = view.is_ok() && tx.prepare(&format!("SELECT * FROM {}", quote(&query.name))).is_ok();
        if !usable {
            let _ = tx.execute_batch(&format!("DROP VIEW IF EXISTS {}", quote(&query.name)));
            notes.push(format!("saved query '{}' was not exported as a view", query.name));
        }
    }
    tx.commit().map_err(fail)?;
    Ok(notes)
}

/// Writes the DB tables to a new SQLite file at `path` (replacing it). Returns notes.
pub fn export_sqlite(wb: &Workbook, path: &Path) -> Result<Vec<String>, String> {
    let name = path.file_name().ok_or("the export path has no file name")?.to_string_lossy().into_owned();
    let temporary = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&temporary);
    let result = write_database(wb, &temporary).and_then(|notes| {
        std::fs::rename(&temporary, path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        Ok(notes)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}
