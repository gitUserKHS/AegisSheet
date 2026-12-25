//! Tables of a sheet (Excel's Insert > Table): a named block with a row of titles, which formulas
//! read by column name (`판매[금액]`, `[@수량]`), and an optional row of totals.

use crate::autofilter::{held_from, held_json, shift_columns, Held};
use crate::formula::parser::{RefExpr, RefPart, StructRef};
use crate::formula::rewrite::{shift_line, Axis, LAST_COL, LAST_ROW};
use crate::json::Json;
use crate::present::Area;
use crate::value::{CellCoord, ErrorCode};
use crate::workbook::{Sheet, Workbook};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    /// titles, records and totals
    pub area: Area,
    /// the first row holds the titles
    pub header: bool,
    /// the last row holds totals
    pub totals: bool,
    /// the titles have filter buttons
    pub filter: bool,
    /// the names of the columns when the table was read; formulas may still use them
    pub columns: Vec<String>,
    /// attributes of Excel's `tableStyleInfo`
    pub style: Vec<(String, String)>,
    /// there was something right below the table when it was read, which is not part of it
    pub closed: bool,
    /// The conditions of its filter while the sheet's filter is another one; the rows they hide are
    /// `Look::hidden_rows`
    pub held: Held,
}

/// What Excel accepts as the name of a table.
pub fn valid_name(name: &str) -> bool {
    let first = name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '\\');
    first && name.chars().count() <= 255 && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '\\')) && CellCoord::from_a1(name).is_none()
}

impl Table {
    /// First row of the records.
    pub fn body_top(&self) -> u64 {
        self.area.r0 + u64::from(self.header)
    }

    /// Last row of the records.
    pub fn body_end(&self) -> u64 {
        self.area.r1.saturating_sub(u64::from(self.totals)).max(self.body_top().min(self.area.r1))
    }

    /// The block with the records typed right below it, which Excel takes in as well.
    pub fn area_in(&self, sheet: &Sheet) -> Area {
        let mut a = self.area;
        if !self.totals && !self.closed {
            while a.r1 < LAST_ROW && (a.c0..=a.c1).any(|c| sheet.cell(CellCoord::new(a.r1 + 1, c)).is_some()) {
                a.r1 += 1;
            }
        }
        a
    }

    /// The titles now, which a person may have changed since the table was read.
    pub fn titles(&self, sheet: &Sheet) -> Vec<String> {
        (self.area.c0..=self.area.c1)
            .enumerate()
            .map(|(i, c)| {
                let shown = if self.header { sheet.value(CellCoord::new(self.area.r0, c)).display() } else { String::new() };
                if shown.trim().is_empty() {
                    self.columns.get(i).cloned().unwrap_or_default()
                } else {
                    shown
                }
            })
            .collect()
    }

    /// Position of a column in the table, by its title or the name it had.
    pub fn column(&self, sheet: &Sheet, name: &str) -> Option<u32> {
        let same = |t: &str| t.eq_ignore_ascii_case(name) || t.to_lowercase() == name.to_lowercase();
        let i = self.titles(sheet).iter().position(|t| same(t)).or_else(|| self.columns.iter().position(|t| same(t)))?;
        let col = self.area.c0 + i as u32;
        (col <= self.area.c1).then_some(col)
    }

    /// The cells `s` stands for in a formula of the cell `at`.
    pub fn cells_of(&self, sheet: &Sheet, s: &StructRef, at: Option<CellCoord>) -> Result<Area, ErrorCode> {
        let a = self.area_in(sheet);
        let (c0, c1) = if s.column.is_empty() {
            (a.c0, a.c1)
        } else {
            let first = self.column(sheet, &s.column).ok_or(ErrorCode::Ref)?;
            let last = s.last.as_ref().map_or(Ok(first), |n| self.column(sheet, n).ok_or(ErrorCode::Ref))?;
            (first.min(last), first.max(last))
        };
        let grown = Table { area: a, ..self.clone_shape() };
        let (top, end) = (grown.body_top(), grown.body_end());
        let (r0, r1) = if s.at {
            let row = at.ok_or(ErrorCode::Value)?.row;
            if !(top..=end).contains(&row) {
                return Err(ErrorCode::Value);
            }
            (row, row)
        } else {
            let (mut r0, mut r1) = (u64::MAX, 0);
            let mut take = |x: u64, y: u64| {
                r0 = r0.min(x);
                r1 = r1.max(y);
            };
            if s.headers {
                if !self.header {
                    return Err(ErrorCode::Ref);
                }
                take(a.r0, a.r0);
            }
            if s.data || !(s.headers || s.totals) {
                take(top, end);
            }
            if s.totals {
                if self.totals {
                    take(a.r1, a.r1);
                } else if !(s.headers || s.data) {
                    return Err(ErrorCode::Ref);
                }
            }
            (r0, r1)
        };
        Ok(Area { r0, c0, r1, c1 })
    }

