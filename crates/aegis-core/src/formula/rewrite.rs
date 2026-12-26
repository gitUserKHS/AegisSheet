//! Reference rewriting: references move when rows or columns are inserted or deleted, follow a
//! renamed sheet, become `#REF!` when their sheet or cells are deleted, and shift when a formula is
//! copied or filled. Only reference tokens change; the rest of the text stays as written.

use super::parser::{lex, RefExpr, RefPart, StructRef, Tok};
use crate::value::{col_name, CellCoord};

/// Highest row index (Excel's 1,048,576 rows).
pub const LAST_ROW: u64 = 1_048_575;
/// Highest column index (XFD).
pub const LAST_COL: u32 = 16_383;

/// Which kind of line a structural edit inserts or deletes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Rows,
    Cols,
}

/// What to do with one reference.
pub enum Edit {
    Keep,
    Replace(RefExpr),
    /// the reference points at deleted cells or a deleted sheet
    Invalid,
}

/// `Sheet!` prefix, quoted when the name needs it (`'My Sheet'!`).
pub fn sheet_prefix(name: &str) -> String {
    let plain = !name.is_empty()
        && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.' || (c as u32) >= 0x80)
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && super::parser::parse_cell_part(name).is_none()
        && !row_column_style(name);
    if plain {
        format!("{name}!")
    } else {
        format!("'{}'!", name.replace('\'', "''"))
    }
}

/// `R1C1`, `RC` and names that start like one: Excel reads them as references without quotes.
fn row_column_style(name: &str) -> bool {
    let rest = name.trim_start_matches(['R', 'r', 'C', 'c']);
    rest.len() < name.len() && (rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit()))
}

fn part_text(p: &RefPart, whole_col: bool) -> String {
    let mut s = String::new();
    if p.col_abs {
        s.push('$');
    }
    s.push_str(&col_name(p.col));
    if !whole_col {
        if p.row_abs {
            s.push('$');
        }
        s.push_str(&(p.row + 1).to_string());
    }
    s
}

/// Formula text of a reference.
pub fn ref_text(r: &RefExpr) -> String {
    let mut s = r.sheet.as_deref().map(sheet_prefix).unwrap_or_default();
    if let Some(e) = r.end.filter(|e| !r.whole_col && r.start.col == 0 && e.col == LAST_COL && r.start.col_abs && e.col_abs) {
        // whole rows: 1:3
        let row = |p: &RefPart| format!("{}{}", if p.row_abs { "$" } else { "" }, p.row + 1);
        return s + &row(&r.start) + ":" + &row(&e);
    }
    s.push_str(&part_text(&r.start, r.whole_col));
    if let Some(e) = &r.end {
        s.push(':');
        s.push_str(&part_text(e, r.whole_col));
    }
    s
}

/// Applies `f` to every reference of a formula (with or without the leading `=`). Text that does
/// not lex is returned unchanged.
pub fn map_refs(src: &str, f: &mut dyn FnMut(&RefExpr) -> Edit) -> String {
    let Ok(toks) = lex(src) else { return src.to_string() };
    let mut out = String::with_capacity(src.len() + 8);
    let mut last = 0;
    for t in &toks {
        if let Tok::Ref(r) = &t.tok {
            let new = match f(r) {
                Edit::Keep => continue,
                Edit::Replace(n) => ref_text(&n),
                Edit::Invalid => "#REF!".to_string(),
            };
            out.push_str(&src[last..t.start]);
            out.push_str(&new);
            last = t.end;
        }
    }
    if last == 0 {
        return src.to_string();
    }
    out.push_str(&src[last..]);
    out
}

fn on_sheet(r: &RefExpr, host: &str, target: &str) -> bool {
    r.sheet.as_deref().unwrap_or(host).eq_ignore_ascii_case(target)
}

/// New position of a line after inserting (`count > 0`) or deleting (`count < 0`) lines at `at`;
/// None when the line itself was deleted or pushed past `last`.
pub fn shift_line(pos: u64, at: u64, count: i64, last: u64) -> Option<u64> {
    if count >= 0 {
        let p = if pos >= at { pos + count as u64 } else { pos };
        (p <= last).then_some(p)
    } else {
        let n = count.unsigned_abs();
        if pos < at {
            Some(pos)
        } else if pos >= at + n {
            Some(pos - n)
        } else {
            None
        }
    }
}

