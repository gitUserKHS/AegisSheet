//! The parts of an .xlsx beyond cells and cell formatting, written and read the way the C++ app
//! did: conditional formats (with `dxfs`), notes (comments + VML), charts (drawing + chartSpace),
//! pivot tables (cache and table definitions) and relationship helpers.

use crate::xlsx::{formula_from_ooxml, formula_to_ooxml, resolve, Xlsx};
use crate::xlsx_style::{self, StyleSheet};
use crate::xml::{attr, escape, Event, Reader};
use aegis_core::formula::parser::parse_formula;
use aegis_core::formula::rewrite::translate;
use aegis_core::pivot::{PivotOp, PivotTable};
use aegis_core::present::{Area, CellStyle, Chart, ChartKind, CondKind, CondRule, Look};
use aegis_core::value::{col_name, format_roundtrip};
use aegis_core::{CellCoord, Sheet, Value, Workbook};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) const RELS_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const XML_HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
/// Hidden sheet-level name that marks row 1 as the column names of the schema.
pub(crate) const SCHEMA_HEADER: &str = "_AegisSchemaHeader";

// ---- relationships -----------------------------------------------------------------------------

pub(crate) struct Rel {
    pub id: String,
    pub ty: String,
    pub target: String,
    pub external: bool,
}

/// Relationships of a part, targets resolved against `base_dir` (external ones kept as written).
pub(crate) fn typed_rels(text: &str, base_dir: &str) -> Result<Vec<Rel>, String> {
    let mut out = Vec::new();
    let mut r = Reader::new(text);
    while let Some(ev) = r.next() {
        if let Event::Start("Relationship", a, _) = ev? {
            let (Some(id), Some(t)) = (attr(&a, "Id"), attr(&a, "Target")) else { continue };
            let external = attr(&a, "TargetMode") == Some("External");
            out.push(Rel {
                id: id.to_string(),
                ty: attr(&a, "Type").unwrap_or("").to_string(),
                target: if external { t.to_string() } else { resolve(base_dir, t) },
                external,
            });
        }
    }
    Ok(out)
}

/// Relationships of `part` (`xl/worksheets/sheet1.xml` -> `xl/worksheets/_rels/sheet1.xml.rels`).
pub(crate) fn rels_of(x: &Xlsx, part: &str) -> Result<Vec<Rel>, String> {
    let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
    let path = if dir.is_empty() { format!("_rels/{file}.rels") } else { format!("{dir}/_rels/{file}.rels") };
    match x.text(&path)? {
        Some(t) => typed_rels(&t, dir),
        None => Ok(Vec::new()),
    }
}

