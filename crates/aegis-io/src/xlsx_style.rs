//! Cell formatting in .xlsx files: `styles.xml` (fonts, fills, borders, number formats,
//! alignment) to and from `CellStyle`, plus the worksheet-level presentation parts (merged
//! cells, row heights, hidden rows and columns, hyperlinks, notes, data validation, AutoFilter).

use crate::xml::{attr, escape, Event, Reader};
use aegis_core::present::{Area, AutoFilter, CellStyle, HAlign, Pen, Validation, ValidationKind, BORDER_BOTTOM, BORDER_LEFT, BORDER_RIGHT, BORDER_TOP};
use aegis_core::CellCoord;
use std::collections::HashMap;

// ---- colours -----------------------------------------------------------------------------------

/// Office default theme: lt1, dk1, lt2, dk2, accent1..6, hlink, folHlink (SpreadsheetML index order).
const THEME: [u32; 12] = [0xFFFFFF, 0x000000, 0xE7E6E6, 0x44546A, 0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000, 0x5B9BD5, 0x70AD47, 0x0563C1, 0x954F72];

/// Legacy indexed colours 0..63.
const INDEXED: [u32; 64] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF,
    0x00FFFF, 0x800000, 0x008000, 0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080,
    0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF,
    0xFF99CC, 0xCC99FF, 0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600, 0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300,
    0x993300, 0x993366, 0x333399, 0x333333,
];

fn tint(rgb: u32, t: f64) -> u32 {
    if t == 0.0 {
        return rgb;
    }
    let mut out = 0;
    for shift in [16, 8, 0] {
        let c = ((rgb >> shift) & 255) as f64;
        let n = if t < 0.0 { c * (1.0 + t) } else { c + (255.0 - c) * t };
        out |= (n.round().clamp(0.0, 255.0) as u32) << shift;
    }
    out
}

/// `<color rgb="FF112233"/>`, `theme="4" tint="0.4"` or `indexed="10"`; None for automatic.
pub(crate) fn color_of(a: &[(&str, String)]) -> Option<u32> {
    if attr(a, "auto") == Some("1") {
        return None;
    }
    let t = attr(a, "tint").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0).clamp(-1.0, 1.0);
    if let Some(rgb) = attr(a, "rgb") {
        let hex = if rgb.len() == 8 { &rgb[2..] } else { rgb };
        return u32::from_str_radix(hex, 16).ok().map(|c| tint(c & 0xFF_FFFF, t));
    }
    if let Some(i) = attr(a, "theme").and_then(|v| v.parse::<usize>().ok()) {
        return THEME.get(i).map(|c| tint(*c, t));
    }
    attr(a, "indexed").and_then(|v| v.parse::<usize>().ok()).and_then(|i| INDEXED.get(i)).copied()
}

fn border_pattern(name: &str) -> u8 {
    match name {
        "thin" => 1,
        "medium" => 2,
        "dashed" => 3,
        "dotted" => 4,
        "thick" => 5,
        "double" => 6,
        "hair" => 7,
        "mediumDashed" => 8,
        "dashDot" => 9,
        "mediumDashDot" => 10,
        "dashDotDot" => 11,
        "mediumDashDotDot" => 12,
        "slantDashDot" => 13,
        _ => 0,
    }
}

fn border_name(p: u8) -> &'static str {
    match p {
        2 => "medium",
        3 => "dashed",
        4 => "dotted",
        5 => "thick",
        6 => "double",
        7 => "hair",
        8 => "mediumDashed",
        9 => "dashDot",
        10 => "mediumDashDot",
        11 => "dashDotDot",
        12 => "mediumDashDotDot",
        13 => "slantDashDot",
        _ => "thin",
    }
}

/// Built-in number formats that are not dates (dates show as ISO dates without a pattern).
fn builtin_format(id: u32) -> Option<&'static str> {
    Some(match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

// ---- import ------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Font {
    bold: bool,
    italic: bool,
    underline: bool,
    color: Option<u32>,
    name: String,
    tenths: u16,
}

