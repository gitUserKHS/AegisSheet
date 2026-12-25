//! Cell formatting in .xlsx files: `styles.xml` (fonts, fills, borders, number formats,
//! alignment) to and from `CellStyle`, plus the worksheet-level presentation parts (merged
//! cells, row heights, hidden rows and columns, hyperlinks, notes, data validation, AutoFilter).

use crate::xml::{attr, escape, escape_attr, escape_text, from_file_text, Event, Reader};
use aegis_core::json::Json;
use aegis_core::keep::{Node, Run};
use aegis_core::present::{
    Area, CellStyle, HAlign, Pen, StyleMore, Validation, ValidationKind, ALIGN_ACROSS, ALIGN_DOWN, BORDER_BOTTOM, BORDER_LEFT, BORDER_RIGHT, BORDER_TOP,
    PATTERNS, UNDERLINES, VALIDATION_NOTES,
};
use aegis_core::CellCoord;
use std::collections::HashMap;

/// The four sides of a border, and its diagonals.
type BorderKey = ((u8, [Pen; 4]), (u8, Pen));

// ---- colours -----------------------------------------------------------------------------------

/// Office default theme: lt1, dk1, lt2, dk2, accent1..6, hlink, folHlink (SpreadsheetML index order).
const THEME: [u32; 12] = [0xFFFFFF, 0x000000, 0xE7E6E6, 0x44546A, 0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000, 0x5B9BD5, 0x70AD47, 0x0563C1, 0x954F72];

thread_local! {
    /// The colours of the theme of the file being read.
    static COLOURS: std::cell::Cell<[u32; 12]> = const { std::cell::Cell::new(THEME) };
}

/// Takes the colours of `theme1.xml`; without one, those of Office.
pub(crate) fn use_theme(text: Option<&str>) -> Result<(), String> {
    const ORDER: [&str; 12] = ["lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
    let mut colours = THEME;
    let mut slot = None;
    let mut r = Reader::new(text.unwrap_or(""));
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("srgbClr" | "sysClr", a, _) => {
                let hex = attr(&a, "lastClr").or(attr(&a, "val")).and_then(|v| u32::from_str_radix(v, 16).ok());
                if let (Some(i), Some(c)) = (slot.take(), hex) {
                    colours[i] = c & 0xFF_FFFF;
                }
            }
            Event::Start(n, ..) => slot = ORDER.iter().position(|o| *o == n).or(slot),
            Event::End("clrScheme") => break,
            _ => {}
        }
    }
    COLOURS.set(colours);
    Ok(())
}

/// What a cell without a format of its own looks like.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Defaults {
    pub font: String,
    pub tenths: u16,
    pub charset: String,
    pub family: String,
    /// as in `StyleMore`; 0 or 3 = at the bottom
    pub valign: u8,
}

impl Default for Defaults {
    fn default() -> Defaults {
        Defaults { font: "Calibri".into(), tenths: 110, charset: String::new(), family: "2".into(), valign: 0 }
    }
}

impl Defaults {
    pub(crate) fn to_json(&self) -> Json {
        let mut o = Json::obj();
        o.set("font", Json::str(&self.font));
        o.set("tenths", Json::Int(i64::from(self.tenths)));
        o.set("charset", Json::str(&self.charset));
        o.set("family", Json::str(&self.family));
        o.set("valign", Json::Int(i64::from(self.valign)));
        o
    }

    pub(crate) fn from_json(o: &Json) -> Option<Defaults> {
        let num = |k: &str| o.get(k).and_then(Json::as_i64);
        let digits = |k: &str| o.str_of(k).filter(|v| v.len() < 4 && v.bytes().all(|b| b.is_ascii_digit())).unwrap_or("").to_string();
        Some(Defaults {
            font: o.str_of("font").filter(|f| !f.is_empty())?.to_string(),
            tenths: num("tenths")?.clamp(10, 4090) as u16,
            charset: digits("charset"),
            family: digits("family"),
            valign: num("valign").unwrap_or(0).clamp(0, 5) as u8,
        })
    }
}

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
        return COLOURS.get().get(i).map(|c| tint(*c, t));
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