pub(crate) fn rel(id: &str, kind: &str, target: &str) -> String {
    format!(r#"<Relationship Id="{id}" Type="{RELS_NS}/{kind}" Target="{target}"/>"#)
}

pub(crate) fn rels_doc(body: &str) -> String {
    format!(r#"{XML_HEAD}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#)
}

// ---- references --------------------------------------------------------------------------------

fn abs_ref(c: CellCoord) -> String {
    format!("${}${}", col_name(c.col), c.row + 1)
}

/// `'Sheet'!$A$1:$B$5` (one cell: `'Sheet'!$A$1`)
pub(crate) fn sheet_ref(sheet: &str, a: CellCoord, b: CellCoord) -> String {
    let q = sheet.replace('\'', "''");
    if a == b {
        format!("'{q}'!{}", abs_ref(a))
    } else {
        format!("'{q}'!{}:{}", abs_ref(a), abs_ref(b))
    }
}

/// The block of a reference such as `'Sales'!$A$1:$B$5`, whatever its sheet.
fn plain_area(r: &str) -> Option<Area> {
    let r = r.rsplit_once('!').map_or(r, |(_, x)| x);
    xlsx_style::area_ref(&r.replace('$', ""))
}

// ---- conditional formats -----------------------------------------------------------------------

/// A number stays a number; anything else becomes a quoted string.
fn operand_formula(operand: &str) -> String {
    if operand.parse::<f64>().is_ok_and(f64::is_finite) {
        operand.to_string()
    } else {
        format!("\"{}\"", operand.replace('"', "\"\""))
    }
}

/// One AegisSheet criterion (`>=1000`, `서울`, `*역*`, `a|b`) -> one Excel cfRule per alternative.
fn cf_rules_xml(criterion: &str, dxf: usize, priority: &mut u32, top_left: CellCoord) -> String {
    let cell = top_left.to_a1();
    let mut out = String::new();
    for part in criterion.split('|') {
        let part = part.trim();
        let (op, operand) = ["<>", ">=", "<=", ">", "<", "="].iter().find_map(|p| part.strip_prefix(p).map(|rest| (*p, rest))).unwrap_or(("", part));
        let head = format!(r#"<cfRule dxfId="{dxf}" priority="{}" "#, *priority);
        *priority += 1;
        if part.is_empty() {
            out.push_str(&format!(r#"{head}type="containsBlanks"><formula>LEN(TRIM({cell}))=0</formula></cfRule>"#));
        } else if part == "<>" {
            out.push_str(&format!(r#"{head}type="notContainsBlanks"><formula>LEN(TRIM({cell}))&gt;0</formula></cfRule>"#));
        } else if !operand.contains(['*', '?']) {
            let name = match op {
                "<>" => "notEqual",
                ">" => "greaterThan",
                ">=" => "greaterThanOrEqual",
                "<" => "lessThan",
                "<=" => "lessThanOrEqual",
                _ => "equal",
            };
            out.push_str(&format!(r#"{head}type="cellIs" operator="{name}"><formula>{}</formula></cfRule>"#, escape(&operand_formula(operand), false)));
        } else {
            // wildcards: COUNTIF on the cell itself has exactly the criterion's semantics
            let f = format!("COUNTIF({cell},\"{}\")>0", part.replace('"', "\"\""));
            out.push_str(&format!(r#"{head}type="expression"><formula>{}</formula></cfRule>"#, escape(&f, false)));
        }
    }
    out
}

/// `<conditionalFormatting>` elements of a sheet ("" when it has none).
pub(crate) fn cond_xml(rules: &[CondRule], styles: &mut StyleSheet) -> String {
    let mut x = String::new();
    let mut priority = 1u32;
    for rule in rules {
        let (a, b) = (rule.area.start(), rule.area.end());
        let sqref = if a == b { a.to_a1() } else { format!("{}:{}", a.to_a1(), b.to_a1()) };
        x.push_str(&format!(r#"<conditionalFormatting sqref="{sqref}">"#));
        match rule.kind {
            CondKind::Highlight => x.push_str(&cf_rules_xml(&rule.criterion, styles.dxf(&rule.style), &mut priority, a)),
            CondKind::Formula => {
                x.push_str(&format!(
                    r#"<cfRule type="expression" priority="{priority}" dxfId="{}"><formula>{}</formula></cfRule>"#,
                    styles.dxf(&rule.style),
                    escape(&formula_to_ooxml(&rule.criterion), false)
                ));
                priority += 1;
            }
            CondKind::DataBar | CondKind::ColorScale => {
                let tag = if rule.kind == CondKind::DataBar { "dataBar" } else { "colorScale" };
                let color = |c: u32| format!(r#"<color rgb="FF{:06X}"/>"#, c & 0xFF_FFFF);
                x.push_str(&format!(r#"<cfRule type="{tag}" priority="{priority}"><{tag}><cfvo type="min"/>"#));
                priority += 1;
                if rule.mid_color.is_some() {
                    x.push_str(r#"<cfvo type="percentile" val="50"/>"#);
                }
                x.push_str(r#"<cfvo type="max"/>"#);
                if rule.kind == CondKind::ColorScale {
                    x.push_str(&color(rule.low_color));
                }
                if let Some(m) = rule.mid_color {
                    x.push_str(&color(m));
                }
                x.push_str(&color(rule.style.fill_color.unwrap_or(0x638EC6)));
                x.push_str(&format!("</{tag}></cfRule>"));
            }
        }
        x.push_str("</conditionalFormatting>");
    }
    x
}

/// A `<cfRule>` as read from a worksheet.
#[derive(Default)]
pub(crate) struct CfRule {
    ty: String,
    op: String,
    text: String,
    dxf: Option<usize>,
    formula: String,
    colors: Vec<u32>,
    thresholds: Vec<String>,
    mid: f64,
}

/// Reads a `<cfRule>` whose start tag was just read.
pub(crate) fn read_cf_rule(r: &mut Reader, a: &[(&str, String)], empty: bool) -> Result<CfRule, String> {
    let mut c = CfRule {
        ty: attr(a, "type").unwrap_or("").to_string(),
        op: attr(a, "operator").unwrap_or("").to_string(),
        text: attr(a, "text").unwrap_or("").to_string(),
        dxf: attr(a, "dxfId").and_then(|v| v.parse().ok()),
        ..Default::default()
    };
    if empty {
        return Ok(c);
    }
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("formula", _, false) => {
                let t = r.text_until_end("formula")?;
                if c.formula.is_empty() {
                    c.formula = t;
                }
            }
            Event::Start("color", ca, _) => {
                if let Some(v) = xlsx_style::color_of(&ca) {
                    c.colors.push(v);
                }
            }
            Event::Start("cfvo", ca, _) => {
                c.thresholds.push(attr(&ca, "type").unwrap_or("").to_string());
                if c.thresholds.len() == 2 {
                    if let Some(v) = attr(&ca, "val").and_then(|v| v.parse().ok()) {
                        c.mid = v;
                    }
                }
            }
            Event::End("cfRule") => break,
            _ => {}
        }
    }
    Ok(c)
}

/// The rules a `<cfRule>` stands for, one per range of its `sqref`; Err(type) when this app has
/// no equivalent.
pub(crate) fn cond_rules_from(c: &CfRule, ranges: &[Area], dxfs: &[CellStyle]) -> Result<Vec<CondRule>, String> {
    let unsupported = || Err(c.ty.clone());
    let f = c.formula.trim();
    let operand = if f.len() >= 2 && f.starts_with('"') && f.ends_with('"') { f[1..f.len() - 1].replace("\"\"", "\"") } else { f.to_string() };
    let Some(first) = ranges.first() else { return unsupported() };
    let mut kind = CondKind::Highlight;
    let crit = match c.ty.as_str() {
        "dataBar" | "colorScale" => {
            kind = if c.ty == "dataBar" { CondKind::DataBar } else { CondKind::ColorScale };
            let three = kind == CondKind::ColorScale && c.colors.len() == 3 && c.mid == 50.0 && c.thresholds == ["min", "percentile", "max"];
            let two = c.colors.len() == if kind == CondKind::DataBar { 1 } else { 2 } && c.thresholds == ["min", "max"];
            if !three && !two {
                return unsupported();
            }
            String::new()
        }
        "cellIs" => {
            let prefix = match c.op.as_str() {
                "equal" => "",
                "notEqual" => "<>",
                "greaterThan" => ">",
                "greaterThanOrEqual" => ">=",
                "lessThan" => "<",
                "lessThanOrEqual" => "<=",
                _ => return unsupported(),
            };
            if f.is_empty() {
                return unsupported();
            }
            format!("{prefix}{operand}")
        }
        "containsText" if !c.text.is_empty() => format!("*{}*", c.text),
        "containsBlanks" => String::new(),
        "notContainsBlanks" => "<>".to_string(),
        "expression" => {
            let head = format!("COUNTIF({},\"", first.start().to_a1());
            if f.to_ascii_uppercase().starts_with(&head) && f.ends_with("\")>0") && f.len() >= head.len() + 4 {
                // COUNTIF(<cell>,"<criterion>")>0: the form written for wildcard rules
                f[head.len()..f.len() - 4].replace("\"\"", "\"")
            } else {
                kind = CondKind::Formula;
                let text = format!("={}", formula_from_ooxml(f));
                if parse_formula(&text).is_err() {
                    return unsupported();
                }
                text
            }
        }
        _ => return unsupported(),
    };
    let mut style = c.dxf.and_then(|i| dxfs.get(i)).cloned().unwrap_or_default();
    if style.is_default() {
        style.fill_color = Some(0xFFC7CE);
    }
    if let Some(last) = c.colors.last() {
        style.fill_color = Some(*last);
    }
    Ok(ranges
        .iter()
        .map(|ra| CondRule {
            area: *ra,
            kind,
            criterion: if kind == CondKind::Formula { translate(&crit, ra.r0 as i64 - first.r0 as i64, ra.c0 as i64 - first.c0 as i64) } else { crit.clone() },
            style: style.clone(),
            low_color: c.colors.first().copied().unwrap_or(0xFFFFFF),
            mid_color: if c.colors.len() == 3 { Some(c.colors[1]) } else { None },
        })
        .collect())
}

// ---- notes -------------------------------------------------------------------------------------

pub(crate) fn comments_xml(notes: &BTreeMap<CellCoord, String>) -> String {
    let mut x = format!(r#"{XML_HEAD}<comments xmlns="{MAIN_NS}"><authors><author>AegisSheet</author></authors><commentList>"#);
    for (at, note) in notes {
        x.push_str(&format!(r#"<comment ref="{}" authorId="0"><text><t xml:space="preserve">{}</t></text></comment>"#, at.to_a1(), escape(note, false)));
    }
    x.push_str("</commentList></comments>");
    x
}

/// The legacy drawing Excel needs to show the notes of `comments_xml`.
pub(crate) fn notes_vml(notes: &BTreeMap<CellCoord, String>, n: usize) -> String {
    let mut x = format!(
        concat!(
            r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel">"#,
            r#"<o:shapelayout v:ext="edit"><o:idmap v:ext="edit" data="{}"/></o:shapelayout>"#,
            r#"<v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/>"#,
            r#"<v:path gradientshapeok="t" o:connecttype="rect"/></v:shapetype>"#
        ),
        n
    );
    for (k, at) in notes.keys().enumerate() {
        let (r, c) = (at.row, at.col);
        x.push_str(&format!(
            concat!(
                r##"<v:shape id="_x0000_s{}" type="#_x0000_t202" style="position:absolute;margin-left:59.25pt;margin-top:1.5pt;width:108pt;height:59.25pt;z-index:{};visibility:hidden" fillcolor="infoBackground [80]" o:insetmode="auto">"##,
                r#"<v:fill color2="infoBackground [80]"/><v:shadow on="t" color="black" obscured="t"/><v:path o:connecttype="none"/>"#,
                r#"<v:textbox style="mso-direction-alt:auto"><div style="text-align:left"></div></v:textbox>"#,
                r#"<x:ClientData ObjectType="Note"><x:MoveWithCells/><x:SizeWithCells/><x:Anchor>{}, 15, {}, 10, {}, 15, {}, 4</x:Anchor>"#,
                r#"<x:AutoFill>False</x:AutoFill><x:Row>{}</x:Row><x:Column>{}</x:Column></x:ClientData></v:shape>"#
            ),
            1024 * n + k + 1,
            k + 1,
            c + 1,
            r.saturating_sub(1),
            c + 3,
            r + 3,
            r,
            c
        ));
    }
    x.push_str("</xml>");
    x
}

// ---- charts ------------------------------------------------------------------------------------

/// The chartSpace part of one chart of `sh`.
pub(crate) fn chart_xml(ch: &Chart, sh: &Sheet) -> String {
    let named = sh.titled_by_names(ch.data.r0, ch.data.c0, ch.data.c1);
    let (header, cat_col) = Look::chart_shape(ch, named, &|at| sh.value(at));
    let data = sh.chart_data(ch);
    let sheet = sh.name.as_str();
    let a = ch.data;
    let (r0, c0) = (a.r0, a.c0);
    let first = r0 + header as u64;
    let first_c = c0 + cat_col as u32;
    let (last, last_c) = (a.r1, a.c1);
    let by_row = ch.switch_rc;
    let pie = matches!(ch.kind, ChartKind::Pie | ChartKind::Doughnut);
    let f = |p: CellCoord, q: CellCoord| escape(&sheet_ref(sheet, p, q), false);
    let mut sers = String::new();
    for (i, (name, _)) in data.series.iter().enumerate() {
        let mut ser = format!(r#"<c:ser><c:idx val="{i}"/><c:order val="{i}"/>"#);
        let named_by_cell = if by_row { cat_col } else { header };
        let custom = ch.series_names.get(i).is_some_and(|s| !s.is_empty());
        let (sr, sc) = (first + i as u64, first_c + i as u32);
        if named_by_cell && !custom {
            let at = if by_row { CellCoord::new(sr, c0) } else { CellCoord::new(r0, sc) };
            ser.push_str(&format!("<c:tx><c:strRef><c:f>{}</c:f></c:strRef></c:tx>", f(at, at)));
        } else {
            ser.push_str(&format!("<c:tx><c:v>{}</c:v></c:tx>", escape(name, false)));
        }
        if ch.kind == ChartKind::Scatter {
            ser.push_str(r#"<c:spPr><a:ln><a:noFill/></a:ln></c:spPr>"#);
        }
        if ch.kind == ChartKind::Line || ch.kind.is_xy() {
            ser.push_str(r#"<c:marker><c:symbol val="circle"/></c:marker>"#);
        }
        if ch.kind.is_xy() {
            if cat_col {
                ser.push_str(&format!("<c:xVal><c:numRef><c:f>{}</c:f></c:numRef></c:xVal>", f(CellCoord::new(first, c0), CellCoord::new(last, c0))));
            }
            ser.push_str(&format!("<c:yVal><c:numRef><c:f>{}</c:f></c:numRef></c:yVal>", f(CellCoord::new(first, sc), CellCoord::new(last, sc))));
        } else if by_row {
            if header {
                ser.push_str(&format!("<c:cat><c:strRef><c:f>{}</c:f></c:strRef></c:cat>", f(CellCoord::new(r0, first_c), CellCoord::new(r0, last_c))));
            }
            ser.push_str(&format!("<c:val><c:numRef><c:f>{}</c:f></c:numRef></c:val>", f(CellCoord::new(sr, first_c), CellCoord::new(sr, last_c))));
        } else {
            if cat_col {
                ser.push_str(&format!("<c:cat><c:strRef><c:f>{}</c:f></c:strRef></c:cat>", f(CellCoord::new(first, c0), CellCoord::new(last, c0))));
            }
            ser.push_str(&format!("<c:val><c:numRef><c:f>{}</c:f></c:numRef></c:val>", f(CellCoord::new(first, sc), CellCoord::new(last, sc))));
        }
        if ch.kind == ChartKind::Line || ch.kind.is_xy() {
            ser.push_str(r#"<c:smooth val="0"/>"#);
        }
        ser.push_str("</c:ser>");
        sers.push_str(&ser);
        if pie {
            break; // pie and doughnut charts show one series
        }
    }
    let dlbls = if ch.labels {
        r#"<c:dLbls><c:showLegendKey val="0"/><c:showVal val="1"/><c:showCatName val="0"/><c:showSerName val="0"/><c:showPercent val="0"/></c:dLbls>"#
    } else {
        ""
    };
    let ids = r#"<c:axId val="500000001"/><c:axId val="500000002"/>"#;
    let bar = ch.kind == ChartKind::Bar;
    let axes = format!(
        concat!(
            r#"<c:catAx><c:axId val="500000001"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="{}"/>"#,
            r#"<c:numFmt formatCode="General" sourceLinked="1"/><c:tickLblPos val="nextTo"/><c:crossAx val="500000002"/><c:crosses val="autoZero"/>"#,
            r#"<c:auto val="1"/><c:lblAlgn val="ctr"/><c:lblOffset val="100"/></c:catAx>"#,
            r#"<c:valAx><c:axId val="500000002"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="{}"/>{}"#,
            r#"<c:numFmt formatCode="General" sourceLinked="1"/><c:tickLblPos val="nextTo"/><c:crossAx val="500000001"/><c:crosses val="autoZero"/>"#,
            r#"<c:crossBetween val="between"/></c:valAx>"#
        ),
        if bar { "l" } else { "b" },
        if bar { "b" } else { "l" },
        if ch.grid { "<c:majorGridlines/>" } else { "" }
    );
    let plot = match ch.kind {
        ChartKind::Column | ChartKind::Bar => format!(
            r#"<c:barChart><c:barDir val="{}"/><c:grouping val="clustered"/><c:varyColors val="0"/>{sers}{dlbls}<c:gapWidth val="150"/>{ids}</c:barChart>{axes}"#,
            if bar { "bar" } else { "col" }
        ),
        ChartKind::StackedColumn => format!(
            r#"<c:barChart><c:barDir val="col"/><c:grouping val="stacked"/><c:varyColors val="0"/>{sers}{dlbls}<c:gapWidth val="150"/><c:overlap val="100"/>{ids}</c:barChart>{axes}"#
        ),
        ChartKind::Line => {
            format!(r#"<c:lineChart><c:grouping val="standard"/><c:varyColors val="0"/>{sers}{dlbls}<c:marker val="1"/>{ids}</c:lineChart>{axes}"#)
        }
        ChartKind::Area => format!(r#"<c:areaChart><c:grouping val="standard"/><c:varyColors val="0"/>{sers}{dlbls}{ids}</c:areaChart>{axes}"#),
        ChartKind::Pie => format!(r#"<c:pieChart><c:varyColors val="1"/>{sers}{dlbls}<c:firstSliceAng val="0"/></c:pieChart>"#),
        ChartKind::Doughnut => {
            format!(r#"<c:doughnutChart><c:varyColors val="1"/>{sers}{dlbls}<c:firstSliceAng val="0"/><c:holeSize val="55"/></c:doughnutChart>"#)
        }
        ChartKind::Scatter | ChartKind::ScatterLine => {
            let grid = if ch.grid { "<c:majorGridlines/>" } else { "" };
            let axis = |id: &str, cross: &str, pos: &str| {
                format!(
                    r#"<c:valAx><c:axId val="{id}"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="{pos}"/>{grid}<c:numFmt formatCode="General" sourceLinked="1"/><c:tickLblPos val="nextTo"/><c:crossAx val="{cross}"/><c:crosses val="autoZero"/><c:crossBetween val="midCat"/></c:valAx>"#
                )
            };
            format!(
                r#"<c:scatterChart><c:scatterStyle val="lineMarker"/><c:varyColors val="0"/>{sers}{dlbls}{ids}</c:scatterChart>{}{}"#,
                axis("500000001", "500000002", "b"),
                axis("500000002", "500000001", "l")
            )
        }
    };
    let mut x = format!(
        r#"{XML_HEAD}<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="{RELS_NS}"><c:chart>"#
    );
    if ch.title.is_empty() {
        x.push_str(r#"<c:autoTitleDeleted val="1"/>"#);
    } else {
        x.push_str(&format!(
            r#"<c:title><c:tx><c:rich><a:bodyPr/><a:p><a:r><a:t>{}</a:t></a:r></a:p></c:rich></c:tx><c:overlay val="0"/></c:title><c:autoTitleDeleted val="0"/>"#,
            escape(&ch.title, false)
        ));
    }
    x.push_str(&format!("<c:plotArea><c:layout/>{plot}</c:plotArea>"));
    if ch.legend {
        x.push_str(&format!(r#"<c:legend><c:legendPos val="{}"/><c:overlay val="0"/></c:legend>"#, if pie { "r" } else { "b" }));
    }
    x.push_str(r#"<c:plotVisOnly val="1"/></c:chart></c:chartSpace>"#);
    x
}

/// The drawing part placing a sheet's charts; chart `k` is relationship `rId{k+1}`.
pub(crate) fn drawing_xml(charts: &[Chart]) -> String {
    let mut x = format!(
        r#"{XML_HEAD}<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">"#
    );
    for (i, ch) in charts.iter().enumerate() {
        x.push_str(&format!(
            concat!(
                r#"<xdr:oneCellAnchor><xdr:from><xdr:col>{}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from>"#,
                r#"<xdr:ext cx="{}" cy="{}"/><xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{}" name="Chart {}"/><xdr:cNvGraphicFramePr/>"#,
                r#"</xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic>"#,
                r#"<a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" "#,
                r#"xmlns:r="{}" r:id="rId{}"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:oneCellAnchor>"#
            ),
            ch.anchor.col,
            ch.anchor.row,
            ch.width as u64 * 9525,
            ch.height as u64 * 9525,
            i + 2,
            i + 1,
            RELS_NS,
            i + 1
        ));
    }
    x.push_str("</xdr:wsDr>");
    x
}

#[derive(Default)]
struct Anchor {
    from: (u64, u64),
    to: Option<(u64, u64)>,
    size: Option<(u32, u32)>,
    rid: String,
}

/// The charts of a drawing part that this app can show.
pub(crate) fn read_charts(x: &Xlsx, drawing: &str) -> Result<Vec<Chart>, String> {
    let Some(text) = x.text(drawing)? else { return Ok(Vec::new()) };
    let rels = rels_of(x, drawing)?;
    let mut anchors = Vec::new();
    let mut cur: Option<Anchor> = None;
    let mut side = 0; // 1 = from, 2 = to
    let mut r = Reader::new(&text);
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor", _, false) => cur = Some(Anchor::default()),
            Event::Start("from", _, false) => side = 1,
            Event::Start("to", _, false) => side = 2,
            Event::End("from" | "to") => side = 0,
            Event::Start(t @ ("col" | "row"), _, false) if side > 0 => {
                let v: u64 = r.text_until_end(t)?.trim().parse().unwrap_or(0);
                if let Some(an) = cur.as_mut() {
                    let slot = if side == 1 { &mut an.from } else { an.to.get_or_insert((0, 0)) };
                    if t == "col" {
                        slot.1 = v.min(16_383);
                    } else {
                        slot.0 = v.min(1_048_575);
                    }
                }
            }
            Event::Start("ext", a, _) => {
                let w = attr(&a, "cx").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) / 9525.0;
                let h = attr(&a, "cy").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) / 9525.0;
                if let (Some(an), true) = (cur.as_mut(), w > 0.0 && h > 0.0) {
                    an.size = Some((w.round().clamp(160.0, 2000.0) as u32, h.round().clamp(120.0, 1500.0) as u32));
                }
            }
            Event::Start("chart", a, _) => {
                if let (Some(an), Some(id)) = (cur.as_mut(), attr(&a, "id")) {
                    an.rid = id.to_string();
                }
            }
            Event::End("twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor") => {
                if let Some(an) = cur.take().filter(|a| !a.rid.is_empty()) {
                    anchors.push(an);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for an in anchors {
        let Some(target) = rels.iter().find(|r| r.id == an.rid && !r.external).map(|r| r.target.clone()) else { continue };
        let Some(cx) = x.text(&target)? else { continue };
        if let Some(mut ch) = parse_chart(&cx)? {
            ch.anchor = CellCoord::new(an.from.0, an.from.1 as u32);
            match (an.size, an.to) {
                (Some((w, h)), _) => (ch.width, ch.height) = (w, h),
                (None, to) => {
                    let (tr, tc) = to.unwrap_or((an.from.0 + 14, an.from.1 + 5));
                    ch.width = (tc.saturating_sub(an.from.1).max(1) * 110).clamp(240, 1600) as u32;
                    ch.height = (tr.saturating_sub(an.from.0).max(1) * 20).clamp(160, 1200) as u32;
                }
            }
            out.push(ch);
        }
    }
    Ok(out)
}

fn parse_chart(text: &str) -> Result<Option<Chart>, String> {
    let mut kind: Option<ChartKind> = None;
    let (mut labels, mut legend, mut grid, mut switch_rc) = (false, false, false, false);
    let (mut in_series, mut in_tx, mut referenced, mut in_dlbls, mut in_title) = (false, false, false, false, false);
    let mut axis_depth = 0;
    let mut title = String::new();
    let mut series_name = String::new();
    let mut series_names = Vec::new();
    let mut ref_kind = "";
    let mut refs: Vec<(&str, String)> = Vec::new();
    let mut r = Reader::new(text);
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start(tag, a, empty) => {
                if kind.is_none() {
                    kind = match tag {
                        "barChart" | "bar3DChart" => Some(ChartKind::Column),
                        "lineChart" | "line3DChart" => Some(ChartKind::Line),
                        "areaChart" | "area3DChart" => Some(ChartKind::Area),
                        "doughnutChart" => Some(ChartKind::Doughnut),
                        "scatterChart" => Some(ChartKind::ScatterLine),
                        "pieChart" | "pie3DChart" => Some(ChartKind::Pie),
                        _ => None,
                    };
                }
                match tag {
                    "ser" if !empty => {
                        in_series = true;
                        referenced = false;
                        series_name.clear();
                    }
                    "tx" if !empty => {
                        ref_kind = "tx";
                        in_tx = in_series;
                    }
                    "cat" | "val" | "xVal" | "yVal" if !empty => ref_kind = if tag == "cat" || tag == "xVal" { "cat" } else { "val" },
                    "noFill" if in_series && kind == Some(ChartKind::ScatterLine) => kind = Some(ChartKind::Scatter),
                    "strRef" if in_tx => referenced = true,
                    "v" if in_tx && !referenced && !empty => series_name.push_str(&r.text_until_end("v")?),
                    "barDir" if attr(&a, "val") == Some("bar") => kind = Some(ChartKind::Bar),
                    "grouping" if matches!(attr(&a, "val"), Some("stacked" | "percentStacked")) && kind == Some(ChartKind::Column) => {
                        kind = Some(ChartKind::StackedColumn)
                    }
                    "dLbls" if !empty => in_dlbls = true,
                    "showVal" if in_dlbls && attr(&a, "val") != Some("0") => labels = true,
                    "legend" => legend = true,
                    "majorGridlines" => grid = true,
                    "catAx" | "valAx" | "dateAx" | "serAx" if !empty => axis_depth += 1,
                    "title" if !empty && axis_depth == 0 => in_title = true,
                    "t" if in_title && !empty => title.push_str(&r.text_until_end("t")?),
                    "f" if !empty => {
                        let f = r.text_until_end("f")?;
                        if !in_title {
                            refs.push((ref_kind, f));
                        }
                    }
                    _ => {}
                }
            }
            Event::End(tag) => match tag {
                "ser" => {
                    in_series = false;
                    series_names.push(std::mem::take(&mut series_name));
                }
                "tx" => in_tx = false,
                "dLbls" => in_dlbls = false,
                "title" => in_title = false,
                "catAx" | "valAx" | "dateAx" | "serAx" => axis_depth -= 1,
                _ => {}
            },
            _ => {}
        }
    }
    let Some(kind) = kind else { return Ok(None) };
    let mut block: Option<Area> = None;
    for (k, f) in &refs {
        let Some(ar) = plain_area(f) else { continue };
        if *k == "val" && ar.r0 == ar.r1 && ar.c0 < ar.c1 {
            switch_rc = true; // values along one row: series in rows
        }
        block = Some(match block {
            None => ar,
            Some(b) => Area::new(CellCoord::new(b.r0.min(ar.r0), b.c0.min(ar.c0)), CellCoord::new(b.r1.max(ar.r1), b.c1.max(ar.c1))),
        });
    }
    let Some(data) = block else { return Ok(None) };
    let mut ch = Chart::new(kind, data, CellCoord::new(0, 0));
    ch.title = title.trim().to_string();
    ch.labels = labels;
    ch.legend = legend;
    ch.grid = grid || matches!(kind, ChartKind::Pie | ChartKind::Doughnut);
    ch.switch_rc = switch_rc;
    if series_names.iter().any(|s| !s.is_empty()) {
        ch.series_names = series_names;
    }
    Ok(Some(ch))
}

// ---- pivot tables ------------------------------------------------------------------------------

fn pivot_item(v: &Value) -> String {
    let (tag, text) = match v {
        Value::Empty => return "<m/>".into(),
        Value::Bool(b) => ("b", (*b as u8).to_string()),
        Value::Error(e) => ("e", e.as_str().to_string()),
        Value::Date(d) => ("d", format!("{}T00:00:00", d.date_only())),
        v if v.is_numeric() => ("n", format_roundtrip(v.as_f64().unwrap_or(0.0))),
        other => ("s", other.display()),
    };
    format!(r#"<{tag} v="{}"/>"#, escape(&text, true))
}

/// Pivot cache and table parts of an export.
#[derive(Default)]
pub(crate) struct PivotParts {
    pub types: String,
    pub caches: String,
    pub workbook_rels: String,
    pub files: Vec<(String, String)>,
    count: usize,
}

impl PivotParts {
    /// Adds the parts of one pivot table; returns the relationship its output sheet needs.
    pub(crate) fn add(&mut self, wb: &Workbook, p: &PivotTable) -> Result<String, String> {
        let src = wb.sheet(&p.source_sheet).ok_or_else(|| format!("pivot '{}': source sheet '{}' is missing", p.name, p.source_sheet))?;
        let (a, b) = (p.source.start(), p.source.end());
        if (a.col..=b.col).any(|c| src.is_encrypted(c)) {
            return Err(format!("pivot '{}' reads an encrypted column and was written as values", p.name));
        }
        if p.names_as_titles {
            // only when the names were not written as a row: Excel needs one
            return Err(format!("pivot '{}' has no title row to read and was written as values", p.name));
        }
        let n = self.count + 1;
        let width = (b.col - a.col + 1) as usize;
        let mut lookup: Vec<HashMap<String, usize>> = vec![HashMap::new(); width];
        let mut items: Vec<Vec<String>> = vec![Vec::new(); width];
        let mut records = String::new();
        for r in a.row + 1..=b.row {
            records.push_str("<r>");
            for c in a.col..=b.col {
                let i = (c - a.col) as usize;
                let item = pivot_item(&src.value(CellCoord::new(r, c)));
                let k = match lookup[i].get(&item) {
                    Some(k) => *k,
                    None => {
                        lookup[i].insert(item.clone(), items[i].len());
                        items[i].push(item);
                        items[i].len() - 1
                    }
                };
                if c == p.group_col {
                    records.push_str(&format!(r#"<x v="{k}"/>"#));
                } else {
                    records.push_str(&items[i][k]);
                }
            }
            records.push_str("</r>");
        }
        let (mut fields, mut cache_fields, mut row_items) = (String::new(), String::new(), String::new());
        let mut used: HashSet<String> = HashSet::new();
        for c in a.col..=b.col {
            let base = src.value(CellCoord::new(a.row, c)).display();
            let base = if base.is_empty() { format!("Field{}", c - a.col + 1) } else { base };
            let mut name = base.clone();
            let mut k = 2;
            while !used.insert(name.to_uppercase()) {
                name = format!("{base}{k}");
                k += 1;
            }
            let values = &items[(c - a.col) as usize];
            let kinds: HashSet<u8> = values.iter().filter_map(|v| v.as_bytes().get(1).copied()).collect();
            let has = |k: u8| kinds.contains(&k);
            let flag = |key: &str, on: bool| format!(r#" {key}="{}""#, on as u8);
            let group = c == p.group_col;
            cache_fields.push_str(&format!(
                r#"<cacheField numFmtId="0" name="{}"><sharedItems count="{}"{}{}{}{}{}{}{}>"#,
                escape(&name, true),
                if group { values.len() } else { 0 },
                flag("containsBlank", has(b'm')),
                flag("containsString", has(b's')),
                flag("containsNumber", has(b'n')),
                flag("containsDate", has(b'd')),
                flag("containsNonDate", kinds.len() != 1 || !has(b'd')),
                flag("containsSemiMixedTypes", has(b's') || has(b'b') || has(b'e') || has(b'm')),
                flag("containsMixedTypes", kinds.len() > 1),
            ));
            if group {
                for v in values {
                    cache_fields.push_str(v);
                }
            }
            cache_fields.push_str("</sharedItems></cacheField>");
            if group {
                fields.push_str(&format!(r#"<pivotField axis="axisRow" showAll="0"><items count="{}">"#, values.len() + 1));
                for i in 0..values.len() {
                    fields.push_str(&format!(r#"<item x="{i}"/>"#));
                    row_items.push_str(&format!(r#"<i><x v="{i}"/></i>"#));
                }
                fields.push_str(r#"<item t="default"/></items></pivotField>"#);
            } else if c == p.value_col {
                fields.push_str(r#"<pivotField dataField="1" showAll="0"/>"#);
            } else {
                fields.push_str(r#"<pivotField showAll="0"/>"#);
            }
        }
        let rows = b.row - a.row;
        let groups = items[(p.group_col - a.col) as usize].len();
        let start = p.output.start();
        let loc = format!("{}:{}", start.to_a1(), CellCoord::new(start.row + groups as u64 + 1, start.col + 1).to_a1());
        let op = match p.op {
            PivotOp::Average => "average",
            PivotOp::Count => "count",
            PivotOp::Sum => "sum",
        };
        let ns = format!(r#" xmlns="{MAIN_NS}""#);
        let mut part = |dir: &str, kind: &str, content: String| -> String {
            let file = format!("{kind}{n}.xml");
            self.types.push_str(&format!(
                r#"<Override PartName="/xl/{dir}/{file}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.{kind}+xml"/>"#
            ));
            self.files.push((format!("xl/{dir}/{file}"), content));
            file
        };
        let records_file = part("pivotCache", "pivotCacheRecords", format!(r#"{XML_HEAD}<pivotCacheRecords{ns} count="{rows}">{records}</pivotCacheRecords>"#));
        let cache_file = part(
            "pivotCache",
            "pivotCacheDefinition",
            format!(
                concat!(
                    r#"{}<pivotCacheDefinition{} xmlns:r="{}" r:id="records" minRefreshableVersion="3" createdVersion="3" refreshedVersion="6" recordCount="{}">"#,
                    r#"<cacheSource type="worksheet"><worksheetSource ref="{}:{}" sheet="{}"/></cacheSource><cacheFields count="{}">{}</cacheFields></pivotCacheDefinition>"#
                ),
                XML_HEAD,
                ns,
                RELS_NS,
                rows,
                a.to_a1(),
                b.to_a1(),
                escape(&p.source_sheet, true),
                width,
                cache_fields
            ),
        );
        let table_file = part(
            "pivotTables",
            "pivotTable",
            format!(
                concat!(
                    r#"{}<pivotTableDefinition{} name="{}" cacheId="{}" dataCaption="Values" createdVersion="3" updatedVersion="3">"#,
                    r#"<location ref="{}" firstHeaderRow="1" firstDataRow="1" firstDataCol="1"/><pivotFields count="{}">{}</pivotFields>"#,
                    r#"<rowFields count="1"><field x="{}"/></rowFields><rowItems count="{}">{}<i t="grand"><x/></i></rowItems>"#,
                    r#"<colItems count="1"><i/></colItems><dataFields count="1"><dataField name="{}" fld="{}" subtotal="{}"/></dataFields>"#,
                    r#"<pivotTableStyleInfo name="PivotStyleLight16" showRowHeaders="1" showColHeaders="1"/></pivotTableDefinition>"#
                ),
                XML_HEAD,
                ns,
                escape(&p.name, true),
                n,
                loc,
                width,
                fields,
                p.group_col - a.col,
                groups + 1,
                row_items,
                escape(&p.caption, true),
                p.value_col - a.col,
                op
            ),
        );
        self.files
            .push((format!("xl/pivotTables/_rels/{table_file}.rels"), rels_doc(&rel("cache", "pivotCacheDefinition", &format!("../pivotCache/{cache_file}")))));
        self.files.push((format!("xl/pivotCache/_rels/{cache_file}.rels"), rels_doc(&rel("records", "pivotCacheRecords", &records_file))));
        self.workbook_rels.push_str(&rel(&format!("cache{n}"), "pivotCacheDefinition", &format!("pivotCache/{cache_file}")));
        self.caches.push_str(&format!(r#"<pivotCache cacheId="{n}" r:id="cache{n}"/>"#));
        self.count = n;
        Ok(rel(&format!("pivot{n}"), "pivotTable", &format!("../pivotTables/{table_file}")))
    }
}

/// A pivot table part as this app's live pivot (source sheet as named in the file); None when its
/// layout has no equivalent here (more than one row or data field, column or page fields ...).
pub(crate) fn read_pivot(x: &Xlsx, table: &str) -> Result<Option<PivotTable>, String> {
    let Some(text) = x.text(table)? else { return Ok(None) };
    let (mut name, mut caption) = (String::new(), String::new());
    let mut output: Option<Area> = None;
    let (mut rows, mut measures) = (Vec::new(), Vec::new());
    let mut op = PivotOp::Sum;
    let (mut in_rows, mut supported) = (false, true);
    let mut r = Reader::new(&text);
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("pivotTableDefinition", a, _) => name = attr(&a, "name").unwrap_or("").to_string(),
            Event::Start("location", a, _) => output = attr(&a, "ref").and_then(xlsx_style::area_ref),
            Event::Start("rowFields", _, empty) => in_rows = !empty,
            Event::End("rowFields") => in_rows = false,
            Event::Start("field", a, _) if in_rows => rows.push(attr(&a, "x").and_then(|v| v.parse::<i64>().ok()).unwrap_or(-1)),
            Event::Start("colFields" | "pageFields" | "filters" | "pivotArea", _, _) => supported = false,
            Event::Start("dataField", a, _) => {
                measures.push(attr(&a, "fld").and_then(|v| v.parse::<i64>().ok()).unwrap_or(-1));
                caption = attr(&a, "name").unwrap_or("").to_string();
                op = match attr(&a, "subtotal").unwrap_or("sum") {
                    "sum" | "" => PivotOp::Sum,
                    "average" => PivotOp::Average,
                    "count" => PivotOp::Count,
                    _ => {
                        supported = false;
                        PivotOp::Sum
                    }
                };
            }
            _ => {}
        }
    }
    let mut source: Option<(String, Area)> = None;
    for cache in rels_of(x, table)?.iter().filter(|r| r.ty.ends_with("/pivotCacheDefinition")) {
        let Some(ct) = x.text(&cache.target)? else { continue };
        let mut r = Reader::new(&ct);
        while let Some(ev) = r.next() {
            if let Event::Start("worksheetSource", a, _) = ev? {
                if let (Some(s), Some(area)) = (attr(&a, "sheet"), attr(&a, "ref").and_then(xlsx_style::area_ref)) {
                    source = Some((s.to_string(), area));
                }
            }
        }
    }
    let (Some(out), Some((sheet, src)), [g], [v]) = (output, source, rows.as_slice(), measures.as_slice()) else { return Ok(None) };
    let width = (src.c1 - src.c0) as i64;
    if !supported || out.c1 != out.c0 + 1 || src.r1 <= src.r0 || !(0..=width).contains(g) || !(0..=width).contains(v) {
        return Ok(None);
    }
    Ok(Some(PivotTable {
        name,
        source_sheet: sheet,
        source: src,
        names_as_titles: false,
        output: out,
        group_col: src.c0 + *g as u32,
        value_col: src.c0 + *v as u32,
        op,
        caption,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn criteria_become_rules_and_back() {
        let mut styles = StyleSheet::new();
        let area = Area::new(CellCoord::new(1, 1), CellCoord::new(9, 1));
        let st = CellStyle { bold: true, fill_color: Some(0x00FF00), ..Default::default() };
        let rules = vec![
            CondRule::highlight(area, ">=1000|<0", st.clone()),
            CondRule::highlight(area, "*역*", st.clone()),
            CondRule { kind: CondKind::Formula, criterion: "=B2>A2".into(), ..CondRule::highlight(area, "", st.clone()) },
        ];
        let x = cond_xml(&rules, &mut styles);
        assert!(x.contains(r#"operator="greaterThanOrEqual"><formula>1000</formula>"#), "{x}");
        assert!(x.contains("COUNTIF(B2,&quot;*역*&quot;)&gt;0") || x.contains("COUNTIF(B2,\"*역*\")&gt;0"), "{x}");
        let dxfs = vec![st.clone()];
        let mut back = Vec::new();
        let mut r = Reader::new(&x);
        let mut ranges = Vec::new();
        while let Some(ev) = r.next() {
            match ev.unwrap() {
                Event::Start("conditionalFormatting", a, _) => ranges = vec![xlsx_style::area_ref(attr(&a, "sqref").unwrap()).unwrap()],
                Event::Start("cfRule", a, empty) => {
                    let c = read_cf_rule(&mut r, &a, empty).unwrap();
                    back.extend(cond_rules_from(&c, &ranges, &dxfs).unwrap());
                }
                _ => {}
            }
        }
        let crits: Vec<&str> = back.iter().map(|r| r.criterion.as_str()).collect();
        assert_eq!(crits, [">=1000", "<0", "*역*", "=B2>A2"]);
        assert_eq!(back[3].kind, CondKind::Formula);
        assert!(back[0].style.bold);
    }

    #[test]
    fn chart_parts_read_back() {
        let mut ch = Chart::new(ChartKind::StackedColumn, Area::new(CellCoord::new(0, 0), CellCoord::new(3, 2)), CellCoord::new(5, 4));
        ch.title = "매출".into();
        let mut sh = Sheet::new("Sales's");
        for (row, col) in (0..4u64).flat_map(|r| (0..3u32).map(move |c| (r, c))) {
            let v = if row == 0 {
                Value::text(["월", "A", "B"][col as usize])
            } else if col == 0 {
                Value::text(format!("{row}월"))
            } else {
                Value::num((row * 10 + col as u64) as f64)
            };
            sh.put_value(CellCoord::new(row, col), v.display(), v);
        }
        let x = chart_xml(&ch, &sh);
        assert!(x.contains("&apos;Sales&apos;&apos;s&apos;!$B$2:$B$4") || x.contains("'Sales''s'!$B$2:$B$4"), "{x}");
        let back = parse_chart(&x).unwrap().unwrap();
        assert_eq!(back.kind, ChartKind::StackedColumn);
        assert_eq!(back.data, ch.data);
        assert_eq!(back.title, "매출");
        assert!(!back.switch_rc);
        assert!(drawing_xml(&[ch]).contains("<xdr:col>4</xdr:col>"));
    }
}
