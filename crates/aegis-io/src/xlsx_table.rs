//! Tables of a sheet (`xl/tables/table1.xml`) and the formulas around them: what an engine formula
//! becomes in a file, and the names that belong to one sheet.

use crate::xlsx::formula_to_ooxml;
use crate::xlsx_filter::{conditions, table_filter};
use crate::xlsx_style::{area_ref, StyleSheet};
use crate::xml::{escape, escape_attr, from_file_text, Event, Reader};
use aegis_core::formula::eval::Evaluator;
use aegis_core::formula::legacy::{for_file, is_range_text, Form};
use aegis_core::formula::parser::{Expr, StructRef};
use aegis_core::formula::rewrite::{map_refs, map_structs, ref_text, rename_table, struct_file_text, Edit};
use aegis_core::keep::Node;
use aegis_core::present::{Area, AutoFilter};
use aegis_core::table::{reference, style_word, Table};
use aegis_core::{CellCoord, Sheet, Value, Workbook};
use std::collections::{HashMap, HashSet};

/// Reads an element whose start tag was just read, with everything in it.
pub(crate) fn read_node(r: &mut Reader, name: &str, attrs: &[(&str, String)], empty: bool) -> Result<Node, String> {
    let own = |name: &str, attrs: &[(&str, String)]| Node {
        name: name.to_string(),
        attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
        ..Default::default()
    };
    if empty {
        return Ok(own(name, attrs));
    }
    let mut open = vec![own(name, attrs)];
    loop {
        match r.next().ok_or_else(|| format!("unterminated <{name}>"))?? {
            Event::Start(n, a, true) => {
                if let Some(top) = open.last_mut() {
                    top.items.push(own(n, &a));
                }
            }
            Event::Start(n, a, false) if open.len() < 50 => open.push(own(n, &a)),
            Event::Start(n, ..) => return Err(format!("<{n}> is nested too deep")),
            Event::Text(t) => {
                if let Some(top) = open.last_mut() {
                    top.text.push_str(&t);
                }
            }
            Event::End(_) => {
                let mut done = open.pop().unwrap_or_default();
                if !done.items.is_empty() {
                    done.text.clear();
                }
                match open.last_mut() {
                    Some(top) => top.items.push(done),
                    None => return Ok(done),
                }
            }
        }
    }
}

/// The table of a table part.
pub(crate) fn read_table(text: &str, colours: &[String]) -> Result<Option<Table>, String> {
    let mut r = Reader::new(text);
    let node = loop {
        match r.next() {
            Some(ev) => {
                if let Event::Start("table", a, empty) = ev? {
                    break read_node(&mut r, "table", &a, empty)?;
                }
            }
            None => return Ok(None),
        }
    };
    let (Some(name), Some(area)) = (node.attr("displayName").or(node.attr("name")), node.attr("ref").and_then(area_ref)) else { return Ok(None) };
    let columns = node.item("tableColumns").map_or(&[][..], |c| &c.items);
    let style = node.item("tableStyleInfo").map_or(&[][..], |s| &s.attrs);
    Ok(Some(Table {
        name: name.to_string(),
        area,
        header: node.attr("headerRowCount") != Some("0"),
        totals: node.attr("totalsRowCount").is_some_and(|v| v != "0"),
        filter: node.item("autoFilter").is_some(),
        columns: columns.iter().map(|c| from_file_text(c.attr("name").unwrap_or(""))).collect(),
        style: style.iter().filter(|(k, _)| style_word(k)).cloned().collect(),
        closed: false,
        held: node.item("autoFilter").map(|f| conditions(f, area.c0, colours)).unwrap_or_default(),
    }))
}

/// The tables an export writes, and what the formulas of the workbook become because of them.
pub(crate) struct Tables {
    /// position of the sheet, and the table with its area and titles as they are now
    pub list: Vec<(usize, Table)>,
    /// names (upper case) that stand for several cells
    ranges: HashSet<String>,
}

/// The names of `wb`, tables included, that stand for several cells.
pub(crate) fn range_names<'a>(names: impl Iterator<Item = (&'a str, &'a str)>, tables: impl Iterator<Item = &'a str>) -> HashSet<String> {
    names.filter(|(_, f)| is_range_text(f)).map(|(n, _)| n.to_uppercase()).chain(tables.map(str::to_uppercase)).collect()
}

