//! Relational database schema stored in `Workbook.extensions["db"]`, referential & key
//! integrity checker, saved queries, shared `FormSpec` record forms (add / edit / delete) and
//! the pivot/chart report generator.

use crate::write::{stage_sql_write, StagedWriteOutcome};
use aegis_core::json::Json;
use aegis_core::packages::ExtensionSlot;
use aegis_core::pivot::{PivotOp, PivotTable};
use aegis_core::present::{Area, Chart, ChartKind};
use aegis_core::value::parse_typed;
use aegis_core::{CellCoord, StrongType, Value, Workbook};
use aegis_packages::forms::{FormField, FormSpec, FormSubmission};
use std::collections::HashSet;

pub const DB_EXT_KEY: &str = "db";
pub const DB_EXT_VERSION: &str = "1.0";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FkAction {
    #[default]
    Restrict,
    Cascade,
    SetNull,
}

impl FkAction {
    pub fn as_str(self) -> &'static str {
        match self {
            FkAction::Restrict => "RESTRICT",
            FkAction::Cascade => "CASCADE",
            FkAction::SetNull => "SET NULL",
        }
    }

    pub fn parse(s: &str) -> FkAction {
        match s.trim().to_ascii_uppercase().as_str() {
            "CASCADE" => FkAction::Cascade,
            "SET NULL" | "SET_NULL" => FkAction::SetNull,
            _ => FkAction::Restrict,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbColumnDef {
    pub name: String,
    pub ty: StrongType,
    pub not_null: bool,
    pub unique: bool,
    pub default_value: String,
    /// an AutoNumber: new records without a value get the next number
    pub auto_number: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_sheet: String,
    pub ref_columns: Vec<String>,
    pub on_delete: FkAction,
    /// what happens to this table when the referenced key changes
    pub on_update: FkAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableDef {
    pub sheet: String,
    pub columns: Vec<DbColumnDef>,
    pub primary_key: Vec<String>,
    pub foreign_keys: Vec<ForeignKey>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedQuery {
    pub name: String,
    pub sql: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DbSchema {
    pub tables: Vec<TableDef>,
    pub queries: Vec<SavedQuery>,
}

impl DbSchema {
    pub fn table(&self, sheet: &str) -> Option<&TableDef> {
        self.tables.iter().find(|t| t.sheet.eq_ignore_ascii_case(sheet))
    }

    pub fn query(&self, name: &str) -> Option<&SavedQuery> {
        self.queries.iter().find(|q| q.name.eq_ignore_ascii_case(name))
    }

    pub fn to_json(&self) -> Json {
        let s = |v: &str| Json::Str(v.to_string());
        let tables: Vec<Json> = self
            .tables
            .iter()
            .map(|t| {
                let cols: Vec<Json> = t
                    .columns
                    .iter()
                    .map(|c| {
                        let mut fields = vec![
                            ("name".into(), s(&c.name)),
                            ("type".into(), s(c.ty.as_str())),
                            ("not_null".into(), Json::Bool(c.not_null)),
                            ("unique".into(), Json::Bool(c.unique)),
                            ("default".into(), s(&c.default_value)),
                        ];
                        if c.auto_number {
                            fields.push(("auto_number".into(), Json::Bool(true)));
                        }
                        Json::Obj(fields)
                    })
                    .collect();
                let fks: Vec<Json> = t
                    .foreign_keys
                    .iter()
                    .map(|fk| {
                        Json::Obj(vec![
                            ("name".into(), s(&fk.name)),
                            ("columns".into(), Json::Arr(fk.columns.iter().map(|c| s(c)).collect())),
                            ("ref_sheet".into(), s(&fk.ref_sheet)),
                            ("ref_columns".into(), Json::Arr(fk.ref_columns.iter().map(|c| s(c)).collect())),
                            ("on_delete".into(), s(fk.on_delete.as_str())),
                            ("on_update".into(), s(fk.on_update.as_str())),
                        ])
                    })
                    .collect();
                Json::Obj(vec![
                    ("sheet".into(), s(&t.sheet)),
                    ("columns".into(), Json::Arr(cols)),
                    ("primary_key".into(), Json::Arr(t.primary_key.iter().map(|c| s(c)).collect())),
                    ("foreign_keys".into(), Json::Arr(fks)),
                ])
            })
            .collect();
        let queries: Vec<Json> = self
            .queries
            .iter()
            .map(|q| Json::Obj(vec![("name".into(), s(&q.name)), ("sql".into(), s(&q.sql)), ("description".into(), s(&q.description))]))
            .collect();
        Json::Obj(vec![("tables".into(), Json::Arr(tables)), ("queries".into(), Json::Arr(queries))])
    }

    pub fn from_json(j: &Json) -> DbSchema {
        let mut out = DbSchema::default();
        for t in j.get("tables").and_then(Json::as_arr).unwrap_or(&[]) {
            let Some(sheet) = t.str_of("sheet") else { continue };
            let columns: Vec<DbColumnDef> = t
                .get("columns")
                .and_then(Json::as_arr)
                .unwrap_or(&[])
                .iter()
                .filter_map(|c| {
                    let name = c.str_of("name")?.to_string();
                    let ty = c.str_of("type").and_then(StrongType::parse).unwrap_or(StrongType::Any);
                    let not_null = c.get("not_null").and_then(Json::as_bool).unwrap_or(false);
                    let unique = c.get("unique").and_then(Json::as_bool).unwrap_or(false);
                    let default_value = c.str_of("default").unwrap_or("").to_string();
                    let auto_number = c.get("auto_number").and_then(Json::as_bool).unwrap_or(false);
                    Some(DbColumnDef { name, ty, not_null, unique, default_value, auto_number })
                })
                .collect();
            let primary_key: Vec<String> =
                t.get("primary_key").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(str::to_string).collect();
            let foreign_keys: Vec<ForeignKey> = t
                .get("foreign_keys")
                .and_then(Json::as_arr)
                .unwrap_or(&[])
                .iter()
                .filter_map(|fk| {
                    let name = fk.str_of("name").unwrap_or("fk").to_string();
                    let columns: Vec<String> = fk.get("columns").and_then(Json::as_arr)?.iter().filter_map(Json::as_str).map(str::to_string).collect();
                    let ref_sheet = fk.str_of("ref_sheet")?.to_string();
                    let ref_columns: Vec<String> = fk.get("ref_columns").and_then(Json::as_arr)?.iter().filter_map(Json::as_str).map(str::to_string).collect();
                    let on_delete = FkAction::parse(fk.str_of("on_delete").unwrap_or("RESTRICT"));
                    let on_update = FkAction::parse(fk.str_of("on_update").unwrap_or("RESTRICT"));
                    Some(ForeignKey { name, columns, ref_sheet, ref_columns, on_delete, on_update })
                })
                .collect();
            out.tables.push(TableDef { sheet: sheet.to_string(), columns, primary_key, foreign_keys });
        }
        for q in j.get("queries").and_then(Json::as_arr).unwrap_or(&[]) {
            if let (Some(name), Some(sql)) = (q.str_of("name"), q.str_of("sql")) {
                out.queries.push(SavedQuery { name: name.to_string(), sql: sql.to_string(), description: q.str_of("description").unwrap_or("").to_string() });
            }
        }
        out
    }
}

/// Loads the `DbSchema` stored in `wb.extensions["db"]` (empty if none).
pub fn load_schema(wb: &Workbook) -> DbSchema {
    wb.extensions.get(DB_EXT_KEY).and_then(|slot| slot.data_json().ok()).map(|j| DbSchema::from_json(&j)).unwrap_or_default()
}

/// Saves `schema` into `wb.extensions["db"]` (survives round-trips even without the DB package).
pub fn save_schema(wb: &mut Workbook, schema: &DbSchema) {
    wb.extensions.insert(DB_EXT_KEY.to_string(), ExtensionSlot::new(DB_EXT_VERSION, schema.to_json()));
}

/// Designates a sheet as a relational DB table, creating the sheet if needed, applying column
/// names/types to `Sheet.columns` and row 0 headers, and persisting `TableDef` in `extensions["db"]`.
pub fn define_table(wb: &mut Workbook, def: TableDef) -> Result<(), String> {
    if def.columns.is_empty() {
        return Err("table must define at least one column".into());
    }
    if wb.sheet(&def.sheet).is_none() {
        wb.add_sheet(&def.sheet)?;
    }
    for pk in &def.primary_key {
        if !def.columns.iter().any(|c| c.name.eq_ignore_ascii_case(pk)) {
            return Err(format!("primary key column '{pk}' not found in table '{}'", def.sheet));
        }
    }
    for fk in &def.foreign_keys {
        if fk.columns.is_empty() || fk.columns.len() != fk.ref_columns.len() {
            return Err(format!("foreign key '{}' column counts must match", fk.name));
        }
        for c in &fk.columns {
            if !def.columns.iter().any(|dc| dc.name.eq_ignore_ascii_case(c)) {
                return Err(format!("foreign key '{}' references missing local column '{c}'", fk.name));
            }
        }
    }
    // A CSV import keeps its names in the column settings: make room for the header row a table
    // needs instead of taking the first record for it.
    if wb.sheet(&def.sheet).is_some_and(|s| s.schema_header().is_some()) {
        wb.insert_title_row(&def.sheet)?;
    }
    // Synchronize sheet column names & header row (row 0)
    for (ci, col) in def.columns.iter().enumerate() {
        let ci = ci as u32;
        if let Some(sh) = wb.sheet_mut(&def.sheet) {
            let cs = sh.column_mut(ci);
            cs.name = col.name.clone();
            // Row 0 holds text header labels, so keep StrongType::Any on the raw sheet column while
            // enforcing `col.ty` strictly on data rows (rows >= 1) during DB checks & writes!
            if sh.value(CellCoord::new(0, ci)).is_empty() {
                sh.put_value(CellCoord::new(0, ci), col.name.clone(), Value::text(col.name.clone()));
            }
        }
    }
    let mut schema = load_schema(wb);
    schema.tables.retain(|t| !t.sheet.eq_ignore_ascii_case(&def.sheet));
    schema.tables.push(def);
    save_schema(wb, &schema);
    Ok(())
}

/// Follow a sheet rename without reapplying the table header to existing data.
pub fn rename_table_references(wb: &mut Workbook, old: &str, new: &str) {
    let mut schema = load_schema(wb);
    let mut changed = false;
    for table in &mut schema.tables {
        if table.sheet.eq_ignore_ascii_case(old) {
            table.sheet = new.into();
            changed = true;
        }
        for fk in &mut table.foreign_keys {
            if fk.ref_sheet.eq_ignore_ascii_case(old) {
                fk.ref_sheet = new.into();
                changed = true;
            }
        }
    }
    if changed {
        save_schema(wb, &schema);
        wb.recalc();
    }
}

/// Drop only the table definition. Keep the sheet, headers and saved queries.
pub fn unregister_table(wb: &mut Workbook, sheet: &str) -> Result<(), String> {
    let mut schema = load_schema(wb);
    if schema.table(sheet).is_none() {
        return Err("현재 시트는 DB 표가 아닙니다.".into());
    }
    if let Some(dependent) =
        schema.tables.iter().find(|t| !t.sheet.eq_ignore_ascii_case(sheet) && t.foreign_keys.iter().any(|fk| fk.ref_sheet.eq_ignore_ascii_case(sheet)))
    {
        return Err(format!("'{}' 표에서 이 시트를 참조합니다. 해당 표의 외래 키 관계를 먼저 해제하세요.", dependent.sheet));
    }
    schema.tables.retain(|t| !t.sheet.eq_ignore_ascii_case(sheet));
    if schema.tables.is_empty() && schema.queries.is_empty() {
        wb.extensions.remove(DB_EXT_KEY);
    } else {
        save_schema(wb, &schema);
    }
    wb.recalc();
    Ok(())
}

/// Saves or updates a named SQL query in `extensions["db"]`.
pub fn save_query(wb: &mut Workbook, query: SavedQuery) -> Result<(), String> {
    if query.name.trim().is_empty() || query.sql.trim().is_empty() {
        return Err("saved query requires a name and SQL text".into());
    }
    let mut schema = load_schema(wb);
    schema.queries.retain(|q| !q.name.eq_ignore_ascii_case(&query.name));
    schema.queries.push(query);
    save_schema(wb, &schema);
    Ok(())
}

// ---- Referential & Key Integrity Checker -------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrityViolation {
    pub table: String,
    /// 1-based spreadsheet row (2 = first data row)
    pub row: u64,
    pub constraint: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IntegrityReport {
    pub ok: bool,
    pub tables_checked: usize,
    pub rows_checked: u64,
    pub violations: Vec<IntegrityViolation>,
}

/// Maps a column name to its 0-based index in `table` (checking row 0 headers first, then schema order).
pub fn table_col_index(wb: &Workbook, table: &TableDef, col_name: &str) -> Option<u32> {
    if let Some(sh) = wb.sheet(&table.sheet) {
        let mut found: Option<u32> = None;
        sh.for_values_in(0, 0, 0, u32::MAX, &mut |at, v| {
            if found.is_none_or(|c| at.col < c) && v.display().eq_ignore_ascii_case(col_name) {
                found = Some(at.col);
            }
        });
        if found.is_some() {
            return found;
        }
        for (i, cs) in sh.columns.iter().enumerate() {
            if cs.name.eq_ignore_ascii_case(col_name) {
                return Some(i as u32);
            }
        }
    }
    table.columns.iter().position(|c| c.name.eq_ignore_ascii_case(col_name)).map(|i| i as u32)
}

pub(crate) fn data_rows(wb: &Workbook, sheet_name: &str, ncols: u32) -> Vec<u64> {
    let Some(sh) = wb.sheet(sheet_name) else { return Vec::new() };
    let (used_r, _) = sh.used_size();
    let mut rows = Vec::new();
    for r in 1..used_r {
        if (0..ncols).any(|c| !sh.value(CellCoord::new(r, c)).is_empty()) {
            rows.push(r);
        }
    }
    rows
}

pub(crate) fn key_tuple(wb: &Workbook, sheet_name: &str, row: u64, cols: &[u32]) -> (Vec<String>, bool) {
    let Some(sh) = wb.sheet(sheet_name) else { return (Vec::new(), true) };
    let mut vals = Vec::with_capacity(cols.len());
    let mut any_empty = false;
    for &c in cols {
        let v = sh.value(CellCoord::new(row, c));
        if v.is_empty() {
            any_empty = true;
            vals.push(String::new());
        } else {
            vals.push(v.display());
        }
    }
    (vals, any_empty)
}

/// Checks column types, NOT NULL, UNIQUE, PRIMARY KEY and FOREIGN KEY integrity across all
/// (or one filtered) DB tables in `wb`.
pub fn check_integrity(wb: &Workbook, filter_table: Option<&str>) -> IntegrityReport {
    let schema = load_schema(wb);
    let mut rep = IntegrityReport { ok: true, ..Default::default() };

    for table in &schema.tables {
        if let Some(f) = filter_table {
            if !table.sheet.eq_ignore_ascii_case(f) {
                continue;
            }
        }
        let Some(sh) = wb.sheet(&table.sheet) else {
            rep.violations.push(IntegrityViolation {
                table: table.sheet.clone(),
                row: 0,
                constraint: "TABLE".into(),
                message: format!("table sheet '{}' does not exist", table.sheet),
            });
            continue;
        };
        rep.tables_checked += 1;
        let ncols = table.columns.len() as u32;
        let rows = data_rows(wb, &table.sheet, ncols.max(sh.used_size().1));
        rep.rows_checked += rows.len() as u64;

        // 1. Column types, NOT NULL, UNIQUE
        for col in &table.columns {
            let Some(ci) = table_col_index(wb, table, &col.name) else { continue };
            if sh.is_encrypted(ci) {
                continue;
            }
            let mut seen: HashSet<String> = HashSet::new();
            for &r in &rows {
                let v = sh.value(CellCoord::new(r, ci));
                if v.is_empty() {
                    if col.not_null {
                        rep.violations.push(IntegrityViolation {
                            table: table.sheet.clone(),
                            row: r + 1,
                            constraint: format!("NOT NULL({})", col.name),
                            message: format!("{}!{} row {}: '{}' cannot be empty", table.sheet, col.name, r + 1, col.name),
                        });
                    }
                    continue;
                }
                if col.ty != StrongType::Any {
                    let raw = v.storage_string();
                    if parse_typed(&raw, col.ty, None).is_err() {
                        rep.violations.push(IntegrityViolation {
                            table: table.sheet.clone(),
                            row: r + 1,
                            constraint: format!("TYPE({}:{})", col.name, col.ty.as_str()),
                            message: format!("row {}: '{}' value '{}' does not match type {}", r + 1, col.name, v.display(), col.ty.as_str()),
                        });
                    }
                }
                if col.unique && !(table.primary_key.len() == 1 && table.primary_key[0].eq_ignore_ascii_case(&col.name)) {
                    let key = v.display();
                    if !seen.insert(key.clone()) {
                        rep.violations.push(IntegrityViolation {
                            table: table.sheet.clone(),
                            row: r + 1,
                            constraint: format!("UNIQUE({})", col.name),
                            message: format!("row {}: duplicate value '{}' in unique column '{}'", r + 1, key, col.name),
                        });
                    }
                }
            }
        }

        // 2. Primary Key (NOT NULL + UNIQUE across composite tuple)
        if !table.primary_key.is_empty() {
            let pk_cols: Vec<u32> = table.primary_key.iter().filter_map(|c| table_col_index(wb, table, c)).collect();
            if pk_cols.len() == table.primary_key.len() {
                let mut seen_pk: HashSet<Vec<String>> = HashSet::new();
                for &r in &rows {
                    let (tuple, any_empty) = key_tuple(wb, &table.sheet, r, &pk_cols);
                    if any_empty {
                        rep.violations.push(IntegrityViolation {
                            table: table.sheet.clone(),
                            row: r + 1,
                            constraint: format!("PK({})", table.primary_key.join(",")),
                            message: format!("row {}: primary key ({}) contains NULL/empty", r + 1, table.primary_key.join(", ")),
                        });
                    } else if !seen_pk.insert(tuple.clone()) {
                        rep.violations.push(IntegrityViolation {
                            table: table.sheet.clone(),
                            row: r + 1,
                            constraint: format!("PK({})", table.primary_key.join(",")),
                            message: format!("row {}: duplicate primary key ({})", r + 1, tuple.join(", ")),
                        });
                    }
                }
            }
        }

        // 3. Foreign Keys
        for fk in &table.foreign_keys {
            let local_cols: Vec<u32> = fk.columns.iter().filter_map(|c| table_col_index(wb, table, c)).collect();
            let Some(parent_table) = schema.table(&fk.ref_sheet) else {
                rep.violations.push(IntegrityViolation {
                    table: table.sheet.clone(),
                    row: 0,
                    constraint: format!("FK({})", fk.name),
                    message: format!("referenced table '{}' is not defined", fk.ref_sheet),
                });
                continue;
            };
            let parent_cols: Vec<u32> = fk.ref_columns.iter().filter_map(|c| table_col_index(wb, parent_table, c)).collect();
            if local_cols.len() != fk.columns.len() || parent_cols.len() != fk.ref_columns.len() {
                continue;
            }
            let parent_rows = data_rows(wb, &parent_table.sheet, parent_table.columns.len() as u32);
            let mut parent_keys: HashSet<Vec<String>> = HashSet::new();
            for pr in parent_rows {
                let (pt, empty) = key_tuple(wb, &parent_table.sheet, pr, &parent_cols);
                if !empty {
                    parent_keys.insert(pt);
                }
            }
            for &r in &rows {
                let (lt, any_empty) = key_tuple(wb, &table.sheet, r, &local_cols);
                // SQL standard: NULL foreign key values are permitted unless NOT NULL is set
                if any_empty {
                    continue;
                }
                if !parent_keys.contains(&lt) {
                    rep.violations.push(IntegrityViolation {
                        table: table.sheet.clone(),
                        row: r + 1,
                        constraint: format!("FK({})", fk.name),
                        message: format!(
                            "row {}: ({}) = ({}) not found in {}.({})",
                            r + 1,
                            fk.columns.join(", "),
                            lt.join(", "),
                            fk.ref_sheet,
                            fk.ref_columns.join(", ")
                        ),
                    });
                }
            }
        }
    }
    rep.ok = rep.violations.is_empty();
    rep
}

// ---- Shared Input Form (`FormSpec`) for Table Records ------------------------------------------

/// Builds a declarative [`FormSpec`] for inserting a new record into `table_sheet`.
/// Foreign-key columns automatically become drop-down choices populated from the parent table!
pub fn record_input_form(wb: &Workbook, table_sheet: &str) -> Result<FormSpec, String> {
    let schema = load_schema(wb);
    let table = schema.table(table_sheet).ok_or_else(|| format!("'{table_sheet}' is not registered as a DB table"))?;
    let mut fields = vec![FormField::Info {
        text: format!(
            "표 '{}'에 새 레코드를 추가합니다 (기본 키: {}).\n제출 시 형식·기본 키·외래 키 무결성을 검사하고 초안 브랜치에 올립니다.",
            table.sheet,
            if table.primary_key.is_empty() { "없음".to_string() } else { table.primary_key.join(", ") }
        ),
    }];

    for col in &table.columns {
        let is_pk = table.primary_key.iter().any(|p| p.eq_ignore_ascii_case(&col.name));
        let req_mark = if col.auto_number {
            " [자동 번호: 비워 두면 매김]"
        } else if is_pk {
            " [PK]"
        } else if col.not_null {
            " *"
        } else {
            ""
        };
        let label = format!("{}{} ({})", col.name, req_mark, col.ty.as_str());

        // Single-column foreign key -> dropdown of valid parent values
        if let Some(fk) = table.foreign_keys.iter().find(|fk| fk.columns.len() == 1 && fk.columns[0].eq_ignore_ascii_case(&col.name)) {
            let mut choices = Vec::new();
            if !col.not_null && !is_pk {
                choices.push(String::new());
            }
            if let Some(parent) = schema.table(&fk.ref_sheet) {
                if let Some(pci) = table_col_index(wb, parent, &fk.ref_columns[0]) {
                    let mut seen = HashSet::new();
                    for pr in data_rows(wb, &parent.sheet, parent.columns.len() as u32) {
                        if let Some(sh) = wb.sheet(&parent.sheet) {
                            if sh.is_encrypted(pci) {
                                break;
                            }
                            let val = sh.value(CellCoord::new(pr, pci)).display();
                            if !val.is_empty() && seen.insert(val.clone()) {
                                choices.push(val);
                            }
                        }
                    }
                }
            }
            if !choices.is_empty() {
                fields.push(FormField::Choice { key: col.name.clone(), label: format!("{label} → {}", fk.ref_sheet), items: choices, default: 0 });
                continue;
            }
        }
        if col.ty == StrongType::Bool {
            fields.push(FormField::Check { key: col.name.clone(), label, default: col.default_value.eq_ignore_ascii_case("true") });
        } else {
            fields.push(FormField::Text { key: col.name.clone(), label, default: col.default_value.clone(), password: false });
        }
    }

    Ok(FormSpec { title: format!("DB 레코드 입력 — {}", table.sheet), ok_label: "초안으로 추가".into(), fields })
}

/// In Access SQL double quotes hold text.
fn quote_name(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// The SQL literals of a submitted form, in the order of the table's columns.
fn literals(table: &TableDef, submission: &FormSubmission) -> Vec<String> {
    table
        .columns
        .iter()
        .map(|col| match submission.values.get(&col.name) {
            Some(Json::Bool(b)) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            Some(Json::Str(s)) if !s.trim().is_empty() => format!("'{}'", s.replace('\'', "''")),
            Some(Json::Int(i)) => i.to_string(),
            Some(Json::Num(x)) => x.to_string(),
            _ => "NULL".to_string(),
        })
        .collect()
}

fn registered<'a>(schema: &'a DbSchema, table_sheet: &str) -> Result<&'a TableDef, String> {
    schema.table(table_sheet).ok_or_else(|| format!("'{table_sheet}' is not registered as a DB table"))
}

/// Converts a submitted [`FormSubmission`] into an `INSERT INTO` statement and stages it as a
/// validated draft branch.
pub fn stage_form_insert(wb: &mut Workbook, table_sheet: &str, submission: &FormSubmission, author: &str) -> Result<StagedWriteOutcome, String> {
    let schema = load_schema(wb);
    let table = registered(&schema, table_sheet)?;
    let cols: Vec<String> = table.columns.iter().map(|c| quote_name(&c.name)).collect();
    let sql = format!("INSERT INTO {} ({}) VALUES ({})", quote_name(&table.sheet), cols.join(", "), literals(table, submission).join(", "));
    stage_sql_write(wb, &sql, author)
}

/// The record on a sheet row (0-based; row 0 is the header).
fn record_row(wb: &Workbook, table: &TableDef, row: u64) -> Result<(), String> {
    if data_rows(wb, &table.sheet, table.columns.len() as u32).contains(&row) {
        Ok(())
    } else {
        Err(format!("row {} of '{}' holds no record", row + 1, table.sheet))
    }
}

/// The input form filled with the record on `row`, for editing it.
pub fn record_edit_form(wb: &Workbook, table_sheet: &str, row: u64) -> Result<FormSpec, String> {
    let schema = load_schema(wb);
    let table = registered(&schema, table_sheet)?;
    record_row(wb, table, row)?;
    let sheet = wb.sheet(&table.sheet).ok_or_else(|| format!("no sheet '{}'", table.sheet))?;
    let mut form = record_input_form(wb, table_sheet)?;
    form.title = format!("DB 레코드 수정 — {} {}행", table.sheet, row + 1);
    form.ok_label = "초안으로 수정".into();
    let current = |key: &str| -> String {
        table_col_index(wb, table, key).filter(|&c| !sheet.is_encrypted(c)).map_or_else(String::new, |c| sheet.value(CellCoord::new(row, c)).storage_string())
    };
    for field in &mut form.fields {
        match field {
            FormField::Info { text } => *text = format!("표 '{}'의 {}행을 고칩니다. 제출하면 무결성을 검사하고 초안에 올립니다.", table.sheet, row + 1),
            FormField::Text { key, default, .. } => *default = current(key),
            FormField::Check { key, default, .. } => *default = current(key).eq_ignore_ascii_case("true"),
            FormField::Choice { key, items, default, .. } => {
                let value = current(key);
                *default = items.iter().position(|i| *i == value).unwrap_or_else(|| {
                    items.push(value);
                    items.len() - 1
                });
            }
            FormField::List { .. } => {}
        }
    }
    Ok(form)
}

/// Stages the changed fields of an edit form.
pub fn stage_form_update(wb: &mut Workbook, table_sheet: &str, row: u64, submission: &FormSubmission, author: &str) -> Result<StagedWriteOutcome, String> {
    let schema = load_schema(wb);
    let table = registered(&schema, table_sheet)?;
    record_row(wb, table, row)?;
    let assignments: Vec<String> = table
        .columns
        .iter()
        .zip(literals(table, submission))
        .filter(|(c, _)| {
            let encrypted = table_col_index(wb, table, &c.name).is_some_and(|i| wb.sheet(&table.sheet).is_some_and(|s| s.is_encrypted(i)));
            !encrypted && submission.values.contains_key(&c.name)
        })
        .map(|(c, v)| format!("{} = {v}", quote_name(&c.name)))
        .collect();
    if assignments.is_empty() {
        return Err("nothing to change".into());
    }
    let sql = format!("UPDATE {} SET {} WHERE rowid = {row}", quote_name(&table.sheet), assignments.join(", "));
    stage_sql_write(wb, &sql, author)
}

/// Stages the removal of the record on `row` (ON DELETE rules apply).
pub fn stage_record_delete(wb: &mut Workbook, table_sheet: &str, row: u64, author: &str) -> Result<StagedWriteOutcome, String> {
    let schema = load_schema(wb);
    let table = registered(&schema, table_sheet)?;
    record_row(wb, table, row)?;
    let sql = format!("DELETE FROM {} WHERE rowid = {row}", quote_name(&table.sheet));
    stage_sql_write(wb, &sql, author)
}

// ---- Report Generator (Pivot + Chart) ----------------------------------------------------------

/// Builds a summary report sheet containing a live Pivot table and a linked Chart from a DB table.
pub fn create_report(
    wb: &mut Workbook,
    source_sheet: &str,
    group_col: u32,
    value_col: u32,
    report_sheet: &str,
    chart_kind: ChartKind,
) -> Result<String, String> {
    let src = wb.sheet(source_sheet).ok_or_else(|| format!("no sheet '{source_sheet}'"))?;
    let (rows, cols) = src.used_size();
    let names_as_titles = src.names_are_titles();
    if rows < 1 + u64::from(!names_as_titles) || cols == 0 {
        return Err(format!("source sheet '{source_sheet}' has no data rows"));
    }
    let area = Area::new(CellCoord::new(0, 0), CellCoord::new(rows - 1, cols - 1));
    let val_hdr = if names_as_titles { src.column_title(value_col) } else { src.value(CellCoord::new(0, value_col)).display() };
    let pivot = PivotTable {
        name: format!("{source_sheet}_report"),
        source_sheet: source_sheet.to_string(),
        source: area,
        names_as_titles,
        output: Area::new(CellCoord::new(0, 0), CellCoord::new(0, 1)),
        group_col,
        value_col,
        op: PivotOp::Sum,
        caption: format!("합계: {}", if val_hdr.is_empty() { "값" } else { &val_hdr }),
        more: Default::default(),
    };
    wb.create_pivot(report_sheet, pivot)?;
    let p_rows = wb.sheet(report_sheet).map(|s| s.used_size().0).unwrap_or(2);
    if let Some(sh) = wb.sheet_mut(report_sheet) {
        let mut ch = Chart::new(chart_kind, Area::new(CellCoord::new(0, 0), CellCoord::new(p_rows.saturating_sub(2).max(1), 1)), CellCoord::new(0, 3));
        ch.title = format!("{source_sheet} 보고서");
        sh.look.charts.push(ch);
    }
    Ok(format!("'{report_sheet}' 시트에 피벗 표({p_rows}행)와 차트 보고서를 만들었습니다"))
}

/// Builds a sample 2-table relational workbook (`Customers` + `Orders` with PK/FK & saved query).
pub fn db_template() -> Workbook {
    let mut wb = Workbook::empty();
    let _ = define_table(
        &mut wb,
        TableDef {
            sheet: "Customers".into(),
            columns: vec![
                DbColumnDef {
                    name: "CustomerID".into(),
                    ty: StrongType::Int64,
                    not_null: true,
                    unique: true,
                    default_value: String::new(),
                    auto_number: false,
                },
                DbColumnDef { name: "Name".into(), ty: StrongType::String, not_null: true, unique: false, default_value: String::new(), auto_number: false },
                DbColumnDef {
                    name: "Region".into(), ty: StrongType::String, not_null: true, unique: false, default_value: "서울".into(), auto_number: false
                },
            ],
            primary_key: vec!["CustomerID".into()],
            foreign_keys: Vec::new(),
        },
    );
    let _ = define_table(
        &mut wb,
        TableDef {
            sheet: "Orders".into(),
            columns: vec![
                DbColumnDef { name: "OrderID".into(), ty: StrongType::Int64, not_null: true, unique: true, default_value: String::new(), auto_number: false },
                DbColumnDef {
                    name: "CustomerID".into(),
                    ty: StrongType::Int64,
                    not_null: true,
                    unique: false,
                    default_value: String::new(),
                    auto_number: false,
                },
                DbColumnDef { name: "Amount".into(), ty: StrongType::Decimal128, not_null: true, unique: false, default_value: "0".into(), auto_number: false },
            ],
            primary_key: vec!["OrderID".into()],
            foreign_keys: vec![ForeignKey {
                name: "fk_orders_customer".into(),
                columns: vec!["CustomerID".into()],
                ref_sheet: "Customers".into(),
                ref_columns: vec!["CustomerID".into()],
                on_delete: FkAction::Restrict,
                on_update: FkAction::Restrict,
            }],
        },
    );
    for (a, v) in [("A2", "1"), ("B2", "한빛상사"), ("C2", "서울"), ("A3", "2"), ("B3", "푸른물산"), ("C3", "부산")] {
        let _ = wb.set_a1("Customers", a, v);
    }
    for (a, v) in [("A2", "101"), ("B2", "1"), ("C2", "150000"), ("A3", "102"), ("B3", "2"), ("C3", "240000"), ("A4", "103"), ("B4", "1"), ("C4", "95000")] {
        let _ = wb.set_a1("Orders", a, v);
    }
    let _ = save_query(
        &mut wb,
        SavedQuery {
            name: "CustomerTotals".into(),
            sql: "SELECT c.Name, SUM(o.Amount) AS Total FROM Customers c JOIN Orders o ON c.CustomerID = o.CustomerID WHERE ISNUMERIC(o.Amount) GROUP BY c.Name ORDER BY Total DESC"
                .into(),
            description: "고객별 주문 합계".into(),
        },
    );
    wb.recalc();
    wb
}
