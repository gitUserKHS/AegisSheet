//! Reading Access (`.accdb`, `.mdb`) and SQLite database files: tables become sheets with their
//! types, keys and relationships, and the stored queries become saved queries.

use crate::schema::{define_table, save_query, DbColumnDef, FkAction, ForeignKey, SavedQuery, TableDef};
use aegis_core::changes::{input_text, ChangeSet, MAX_CHANGE_CELLS};
use aegis_core::present::{Area, CellStyle};
use aegis_core::value::{format_roundtrip, parse_typed, CellCoord, Value};
use aegis_core::{IsoDate, StrongType, Workbook};
use std::path::Path;

/// Largest database file accepted.
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// What a database file holds, ready to be added to a workbook.
#[derive(Clone, Debug, Default)]
pub struct Imported {
    /// the new sheets and their cells
    pub changes: ChangeSet,
    pub tables: Vec<TableDef>,
    pub queries: Vec<SavedQuery>,
    /// things that were skipped or changed on the way
    pub notes: Vec<String>,
    pub rows: usize,
}

impl Imported {
    /// Adds the sheets, table definitions and saved queries, or nothing.
    pub fn apply(&self, wb: &mut Workbook) -> Result<(), String> {
        let mut trial = wb.clone();
        self.changes.apply(&mut trial)?;
        for table in &self.tables {
            define_table(&mut trial, table.clone())?;
        }
        for query in &self.queries {
            save_query(&mut trial, query.clone())?;
        }
        trial.recalc();
        *wb = trial;
        Ok(())
    }

    pub fn summary(&self) -> String {
        format!("{} table(s), {} row(s), {} saved query(ies)", self.changes.new_sheets.len(), self.rows, self.queries.len())
    }
}

/// A table as read from a file, before it gets a sheet.
pub(crate) struct Source {
    pub name: String,
    pub columns: Vec<DbColumnDef>,
    pub primary_key: Vec<String>,
    /// cell input texts
    pub rows: Vec<Vec<String>>,
}

pub(crate) struct Link {
    pub name: String,
    pub child: String,
    pub columns: Vec<String>,
    pub parent: String,
    pub ref_columns: Vec<String>,
    pub on_delete: FkAction,
    pub on_update: FkAction,
}

/// Gives every table a sheet and rewrites the relationships to the sheet names.
pub(crate) fn assemble(wb: &Workbook, mut sources: Vec<Source>, links: Vec<Link>, mut out: Imported) -> Result<Imported, String> {
    let cells: usize = sources.iter().map(|s| (s.rows.len() + 1) * s.columns.len()).sum();
    if cells > MAX_CHANGE_CELLS {
        return Err(format!("the database is too large ({cells} cells; the limit is {MAX_CHANGE_CELLS})"));
    }
    // a declared type is kept only when every value fits it
    for source in &mut sources {
        for (c, column) in source.columns.iter_mut().enumerate() {
            if column.ty != StrongType::Any
                && column.ty != StrongType::String
                && source.rows.iter().any(|r| !r[c].is_empty() && parse_typed(&r[c], column.ty, None).is_err())
            {
                column.ty = StrongType::Any;
            }
        }
    }
    let mut names: Vec<(String, String)> = Vec::new();
    for source in &sources {
        let sheet = out.changes.unused_sheet_name(wb, &source.name);
        if sheet != source.name {
            out.notes.push(format!("table '{}' was imported as sheet '{sheet}' (queries using the old name need editing)", source.name));
        }
        out.changes.new_sheets.push(sheet.clone());
        names.push((source.name.clone(), sheet));
    }
    let sheet_of = |name: &str| names.iter().find(|n| n.0.eq_ignore_ascii_case(name)).map(|n| n.1.clone());
    for (source, (_, sheet)) in sources.into_iter().zip(&names) {
        for (c, column) in source.columns.iter().enumerate() {
            out.changes.write(sheet, CellCoord::new(0, c as u32), &Value::text(column.name.clone()));
        }
        if !source.columns.is_empty() {
            let header = Area::new(CellCoord::new(0, 0), CellCoord::new(0, source.columns.len() as u32 - 1));
            out.changes.styles.push((sheet.clone(), header, CellStyle { bold: true, ..Default::default() }));
        }
        for (r, row) in source.rows.iter().enumerate() {
            for (c, text) in row.iter().enumerate() {
                if !text.is_empty() {
                    out.changes.write_input(sheet, CellCoord::new(r as u64 + 1, c as u32), text.clone());
                }
            }
        }
        out.rows += source.rows.len();
        let foreign_keys = links
            .iter()
            .filter(|l| l.child.eq_ignore_ascii_case(&source.name))
            .filter_map(|l| {
                Some(ForeignKey {
                    name: l.name.clone(),
                    columns: l.columns.clone(),
                    ref_sheet: sheet_of(&l.parent)?,
                    ref_columns: l.ref_columns.clone(),
                    on_delete: l.on_delete,
                    on_update: l.on_update,
                })
            })
            .collect();
        if !source.columns.is_empty() {
            out.tables.push(TableDef { sheet: sheet.clone(), columns: source.columns, primary_key: source.primary_key, foreign_keys });
        }
    }
    Ok(out)
}