impl Tables {
    /// Excel repairs (and so changes) a file with a table whose titles are not texts, not different
    /// from each other or not what the cells show; such a table stays out and its formulas get
    /// plain references.
    pub(crate) fn new(wb: &Workbook, hidden: &dyn Fn(&Sheet, CellCoord) -> bool, warnings: &mut Vec<String>) -> Tables {
        let mut list: Vec<(usize, Table)> = Vec::new();
        for (si, sh) in wb.sheets().iter().enumerate() {
            for t in &sh.look.tables {
                let mut t = Table { columns: t.titles(sh), area: t.area_in(sh), ..t.clone() };
                t.columns.resize((t.area.c1 - t.area.c0 + 1) as usize, String::new());
                if !t.header {
                    let mut seen = HashSet::new();
                    for (i, n) in t.columns.iter_mut().enumerate() {
                        if n.is_empty() || !seen.insert(n.to_lowercase()) {
                            *n = format!("열{}", i + 1);
                            seen.insert(n.to_lowercase());
                        }
                    }
                }
                // a table has at least one record
                if t.area.r1 - t.area.r0 < u64::from(t.header) + u64::from(t.totals) {
                    t.area.r1 += 1;
                }
                let shown = |c: u32| CellCoord::new(t.area.r0, c);
                let titles = !t.header || (t.area.c0..=t.area.c1).all(|c| matches!(sh.value(shown(c)), Value::Text(_)) && !hidden(sh, shown(c)));
                let different = t.columns.iter().map(|n| n.to_lowercase()).collect::<HashSet<_>>().len() == t.columns.len();
                let free = !sh.look.merges.iter().any(|m| m.overlaps(&t.area)) && !list.iter().any(|(s, o)| *s == si && o.area.overlaps(&t.area));
                let named = !wb.names().any(|d| d.name.eq_ignore_ascii_case(&t.name));
                if titles && different && free && named {
                    list.push((si, t));
                } else {
                    let why = if !free { "it overlaps merged cells or another table" } else { "its titles are not all different texts" };
                    warnings.push(format!("{}: table '{}' was written as ordinary cells ({why})", sh.name, t.name));
                }
            }
        }
        let ranges = range_names(
            wb.names().map(|d| (d.name.as_str(), d.formula.as_str())),
            wb.sheets().iter().flat_map(|s| s.look.tables.iter().map(|t| t.name.as_str())),
        );
        Tables { list, ranges }
    }

    pub(crate) fn on(&self, sheet: usize) -> impl Iterator<Item = &Table> {
        self.list.iter().filter(move |t| t.0 == sheet).map(|t| &t.1)
    }

    /// The formula of a cell for a file, and the cells an array formula fills. `spill`: the rows and
    /// columns of its result.
    pub(crate) fn cell(&self, wb: &Workbook, si: usize, at: CellCoord, text: &str, spill: Option<(usize, usize)>) -> (String, Option<Area>) {
        let (text, size) = match for_file(text, spill.is_some(), &|n| self.ranges.contains(&n.to_uppercase())) {
            Form::Plain(t) => (t, None),
            Form::Array(t) => (t, Some(spill.map_or((1, 1), |(r, c)| (r as u64, c as u32)))),
            Form::Filled(t, r, c) => (t, Some((r, c))),
        };
        let area = size.map(|(r, c)| Area { r0: at.row, c0: at.col, r1: at.row + r - 1, c1: at.col + c - 1 });
        (self.text(wb, si, Some(at), &text), area)
    }

    /// `text` with the references to tables as a file has them, or as plain references when the table
    /// is not written.
    pub(crate) fn text(&self, wb: &Workbook, si: usize, at: Option<CellCoord>, text: &str) -> String {
        let mut text = text.to_string();
        if text.contains('[') {
            text = map_structs(&text, &mut |s| Some(self.structured(wb, si, at, s)));
        }
        let lost = wb.sheets().iter().enumerate().flat_map(|(ti, s)| s.look.tables.iter().map(move |t| (ti, t)));
        for (ti, t) in lost.filter(|(_, t)| !self.list.iter().any(|l| l.1.name == t.name)) {
            if text.to_lowercase().contains(&t.name.to_lowercase()) {
                if let Ok(a) = t.cells_of(&wb.sheets()[ti], &StructRef::default(), None) {
                    text = rename_table(&text, &t.name, &ref_text(&reference(Some(wb.sheets()[ti].name.clone()), a)));
                }
            }
        }
        text
    }

