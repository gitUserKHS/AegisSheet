//! What a workbook says about a sheet as a whole: whether its tab is shown, how it is printed and
//! that it is protected. AegisSheet hides the tab and writes the rest back to Excel files; it does
//! not print pages or enforce protection itself.

use crate::formula::rewrite::{shift_line, shift_span, Axis, LAST_COL, LAST_ROW};
use crate::json::Json;
use crate::present::Area;
use crate::value::{col_name, CellCoord};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SheetState {
    #[default]
    Visible,
    /// hidden by a person, who can show it again
    Hidden,
    /// hidden by a macro; Excel's own menu does not list it
    VeryHidden,
}

impl SheetState {
    /// The word an .xlsx file uses.
    pub fn name(self) -> &'static str {
        match self {
            SheetState::Visible => "visible",
            SheetState::Hidden => "hidden",
            SheetState::VeryHidden => "veryHidden",
        }
    }

    pub fn parse(s: &str) -> SheetState {
        match s {
            "hidden" => SheetState::Hidden,
            "veryHidden" => SheetState::VeryHidden,
            _ => SheetState::Visible,
        }
    }
}

/// Elements of a worksheet kept as Excel wrote them, with the attributes that are kept (all but
/// references to other parts of the file).
pub const PARTS: [&str; 10] =
    ["outlinePr", "sheetFormatPr", "sheetProtection", "printOptions", "pageMargins", "pageSetup", "headerFooter", "tabColor", "pageSetUpPr", "sheetView"];

/// Texts of `headerFooter`, stored among its attributes.
pub const HEADER_TEXTS: [&str; 6] = ["oddHeader", "oddFooter", "evenHeader", "evenFooter", "firstHeader", "firstFooter"];

/// Attributes of `sheetView` that are kept (the rest is about the window).
pub const VIEW_ATTRS: [&str; 7] = ["showGridLines", "showRowColHeaders", "showZeros", "rightToLeft", "view", "zoomScale", "zoomScaleNormal"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub state: SheetState,
    /// element of `PARTS` -> its attributes
    pub parts: BTreeMap<String, Vec<(String, String)>>,
    pub print_areas: Vec<Area>,
    /// rows and columns repeated on every page
    pub title_rows: Option<(u64, u64)>,
    pub title_cols: Option<(u32, u32)>,
    /// page breaks set by hand, above a row or left of a column
    pub row_breaks: BTreeSet<u64>,
    pub col_breaks: BTreeSet<u32>,
}

