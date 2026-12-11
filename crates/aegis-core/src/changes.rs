//! The result of running a script (statistics commands, a matrix script, a database query).
//!
//! Script engines never edit the workbook themselves. They return a [`ChangeSet`] and the host
//! decides what happens to it: the desktop app and the command line apply it, the MCP server
//! turns the cell writes into a draft branch that waits for a person.

use crate::present::{Area, CellStyle, Chart};
use crate::value::{parse_input, CellCoord, Value};
use crate::workbook::Workbook;
use std::path::{Component, Path, PathBuf};

/// Largest number of cells one script run may write.
pub const MAX_CHANGE_CELLS: usize = 2_000_000;

/// One cell to write, as the text a person would type (`""` clears the cell).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellWrite {
    pub sheet: String,
    pub at: CellCoord,
    pub input: String,
}

#[derive(Clone, Debug, Default)]
pub struct ChangeSet {
    /// Sheets to create; applying fails if one already exists.
    pub new_sheets: Vec<String>,
    /// Sheets this run owns and rewrites (a report): created, or emptied if present.
    pub replaced_sheets: Vec<String>,
    pub cells: Vec<CellWrite>,
    pub charts: Vec<(String, Chart)>,
    pub styles: Vec<(String, Area, CellStyle)>,
    /// New names for columns of sheets that keep their names in the column settings.
    pub column_names: Vec<(String, u32, String)>,
}

/// What a script produced.
#[derive(Clone, Debug, Default)]
pub struct ScriptOutcome {
    /// Console text, up to the point where the script ended.
    pub output: String,
    pub changes: ChangeSet,
    /// Why the script stopped early. A host must not apply `changes` when this is set.
    pub error: Option<String>,
}

/// The input text that stores `v` again with the same type.
pub fn input_text(v: &Value) -> String {
    match v {
        Value::Empty => String::new(),
        Value::Text(s) if s.is_empty() => String::new(),
        Value::Text(s) => {
            let plain = !s.starts_with('=') && !s.starts_with('\'') && matches!(parse_input(s), Value::Text(ref t) if t == s);
            if plain {
                s.clone()
            } else {
                format!("'{s}")
            }
        }
        Value::Array(a) => a.data.first().map(input_text).unwrap_or_default(),
        other => other.storage_string(),
    }
}

impl ChangeSet {
    pub fn is_empty(&self) -> bool {
        self.new_sheets.is_empty()
            && self.replaced_sheets.is_empty()
            && self.cells.is_empty()
            && self.charts.is_empty()
            && self.styles.is_empty()
            && self.column_names.is_empty()
    }

    pub fn write(&mut self, sheet: &str, at: CellCoord, value: &Value) {
        self.cells.push(CellWrite { sheet: sheet.to_string(), at, input: input_text(value) });
    }

    /// Writes already-typed text (a formula, for example).
    pub fn write_input(&mut self, sheet: &str, at: CellCoord, input: impl Into<String>) {
        self.cells.push(CellWrite { sheet: sheet.to_string(), at, input: input.into() });
    }

    /// Writes a table with its top-left corner at `at`.
    pub fn write_rows(&mut self, sheet: &str, at: CellCoord, rows: &[Vec<Value>]) {
        for (r, row) in rows.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                self.write(sheet, CellCoord::new(at.row + r as u64, at.col + c as u32), v);
            }
        }
    }

    /// Does `name` exist in `wb`, or will this change set create it?
    pub fn has_sheet(&self, wb: &Workbook, name: &str) -> bool {
        wb.sheet_index(name).is_some() || self.new_sheets.iter().chain(&self.replaced_sheets).any(|s| s.eq_ignore_ascii_case(name))
    }

    /// `base`, or `base_2`, `base_3` ... — a sheet name neither `wb` nor this set uses.
    pub fn unused_sheet_name(&self, wb: &Workbook, base: &str) -> String {
        // workbook sheet names are limited to 31 bytes; leave room for a "_99" suffix
        let mut kept = String::new();
        for c in base.trim().chars().filter(|c| !"[]:*?/\\".contains(*c)) {
            if kept.len() + c.len_utf8() > 28 {
                break;
            }
            kept.push(c);
        }
        let base = kept.trim().to_string();
        let base = if base.trim().is_empty() { "Output".to_string() } else { base };
        if !self.has_sheet(wb, &base) {
            return base;
        }
        (2..).map(|n| format!("{base}_{n}")).find(|n| !self.has_sheet(wb, n)).unwrap_or(base)
    }

    pub fn merge(&mut self, other: ChangeSet) {
        self.new_sheets.extend(other.new_sheets);
        self.replaced_sheets.extend(other.replaced_sheets);
        self.cells.extend(other.cells);
        self.charts.extend(other.charts);
        self.styles.extend(other.styles);
        self.column_names.extend(other.column_names);
    }

    /// Refuses writes to encrypted columns, unknown sheets and oversized batches.
    pub fn check(&self, wb: &Workbook) -> Result<(), String> {
        if self.cells.len() > MAX_CHANGE_CELLS {
            return Err(format!("too many cells to write ({}; the limit is {MAX_CHANGE_CELLS})", self.cells.len()));
        }
        for name in &self.new_sheets {
            if wb.sheet_index(name).is_some() {
                return Err(format!("sheet '{name}' already exists"));
            }
        }
        for name in &self.replaced_sheets {
            if let Some(s) = wb.sheet(name) {
                if s.columns.iter().any(|c| c.encrypted) {
                    return Err(format!("sheet '{name}' has encrypted columns and cannot be replaced"));
                }
            }
        }
        for (sheet, col, _) in &self.column_names {
            if wb.sheet(sheet).is_some_and(|s| s.is_encrypted(*col)) {
                return Err(format!("scripts cannot rename the encrypted column {sheet}!{}", crate::value::col_name(*col)));
            }
        }
        for w in &self.cells {
            match wb.sheet(&w.sheet) {
                Some(s) if s.is_encrypted(w.at.col) => {
                    return Err(format!("scripts cannot write to the encrypted column {}!{}", s.name, crate::value::col_name(w.at.col)));
                }
                Some(_) => {}
                None if self.has_sheet(wb, &w.sheet) => {}
                None => return Err(format!("no sheet '{}'", w.sheet)),
            }
        }
        Ok(())
    }

    /// Applies everything or nothing, then recalculates. Returns the number of cells written.
    pub fn apply(&self, wb: &mut Workbook) -> Result<usize, String> {
        self.check(wb)?;
        let before = wb.capture_layout();
        match self.apply_inner(wb) {
            Ok(()) => {
                wb.recalc();
                Ok(self.cells.len())
            }
            Err(e) => {
                wb.restore_layout(before);
                Err(e)
            }
        }
    }

    fn apply_inner(&self, wb: &mut Workbook) -> Result<(), String> {
        for name in &self.new_sheets {
            wb.add_sheet(name)?;
        }
        for name in &self.replaced_sheets {
            if wb.sheet_index(name).is_some() {
                wb.replace_sheet(name)?;
            } else {
                wb.add_sheet(name)?;
            }
        }
        for w in &self.cells {
            wb.set(&w.sheet, w.at, &w.input)?;
        }
        for (sheet, col, name) in &self.column_names {
            wb.sheet_mut(sheet).ok_or_else(|| format!("no sheet '{sheet}'"))?.column_mut(*col).name = name.clone();
        }
        for (sheet, chart) in &self.charts {
            wb.sheet_mut(sheet).ok_or_else(|| format!("no sheet '{sheet}'"))?.look.charts.push(chart.clone());
        }
        for (sheet, area, style) in &self.styles {
            let s = wb.sheet_mut(sheet).ok_or_else(|| format!("no sheet '{sheet}'"))?;
            for r in area.r0..=area.r1.min(area.r0 + 100_000) {
                for c in area.c0..=area.c1.min(area.c0 + 1_000) {
                    s.look.styles.set(CellCoord::new(r, c), style.clone());
                }
            }
        }
        Ok(())
    }
}