/// New span of lines `a..=b` after an insert or delete; None when all of it was deleted.
pub fn shift_span(a: u64, b: u64, at: u64, count: i64, last: u64) -> Option<(u64, u64)> {
    if count >= 0 {
        let n = count as u64;
        let na = if a >= at { a + n } else { a };
        let nb = if b >= at { b + n } else { b };
        if na > last {
            return None;
        }
        Some((na, nb.min(last)))
    } else {
        let n = count.unsigned_abs();
        let end = at + n; // first line after the deleted block
        let na = if a < at {
            a
        } else if a >= end {
            a - n
        } else {
            at
        };
        let nb = if b < at {
            b
        } else if b >= end {
            b - n
        } else if at == 0 {
            return None;
        } else {
            at - 1
        };
        (nb >= na && !(a >= at && b < end)).then_some((na, nb))
    }
}

/// Moves references on `target` after inserting (`count > 0`) or deleting (`count < 0`) rows or
/// columns at `at`. `host` is the sheet the formula lives on (for references without a sheet).
pub fn shift_formula(src: &str, host: &str, target: &str, axis: Axis, at: u64, count: i64) -> String {
    map_refs(src, &mut |r| {
        if !on_sheet(r, host, target) || count == 0 {
            return Edit::Keep;
        }
        let mut n = r.clone();
        match axis {
            Axis::Rows => {
                if r.whole_col {
                    return Edit::Keep;
                }
                let end = r.end.unwrap_or(r.start);
                match shift_span(r.start.row.min(end.row), r.start.row.max(end.row), at, count, LAST_ROW) {
                    Some((a, b)) if r.end.is_some() => {
                        n.start.row = a;
                        if let Some(e) = &mut n.end {
                            e.row = b;
                        }
                    }
                    Some(_) => match shift_line(r.start.row, at, count, LAST_ROW) {
                        Some(p) => n.start.row = p,
                        None => return Edit::Invalid,
                    },
                    None => return Edit::Invalid,
                }
            }
            Axis::Cols => {
                let end = r.end.unwrap_or(r.start);
                let (lo, hi) = (r.start.col.min(end.col) as u64, r.start.col.max(end.col) as u64);
                // `3:5` stays the whole rows
                if (lo, hi) == (0, u64::from(LAST_COL)) {
                    return Edit::Keep;
                }
                match shift_span(lo, hi, at, count, LAST_COL as u64) {
                    Some((a, b)) if r.end.is_some() => {
                        n.start.col = a as u32;
                        if let Some(e) = &mut n.end {
                            e.col = b as u32;
                        }
                    }
                    Some(_) => match shift_line(r.start.col as u64, at, count, LAST_COL as u64) {
                        Some(p) => n.start.col = p as u32,
                        None => return Edit::Invalid,
                    },
                    None => return Edit::Invalid,
                }
            }
        }
        if n == *r {
            Edit::Keep
        } else {
            Edit::Replace(n)
        }
    })
}

/// Puts the upper left corner of a range first again, after `A3:$C4` has moved past its fixed column.
fn in_order(r: &mut RefExpr) {
    let RefExpr { start, end: Some(end), .. } = r else { return };
    if start.col > end.col {
        std::mem::swap(&mut start.col, &mut end.col);
        std::mem::swap(&mut start.col_abs, &mut end.col_abs);
    }
    if start.row > end.row {
        std::mem::swap(&mut start.row, &mut end.row);
        std::mem::swap(&mut start.row_abs, &mut end.row_abs);
    }
}

