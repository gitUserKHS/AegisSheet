//! Presentation layer of a sheet: cell styles, merged cells, row heights, hidden rows and columns,
//! notes, links, conditional formats, data validation, the AutoFilter and charts.
//!
//! None of it changes values. It is stored in .aegis files under the same JSON keys the C++ app
//! uses (`styles` or `style_table` + `style_runs`, `merges`, `row_heights`, `hidden_rows`,
//! `hidden_cols`, `notes`, `links`, `cond_rules`, `validations`, `filter`, `charts`), plus
//! `icon_rules` and `page`.

use crate::formula::functions::{format_pattern, Criterion};
use crate::formula::rewrite::{shift_line, shift_span, Axis, LAST_COL, LAST_ROW};
use crate::icons::{Icon, IconRule};
use crate::json::Json;
use crate::keep::Kept;
use crate::page::Page;
use crate::value::{CellCoord, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

// ---- styles ------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HAlign {
    #[default]
    General = 0,
    Left = 1,
    Center = 2,
    Right = 3,
}

impl HAlign {
    pub fn from_i64(v: i64) -> HAlign {
        match v {
            1 => HAlign::Left,
            2 => HAlign::Center,
            3 => HAlign::Right,
            _ => HAlign::General,
        }
    }
}

/// One border line: SpreadsheetML style (1 thin, 2 medium, 5 thick, 6 double, 3 dashed, 4 dotted ...)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Pen {
    pub pattern: u8,
    pub rgb: Option<u32>,
}

impl Default for Pen {
    fn default() -> Pen {
        Pen { pattern: 1, rgb: None }
    }
}

pub const BORDER_LEFT: u8 = 1;
pub const BORDER_RIGHT: u8 = 2;
pub const BORDER_TOP: u8 = 4;
pub const BORDER_BOTTOM: u8 = 8;

/// Formatting of one cell. The default style is plain text in the grid font.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CellStyle {
    /// BORDER_* bits
    pub borders: u8,
    /// left, right, top, bottom
    pub pens: [Pen; 4],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub font_color: Option<u32>,
    pub fill_color: Option<u32>,
    pub align: HAlign,
    /// Excel number format (`#,##0`, `0.0%`, `yyyy-mm-dd`); empty = General
    pub num_format: String,
    pub font_name: String,
    /// point size in tenths; 0 = grid default
    pub font_tenths: u16,
    pub wrap: bool,
    /// steps the text stands in from its side of the cell
    pub indent: u8,
    /// may be changed while the sheet is protected in Excel
    pub unlocked: bool,
    /// Excel does not show the formula while the sheet is protected
    pub hide_formula: bool,
    /// what only some cells have
    pub more: Option<Box<StyleMore>>,
}

/// Formatting few cells have. Numbers are positions in lists of words of the file format.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct StyleMore {
    pub strike: bool,
    /// 1 superscript, 2 subscript
    pub script: u8,
    /// kind of an underline (0 = a single line)
    pub under: u8,
    /// an alignment `HAlign` has no word for
    pub across: u8,
    /// place between top and bottom (0 = as in the rest of the workbook)
    pub valign: u8,
    /// Excel's `textRotation`
    pub turn: u8,
    pub shrink: bool,
    /// hatching with its colours
    pub pattern: u8,
    pub pattern_front: Option<u32>,
    pub pattern_back: Option<u32>,
    /// 1 from bottom left to top right, 2 from top left to bottom right
    pub diagonal: u8,
    pub diagonal_pen: Pen,
}

/// Words for the numbers in `StyleMore`; 0 is the usual one.
pub const UNDERLINES: [&str; 4] = ["single", "double", "singleAccounting", "doubleAccounting"];
pub const ALIGN_ACROSS: [&str; 5] = ["general", "fill", "justify", "centerContinuous", "distributed"];
pub const ALIGN_DOWN: [&str; 6] = ["", "top", "center", "bottom", "justify", "distributed"];
pub const PATTERNS: [&str; 18] = [
    "none",
    "mediumGray",
    "darkGray",
    "lightGray",
    "darkHorizontal",
    "darkVertical",
    "darkDown",
    "darkUp",
    "darkGrid",
    "darkTrellis",
    "lightHorizontal",
    "lightVertical",
    "lightDown",
    "lightUp",
    "lightGrid",
    "lightTrellis",
    "gray125",
    "gray0625",
];

impl StyleMore {
    /// None when nothing is set.
    pub fn boxed(self) -> Option<Box<StyleMore>> {
        (self != StyleMore::default()).then(|| Box::new(self))
    }

    fn to_json(&self) -> Json {
        let mut o = Json::obj();
        for (k, on) in [("strike", self.strike), ("shrink", self.shrink)] {
            if on {
                o.set(k, Json::Bool(true));
            }
        }
        let numbers = [("script", self.script), ("under", self.under), ("across", self.across), ("valign", self.valign), ("turn", self.turn)];
        for (k, v) in numbers.into_iter().chain([("pattern", self.pattern), ("diagonal", self.diagonal)]) {
            if v != 0 {
                o.set(k, Json::Int(i64::from(v)));
            }
        }
        let pen = (self.diagonal_pen != Pen::default()).then_some(u32::from(self.diagonal_pen.pattern));
        for (k, v) in [("front", self.pattern_front), ("back", self.pattern_back), ("pen", pen), ("pen_color", self.diagonal_pen.rgb)] {
            if let Some(v) = v {
                o.set(k, Json::Int(i64::from(v)));
            }
        }
        o
    }

    fn from_json(o: &Json) -> Option<Box<StyleMore>> {
        let on = |k: &str| o.get(k).and_then(Json::as_bool).unwrap_or(false);
        let num = |k: &str, most: i64| o.get(k).and_then(Json::as_i64).unwrap_or(0).clamp(0, most) as u8;
        let color = |k: &str| o.get(k).and_then(Json::as_i64).map(|c| (c as u32) & 0xFF_FFFF);
        StyleMore {
            strike: on("strike"),
            script: num("script", 2),
            under: num("under", 3),
            across: num("across", 4),
            valign: num("valign", 5),
            turn: num("turn", 255),
            shrink: on("shrink"),
            pattern: num("pattern", 17),
            pattern_front: color("front"),
            pattern_back: color("back"),
            diagonal: num("diagonal", 3),
            diagonal_pen: Pen { pattern: num("pen", 13).max(1), rgb: color("pen_color") },
        }
        .boxed()
    }
}

impl CellStyle {
    pub fn is_default(&self) -> bool {
        *self == CellStyle::default() || (self.borders == 0 && CellStyle { pens: [Pen::default(); 4], ..self.clone() } == CellStyle::default())
    }

    pub fn more(&self) -> StyleMore {
        self.more.as_deref().cloned().unwrap_or_default()
    }

    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        if self.borders != 0 {
            o.set("borders", Json::Int(self.borders as i64));
            let pens = self.pens.iter().map(|p| Json::Arr(vec![Json::Int(p.pattern as i64), p.rgb.map_or(Json::Null, |c| Json::Int(c as i64))])).collect();
            o.set("border_pens", Json::Arr(pens));
        }
        if !self.font_name.is_empty() {
            o.set("font_name", Json::str(&self.font_name));
        }
        if self.font_tenths != 0 {
            o.set("font_tenths", Json::Int(self.font_tenths as i64));
        }
        for (k, on) in [("b", self.bold), ("i", self.italic), ("u", self.underline)] {
            if on {
                o.set(k, Json::Bool(true));
            }
        }
        if let Some(c) = self.font_color {
            o.set("fc", Json::Int(c as i64));
        }
        if let Some(c) = self.fill_color {
            o.set("bg", Json::Int(c as i64));
        }
        if self.align != HAlign::General {
            o.set("al", Json::Int(self.align as i64));
        }
        if !self.num_format.is_empty() {
            o.set("nf", Json::str(&self.num_format));
        }
        if self.wrap {
            o.set("wrap", Json::Bool(true));
        }
        if self.indent != 0 {
            o.set("indent", Json::Int(self.indent as i64));
        }
        if self.unlocked {
            o.set("unlocked", Json::Bool(true));
        }
        if self.hide_formula {
            o.set("hide_formula", Json::Bool(true));
        }
        if let Some(m) = &self.more {
            o.set("more", m.to_json());
        }
        o
    }

    pub fn from_json(o: &Json) -> CellStyle {
        let mut st = CellStyle::default();
        let flag = |k: &str| o.get(k).and_then(Json::as_bool).unwrap_or(false);
        let color = |k: &str| o.get(k).and_then(Json::as_i64).map(|c| (c as u32) & 0xFF_FFFF);
        st.font_name = o.str_of("font_name").unwrap_or_default().to_string();
        st.font_tenths = o.get("font_tenths").and_then(Json::as_i64).unwrap_or(0).clamp(0, 4090) as u16;
        st.borders = (o.get("borders").and_then(Json::as_i64).unwrap_or(0) & 15) as u8;
        if let Some(pens) = o.get("border_pens").and_then(Json::as_arr).filter(|a| a.len() == 4) {
            for (i, p) in pens.iter().enumerate() {
                let Some(p) = p.as_arr().filter(|p| p.len() == 2) else { continue };
                let Some(pat) = p[0].as_i64().filter(|v| *v != 0) else { continue };
                st.pens[i].pattern = pat.clamp(1, 13) as u8;
                st.pens[i].rgb = p[1].as_i64().map(|c| (c as u32) & 0xFF_FFFF);
            }
        }
        st.bold = flag("b");
        st.italic = flag("i");
        st.underline = flag("u");
        st.font_color = color("fc");
        st.fill_color = color("bg");
        st.align = HAlign::from_i64(o.get("al").and_then(Json::as_i64).unwrap_or(0));
        st.num_format = o.str_of("nf").unwrap_or_default().to_string();
        st.wrap = flag("wrap");
        st.indent = o.get("indent").and_then(Json::as_i64).unwrap_or(0).clamp(0, 250) as u8;
        st.unlocked = flag("unlocked");
        st.hide_formula = flag("hide_formula");
        st.more = o.get("more").and_then(StyleMore::from_json);
        st
    }

    /// Text shown for a value in this style (its number format applied).
    pub fn display(&self, v: &Value) -> String {
        if self.num_format.is_empty() || matches!(v, Value::Empty | Value::Error(_)) {
            v.display()
        } else {
            format_pattern(v, &self.num_format)
        }
    }
}