fn word(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl Page {
    pub fn is_empty(&self) -> bool {
        *self == Page::default()
    }

    pub fn hidden(&self) -> bool {
        self.state != SheetState::Visible
    }

    /// Whether Excel refuses changes to locked cells of the sheet.
    pub fn protected(&self) -> bool {
        self.attr("sheetProtection", "sheet").is_some_and(|v| matches!(v, "1" | "true"))
    }

    pub fn attr(&self, part: &str, name: &str) -> Option<&str> {
        self.parts.get(part)?.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn landscape(&self) -> bool {
        self.attr("pageSetup", "orientation") == Some("landscape")
    }

    /// Keeps an element; anything that is not a plain name is left out.
    pub fn set_part(&mut self, part: &str, attrs: impl IntoIterator<Item = (String, String)>) {
        if !PARTS.contains(&part) {
            return;
        }
        let list: Vec<(String, String)> = attrs
            .into_iter()
            // `id` is the relationship to a printer settings file, which is not kept
            .filter(|(k, _)| {
                word(k)
                    && !matches!(k.as_str(), "id" | "uid" | "dyDescent" | "outlineLevelRow" | "outlineLevelCol")
                    && (part != "sheetView" || VIEW_ATTRS.contains(&k.as_str()))
            })
            .collect();
        if list.is_empty() {
            self.parts.remove(part);
        } else {
            self.parts.insert(part.to_string(), list);
        }
    }

    pub fn shift(&mut self, axis: Axis, at: u64, count: i64) {
        self.print_areas = self.print_areas.iter().filter_map(|a| a.shifted(axis, at, count)).collect();
        match axis {
            Axis::Rows => {
                self.title_rows = self.title_rows.and_then(|(a, b)| shift_span(a, b, at, count, LAST_ROW));
                self.row_breaks = self.row_breaks.iter().filter_map(|r| shift_line(*r, at, count, LAST_ROW)).collect();
            }
            Axis::Cols => {
                let last = u64::from(LAST_COL);
                self.title_cols = self.title_cols.and_then(|(a, b)| shift_span(u64::from(a), u64::from(b), at, count, last)).map(|(a, b)| (a as u32, b as u32));
                self.col_breaks = self.col_breaks.iter().filter_map(|c| shift_line(u64::from(*c), at, count, last).map(|c| c as u32)).collect();
            }
        }
    }

    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        if self.hidden() {
            o.set("state", Json::str(self.state.name()));
        }
        if !self.parts.is_empty() {
            let mut parts = Json::obj();
            for (name, attrs) in &self.parts {
                let mut e = Json::obj();
                for (k, v) in attrs {
                    e.set(k, Json::str(v));
                }
                parts.set(name, e);
            }
            o.set("parts", parts);
        }
        let ints = |list: Vec<i64>| Json::Arr(list.into_iter().map(Json::Int).collect());
        if !self.print_areas.is_empty() {
            let list = self.print_areas.iter().map(|a| Json::Arr(vec![Json::str(a.start().to_a1()), Json::str(a.end().to_a1())])).collect();
            o.set("print_areas", Json::Arr(list));
        }
        if let Some((a, b)) = self.title_rows {
            o.set("title_rows", ints(vec![a as i64, b as i64]));
        }
        if let Some((a, b)) = self.title_cols {
            o.set("title_cols", ints(vec![i64::from(a), i64::from(b)]));
        }
        if !self.row_breaks.is_empty() {
            o.set("row_breaks", ints(self.row_breaks.iter().map(|r| *r as i64).collect()));
        }
        if !self.col_breaks.is_empty() {
            o.set("col_breaks", ints(self.col_breaks.iter().map(|c| i64::from(*c)).collect()));
        }
        o
    }

    pub fn from_json(o: &Json) -> Page {
        let mut p = Page { state: SheetState::parse(o.str_of("state").unwrap_or_default()), ..Default::default() };
        if let Some(Json::Obj(parts)) = o.get("parts") {
            for (name, attrs) in parts {
                if let Json::Obj(attrs) = attrs {
                    p.set_part(name, attrs.iter().filter_map(|(k, v)| Some((k.to_string(), v.as_str()?.to_string()))));
                }
            }
        }
        let ints = |k: &str, last: u64| -> Vec<u64> {
            let list = o.get(k).and_then(Json::as_arr).unwrap_or(&[]);
            list.iter().filter_map(Json::as_i64).filter_map(|v| u64::try_from(v).ok()).filter(|v| *v <= last).collect()
        };
        for a in o.get("print_areas").and_then(Json::as_arr).unwrap_or(&[]) {
            let ends: Vec<CellCoord> = a.as_arr().unwrap_or(&[]).iter().filter_map(|c| CellCoord::from_a1(c.as_str()?)).collect();
            if let [a, b] = ends[..] {
                p.print_areas.push(Area::new(a, b));
            }
        }
        if let [a, b] = ints("title_rows", LAST_ROW)[..] {
            p.title_rows = Some((a.min(b), a.max(b)));
        }
        if let [a, b] = ints("title_cols", u64::from(LAST_COL))[..] {
            p.title_cols = Some((a.min(b) as u32, a.max(b) as u32));
        }
        p.row_breaks = ints("row_breaks", LAST_ROW).into_iter().collect();
        p.col_breaks = ints("col_breaks", u64::from(LAST_COL)).into_iter().map(|c| c as u32).collect();
        p
    }

    /// Reads the text of `_xlnm.Print_Area` (`Sheet1!$A$1:$F$9,Sheet1!$H:$J`). False when it is a
    /// formula, which is not kept.
    pub fn read_print_area(&mut self, text: &str) -> bool {
        let list: Option<Vec<Area>> = pieces(text).iter().map(|p| lines(p)).collect();
        match list {
            Some(l) if !l.is_empty() => {
                self.print_areas = l;
                true
            }
            _ => false,
        }
    }

    /// Reads the text of `_xlnm.Print_Titles` (`Sheet1!$A:$B,Sheet1!$1:$2`).
    pub fn read_print_titles(&mut self, text: &str) -> bool {
        let list: Option<Vec<Area>> = pieces(text).iter().map(|p| lines(p)).collect();
        let Some(list) = list.filter(|l| !l.is_empty()) else { return false };
        for a in list {
            if a.c0 == 0 && a.c1 == LAST_COL {
                self.title_rows = Some((a.r0, a.r1));
            } else {
                self.title_cols = Some((a.c0, a.c1));
            }
        }
        true
    }

    /// The print areas as Excel writes them; `sheet` is the quoted name with its `!`.
    pub fn print_area_text(&self, sheet: &str) -> Option<String> {
        let list: Vec<String> = self.print_areas.iter().map(|a| format!("{sheet}{}", absolute(a))).collect();
        (!list.is_empty()).then(|| list.join(","))
    }

    pub fn print_titles_text(&self, sheet: &str) -> Option<String> {
        let cols = self.title_cols.map(|(a, b)| format!("{sheet}${}:${}", col_name(a), col_name(b)));
        let rows = self.title_rows.map(|(a, b)| format!("{sheet}${}:${}", a + 1, b + 1));
        let list: Vec<String> = cols.into_iter().chain(rows).collect();
        (!list.is_empty()).then(|| list.join(","))
    }
}

/// Splits at commas outside quoted sheet names and drops the sheet names.
fn pieces(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in text.trim().trim_start_matches('=').chars() {
        match c {
            '\'' => quoted = !quoted,
            ',' if !quoted => out.push(String::new()),
            '!' if !quoted => {
                if let Some(s) = out.last_mut() {
                    s.clear();
                }
            }
            c if !quoted => {
                if let Some(s) = out.last_mut() {
                    s.push(c);
                }
            }
            _ => {}
        }
    }
    out
}

/// `$A$1:$C$9`, `$A:$C`, `$1:$2` or `$B$3`.
fn lines(s: &str) -> Option<Area> {
    let s = s.trim().replace('$', "");
    let (a, b) = s.split_once(':').unwrap_or((&s, &s));
    if let (Some(x), Some(y)) = (CellCoord::from_a1(a), CellCoord::from_a1(b)) {
        return Some(Area::new(x, y));
    }
    if let (Ok(x), Ok(y)) = (a.parse::<u64>(), b.parse::<u64>()) {
        let ok = |r: u64| (1..=LAST_ROW + 1).contains(&r);
        return (ok(x) && ok(y)).then(|| Area::new(CellCoord::new(x - 1, 0), CellCoord::new(y - 1, LAST_COL)));
    }
    let col = |t: &str| CellCoord::from_a1(&format!("{t}1")).filter(|c| c.row == 0 && t.bytes().all(|b| b.is_ascii_alphabetic()));
    let (x, y) = (col(a)?, col(b)?);
    Some(Area::new(x, CellCoord::new(LAST_ROW, y.col)))
}

fn absolute(a: &Area) -> String {
    if a.r0 == 0 && a.r1 == LAST_ROW {
        return format!("${}:${}", col_name(a.c0), col_name(a.c1));
    }
    if a.c0 == 0 && a.c1 == LAST_COL {
        return format!("${}:${}", a.r0 + 1, a.r1 + 1);
    }
    let one = |r: u64, c: u32| format!("${}${}", col_name(c), r + 1);
    if a.r0 == a.r1 && a.c0 == a.c1 {
        one(a.r0, a.c0)
    } else {
        format!("{}:{}", one(a.r0, a.c0), one(a.r1, a.c1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_ranges_read_write_and_move() {
        let mut p = Page::default();
        assert!(p.read_print_area("'매출, 1월'!$A$1:$F$50,'매출, 1월'!$H:$J"));
        assert!(p.read_print_titles("Sheet1!$A:$B,Sheet1!$1:$2"));
        assert_eq!(p.print_area_text("S!").as_deref(), Some("S!$A$1:$F$50,S!$H:$J"));
        assert_eq!(p.print_titles_text("S!").as_deref(), Some("S!$A:$B,S!$1:$2"));
        assert!(!p.clone().read_print_area("OFFSET(Sheet1!$A$1,0,0,5,5)"));
        p.row_breaks.insert(10);
        p.shift(Axis::Rows, 0, 1);
        assert_eq!(p.print_area_text("S!").as_deref(), Some("S!$A$2:$F$51,S!$H$2:$J$1048576"));
        assert_eq!(p.title_rows, Some((1, 2)));
        assert_eq!(p.row_breaks.iter().copied().collect::<Vec<_>>(), [11]);
    }

    #[test]
    fn json_keeps_plain_attributes_only() {
        let mut p = Page { state: SheetState::VeryHidden, ..Default::default() };
        p.set_part("pageSetup", [("orientation".to_string(), "landscape".to_string()), ("id".into(), "rId1".into())]);
        p.set_part("sheetProtection", [("sheet".to_string(), "1".to_string()), ("x\"><evil".into(), "1".into())]);
        p.set_part("script", [("a".to_string(), "b".to_string())]);
        let back = Page::from_json(&p.to_json());
        assert_eq!(back, p);
        assert!(back.landscape() && back.protected() && back.hidden());
        assert_eq!(back.parts.len(), 2);
        assert_eq!(back.parts["sheetProtection"].len(), 1);
    }
}