/// A formula copied from `from` to `to` with rows and columns changed over, as Excel does it: what was
/// three rows below is then three columns to the right. A reference whose corners all hold on to a row
/// or a column (`$A2`, `A$1:A$9`) stays as it is.
pub fn transpose(src: &str, from: CellCoord, to: CellCoord) -> String {
    let turn = |row: u64, col: u32| -> Option<(u64, u32)> {
        let c = i64::from(to.col) + row as i64 - from.row as i64;
        let r = to.row as i64 + i64::from(col) - i64::from(from.col);
        ((0..=i64::from(LAST_COL)).contains(&c) && (0..=LAST_ROW as i64).contains(&r)).then_some((r as u64, c as u32))
    };
    map_refs(src, &mut |r| {
        let mut n = r.clone();
        if let Some(e) = r.end.filter(|e| r.whole_col || (r.start.col == 0 && e.col == LAST_COL)) {
            // whole columns become whole rows, and those whole columns
            if if r.whole_col { r.start.col_abs && e.col_abs } else { r.start.row_abs && e.row_abs } {
                return Edit::Keep;
            }
            let line = |p: &RefPart| {
                if r.whole_col {
                    turn(from.row, p.col).map(|(row, _)| (row, p.col_abs))
                } else {
                    turn(p.row, from.col).map(|(_, col)| (u64::from(col), p.row_abs))
                }
            };
            let (Some((a, a_abs)), Some((b, b_abs))) = (line(&r.start), line(&e)) else { return Edit::Invalid };
            let part = |at: u64, abs: bool, col: u32| {
                if r.whole_col {
                    RefPart { row: at, col, row_abs: abs, col_abs: true }
                } else {
                    RefPart { row: 0, col: at as u32, row_abs: false, col_abs: abs }
                }
            };
            n = RefExpr { sheet: r.sheet.clone(), start: part(a, a_abs, 0), end: Some(part(b, b_abs, LAST_COL)), whole_col: !r.whole_col };
        } else {
            let holds = |p: &RefPart| p.row_abs || p.col_abs;
            if holds(&r.start) && r.end.as_ref().is_none_or(holds) {
                return Edit::Keep;
            }
            for p in std::iter::once(&mut n.start).chain(n.end.as_mut()) {
                let Some((row, col)) = turn(p.row, p.col) else { return Edit::Invalid };
                *p = RefPart { row, col, row_abs: p.col_abs, col_abs: p.row_abs };
            }
        }
        in_order(&mut n);
        Edit::Replace(n)
    })
}

/// Shifts the relative parts of references by (dr, dc), as copying or filling a formula does.
/// References pushed off the sheet become `#REF!`.
pub fn translate(src: &str, dr: i64, dc: i64) -> String {
    if dr == 0 && dc == 0 {
        return src.to_string();
    }
    let mv = |p: &mut RefPart, whole_col: bool| -> bool {
        if !p.col_abs {
            let c = p.col as i64 + dc;
            if !(0..=LAST_COL as i64).contains(&c) {
                return false;
            }
            p.col = c as u32;
        }
        if !p.row_abs && !whole_col {
            let r = p.row as i64 + dr;
            if !(0..=LAST_ROW as i64).contains(&r) {
                return false;
            }
            p.row = r as u64;
        }
        true
    };
    map_refs(src, &mut |r| {
        let mut n = r.clone();
        if !mv(&mut n.start, r.whole_col) {
            return Edit::Invalid;
        }
        if let Some(e) = &mut n.end {
            if !mv(e, r.whole_col) {
                return Edit::Invalid;
            }
            in_order(&mut n);
        }
        if n == *r {
            Edit::Keep
        } else {
            Edit::Replace(n)
        }
    })
}

/// References naming sheet `old` name `new` instead.
pub fn rename_sheet(src: &str, old: &str, new: &str) -> String {
    let src = map_refs(src, &mut |r| match &r.sheet {
        Some(s) if s.eq_ignore_ascii_case(old) => Edit::Replace(RefExpr { sheet: Some(new.to_string()), ..r.clone() }),
        Some(_) => match r.sheet_span() {
            Some((a, b)) if a.eq_ignore_ascii_case(old) => Edit::Replace(RefExpr { sheet: Some(format!("{new}:{b}")), ..r.clone() }),
            Some((a, b)) if b.eq_ignore_ascii_case(old) => Edit::Replace(RefExpr { sheet: Some(format!("{a}:{new}")), ..r.clone() }),
            _ => Edit::Keep,
        },
        None => Edit::Keep,
    });
    map_structs(&src, &mut |s| {
        let named = s.table.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(old));
        named.then(|| struct_text(&StructRef { table: Some(new.to_string()), ..s.clone() }))
    })
}

/// A column name inside the brackets of a structured reference.
fn column_text(name: &str) -> String {
    let mut esc = String::new();
    for c in name.chars() {
        if matches!(c, '[' | ']' | '#' | '\'') {
            esc.push('\'');
        }
        esc.push(c);
    }
    esc
}

