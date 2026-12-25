//! Structural edits: inserting and deleting rows and columns, renaming and deleting sheets.
//! Cells, ciphertexts, column schemas and the presentation layer move together, and every
//! formula in the workbook (cells, defined names, formula-based conditional formats) is
//! rewritten so it keeps pointing at the same data.

use crate::formula::rewrite::{self, Axis, LAST_COL, LAST_ROW};
use crate::pivot;
use crate::present::CondKind;
use crate::value::{col_name, CellCoord};
use crate::workbook::{ColumnSchema, Workbook};

/// Most rows or columns one insert may add.
pub const MAX_INSERT: u64 = 10_000;

/// Every sheet and defined name, captured so a structural edit can be undone.
#[derive(Clone, Debug)]
pub struct Layout {
    sheets: Vec<crate::workbook::Sheet>,
    names: std::collections::BTreeMap<String, crate::workbook::DefinedName>,
}

/// A chart from the top of a sheet takes in the row put above it, which holds the titles then.
fn keep_top_row(ch: &mut crate::present::Chart) {
    ch.data.r0 = 0;
    if let Some(t) = ch.titles.as_mut() {
        t.0 = true;
    }
}

impl Workbook {
    pub fn capture_layout(&self) -> Layout {
        Layout { sheets: self.sheets.clone(), names: self.names.clone() }
    }

    /// Puts back a captured layout and recalculates.
    pub fn restore_layout(&mut self, l: Layout) {
        self.sheets = l.sheets;
        self.names = l.names;
        self.eval_us.clear();
        self.dirty = true;
        self.recalc();
    }

    /// Inserts `count` empty rows before row `at` (0-based).
    pub fn insert_rows(&mut self, sheet: &str, at: u64, count: u64) -> Result<(), String> {
        self.shift_lines(sheet, Axis::Rows, at, count as i64)
    }

    /// Deletes rows `at .. at+count`.
    pub fn delete_rows(&mut self, sheet: &str, at: u64, count: u64) -> Result<(), String> {
        self.shift_lines(sheet, Axis::Rows, at, -(count as i64))
    }

    /// Inserts `count` empty columns before column `at` (0-based).
    pub fn insert_cols(&mut self, sheet: &str, at: u32, count: u32) -> Result<(), String> {
        self.shift_lines(sheet, Axis::Cols, at as u64, count as i64)
    }

    /// Deletes columns `at .. at+count`.
    pub fn delete_cols(&mut self, sheet: &str, at: u32, count: u32) -> Result<(), String> {
        self.shift_lines(sheet, Axis::Cols, at as u64, -(count as i64))
    }

    /// Inserts an empty first row for the titles of a sheet whose titles are the names of its
    /// columns (the caller writes them); its filter, pivot tables and charts take them from there.
    pub fn insert_title_row(&mut self, sheet: &str) -> Result<(), String> {
        self.insert_rows(sheet, 0, 1)?;
        self.set_names_as_titles(sheet, false);
        Ok(())
    }

    /// Deletes the first row of a sheet, whose titles become the names of the columns (the caller
    /// sets them); its filter and pivot tables take them from there.
    pub fn delete_title_row(&mut self, sheet: &str) -> Result<(), String> {
        self.set_names_as_titles(sheet, true);
        self.delete_rows(sheet, 0, 1).inspect_err(|_| self.set_names_as_titles(sheet, false))
    }

    /// Says where the filter and the pivot tables over `sheet` that start at its top find their titles.
    fn set_names_as_titles(&mut self, sheet: &str, on: bool) {
        for sh in &mut self.sheets {
            if sh.name.eq_ignore_ascii_case(sheet) {
                if let Some(f) = sh.look.filter.as_mut().filter(|f| f.header_row == 0) {
                    f.names_as_titles = on;
                }
            }
            let mut list = pivot::pivots(sh);
            let mut changed = false;
            for p in list.iter_mut().filter(|p| p.source.r0 == 0 && p.names_as_titles != on && p.source_sheet.eq_ignore_ascii_case(sheet)) {
                p.names_as_titles = on;
                changed = true;
            }
            if changed {
                pivot::set_pivots(sh, &list);
            }
        }
    }