    fn clone_shape(&self) -> Table {
        Table { header: self.header, totals: self.totals, ..Default::default() }
    }

    /// Follows inserted (`count > 0`) or deleted rows or columns; None when nothing is left.
    pub fn shifted(&self, axis: Axis, at: u64, count: i64) -> Option<Table> {
        let mut t = self.clone();
        t.area = self.area.shifted(axis, at, count)?;
        let gone = |line: u64| count < 0 && line >= at && line < at + count.unsigned_abs();
        match axis {
            Axis::Rows => {
                t.header &= !gone(self.area.r0);
                t.totals &= !gone(self.area.r1);
                if gone(self.body_top()) && gone(self.body_end()) && self.body_end() - self.body_top() < count.unsigned_abs() && !t.header {
                    return None;
                }
            }
            Axis::Cols => {
                let mut columns = vec![String::new(); (t.area.c1 - t.area.c0 + 1) as usize];
                for (i, name) in self.columns.iter().enumerate() {
                    if let Some(c) = shift_line(u64::from(self.area.c0) + i as u64, at, count, u64::from(LAST_COL)) {
                        if let Some(slot) = columns.get_mut((c as u32).wrapping_sub(t.area.c0) as usize) {
                            slot.clone_from(name);
                        }
                    }
                }
                t.columns = columns;
                shift_columns(&mut t.held, at, count);
            }
        }
        if !t.header {
            t.held.clear();
        }
        Some(t)
    }

    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        o.set("name", Json::str(&self.name));
        o.set("from", Json::str(self.area.start().to_a1()));
        o.set("to", Json::str(self.area.end().to_a1()));
        for (k, on) in [("header", self.header), ("totals", self.totals), ("filter", self.filter), ("closed", self.closed)] {
            o.set(k, Json::Bool(on));
        }
        o.set("columns", Json::Arr(self.columns.iter().map(Json::str).collect()));
        let mut style = Json::obj();
        self.style.iter().for_each(|(k, v)| style.set(k, Json::str(v)));
        o.set("style", style);
        if !self.held.is_empty() {
            o.set("held", held_json(&self.held));
        }
        o
    }

    pub fn from_json(o: &Json) -> Option<Table> {
        let cell = |k: &str| CellCoord::from_a1(o.str_of(k)?);
        let on = |k: &str| o.get(k).and_then(Json::as_bool).unwrap_or(false);
        let name = o.str_of("name").filter(|n| valid_name(n))?.to_string();
        let columns = o.get("columns").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(str::to_string).collect();
        let style = match o.get("style") {
            Some(Json::Obj(list)) => list.iter().filter_map(|(k, v)| Some((k.to_string(), v.as_str()?.to_string()))).filter(|(k, _)| style_word(k)).collect(),
            _ => Vec::new(),
        };
        let area = Area::new(cell("from")?, cell("to")?);
        Some(Table {
            name,
            area,
            header: on("header"),
            totals: on("totals"),
            filter: on("filter"),
            columns,
            style,
            closed: on("closed"),
            held: held_from(o.get("held")),
        })
    }
}

/// Attributes of `tableStyleInfo`.
pub fn style_word(k: &str) -> bool {
    matches!(k, "name" | "showFirstColumn" | "showLastColumn" | "showRowStripes" | "showColumnStripes")
}

/// An area as a reference with fixed cells.
pub fn reference(sheet: Option<String>, a: Area) -> RefExpr {
    let part = |row: u64, col: u32| RefPart { row, col, row_abs: true, col_abs: true };
    RefExpr { sheet, start: part(a.r0, a.c0), end: (a.cell_count() > 1).then(|| part(a.r1, a.c1)), whole_col: false }
}

impl Workbook {
    /// The table of that name, with the position of its sheet.
    pub fn table(&self, name: &str) -> Option<(usize, &Table)> {
        let same = |t: &Table| t.name.eq_ignore_ascii_case(name) || t.name.to_lowercase() == name.to_lowercase();
        self.sheets().iter().enumerate().find_map(|(i, s)| Some((i, s.look.tables.iter().find(|t| same(t))?)))
    }