/// Text of a structured reference: `Table[Column]`, `[@[Column]]`, `Table[[#Totals],[a]:[b]]`.
pub fn struct_text(s: &StructRef) -> String {
    let lead = s.table.as_deref().map(|t| sheet_prefix(t).trim_end_matches('!').to_string()).unwrap_or_default();
    let columns = match &s.last {
        _ if s.column.is_empty() => String::new(),
        Some(last) => format!("[{}]:[{}]", column_text(&s.column), column_text(last)),
        None => format!("[{}]", column_text(&s.column)),
    };
    if s.at {
        // `[@Qty]`, but `[@[Unit price]]`
        let simple = s.last.is_none() && !s.column.is_empty() && s.column.chars().all(|c| c.is_alphanumeric() || c == '_');
        return if simple { format!("{lead}[@{}]", s.column) } else { format!("{lead}[@{columns}]") };
    }
    let all = s.headers && s.data && s.totals;
    let mut items: Vec<String> = if all {
        vec!["[#All]".into()]
    } else {
        [(s.headers, "[#Headers]"), (s.data, "[#Data]"), (s.totals, "[#Totals]")].into_iter().filter(|p| p.0).map(|p| p.1.to_string()).collect()
    };
    if !columns.is_empty() {
        items.push(columns);
    }
    match &items[..] {
        [] => format!("{lead}[]"),
        [one] if s.last.is_none() || s.column.is_empty() => format!("{lead}{one}"),
        list => format!("{lead}[{}]", list.join(",")),
    }
}

/// The same as an .xlsx file has it, where the table is always named and `@` is written out.
pub fn struct_file_text(s: &StructRef) -> String {
    if !s.at {
        return struct_text(s);
    }
    let lead = s.table.as_deref().map(|t| sheet_prefix(t).trim_end_matches('!').to_string()).unwrap_or_default();
    match &s.last {
        _ if s.column.is_empty() => format!("{lead}[#This Row]"),
        Some(last) => format!("{lead}[[#This Row],[{}]:[{}]]", column_text(&s.column), column_text(last)),
        None => format!("{lead}[[#This Row],[{}]]", column_text(&s.column)),
    }
}

/// Puts what `f` answers in the place of every structured reference; None keeps it.
pub fn map_structs(src: &str, f: &mut dyn FnMut(&StructRef) -> Option<String>) -> String {
    let Ok(toks) = lex(src) else { return src.to_string() };
    let mut out = String::with_capacity(src.len() + 8);
    let mut last = 0;
    for t in &toks {
        if let Tok::Struct(table, inner) = &t.tok {
            let Some(s) = super::parser::split_struct(inner) else { continue };
            let Some(new) = f(&StructRef { table: table.clone(), ..s }) else { continue };
            out.push_str(&src[last..t.start]);
            out.push_str(&new);
            last = t.end;
        }
    }
    if last == 0 {
        return src.to_string();
    }
    out.push_str(&src[last..]);
    out
}

/// Structured references to column `old` of `sheet` name `new` instead (`host` is the sheet
/// holding the formula).
pub fn rename_column(src: &str, host: &str, sheet: &str, old: &str, new: &str) -> String {
    let same = |c: &str| c.eq_ignore_ascii_case(old);
    map_structs(src, &mut |s| {
        let target = s.table.as_deref().unwrap_or(host);
        if !target.eq_ignore_ascii_case(sheet) || !(same(&s.column) || s.last.as_deref().is_some_and(same)) {
            return None;
        }
        let name = |c: &str| if same(c) { new.to_string() } else { c.to_string() };
        Some(struct_text(&StructRef { column: name(&s.column), last: s.last.as_deref().map(name), ..s.clone() }))
    })
}

/// Structured references to the table `old` name `new` instead, and its bare name too.
pub fn rename_table(src: &str, old: &str, new: &str) -> String {
    let src = map_structs(src, &mut |s| {
        let named = s.table.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(old));
        named.then(|| struct_text(&StructRef { table: Some(new.to_string()), ..s.clone() }))
    });
    let Ok(toks) = lex(&src) else { return src };
    let mut out = String::with_capacity(src.len() + 8);
    let mut last = 0;
    for (i, t) in toks.iter().enumerate() {
        if matches!(&t.tok, Tok::Ident(n) if n.eq_ignore_ascii_case(old)) && toks.get(i + 1).is_none_or(|n| n.tok != Tok::LParen) {
            out.push_str(&src[last..t.start]);
            out.push_str(new);
            last = t.end;
        }
    }
    out.push_str(&src[last..]);
    out
}