/// Cell styles of a sheet, sharing one allocation per distinct style.
#[derive(Clone, Debug, Default)]
pub struct StyleMap {
    cells: BTreeMap<CellCoord, Arc<CellStyle>>,
    pool: HashMap<CellStyle, Arc<CellStyle>>,
}

impl StyleMap {
    pub fn get(&self, at: CellCoord) -> Option<&CellStyle> {
        self.cells.get(&at).map(|s| s.as_ref())
    }

    /// Sets a style; the default style removes the entry.
    pub fn set(&mut self, at: CellCoord, st: CellStyle) {
        if st.is_default() {
            self.cells.remove(&at);
            return;
        }
        let shared = match self.pool.get(&st) {
            Some(a) => a.clone(),
            None => {
                if self.pool.len() > 50_000 {
                    self.pool.clear();
                }
                let a = Arc::new(st.clone());
                self.pool.insert(st, a.clone());
                a
            }
        };
        self.cells.insert(at, shared);
    }

    pub fn remove(&mut self, at: CellCoord) {
        self.cells.remove(&at);
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&CellCoord, &CellStyle)> {
        self.cells.iter().map(|(k, v)| (k, v.as_ref()))
    }

    /// Styles in a block (row-major).
    pub fn in_area(&self, a: Area) -> impl Iterator<Item = (&CellCoord, &CellStyle)> {
        self.cells
            .range(CellCoord::new(a.r0, 0)..=CellCoord::new(a.r1, LAST_COL))
            .filter(move |(k, _)| k.col >= a.c0 && k.col <= a.c1)
            .map(|(k, v)| (k, v.as_ref()))
    }

    fn remap(&mut self, f: impl Fn(CellCoord) -> Option<CellCoord>) {
        let old = std::mem::take(&mut self.cells);
        for (k, v) in old {
            if let Some(n) = f(k) {
                self.cells.insert(n, v);
            }
        }
    }
}

// ---- areas -------------------------------------------------------------------------------------

/// A block of cells (inclusive bounds).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Area {
    pub r0: u64,
    pub c0: u32,
    pub r1: u64,
    pub c1: u32,
}

impl Area {
    pub fn new(a: CellCoord, b: CellCoord) -> Area {
        Area { r0: a.row.min(b.row), c0: a.col.min(b.col), r1: a.row.max(b.row), c1: a.col.max(b.col) }
    }

    pub fn cell(at: CellCoord) -> Area {
        Area::new(at, at)
    }

    pub fn contains(&self, at: CellCoord) -> bool {
        at.row >= self.r0 && at.row <= self.r1 && at.col >= self.c0 && at.col <= self.c1
    }

    pub fn overlaps(&self, o: &Area) -> bool {
        self.r0 <= o.r1 && o.r0 <= self.r1 && self.c0 <= o.c1 && o.c0 <= self.c1
    }

    pub fn start(&self) -> CellCoord {
        CellCoord::new(self.r0, self.c0)
    }

    pub fn end(&self) -> CellCoord {
        CellCoord::new(self.r1, self.c1)
    }

    pub fn label(&self) -> String {
        if self.r0 == self.r1 && self.c0 == self.c1 {
            self.start().to_a1()
        } else {
            format!("{}:{}", self.start().to_a1(), self.end().to_a1())
        }
    }

    pub fn cell_count(&self) -> u64 {
        (self.r1 - self.r0 + 1) * (self.c1 - self.c0 + 1) as u64
    }

    /// The block after rows or columns were inserted or deleted (None when all of it was deleted).
    pub fn shifted(&self, axis: Axis, at: u64, count: i64) -> Option<Area> {
        let mut a = *self;
        match axis {
            Axis::Rows => {
                let (x, y) = shift_span(self.r0, self.r1, at, count, LAST_ROW)?;
                a.r0 = x;
                a.r1 = y;
            }
            Axis::Cols => {
                let (x, y) = shift_span(self.c0 as u64, self.c1 as u64, at, count, LAST_COL as u64)?;
                a.c0 = x as u32;
                a.c1 = y as u32;
            }
        }
        Some(a)
    }
}

/// A coordinate after rows or columns were inserted or deleted.
pub fn shift_coord(at: CellCoord, axis: Axis, line: u64, count: i64) -> Option<CellCoord> {
    match axis {
        Axis::Rows => shift_line(at.row, line, count, LAST_ROW).map(|r| CellCoord::new(r, at.col)),
        Axis::Cols => shift_line(at.col as u64, line, count, LAST_COL as u64).map(|c| CellCoord::new(at.row, c as u32)),
    }
}

// ---- conditional formats, validation, filter, charts -------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CondKind {
    /// cells whose value matches a COUNTIF criterion (`>=1000`, `<0`, `서울`, `*역*`, `a|b`)
    #[default]
    Highlight = 0,
    /// cells where a formula (relative to the rule's first cell) is true
    Formula = 1,
    DataBar = 2,
    ColorScale = 3,
    /// an icon for each part of the values
    Icons = 4,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CondRule {
    pub area: Area,
    pub kind: CondKind,
    pub criterion: String,
    /// bold / italic / underline / font colour / fill applied on a match (fill = bar or high colour)
    pub style: CellStyle,
    pub low_color: u32,
    pub mid_color: Option<u32>,
    /// where a data bar or colour scale starts, turns and ends
    pub ends: ScaleEnds,
    pub icons: Option<IconRule>,
    /// on a match, the rules before this one in the list do not apply
    pub stop: bool,
}

impl CondRule {
    pub fn highlight(area: Area, criterion: &str, style: CellStyle) -> CondRule {
        CondRule {
            area,
            kind: CondKind::Highlight,
            criterion: criterion.to_string(),
            style,
            low_color: 0xFFFFFF,
            mid_color: None,
            ends: ScaleEnds::default(),
            icons: None,
            stop: false,
        }
    }

    pub fn icons(area: Area, icons: IconRule) -> CondRule {
        CondRule { kind: CondKind::Icons, icons: Some(icons), ..CondRule::highlight(area, "", CellStyle::default()) }
    }
}

/// A point of a data bar or colour scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScalePoint {
    Min,
    Max,
    Number(f64),
    /// percent of the way from the lowest to the highest value
    Percent(f64),
    Percentile(f64),
}

/// The points of a scale; `None` is the usual one (lowest, middle and highest value).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScaleEnds {
    pub low: Option<ScalePoint>,
    pub mid: Option<ScalePoint>,
    pub high: Option<ScalePoint>,
}

impl ScalePoint {
    /// The value at this point of `sorted` (not empty, ascending).
    fn of(self, sorted: &[f64]) -> f64 {
        let (lo, hi) = (sorted[0], sorted[sorted.len() - 1]);
        match self {
            ScalePoint::Min => lo,
            ScalePoint::Max => hi,
            ScalePoint::Number(x) => x,
            ScalePoint::Percent(p) => lo + (hi - lo) * p / 100.0,
            ScalePoint::Percentile(p) => {
                let at = (p / 100.0).clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
                let (i, j) = (at.floor() as usize, at.ceil() as usize);
                sorted[i] + (sorted[j] - sorted[i]) * (at - at.floor())
            }
        }
    }

    pub fn to_json(self) -> Json {
        let (kind, v) = match self {
            ScalePoint::Min => return Json::str("min"),
            ScalePoint::Max => return Json::str("max"),
            ScalePoint::Number(v) => ("num", v),
            ScalePoint::Percent(v) => ("percent", v),
            ScalePoint::Percentile(v) => ("percentile", v),
        };
        Json::Arr(vec![Json::str(kind), Json::Num(v)])
    }

    pub fn from_json(j: &Json) -> Option<ScalePoint> {
        match j.as_str() {
            Some("min") => return Some(ScalePoint::Min),
            Some("max") => return Some(ScalePoint::Max),
            _ => {}
        }
        let a = j.as_arr()?;
        let v = a.get(1)?.as_f64().filter(|v| v.is_finite())?;
        match a.first()?.as_str()? {
            "num" => Some(ScalePoint::Number(v)),
            "percent" => Some(ScalePoint::Percent(v)),
            "percentile" => Some(ScalePoint::Percentile(v)),
            _ => None,
        }
    }
}

