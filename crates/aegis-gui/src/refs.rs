//! The cell references written in a formula, so that the screen can colour each one and outline
//! the cells it means while the formula is being typed.

use crate::model::{Rect, MAX_COLS, MAX_ROWS};
use aegis_core::CellCoord;

/// One reference: where it stands in the text (in characters) and the cells it means.
#[derive(Clone, Debug, PartialEq)]
pub struct Reference {
    pub start: usize,
    pub end: usize,
    /// the sheet written before `!`; None for the sheet of the formula
    pub sheet: Option<String>,
    pub cells: Rect,
}

impl Reference {
    fn same_cells(&self, other: &Reference) -> bool {
        self.cells == other.cells
            && match (&self.sheet, &other.sheet) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                (None, None) => true,
                _ => false,
            }
    }
}

/// `$B$7`, `B`, or `7`: the column and the row that are given.
fn corner(word: &str) -> Option<(Option<u32>, Option<u64>)> {
    let plain = word.replace('$', "");
    let split = plain.find(|c: char| c.is_ascii_digit()).unwrap_or(plain.len());
    let (letters, digits) = plain.split_at(split);
    if !letters.chars().all(|c| c.is_ascii_alphabetic()) || !digits.chars().all(|c| c.is_ascii_digit()) || letters.len() > 3 {
        return None;
    }
    let column = match letters {
        "" => None,
        l => Some(CellCoord::from_a1(&format!("{}1", l.to_ascii_uppercase()))?.col).filter(|c| *c < MAX_COLS).map(Some)?,
    };
    let row = match digits {
        "" => None,
        d if d.starts_with('0') => return None,
        d => Some(d.parse::<u64>().ok()?.checked_sub(1)?).filter(|r| *r < MAX_ROWS).map(Some)?,
    };
    (column.is_some() || row.is_some()).then_some((column, row))
}

fn area(a: (Option<u32>, Option<u64>), b: (Option<u32>, Option<u64>)) -> Option<Rect> {
    match (a, b) {
        ((Some(c), Some(r)), (Some(d), Some(s))) => Some(Rect::of(CellCoord::new(r, c), CellCoord::new(s, d))),
        // whole columns and whole rows
        ((Some(c), None), (Some(d), None)) => Some(Rect::of(CellCoord::new(0, c), CellCoord::new(MAX_ROWS - 1, d))),
        ((None, Some(r)), (None, Some(s))) => Some(Rect::of(CellCoord::new(r, 0), CellCoord::new(s, MAX_COLS - 1))),
        _ => None,
    }
}

/// The references of a formula in the order they are written; none in ordinary text.
pub fn references(text: &str) -> Vec<Reference> {
    let ch: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    if ch.first() != Some(&'=') {
        return out;
    }
    let word_char = |c: char| c.is_alphanumeric() || matches!(c, '$' | '_' | '.');
    let word_end = |from: usize| (from..ch.len()).find(|&i| !word_char(ch[i])).unwrap_or(ch.len());
    let text_of = |a: usize, b: usize| ch[a..b].iter().collect::<String>();
    let mut i = 1;
    while i < ch.len() {
        if ch[i] == '"' {
            i = (i + 1..ch.len()).find(|&k| ch[k] == '"').map_or(ch.len(), |k| k + 1);
            continue;
        }
        let start = i;
        let mut sheet = None;
        if ch[i] == '\'' {
            // a quoted sheet name; '' stands for one quote
            let mut k = i + 1;
            let mut name = String::new();
            while k < ch.len() {
                if ch[k] == '\'' {
                    if ch.get(k + 1) != Some(&'\'') {
                        break;
                    }
                    k += 1;
                }
                name.push(ch[k]);
                k += 1;
            }
            i = (k + 1).min(ch.len());
            if ch.get(i) != Some(&'!') {
                continue;
            }
            i += 1;
            sheet = Some(name);
        } else if !word_char(ch[i]) {
            i += 1;
            continue;
        }
        let mut end = word_end(i);
        if sheet.is_none() && ch.get(end) == Some(&'!') {
            sheet = Some(text_of(i, end));
            i = end + 1;
            end = word_end(i);
        }
        let first = corner(&text_of(i, end));
        let mut cells = None;
        if let Some(a) = first {
            if ch.get(end) == Some(&':') {
                let tail = word_end(end + 1);
                if let Some(r) = corner(&text_of(end + 1, tail)).and_then(|b| area(a, b)) {
                    cells = Some(r);
                    end = tail;
                }
            }
            if cells.is_none() && matches!(a, (Some(_), Some(_))) {
                cells = area(a, a);
            }
        }
        // a bracket after it makes the word a function: LOG10(
        if let Some(cells) = cells.filter(|_| ch.get(end) != Some(&'(')) {
            out.push(Reference { start, end, sheet, cells });
        }
        i = end.max(i + 1);
    }
    out
}

/// A colour number for each reference; the same cells get the same number.
pub fn colour_numbers(list: &[Reference]) -> Vec<usize> {
    let mut seen: Vec<&Reference> = Vec::new();
    list.iter()
        .map(|r| {
            seen.iter().position(|s| s.same_cells(r)).unwrap_or_else(|| {
                seen.push(r);
                seen.len() - 1
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        references(text).iter().map(|r| format!("{}={}", chars[r.start..r.end].iter().collect::<String>(), r.cells.label())).collect()
    }

    #[test]
    fn finds_references_and_nothing_else() {
        assert_eq!(labels("=A1+$B$2*c3"), ["A1=A1", "$B$2=B2", "c3=C3"]);
        assert_eq!(labels("=SUM(A2:A10, B2)"), ["A2:A10=A2:A10", "B2=B2"]);
        assert_eq!(labels("=LOG10(A1)&\"B2 C3\""), ["A1=A1"], "functions and text are not references");
        assert_eq!(labels("=매출A1+세율"), Vec::<String>::new(), "a name");
        assert_eq!(labels("A1+B2"), Vec::<String>::new(), "not a formula");
        assert_eq!(labels("=XFE1+A1048577+A0"), Vec::<String>::new(), "outside the sheet");
        assert_eq!(labels("=SUM("), Vec::<String>::new());
        assert_eq!(labels("=\"끝나지 않은 A1"), Vec::<String>::new());
        assert_eq!(labels("=A1:"), ["A1=A1"], "a range being typed");
    }

    #[test]
    fn whole_columns_rows_and_other_sheets() {
        let r = references("=SUM(B:C)+SUM(3:4)");
        assert_eq!((r[0].cells.c0, r[0].cells.c1, r[0].cells.r1), (1, 2, MAX_ROWS - 1));
        assert_eq!((r[1].cells.r0, r[1].cells.r1, r[1].cells.c1), (2, 3, MAX_COLS - 1));
        let r = references("=Sheet2!A1+'내 시트''s'!B2:B3+A1");
        assert_eq!(r[0].sheet.as_deref(), Some("Sheet2"));
        assert_eq!((r[1].sheet.as_deref(), r[1].cells.label()), (Some("내 시트's"), "B2:B3".into()));
        assert_eq!(r[2].sheet, None);
        assert_eq!(references("='열린 이름"), vec![]);
    }

    #[test]
    fn same_cells_share_a_colour() {
        assert_eq!(colour_numbers(&references("=A1+B1+$A$1+Sheet2!A1")), [0, 1, 0, 2]);
    }
}
