//! Action queries (`INSERT`, `UPDATE`, `DELETE`): run on a copy of the tables in the query engine,
//! turned back into cell edits, checked for integrity and staged as a draft a person approves.

use crate::compat;
use crate::engine::{self, EngineTable};
use crate::schema::{check_integrity, data_rows, key_tuple, load_schema, table_col_index, DbSchema, FkAction, TableDef};
use aegis_core::history::{RawCellState, StagingBranch};
use aegis_core::value::{input_text, CellCoord, Value};
use aegis_core::{StrongType, Workbook};
use rusqlite::types::Value as Sql;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedWriteOutcome {
    pub branch_name: String,
    pub affected_rows: usize,
    pub staged_cells: usize,
    pub summary: String,
}

type Overlay = BTreeMap<(String, CellCoord), RawCellState>;

/// What an action query would do, without doing it.
#[derive(Debug)]
pub struct WritePlan {
    pub overlay: Overlay,
    pub affected_rows: usize,
    /// `insert-orders`, for the draft's name
    pub tag: String,
}

/// The input text that stores an engine value in a column of type `ty`.
fn write_text(v: &Sql, ty: StrongType) -> Result<String, String> {
    Ok(match v {
        Sql::Null => String::new(),
        Sql::Integer(i) if ty == StrongType::Bool => if *i == 0 { "FALSE" } else { "TRUE" }.into(),
        Sql::Integer(i) => i.to_string(),
        // 15 significant digits: no 165000.00000000003 from 150000 * 1.1
        Sql::Real(x) => aegis_core::value::format_roundtrip(format!("{x:.14e}").parse().unwrap_or(*x)),
        Sql::Text(s) if s.is_empty() => "'".into(),
        // '1,234.5' for a number, as Access takes it
        Sql::Text(s) if matches!(ty, StrongType::Int64 | StrongType::Double | StrongType::Decimal128) && s.contains([',', '₩', '$']) => {
            engine::text_number(s).map_or_else(|| s.clone(), aegis_core::value::format_roundtrip)
        }
        Sql::Text(s) if ty == StrongType::String || s.starts_with('=') || s.starts_with('\'') => input_text(&Value::text(s.clone())),
        Sql::Text(s) => s.clone(),
        Sql::Blob(b) => engine::tagged_decimal(b).ok_or("binary values cannot be stored in cells")?.to_string(),
    })
}

/// What a write stores in a column. Yes/No fields of Access are never empty: Null is stored as No.
fn field_text(table: &TableDef, column: &engine::EngineColumn, v: &Sql) -> Result<String, String> {
    let yes_no = || table.columns.iter().any(|c| c.ty == StrongType::Bool && c.name.eq_ignore_ascii_case(&column.name));
    if *v == Sql::Null && yes_no() {
        return Ok("FALSE".into());
    }
    write_text(v, column.ty)
}

struct Planner<'a> {
    wb: &'a Workbook,
    schema: &'a DbSchema,
    overlay: Overlay,
    /// rows already removed, so that cycles of cascades end
    removed: BTreeSet<(String, u64)>,
}