/// What conditional formats add to a cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CondLook {
    pub style: Option<CellStyle>,
    pub bar: Option<DataBar>,
    pub icon: Option<Icon>,
    /// the value itself is not shown
    pub no_text: bool,
}

/// The points of the scales and icon sets of a sheet, by rule: found once for a whole screen.
pub type Extents = HashMap<usize, Vec<f64>>;

/// Bar drawn in a cell by a data-bar rule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DataBar {
    /// 0..1 of the cell width
    pub fraction: f64,
    pub color: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationKind {
    List,
    Whole,
    Decimal,
}

/// Data validation: a dropdown list or a numeric range.
#[derive(Clone, Debug, PartialEq)]
pub struct Validation {
    pub area: Area,
    pub kind: ValidationKind,
    pub items: Vec<String>,
    pub min: f64,
    pub max: f64,
    /// Excel's messages and the like (attributes of `dataValidation`)
    pub notes: Vec<(String, String)>,
}

/// Attributes of `dataValidation` kept with a rule.
pub const VALIDATION_NOTES: [&str; 9] =
    ["allowBlank", "errorStyle", "error", "errorTitle", "prompt", "promptTitle", "showErrorMessage", "showInputMessage", "showDropDown"];

impl Validation {
    /// `서울,부산,인천` (list), `1~100` (decimal range) or `정수 1~100` / `int 1~100` (whole range).
    pub fn parse(spec: &str, area: Area) -> Option<Validation> {
        let mut text = spec.trim().to_string();
        if text.is_empty() {
            return None;
        }
        let lower = text.to_lowercase();
        let mut whole = false;
        for p in ["정수", "int", "whole"] {
            if lower.starts_with(p) {
                whole = true;
                text = text[p.len()..].trim().to_string();
                break;
            }
        }
        if let Some((a, b)) = text.split_once('~') {
            if let (Ok(lo), Ok(hi)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
                if lo.is_finite() && hi.is_finite() {
                    let kind = if whole { ValidationKind::Whole } else { ValidationKind::Decimal };
                    return Some(Validation { area, kind, items: Vec::new(), min: lo.min(hi), max: lo.max(hi), notes: Vec::new() });
                }
            }
        }
        if whole {
            return None;
        }
        let mut items: Vec<String> = Vec::new();
        for it in text.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if !items.iter().any(|x| x == it) {
                items.push(it.to_string());
            }
        }
        (!items.is_empty() && items.len() <= 1000).then_some(Validation { area, kind: ValidationKind::List, items, min: 0.0, max: 0.0, notes: Vec::new() })
    }

    pub fn spec(&self) -> String {
        let num = |v: f64| crate::value::Value::num(v).display();
        match self.kind {
            ValidationKind::List => self.items.join(","),
            ValidationKind::Whole => format!("정수 {}~{}", num(self.min), num(self.max)),
            ValidationKind::Decimal => format!("{}~{}", num(self.min), num(self.max)),
        }
    }

    /// Checks typed text; empty input is always allowed.
    pub fn check(&self, input: &str) -> Result<(), String> {
        let t = input.trim();
        if t.is_empty() {
            return Ok(());
        }
        match self.kind {
            ValidationKind::List => {
                if self.items.iter().any(|i| i.eq_ignore_ascii_case(t) || i == t) {
                    Ok(())
                } else {
                    Err(format!("'{t}' is not in the list: {}", self.items.join(", ")))
                }
            }
            ValidationKind::Whole | ValidationKind::Decimal => {
                let v = t.parse::<f64>().map_err(|_| format!("'{t}' is not a number ({})", self.spec()))?;
                if self.kind == ValidationKind::Whole && v.fract() != 0.0 {
                    return Err(format!("'{t}' is not a whole number ({})", self.spec()));
                }
                if v < self.min || v > self.max {
                    return Err(format!("{t} is outside {}", self.spec()));
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FilterClause {
    pub criterion: String,
    /// true: both clauses must match (AND); false: either (OR)
    pub and: bool,
}

/// AutoFilter over columns c0..=c1 with titles in `header_row`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AutoFilter {
    pub header_row: u64,
    /// The titles are the names of the columns, so no row holds them and row 0 is a record like
    /// any other (`header_row` stays 0, which is all that older versions read)
    pub names_as_titles: bool,
    pub c0: u32,
    pub c1: u32,
    /// column -> COUNTIF criterion
    pub criteria: BTreeMap<u32, String>,
    pub second: BTreeMap<u32, FilterClause>,
    /// column -> displayed values to keep
    pub values: BTreeMap<u32, BTreeSet<String>>,
}

impl AutoFilter {
    /// The first row the filter can hide.
    pub fn first_row(&self) -> u64 {
        self.header_row + u64::from(!self.names_as_titles)
    }

    pub(crate) fn hides_row(&self, row: u64, value: &dyn Fn(CellCoord) -> Value) -> bool {
        row >= self.first_row() && self.criteria.keys().chain(self.values.keys()).any(|&c| !self.keeps(c, &value(CellCoord::new(row, c))))
    }

    fn keeps(&self, col: u32, v: &Value) -> bool {
        if let Some(set) = self.values.get(&col) {
            return set.contains(&v.display());
        }
        let Some(c) = self.criteria.get(&col) else { return true };
        let first = Criterion::new(&Value::text(c)).matches(v);
        match self.second.get(&col) {
            Some(s) => {
                let second = Criterion::new(&Value::text(&s.criterion)).matches(v);
                if s.and {
                    first && second
                } else {
                    first || second
                }
            }
            None => first,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChartKind {
    #[default]
    Column = 0,
    Bar = 1,
    Line = 2,
    Pie = 3,
    Area = 4,
    StackedColumn = 5,
    Doughnut = 6,
    /// XY points: the first column holds the x values
    Scatter = 7,
    /// XY points joined by lines
    ScatterLine = 8,
}

impl ChartKind {
    pub const ALL: [ChartKind; 9] = [
        ChartKind::Column,
        ChartKind::Bar,
        ChartKind::Line,
        ChartKind::Pie,
        ChartKind::Area,
        ChartKind::StackedColumn,
        ChartKind::Doughnut,
        ChartKind::Scatter,
        ChartKind::ScatterLine,
    ];

    /// Charts whose first column is a numeric x axis rather than category names.
    pub fn is_xy(self) -> bool {
        matches!(self, ChartKind::Scatter | ChartKind::ScatterLine)
    }

    pub fn from_i64(v: i64) -> ChartKind {
        ChartKind::ALL.get(v.clamp(0, 8) as usize).copied().unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            ChartKind::Column => "Column",
            ChartKind::Bar => "Bar",
            ChartKind::Line => "Line",
            ChartKind::Pie => "Pie",
            ChartKind::Area => "Area",
            ChartKind::StackedColumn => "Stacked column",
            ChartKind::Doughnut => "Doughnut",
            ChartKind::Scatter => "Scatter",
            ChartKind::ScatterLine => "Scatter with lines",
        }
    }
}

/// How one series of a line or XY chart is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    /// as the type of the chart says
    #[default]
    Usual = 0,
    Points = 1,
    Line = 2,
    /// points joined by lines
    Both = 3,
}

impl Mark {
    pub fn from_i64(v: i64) -> Mark {
        [Mark::Usual, Mark::Points, Mark::Line, Mark::Both].get(v.clamp(0, 3) as usize).copied().unwrap_or_default()
    }
}

/// A chart drawn over the grid from a block of cells.
#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub kind: ChartKind,
    pub title: String,
    pub data: Area,
    /// cell under the chart's top-left corner
    pub anchor: CellCoord,
    pub width: u32,
    pub height: u32,
    pub labels: bool,
    pub legend: bool,
    pub grid: bool,
    /// series in rows instead of columns
    pub switch_rc: bool,
    pub series_names: Vec<String>,
    /// sheet `data` is on; empty = the chart's own sheet
    pub sheet: String,
    /// columns of `data` (rows with `switch_rc`) that are not drawn
    pub skip: Vec<u64>,
    /// whether the first row and the first column hold titles; None = told from the values
    pub titles: Option<(bool, bool)>,
    /// colour of each series, or of each slice of a pie (None = the usual one)
    pub colors: Vec<Option<u32>>,
    /// where Excel puts the legend (`b`, `t`, `l`, `r`, `tr`; empty = the usual place)
    pub legend_pos: String,
    /// points or lines for each series of a line or XY chart
    pub marks: Vec<Mark>,
    /// title of the category (x) axis
    pub x_title: String,
    /// title of the value (y) axis
    pub y_title: String,
    /// how series share a column, bar, line or area
    pub stack: Stack,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stack {
    /// as the type of the chart says
    #[default]
    Usual = 0,
    /// on top of each other
    Sum = 1,
    /// on top of each other, as shares of 100%
    Percent = 2,
}

impl Chart {
    pub fn new(kind: ChartKind, data: Area, anchor: CellCoord) -> Chart {
        Chart {
            kind,
            title: String::new(),
            data,
            anchor,
            width: 480,
            height: 300,
            labels: false,
            legend: true,
            grid: true,
            switch_rc: false,
            series_names: Vec::new(),
            sheet: String::new(),
            skip: Vec::new(),
            titles: None,
            colors: Vec::new(),
            legend_pos: String::new(),
            marks: Vec::new(),
            x_title: String::new(),
            y_title: String::new(),
            stack: Stack::Usual,
        }
    }

    /// Whether series `i` of a line or XY chart shows (points, lines).
    pub fn drawn(&self, i: usize) -> (bool, bool) {
        match self.marks.get(i).copied().unwrap_or_default() {
            Mark::Usual => (true, self.kind != ChartKind::Scatter),
            Mark::Points => (true, false),
            Mark::Line => (false, true),
            Mark::Both => (true, true),
        }
    }

    /// True when each series is a row.
    pub fn by_row(&self) -> bool {
        self.switch_rc && !self.kind.is_xy()
    }

    /// The columns (rows with `by_row`) that are drawn, one per series, given where titles are.
    pub fn lines(&self, header: bool, cat_col: bool) -> Vec<u64> {
        let a = self.data;
        let (first, last, most) = if self.by_row() { (a.r0 + header as u64, a.r1, 10_000) } else { ((a.c0 + cat_col as u32) as u64, a.c1 as u64, 200) };
        let skip: BTreeSet<u64> = self.skip.iter().copied().collect();
        (first..=last).filter(|l| !skip.contains(l)).take(most + 1).collect()
    }

    /// Follows rows or columns inserted into (`count` > 0) or deleted from the sheet its data is on.
    /// False when nothing is left to draw.
    pub fn shift_data(&mut self, axis: Axis, at: u64, count: i64) -> bool {
        let old = self.data;
        let Some(new) = old.shifted(axis, at, count) else { return false };
        self.data = new;
        let (first, last, end) = if axis == Axis::Rows { (old.r0, old.r1, LAST_ROW) } else { (old.c0 as u64, old.c1 as u64, LAST_COL as u64) };
        if let Some(t) = self.titles.as_mut() {
            // the titles themselves are gone
            if count < 0 && at <= first && first < at + count.unsigned_abs() {
                *(if axis == Axis::Rows { &mut t.0 } else { &mut t.1 }) = false;
            }
        }
        if !self.skip.is_empty() && (axis == Axis::Rows) == self.by_row() {
            self.skip = self.skip.iter().filter_map(|&l| shift_line(l, at, count, end)).collect();
            // a chart of chosen columns does not start to draw a new one
            if count > 0 && at > first && at <= last {
                self.skip.extend(at..at + count as u64);
            }
        }
        true
    }
}

/// Values a chart plots.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartData {
    pub categories: Vec<String>,
    /// (name, values)
    pub series: Vec<(String, Vec<Option<f64>>)>,
    /// x values of an XY chart, one per point (empty for category charts)
    pub x: Vec<Option<f64>>,
}

// ---- the presentation of one sheet -------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct Look {
    pub styles: StyleMap,
    pub merges: Vec<Area>,
    /// row -> height in px (absent = 25)
    pub row_heights: BTreeMap<u64, u32>,
    pub hidden_rows: BTreeSet<u64>,
    pub hidden_cols: BTreeSet<u32>,
    pub notes: BTreeMap<CellCoord, String>,
    pub links: BTreeMap<CellCoord, String>,
    pub cond_rules: Vec<CondRule>,
    pub validations: Vec<Validation>,
    pub filter: Option<AutoFilter>,
    pub charts: Vec<Chart>,
    /// hidden tab, protection and page setup
    pub page: Page,
    /// blocks formulas read by the names of their columns
    pub tables: Vec<crate::table::Table>,
    /// what only Excel files need
    pub kept: Kept,
}

/// Keys of a sheet's JSON object the presentation layer owns.
pub const LOOK_KEYS: [&str; 17] = [
    "styles",
    "style_table",
    "style_runs",
    "merges",
    "row_heights",
    "hidden_rows",
    "hidden_cols",
    "notes",
    "links",
    "cond_rules",
    "icon_rules",
    "validations",
    "filter",
    "charts",
    "page",
    "tables",
    "kept",
];

/// Sheets with more styled cells than this are written as a style table plus runs.
const STYLE_LIST_LIMIT: usize = 50_000;

fn a1(at: CellCoord) -> Json {
    Json::str(at.to_a1())
}

fn coord(v: Option<&Json>) -> Option<CellCoord> {
    CellCoord::from_a1(v?.as_str()?)
}

fn area_of(o: &Json) -> Option<Area> {
    Some(Area::new(coord(o.get("from"))?, coord(o.get("to"))?))
}

/// True when a URL may be stored as a link (http, https or mailto; no control characters).
pub fn link_allowed(url: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    if low.len() > 2048 || low.chars().any(|c| c.is_control()) {
        return false;
    }
    (low.starts_with("https://") && low.len() > 8) || (low.starts_with("http://") && low.len() > 7) || (low.starts_with("mailto:") && low.len() > 7)
}

impl Look {
    pub fn is_empty(&self) -> bool {
        self.styles.is_empty()
            && self.merges.is_empty()
            && self.row_heights.is_empty()
            && self.hidden_rows.is_empty()
            && self.hidden_cols.is_empty()
            && self.notes.is_empty()
            && self.links.is_empty()
            && self.cond_rules.is_empty()
            && self.validations.is_empty()
            && self.filter.is_none()
            && self.charts.is_empty()
            && self.page.is_empty()
            && self.tables.is_empty()
            && self.kept.is_empty()
    }

    pub fn style(&self, at: CellCoord) -> Option<&CellStyle> {
        self.styles.get(at)
    }

    pub fn row_height(&self, row: u64) -> u32 {
        self.row_heights.get(&row).copied().unwrap_or(25)
    }

    /// The merged block a cell belongs to.
    pub fn merge_at(&self, at: CellCoord) -> Option<Area> {
        self.merges.iter().copied().find(|m| m.contains(at))
    }

    pub fn validation_at(&self, at: CellCoord) -> Option<&Validation> {
        self.validations.iter().rev().find(|v| v.area.contains(at))
    }

    /// Merges a block (refused when it overlaps another merge partly).
    pub fn merge(&mut self, a: Area) -> Result<(), String> {
        if a.cell_count() < 2 {
            return Err("Select at least two cells to merge".into());
        }
        if a.cell_count() > 1_000_000 {
            return Err("Merge at most 1,000,000 cells".into());
        }
        self.merges.retain(|m| !(a.contains(m.start()) && a.contains(m.end())));
        if self.merges.iter().any(|m| m.overlaps(&a)) {
            return Err("The block overlaps part of another merged block".into());
        }
        self.merges.push(a);
        Ok(())
    }

    pub fn unmerge(&mut self, a: Area) -> bool {
        let n = self.merges.len();
        self.merges.retain(|m| !m.overlaps(&a));
        n != self.merges.len()
    }

    /// Rows the AutoFilter hides, given a value lookup for the sheet.
    pub fn filtered_rows(&self, last_row: u64, value: &dyn Fn(CellCoord) -> Value) -> BTreeSet<u64> {
        let mut out = BTreeSet::new();
        let Some(f) = &self.filter else { return out };
        if f.criteria.is_empty() && f.values.is_empty() {
            return out;
        }
        for r in f.first_row()..=last_row {
            if f.hides_row(r, value) {
                out.insert(r);
            }
        }
        out
    }

    /// What conditional formats add to a cell, given the sheet's values. Where rules disagree the
    /// last one in the list wins.
    /// `formula(criterion, rule origin, cell)` evaluates a Formula rule's criterion moved to the cell.
    pub fn cond_style(
        &self,
        at: CellCoord,
        v: &Value,
        value: &dyn Fn(CellCoord) -> Value,
        formula: &dyn Fn(&str, CellCoord, CellCoord) -> bool,
        extents: &mut Extents,
    ) -> CondLook {
        let mut look = CondLook::default();
        for (i, r) in self.cond_rules.iter().enumerate().rev() {
            if !r.area.contains(at) {
                continue;
            }
            match r.kind {
                CondKind::Formula => {
                    if !formula(&r.criterion, r.area.start(), at) {
                        continue;
                    }
                }
                CondKind::ColorScale | CondKind::DataBar | CondKind::Icons => {
                    let Some(x) = v.as_f64().filter(|_| v.is_numeric()) else { continue };
                    let points = extents.entry(i).or_insert_with(|| {
                        let mut s: Vec<f64> = Vec::new();
                        for row in r.area.r0..=r.area.r1.min(r.area.r0 + 1_000_000) {
                            for c in r.area.c0..=r.area.c1 {
                                let v = value(CellCoord::new(row, c));
                                if v.is_numeric() {
                                    if let Some(x) = v.as_f64() {
                                        s.push(x);
                                    }
                                }
                            }
                        }
                        if s.is_empty() {
                            return Vec::new();
                        }
                        s.sort_by(f64::total_cmp);
                        let at = |p: Option<ScalePoint>, usual: ScalePoint| p.unwrap_or(usual).of(&s);
                        match &r.icons {
                            Some(icons) => icons.from.iter().map(|(p, _)| p.of(&s)).collect(),
                            None => vec![at(r.ends.low, ScalePoint::Min), at(r.ends.high, ScalePoint::Max), at(r.ends.mid, ScalePoint::Percentile(50.0))],
                        }
                    });
                    if let Some(icons) = &r.icons {
                        if look.icon.is_none() {
                            look.icon = icons.icon(x, points);
                            look.no_text = icons.only_icon;
                        }
                        continue;
                    }
                    let [lo0, hi0, median] = points[..] else { continue };
                    if hi0 < lo0 {
                        continue;
                    }
                    let (mut lo, mut hi) = (lo0, hi0);
                    let mut color = r.style.fill_color.unwrap_or(0x638EC6);
                    let mut low = r.low_color;
                    if let Some(mid) = r.mid_color {
                        if x <= median {
                            hi = median;
                            color = mid;
                        } else {
                            lo = median;
                            low = mid;
                        }
                    }
                    let fraction = if hi == lo { 1.0 } else { ((x - lo) / (hi - lo)).clamp(0.0, 1.0) };
                    if r.kind == CondKind::DataBar {
                        look.bar.get_or_insert(DataBar { fraction, color });
                    } else {
                        let mut rgb = 0u32;
                        for shift in [0, 8, 16] {
                            let a = ((low >> shift) & 255) as f64;
                            let b = ((color >> shift) & 255) as f64;
                            rgb |= ((a + (b - a) * fraction).round() as u32) << shift;
                        }
                        look.style.get_or_insert_with(CellStyle::default).fill_color.get_or_insert(rgb);
                    }
                    continue;
                }
                CondKind::Highlight => {
                    if !Criterion::new(&Value::text(&r.criterion)).matches(v) {
                        continue;
                    }
                }
            }
            let o = look.style.get_or_insert_with(CellStyle::default);
            o.bold |= r.style.bold;
            o.italic |= r.style.italic;
            o.underline |= r.style.underline;
            o.font_color = o.font_color.or(r.style.font_color);
            o.fill_color = o.fill_color.or(r.style.fill_color);
            if r.stop {
                break;
            }
        }
        look
    }

    /// Whether a chart's block has a header row (series names) and a first column of categories.
    /// `named`: the titles are the names of the columns (`Sheet::titled_by_names`), so it has none.
    pub fn chart_shape(chart: &Chart, named: bool, value: &dyn Fn(CellCoord) -> Value) -> (bool, bool) {
        let a = chart.data;
        if let Some((header, cat_col)) = chart.titles {
            return (header && !named && a.r1 > a.r0, cat_col && a.c1 > a.c0);
        }
        let is_label = |v: &Value| matches!(v, Value::Text(_) | Value::Date(_));
        let header = !named && a.r1 > a.r0 && (a.c0..=a.c1).any(|c| is_label(&value(CellCoord::new(a.r0, c))));
        let body0 = if header { a.r0 + 1 } else { a.r0 };
        // an XY chart always takes its x values from the first column
        let cat_col = a.c1 > a.c0 && (chart.kind.is_xy() || (body0..=a.r1).any(|r| is_label(&value(CellCoord::new(r, a.c0)))));
        (header, cat_col)
    }

    /// Values a chart plots: an optional header row (series names) and first column (categories);
    /// every other column (or row, when switched) is one series. `names` gives the names of the
    /// columns when those are the titles.
    pub fn chart_data(chart: &Chart, names: Option<&dyn Fn(u32) -> String>, value: &dyn Fn(CellCoord) -> Value) -> ChartData {
        let a = chart.data;
        let (header, cat_col) = Look::chart_shape(chart, names.is_some(), value);
        let title = |c: u32| match names {
            Some(name) => Some(name(c)),
            None => header.then(|| value(CellCoord::new(a.r0, c)).display()),
        };
        let body0 = if header { a.r0 + 1 } else { a.r0 };
        let v0 = if cat_col { a.c0 + 1 } else { a.c0 };
        let lines = chart.lines(header, cat_col);
        let by_row = chart.by_row();
        let rows: Vec<u64> = if by_row { lines.clone() } else { (body0..=a.r1.min(body0 + 10_000)).collect() };
        let cols: Vec<u32> = if by_row { (v0..=a.c1.min(v0 + 200)).collect() } else { lines.iter().map(|&c| c as u32).collect() };
        let num = |at: CellCoord| -> Option<f64> {
            let v = value(at);
            v.is_numeric().then(|| v.as_f64()).flatten()
        };
        let mut d = ChartData::default();
        if chart.kind.is_xy() {
            d.x = rows.iter().enumerate().map(|(i, &r)| if cat_col { num(CellCoord::new(r, a.c0)) } else { Some((i + 1) as f64) }).collect();
        }
        if !by_row {
            d.categories = rows.iter().map(|&r| if cat_col { value(CellCoord::new(r, a.c0)).display() } else { (r - body0 + 1).to_string() }).collect();
            for (i, &c) in cols.iter().enumerate() {
                let own = chart.series_names.get(i).cloned().filter(|s| !s.is_empty());
                let name = own.or_else(|| title(c)).unwrap_or_else(|| format!("Series {}", i + 1));
                d.series.push((name, rows.iter().map(|&r| num(CellCoord::new(r, c))).collect()));
            }
        } else {
            d.categories = cols.iter().map(|&c| title(c).unwrap_or_else(|| (c - v0 + 1).to_string())).collect();
            for (i, &r) in rows.iter().enumerate() {
                let name = chart.series_names.get(i).cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| {
                    if cat_col {
                        value(CellCoord::new(r, a.c0)).display()
                    } else {
                        format!("Series {}", i + 1)
                    }
                });
                d.series.push((name, cols.iter().map(|&c| num(CellCoord::new(r, c))).collect()));
            }
        }
        d
    }

    /// Moves everything after rows or columns were inserted (`count > 0`) or deleted at `at`.
    pub fn shift(&mut self, axis: Axis, at: u64, count: i64) {
        if count == 0 {
            return;
        }
        let sc = |c: CellCoord| shift_coord(c, axis, at, count);
        self.styles.remap(sc);
        self.page.shift(axis, at, count);
        self.kept.shift(axis, at, count);
        self.tables = self.tables.iter().filter_map(|t| t.shifted(axis, at, count)).collect();
        self.merges = self.merges.iter().filter_map(|m| m.shifted(axis, at, count)).filter(|m| m.cell_count() > 1).collect();
        for map in [&mut self.notes, &mut self.links] {
            *map = std::mem::take(map).into_iter().filter_map(|(k, v)| Some((sc(k)?, v))).collect();
        }
        match axis {
            Axis::Rows => {
                self.row_heights =
                    std::mem::take(&mut self.row_heights).into_iter().filter_map(|(r, h)| Some((shift_line(r, at, count, LAST_ROW)?, h))).collect();
                self.hidden_rows = std::mem::take(&mut self.hidden_rows).into_iter().filter_map(|r| shift_line(r, at, count, LAST_ROW)).collect();
            }
            Axis::Cols => {
                self.hidden_cols = std::mem::take(&mut self.hidden_cols)
                    .into_iter()
                    .filter_map(|c| shift_line(c as u64, at, count, LAST_COL as u64).map(|c| c as u32))
                    .collect();
            }
        }
        self.cond_rules.retain_mut(|r| match r.area.shifted(axis, at, count) {
            Some(a) => {
                r.area = a;
                true
            }
            None => false,
        });
        self.validations.retain_mut(|v| match v.area.shifted(axis, at, count) {
            Some(a) => {
                v.area = a;
                true
            }
            None => false,
        });
        self.charts.retain_mut(|ch| {
            if let Some(p) = sc(ch.anchor) {
                ch.anchor = p;
            }
            !ch.sheet.is_empty() || ch.shift_data(axis, at, count)
        });
        if let Some(f) = &mut self.filter {
            let keep = match axis {
                // no row holds the titles: rows come and go below them
                Axis::Rows if f.names_as_titles => true,
                Axis::Rows => match shift_line(f.header_row, at, count, LAST_ROW) {
                    Some(h) => {
                        f.header_row = h;
                        true
                    }
                    None => false,
                },
                Axis::Cols => match shift_span(f.c0 as u64, f.c1 as u64, at, count, LAST_COL as u64) {
                    Some((a, b)) => {
                        let mv = |c: u32| shift_line(c as u64, at, count, LAST_COL as u64).map(|c| c as u32);
                        f.criteria = std::mem::take(&mut f.criteria).into_iter().filter_map(|(c, v)| Some((mv(c)?, v))).collect();
                        f.second = std::mem::take(&mut f.second).into_iter().filter_map(|(c, v)| Some((mv(c)?, v))).collect();
                        f.values = std::mem::take(&mut f.values).into_iter().filter_map(|(c, v)| Some((mv(c)?, v))).collect();
                        f.c0 = a as u32;
                        f.c1 = b as u32;
                        true
                    }
                    None => false,
                },
            };
            if !keep {
                self.filter = None;
            }
        }
    }

    // ---- JSON (.aegis) ---------------------------------------------------------------------------

    /// Takes the presentation keys out of a sheet's unmodelled JSON fields.
    pub fn take_from(extras: &mut Vec<(String, String)>) -> Look {
        let mut look = Look::default();
        let mut table: Option<Json> = None;
        let mut runs: Option<Json> = None;
        extras.retain(|(k, raw)| {
            if !LOOK_KEYS.contains(&k.as_str()) {
                return true;
            }
            let Ok(v) = Json::parse(raw) else { return false };
            match k.as_str() {
                "style_table" => table = Some(v),
                "style_runs" => runs = Some(v),
                _ => look.read_key(k, &v),
            }
            false
        });
        if let (Some(t), Some(r)) = (table, runs) {
            let table: Vec<CellStyle> = t.as_arr().unwrap_or(&[]).iter().map(CellStyle::from_json).collect();
            for run in r.as_arr().unwrap_or(&[]) {
                let n: Vec<i64> = run.as_arr().unwrap_or(&[]).iter().filter_map(Json::as_i64).collect();
                if n.len() != 4 || n.iter().any(|v| *v < 0) || n[2] < n[1] || n[2] - n[1] > 2_000_000 {
                    continue;
                }
                let Some(st) = table.get(n[3] as usize) else { continue };
                for row in n[1]..=n[2] {
                    look.styles.set(CellCoord::new(row as u64, n[0] as u32), st.clone());
                }
            }
        }
        look
    }

    fn read_key(&mut self, k: &str, v: &Json) {
        let arr = v.as_arr().unwrap_or(&[]);
        let pair = |e: &Json| -> Option<(i64, i64)> {
            let a = e.as_arr()?;
            Some((a.first()?.as_i64()?, a.get(1)?.as_i64()?))
        };
        match k {
            "styles" => {
                for e in arr {
                    let Some(a) = e.as_arr().filter(|a| a.len() == 3) else { continue };
                    if let (Some(r), Some(c)) = (a[0].as_i64(), a[1].as_i64()) {
                        if r >= 0 && (0..=LAST_COL as i64).contains(&c) {
                            self.styles.set(CellCoord::new(r as u64, c as u32), CellStyle::from_json(&a[2]));
                        }
                    }
                }
            }
            "merges" => {
                for e in arr {
                    let a = e.as_arr().unwrap_or(&[]);
                    if let (Some(x), Some(y)) = (coord(a.first()), coord(a.get(1))) {
                        let m = Area::new(x, y);
                        if m.cell_count() > 1 && !self.merges.iter().any(|o| o.overlaps(&m)) {
                            self.merges.push(m);
                        }
                    }
                }
            }
            "row_heights" => {
                for (r, h) in arr.iter().filter_map(pair) {
                    if r >= 0 && h > 0 {
                        self.row_heights.insert(r as u64, h.clamp(2, 2000) as u32);
                    }
                }
            }
            "hidden_rows" => self.hidden_rows.extend(arr.iter().filter_map(Json::as_i64).filter(|r| *r >= 0).map(|r| r as u64)),
            "hidden_cols" => self.hidden_cols.extend(arr.iter().filter_map(Json::as_i64).filter(|c| (0..=LAST_COL as i64).contains(c)).map(|c| c as u32)),
            "notes" | "links" => {
                for e in arr {
                    let a = e.as_arr().unwrap_or(&[]);
                    let (Some(at), Some(t)) = (coord(a.first()), a.get(1).and_then(Json::as_str)) else { continue };
                    if k == "notes" {
                        self.notes.insert(at, t.to_string());
                    } else if link_allowed(t) {
                        self.links.insert(at, t.trim().to_string());
                    }
                }
            }
            "cond_rules" => {
                for o in arr {
                    let Some(area) = area_of(o) else { continue };
                    self.cond_rules.push(CondRule {
                        area,
                        kind: match o.get("kind").and_then(Json::as_i64).unwrap_or(0) {
                            1 => CondKind::Formula,
                            2 => CondKind::DataBar,
                            3 => CondKind::ColorScale,
                            _ => CondKind::Highlight,
                        },
                        criterion: o.str_of("criterion").unwrap_or_default().to_string(),
                        style: o.get("style").map(CellStyle::from_json).unwrap_or_default(),
                        low_color: o.get("low_color").and_then(Json::as_i64).map_or(0xFFFFFF, |c| (c as u32) & 0xFF_FFFF),
                        mid_color: o.get("mid_color").and_then(Json::as_i64).map(|c| (c as u32) & 0xFF_FFFF),
                        ends: ScaleEnds {
                            low: o.get("low_at").and_then(ScalePoint::from_json),
                            mid: o.get("mid_at").and_then(ScalePoint::from_json),
                            high: o.get("high_at").and_then(ScalePoint::from_json),
                        },
                        icons: None,
                        stop: o.get("stop").and_then(Json::as_bool).unwrap_or(false),
                    });
                }
            }
            "icon_rules" => {
                for o in arr {
                    if let (Some(area), Some(icons)) = (area_of(o), IconRule::from_json(o)) {
                        self.cond_rules.push(CondRule::icons(area, icons));
                    }
                }
            }
            "validations" => {
                for o in arr {
                    if let Some(mut v) = area_of(o).and_then(|a| Validation::parse(o.str_of("spec").unwrap_or_default(), a)) {
                        if let Some(Json::Obj(list)) = o.get("notes") {
                            let known = list.iter().filter(|(k, _)| VALIDATION_NOTES.contains(&k.as_str()));
                            v.notes = known.filter_map(|(k, t)| Some((k.to_string(), t.as_str()?.to_string()))).collect();
                        }
                        self.validations.push(v);
                    }
                }
            }
            "filter" => {
                let num = |k: &str| v.get(k).and_then(Json::as_i64).unwrap_or(0).max(0);
                let mut f = AutoFilter {
                    header_row: num("header_row") as u64,
                    names_as_titles: v.get("names_as_titles").and_then(Json::as_bool).unwrap_or(false),
                    c0: num("c0").min(LAST_COL as i64) as u32,
                    c1: num("c1").min(LAST_COL as i64) as u32,
                    ..Default::default()
                };
                if f.c1 < f.c0 {
                    std::mem::swap(&mut f.c0, &mut f.c1);
                }
                for e in v.get("criteria").and_then(Json::as_arr).unwrap_or(&[]) {
                    let a = e.as_arr().unwrap_or(&[]);
                    let (Some(c), Some(t)) = (a.first().and_then(Json::as_i64), a.get(1).and_then(Json::as_str)) else { continue };
                    let c = c.clamp(0, LAST_COL as i64) as u32;
                    if !t.is_empty() {
                        f.criteria.insert(c, t.to_string());
                    }
                    if let (Some(s), Some(and)) = (a.get(2).and_then(Json::as_str), a.get(3).and_then(Json::as_bool)) {
                        f.second.insert(c, FilterClause { criterion: s.to_string(), and });
                    }
                    if let Some(vals) = a.last().and_then(Json::as_arr).filter(|_| a.len() > 2) {
                        f.values.insert(c, vals.iter().filter_map(Json::as_str).map(str::to_string).collect());
                    }
                }
                self.filter = Some(f);
            }
            "page" => self.page = Page::from_json(v),
            "kept" => self.kept = Kept::from_json(v),
            "tables" => self.tables = arr.iter().filter_map(crate::table::Table::from_json).collect(),
            "charts" => {
                for o in arr {
                    let Some(data) = area_of(o) else { continue };
                    let mut ch = Chart::new(
                        ChartKind::from_i64(o.get("type").and_then(Json::as_i64).unwrap_or(0)),
                        data,
                        coord(o.get("anchor")).unwrap_or(data.start()),
                    );
                    ch.title = o.str_of("title").unwrap_or_default().to_string();
                    ch.width = o.get("w").and_then(Json::as_i64).unwrap_or(480).clamp(120, 4000) as u32;
                    ch.height = o.get("h").and_then(Json::as_i64).unwrap_or(300).clamp(80, 4000) as u32;
                    ch.labels = o.get("labels").and_then(Json::as_bool).unwrap_or(false);
                    ch.legend = o.get("legend").and_then(Json::as_bool).unwrap_or(true);
                    ch.grid = o.get("grid").and_then(Json::as_bool).unwrap_or(true);
                    ch.switch_rc = o.get("switch_rc").and_then(Json::as_bool).unwrap_or(false);
                    ch.series_names = o.get("series_names").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(str::to_string).collect();
                    ch.sheet = o.str_of("sheet").unwrap_or_default().to_string();
                    let list = |k: &str| o.get(k).and_then(Json::as_arr).unwrap_or(&[]).iter();
                    ch.skip = list("skip").filter_map(Json::as_i64).filter_map(|v| u64::try_from(v).ok()).collect();
                    let flag = |k: &str| o.get(k).and_then(Json::as_bool);
                    ch.titles = flag("title_row").zip(flag("title_col"));
                    ch.colors = list("colors").map(|c| c.as_i64().map(|c| (c as u32) & 0xFF_FFFF)).collect();
                    ch.legend_pos = o.str_of("legend_pos").unwrap_or_default().to_string();
                    ch.marks = list("marks").map(|m| Mark::from_i64(m.as_i64().unwrap_or(0))).collect();
                    ch.x_title = o.str_of("x_title").unwrap_or_default().to_string();
                    ch.y_title = o.str_of("y_title").unwrap_or_default().to_string();
                    ch.stack = match o.get("stack").and_then(Json::as_i64) {
                        Some(1) => Stack::Sum,
                        Some(2) => Stack::Percent,
                        _ => Stack::Usual,
                    };
                    self.charts.push(ch);
                }
            }
            _ => {}
        }
    }

    /// The presentation keys of a sheet's JSON object (C++ always writes `merges` and friends,
    /// so they are written even when empty).
    pub fn to_json_keys(&self) -> Vec<(&'static str, Json)> {
        let mut out = Vec::new();
        if self.styles.len() <= STYLE_LIST_LIMIT {
            let list = self.styles.iter().map(|(k, st)| Json::Arr(vec![Json::Int(k.row as i64), Json::Int(k.col as i64), st.to_json()])).collect();
            out.push(("styles", Json::Arr(list)));
        } else {
            let mut ids: HashMap<&CellStyle, i64> = HashMap::new();
            let mut table = Vec::new();
            let mut cells: Vec<(u32, u64, i64)> = Vec::with_capacity(self.styles.len());
            for (k, st) in self.styles.iter() {
                let next = ids.len() as i64;
                let id = *ids.entry(st).or_insert_with(|| {
                    table.push(st.to_json());
                    next
                });
                cells.push((k.col, k.row, id));
            }
            cells.sort_unstable();
            let mut runs = Vec::new();
            let mut i = 0;
            while i < cells.len() {
                let (col, first, id) = cells[i];
                let mut last = first;
                let mut j = i + 1;
                while j < cells.len() && cells[j].0 == col && cells[j].1 == last + 1 && cells[j].2 == id {
                    last += 1;
                    j += 1;
                }
                runs.push(Json::Arr(vec![Json::Int(col as i64), Json::Int(first as i64), Json::Int(last as i64), Json::Int(id)]));
                i = j;
            }
            out.push(("style_table", Json::Arr(table)));
            out.push(("style_runs", Json::Arr(runs)));
        }
        out.push(("merges", Json::Arr(self.merges.iter().map(|m| Json::Arr(vec![a1(m.start()), a1(m.end())])).collect())));
        let rules = self
            .cond_rules
            .iter()
            .filter(|r| r.icons.is_none())
            .map(|r| {
                let mut o = Json::obj();
                o.set("from", a1(r.area.start()));
                o.set("to", a1(r.area.end()));
                o.set("kind", Json::Int(r.kind as i64));
                if let Some(m) = r.mid_color {
                    o.set("mid_color", Json::Int(m as i64));
                }
                o.set("low_color", Json::Int(r.low_color as i64));
                for (k, p) in [("low_at", r.ends.low), ("mid_at", r.ends.mid), ("high_at", r.ends.high)] {
                    if let Some(p) = p {
                        o.set(k, p.to_json());
                    }
                }
                o.set("criterion", Json::str(&r.criterion));
                o.set("style", r.style.to_json());
                if r.stop {
                    o.set("stop", Json::Bool(true));
                }
                o
            })
            .collect();
        out.push(("cond_rules", Json::Arr(rules)));
        let icons = |r: &CondRule| {
            let mut o = r.icons.as_ref()?.to_json();
            o.set("from", a1(r.area.start()));
            o.set("to", a1(r.area.end()));
            Some(o)
        };
        if self.cond_rules.iter().any(|r| r.icons.is_some()) {
            out.push(("icon_rules", Json::Arr(self.cond_rules.iter().filter_map(icons).collect())));
        }
        out.push(("row_heights", Json::Arr(self.row_heights.iter().map(|(r, h)| Json::Arr(vec![Json::Int(*r as i64), Json::Int(*h as i64)])).collect())));
        if !self.hidden_rows.is_empty() {
            out.push(("hidden_rows", Json::Arr(self.hidden_rows.iter().map(|r| Json::Int(*r as i64)).collect())));
        }
        if !self.hidden_cols.is_empty() {
            out.push(("hidden_cols", Json::Arr(self.hidden_cols.iter().map(|c| Json::Int(*c as i64)).collect())));
        }
        for (k, m) in [("notes", &self.notes), ("links", &self.links)] {
            if !m.is_empty() {
                out.push((k, Json::Arr(m.iter().map(|(at, t)| Json::Arr(vec![a1(*at), Json::str(t)])).collect())));
            }
        }
        if !self.kept.is_empty() {
            out.push(("kept", self.kept.to_json()));
        }
        if !self.tables.is_empty() {
            out.push(("tables", Json::Arr(self.tables.iter().map(crate::table::Table::to_json).collect())));
        }
        let vals = self
            .validations
            .iter()
            .map(|v| {
                let mut o = Json::obj();
                o.set("from", a1(v.area.start()));
                o.set("to", a1(v.area.end()));
                o.set("spec", Json::str(v.spec()));
                if !v.notes.is_empty() {
                    let mut notes = Json::obj();
                    v.notes.iter().for_each(|(k, t)| notes.set(k, Json::str(t)));
                    o.set("notes", notes);
                }
                o
            })
            .collect();
        out.push(("validations", Json::Arr(vals)));
        if let Some(f) = &self.filter {
            let mut o = Json::obj();
            o.set("header_row", Json::Int(f.header_row as i64));
            if f.names_as_titles {
                o.set("names_as_titles", Json::Bool(true));
            }
            o.set("c0", Json::Int(f.c0 as i64));
            o.set("c1", Json::Int(f.c1 as i64));
            let cols: BTreeSet<u32> = f.criteria.keys().chain(f.values.keys()).copied().collect();
            let crit = cols
                .iter()
                .map(|c| {
                    let mut e = vec![Json::Int(*c as i64), Json::str(f.criteria.get(c).cloned().unwrap_or_default())];
                    if let Some(s) = f.second.get(c) {
                        e.push(Json::str(&s.criterion));
                        e.push(Json::Bool(s.and));
                    }
                    if let Some(vals) = f.values.get(c) {
                        e.push(Json::Arr(vals.iter().map(Json::str).collect()));
                    }
                    Json::Arr(e)
                })
                .collect();
            o.set("criteria", Json::Arr(crit));
            out.push(("filter", o));
        }
        let charts = self
            .charts
            .iter()
            .map(|ch| {
                let mut o = Json::obj();
                o.set("type", Json::Int(ch.kind as i64));
                o.set("title", Json::str(&ch.title));
                o.set("from", a1(ch.data.start()));
                o.set("to", a1(ch.data.end()));
                o.set("anchor", a1(ch.anchor));
                o.set("w", Json::Int(ch.width as i64));
                o.set("h", Json::Int(ch.height as i64));
                if ch.labels {
                    o.set("labels", Json::Bool(true));
                }
                if ch.stack != Stack::Usual {
                    o.set("stack", Json::Int(ch.stack as i64));
                }
                if !ch.legend {
                    o.set("legend", Json::Bool(false));
                }
                if !ch.grid {
                    o.set("grid", Json::Bool(false));
                }
                if !ch.series_names.is_empty() {
                    o.set("series_names", Json::Arr(ch.series_names.iter().map(Json::str).collect()));
                }
                if ch.switch_rc {
                    o.set("switch_rc", Json::Bool(true));
                }
                if !ch.sheet.is_empty() {
                    o.set("sheet", Json::str(&ch.sheet));
                }
                if !ch.skip.is_empty() {
                    o.set("skip", Json::Arr(ch.skip.iter().map(|l| Json::Int(*l as i64)).collect()));
                }
                if let Some((row, col)) = ch.titles {
                    o.set("title_row", Json::Bool(row));
                    o.set("title_col", Json::Bool(col));
                }
                if ch.colors.iter().any(Option::is_some) {
                    o.set("colors", Json::Arr(ch.colors.iter().map(|c| c.map_or(Json::Null, |c| Json::Int(c as i64))).collect()));
                }
                if !ch.legend_pos.is_empty() {
                    o.set("legend_pos", Json::str(&ch.legend_pos));
                }
                if ch.marks.iter().any(|m| *m != Mark::Usual) {
                    o.set("marks", Json::Arr(ch.marks.iter().map(|m| Json::Int(*m as i64)).collect()));
                }
                for (key, title) in [("x_title", &ch.x_title), ("y_title", &ch.y_title)] {
                    if !title.is_empty() {
                        o.set(key, Json::str(title));
                    }
                }
                o
            })
            .collect();
        out.push(("charts", Json::Arr(charts)));
        if !self.page.is_empty() {
            out.push(("page", self.page.to_json()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(a: &str) -> CellCoord {
        CellCoord::from_a1(a).unwrap()
    }

    #[test]
    fn json_round_trip_and_style_runs() {
        let mut look = Look::default();
        let bold = CellStyle { bold: true, fill_color: Some(0xFFEE00), num_format: "#,##0.00".into(), borders: BORDER_BOTTOM, ..Default::default() };
        look.styles.set(at("B2"), bold.clone());
        look.merge(Area::new(at("A1"), at("C1"))).unwrap();
        assert!(look.merge(Area::new(at("B1"), at("B3"))).is_err());
        look.row_heights.insert(3, 40);
        look.hidden_cols.insert(4);
        look.notes.insert(at("A2"), "checked by QA".into());
        look.links.insert(at("A3"), "https://example.com".into());
        look.cond_rules.push(CondRule::highlight(Area::new(at("B2"), at("B9")), ">=100", CellStyle { bold: true, ..Default::default() }));
        look.validations.push(Validation::parse("서울,부산", Area::new(at("D1"), at("D9"))).unwrap());
        let mut f = AutoFilter { header_row: 0, c0: 0, c1: 2, ..Default::default() };
        f.criteria.insert(1, ">5".into());
        f.second.insert(1, FilterClause { criterion: "<9".into(), and: true });
        look.filter = Some(f);
        look.charts.push(Chart::new(ChartKind::Line, Area::new(at("A1"), at("C9")), at("E2")));
        // a chart without them is written as before
        assert!(look.to_json_keys().iter().all(|(_, v)| !v.dump().contains("marks") && !v.dump().contains("x_title")));
        let marks = vec![Mark::Points, Mark::Usual, Mark::Line, Mark::Both];
        look.charts.push(Chart {
            marks,
            x_title: "시간 (s)".into(),
            y_title: "y".into(),
            ..Chart::new(ChartKind::ScatterLine, Area::new(at("A1"), at("E9")), at("E20"))
        });
        let mut extras: Vec<(String, String)> = look.to_json_keys().into_iter().map(|(k, v)| (k.to_string(), v.dump())).collect();
        extras.push(("pivots".into(), "[]".into()));
        let back = Look::take_from(&mut extras);
        assert_eq!(extras.len(), 1, "unknown keys stay");
        assert_eq!(back.style(at("B2")), Some(&bold));
        assert_eq!(back.merges, look.merges);
        assert_eq!(back.row_height(3), 40);
        assert_eq!(back.notes, look.notes);
        assert_eq!(back.links, look.links);
        assert_eq!(back.cond_rules, look.cond_rules);
        assert_eq!(back.validations, look.validations);
        assert_eq!(back.filter, look.filter);
        assert_eq!(back.charts, look.charts);

        // many styled cells use the table + runs form
        let mut big = Look::default();
        for r in 0..60_000 {
            big.styles.set(CellCoord::new(r, 0), bold.clone());
        }
        let keys = big.to_json_keys();
        assert!(keys.iter().any(|(k, _)| *k == "style_runs"));
        let mut extras: Vec<(String, String)> = keys.into_iter().map(|(k, v)| (k.to_string(), v.dump())).collect();
        let back = Look::take_from(&mut extras);
        assert_eq!(back.styles.len(), 60_000);
    }

    #[test]
    fn shifts_validation_filter_and_formats() {
        let mut look = Look::default();
        look.styles.set(at("A5"), CellStyle { italic: true, ..Default::default() });
        look.merges.push(Area::new(at("A4"), at("B6")));
        look.shift(Axis::Rows, 1, 2);
        assert!(look.style(at("A7")).is_some_and(|s| s.italic));
        assert_eq!(look.merges[0], Area::new(at("A6"), at("B8")));
        look.shift(Axis::Rows, 6, -3);
        assert!(look.style(at("A7")).is_none());
        assert_eq!(look.merges[0], Area::new(at("A6"), at("B6")));

        let v = Validation::parse("정수 1~10", Area::default()).unwrap();
        assert!(v.check("5").is_ok() && v.check("5.5").is_err() && v.check("11").is_err() && v.check("").is_ok());
        assert_eq!(v.spec(), "정수 1~10");

        let st = CellStyle { num_format: "0.0%".into(), ..Default::default() };
        assert_eq!(st.display(&Value::num(0.125)), "12.5%");

        let mut f = AutoFilter { header_row: 0, c0: 0, c1: 0, ..Default::default() };
        f.criteria.insert(0, ">=10".into());
        look.filter = Some(f);
        let vals = [Value::text("n"), Value::num(5.0), Value::num(12.0), Value::num(3.0)];
        let hidden = look.filtered_rows(3, &|c| vals.get(c.row as usize).cloned().unwrap_or(Value::Empty));
        assert_eq!(hidden.into_iter().collect::<Vec<_>>(), vec![1, 3]);

        // titles in the column names: the first row is filtered too, and stays so when rows move
        let f = look.filter.as_mut().unwrap();
        f.names_as_titles = true;
        let hidden = look.filtered_rows(3, &|c| vals.get(c.row as usize).cloned().unwrap_or(Value::Empty));
        assert_eq!(hidden.into_iter().collect::<Vec<_>>(), vec![0, 1, 3]);
        let mut moved = look.clone();
        moved.shift(Axis::Rows, 0, 1);
        moved.shift(Axis::Rows, 0, -1);
        assert_eq!(moved.filter, look.filter);
        let mut extras: Vec<(String, String)> = look.to_json_keys().into_iter().map(|(k, v)| (k.to_string(), v.dump())).collect();
        assert_eq!(Look::take_from(&mut extras).filter, look.filter);

        look.cond_rules.push(CondRule {
            kind: CondKind::ColorScale,
            ..CondRule::highlight(Area::new(at("A2"), at("A4")), "", CellStyle { fill_color: Some(0x0000FF), ..Default::default() })
        });
        let mut ext = HashMap::new();
        let shown = look.cond_style(at("A3"), &Value::num(12.0), &|c| vals.get(c.row as usize).cloned().unwrap_or(Value::Empty), &|_, _, _| false, &mut ext);
        assert_eq!(shown.style.unwrap().fill_color, Some(0x0000FF));
    }

    #[test]
    fn icons_by_value() {
        use crate::icons::{icon_set, IconRule, Shape, SETS};
        let vals: Vec<Value> = [10.0, 40.0, 70.0, 100.0].map(Value::num).into();
        let value = |c: CellCoord| vals.get(c.row as usize).cloned().unwrap_or(Value::Empty);
        let shapes = |rule: IconRule| {
            let look = Look { cond_rules: vec![CondRule::icons(Area::new(at("A1"), at("A5")), rule)], ..Default::default() };
            // what is saved is what is read
            let mut extras: Vec<(String, String)> = look.to_json_keys().into_iter().map(|(k, v)| (k.to_string(), v.dump())).collect();
            assert!(extras.iter().any(|(k, _)| k == "icon_rules") && extras.iter().all(|(k, v)| k != "cond_rules" || v == "[]"));
            assert_eq!(Look::take_from(&mut extras).cond_rules, look.cond_rules);
            let mut ext = Extents::new();
            let icon = |r: u64, ext: &mut Extents| look.cond_style(CellCoord::new(r, 0), &value(CellCoord::new(r, 0)), &value, &|_, _, _| false, ext).icon;
            (0..5).map(|r| icon(r, &mut ext).map(|i| i.shape)).collect::<Vec<_>>()
        };
        let arrows = IconRule::new(icon_set("3Arrows").unwrap());
        // 33% and 67% of the way from 10 to 100 are 39.7 and 70.3
        assert_eq!(shapes(arrows.clone()), [Some(Shape::Arrow(4)), Some(Shape::Arrow(2)), Some(Shape::Arrow(2)), Some(Shape::Arrow(0)), None]);
        assert_eq!(shapes(IconRule { reverse: true, ..arrows.clone() })[0], Some(Shape::Arrow(0)));
        let from = vec![(ScalePoint::Number(40.0), false), (ScalePoint::Number(70.0), true)];
        assert_eq!(shapes(IconRule { from, ..arrows }), [Some(Shape::Arrow(4)), Some(Shape::Arrow(4)), Some(Shape::Arrow(0)), Some(Shape::Arrow(0)), None]);
        for s in SETS {
            assert_eq!(IconRule::new(s).from.len() + 1, s.icons.len(), "{}", s.name);
            assert!(s.name.starts_with(&s.icons.len().to_string()));
        }
    }

    #[test]
    fn chart_series() {
        let grid = [["", "Jan", "Feb"], ["North", "10", "20"], ["South", "5", "7"]];
        let value = |c: CellCoord| {
            let s = grid.get(c.row as usize).and_then(|r| r.get(c.col as usize)).copied().unwrap_or("");
            crate::value::parse_input(s)
        };
        let ch = Chart::new(ChartKind::Column, Area::new(at("A1"), at("C3")), at("E1"));
        let d = Look::chart_data(&ch, None, &value);
        assert_eq!(d.categories, vec!["North", "South"]);
        assert_eq!(d.series[1], ("Feb".to_string(), vec![Some(20.0), Some(7.0)]));
        // titles in the names of the columns: the first row is a point like the others
        let mut ch = Chart::new(ChartKind::Column, Area::new(at("A2"), at("C3")), at("E1"));
        let names = |c: u32| ["지역", "1월", "2월"][c as usize].to_string();
        let d = Look::chart_data(&ch, Some(&names), &value);
        assert_eq!(d.categories, vec!["North", "South"]);
        assert_eq!(d.series[1], ("2월".to_string(), vec![Some(20.0), Some(7.0)]));
        ch.switch_rc = true;
        let d = Look::chart_data(&ch, Some(&names), &value);
        assert_eq!((d.categories, d.series.len()), (vec!["1월".to_string(), "2월".to_string()], 2));
    }
}