/// The formats a file names by number only, as Excel has them in Korea. Those of 14 and 22 are the
/// dates this app writes without a format.
const BUILTIN: &[(u32, &str)] = &[
    (1, "0"),
    (2, "0.00"),
    (3, "#,##0"),
    (4, "#,##0.00"),
    (5, "₩#,##0;-₩#,##0"),
    (6, "₩#,##0;[Red]-₩#,##0"),
    (7, "₩#,##0.00;-₩#,##0.00"),
    (8, "₩#,##0.00;[Red]-₩#,##0.00"),
    (9, "0%"),
    (10, "0.00%"),
    (11, "0.00E+00"),
    (12, "# ?/?"),
    (13, "# ??/??"),
    (15, "dd-mmm-yy"),
    (16, "dd-mmm"),
    (17, "mmm-yy"),
    (18, "h:mm AM/PM"),
    (19, "h:mm:ss AM/PM"),
    (20, "h:mm"),
    (21, "h:mm:ss"),
    (23, "$#,##0_);($#,##0)"),
    (24, "$#,##0_);[Red]($#,##0)"),
    (25, "$#,##0.00_);($#,##0.00)"),
    (26, "$#,##0.00_);[Red]($#,##0.00)"),
    (31, "yyyy\"년\" mm\"월\" dd\"일\""),
    (32, "h\"시\" mm\"분\""),
    (33, "h\"시\" mm\"분\" ss\"초\""),
    (34, "yyyy/mm/dd"),
    (37, "#,##0;-#,##0"),
    (38, "#,##0;[Red]-#,##0"),
    (39, "#,##0.00;-#,##0.00"),
    (40, "#,##0.00;[Red]-#,##0.00"),
    (41, "_-* #,##0_-;-* #,##0_-;_-* \"-\"_-;_-@_-"),
    (42, "_-₩* #,##0_-;-₩* #,##0_-;_-₩* \"-\"_-;_-@_-"),
    (43, "_-* #,##0.00_-;-* #,##0.00_-;_-* \"-\"??_-;_-@_-"),
    (44, "_-₩* #,##0.00_-;-₩* #,##0.00_-;_-₩* \"-\"??_-;_-@_-"),
    (45, "mm:ss"),
    (46, "[h]:mm:ss"),
    (47, "mm:ss.0"),
    (48, "##0.0E+0"),
    (49, "@"),
];

fn builtin_format(id: u32) -> Option<&'static str> {
    BUILTIN.iter().find(|b| b.0 == id).map(|b| b.1)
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
    strike: bool,
    script: u8,
    under: u8,
    charset: String,
    family: String,
}

/// Position of a word in one of the lists `StyleMore` counts in.
fn place(list: &[&str], word: Option<&str>) -> u8 {
    word.and_then(|w| list.iter().position(|x| *x == w)).unwrap_or(0) as u8
}

impl Font {
    /// Reads a child of `<font>` or `<rPr>`.
    fn read(&mut self, tag: &str, a: &[(&str, String)]) {
        let val = attr(a, "val");
        let on = !matches!(val, Some("0" | "false"));
        match tag {
            "b" => self.bold = on,
            "i" => self.italic = on,
            "strike" => self.strike = on,
            "u" => (self.underline, self.under) = (val != Some("none"), place(&UNDERLINES, val)),
            "vertAlign" => self.script = place(&["baseline", "superscript", "subscript"], val),
            "sz" => self.tenths = val.and_then(|v| v.parse::<f64>().ok()).map_or(0, |v| (v * 10.0).round().clamp(10.0, 4090.0) as u16),
            "name" | "rFont" => self.name = val.unwrap_or_default().to_string(),
            "charset" => self.charset = val.unwrap_or_default().to_string(),
            "family" => self.family = val.unwrap_or_default().to_string(),
            "color" => self.color = color_of(a),
            _ => {}
        }
    }

    fn more(&self) -> StyleMore {
        StyleMore { strike: self.strike, script: self.script, under: self.under, ..Default::default() }
    }
}