    /// The cells a structured reference means in a formula of `at`, when a table is meant: the one it
    /// names, or without a name the one around the formula.
    pub fn table_cells(&self, sheet: usize, at: Option<CellCoord>, s: &StructRef) -> Option<(usize, Result<Area, ErrorCode>)> {
        let (si, table) = match &s.table {
            Some(n) => self.table(n)?,
            None => {
                let (sh, at) = (self.sheets().get(sheet)?, at?);
                (sheet, sh.look.tables.iter().find(|t| t.area_in(sh).contains(at))?)
            }
        };
        let found = table.cells_of(&self.sheets()[si], s, at);
        // a column that only the sheet knows
        if s.table.is_none() && found == Err(ErrorCode::Ref) && !s.headers && !s.totals {
            return None;
        }
        Some((si, found))
    }

    /// A name for a table that nothing in the workbook has yet.
    pub fn free_table_name(&self, name: &str) -> String {
        let taken = |n: &str| self.table(n).is_some() || self.names().any(|d| d.name.eq_ignore_ascii_case(n));
        if !taken(name) {
            return name.to_string();
        }
        (2..).map(|k| format!("{name}_{k}")).find(|n| !taken(n)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book() -> Workbook {
        let mut wb = Workbook::new();
        let name = wb.sheets()[0].name.clone();
        let rows = [
            ["품목", "수량", "단가", "금액"],
            ["가", "2", "100", "=[@수량]*[@단가]"],
            ["나", "3", "200", "=[@수량]*[@단가]"],
            ["합계", "", "", "=SUBTOTAL(109,[금액])"],
        ];
        for (r, row) in rows.iter().enumerate() {
            for (c, t) in row.iter().enumerate().filter(|t| !t.1.is_empty()) {
                wb.set(&name, CellCoord::new(r as u64 + 1, c as u32 + 1), t).unwrap();
            }
        }
        wb.sheets_mut()[0].look.tables.push(Table {
            name: "판매".into(),
            area: Area { r0: 1, c0: 1, r1: 4, c1: 4 },
            header: true,
            totals: true,
            columns: ["품목", "수량", "단가", "금액"].map(String::from).to_vec(),
            ..Default::default()
        });
        wb.recalc();
        wb
    }

    fn show(wb: &Workbook, f: &str) -> String {
        wb.evaluate(&wb.sheets()[0].name, f).map_or_else(|e| e, |v| v.display())
    }

    #[test]
    fn formulas_read_tables() {
        let mut wb = book();
        let s = wb.sheets()[0].name.clone();
        assert_eq!(["E3", "E4", "E5"].map(|c| wb.value_a1(&s, c).display()), ["200", "600", "800"]);
        for (f, want) in [
            ("=SUM(판매[금액])", "800"),
            ("=SUM(판매[[수량]:[단가]])", "305"),
            ("=판매[[#Totals],[금액]]", "800"),
            ("=판매[[#Headers],[단가]]", "단가"),
            ("=COUNTA(판매[#Headers])", "4"),
            ("=ROWS(판매[#All])", "4"),
            ("=ROWS(판매[])", "2"),
            ("=ROWS(판매)", "2"),
            ("=ROWS(판매[[#Headers],[#Data],[수량]])", "3"),
            ("=SUM(판매[없음])", "#REF!"),
            ("=VLOOKUP(\"나\",판매,4,0)", "600"),
        ] {
            assert_eq!(show(&wb, f), want, "{f}");
        }
        // rows and columns come and go, titles change
        wb.insert_rows(&s, 3, 1).unwrap();
        wb.insert_cols(&s, 2, 1).unwrap();
        for (a1, t) in [("B4", "다"), ("D4", "1"), ("E4", "50"), ("F4", "=[@수량]*[@단가]")] {
            wb.set_a1(&s, a1, t).unwrap();
        }
        wb.set_a1(&s, "F2", "매출").unwrap();
        wb.recalc();
        assert_eq!(show(&wb, "=SUM(판매[금액])"), "850");
        assert_eq!(show(&wb, "=SUM(판매[매출])"), "850");
        assert_eq!(wb.value_a1(&s, "F6").display(), "850");
        let t = &wb.sheets()[0].look.tables[0];
        assert_eq!(Table::from_json(&t.to_json()).as_ref(), Some(t));
        wb.delete_rows(&s, 1, 5).unwrap();
        assert!(wb.sheets()[0].look.tables.is_empty());
    }

    #[test]
    fn a_table_takes_in_what_is_typed_below_it() {
        let mut wb = book();
        let s = wb.sheets()[0].name.clone();
        wb.delete_rows(&s, 4, 1).unwrap();
        assert!(!wb.sheets()[0].look.tables[0].totals);
        for (a1, t) in [("B5", "라"), ("C5", "1"), ("D5", "7"), ("E5", "=[@수량]*[@단가]")] {
            wb.set_a1(&s, a1, t).unwrap();
        }
        wb.recalc();
        assert_eq!(show(&wb, "=SUM(판매[금액])"), "807");
    }
}