/// The formula of a name whose references count from the cell that uses it (Excel stores them as
/// seen from A1): they start again at the other end of the sheet when they run off it.
pub fn seen_from(src: &str, at: crate::value::CellCoord) -> String {
    map_refs(src, &mut |r| {
        let mv = |p: &RefPart| RefPart {
            row: if p.row_abs || r.whole_col { p.row } else { (p.row + at.row) % (LAST_ROW + 1) },
            col: if p.col_abs { p.col } else { (p.col + at.col) % (LAST_COL + 1) },
            ..*p
        };
        Edit::Replace(RefExpr { start: mv(&r.start), end: r.end.as_ref().map(mv), ..r.clone() })
    })
}

/// Whether a formula has a reference with a part that is not fixed.
pub fn has_relative(src: &str) -> bool {
    let mut found = false;
    map_refs(src, &mut |r| {
        let whole_row = r.start.col == 0 && r.end.is_some_and(|e| e.col == LAST_COL);
        found |= [Some(r.start), r.end].iter().flatten().any(|p| !p.col_abs && !whole_row || !p.row_abs && !r.whole_col);
        Edit::Keep
    });
    found
}

/// An array formula entered over more or fewer cells than its result has: the result is repeated
/// where it has one row or column, `#N/A` where it ends, and cut off at the end of the cells.
pub fn wrap_filled(text: &str, rows: u64, cols: u32) -> String {
    format!("=TAKE(IF(SEQUENCE({rows},{cols}),{}),{rows},{cols})", text.trim_start_matches('='))
}

/// The formula inside `wrap_filled`, with the rows and columns.
pub fn unwrap_filled(text: &str) -> Option<(&str, u64, u32)> {
    let rest = text.strip_prefix("=TAKE(IF(SEQUENCE(")?;
    let (size, rest) = rest.split_once("),")?;
    let (rows, cols) = size.split_once(',')?;
    let inner = rest.strip_suffix(&format!("),{size})"))?;
    Some((inner, rows.parse().ok()?, cols.parse().ok()?))
}