    fn structured(&self, wb: &Workbook, si: usize, at: Option<CellCoord>, s: &StructRef) -> String {
        let sheet = &wb.sheets()[si];
        if let Some((ti, _)) = wb.table_cells(si, at, s) {
            let own = &wb.sheets()[ti];
            let same = |t: &Table| match &s.table {
                Some(n) => t.name.to_lowercase() == n.to_lowercase(),
                None => at.is_some_and(|at| t.area_in(own).contains(at)),
            };
            let from = own.look.tables.iter().find(|t| same(t));
            let to = from.and_then(|f| self.list.iter().find(|t| t.1.name == f.name));
            if let (Some(from), Some((_, to))) = (from, to) {
                let title = |n: &str| from.column(own, n).and_then(|c| to.columns.get((c - to.area.c0) as usize)).cloned().unwrap_or_else(|| n.to_string());
                let column = if s.column.is_empty() { String::new() } else { title(&s.column) };
                return struct_file_text(&StructRef { table: Some(to.name.clone()), column, last: s.last.as_deref().map(title), ..s.clone() });
            }
        }
        match Evaluator::new(wb, &sheet.name, at).struct_ref(s) {
            Ok(mut r) => {
                r.sheet = r.sheet.filter(|n| !n.eq_ignore_ascii_case(&sheet.name));
                r.start.row_abs = !s.at;
                r.end.iter_mut().for_each(|e| e.row_abs = !s.at);
                ref_text(&r)
            }
            Err(e) => e.as_str().to_string(),
        }
    }

    /// The formula of a defined name for a file.
    pub(crate) fn name(&self, wb: &Workbook, formula: &str, relative: bool) -> String {
        let text = self.text(wb, 0, None, formula);
        if relative {
            return text;
        }
        // here `Sheet1!A1` means that very cell, in a file it counts from the cell using the name
        map_refs(&text, &mut |r| {
            let mut r = r.clone();
            (r.start.row_abs, r.start.col_abs) = (true, true);
            r.end.iter_mut().for_each(|e| (e.row_abs, e.col_abs) = (true, true));
            Edit::Replace(r)
        })
    }