/// The texts of `<si>` in several formats: reads one `<r>` whose start tag was just read.
pub(crate) fn read_run(r: &mut Reader) -> Result<(Run, String), String> {
    let (mut font, mut text) = (None, String::new());
    loop {
        match r.next().ok_or("unterminated <r>")?? {
            Event::Start("rPr", _, empty) => font = (!empty).then(Font::default),
            Event::Start("t", _, false) => text.push_str(&from_file_text(&r.text_until_end("t")?)),
            Event::Start(tag, a, _) => {
                if let Some(f) = font.as_mut() {
                    f.read(tag, &a);
                }
            }
            Event::End("r") => break,
            _ => {}
        }
    }
    let style = font.map(|f| CellStyle {
        bold: f.bold,
        italic: f.italic,
        underline: f.underline,
        font_color: f.color,
        font_name: f.name.clone(),
        font_tenths: f.tenths,
        more: f.more().boxed(),
        ..Default::default()
    });
    Ok((Run { len: text.chars().count(), style }, text))
}

/// `<si>` content of a text in several formats.
pub(crate) fn runs_xml(runs: &[Run], text: &str) -> String {
    let mut x = String::new();
    let mut rest = text.chars();
    for run in runs {
        x.push_str("<r>");
        if let Some(st) = &run.style {
            let font = FontKey::of(st, &Defaults::default());
            x.push_str(&format!("<rPr>{}</rPr>", font.xml("rFont", st.font_name.is_empty(), st.font_tenths == 0)));
        }
        x.push_str(&format!(r#"<t xml:space="preserve">{}</t></r>"#, escape_text(&rest.by_ref().take(run.len).collect::<String>())));
    }
    x
}

/// Formatting of every `cellXfs` entry of a styles part. `keep_format` decides whether a custom
/// number format becomes the cell's pattern (dates and unit formats are handled by the values).
pub(crate) fn parse_styles(text: &str, keep_format: &dyn Fn(&str) -> bool) -> Result<(Vec<CellStyle>, Defaults), String> {
    let mut fmts: HashMap<u32, String> = HashMap::new();
    let mut fonts: Vec<Font> = Vec::new();
    // (pattern, front, back)
    let mut fills: Vec<(u8, Option<u32>, Option<u32>)> = Vec::new();
    // sides, and the diagonal lines
    let mut borders: Vec<BorderKey> = Vec::new();
    let mut diagonal = (0, Pen::default());
    let mut xfs: Vec<CellStyle> = Vec::new();
    let mut r = Reader::new(text);
    let mut section = "";
    let mut font: Option<Font> = None;
    let mut fill: Option<(u8, Option<u32>, Option<u32>)> = None;
    let mut border: Option<(u8, [Pen; 4])> = None;
    let mut side: Option<usize> = None;
    let mut xf: Option<CellStyle> = None;
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("numFmt", a, _) => {
                if let (Some(id), Some(code)) = (attr(&a, "numFmtId").and_then(|v| v.parse().ok()), attr(&a, "formatCode")) {
                    fmts.insert(id, from_file_text(code));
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
                font.as_mut().expect("font").read(tag, &a);
            }
            Event::End("font") if section == "fonts" => fonts.push(font.take().unwrap_or_default()),
            // fills
            Event::Start("fill", _, empty) if section == "fills" => {
                if empty {
                    fills.push((0, None, None));
                } else {
                    fill = Some((0, None, None));
                }
            }
            Event::Start("patternFill", a, _) if section == "fills" => {
                if let Some(f) = fill.as_mut() {
                    f.0 = if attr(&a, "patternType") == Some("solid") { SOLID } else { place(&PATTERNS, attr(&a, "patternType")) };
                }
            }
            Event::Start("fgColor", a, _) if section == "fills" => {
                if let Some(f) = fill.as_mut() {
                    f.1 = color_of(&a);
                }
            }
            Event::Start("bgColor", a, _) if section == "fills" => {
                if let Some(f) = fill.as_mut() {
                    f.2 = color_of(&a);
                }
            }
            Event::End("fill") if section == "fills" => fills.push(fill.take().unwrap_or_default()),
            // borders
            Event::Start("border", a, empty) if section == "borders" => {
                let on = |k: &str| matches!(attr(&a, k), Some("1" | "true"));
                diagonal = (u8::from(on("diagonalUp")) + 2 * u8::from(on("diagonalDown")), Pen::default());
                if empty {
                    borders.push(((0, [Pen::default(); 4]), (0, Pen::default())));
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
            Event::Start("diagonal", a, _) if section == "borders" => {
                match border_pattern(attr(&a, "style").unwrap_or("")) {
                    0 => diagonal.0 = 0,
                    p => diagonal.1.pattern = p,
                }
                side = Some(4);
            }
            Event::Start("color", a, _) if section == "borders" && side == Some(4) => diagonal.1.rgb = color_of(&a),
            Event::Start("color", a, _) if section == "borders" => {
                if let (Some(b), Some(i)) = (border.as_mut(), side) {
                    b.1[i].rgb = color_of(&a);
                }
            }
            Event::End("left" | "right" | "top" | "bottom" | "start" | "end" | "diagonal") if section == "borders" => side = None,
            Event::End("border") if section == "borders" => {
                let lines = if diagonal.0 == 0 { (0, Pen::default()) } else { diagonal };
                borders.push((border.take().unwrap_or((0, [Pen::default(); 4])), lines));
            }
            // cell formats
            Event::Start("xf", a, empty) if section == "cellXfs" => {
                let num = |k: &str| attr(&a, k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                let mut st = CellStyle::default();
                let mut more = StyleMore::default();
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
                    more = f.more();
                    if num("fontId") != 0 {
                        if f.name != f0.name {
                            st.font_name = f.name.clone();
                        }
                        if f.tenths != f0.tenths {
                            st.font_tenths = f.tenths;
                        }
                    }
                }
                match fills.get(num("fillId")) {
                    Some((SOLID, front, _)) => st.fill_color = *front,
                    Some((p, front, back)) if *p > 0 => (more.pattern, more.pattern_front, more.pattern_back) = (*p, *front, *back),
                    _ => {}
                }
                if let Some(((bits, pens), lines)) = borders.get(num("borderId")) {
                    st.borders = *bits;
                    st.pens = *pens;
                    (more.diagonal, more.diagonal_pen) = *lines;
                }
                st.more = more.boxed();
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
                    let mut more = st.more();
                    more.across = place(&ALIGN_ACROSS, attr(&a, "horizontal"));
                    more.valign = place(&ALIGN_DOWN, attr(&a, "vertical"));
                    more.turn = attr(&a, "textRotation").and_then(|v| v.parse().ok()).unwrap_or(0);
                    more.shrink = matches!(attr(&a, "shrinkToFit"), Some("1" | "true"));
                    st.more = more.boxed();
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
    let first = fonts.first().cloned().unwrap_or_default();
    let usual = Defaults::default();
    let defaults = Defaults {
        font: if first.name.is_empty() { usual.font } else { first.name },
        tenths: if first.tenths == 0 { usual.tenths } else { first.tenths },
        charset: first.charset,
        family: first.family,
        valign: xfs.first().map_or(0, |x| x.more().valign),
    };
    // from here on only a place that differs from the usual one is said
    for x in &mut xfs {
        let mut more = x.more();
        let bottom = |v: u8| if v == 0 { 3 } else { v };
        more.valign = if bottom(more.valign) == bottom(defaults.valign) { 0 } else { bottom(more.valign) };
        x.more = more.boxed();
    }
    Ok((xfs, defaults))
}

/// Position in `fills` of a plain colour, which is no pattern of `PATTERNS`.
const SOLID: u8 = 255;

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
                    (true, "strike") => st.more = StyleMore { strike: on, ..st.more() }.boxed(),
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
                    c.1.push_str(&from_file_text(&t));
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

/// The blocks of an `sqref`.
pub(crate) fn areas_of(s: &str) -> Vec<Area> {
    s.split_whitespace().filter_map(area_ref).collect()
}

/// A `dataValidation` as a rule this app checks; None for the others.
pub(crate) fn validation_from(node: &Node, area: Area) -> Option<Validation> {
    let (f1, f2) = (node.text_of("formula1").trim(), node.text_of("formula2").trim());
    let mut v = match node.attr("type")? {
        "list" => {
            let list = f1.strip_prefix('"')?.strip_suffix('"')?.replace("\"\"", "\"");
            Validation::parse(&from_file_text(&list), area).filter(|v| v.kind == ValidationKind::List)
        }
        kind @ ("whole" | "decimal") if node.attr("operator").unwrap_or("between") == "between" => {
            let (lo, hi) = (f1.parse::<f64>().ok()?, f2.parse::<f64>().ok()?);
            let spec = format!("{}{lo}~{hi}", if kind == "whole" { "정수 " } else { "" });
            Validation::parse(&spec, area)
        }
        _ => None,
    }?;
    let usual = |k: &str, t: &str| matches!((k, t), ("allowBlank" | "showErrorMessage" | "showInputMessage", "1"));
    v.notes = node.attrs.iter().filter(|(k, t)| VALIDATION_NOTES.contains(&k.as_str()) && !usual(k, t)).cloned().collect();
    // what is not said is off
    for k in ["allowBlank", "showErrorMessage"] {
        if node.attr(k).is_none() {
            v.notes.push((k.to_string(), "0".to_string()));
        }
    }
    Some(v)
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
    strike: bool,
    script: u8,
    under: u8,
    charset: String,
    family: String,
}

impl FontKey {
    fn of(st: &CellStyle, usual: &Defaults) -> FontKey {
        let more = st.more();
        let own = !st.font_name.is_empty() && st.font_name != usual.font;
        FontKey {
            bold: st.bold,
            italic: st.italic,
            underline: st.underline,
            color: st.font_color,
            name: if own { st.font_name.clone() } else { usual.font.clone() },
            tenths: if st.font_tenths == 0 { usual.tenths } else { st.font_tenths },
            strike: more.strike,
            script: more.script,
            under: more.under,
            charset: if own { String::new() } else { usual.charset.clone() },
            family: if own { "2".into() } else { usual.family.clone() },
        }
    }

    /// The children of `<font>`, or of the `<rPr>` of a part of a text (`name` = `rFont`).
    fn xml(&self, name: &str, unnamed: bool, unsized_: bool) -> String {
        let mut x = String::new();
        for (on, tag) in [(self.bold, "<b/>"), (self.italic, "<i/>"), (self.strike, "<strike/>")] {
            x.push_str(if on { tag } else { "" });
        }
        if self.underline {
            x.push_str(&match self.under {
                0 => "<u/>".to_string(),
                k => format!(r#"<u val="{}"/>"#, UNDERLINES.get(k as usize).unwrap_or(&"single")),
            });
        }
        if self.script > 0 {
            x.push_str(&format!(r#"<vertAlign val="{}"/>"#, if self.script == 1 { "superscript" } else { "subscript" }));
        }
        if !unsized_ {
            x.push_str(&format!(r#"<sz val="{}"/>"#, self.tenths as f64 / 10.0));
        }
        if let Some(c) = self.color {
            x.push_str(&format!(r#"<color rgb="FF{c:06X}"/>"#));
        }
        if !unnamed {
            x.push_str(&format!(r#"<{name} val="{}"/>"#, escape(&self.name, true)));
            for (tag, v) in [("family", &self.family), ("charset", &self.charset)] {
                if !v.is_empty() {
                    x.push_str(&format!(r#"<{tag} val="{v}"/>"#));
                }
            }
        }
        x
    }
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
    /// across, down, turn, shrink
    place: (u8, u8, u8, bool),
}

/// The `styles.xml` of an export, built up as cells ask for formats.
pub(crate) struct StyleSheet {
    fmts: Vec<String>,
    usual: Defaults,
    fonts: Vec<FontKey>,
    fills: Vec<(u8, Option<u32>, Option<u32>)>,
    borders: Vec<BorderKey>,
    xfs: Vec<XfKey>,
    index: HashMap<XfKey, usize>,
    dxfs: Vec<CellStyle>,
}

impl StyleSheet {
    pub(crate) fn new(usual: Defaults) -> StyleSheet {
        let base = XfKey {
            fmt: 0,
            font: 0,
            fill: 0,
            border: 0,
            align: HAlign::General,
            wrap: false,
            indent: 0,
            unlocked: false,
            hide_formula: false,
            place: (0, 0, 0, false),
        };
        StyleSheet {
            fmts: Vec::new(),
            fonts: vec![FontKey::of(&CellStyle::default(), &usual)],
            usual,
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
        let known = code.and_then(|c| BUILTIN.iter().find(|b| b.1 == c)).map(|b| b.0 as usize);
        let fmt = known.unwrap_or_else(|| code.map_or(0, |c| 164 + Self::intern(&mut self.fmts, &c.to_string())));
        let font = FontKey::of(st, &self.usual);
        let more = st.more();
        let fill = match (st.fill_color, more.pattern) {
            (Some(c), _) => Some((SOLID, Some(c), None)),
            (None, 0) => None,
            (None, p) => Some((p, more.pattern_front, more.pattern_back)),
        };
        let key = XfKey {
            fmt,
            font: Self::intern(&mut self.fonts, &font),
            fill: fill.map_or(0, |f| 2 + Self::intern(&mut self.fills, &f)),
            border: if st.borders == 0 && more.diagonal == 0 {
                0
            } else {
                1 + Self::intern(&mut self.borders, &((st.borders, st.pens), (more.diagonal, more.diagonal_pen)))
            },
            align: st.align,
            wrap: st.wrap,
            indent: st.indent,
            unlocked: st.unlocked,
            hide_formula: st.hide_formula,
            place: (more.across, more.valign, more.turn, more.shrink),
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
        let key = CellStyle {
            bold: st.bold,
            italic: st.italic,
            underline: st.underline,
            font_color: st.font_color,
            fill_color: st.fill_color,
            more: StyleMore { strike: st.more().strike, ..Default::default() }.boxed(),
            ..Default::default()
        };
        Self::intern(&mut self.dxfs, &key)
    }

    /// Index of the differential format that stands for a colour (None: no fill) in a filter.
    pub(crate) fn filter_dxf(&mut self, colour: Option<u32>) -> usize {
        let more = StyleMore { pattern: SOLID, pattern_front: colour, ..Default::default() }.boxed();
        Self::intern(&mut self.dxfs, &CellStyle { more, ..Default::default() })
    }

    pub(crate) fn xml(&self) -> String {
        let rgb = |c: u32| format!("FF{c:06X}");
        let mut x = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        );
        if !self.fmts.is_empty() {
            x.push_str(&format!(r#"<numFmts count="{}">"#, self.fmts.len()));
            for (i, f) in self.fmts.iter().enumerate() {
                x.push_str(&format!(r#"<numFmt numFmtId="{}" formatCode="{}"/>"#, 164 + i, escape_attr(f)));
            }
            x.push_str("</numFmts>");
        }
        x.push_str(&format!(r#"<fonts count="{}">"#, self.fonts.len()));
        for f in &self.fonts {
            x.push_str(&format!("<font>{}</font>", f.xml("name", false, false)));
        }
        x.push_str("</fonts>");
        x.push_str(&format!(
            r#"<fills count="{}"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>"#,
            self.fills.len() + 2
        ));
        for (pattern, front, back) in &self.fills {
            let word = if *pattern == SOLID { "solid" } else { PATTERNS.get(*pattern as usize).unwrap_or(&"none") };
            let front = front.map_or(String::new(), |c| format!(r#"<fgColor rgb="{}"/>"#, rgb(c)));
            let back = match back {
                Some(c) => format!(r#"<bgColor rgb="{}"/>"#, rgb(*c)),
                None if *pattern == SOLID => r#"<bgColor indexed="64"/>"#.to_string(),
                None => String::new(),
            };
            x.push_str(&format!(r#"<fill><patternFill patternType="{word}">{front}{back}</patternFill></fill>"#));
        }
        x.push_str("</fills>");
        x.push_str(&format!(r#"<borders count="{}"><border><left/><right/><top/><bottom/><diagonal/></border>"#, self.borders.len() + 1));
        for ((bits, pens), (lines, pen)) in &self.borders {
            let on = |bit: u8, name: &str| if lines & bit != 0 { format!(r#" {name}="1""#) } else { String::new() };
            x.push_str(&format!("<border{}{}>", on(1, "diagonalUp"), on(2, "diagonalDown")));
            for (i, (tag, bit)) in [("left", BORDER_LEFT), ("right", BORDER_RIGHT), ("top", BORDER_TOP), ("bottom", BORDER_BOTTOM)].iter().enumerate() {
                if bits & bit != 0 {
                    let color = pens[i].rgb.map_or(r#"<color auto="1"/>"#.to_string(), |c| format!(r#"<color rgb="{}"/>"#, rgb(c)));
                    x.push_str(&format!(r#"<{tag} style="{}">{color}</{tag}>"#, border_name(pens[i].pattern)));
                } else {
                    x.push_str(&format!("<{tag}/>"));
                }
            }
            if *lines == 0 {
                x.push_str("<diagonal/></border>");
                continue;
            }
            let color = pen.rgb.map_or(r#"<color auto="1"/>"#.to_string(), |c| format!(r#"<color rgb="{}"/>"#, rgb(c)));
            x.push_str(&format!(r#"<diagonal style="{}">{color}</diagonal></border>"#, border_name(pen.pattern)));
        }
        x.push_str("</borders>");
        let down = |v: u8| {
            let v = if v == 0 { self.usual.valign } else { v };
            ALIGN_DOWN.get(v as usize).filter(|w| !matches!(**w, "" | "bottom")).map_or(String::new(), |w| format!(r#" vertical="{w}""#))
        };
        let usual = if down(0).is_empty() { "/>".to_string() } else { format!("><alignment{}/></xf>", down(0)) };
        x.push_str(&format!(r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"{usual}</cellStyleXfs>"#));
        x.push_str(&format!(r#"<cellXfs count="{}">"#, self.xfs.len()));
        for k in &self.xfs {
            let mut a = format!(r#"<xf numFmtId="{}" fontId="{}" fillId="{}" borderId="{}" xfId="0""#, k.fmt, k.font, k.fill, k.border);
            for (on, name) in [(k.fmt != 0, "applyNumberFormat"), (k.font != 0, "applyFont"), (k.fill != 0, "applyFill"), (k.border != 0, "applyBorder")] {
                if on {
                    a.push_str(&format!(r#" {name}="1""#));
                }
            }
            let mut inside = String::new();
            let (across, valign, turn, shrink) = k.place;
            let h = match k.align {
                HAlign::Left => r#" horizontal="left""#.to_string(),
                HAlign::Center if across == 3 => r#" horizontal="centerContinuous""#.to_string(),
                HAlign::Center => r#" horizontal="center""#.to_string(),
                HAlign::Right => r#" horizontal="right""#.to_string(),
                HAlign::General if across != 0 => format!(r#" horizontal="{}""#, ALIGN_ACROSS.get(across as usize).unwrap_or(&"general")),
                // an indent counts from a side
                HAlign::General if k.indent != 0 => r#" horizontal="left""#.to_string(),
                HAlign::General => String::new(),
            };
            let mut align = h + &down(valign);
            for (on, text) in [(k.wrap, r#" wrapText="1""#), (shrink, r#" shrinkToFit="1""#)] {
                align.push_str(if on { text } else { "" });
            }
            for (name, v) in [("textRotation", turn), ("indent", k.indent)] {
                if v != 0 {
                    align.push_str(&format!(r#" {name}="{v}""#));
                }
            }
            if !align.is_empty() || valign != 0 {
                a.push_str(r#" applyAlignment="1""#);
                inside.push_str(&format!("<alignment{align}/>"));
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
                let strike = d.more().strike;
                if d.bold || d.italic || strike || d.underline || d.font_color.is_some() {
                    x.push_str("<font>");
                    for (on, tag) in [(d.bold, "<b/>"), (d.italic, "<i/>"), (strike, "<strike/>"), (d.underline, "<u/>")] {
                        if on {
                            x.push_str(tag);
                        }
                    }
                    if let Some(c) = d.font_color {
                        x.push_str(&format!(r#"<color rgb="{}"/>"#, rgb(c)));
                    }
                    x.push_str("</font>");
                }
                if d.more().pattern == SOLID {
                    x.push_str(&match d.more().pattern_front {
                        Some(c) => {
                            format!(r#"<fill><patternFill patternType="solid"><fgColor rgb="{}"/><bgColor rgb="FFFFFFFF"/></patternFill></fill>"#, rgb(c))
                        }
                        None => r#"<fill><patternFill patternType="none"><fgColor indexed="64"/><bgColor indexed="65"/></patternFill></fill>"#.to_string(),
                    });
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

/// `<dataValidations>` of a sheet ("" when it has none); `kept` are the rules this app does not
/// check, with their cells.
pub(crate) fn validations_xml(list: &[Validation], kept: &[(String, &Node)]) -> String {
    if list.is_empty() && kept.is_empty() {
        return String::new();
    }
    let attrs = |a: &mut dyn Iterator<Item = (&str, &str)>| a.map(|(k, v)| format!(r#" {k}="{}""#, escape(v, true))).collect::<String>();
    let mut x = format!(r#"<dataValidations count="{}">"#, list.len() + kept.len());
    for v in list {
        let sq = v.area.label();
        let (kind, inside) = match v.kind {
            ValidationKind::List => ("list", format!(r#"<formula1>"{}"</formula1>"#, escape_text(&v.items.join(",").replace('"', "\"\"")))),
            ValidationKind::Whole => ("whole", format!("<formula1>{}</formula1><formula2>{}</formula2>", v.min, v.max)),
            ValidationKind::Decimal => ("decimal", format!("<formula1>{}</formula1><formula2>{}</formula2>", v.min, v.max)),
        };
        let usual = [("allowBlank", "1"), ("showInputMessage", "1"), ("showErrorMessage", "1")].into_iter().filter(|(k, _)| !v.notes.iter().any(|n| n.0 == *k));
        let own = v.notes.iter().filter(|(k, t)| !(matches!(k.as_str(), "allowBlank" | "showErrorMessage" | "showInputMessage") && t == "0"));
        let all = attrs(&mut usual.chain(own.map(|(k, t)| (k.as_str(), t.as_str()))));
        x.push_str(&format!(r#"<dataValidation type="{kind}"{all} sqref="{sq}">{inside}</dataValidation>"#));
    }
    for (sq, node) in kept {
        let all = attrs(&mut node.attrs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        x.push_str(&format!(r#"<dataValidation{all} sqref="{sq}">"#));
        for f in ["formula1", "formula2"] {
            let text = node.text_of(f);
            if !text.is_empty() {
                x.push_str(&format!("<{f}>{}</{f}>", escape(text, false)));
            }
        }
        x.push_str("</dataValidation>");
    }
    x.push_str("</dataValidations>");
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_round_trip() {
        let mut ss = StyleSheet::new(Defaults { font: "맑은 고딕".into(), charset: "129".into(), valign: 2, ..Defaults::default() });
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
            more: StyleMore { strike: true, script: 1, valign: 1, turn: 45, shrink: true, diagonal: 3, ..Default::default() }.boxed(),
            ..Default::default()
        };
        assert_eq!(ss.xf(None, None), 0);
        let i = ss.xf(Some(&a), None);
        assert_eq!(ss.xf(Some(&a), None), i);
        let d = ss.xf(None, Some("yyyy-mm-dd"));
        let hatched =
            CellStyle { more: StyleMore { pattern: 8, pattern_front: Some(255), valign: 3, across: 2, ..Default::default() }.boxed(), ..Default::default() };
        let h = ss.xf(Some(&hatched), None);
        let (back, usual) = parse_styles(&ss.xml(), &|c| !c.contains('y')).unwrap();
        assert_eq!((usual.font.as_str(), usual.valign), ("맑은 고딕", 2));
        assert_eq!(back[h], hatched);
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
        let node = |kind: &str, f1: &str, f2: &str| {
            let leaf = |n: &str, t: &str| Node { name: n.into(), text: t.into(), ..Default::default() };
            let attrs = vec![("type".to_string(), kind.to_string()), ("prompt".into(), "고르세요".into()), ("allowBlank".into(), "1".into())];
            Node { name: "dataValidation".into(), attrs, items: vec![leaf("formula1", f1), leaf("formula2", f2)], ..Default::default() }
        };
        let area = |s: &str| area_ref(s).unwrap();
        let v = validation_from(&node("list", "\"Seoul,Busan\"", ""), area("B2:B9")).unwrap();
        assert_eq!(v.items, vec!["Seoul", "Busan"]);
        let w = validation_from(&node("whole", "1", "10"), area("C1")).unwrap();
        assert!(w.check("11").is_err());
        let list = node("list", "$D$1:$D$9", "");
        assert!(validation_from(&list, area("A1")).is_none());
        let xml = validations_xml(&[v, w], &[("A1:A9 C3".into(), &list)]);
        assert!(xml.contains(r#"type="whole""#) && xml.contains("고르세요") && !xml.contains("showErrorMessage"));
        assert!(xml.contains(r#"sqref="A1:A9 C3"><formula1>$D$1:$D$9</formula1>"#));
    }
}