/// References to a deleted sheet become `#REF!`. One over several sheets that began or ended with
/// it now does so with its neighbour; `sheets` are the names in order, the deleted one included.
pub fn delete_sheet(src: &str, name: &str, sheets: &[String]) -> String {
    let place = |n: &str| sheets.iter().position(|s| s.eq_ignore_ascii_case(n));
    map_refs(src, &mut |r| {
        if r.sheet.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(name)) {
            return Edit::Invalid;
        }
        let Some((a, b)) = r.sheet_span().filter(|(a, b)| [a, b].iter().any(|s| s.eq_ignore_ascii_case(name))) else { return Edit::Keep };
        let (Some(i), Some(j)) = (place(a), place(b)) else { return Edit::Invalid };
        if i == j {
            return Edit::Invalid;
        }
        // one step towards the other end
        let step = |from: usize, to: usize| if from < to { from + 1 } else { from - 1 };
        let (i, j) = if a.eq_ignore_ascii_case(name) { (step(i, j), j) } else { (i, step(j, i)) };
        let sheet = if i == j { sheets[i].clone() } else { format!("{}:{}", sheets[i], sheets[j]) };
        Edit::Replace(RefExpr { sheet: Some(sheet), ..r.clone() })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers of Excel 2016.
    #[test]
    fn transposed_and_copied_ranges() {
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        for (f, from, to, want) in [
            ("=A2", "B3", "H3", "=G2"),
            ("=A3", "B5", "H3", "=F2"),
            ("=$A2+A$2+$A$2", "D6", "J3", "=$A2+A$2+$A$2"),
            ("=SUM($A2:$B2,A$2:$B3)", "D6", "J3", "=SUM($A2:$B2,A$2:$B3)"),
            ("=SUM(A3:$C5)", "B3", "H3", "=SUM(H2:J$4)"),
            ("=Sheet1!B1", "D6", "J3", "=Sheet1!E1"),
            ("=B1", "H9", "D5", "=#REF!"),
            ("=SUM($A:$B)+SUM($2:$3)", "D6", "J3", "=SUM($A:$B)+SUM($2:$3)"),
            ("=SUM(A:B)", "B1", "B5", "=SUM(4:5)"),
            ("=SUM(2:3)", "D1", "D5", "=SUM(E:F)"),
        ] {
            assert_eq!(transpose(f, at(from), at(to)), want, "{f}");
        }
        assert_eq!(translate("=SUM(A3:$C4)", -1, 4), "=SUM($C2:E3)");
        assert_eq!(translate("=SUM(3:5)", 1, 1), "=SUM(4:6)");
    }

    #[test]
    fn structured_reference_renames() {
        assert_eq!(rename_column("=SUM([Qty])+[@Qty]+Other[Qty]", "S", "S", "qty", "Count"), "=SUM([Count])+[@Count]+Other[Qty]");
        assert_eq!(rename_column("=Data[Price]", "S", "Data", "Price", "Unit Price"), "=Data[Unit Price]");
        assert_eq!(rename_sheet("=Data[Price]+Data!A1", "Data", "My Data"), "='My Data'[Price]+'My Data'!A1");
    }

    #[test]
    fn structural_shifts() {
        // insert 2 rows before row 3 (index 2)
        assert_eq!(shift_formula("=A1+A3*$B$5", "S", "S", Axis::Rows, 2, 2), "=A1+A5*$B$7");
        assert_eq!(shift_formula("=SUM(A1:A10)", "S", "S", Axis::Rows, 2, 2), "=SUM(A1:A12)");
        assert_eq!(shift_formula("=SUM(A:A)", "S", "S", Axis::Rows, 0, 5), "=SUM(A:A)");
        // other sheet untouched unless qualified
        assert_eq!(shift_formula("=A3+Data!A3", "S", "Data", Axis::Rows, 0, 1), "=A3+Data!A4");
        // delete rows 2..3 (indices 1, 2)
        assert_eq!(shift_formula("=A2", "S", "S", Axis::Rows, 1, -2), "=#REF!");
        assert_eq!(shift_formula("=A5+SUM(A1:A4)", "S", "S", Axis::Rows, 1, -2), "=A3+SUM(A1:A2)");
        assert_eq!(shift_formula("=SUM(A2:A3)", "S", "S", Axis::Rows, 1, -2), "=SUM(#REF!)");
        // columns, quoted sheets, strings untouched
        assert_eq!(shift_formula("='My Sheet'!B1&\"B1\"", "S", "my sheet", Axis::Cols, 0, 1), "='My Sheet'!C1&\"B1\"");
        assert_eq!(shift_formula("=SUM(B:D)", "S", "S", Axis::Cols, 2, -1), "=SUM(B:C)");
    }

    #[test]
    fn copy_rename_delete() {
        assert_eq!(translate("=A1+$A1+A$1+$A$1", 1, 1), "=B2+$A2+B$1+$A$1");
        assert_eq!(translate("=A1", -1, 0), "=#REF!");
        assert_eq!(translate("=SUM(A1:B2)*2", 2, 0), "=SUM(A3:B4)*2");
        assert_eq!(rename_sheet("=Old!A1+old!B2+A1", "Old", "New Name"), "='New Name'!A1+'New Name'!B2+A1");
        let sheets = ["Jan", "Feb", "Gone", "Mar"].map(String::from);
        assert_eq!(delete_sheet("=Gone!A1+A1", "gone", &sheets), "=#REF!+A1");
        assert_eq!(delete_sheet("=SUM(Jan:Gone!A1)+SUM(Gone:Mar!A1)", "gone", &sheets), "=SUM('Jan:Feb'!A1)+SUM(Mar!A1)");
        assert_eq!(rename_sheet("=SUM(Jan:Mar!A1)", "Mar", "3 월"), "=SUM('Jan:3 월'!A1)");
        assert_eq!(translate("=SUM(Jan:Mar!A1:A3)", 1, 0), "=SUM('Jan:Mar'!A2:A4)");
        assert_eq!(translate("=LOG10(A1)", 1, 0), "=LOG10(A2)");
    }
}