/// Formatting of every `cellXfs` entry of a styles part. `keep_format` decides whether a custom
/// number format becomes the cell's pattern (dates and unit formats are handled by the values).
pub(crate) fn parse_styles(text: &str, keep_format: &dyn Fn(&str) -> bool) -> Result<Vec<CellStyle>, String> {
    let mut fmts: HashMap<u32, String> = HashMap::new();
    let mut fonts: Vec<Font> = Vec::new();
    let mut fills: Vec<Option<u32>> = Vec::new();
    let mut borders: Vec<(u8, [Pen; 4])> = Vec::new();
    let mut xfs: Vec<CellStyle> = Vec::new();
    let mut r = Reader::new(text);
    let mut section = "";
    let mut font: Option<Font> = None;
    let mut fill: Option<(bool, Option<u32>)> = None;
    let mut border: Option<(u8, [Pen; 4])> = None;
    let mut side: Option<usize> = None;
    let mut xf: Option<CellStyle> = None;
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("numFmt", a, _) => {
                if let (Some(id), Some(code)) = (attr(&a, "numFmtId").and_then(|v| v.parse().ok()), attr(&a, "formatCode")) {
                    fmts.insert(id, code.to_string());
                }
            }
            Event::Start(s @ ("fonts" | "fills" | "borders" | "cellXfs" | "cellStyleXfs" | "dxfs"), _, empty) => section = if empty { "" } else { s },
            Event::End("fonts" | "fills" | "borders" | "cellXfs" | "cellStyleXfs" | "dxfs") => section = "",
            // fonts
            Event::Start("font", _, empty) if section == "fonts" => {
                if empty {
                    fonts.push(Font::default());
                } else {
                    font = Some(Font::default());
                }
            }
            Event::Start(tag, a, _) if section == "fonts" && font.is_some() => {
                let f = font.as_mut().expect("font");
                let on = !matches!(attr(&a, "val"), Some("0" | "false"));
                match tag {
                    "b" => f.bold = on,
                    "i" => f.italic = on,
                    "u" => f.underline = attr(&a, "val") != Some("none"),
                    "sz" => f.tenths = attr(&a, "val").and_then(|v| v.parse::<f64>().ok()).map_or(0, |v| (v * 10.0).round().clamp(10.0, 4090.0) as u16),
                    "name" => f.name = attr(&a, "val").unwrap_or_default().to_string(),
                    "color" => f.color = color_of(&a),
                    _ => {}
                }
            }
            Event::End("font") if section == "fonts" => fonts.push(font.take().unwrap_or_default()),
            // fills
            Event::Start("fill", _, empty) if section == "fills" => {
                if empty {
                    fills.push(None);
                } else {
                    fill = Some((false, None));
                }
            }
            Event::Start("patternFill", a, _) if section == "fills" => {
                if let Some(f) = fill.as_mut() {
                    f.0 = attr(&a, "patternType") == Some("solid");
                }
            }
            Event::Start("fgColor", a, _) if section == "fills" => {
                if let Some(f) = fill.as_mut() {
                    f.1 = color_of(&a);
                }
            }
            Event::End("fill") if section == "fills" => fills.push(fill.take().and_then(|(solid, c)| if solid { c } else { None })),
            // borders
            Event::Start("border", _, empty) if section == "borders" => {
                if empty {
                    borders.push((0, [Pen::default(); 4]));
                } else {
                    border = Some((0, [Pen::default(); 4]));
                }
            }
            Event::Start(s @ ("left" | "right" | "top" | "bottom" | "start" | "end"), a, _) if section == "borders" => {
                let i = match s {
                    "left" | "start" => 0,
                    "right" | "end" => 1,
                    "top" => 2,
                    _ => 3,
                };
                let p = border_pattern(attr(&a, "style").unwrap_or(""));
                if let (Some(b), true) = (border.as_mut(), p > 0) {
                    b.0 |= [BORDER_LEFT, BORDER_RIGHT, BORDER_TOP, BORDER_BOTTOM][i];
                    b.1[i].pattern = p;
                    side = Some(i);
                } else {
                    side = None;
                }
            }
            Event::Start("color", a, _) if section == "borders" => {
                if let (Some(b), Some(i)) = (border.as_mut(), side) {
                    b.1[i].rgb = color_of(&a);
                }
            }
            Event::End("left" | "right" | "top" | "bottom" | "start" | "end") if section == "borders" => side = None,
            Event::End("border") if section == "borders" => borders.push(border.take().unwrap_or((0, [Pen::default(); 4]))),
            // cell formats
            Event::Start("xf", a, empty) if section == "cellXfs" => {
                let num = |k: &str| attr(&a, k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                let mut st = CellStyle::default();
                let id = num("numFmtId") as u32;
                let code = fmts.get(&id).map(String::as_str).or_else(|| builtin_format(id));
                if let Some(code) = code.filter(|c| keep_format(c) && !c.eq_ignore_ascii_case("general")) {
                    st.num_format = code.to_string();
                }
                if let (Some(f), Some(f0)) = (fonts.get(num("fontId")), fonts.first()) {
                    st.bold = f.bold;
                    st.italic = f.italic;
                    st.underline = f.underline;
                    st.font_color = f.color.filter(|c| *c != 0);
                    if num("fontId") != 0 {
                        if f.name != f0.name {
                            st.font_name = f.name.clone();
                        }
                        if f.tenths != f0.tenths {
                            st.font_tenths = f.tenths;
                        }
                    }
                }
                st.fill_color = fills.get(num("fillId")).copied().flatten();
                if let Some((bits, pens)) = borders.get(num("borderId")) {
                    st.borders = *bits;
                    st.pens = *pens;
                }
                if empty {
                    xfs.push(st);
                } else {
                    xf = Some(st);
                }
            }
            Event::Start("alignment", a, _) if section == "cellXfs" => {
                if let Some(st) = xf.as_mut() {
                    st.align = match attr(&a, "horizontal") {
                        Some("left") => HAlign::Left,
                        Some("center" | "centerContinuous") => HAlign::Center,
                        Some("right") => HAlign::Right,
                        _ => HAlign::General,
                    };
                    st.wrap = matches!(attr(&a, "wrapText"), Some("1" | "true"));
                    st.indent = attr(&a, "indent").and_then(|v| v.parse::<u8>().ok()).unwrap_or(0).min(250);
                }
            }
            Event::Start("protection", a, _) if section == "cellXfs" => {
                if let Some(st) = xf.as_mut() {
                    st.unlocked = matches!(attr(&a, "locked"), Some("0" | "false"));
                    st.hide_formula = matches!(attr(&a, "hidden"), Some("1" | "true"));
                }
            }
            Event::End("xf") if section == "cellXfs" => {
                if let Some(st) = xf.take() {
                    xfs.push(st);
                }
            }
            _ => {}
        }
    }
    Ok(xfs)
}

