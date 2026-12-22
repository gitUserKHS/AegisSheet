//! Reference rewriting: references move when rows or columns are inserted or deleted, follow a
//! renamed sheet, become `#REF!` when their sheet or cells are deleted, and shift when a formula is
//! copied or filled. Only reference tokens change; the rest of the text stays as written.

use super::parser::{lex, RefExpr, RefPart, Tok};
use crate::value::col_name;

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
        && super::parser::parse_cell_part(name).is_none();
    if plain {
        format!("{name}!")
    } else {
        format!("'{}'!", name.replace('\'', "''"))
    }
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
        _ => Edit::Keep,
    });
    map_structs(&src, &mut |table, column, at| match table {
        Some(t) if t.eq_ignore_ascii_case(old) => Some(struct_text(Some(new), column, at)),
        _ => None,
    })
}

/// Text of a structured reference: `Table[Column]`, `[@[Column]]`.
pub fn struct_text(table: Option<&str>, column: &str, at: bool) -> String {
    let mut esc = String::new();
    for c in column.chars() {
        if matches!(c, '[' | ']' | '#' | '\'') {
            esc.push('\'');
        }
        esc.push(c);
    }
    let lead = table.map(|t| sheet_prefix(t).trim_end_matches('!').to_string()).unwrap_or_default();
    if at {
        format!("{lead}[@[{esc}]]")
    } else {
        format!("{lead}[{esc}]")
    }
}

/// Applies `f(table, column, at)` to every structured reference; None keeps it.
pub fn map_structs(src: &str, f: &mut dyn FnMut(Option<&str>, &str, bool) -> Option<String>) -> String {
    let Ok(toks) = lex(src) else { return src.to_string() };
    let mut out = String::with_capacity(src.len() + 8);
    let mut last = 0;
    for t in &toks {
        if let Tok::Struct(table, inner) = &t.tok {
            let Some((column, at)) = super::parser::split_struct(inner) else { continue };
            let Some(new) = f(table.as_deref(), &column, at) else { continue };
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
    map_structs(src, &mut |table, column, at| {
        let target = table.unwrap_or(host);
        (target.eq_ignore_ascii_case(sheet) && column.eq_ignore_ascii_case(old)).then(|| struct_text(table, new, at))
    })
}

/// References to a deleted sheet become `#REF!`.
pub fn delete_sheet(src: &str, name: &str) -> String {
    map_refs(src, &mut |r| match &r.sheet {
        Some(s) if s.eq_ignore_ascii_case(name) => Edit::Invalid,
        _ => Edit::Keep,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_reference_renames() {
        assert_eq!(rename_column("=SUM([Qty])+[@Qty]+Other[Qty]", "S", "S", "qty", "Count"), "=SUM([Count])+[@[Count]]+Other[Qty]");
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
        assert_eq!(delete_sheet("=Gone!A1+A1", "gone"), "=#REF!+A1");
        assert_eq!(translate("=LOG10(A1)", 1, 0), "=LOG10(A2)");
    }
}