pub(crate) fn column(name: &str, ty: StrongType) -> DbColumnDef {
    DbColumnDef { name: name.to_string(), ty, not_null: false, unique: false, default_value: String::new(), auto_number: false }
}

/// The input of a text field. An empty text is not Null: it is stored as an empty text cell.
pub(crate) fn text_input(s: &str) -> String {
    if s.is_empty() {
        return "'".into();
    }
    input_text(&Value::text(s))
}

fn check_size(path: &Path) -> Result<(), String> {
    let size = std::fs::metadata(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?.len();
    if size > MAX_FILE_BYTES {
        return Err("the database file is larger than 512 MB".into());
    }
    Ok(())
}

/// Reads an Access or SQLite file, chosen by its first bytes.
pub fn import_database(wb: &Workbook, path: &Path, password: Option<&str>) -> Result<Imported, String> {
    use std::io::Read;
    check_size(path)?;
    let mut head = [0u8; 16];
    let mut file = std::fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    file.read_exact(&mut head).map_err(|_| "the file is too short to be a database".to_string())?;
    drop(file);
    if &head == b"SQLite format 3\0" {
        crate::sqlite_file::import_sqlite(wb, path)
    } else if head[..4] == [0, 1, 0, 0] {
        import_access(wb, path, password)
    } else {
        Err("not an Access (.accdb / .mdb) or SQLite database".into())
    }
}

/// Reads an Access database. A damaged file gives an error, never a crash.
pub fn import_access(wb: &Workbook, path: &Path, password: Option<&str>) -> Result<Imported, String> {
    check_size(path)?;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read_access(wb, path, password)))
        .unwrap_or_else(|_| Err("the Access file is damaged or uses a feature that cannot be read".into()))
}

fn access_date(days: f64) -> String {
    if !days.is_finite() || days.abs() > 3_000_000.0 {
        return String::new();
    }
    let mut day = days.trunc() as i64 + IsoDate::ymd(1899, 12, 30).to_days();
    let mut secs = (days.fract().abs() * 86_400.0).round() as i64;
    if secs >= 86_400 {
        day += 1;
        secs = 0;
    }
    let date = if secs == 0 { IsoDate::from_days(day) } else { IsoDate::from_days_secs(day, secs) };
    date.to_string()
}

fn access_input(v: &jetdb::Value) -> String {
    use jetdb::Value as V;
    match v {
        V::Null => String::new(),
        V::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        V::Byte(x) => x.to_string(),
        V::Int(x) => x.to_string(),
        V::Long(x) => x.to_string(),
        V::BigInt(x) => x.to_string(),
        V::Float(x) => format_roundtrip(f64::from(*x)),
        V::Double(x) => format_roundtrip(*x),
        V::Money(s) | V::Numeric(s) => s.clone(),
        V::Timestamp(days) => access_date(*days),
        V::Text(s) | V::Guid(s) => text_input(s),
        V::Binary(b) => format!("<binary {} bytes>", b.len()),
        V::DateTimeExtended(s) => s.split('.').next().unwrap_or(s).to_string(),
        #[allow(unreachable_patterns)]
        _ => String::new(),
    }
}