/// Which files a script may read and write.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FileAccess {
    /// None at all: formulas, the desktop command window and AI agents.
    #[default]
    None,
    /// Relative paths inside this folder (the command line).
    Within(PathBuf),
}

impl FileAccess {
    /// The real path for a path written in a script.
    pub fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        let FileAccess::Within(base) = self else {
            return Err("file access is not allowed here (run the script with the aegis command line to read or write files)".into());
        };
        // scripts use either separator, and a path must mean the same on every system
        let unified = path.trim().replace('\\', "/");
        let p = Path::new(&unified);
        let inside = !unified.is_empty() && !unified.contains(':') && p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !inside {
            return Err(format!("only relative paths inside the script folder are allowed, not '{path}'"));
        }
        Ok(base.join(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_text_keeps_types() {
        for v in [
            Value::text("007"),
            Value::text("=1+1"),
            Value::text("TRUE"),
            Value::text("12"),
            Value::text("'quoted"),
            Value::text("2026-01-31"),
            Value::text("서울"),
        ] {
            assert_eq!(parse_input(&input_text(&v)), v, "{v:?}");
        }
        assert_eq!(parse_input(&input_text(&Value::num(0.123456789012345))).as_f64(), Some(0.123456789012345));
        assert_eq!(parse_input(&input_text(&Value::num(1e-12))).as_f64(), Some(1e-12));
    }

    #[test]
    fn apply_is_atomic_and_guards_encrypted_columns() {
        let mut wb = Workbook::new();
        let mut cs = ChangeSet::default();
        cs.new_sheets.push("Out".into());
        cs.write_rows("Out", CellCoord::new(0, 0), &[vec![Value::text("x"), Value::int(2)]]);
        cs.write_input("Out", CellCoord::new(1, 0), "=B1*21");
        assert_eq!(cs.unused_sheet_name(&wb, "Out"), "Out_2");
        cs.apply(&mut wb).unwrap();
        assert_eq!(wb.value_a1("Out", "A2").display(), "42");
        assert!(cs.apply(&mut wb).is_err(), "new sheet already exists");

        wb.sheet_mut("Out").unwrap().column_mut(1).encrypted = true;
        let mut bad = ChangeSet::default();
        bad.write("Out", CellCoord::new(0, 0), &Value::int(1));
        bad.write("Out", CellCoord::new(0, 1), &Value::int(1));
        assert!(bad.apply(&mut wb).unwrap_err().contains("encrypted"));
        assert_eq!(wb.value_a1("Out", "A1").display(), "x", "nothing was written");
    }

    #[test]
    fn file_access_stays_inside_the_folder() {
        assert!(FileAccess::None.resolve("a.csv").is_err());
        let f = FileAccess::Within(PathBuf::from("base"));
        assert_eq!(f.resolve("data/a.csv").unwrap(), PathBuf::from("base").join("data/a.csv"));
        assert_eq!(f.resolve("data\\a.csv").unwrap(), PathBuf::from("base").join("data").join("a.csv"));
        for bad in ["../a", "..\\a", "/etc/passwd", "\\x", "C:\\x", "\\\\server\\share", "a/../../b", "a\\..\\..\\b", ""] {
            assert!(f.resolve(bad).is_err(), "{bad}");
        }
    }
}