    /// The part of table `k` (counted from 0 over the whole file); `filter` is the one of its sheet.
    pub(crate) fn part(&self, wb: &Workbook, k: usize, filter: Option<&AutoFilter>, styles: &mut StyleSheet) -> String {
        let (si, t) = &self.list[k];
        let sh = &wb.sheets()[*si];
        let name = escape(&t.name, true);
        let mut x = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="{}" name="{name}" displayName="{name}" ref="{}""#,
            k + 1,
            t.area.label()
        );
        x.push_str(if t.header { "" } else { r#" headerRowCount="0""# });
        x.push_str(if t.totals { r#" totalsRowCount="1">"# } else { r#" totalsRowShown="0">"# });
        if t.header && t.filter {
            x.push_str(&table_filter(sh, t, filter, styles));
        }
        x.push_str(&format!(r#"<tableColumns count="{}">"#, t.columns.len()));
        for (i, title) in t.columns.iter().enumerate() {
            let col = t.area.c0 + i as u32;
            x.push_str(&format!(r#"<tableColumn id="{}" name="{}""#, i + 1, escape_attr(title)));
            let mut inside = String::new();
            // a formula every record has
            let first = sh.cell(CellCoord::new(t.body_top(), col)).map_or("", |c| c.input.as_str());
            let everywhere = || (t.body_top()..=t.body_end()).all(|r| sh.cell(CellCoord::new(r, col)).is_some_and(|c| c.input == first));
            if first.starts_with('=') && first.contains('[') && !aegis_core::formula::rewrite::has_relative(first) && everywhere() {
                let f = self.text(wb, *si, Some(CellCoord::new(t.body_top(), col)), first);
                inside.push_str(&format!("<calculatedColumnFormula>{}</calculatedColumnFormula>", escape(&formula_to_ooxml(&f), false)));
            }
            if t.totals {
                let at = CellCoord::new(t.area.r1, col);
                match sh.cell(at) {
                    Some(c) if c.input.starts_with('=') => {
                        let f = self.text(wb, *si, Some(at), &c.input);
                        let known = ["average", "countNums", "count", "max", "min", "", "stdDev", "", "sum", "var"];
                        let code =
                            f.strip_prefix("=SUBTOTAL(1").and_then(|r| r.get(..3)).filter(|c| c.ends_with(',')).and_then(|c| c[..2].parse::<usize>().ok());
                        let own = struct_file_text(&StructRef { table: Some(t.name.clone()), column: title.clone(), ..Default::default() });
                        let kind = code.and_then(|c| known.get(c.wrapping_sub(1))).filter(|k| !k.is_empty() && f.ends_with(&format!(",{own})")));
                        match kind {
                            Some(k) => x.push_str(&format!(r#" totalsRowFunction="{k}""#)),
                            None => {
                                x.push_str(r#" totalsRowFunction="custom""#);
                                inside.push_str(&format!("<totalsRowFormula>{}</totalsRowFormula>", escape(&formula_to_ooxml(&f), false)));
                            }
                        }
                    }
                    Some(c) => {
                        if let Value::Text(s) = &c.value {
                            x.push_str(&format!(r#" totalsRowLabel="{}""#, escape_attr(s)));
                        }
                    }
                    None => {}
                }
            }
            x.push_str(&if inside.is_empty() { "/>".to_string() } else { format!(">{inside}</tableColumn>") });
        }
        x.push_str("</tableColumns>");
        if !t.style.is_empty() {
            let attrs: String = t.style.iter().map(|(k, v)| format!(r#" {k}="{}""#, escape(v, true))).collect();
            x.push_str(&format!("<tableStyleInfo{attrs}/>"));
        }
        x.push_str("</table>");
        x
    }
}

/// Names that belong to one sheet, by (position of the sheet, name in lower case), and what they are
/// called here, where every name belongs to the workbook.
pub(crate) type OwnNames = HashMap<(usize, String), String>;

/// A formula of sheet `own` with those names as they are called here.
pub(crate) fn rename_own(f: &str, own: Option<usize>, sheets: &[String], names: &OwnNames) -> String {
    if names.is_empty() {
        return f.to_string();
    }
    let position = |n: &str| sheets.iter().position(|s| s.to_lowercase() == n.to_lowercase());
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '\\' | '$');
    let mut out = String::with_capacity(f.len());
    let mut rest = f;
    // the sheet written before a `!`, with its text
    let mut on: Option<(Option<usize>, &str)> = None;
    while let Some(c) = rest.chars().next() {
        let len = match c {
            '"' | '\'' => {
                let mut end = rest.len();
                let mut i = 1;
                while let Some(k) = rest[i..].find(c) {
                    i += k + 1;
                    if !rest[i..].starts_with(c) {
                        end = i;
                        break;
                    }
                    i += 1;
                }
                end
            }
            '[' => rest.find(']').map_or(rest.len(), |k| k + 1),
            c if word(c) => rest.find(|c| !word(c)).unwrap_or(rest.len()),
            c => c.len_utf8(),
        };
        let (piece, after) = rest.split_at(len);
        rest = after;
        if (c == '\'' || word(c)) && after.starts_with('!') && on.is_none() {
            let name = if c == '\'' { piece.trim_matches('\'').replace("''", "'") } else { piece.to_string() };
            on = Some((position(&name), piece));
            rest = &after[1..];
            continue;
        }
        let sheet = match on {
            Some((s, _)) => s,
            None => own,
        };
        let new = if word(c) && !after.starts_with('(') { sheet.and_then(|s| names.get(&(s, piece.to_lowercase()))) } else { None };
        if let (Some((_, text)), None) = (on, new) {
            out.push_str(text);
            out.push('!');
        }
        on = None;
        out.push_str(new.map_or(piece, String::as_str));
    }
    if let Some((_, text)) = on {
        out.push_str(text);
        out.push('!');
    }
    out
}

// ---- what-if data tables ---------------------------------------------------------------------------

/// The formula of `<f t="dataTable" ref="B3:C4" .../>`: the values stand in the row above and the
/// column to the left of the results, the formulas in the corner or in the other of the two.
pub(crate) fn data_table_text(area: Area, attrs: &[(String, String)]) -> Option<String> {
    let attr = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let on = |k: &str| matches!(attr(k), Some("1" | "true"));
    let input = |k: &str| attr(k).and_then(CellCoord::from_a1).map(|c| c.to_a1());
    if area.r0 == 0 || area.c0 == 0 || on("del1") || on("dt2D") && on("del2") {
        return None;
    }
    let row = Area::new(CellCoord::new(area.r0 - 1, area.c0), CellCoord::new(area.r0 - 1, area.c1)).label();
    let column = Area::new(CellCoord::new(area.r0, area.c0 - 1), CellCoord::new(area.r1, area.c0 - 1)).label();
    let first = input("r1")?;
    Some(if on("dt2D") {
        let corner = CellCoord::new(area.r0 - 1, area.c0 - 1).to_a1();
        format!("DATATABLE({corner},{row},{first},{column},{})", input("r2")?)
    } else if on("dtr") {
        format!("DATATABLE({column},{row},{first})")
    } else {
        format!("DATATABLE({row},,,{column},{first})")
    })
}

/// The other way round; None when the values are elsewhere, where Excel cannot have them.
pub(crate) fn data_table_xml(sh: &Sheet, at: CellCoord, expr: &Expr) -> Option<String> {
    let Expr::Call(name, args) = expr else { return None };
    if name != "DATATABLE" || at.row == 0 || at.col == 0 {
        return None;
    }
    let area = |i: usize| match args.get(i) {
        Some(Expr::Ref(r)) if !r.whole_col && r.sheet.as_ref().is_none_or(|s| s.eq_ignore_ascii_case(&sh.name)) => {
            let end = r.end.as_ref().unwrap_or(&r.start);
            Some(Area::new(CellCoord::new(r.start.row, r.start.col), CellCoord::new(end.row, end.col)))
        }
        _ => None,
    };
    let given = |i: usize| args.get(i).is_some_and(|a| !matches!(a, Expr::Missing));
    let (rows, cols) = sh.cell(at)?.spill.as_ref().map_or((1, 1), |a| (a.rows as u64, a.cols as u32));
    let whole = Area::new(at, CellCoord::new(at.row + rows - 1, at.col + cols - 1));
    let above = Area::new(CellCoord::new(at.row - 1, at.col), CellCoord::new(at.row - 1, whole.c1));
    let left = Area::new(CellCoord::new(at.row, at.col - 1), CellCoord::new(whole.r1, at.col - 1));
    let corner = CellCoord::new(at.row - 1, at.col - 1);
    let (across, down) = (given(1), given(3));
    let fits = match (across, down) {
        (true, true) => area(0)? == Area::new(corner, corner) && area(1)? == above && area(3)? == left,
        (true, false) => area(0)? == left && area(1)? == above,
        (false, true) => area(0)? == above && area(3)? == left,
        _ => false,
    };
    if !fits {
        return None;
    }
    let input = |i: usize| area(i).map(|a| a.start().to_a1());
    let inputs = match (across, down) {
        (true, true) => format!(r#"dt2D="1" dtr="1" r1="{}" r2="{}""#, input(2)?, input(4)?),
        (true, false) => format!(r#"dt2D="0" dtr="1" r1="{}""#, input(2)?),
        _ => format!(r#"dt2D="0" dtr="0" r1="{}""#, input(4)?),
    };
    Some(format!(r#"<f t="dataTable" ref="{}" {inputs}/>"#, whole.label()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_one_sheet() {
        let sheets = ["1월".to_string(), "Q 2".to_string()];
        let names = OwnNames::from([((0, "매출".to_string()), "매출".to_string()), ((1, "매출".to_string()), "매출_Q_2".to_string())]);
        for (own, f, want) in [
            (0, "SUM(매출)*매출액", "SUM(매출)*매출액"),
            (1, "SUM(매출)&\"매출\"", "SUM(매출_Q_2)&\"매출\""),
            (0, "'Q 2'!매출+'Q 2'!A1+1월!매출", "매출_Q_2+'Q 2'!A1+매출"),
        ] {
            assert_eq!(rename_own(f, Some(own), &sheets, &names), want);
        }
    }
}