fn access_type(t: jetdb::ColumnType) -> StrongType {
    use jetdb::ColumnType as T;
    match t {
        T::Boolean => StrongType::Bool,
        T::Byte | T::Int | T::Long | T::BigInt => StrongType::Int64,
        T::Money | T::Numeric => StrongType::Decimal128,
        T::Float | T::Double => StrongType::Double,
        T::Timestamp | T::DateTimeExtended => StrongType::IsoDate,
        T::Text | T::Memo | T::Guid => StrongType::String,
        _ => StrongType::Any,
    }
}

/// The `Required` and `DefaultValue` settings of the columns. Access keeps them as properties of the
/// table, not in the flags of the column.
fn column_rules(columns: &mut [DbColumnDef], entry: &jetdb::CatalogEntry, text: jetdb::TextEncoding, notes: &mut Vec<String>) -> Result<(), String> {
    let properties = jetdb::entry_properties(entry, text).map_err(|e| e.to_string())?;
    for p in properties.maps.iter().filter(|m| m.map_type == jetdb::prop::PropMapType::Default).flat_map(|m| &m.properties) {
        if let ("ValidationRule", jetdb::Value::Text(t)) = (p.name.as_str(), &p.value) {
            if !t.trim().is_empty() {
                notes.push(format!("{}: the validation rule of the table ({}) was not imported", entry.name, t.trim()));
            }
        }
    }
    for map in properties.maps.iter().filter(|m| m.map_type == jetdb::prop::PropMapType::Column) {
        let Some(column) = columns.iter_mut().find(|c| c.name.eq_ignore_ascii_case(&map.name)) else { continue };
        for p in &map.properties {
            match (p.name.as_str(), &p.value) {
                ("Required", jetdb::Value::Bool(true)) => column.not_null = true,
                ("DefaultValue", jetdb::Value::Text(t)) if !t.trim().is_empty() => match plain_default(t, column.ty) {
                    Some(value) => column.default_value = value,
                    None => notes.push(format!(
                        "{}: the default value of '{}' ({}) is calculated by Access and was not imported",
                        entry.name,
                        column.name,
                        t.trim()
                    )),
                },
                ("ValidationRule", jetdb::Value::Text(t)) if !t.trim().is_empty() => {
                    notes.push(format!("{}: the validation rule of '{}' ({}) was not imported", entry.name, column.name, t.trim()));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// A default that is a plain number, text or Yes/No; `=Date()` and the like give `None`.
fn plain_default(text: &str, ty: StrongType) -> Option<String> {
    let t = text.trim();
    let t = t.strip_prefix('=').unwrap_or(t).trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        let inner = &t[1..t.len() - 1];
        // `"a" & "b"` is an expression; a doubled quote is part of the text
        return (!inner.replace("\"\"", "").contains('"')).then(|| inner.replace("\"\"", "\""));
    }
    if t.parse::<f64>().is_ok_and(f64::is_finite) {
        return Some(if ty == StrongType::Bool { if t == "0" { "FALSE" } else { "TRUE" }.into() } else { t.to_string() });
    }
    match t.to_ascii_lowercase().as_str() {
        "yes" | "true" | "on" => Some("TRUE".into()),
        "no" | "false" | "off" => Some("FALSE".into()),
        _ => None,
    }
}

fn read_access(wb: &Workbook, path: &Path, password: Option<&str>) -> Result<Imported, String> {
    let fail = |e: jetdb::FileError| format!("cannot read the Access file: {e}");
    let mut reader = jetdb::PageReader::open_with_password(path, password).map_err(fail)?;
    let catalog = jetdb::read_catalog(&mut reader).map_err(fail)?;
    let mut out = Imported::default();
    let mut sources = Vec::new();
    let mut cells = 0usize;
    for entry in catalog.iter().filter(|e| e.object_type == jetdb::ObjectType::Table && !e.is_system_or_hidden()) {
        let def = jetdb::read_table_def(&mut reader, &entry.name, entry.table_page).map_err(fail)?;
        if def.columns.is_empty() {
            continue;
        }
        let keep: Vec<usize> = (0..def.columns.len()).filter(|&i| def.columns[i].flags & jetdb::column_flags::HIDDEN == 0).collect();
        cells = cells.saturating_add((def.num_rows as usize).saturating_mul(keep.len()));
        if cells > MAX_CHANGE_CELLS {
            return Err(format!("the database is too large (the limit is {MAX_CHANGE_CELLS} cells)"));
        }
        let mut columns: Vec<DbColumnDef> = keep.iter().map(|&i| column(&def.columns[i].name, access_type(def.columns[i].col_type))).collect();
        if let Err(e) = column_rules(&mut columns, entry, reader.text_encoding(), &mut out.notes) {
            out.notes.push(format!("{}: which columns are required could not be read ({e}), so they accept empty values", entry.name));
        }
        for (column, &i) in columns.iter_mut().zip(&keep) {
            column.auto_number = def.columns[i].is_auto_number() && column.ty == StrongType::Int64;
        }
        let name_of = |num: u16| def.columns.iter().find(|c| c.col_num == num).map(|c| c.name.clone());
        let mut primary_key = Vec::new();
        for index in &def.indexes {
            let names: Vec<String> = index.columns.iter().filter_map(|c| name_of(c.col_num)).collect();
            if index.index_type == jetdb::index_type::PRIMARY {
                primary_key = names;
            } else if index.index_type == jetdb::index_type::ORDINARY && index.flags & jetdb::index_flags::UNIQUE != 0 && names.len() == 1 {
                for c in columns.iter_mut().filter(|c| c.name == names[0]) {
                    c.unique = true;
                }
            }
        }
        for c in columns.iter_mut().filter(|c| primary_key.contains(&c.name)) {
            c.not_null = true;
            c.unique = primary_key.len() == 1;
        }
        let read = jetdb::read_table_rows(&mut reader, &def).map_err(fail)?;
        if read.skipped_rows > 0 {
            out.notes.push(format!("{}: {} damaged row(s) were skipped", entry.name, read.skipped_rows));
        }
        let rows: Vec<Vec<String>> = read.rows.iter().map(|row| keep.iter().map(|&i| row.get(i).map_or_else(String::new, access_input)).collect()).collect();
        for (c, column) in columns.iter().enumerate().filter(|(_, column)| column.not_null) {
            // Access checks a rule only when a record is written, so older records may break it
            let empty = rows.iter().filter(|r| r[c].is_empty()).count();
            if empty > 0 {
                out.notes.push(format!("{}: {empty} row(s) have no value in the required column '{}'", entry.name, column.name));
            }
        }
        sources.push(Source { name: entry.name.clone(), columns, primary_key, rows });
    }
    let mut links = Vec::new();
    for r in jetdb::read_relationships(&mut reader).map_err(fail)? {
        if !r.has_referential_integrity() {
            out.notes.push(format!("relationship '{}' does not enforce referential integrity and was not imported", r.name));
            continue;
        }
        let action = |bit: u32| if r.flags & bit != 0 { FkAction::Cascade } else { FkAction::Restrict };
        links.push(Link {
            name: r.name.clone(),
            child: r.from_table.clone(),
            columns: r.columns.iter().map(|c| c.from_column.clone()).collect(),
            parent: r.to_table.clone(),
            ref_columns: r.columns.iter().map(|c| c.to_column.clone()).collect(),
            on_delete: action(jetdb::relationship_flags::CASCADE_DELETE),
            on_update: action(jetdb::relationship_flags::CASCADE_UPDATE),
        });
    }
    match jetdb::read_queries(&mut reader) {
        Ok(queries) => {
            for q in queries.iter().filter(|q| !q.name.starts_with('~')) {
                if matches!(q.query_type, jetdb::QueryType::Passthrough | jetdb::QueryType::Ddl) {
                    out.notes.push(format!("query '{}' (pass-through or data definition) was not imported", q.name));
                    continue;
                }
                let sql = jetdb::query_to_sql(q).trim().trim_end_matches(';').trim().to_string();
                if sql.is_empty() {
                    continue;
                }
                if q.incomplete {
                    out.notes.push(format!("query '{}' may be incomplete", q.name));
                }
                out.queries.push(SavedQuery { name: q.name.clone(), sql, description: format!("Access {:?}", q.query_type) });
            }
        }
        Err(e) => out.notes.push(format!("the stored queries could not be read: {e}")),
    }
    assemble(wb, sources, links, out)
}