/// The differential formats (`dxfs`) conditional formats refer to by index.
pub(crate) fn parse_dxfs(text: &str) -> Result<Vec<CellStyle>, String> {
    let mut out = Vec::new();
    let mut r = Reader::new(text);
    let (mut in_dxfs, mut in_font, mut in_fill) = (false, false, false);
    let mut cur: Option<CellStyle> = None;
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("dxfs", _, empty) => in_dxfs = !empty,
            Event::End("dxfs") => in_dxfs = false,
            Event::Start("dxf", _, empty) if in_dxfs => {
                if empty {
                    out.push(CellStyle::default());
                } else {
                    cur = Some(CellStyle::default());
                }
            }
            Event::End("dxf") if in_dxfs => out.push(cur.take().unwrap_or_default()),
            Event::Start("font", _, empty) if cur.is_some() => in_font = !empty,
            Event::End("font") => in_font = false,
            Event::Start("fill", _, empty) if cur.is_some() => in_fill = !empty,
            Event::End("fill") => in_fill = false,
            Event::Start(tag, a, _) if cur.is_some() && (in_font || in_fill) => {
                let st = cur.as_mut().expect("dxf");
                let on = !matches!(attr(&a, "val"), Some("0" | "false"));
                match (in_font, tag) {
                    (true, "b") => st.bold = on,
                    (true, "i") => st.italic = on,
                    (true, "u") => st.underline = attr(&a, "val") != Some("none"),
                    (true, "color") => st.font_color = color_of(&a),
                    (false, "bgColor") => st.fill_color = color_of(&a).or(st.fill_color),
                    (false, "fgColor") if st.fill_color.is_none() => st.fill_color = color_of(&a),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Relationship id -> (target as written, external)
pub(crate) fn sheet_rels(text: &str) -> Result<HashMap<String, (String, bool)>, String> {
    let mut out = HashMap::new();
    let mut r = Reader::new(text);
    while let Some(ev) = r.next() {
        if let Event::Start("Relationship", a, _) = ev? {
            if let (Some(id), Some(t)) = (attr(&a, "Id"), attr(&a, "Target")) {
                out.insert(id.to_string(), (t.to_string(), attr(&a, "TargetMode") == Some("External")));
            }
        }
    }
    Ok(out)
}

/// Notes of a legacy comments part: cell -> text.
pub(crate) fn parse_comments(text: &str) -> Result<Vec<(CellCoord, String)>, String> {
    let mut out = Vec::new();
    let mut r = Reader::new(text);
    let mut cur: Option<(CellCoord, String)> = None;
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("comment", a, _) => cur = attr(&a, "ref").and_then(CellCoord::from_a1).map(|c| (c, String::new())),
            Event::Start("t", _, false) => {
                let t = r.text_until_end("t")?;
                if let Some(c) = cur.as_mut() {
                    c.1.push_str(&crate::xml::ooxml_unescape(&t));
                }
            }
            Event::End("comment") => {
                if let Some((at, t)) = cur.take() {
                    if !t.trim().is_empty() {
                        out.push((at, t.chars().take(32 * 1024).collect()));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// First block of an `sqref` / `ref` attribute (`A1:B5 D1` -> A1:B5).
pub(crate) fn area_ref(s: &str) -> Option<Area> {
    let first = s.split_whitespace().next()?;
    let (a, b) = first.split_once(':').unwrap_or((first, first));
    Some(Area::new(CellCoord::from_a1(a)?, CellCoord::from_a1(b)?))
}

/// `<dataValidation type=... sqref=...><formula1>..</formula1>` -> a validation rule
pub(crate) fn validation_from(kind: &str, op: Option<&str>, sqref: &str, f1: &str, f2: &str) -> Option<Validation> {
    let area = area_ref(sqref)?;
    match kind {
        "list" => {
            let list = f1.trim().strip_prefix('"')?.strip_suffix('"')?;
            Validation::parse(list, area).filter(|v| v.kind == ValidationKind::List)
        }
        "whole" | "decimal" if op.unwrap_or("between") == "between" => {
            let (lo, hi) = (f1.trim().parse::<f64>().ok()?, f2.trim().parse::<f64>().ok()?);
            let spec = format!("{}{lo}~{hi}", if kind == "whole" { "정수 " } else { "" });
            Validation::parse(&spec, area)
        }
        _ => None,
    }
}

// ---- export ------------------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq, Hash)]
struct FontKey {
    bold: bool,
    italic: bool,
    underline: bool,
    color: Option<u32>,
    name: String,
    tenths: u16,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct XfKey {
    fmt: usize,
    font: usize,
    fill: usize,
    border: usize,
    align: HAlign,
    wrap: bool,
    indent: u8,
    unlocked: bool,
    hide_formula: bool,
}

/// The `styles.xml` of an export, built up as cells ask for formats.
pub(crate) struct StyleSheet {
    fmts: Vec<String>,
    fonts: Vec<FontKey>,
    fills: Vec<u32>,
    borders: Vec<(u8, [Pen; 4])>,
    xfs: Vec<XfKey>,
    index: HashMap<XfKey, usize>,
    dxfs: Vec<CellStyle>,
}

impl StyleSheet {
    pub(crate) fn new() -> StyleSheet {
        let base = XfKey { fmt: 0, font: 0, fill: 0, border: 0, align: HAlign::General, wrap: false, indent: 0, unlocked: false, hide_formula: false };
        StyleSheet {
            fmts: Vec::new(),
            fonts: vec![FontKey { bold: false, italic: false, underline: false, color: None, name: "Calibri".into(), tenths: 110 }],
            fills: Vec::new(),
            borders: Vec::new(),
            xfs: vec![base.clone()],
            index: HashMap::from([(base, 0)]),
            dxfs: Vec::new(),
        }
    }

    fn intern<T: PartialEq + Clone>(list: &mut Vec<T>, v: &T) -> usize {
        match list.iter().position(|x| x == v) {
            Some(i) => i,
            None => {
                list.push(v.clone());
                list.len() - 1
            }
        }
    }

    /// Index of the `cellXfs` entry for a style and a value format (`yyyy-mm-dd`, a unit
    /// suffix); 0 = the default format.
    pub(crate) fn xf(&mut self, st: Option<&CellStyle>, value_fmt: Option<&str>) -> usize {
        let def = CellStyle::default();
        let st = st.unwrap_or(&def);
        let code = if !st.num_format.is_empty() { Some(st.num_format.as_str()) } else { value_fmt };
        let fmt = code.map_or(0, |c| 164 + Self::intern(&mut self.fmts, &c.to_string()));
        let font = FontKey {
            bold: st.bold,
            italic: st.italic,
            underline: st.underline,
            color: st.font_color,
            name: if st.font_name.is_empty() { "Calibri".into() } else { st.font_name.clone() },
            tenths: if st.font_tenths == 0 { 110 } else { st.font_tenths },
        };
        let key = XfKey {
            fmt,
            font: Self::intern(&mut self.fonts, &font),
            fill: st.fill_color.map_or(0, |c| 2 + Self::intern(&mut self.fills, &c)),
            border: if st.borders == 0 { 0 } else { 1 + Self::intern(&mut self.borders, &(st.borders, st.pens)) },
            align: st.align,
            wrap: st.wrap,
            indent: st.indent,
            unlocked: st.unlocked,
            hide_formula: st.hide_formula,
        };
        if let Some(&i) = self.index.get(&key) {
            return i;
        }
        self.xfs.push(key.clone());
        self.index.insert(key, self.xfs.len() - 1);
        self.xfs.len() - 1
    }

    /// Index of the differential format (`dxfs`) a conditional format applies on a match.
    pub(crate) fn dxf(&mut self, st: &CellStyle) -> usize {
        let key =
            CellStyle { bold: st.bold, italic: st.italic, underline: st.underline, font_color: st.font_color, fill_color: st.fill_color, ..Default::default() };
        Self::intern(&mut self.dxfs, &key)
    }

    pub(crate) fn xml(&self) -> String {
        let rgb = |c: u32| format!("FF{c:06X}");
        let mut x = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        );
        if !self.fmts.is_empty() {
            x.push_str(&format!(r#"<numFmts count="{}">"#, self.fmts.len()));
            for (i, f) in self.fmts.iter().enumerate() {
                x.push_str(&format!(r#"<numFmt numFmtId="{}" formatCode="{}"/>"#, 164 + i, escape(f, true)));
            }
            x.push_str("</numFmts>");
        }
        x.push_str(&format!(r#"<fonts count="{}">"#, self.fonts.len()));
        for f in &self.fonts {
            x.push_str("<font>");
            if f.bold {
                x.push_str("<b/>");
            }
            if f.italic {
                x.push_str("<i/>");
            }
            if f.underline {
                x.push_str("<u/>");
            }
            x.push_str(&format!(r#"<sz val="{}"/>"#, f.tenths as f64 / 10.0));
            if let Some(c) = f.color {
                x.push_str(&format!(r#"<color rgb="{}"/>"#, rgb(c)));
            }
            x.push_str(&format!(r#"<name val="{}"/><family val="2"/></font>"#, escape(&f.name, true)));
        }
        x.push_str("</fonts>");
        x.push_str(&format!(
            r#"<fills count="{}"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>"#,
            self.fills.len() + 2
        ));
        for c in &self.fills {
            x.push_str(&format!(r#"<fill><patternFill patternType="solid"><fgColor rgb="{}"/><bgColor indexed="64"/></patternFill></fill>"#, rgb(*c)));
        }
        x.push_str("</fills>");
        x.push_str(&format!(r#"<borders count="{}"><border><left/><right/><top/><bottom/><diagonal/></border>"#, self.borders.len() + 1));
        for (bits, pens) in &self.borders {
            x.push_str("<border>");
            for (i, (tag, bit)) in [("left", BORDER_LEFT), ("right", BORDER_RIGHT), ("top", BORDER_TOP), ("bottom", BORDER_BOTTOM)].iter().enumerate() {
                if bits & bit != 0 {
                    let color = pens[i].rgb.map_or(r#"<color auto="1"/>"#.to_string(), |c| format!(r#"<color rgb="{}"/>"#, rgb(c)));
                    x.push_str(&format!(r#"<{tag} style="{}">{color}</{tag}>"#, border_name(pens[i].pattern)));
                } else {
                    x.push_str(&format!("<{tag}/>"));
                }
            }
            x.push_str("<diagonal/></border>");
        }
        x.push_str("</borders>");
        x.push_str(r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#);
        x.push_str(&format!(r#"<cellXfs count="{}">"#, self.xfs.len()));
        for k in &self.xfs {
            let mut a = format!(r#"<xf numFmtId="{}" fontId="{}" fillId="{}" borderId="{}" xfId="0""#, k.fmt, k.font, k.fill, k.border);
            for (on, name) in [(k.fmt != 0, "applyNumberFormat"), (k.font != 0, "applyFont"), (k.fill != 0, "applyFill"), (k.border != 0, "applyBorder")] {
                if on {
                    a.push_str(&format!(r#" {name}="1""#));
                }
            }
            let mut inside = String::new();
            if k.align != HAlign::General || k.wrap || k.indent != 0 {
                let h = match k.align {
                    HAlign::Left => r#" horizontal="left""#,
                    HAlign::Center => r#" horizontal="center""#,
                    HAlign::Right => r#" horizontal="right""#,
                    // an indent counts from a side
                    HAlign::General if k.indent != 0 => r#" horizontal="left""#,
                    HAlign::General => "",
                };
                let w = if k.wrap { r#" wrapText="1""# } else { "" };
                a.push_str(r#" applyAlignment="1""#);
                let i = if k.indent != 0 { format!(r#" indent="{}""#, k.indent) } else { String::new() };
                inside.push_str(&format!("<alignment{h}{w}{i}/>"));
            }
            if k.unlocked || k.hide_formula {
                let l = if k.unlocked { r#" locked="0""# } else { "" };
                let h = if k.hide_formula { r#" hidden="1""# } else { "" };
                a.push_str(r#" applyProtection="1""#);
                inside.push_str(&format!("<protection{l}{h}/>"));
            }
            x.push_str(&a);
            x.push_str(&if inside.is_empty() { "/>".to_string() } else { format!(">{inside}</xf>") });
        }
        x.push_str(r#"</cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>"#);
        if !self.dxfs.is_empty() {
            x.push_str(&format!(r#"<dxfs count="{}">"#, self.dxfs.len()));
            for d in &self.dxfs {
                x.push_str("<dxf>");
                if d.bold || d.italic || d.underline || d.font_color.is_some() {
                    x.push_str("<font>");
                    for (on, tag) in [(d.bold, "<b/>"), (d.italic, "<i/>"), (d.underline, "<u/>")] {
                        if on {
                            x.push_str(tag);
                        }
                    }
                    if let Some(c) = d.font_color {
                        x.push_str(&format!(r#"<color rgb="{}"/>"#, rgb(c)));
                    }
                    x.push_str("</font>");
                }
                if let Some(c) = d.fill_color {
                    x.push_str(&format!(r#"<fill><patternFill patternType="solid"><bgColor rgb="{}"/></patternFill></fill>"#, rgb(c)));
                }
                x.push_str("</dxf>");
            }
            x.push_str("</dxfs>");
        }
        x.push_str("</styleSheet>");
        x
    }
}

/// `<dataValidations>` of a sheet ("" when it has none).
pub(crate) fn validations_xml(list: &[Validation]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let mut x = format!(r#"<dataValidations count="{}">"#, list.len());
    for v in list {
        let sq = v.area.label();
        match v.kind {
            ValidationKind::List => {
                let items = v.items.join(",");
                x.push_str(&format!(
                    r#"<dataValidation type="list" allowBlank="1" showErrorMessage="1" sqref="{sq}"><formula1>"{}"</formula1></dataValidation>"#,
                    escape(&items, false)
                ));
            }
            ValidationKind::Whole | ValidationKind::Decimal => {
                let t = if v.kind == ValidationKind::Whole { "whole" } else { "decimal" };
                x.push_str(&format!(
                    r#"<dataValidation type="{t}" allowBlank="1" showErrorMessage="1" sqref="{sq}"><formula1>{}</formula1><formula2>{}</formula2></dataValidation>"#,
                    v.min, v.max
                ));
            }
        }
    }
    x.push_str("</dataValidations>");
    x
}

/// `<autoFilter ref=...>` for a sheet's filter range.
pub(crate) fn filter_xml(f: &AutoFilter, last_row: u64) -> String {
    let a = Area { r0: f.header_row, c0: f.c0, r1: last_row.max(f.header_row), c1: f.c1 };
    format!(r#"<autoFilter ref="{}"/>"#, a.label())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_round_trip() {
        let mut ss = StyleSheet::new();
        let a = CellStyle {
            bold: true,
            italic: true,
            font_color: Some(0xC00000),
            fill_color: Some(0xFFF2CC),
            num_format: "#,##0.00".into(),
            align: HAlign::Right,
            wrap: true,
            indent: 2,
            font_name: "Malgun Gothic".into(),
            font_tenths: 140,
            borders: BORDER_TOP | BORDER_BOTTOM,
            pens: [Pen::default(), Pen::default(), Pen { pattern: 2, rgb: Some(0x112233) }, Pen { pattern: 6, rgb: None }],
            ..Default::default()
        };
        assert_eq!(ss.xf(None, None), 0);
        let i = ss.xf(Some(&a), None);
        assert_eq!(ss.xf(Some(&a), None), i);
        let d = ss.xf(None, Some("yyyy-mm-dd"));
        let xml = ss.xml();
        let back = parse_styles(&xml, &|c| !c.contains('y')).unwrap();
        let mut want = a.clone();
        want.pens[0] = Pen::default();
        want.pens[1] = Pen::default();
        assert_eq!(back[i], want);
        assert!(back[d].num_format.is_empty(), "dates are left to the value");
        assert!(back[0].is_default());
    }

    #[test]
    fn theme_colours_and_validation() {
        assert_eq!(color_of(&[("theme", "4".into())]), Some(0x4472C4));
        assert_eq!(color_of(&[("rgb", "FF00B050".into())]), Some(0x00B050));
        assert_eq!(color_of(&[("theme", "1".into()), ("tint", "0.5".into())]), Some(0x808080));
        let v = validation_from("list", None, "B2:B9", "\"Seoul,Busan\"", "").unwrap();
        assert_eq!(v.items, vec!["Seoul", "Busan"]);
        let w = validation_from("whole", Some("between"), "C1", "1", "10").unwrap();
        assert!(w.check("11").is_err());
        assert!(validations_xml(&[v, w]).contains(r#"type="whole""#));
    }
}