impl Planner<'_> {
    fn is_encrypted(&self, sheet: &str, col: u32) -> bool {
        self.wb.sheet(sheet).is_some_and(|s| s.is_encrypted(col))
    }

    fn put(&mut self, sheet: &str, at: CellCoord, text: &str) -> Result<(), String> {
        let state = if text.is_empty() { RawCellState::default() } else { self.wb.validate_patch(sheet, at, text)? };
        self.overlay.insert((sheet.to_string(), at), state);
        Ok(())
    }

    fn columns(&self, table: &TableDef, names: &[String]) -> Vec<u32> {
        names.iter().filter_map(|c| table_col_index(self.wb, table, c)).collect()
    }

    fn clear_rows(&mut self, table: &TableDef, rows: &[u64]) -> Result<(), String> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut cols: BTreeSet<u32> = table.columns.iter().filter_map(|c| table_col_index(self.wb, table, &c.name)).collect();
        cols.extend(0..table.columns.len() as u32);
        if self.wb.sheet(&table.sheet).is_some_and(|s| s.columns.iter().any(|c| c.encrypted)) {
            return Err(format!("cannot DELETE rows in table '{}' containing encrypted columns", table.sheet));
        }
        for (&row, &c) in rows.iter().flat_map(|r| cols.iter().map(move |c| (r, c))) {
            self.put(&table.sheet, CellCoord::new(row, c), "")?;
        }
        Ok(())
    }

    /// ON DELETE CASCADE / SET NULL in the tables that refer to `table`.
    fn cascade_delete(&mut self, table: &TableDef, rows: &[u64]) -> Result<(), String> {
        let schema = self.schema;
        let mut queue = vec![(table, rows.to_vec())];
        while let Some((parent, rows)) = queue.pop() {
            for child in &schema.tables {
                for fk in &child.foreign_keys {
                    if !fk.ref_sheet.eq_ignore_ascii_case(&parent.sheet) || fk.on_delete == FkAction::Restrict {
                        continue;
                    }
                    let parent_cols = self.columns(parent, &fk.ref_columns);
                    let child_cols = self.columns(child, &fk.columns);
                    let gone: HashSet<Vec<String>> =
                        rows.iter().map(|&r| key_tuple(self.wb, &parent.sheet, r, &parent_cols)).filter(|k| !k.1).map(|k| k.0).collect();
                    let mut next = Vec::new();
                    for r in data_rows(self.wb, &child.sheet, child.columns.len() as u32) {
                        let (key, empty) = key_tuple(self.wb, &child.sheet, r, &child_cols);
                        if empty || !gone.contains(&key) || self.removed.contains(&(child.sheet.clone(), r)) {
                            continue;
                        }
                        if fk.on_delete == FkAction::Cascade {
                            self.removed.insert((child.sheet.clone(), r));
                            next.push(r);
                        } else {
                            for &c in &child_cols {
                                if self.is_encrypted(&child.sheet, c) {
                                    return Err(format!("ON DELETE SET NULL forbidden on encrypted column in '{}'", child.sheet));
                                }
                                self.put(&child.sheet, CellCoord::new(r, c), "")?;
                            }
                        }
                    }
                    self.clear_rows(child, &next)?;
                    if !next.is_empty() {
                        queue.push((child, next));
                    }
                }
            }
        }
        Ok(())
    }

    /// ON UPDATE CASCADE / SET NULL: children follow a changed key.
    fn cascade_update(&mut self, parent: &TableDef, rows: &[u64]) -> Result<(), String> {
        let schema = self.schema;
        for child in &schema.tables {
            for fk in &child.foreign_keys {
                if !fk.ref_sheet.eq_ignore_ascii_case(&parent.sheet) || fk.on_update == FkAction::Restrict {
                    continue;
                }
                let parent_cols = self.columns(parent, &fk.ref_columns);
                let child_cols = self.columns(child, &fk.columns);
                if parent_cols.len() != child_cols.len() {
                    continue;
                }
                // old key -> new texts
                let mut moved = BTreeMap::new();
                for &r in rows {
                    let (old, empty) = key_tuple(self.wb, &parent.sheet, r, &parent_cols);
                    if empty || !parent_cols.iter().any(|&c| self.overlay.contains_key(&(parent.sheet.clone(), CellCoord::new(r, c)))) {
                        continue;
                    }
                    let new: Vec<String> = parent_cols
                        .iter()
                        .map(|&c| {
                            let at = CellCoord::new(r, c);
                            match self.overlay.get(&(parent.sheet.clone(), at)) {
                                Some(s) => s.raw_input.clone(),
                                None => self.wb.sheet(&parent.sheet).map_or_else(String::new, |s| input_text(&s.value(at))),
                            }
                        })
                        .collect();
                    moved.insert(old, new);
                }
                if moved.is_empty() {
                    continue;
                }
                for r in data_rows(self.wb, &child.sheet, child.columns.len() as u32) {
                    let (key, empty) = key_tuple(self.wb, &child.sheet, r, &child_cols);
                    let Some(new) = moved.get(&key).filter(|_| !empty) else { continue };
                    for (&c, text) in child_cols.iter().zip(new) {
                        if self.is_encrypted(&child.sheet, c) {
                            return Err(format!("ON UPDATE CASCADE forbidden on encrypted column in '{}'", child.sheet));
                        }
                        let text = if fk.on_update == FkAction::SetNull { "" } else { text.as_str() };
                        self.put(&child.sheet, CellCoord::new(r, c), text)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Encrypted values never reach the engine, so a statement that names such a column is refused.
fn refuse_encrypted(wb: &Workbook, sql: &str) -> Result<(), String> {
    let names = compat::mentioned_names(sql)?;
    let mentioned = |n: &str| names.iter().any(|x| x.eq_ignore_ascii_case(n));
    let secret = wb.secret_results();
    for sheet in wb.sheets().iter().filter(|s| mentioned(&s.name)) {
        let layout = engine::table_layout(sheet, None, &secret);
        for column in layout.columns.iter().filter(|c| c.encrypted) {
            let schema_name = sheet.column(column.col).map(|c| c.name.clone()).unwrap_or_default();
            if mentioned(&column.name) || mentioned(&schema_name) {
                return Err(format!("cannot write via DB query to encrypted column '{}'", if schema_name.is_empty() { &column.name } else { &schema_name }));
            }
        }
    }
    Ok(())
}

/// Works out the cell edits of an action query and checks that the tables stay consistent.
pub fn plan_write(wb: &Workbook, sql_text: &str, parameters: &[(String, Value)]) -> Result<WritePlan, String> {
    let schema = load_schema(wb);
    let sql = match schema.query(sql_text.trim()) {
        Some(q) => q.sql.clone(),
        None => sql_text.trim().to_string(),
    };
    let kind = compat::statement_kind(&sql)?;
    let target = compat::write_target(&sql)?;
    if !matches!(kind.as_str(), "INSERT" | "UPDATE" | "DELETE") {
        return Err("supported DB write statements: INSERT INTO ..., UPDATE ..., DELETE FROM ...".into());
    }
    let table = schema.table(&target).ok_or_else(|| format!("unknown DB table '{target}'"))?;
    let sheet = wb.sheet(&table.sheet).ok_or_else(|| format!("no sheet '{}'", table.sheet))?;
    refuse_encrypted(wb, &sql)?;

    let mut db = engine::load_for(wb, &schema, &sql, true, parameters)?;
    let secret = wb.secret_results();
    for def in &schema.tables {
        if let Some(s) = wb.sheet(&def.sheet) {
            if !db.tables.iter().any(|t| t.name == s.name) {
                db.load_sheet(s, Some(def), &secret, true)?;
            }
        }
    }
    let layout: EngineTable =
        db.tables.iter().find(|t| t.name.eq_ignore_ascii_case(&table.sheet)).cloned().ok_or_else(|| format!("table '{}' has no columns", table.sheet))?;
    let before = db.records(&layout)?;
    let translated = db.translate(&sql)?;
    db.lock(true);
    let affected = db.execute(&translated, parameters)?;
    let after = db.records(&layout)?;

    let mut plan = Planner { wb, schema: &schema, overlay: Overlay::new(), removed: BTreeSet::new() };
    let mut deleted = Vec::new();
    let mut updated = Vec::new();
    for (&id, old) in &before {
        let row = id as u64;
        match after.get(&id) {
            None => {
                deleted.push(row);
                plan.removed.insert((table.sheet.clone(), row));
            }
            Some(new) if new != old => {
                for ((column, was), now) in layout.columns.iter().zip(old).zip(new) {
                    if was != now {
                        plan.put(&table.sheet, CellCoord::new(row, column.col), &field_text(table, column, now)?)?;
                    }
                }
                updated.push(row);
            }
            Some(_) => {}
        }
    }
    plan.clear_rows(table, &deleted)?;
    // cells that drafts waiting for approval would fill in this table
    let waiting = || {
        let drafts = wb.history.staging_branches(true).into_iter();
        drafts
            .flat_map(|b| b.overlay.iter())
            .filter(|((name, _), state)| state.exists && name.eq_ignore_ascii_case(&table.sheet))
            .map(|((_, at), state)| (*at, state))
    };
    // the next number of each AutoNumber column
    let mut numbers: Vec<Option<i64>> = (0..layout.columns.len())
        .map(|i| {
            let auto = table.columns.iter().any(|c| c.auto_number && c.name.eq_ignore_ascii_case(&layout.columns[i].name));
            let used = before.values().chain(after.values()).filter_map(|r| engine::number_of(&r[i])).fold(0.0, f64::max);
            let used = waiting().filter(|(at, _)| at.col == layout.columns[i].col).filter_map(|(_, s)| s.value.as_f64()).fold(used, f64::max);
            (auto && used < 9e15).then_some(used as i64 + 1)
        })
        .collect();
    // new records go under everything already on the sheet, and under those of other drafts, which
    // would otherwise replace each other
    let mut next = waiting().map(|(at, _)| at.row + 1).fold(sheet.used_size().0.max(layout.first_row), u64::max);
    for (id, values) in &after {
        if before.contains_key(id) {
            continue;
        }
        for ((column, v), number) in layout.columns.iter().zip(values).zip(&mut numbers) {
            let given = match number {
                Some(n) if *v == Sql::Null => {
                    *n += 1;
                    Some(Sql::Integer(*n - 1))
                }
                _ => None,
            };
            let v = given.as_ref().unwrap_or(v);
            let text = field_text(table, column, v)?;
            if !text.is_empty() {
                plan.put(&table.sheet, CellCoord::new(next, column.col), &text)?;
            }
        }
        next += 1;
    }
    plan.cascade_delete(table, &deleted)?;
    plan.cascade_update(table, &updated)?;

    if plan.overlay.is_empty() {
        return Err(match affected {
            0 => "write query matched 0 rows; nothing staged".into(),
            n => format!("write query matched {n} row(s) that already hold these values; nothing staged"),
        });
    }

    // refuse changes that would add a violation (existing ones do not block the work to fix them)
    let mut trial = wb.clone();
    for ((name, at), state) in &plan.overlay {
        trial.set(name, *at, if state.exists { &state.raw_input } else { "" })?;
    }
    trial.recalc();
    let known: HashSet<(String, String, String)> = check_integrity(wb, None).violations.into_iter().map(|v| (v.table, v.constraint, v.message)).collect();
    if let Some(first) = check_integrity(&trial, None).violations.iter().find(|v| !known.contains(&(v.table.clone(), v.constraint.clone(), v.message.clone())))
    {
        return Err(format!("referential/key integrity check failed ({}): {}", first.constraint, first.message));
    }
    Ok(WritePlan { overlay: plan.overlay, affected_rows: affected, tag: format!("{}-{}", kind.to_ascii_lowercase(), table.sheet.to_ascii_lowercase()) })
}

/// Runs an action query and stages its edits on a `draft/db-...` branch for review.
pub fn stage_sql_write(wb: &mut Workbook, sql_text: &str, author: &str) -> Result<StagedWriteOutcome, String> {
    stage_sql_write_with(wb, sql_text, &[], author)
}

pub fn stage_sql_write_with(wb: &mut Workbook, sql_text: &str, parameters: &[(String, Value)], author: &str) -> Result<StagedWriteOutcome, String> {
    let plan = plan_write(wb, sql_text, parameters)?;
    let base = format!("draft/db-{}", plan.tag);
    let mut branch = base.clone();
    let mut suffix = 2usize;
    while wb.history.staging(&branch).is_some() {
        branch = format!("{base}-{suffix}");
        suffix += 1;
    }
    let affected_rows = plan.affected_rows;
    let staged_cells = plan.overlay.len();
    let sql = sql_text.trim();
    wb.history.create_staging(StagingBranch {
        name: branch.clone(),
        author: author.to_string(),
        description: format!("DB write ({affected_rows} row(s)): {sql}"),
        capability_token_id: "db-package".into(),
        rationale: sql.to_string(),
        overlay: plan.overlay,
        ..Default::default()
    })?;
    Ok(StagedWriteOutcome {
        branch_name: branch,
        affected_rows,
        staged_cells,
        summary: format!("staged {affected_rows} row(s) ({staged_cells} cell(s)) — review & approve to commit"),
    })
}