    fn shift_lines(&mut self, sheet: &str, axis: Axis, at: u64, count: i64) -> Result<(), String> {
        let si = self.sheet_index(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?;
        let n = count.unsigned_abs();
        let last = if axis == Axis::Rows { LAST_ROW } else { LAST_COL as u64 };
        if n == 0 {
            return Ok(());
        }
        if count > 0 && n > MAX_INSERT {
            return Err(format!("Insert at most {MAX_INSERT} rows or columns at once"));
        }
        if at > last || (count < 0 && at + n - 1 > last) {
            return Err("The rows or columns are outside the sheet".into());
        }
        let line = |c: &CellCoord| if axis == Axis::Rows { c.row } else { c.col as u64 };
        let target = self.sheets[si].name.clone();
        {
            let sh = &self.sheets[si];
            if count > 0 && sh.cells.keys().chain(sh.blobs.keys()).any(|c| line(c) >= at && line(c) + n > last) {
                return Err("Inserting would push data off the end of the sheet".into());
            }
        }
        self.check_pivots(&target, axis, at, count)?;
        self.shift_pivots(&target, axis, at, count);
        // no row holds the titles: a row on top is a record like the others, also for charts
        let on_top = axis == Axis::Rows && at == 0 && count > 0 && self.sheets[si].names_are_titles();
        let from_top: Vec<bool> = self.sheets[si].look.charts.iter().map(|c| on_top && c.data.r0 == 0).collect();
        let move_coord = |c: CellCoord| crate::present::shift_coord(c, axis, at, count);
        let sh = &mut self.sheets[si];
        sh.cells = std::mem::take(&mut sh.cells).into_iter().filter_map(|(k, v)| Some((move_coord(k)?, v))).collect();
        sh.blobs = std::mem::take(&mut sh.blobs).into_iter().filter_map(|(k, v)| Some((move_coord(k)?, v))).collect();
        sh.ghosts.clear();
        sh.look.shift(axis, at, count);
        if on_top {
            // inserting removes no chart, so they are still in the same order
            for (ch, _) in sh.look.charts.iter_mut().zip(from_top).filter(|x| x.1 && x.0.sheet.is_empty()) {
                keep_top_row(ch);
            }
        }
        // charts on other sheets over the cells that moved
        for (_, other) in self.sheets.iter_mut().enumerate().filter(|(i, _)| *i != si) {
            other.look.charts.retain_mut(|ch| {
                if !ch.sheet.eq_ignore_ascii_case(&target) {
                    return true;
                }
                let top = on_top && ch.data.r0 == 0;
                let kept = ch.shift_data(axis, at, count);
                if top {
                    keep_top_row(ch);
                }
                kept
            });
        }
        let sh = &mut self.sheets[si];
        match axis {
            Axis::Rows => {
                for cs in sh.columns.iter_mut().filter(|c| c.encrypted) {
                    if let Some((row, text)) = cs.title_cell() {
                        let row = rewrite::shift_line(row, at, count, last);
                        cs.set_title_cell(row.map(|r| (r, text.as_str())));
                    }
                }
                if at < sh.frozen_rows {
                    sh.frozen_rows = if count > 0 { sh.frozen_rows + n } else { sh.frozen_rows.saturating_sub(n.min(sh.frozen_rows - at)) };
                }
            }
            Axis::Cols => {
                let a = at as usize;
                if a < sh.columns.len() {
                    if count > 0 {
                        for i in 0..n as usize {
                            sh.columns.insert(a + i, ColumnSchema::new((a + i) as u32));
                        }
                    } else {
                        let end = (a + n as usize).min(sh.columns.len());
                        sh.columns.drain(a..end);
                    }
                    // default column names follow their letter
                    for (i, cs) in sh.columns.iter_mut().enumerate().skip(a) {
                        let old = if count > 0 { i as i64 - count } else { i as i64 + n as i64 };
                        if old >= 0 && cs.name == col_name(old as u32) {
                            cs.name = col_name(i as u32);
                        }
                    }
                }
                if (at as u32) < sh.frozen_cols {
                    let fc = sh.frozen_cols as u64;
                    sh.frozen_cols = if count > 0 { (fc + n).min(LAST_COL as u64) as u32 } else { fc.saturating_sub(n.min(fc - at)) as u32 };
                }
            }
        }
        self.rewrite_formulas(|text, host| rewrite::shift_formula(text, host, &target, axis, at, count));
        self.dirty = true;
        self.recalc();
        Ok(())
    }

    /// Refuses an insert or delete that would cut through a pivot result or remove a row or
    /// column a pivot needs (as the C++ app does).
    fn check_pivots(&self, target: &str, axis: Axis, at: u64, count: i64) -> Result<(), String> {
        let insert = count > 0;
        let n = count.unsigned_abs();
        for sh in &self.sheets {
            for p in pivot::pivots(sh) {
                let (o0, o1) = if axis == Axis::Rows { (p.output.r0, p.output.r1) } else { (p.output.c0 as u64, p.output.c1 as u64) };
                let hits_output = if insert { at > o0 && at <= o1 } else { at <= o1 && at + n > o0 };
                if sh.name.eq_ignore_ascii_case(target) && hits_output {
                    return Err("Cannot change part of a pivot table".into());
                }
                if !insert && p.source_sheet.eq_ignore_ascii_case(target) {
                    let gone = |line: u64| line >= at && line < at + n;
                    let needed = match axis {
                        // the title row, or every record
                        Axis::Rows => (!p.names_as_titles && gone(p.source.r0)) || (at <= p.first_row() && at + n > p.source.r1),
                        Axis::Cols => p.fields().iter().any(|c| gone(*c as u64)),
                    };
                    if needed {
                        return Err("This row or field is required by a pivot table".into());
                    }
                }
            }
        }
        Ok(())
    }

    /// Moves pivot sources and results after rows or columns of `target` moved.
    fn shift_pivots(&mut self, target: &str, axis: Axis, at: u64, count: i64) {
        let last = if axis == Axis::Rows { LAST_ROW } else { LAST_COL as u64 };
        for sh in &mut self.sheets {
            let here = sh.name.eq_ignore_ascii_case(target);
            let mut list = pivot::pivots(sh);
            let mut changed = false;
            for p in &mut list {
                if p.source_sheet.eq_ignore_ascii_case(target) {
                    let on_top = p.names_as_titles && p.source.r0 == 0 && axis == Axis::Rows && at == 0 && count > 0;
                    if let Some(a) = p.source.shifted(axis, at, count) {
                        p.source = a;
                    }
                    if on_top {
                        p.source.r0 = 0;
                    }
                    if axis == Axis::Cols {
                        for c in p.fields_mut() {
                            if let Some(v) = rewrite::shift_line(*c as u64, at, count, last) {
                                *c = v as u32;
                            }
                        }
                    }
                    changed = true;
                }
                if here {
                    if let Some(a) = p.output.shifted(axis, at, count) {
                        p.output = a;
                    }
                    changed = true;
                }
            }
            if changed {
                pivot::set_pivots(sh, &list);
            }
        }
    }

    /// Renames column `col` of `sheet` (its schema name); structured references follow it.
    pub fn rename_column(&mut self, sheet: &str, col: u32, new: &str) -> Result<(), String> {
        let new = new.trim();
        if new.is_empty() || new.chars().count() > 255 {
            return Err("Column names have 1 to 255 characters".into());
        }
        let si = self.sheet_index(sheet).ok_or_else(|| format!("Sheet not found: {sheet}"))?;
        if col > LAST_COL {
            return Err("The column is outside the sheet".into());
        }
        let sh = &self.sheets[si];
        if sh.columns.iter().enumerate().any(|(i, c)| i as u32 != col && c.name.eq_ignore_ascii_case(new)) {
            return Err(format!("Column name already used: {new}"));
        }
        let old = sh.columns.get(col as usize).map(|c| c.name.clone()).unwrap_or_else(|| col_name(col));
        let target = sh.name.clone();
        self.sheets[si].column_mut(col).name = new.to_string();
        if !old.eq_ignore_ascii_case(new) {
            self.rewrite_formulas(|text, host| rewrite::rename_column(text, host, &target, &old, new));
        }
        self.dirty = true;
        self.recalc();
        Ok(())
    }

    /// Renames a sheet; formulas, names and the edit history follow it.
    pub fn rename_sheet(&mut self, old: &str, new: &str) -> Result<(), String> {
        let new = new.trim();
        if new.is_empty() {
            return Err("Sheet name cannot be empty".into());
        }
        if new.chars().count() > 31 {
            return Err("Sheet names have at most 31 characters".into());
        }
        if new.contains(['[', ']', ':', '*', '?', '/', '\\']) || new.starts_with('\'') || new.ends_with('\'') {
            return Err("Sheet name cannot contain [ ] : * ? / \\ or start or end with '".into());
        }
        let si = self.sheet_index(old).ok_or_else(|| format!("Sheet not found: {old}"))?;
        if let Some(other) = self.sheet_index(new) {
            if other != si {
                return Err(format!("Sheet already exists: {new}"));
            }
        }
        let old_exact = self.sheets[si].name.clone();
        if old_exact == new {
            return Ok(());
        }
        self.sheets[si].name = new.to_string();
        for sh in &mut self.sheets {
            for ch in sh.look.charts.iter_mut().filter(|c| c.sheet.eq_ignore_ascii_case(&old_exact)) {
                ch.sheet = new.to_string();
            }
            let mut list = pivot::pivots(sh);
            if list.iter().any(|p| p.source_sheet.eq_ignore_ascii_case(&old_exact)) {
                for p in list.iter_mut().filter(|p| p.source_sheet.eq_ignore_ascii_case(&old_exact)) {
                    p.source_sheet = new.to_string();
                }
                pivot::set_pivots(sh, &list);
            }
        }
        self.rewrite_formulas(|text, _| rewrite::rename_sheet(text, &old_exact, new));
        self.history.rename_sheet_refs(&old_exact, new);
        self.dirty = true;
        self.recalc();
        Ok(())
    }

    /// Deletes a sheet; references to it become `#REF!`. The last sheet cannot be deleted.
    pub fn delete_sheet(&mut self, name: &str) -> Result<(), String> {
        if self.sheets.len() <= 1 {
            return Err("Cannot delete the last remaining sheet".into());
        }
        let si = self.sheet_index(name).ok_or_else(|| format!("Sheet not found: {name}"))?;
        let order: Vec<String> = self.sheets.iter().map(|s| s.name.clone()).collect();
        let exact = self.sheets.remove(si).name;
        self.eval_us.clear();
        self.rewrite_formulas(|text, _| rewrite::delete_sheet(text, &exact, &order));
        self.dirty = true;
        self.recalc();
        Ok(())
    }

    /// Moves a sheet to position `to`.
    pub fn move_sheet(&mut self, from: usize, to: usize) -> Result<(), String> {
        if from >= self.sheets.len() || to >= self.sheets.len() {
            return Err("No such sheet position".into());
        }
        let sh = self.sheets.remove(from);
        self.sheets.insert(to, sh);
        self.eval_us.clear();
        self.dirty = true;
        self.recalc();
        Ok(())
    }

    /// Rewrites every formula: cells, formula-based conditional formats (host = their sheet) and
    /// defined names (host = none, so only qualified references change).
    fn rewrite_formulas(&mut self, f: impl Fn(&str, &str) -> String) {
        for sh in &mut self.sheets {
            let host = sh.name.clone();
            let changed: Vec<(CellCoord, String)> = sh
                .cells
                .iter()
                .filter(|(_, c)| c.input.starts_with('='))
                .filter_map(|(at, c)| {
                    let n = f(&c.input, &host);
                    (n != c.input).then_some((*at, n))
                })
                .collect();
            for (at, text) in changed {
                let cached = sh.cells.get(&at).map(|c| c.value.clone()).unwrap_or_default();
                sh.put_formula_cached(at, &text, cached);
            }
            for r in sh.look.cond_rules.iter_mut().filter(|r| r.kind == CondKind::Formula) {
                let src = if r.criterion.starts_with('=') { r.criterion.clone() } else { format!("={}", r.criterion) };
                let n = f(&src, &host);
                if n != src {
                    r.criterion = n.trim_start_matches('=').to_string();
                }
            }
        }
        for sh in &mut self.sheets {
            let host = sh.name.clone();
            sh.look.kept.items.iter_mut().for_each(|k| k.node.map_formulas(&|src| f(src, &host)));
        }
        // names that count from the cell using them mean no cell of their own that could move
        for d in self.names.values_mut().filter(|d| !d.relative) {
            let src = format!("={}", d.formula);
            let n = f(&src, "\u{0}");
            if n != src {
                d.formula = n[1..].to_string();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::present::{Area, CellStyle};
    use crate::value::CellCoord;
    use crate::workbook::Workbook;

    fn at(a: &str) -> CellCoord {
        CellCoord::from_a1(a).unwrap()
    }

    #[test]
    fn charts_follow_the_cells_they_draw_on_any_sheet() {
        use crate::present::{Chart, ChartKind, Look};
        let mut wb = Workbook::new();
        for (r, row) in ["월,매출,원가,이익", "1월,10,4,6", "2월,20,9,11"].iter().enumerate() {
            for (c, t) in row.split(',').enumerate() {
                wb.set("Sheet1", CellCoord::new(r as u64, c as u32), t).unwrap();
            }
        }
        wb.add_sheet("요약").unwrap();
        wb.recalc();
        let mut ch = Chart::new(ChartKind::Column, Area::new(at("A1"), at("D3")), at("F1"));
        ch.skip = vec![2];
        ch.titles = Some((true, true));
        ch.colors = vec![None, Some(0xC00000)];
        ch.legend_pos = "t".into();
        wb.sheet_mut("Sheet1").unwrap().look.charts.push(ch.clone());
        ch.sheet = "Sheet1".into();
        wb.sheet_mut("요약").unwrap().look.charts.push(ch.clone());
        // what is drawn stays the same, wherever the chart is
        let drawn = |wb: &Workbook| -> Vec<Vec<(String, Option<f64>)>> {
            let on = |sheet: &str| {
                let ch = &wb.sheet(sheet).unwrap().look.charts[0];
                let src = if ch.sheet.is_empty() { sheet } else { ch.sheet.as_str() };
                wb.sheet(src).unwrap().chart_data(ch).series.iter().map(|s| (s.0.clone(), s.1[1])).collect()
            };
            let sheet = wb.sheets()[0].name.clone();
            vec![on(&sheet), on("요약")]
        };
        let want = vec![("매출".to_string(), Some(20.0)), ("이익".to_string(), Some(11.0))];
        assert_eq!(drawn(&wb), [want.clone(), want.clone()]);
        wb.insert_rows("Sheet1", 0, 2).unwrap();
        wb.insert_cols("Sheet1", 2, 1).unwrap(); // inside the block: not drawn either
        wb.rename_sheet("Sheet1", "매출표").unwrap();
        assert_eq!(drawn(&wb), [want.clone(), want.clone()]);
        let c = &wb.sheet("요약").unwrap().look.charts[0];
        assert_eq!((c.sheet.as_str(), c.data, c.anchor), ("매출표", Area::new(at("A3"), at("E5")), at("F1")));
        wb.delete_cols("매출표", 2, 2).unwrap();
        assert_eq!(drawn(&wb), [want.clone(), want]);
        assert!(wb.sheet("요약").unwrap().look.charts[0].skip.is_empty());
        // rows of another sheet do not move it
        wb.insert_rows("요약", 0, 1).unwrap();
        assert_eq!(wb.sheet("요약").unwrap().look.charts[0].data, Area::new(at("A3"), at("C5")));
        // the titles went with their row
        wb.delete_rows("매출표", 2, 1).unwrap();
        assert_eq!(wb.sheet("요약").unwrap().look.charts[0].titles, Some((false, true)));
        // and all of it is saved
        let mut look = Look::default();
        look.charts.push(ch);
        let mut saved: Vec<(String, String)> = look.to_json_keys().into_iter().map(|(k, v)| (k.to_string(), v.dump())).collect();
        let back = Look::take_from(&mut saved);
        assert_eq!(back.charts, look.charts);
    }

    #[test]
    fn rows_and_columns_move_formulas_and_formats() {
        let mut wb = Workbook::new();
        wb.add_sheet("Data").unwrap();
        for (a, t) in [("A1", "1"), ("A2", "2"), ("A3", "3"), ("B1", "=SUM(A1:A3)"), ("C1", "=A3*2")] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.set_a1("Data", "A1", "=Sheet1!A3+1").unwrap();
        wb.define_name("Third", "Sheet1!$A$3").unwrap();
        wb.sheet_mut("Sheet1").unwrap().look.styles.set(at("A3"), CellStyle { bold: true, ..Default::default() });
        wb.recalc();

        wb.insert_rows("Sheet1", 1, 2).unwrap(); // before row 2
        assert_eq!(wb.input("Sheet1", at("B1")), Some("=SUM(A1:A5)"));
        assert_eq!(wb.input("Sheet1", at("C1")), Some("=A5*2"));
        assert_eq!(wb.input("Data", at("A1")), Some("=Sheet1!A5+1"));
        assert_eq!(wb.names().next().unwrap().formula, "Sheet1!$A$5");
        assert!(wb.sheet("Sheet1").unwrap().look.style(at("A5")).is_some_and(|s| s.bold));
        assert_eq!(wb.value_a1("Sheet1", "B1").display(), "6");
        assert_eq!(wb.value_a1("Data", "A1").display(), "4");

        wb.delete_rows("Sheet1", 4, 1).unwrap(); // row 5 (the 3)
        assert_eq!(wb.input("Sheet1", at("C1")), Some("=#REF!*2"));
        assert_eq!(wb.input("Sheet1", at("B1")), Some("=SUM(A1:A4)"));
        assert_eq!(wb.value_a1("Sheet1", "B1").display(), "3");

        wb.insert_cols("Sheet1", 0, 1).unwrap();
        assert_eq!(wb.input("Sheet1", at("C1")), Some("=SUM(B1:B4)"));
        assert_eq!(wb.value_a1("Sheet1", "C1").display(), "3");
        wb.delete_cols("Sheet1", 0, 1).unwrap();
        assert_eq!(wb.input("Sheet1", at("B1")), Some("=SUM(A1:A4)"));
        assert!(wb.insert_rows("Sheet1", 0, 20_000).is_err());
    }

    #[test]
    fn sheets_rename_and_delete() {
        let mut wb = Workbook::new();
        wb.add_sheet("Data").unwrap();
        wb.set_a1("Data", "A1", "5").unwrap();
        wb.set_a1("Sheet1", "A1", "=Data!A1*2").unwrap();
        wb.recalc();
        assert!(wb.rename_sheet("Data", "Bad/Name").is_err());
        assert!(wb.rename_sheet("Data", "sheet1").is_err());
        wb.rename_sheet("Data", "Raw Data").unwrap();
        assert_eq!(wb.input("Sheet1", at("A1")), Some("='Raw Data'!A1*2"));
        assert_eq!(wb.value_a1("Sheet1", "A1").display(), "10");
        wb.delete_sheet("raw data").unwrap();
        assert_eq!(wb.input("Sheet1", at("A1")), Some("=#REF!*2"));
        assert!(wb.delete_sheet("Sheet1").is_err());
        let _ = Area::default();
    }
}
