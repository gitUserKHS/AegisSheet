//! The parts of an .xlsx beyond cells and cell formatting, written and read the way the C++ app
//! did: conditional formats (with `dxfs`), notes (comments + VML), charts (drawing + chartSpace),
//! pivot tables (cache and table definitions) and relationship helpers.

use crate::xlsx::{file_number, formula_from_ooxml, formula_to_ooxml, resolve, Xlsx};
use crate::xlsx_style::{self, StyleSheet};
use crate::xlsx_table::read_node;
use crate::xml::{attr, escape, escape_attr, escape_text, from_file_text, Event, Reader};
use aegis_core::formula::parser::parse_formula;
use aegis_core::formula::rewrite::translate;
use aegis_core::icons::{icon_set, IconRule};
use aegis_core::keep::Node;
use aegis_core::pivot::{label_order, label_text, Line, LineKind, PivotMore, PivotOp, PivotOrder, PivotTable, PivotValue, Side};
use aegis_core::present::{Area, CellStyle, Chart, ChartKind, CondKind, CondRule, Look, Mark, ScaleEnds, ScalePoint, Stack};
use aegis_core::value::{col_name, parse_input};
use aegis_core::{CellCoord, SecretResults, Sheet, Value, Workbook};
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
fn cf_rules_xml(criterion: &str, head: &str, mut priority: u32, top_left: CellCoord) -> String {
    let cell = top_left.to_a1();
    let mut out = String::new();
    for part in criterion.split('|') {
        let part = part.trim();
        let (op, operand) = ["<>", ">=", "<=", ">", "<", "="].iter().find_map(|p| part.strip_prefix(p).map(|rest| (*p, rest))).unwrap_or(("", part));
        let head = format!(r#"<cfRule {head} priority="{priority}" "#);
        priority += 1;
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
            out.push_str(&format!(r#"{head}type="cellIs" operator="{name}"><formula>{}</formula></cfRule>"#, escape_text(&operand_formula(operand))));
        } else {
            // wildcards: COUNTIF on the cell itself has exactly the criterion's semantics
            let f = format!("COUNTIF({cell},\"{}\")>0", part.replace('"', "\"\""));
            out.push_str(&format!(r#"{head}type="expression"><formula>{}</formula></cfRule>"#, escape(&f, false)));
        }
    }
    out
}

/// The priority of each rule in Excel, where 1 wins; here the last rule does.
fn priorities(rules: &[CondRule]) -> Vec<u32> {
    let mut out = vec![0; rules.len()];
    let mut next = 1;
    for (i, r) in rules.iter().enumerate().rev() {
        out[i] = next;
        next += if r.kind == CondKind::Highlight { r.criterion.split('|').count() as u32 } else { 1 };
    }
    out
}

/// `<conditionalFormatting>` elements of a sheet ("" when it has none). `formula`: a formula of the
/// cell for a file.
pub(crate) fn cond_xml(rules: &[CondRule], styles: &mut StyleSheet, formula: &dyn Fn(&str, CellCoord) -> String) -> String {
    let mut x = String::new();
    for (rule, priority) in rules.iter().zip(priorities(rules)).rev() {
        if is_newer(rule) {
            continue;
        }
        let (a, sqref) = (rule.area.start(), rule.area.label());
        x.push_str(&format!(r#"<conditionalFormatting sqref="{sqref}">"#));
        let mut head = String::new();
        if matches!(rule.kind, CondKind::Highlight | CondKind::Formula) {
            if !rule.style.is_default() {
                head = format!(r#"dxfId="{}""#, styles.dxf(&rule.style));
            }
            if rule.stop {
                head.push_str(r#" stopIfTrue="1""#);
            }
        }
        match rule.kind {
            CondKind::Highlight => x.push_str(&cf_rules_xml(&rule.criterion, &head, priority, a)),
            CondKind::Formula => {
                x.push_str(&format!(
                    r#"<cfRule type="expression" priority="{priority}" {head}><formula>{}</formula></cfRule>"#,
                    escape(&formula_to_ooxml(&formula(&rule.criterion, a)), false)
                ));
            }
            CondKind::DataBar | CondKind::ColorScale => {
                let tag = if rule.kind == CondKind::DataBar { "dataBar" } else { "colorScale" };
                let color = |c: u32| format!(r#"<color rgb="FF{:06X}"/>"#, c & 0xFF_FFFF);
                x.push_str(&format!(r#"<cfRule type="{tag}" priority="{priority}"><{tag}>"#));
                x.push_str(&cfvo_xml(rule.ends.low.unwrap_or(ScalePoint::Min)));
                if rule.mid_color.is_some() {
                    x.push_str(&cfvo_xml(rule.ends.mid.unwrap_or(ScalePoint::Percentile(50.0))));
                }
                x.push_str(&cfvo_xml(rule.ends.high.unwrap_or(ScalePoint::Max)));
                if rule.kind == CondKind::ColorScale {
                    x.push_str(&color(rule.low_color));
                }
                if let Some(m) = rule.mid_color {
                    x.push_str(&color(m));
                }
                x.push_str(&color(rule.style.fill_color.unwrap_or(0x638EC6)));
                x.push_str(&format!("</{tag}></cfRule>"));
            }
            CondKind::Icons => {
                let Some(icons) = &rule.icons else { continue };
                x.push_str(&format!(r#"<cfRule type="iconSet" priority="{priority}">{}</cfRule>"#, icon_set_xml(icons, "")));
            }
        }
        x.push_str("</conditionalFormatting>");
    }
    x
}

/// An icon set only the newer part of the file knows (`3Stars` ...).
fn is_newer(rule: &CondRule) -> bool {
    rule.icons.as_ref().is_some_and(|i| icon_set(&i.set).is_some_and(|s| s.newer))
}

fn icon_set_xml(icons: &IconRule, prefix: &str) -> String {
    let mut x = format!(r#"<{prefix}iconSet iconSet="{}""#, icons.set);
    if icons.only_icon {
        x.push_str(r#" showValue="0""#);
    }
    if icons.reverse {
        x.push_str(r#" reverse="1""#);
    }
    x.push('>');
    for (p, at) in std::iter::once(&(ScalePoint::Percent(0.0), true)).chain(&icons.from) {
        let (ty, v) = match p {
            ScalePoint::Min => ("min", 0.0),
            ScalePoint::Max => ("max", 0.0),
            ScalePoint::Number(v) => ("num", *v),
            ScalePoint::Percent(v) => ("percent", *v),
            ScalePoint::Percentile(v) => ("percentile", *v),
        };
        let above = if *at { "" } else { r#" gte="0""# };
        x.push_str(&match prefix {
            "" => format!(r#"<cfvo type="{ty}" val="{v}"{above}/>"#),
            _ => format!(r#"<{prefix}cfvo type="{ty}"{above}><xm:f>{v}</xm:f></{prefix}cfvo>"#),
        });
    }
    x.push_str(&format!("</{prefix}iconSet>"));
    x
}

/// The icon sets Excel 2010 added, for the `<extLst>` of a sheet ("" when it has none).
pub(crate) fn cond_ext_xml(rules: &[CondRule]) -> String {
    let mut x = String::new();
    for (i, (rule, priority)) in rules.iter().zip(priorities(rules)).enumerate().filter(|(_, (r, _))| is_newer(r)) {
        let Some(icons) = &rule.icons else { continue };
        x.push_str(&format!(
            concat!(
                r#"<x14:conditionalFormatting xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main">"#,
                r#"<x14:cfRule type="iconSet" priority="{}" id="{{A3615000-0000-4000-8000-{:012X}}}">{}</x14:cfRule><xm:sqref>{}</xm:sqref></x14:conditionalFormatting>"#
            ),
            priority,
            i + 1,
            icon_set_xml(icons, "x14:"),
            rule.area.label()
        ));
    }
    if x.is_empty() {
        return x;
    }
    format!(
        concat!(
            r#"<ext uri="{{78C0D931-6437-407d-A8EE-F0AAD7539E65}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main">"#,
            r#"<x14:conditionalFormattings>{}</x14:conditionalFormattings></ext>"#
        ),
        x
    )
}

fn cfvo_xml(p: ScalePoint) -> String {
    match p {
        ScalePoint::Min => r#"<cfvo type="min"/>"#.into(),
        ScalePoint::Max => r#"<cfvo type="max"/>"#.into(),
        ScalePoint::Number(v) => format!(r#"<cfvo type="num" val="{v}"/>"#),
        ScalePoint::Percent(v) => format!(r#"<cfvo type="percent" val="{v}"/>"#),
        ScalePoint::Percentile(v) => format!(r#"<cfvo type="percentile" val="{v}"/>"#),
    }
}

/// The point a `<cfvo>` stands for; None for a formula, which this app cannot follow.
fn scale_point(ty: &str, val: &str) -> Option<ScalePoint> {
    let v = || val.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    match ty {
        "min" | "autoMin" => Some(ScalePoint::Min),
        "max" | "autoMax" => Some(ScalePoint::Max),
        "num" | "formula" => v().map(ScalePoint::Number),
        "percent" => v().map(ScalePoint::Percent),
        "percentile" => v().map(ScalePoint::Percentile),
        _ => None,
    }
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
    /// `None` = a point this app has no equivalent for
    points: Vec<Option<ScalePoint>>,
    /// for each point: whether the point itself belongs to what starts there
    at_point: Vec<bool>,
    icons: String,
    reverse: bool,
    only_icon: bool,
    formula2: String,
    /// `rank`, `aboveAverage` ...
    attrs: Vec<(String, String)>,
    pub priority: i64,
    stop: bool,
}

impl CfRule {
    /// The newer part of a file repeats data bars with more detail.
    pub(crate) fn repeats_older_rule(&self) -> bool {
        self.ty == "dataBar"
    }
}

/// Reads a `<cfRule>` whose start tag was just read.
pub(crate) fn read_cf_rule(r: &mut Reader, a: &[(&str, String)], empty: bool) -> Result<CfRule, String> {
    let mut c = CfRule {
        ty: attr(a, "type").unwrap_or("").to_string(),
        op: attr(a, "operator").unwrap_or("").to_string(),
        text: from_file_text(attr(a, "text").unwrap_or("")),
        dxf: attr(a, "dxfId").and_then(|v| v.parse().ok()),
        attrs: a.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
        priority: attr(a, "priority").and_then(|v| v.parse().ok()).unwrap_or(0),
        stop: matches!(attr(a, "stopIfTrue"), Some("1" | "true")),
        ..Default::default()
    };
    if empty {
        return Ok(c);
    }
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("formula", _, false) => {
                let t = from_file_text(&r.text_until_end("formula")?);
                if c.formula.is_empty() {
                    c.formula = t;
                } else {
                    c.formula2 = t;
                }
            }
            Event::Start("color", ca, _) => {
                if let Some(v) = xlsx_style::color_of(&ca) {
                    c.colors.push(v);
                }
            }
            Event::Start("iconSet", ca, _) => {
                c.icons = attr(&ca, "iconSet").unwrap_or("3TrafficLights1").to_string();
                c.reverse = matches!(attr(&ca, "reverse"), Some("1" | "true"));
                c.only_icon = matches!(attr(&ca, "showValue"), Some("0" | "false"));
                if matches!(attr(&ca, "custom"), Some("1" | "true")) {
                    c.icons = "custom".into();
                }
            }
            Event::Start("cfvo", ca, empty) => {
                let ty = attr(&ca, "type").unwrap_or("").to_string();
                let val = match attr(&ca, "val") {
                    Some(v) => v.to_string(),
                    // the newer part has it in an element
                    None if !empty => r.text_until_end("cfvo")?,
                    None => String::new(),
                };
                c.points.push(scale_point(&ty, &val));
                c.at_point.push(!matches!(attr(&ca, "gte"), Some("0" | "false")));
            }
            Event::End("cfRule") => break,
            _ => {}
        }
    }
    Ok(c)
}

impl CfRule {
    /// The formula (without `=`) that is true where a rule with no equivalent here applies.
    fn as_formula(&self, ranges: &[Area]) -> Option<String> {
        let cell = ranges.first()?.start().to_a1();
        let all: Vec<String> =
            ranges.iter().map(|a| if a.cell_count() == 1 { abs_ref(a.start()) } else { format!("{}:{}", abs_ref(a.start()), abs_ref(a.end())) }).collect();
        let (list, one) = (all.join(","), if all.len() == 1 { all[0].clone() } else { format!("({})", all.join(",")) });
        let word = |k: &str| self.attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        let (on, off) = (|k: &str| matches!(word(k), Some("1" | "true")), |k: &str| matches!(word(k), Some("0" | "false")));
        let f = self.formula.trim();
        Some(match self.ty.as_str() {
            "cellIs" => {
                let g = self.formula2.trim();
                match self.op.as_str() {
                    "between" if !g.is_empty() => format!("AND({cell}>=MIN({f},{g}),{cell}<=MAX({f},{g}))"),
                    "notBetween" if !g.is_empty() => format!("OR({cell}<MIN({f},{g}),{cell}>MAX({f},{g}))"),
                    "equal" => format!("{cell}={f}"),
                    "notEqual" => format!("{cell}<>{f}"),
                    "greaterThan" => format!("{cell}>{f}"),
                    "greaterThanOrEqual" => format!("{cell}>={f}"),
                    "lessThan" => format!("{cell}<{f}"),
                    "lessThanOrEqual" => format!("{cell}<={f}"),
                    _ => return None,
                }
            }
            "aboveAverage" => {
                let sign = if off("aboveAverage") { "<" } else { ">" };
                let same = if on("equalAverage") { "=" } else { "" };
                let away = match word("stdDev").filter(|n| n.parse::<u8>().is_ok()) {
                    Some(n) => format!("{}{n}*STDEV.P({list})", if sign == ">" { "+" } else { "-" }),
                    None => String::new(),
                };
                format!("AND(ISNUMBER({cell}),{cell}{sign}{same}AVERAGE({list}){away})")
            }
            "top10" => {
                let rank: u32 = word("rank")?.parse().ok()?;
                let k = if on("percent") { format!("MAX(1,INT(COUNT({list})*{rank}/100))") } else { format!("MIN({rank},COUNT({list}))") };
                let (name, sign) = if on("bottom") { ("SMALL", "<=") } else { ("LARGE", ">=") };
                format!("AND(ISNUMBER({cell}),{cell}{sign}{name}({one},{k}))")
            }
            "duplicateValues" | "uniqueValues" => {
                let count: Vec<String> = all.iter().map(|a| format!("COUNTIF({a},{cell})")).collect();
                format!("AND({cell}<>\"\",{}{})", count.join("+"), if self.ty == "uniqueValues" { "=1" } else { ">1" })
            }
            "containsText" | "notContainsText" | "beginsWith" | "endsWith" | "containsErrors" | "notContainsErrors" | "timePeriod" if !f.is_empty() => {
                f.to_string()
            }
            _ => return None,
        })
    }
}

/// The rules a `<cfRule>` stands for, one per range of its `sqref`; Err(type) when this app has
/// no equivalent.
pub(crate) fn cond_rules_from(c: &CfRule, ranges: &[Area], dxfs: &[CellStyle]) -> Result<Vec<CondRule>, String> {
    let unsupported = || Err(c.ty.clone());
    let f = c.formula.trim();
    let quoted = f.len() >= 2 && f.starts_with('"') && f.ends_with('"') && !f[1..f.len() - 1].replace("\"\"", "").contains('"');
    let own_words = match c.ty.as_str() {
        "cellIs" => !matches!(c.op.as_str(), "between" | "notBetween") && (quoted || f.parse::<f64>().is_ok()),
        "containsText" => !c.text.is_empty(),
        _ => false,
    };
    let operand = if f.len() >= 2 && f.starts_with('"') && f.ends_with('"') { f[1..f.len() - 1].replace("\"\"", "\"") } else { f.to_string() };
    let Some(first) = ranges.first() else { return unsupported() };
    let mut kind = CondKind::Highlight;
    let mut ends = ScaleEnds::default();
    let crit = match c.ty.as_str() {
        _ if !own_words && c.as_formula(ranges).is_some() => {
            kind = CondKind::Formula;
            let text = format!("={}", formula_from_ooxml(&c.as_formula(ranges).unwrap_or_default()));
            if parse_formula(&text).is_err() {
                return unsupported();
            }
            text
        }
        "iconSet" => {
            let Some(set) = icon_set(&c.icons).filter(|s| s.icons.len() == c.points.len()) else { return unsupported() };
            let from: Option<Vec<(ScalePoint, bool)>> = c.points.iter().zip(&c.at_point).skip(1).map(|(p, at)| Some(((*p)?, *at))).collect();
            let Some(from) = from else { return unsupported() };
            let icons = IconRule { set: set.name.to_string(), from, reverse: c.reverse, only_icon: c.only_icon };
            return Ok(ranges.iter().map(|a| CondRule::icons(*a, icons.clone())).collect());
        }
        "dataBar" | "colorScale" => {
            kind = if c.ty == "dataBar" { CondKind::DataBar } else { CondKind::ColorScale };
            let colors = if kind == CondKind::DataBar { 1 } else { c.points.len() };
            let usual = |p: ScalePoint, u: ScalePoint| (p != u).then_some(p);
            ends = match c.points[..] {
                [Some(lo), Some(hi)] if c.colors.len() == colors => ScaleEnds { low: usual(lo, ScalePoint::Min), mid: None, high: usual(hi, ScalePoint::Max) },
                [Some(lo), Some(mid), Some(hi)] if kind == CondKind::ColorScale && c.colors.len() == colors => {
                    ScaleEnds { low: usual(lo, ScalePoint::Min), mid: usual(mid, ScalePoint::Percentile(50.0)), high: usual(hi, ScalePoint::Max) }
                }
                _ => return unsupported(),
            };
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
    // a format this app does not have, such as a border
    if style.is_default() && c.dxf.is_some() {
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
            ends,
            icons: None,
            stop: c.stop,
        })
        .collect())
}

// ---- notes -------------------------------------------------------------------------------------

pub(crate) fn comments_xml(notes: &BTreeMap<CellCoord, String>) -> String {
    let mut x = format!(r#"{XML_HEAD}<comments xmlns="{MAIN_NS}"><authors><author>AegisSheet</author></authors><commentList>"#);
    for (at, note) in notes {
        x.push_str(&format!(r#"<comment ref="{}" authorId="0"><text><t xml:space="preserve">{}</t></text></comment>"#, at.to_a1(), escape_text(note)));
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

const LEGEND_PLACES: [&str; 5] = ["b", "t", "l", "r", "tr"];

/// How far apart the series of an imported chart may be.
const MAX_CHART_LINES: u64 = 20_000;

/// `<c:numCache>`: the numbers a viewer draws before (or without) reading the cells.
fn num_cache(values: &[Option<f64>], code: &str) -> String {
    let mut x = format!(r#"<c:numCache><c:formatCode>{}</c:formatCode><c:ptCount val="{}"/>"#, escape(code, false), values.len());
    for (i, v) in values.iter().enumerate() {
        if let Some(v) = v.filter(|v| v.is_finite()) {
            x.push_str(&format!(r#"<c:pt idx="{i}"><c:v>{}</c:v></c:pt>"#, file_number(v)));
        }
    }
    x.push_str("</c:numCache>");
    x
}

fn str_cache<S: AsRef<str>>(values: &[S]) -> String {
    let mut x = format!(r#"<c:strCache><c:ptCount val="{}"/>"#, values.len());
    for (i, v) in values.iter().enumerate() {
        x.push_str(&format!(r#"<c:pt idx="{i}"><c:v>{}</c:v></c:pt>"#, escape(v.as_ref(), false)));
    }
    x.push_str("</c:strCache>");
    x
}

/// The chartSpace part of a chart over the cells of `sh`. The chart keeps a copy of what it draws;
/// cells that are not exported (`hidden`) leave nothing in it.
pub(crate) fn chart_xml(ch: &Chart, sh: &Sheet, hidden: &dyn Fn(CellCoord) -> bool) -> String {
    let named = sh.titled_by_names(ch.data.r0, ch.data.c0, ch.data.c1);
    let (header, cat_col) = Look::chart_shape(ch, named, &|at| sh.value(at));
    let fixed = Chart { titles: Some((header, cat_col)), ..ch.clone() };
    let title = |c: u32| sh.column_title(c);
    let data = Look::chart_data(&fixed, named.then_some(&title as &dyn Fn(u32) -> String), &|at| if hidden(at) { Value::Empty } else { sh.value(at) });
    let lines = ch.lines(header, cat_col);
    let sheet = sh.name.as_str();
    let a = ch.data;
    let (r0, c0) = (a.r0, a.c0);
    let first = r0 + header as u64;
    let first_c = c0 + cat_col as u32;
    let (last, last_c) = (a.r1, a.c1);
    let by_row = ch.by_row();
    let pie = matches!(ch.kind, ChartKind::Pie | ChartKind::Doughnut);
    let bars = matches!(ch.kind, ChartKind::Column | ChartKind::Bar | ChartKind::StackedColumn);
    let lined = ch.kind == ChartKind::Line || ch.kind.is_xy();
    let f = |p: CellCoord, q: CellCoord| escape(&sheet_ref(sheet, p, q), false);
    let fill = |c: u32| format!(r#"<a:solidFill><a:srgbClr val="{:06X}"/></a:solidFill>"#, c & 0xFF_FFFF);
    let num_ref = |p: CellCoord, q: CellCoord, v: &[Option<f64>]| {
        let code = sh.look.style(p).map(|s| s.num_format.as_str()).filter(|c| !c.is_empty()).unwrap_or("General");
        format!("<c:numRef><c:f>{}</c:f>{}</c:numRef>", f(p, q), num_cache(v, code))
    };
    let cats = |p: CellCoord, q: CellCoord| format!("<c:cat><c:strRef><c:f>{}</c:f>{}</c:strRef></c:cat>", f(p, q), str_cache(&data.categories));
    let mut sers = String::new();
    for (i, ((name, values), &line)) in data.series.iter().zip(&lines).enumerate() {
        let mut ser = format!(r#"<c:ser><c:idx val="{i}"/><c:order val="{i}"/>"#);
        let named_by_cell = if by_row { cat_col } else { header };
        let custom = ch.series_names.get(i).is_some_and(|s| !s.is_empty());
        let (sr, sc) = (line, line as u32);
        if named_by_cell && !custom {
            let at = if by_row { CellCoord::new(sr, c0) } else { CellCoord::new(r0, sc) };
            ser.push_str(&format!("<c:tx><c:strRef><c:f>{}</c:f>{}</c:strRef></c:tx>", f(at, at), str_cache(&[name])));
        } else {
            ser.push_str(&format!("<c:tx><c:v>{}</c:v></c:tx>", escape(name, false)));
        }
        let color = ch.colors.get(i).copied().flatten().filter(|_| !pie);
        let (points, line_on) = if lined { ch.drawn(i) } else { (true, true) };
        match (color, ch.kind) {
            (_, _) if !line_on => ser.push_str(r#"<c:spPr><a:ln><a:noFill/></a:ln></c:spPr>"#),
            (Some(c), _) if lined => ser.push_str(&format!(r#"<c:spPr><a:ln w="28575">{}</a:ln></c:spPr>"#, fill(c))),
            (Some(c), _) => ser.push_str(&format!("<c:spPr>{}</c:spPr>", fill(c))),
            _ => {}
        }
        if bars {
            // without it some programs leave the bars of negative values white
            ser.push_str(r#"<c:invertIfNegative val="0"/>"#);
        }
        if lined {
            let paint = color.filter(|_| points).map_or_else(String::new, |c| format!("<c:spPr>{0}<a:ln>{0}</a:ln></c:spPr>", fill(c)));
            let symbol = if points { "circle" } else { "none" };
            ser.push_str(&format!(r#"<c:marker><c:symbol val="{symbol}"/>{paint}</c:marker>"#));
        }
        if pie {
            for (k, c) in ch.colors.iter().enumerate().filter_map(|(k, c)| Some((k, (*c)?))) {
                ser.push_str(&format!(r#"<c:dPt><c:idx val="{k}"/><c:bubble3D val="0"/><c:spPr>{}</c:spPr></c:dPt>"#, fill(c)));
            }
        }
        if ch.kind.is_xy() {
            if cat_col {
                ser.push_str(&format!("<c:xVal>{}</c:xVal>", num_ref(CellCoord::new(first, c0), CellCoord::new(last, c0), &data.x)));
            }
            ser.push_str(&format!("<c:yVal>{}</c:yVal>", num_ref(CellCoord::new(first, sc), CellCoord::new(last, sc), values)));
        } else if by_row {
            if header {
                ser.push_str(&cats(CellCoord::new(r0, first_c), CellCoord::new(r0, last_c)));
            }
            ser.push_str(&format!("<c:val>{}</c:val>", num_ref(CellCoord::new(sr, first_c), CellCoord::new(sr, last_c), values)));
        } else {
            if cat_col {
                ser.push_str(&cats(CellCoord::new(first, c0), CellCoord::new(last, c0)));
            }
            ser.push_str(&format!("<c:val>{}</c:val>", num_ref(CellCoord::new(first, sc), CellCoord::new(last, sc), values)));
        }
        if lined {
            ser.push_str(r#"<c:smooth val="0"/>"#);
        }
        ser.push_str("</c:ser>");
        sers.push_str(&ser);
    }
    let dlbls = if ch.labels {
        r#"<c:dLbls><c:showLegendKey val="0"/><c:showVal val="1"/><c:showCatName val="0"/><c:showSerName val="0"/><c:showPercent val="0"/></c:dLbls>"#
    } else {
        ""
    };
    let ids = r#"<c:axId val="500000001"/><c:axId val="500000002"/>"#;
    let bar = ch.kind == ChartKind::Bar;
    let axis_title = |text: &str| {
        if text.is_empty() {
            return String::new();
        }
        let text = escape(text, false);
        format!(r#"<c:title><c:tx><c:rich><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></c:rich></c:tx><c:overlay val="0"/></c:title>"#)
    };
    let axes = format!(
        concat!(
            r#"<c:catAx><c:axId val="500000001"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="{}"/>{}"#,
            r#"<c:numFmt formatCode="General" sourceLinked="1"/><c:tickLblPos val="nextTo"/><c:crossAx val="500000002"/><c:crosses val="autoZero"/>"#,
            r#"<c:auto val="1"/><c:lblAlgn val="ctr"/><c:lblOffset val="100"/></c:catAx>"#,
            r#"<c:valAx><c:axId val="500000002"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="{}"/>{}{}"#,
            r#"<c:numFmt formatCode="General" sourceLinked="1"/><c:tickLblPos val="nextTo"/><c:crossAx val="500000001"/><c:crosses val="autoZero"/>"#,
            r#"<c:crossBetween val="between"/></c:valAx>"#
        ),
        if bar { "l" } else { "b" },
        axis_title(&ch.x_title),
        if bar { "b" } else { "l" },
        if ch.grid { "<c:majorGridlines/>" } else { "" },
        axis_title(&ch.y_title)
    );
    let grouping = |usual: &'static str| match ch.stack {
        Stack::Percent => "percentStacked",
        Stack::Sum => "stacked",
        Stack::Usual => usual,
    };
    let over = if ch.stack == Stack::Usual { "" } else { r#"<c:overlap val="100"/>"# };
    let plot = match ch.kind {
        ChartKind::Column | ChartKind::Bar => format!(
            r#"<c:barChart><c:barDir val="{}"/><c:grouping val="{}"/><c:varyColors val="0"/>{sers}{dlbls}<c:gapWidth val="150"/>{over}{ids}</c:barChart>{axes}"#,
            if bar { "bar" } else { "col" },
            grouping("clustered")
        ),
        ChartKind::StackedColumn => format!(
            r#"<c:barChart><c:barDir val="col"/><c:grouping val="{}"/><c:varyColors val="0"/>{sers}{dlbls}<c:gapWidth val="150"/><c:overlap val="100"/>{ids}</c:barChart>{axes}"#,
            grouping("stacked")
        ),
        ChartKind::Line => {
            format!(
                r#"<c:lineChart><c:grouping val="{}"/><c:varyColors val="0"/>{sers}{dlbls}<c:marker val="1"/>{ids}</c:lineChart>{axes}"#,
                grouping("standard")
            )
        }
        ChartKind::Area => {
            format!(r#"<c:areaChart><c:grouping val="{}"/><c:varyColors val="0"/>{sers}{dlbls}{ids}</c:areaChart>{axes}"#, grouping("standard"))
        }
        ChartKind::Pie => format!(r#"<c:pieChart><c:varyColors val="1"/>{sers}{dlbls}<c:firstSliceAng val="0"/></c:pieChart>"#),
        ChartKind::Doughnut => {
            format!(r#"<c:doughnutChart><c:varyColors val="1"/>{sers}{dlbls}<c:firstSliceAng val="0"/><c:holeSize val="55"/></c:doughnutChart>"#)
        }
        ChartKind::Scatter | ChartKind::ScatterLine => {
            let grid = if ch.grid { "<c:majorGridlines/>" } else { "" };
            let axis = |id: &str, cross: &str, pos: &str, title: &str| {
                let title = axis_title(title);
                format!(
                    r#"<c:valAx><c:axId val="{id}"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="{pos}"/>{grid}{title}<c:numFmt formatCode="General" sourceLinked="1"/><c:tickLblPos val="nextTo"/><c:crossAx val="{cross}"/><c:crosses val="autoZero"/><c:crossBetween val="midCat"/></c:valAx>"#
                )
            };
            format!(
                r#"<c:scatterChart><c:scatterStyle val="lineMarker"/><c:varyColors val="0"/>{sers}{dlbls}{ids}</c:scatterChart>{}{}"#,
                axis("500000001", "500000002", "b", &ch.x_title),
                axis("500000002", "500000001", "l", &ch.y_title)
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
        let usual = if pie { "r" } else { "b" };
        let place = LEGEND_PLACES.iter().find(|p| **p == ch.legend_pos).copied().unwrap_or(usual);
        x.push_str(&format!(r#"<c:legend><c:legendPos val="{place}"/><c:overlay val="0"/></c:legend>"#));
    }
    x.push_str(r#"<c:plotVisOnly val="1"/><c:dispBlanksAs val="gap"/></c:chart></c:chartSpace>"#);
    x
}

/// The drawing part placing a sheet's charts; chart `k` is relationship `rId{k+1}`.
pub(crate) fn drawing_xml(charts: &[&Chart]) -> String {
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

/// The charts of a drawing part whose kind this app can show (see `RawChart::resolve`), how many it
/// cannot, and how many pictures and shapes there are.
pub(crate) fn read_charts(x: &Xlsx, drawing: &str) -> Result<(Vec<RawChart>, usize, usize), String> {
    let Some(text) = x.text(drawing)? else { return Ok((Vec::new(), 0, 0)) };
    let mut shapes = 0;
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
            Event::Start("pic" | "sp" | "cxnSp", _, false) => shapes += 1,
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
    let mut other = 0;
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
        } else {
            other += 1;
        }
    }
    Ok((out, other, shapes))
}

/// One `<c:ser>`: where its name, categories and values are, and its colours.
#[derive(Default)]
struct RawSeries {
    name_at: Option<String>,
    name: String,
    cats: Option<String>,
    vals: Option<String>,
    fill: Option<u32>,
    line: Option<u32>,
    marker: Option<u32>,
    /// slices with a colour of their own
    points: Vec<(usize, Option<u32>)>,
    /// an XY series without a line, without points
    unlined: bool,
    unmarked: bool,
    /// says itself which points it has
    symbol: bool,
}

/// A chart as it is in the file. `resolve` makes a `Chart` of it once every sheet is read.
pub(crate) struct RawChart {
    kind: ChartKind,
    /// a line chart whose series have points unless they say otherwise
    markers: bool,
    title: String,
    pub anchor: CellCoord,
    pub width: u32,
    pub height: u32,
    labels: bool,
    legend: bool,
    legend_pos: String,
    grid: bool,
    x_title: String,
    y_title: String,
    series: Vec<RawSeries>,
    stack: Stack,
    /// drawn in perspective, which is not kept
    solid: bool,
}

/// `'My sheet'!$A$1:$B$2` as the sheet's name and the area.
fn sheet_area(r: &str) -> Option<(String, Area)> {
    let (sheet, _) = r.rsplit_once('!')?;
    let name = sheet.trim_start_matches('(').trim();
    let name = name.strip_prefix('\'').and_then(|n| n.strip_suffix('\'')).map_or_else(|| name.to_string(), |n| n.replace("''", "'"));
    Some((name, plain_area(r)?))
}

fn parse_chart(text: &str) -> Result<Option<RawChart>, String> {
    let mut kind: Option<ChartKind> = None;
    let mut ch = RawChart {
        kind: ChartKind::Column,
        markers: false,
        title: String::new(),
        anchor: CellCoord::new(0, 0),
        width: 480,
        height: 300,
        labels: false,
        legend: false,
        legend_pos: String::new(),
        grid: false,
        x_title: String::new(),
        y_title: String::new(),
        series: Vec::new(),
        stack: Stack::Usual,
        solid: false,
    };
    // the side of the chart the axis being read is on
    let mut side = String::new();
    // the elements the reader is in, outermost first
    let mut path: Vec<String> = Vec::new();
    let mut r = Reader::new(text);
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start(tag, a, empty) => {
                let inside = |t: &str| path.iter().any(|p| p == t);
                let in_axis = ["catAx", "valAx", "dateAx", "serAx"].iter().any(|t| inside(t));
                let in_title = !inside("ser") && !in_axis && inside("title");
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
                ch.solid |= tag.ends_with("3DChart");
                match tag {
                    "ser" if !empty => ch.series.push(RawSeries::default()),
                    "barDir" if attr(&a, "val") == Some("bar") => kind = Some(ChartKind::Bar),
                    "grouping" => {
                        ch.stack = match attr(&a, "val") {
                            Some("percentStacked") => Stack::Percent,
                            Some("stacked") => Stack::Sum,
                            _ => Stack::Usual,
                        };
                        if kind == Some(ChartKind::Column) && ch.stack != Stack::Usual {
                            kind = Some(ChartKind::StackedColumn);
                            ch.stack = if ch.stack == Stack::Sum { Stack::Usual } else { ch.stack };
                        }
                    }
                    "marker" if path.last().is_some_and(|p| p == "lineChart") => ch.markers = attr(&a, "val") != Some("0"),
                    "showVal" if inside("dLbls") && attr(&a, "val") != Some("0") => ch.labels = true,
                    "legend" => ch.legend = true,
                    "legendPos" => ch.legend_pos = attr(&a, "val").filter(|v| LEGEND_PLACES.contains(v)).unwrap_or("").to_string(),
                    "majorGridlines" => ch.grid = true,
                    "axPos" if in_axis => side = attr(&a, "val").unwrap_or("").to_string(),
                    "t" | "v" if in_axis && inside("title") && !empty => {
                        let text = r.text_until_end(tag)?;
                        let across = if kind.is_some_and(ChartKind::is_xy) { matches!(side.as_str(), "b" | "t") } else { !inside("valAx") };
                        if across { &mut ch.x_title } else { &mut ch.y_title }.push_str(&text);
                        continue;
                    }
                    "t" if in_title && !empty => {
                        ch.title.push_str(&r.text_until_end("t")?);
                        continue;
                    }
                    // a title taken from a cell
                    "v" if in_title && !empty => {
                        ch.title.push_str(&r.text_until_end("v")?);
                        continue;
                    }
                    _ => {}
                }
                if let Some(s) = ch.series.last_mut().filter(|_| inside("ser")) {
                    let note = ["dLbls", "trendline", "errBars"].iter().any(|t| inside(t));
                    match tag {
                        "noFill" if inside("ln") && !note && !inside("marker") && !inside("dPt") => s.unlined = true,
                        "symbol" if inside("marker") && !note && !inside("dPt") => (s.unmarked, s.symbol) = (attr(&a, "val") == Some("none"), true),
                        "idx" if path.last().is_some_and(|p| p == "dPt") => {
                            if let Some(i) = attr(&a, "val").and_then(|v| v.parse().ok()).filter(|i| *i < 10_000) {
                                s.points.push((i, None));
                            }
                        }
                        "srgbClr" if !note => {
                            let slot = if inside("dPt") {
                                s.points.last_mut().filter(|_| !inside("ln")).map(|p| &mut p.1)
                            } else if inside("marker") {
                                Some(&mut s.marker)
                            } else if inside("ln") {
                                Some(&mut s.line)
                            } else {
                                Some(&mut s.fill)
                            };
                            if let Some(slot) = slot {
                                *slot = slot.or(attr(&a, "val").and_then(|v| u32::from_str_radix(v, 16).ok()).filter(|c| *c <= 0xFF_FFFF));
                            }
                        }
                        "v" if inside("tx") && !empty => {
                            s.name.push_str(&r.text_until_end("v")?);
                            continue;
                        }
                        "f" if !note && !empty => {
                            let slot = if inside("tx") {
                                Some(&mut s.name_at)
                            } else if inside("cat") || inside("xVal") {
                                Some(&mut s.cats)
                            } else if inside("val") || inside("yVal") {
                                Some(&mut s.vals)
                            } else {
                                None
                            };
                            let f = r.text_until_end("f")?;
                            if let Some(slot) = slot {
                                *slot = Some(f);
                            }
                            continue;
                        }
                        _ => {}
                    }
                }
                if !empty {
                    path.push(tag.to_string());
                }
            }
            Event::End(tag) => {
                if let Some(i) = path.iter().rposition(|p| p == tag) {
                    path.truncate(i);
                }
            }
            _ => {}
        }
    }
    let Some(kind) = kind else { return Ok(None) };
    // points only when no series has a line
    let bare = kind == ChartKind::ScatterLine && !ch.series.is_empty() && ch.series.iter().all(|s| s.unlined);
    ch.kind = if bare { ChartKind::Scatter } else { kind };
    for t in [&mut ch.title, &mut ch.x_title, &mut ch.y_title] {
        *t = t.trim().to_string();
    }
    ch.grid |= matches!(kind, ChartKind::Pie | ChartKind::Doughnut);
    Ok(Some(ch))
}

impl RawChart {
    /// The chart on sheet `own`, with what could not be kept. `known` finds a sheet of the file.
    /// Each series of an Excel chart says for itself where its cells are; here they are the lines
    /// (columns, or rows) of one block, so the lines between them are left out by name.
    pub(crate) fn resolve(&self, wb: &Workbook, own: &str, known: &dyn Fn(&str) -> Option<String>) -> (Option<Chart>, Vec<String>) {
        let label = if self.title.is_empty() { "a chart".to_string() } else { format!("chart '{}'", self.title) };
        let mut notes = Vec::new();
        let find = |r: &Option<String>| r.as_deref().and_then(sheet_area).and_then(|(s, a)| Some((known(&s)?, a)));
        let all: Vec<(&RawSeries, String, Area)> = self.series.iter().filter_map(|s| find(&s.vals).map(|(sheet, a)| (s, sheet, a))).collect();
        let Some(sheet) = all.first().map(|s| s.1.clone()) else {
            return (None, vec![format!("{label}: not imported (its data is not a range in this file)")]);
        };
        let xy = self.kind.is_xy();
        let across = |a: &Area| a.r0 == a.r1 && a.c0 < a.c1;
        let by_row = all.iter().any(|s| across(&s.2));
        if by_row && xy {
            return (None, vec![format!("{label}: not imported (a scatter chart of rows)")]);
        }
        // (first line, last line, start, end) of an area, whichever way the series run
        let split = |a: &Area| if by_row { (a.r0, a.r1, a.c0 as u64, a.c1 as u64) } else { (a.c0 as u64, a.c1 as u64, a.r0, a.r1) };
        let mut list: Vec<(u64, u64, u64, &RawSeries)> = Vec::new();
        for (s, on, a) in &all {
            let (line, line1, lo, hi) = split(a);
            if *on == sheet && line == line1 && !list.iter().any(|x| x.0 == line) {
                list.push((line, lo, hi, s));
            }
        }
        if list.len() < self.series.len() {
            notes.push(format!(
                "{label}: {} of {} series not imported (they are on another sheet or not one row or column)",
                self.series.len() - list.len(),
                self.series.len()
            ));
        }
        list.sort_by_key(|s| s.0);
        // every line between two series is listed as not drawn
        let (near, before) = (list.first().map_or(0, |s| s.0) + MAX_CHART_LINES, list.len());
        list.retain(|s| s.0 < near);
        if list.len() < before {
            notes.push(format!("{label}: {} series not imported (more than {MAX_CHART_LINES} rows after the first one)", before - list.len()));
        }
        let (Some(mut first), Some(last)) = (list.first().map(|s| s.0), list.last().map(|s| s.0)) else { return (None, notes) };
        let (mut lo, hi) = list.iter().fold((u64::MAX, 0), |(lo, hi), s| (lo.min(s.1), hi.max(s.2)));
        // names in the cells right before the values belong to the block; others are copied
        let mut named = false;
        let mut names: Vec<String> = Vec::new();
        for &(line, _, _, s) in &list {
            let at = find(&s.name_at);
            let beside = at.as_ref().is_some_and(|(on, a)| {
                let (l0, l1, p0, p1) = split(a);
                *on == sheet && (l0, l1) == (line, line) && p0 == p1 && p0 + 1 == lo
            });
            named |= beside;
            names.push(match at {
                _ if beside => String::new(),
                Some((on, a)) => wb.sheet(&on).map_or_else(String::new, |sh| sh.value(a.start()).display()),
                None => s.name.trim().to_string(),
            });
        }
        let used: HashSet<u64> = list.iter().map(|s| s.0).collect();
        let mut cats = false;
        if let Some((on, a)) = list.iter().find_map(|s| find(&s.3.cats)) {
            // of several levels, the one next to the values
            let (_, line, start, _) = split(&a);
            if on == sheet && line < first && first - line < MAX_CHART_LINES && start == lo {
                (cats, first) = (true, line);
            } else {
                notes.push(format!("{label}: its category labels are not in a column or row before the values and were not kept"));
            }
        }
        let skip: Vec<u64> = (first + cats as u64..=last).filter(|l| !used.contains(l)).collect();
        lo -= named as u64;
        let (from, to) = if by_row {
            (CellCoord::new(first, lo as u32), CellCoord::new(last, hi as u32))
        } else {
            (CellCoord::new(lo, first as u32), CellCoord::new(hi, last as u32))
        };
        let mut ch = Chart::new(self.kind, Area::new(from, to), self.anchor);
        (ch.title, ch.x_title, ch.y_title) = (self.title.clone(), self.x_title.clone(), self.y_title.clone());
        (ch.width, ch.height, ch.stack) = (self.width, self.height, self.stack);
        if self.solid {
            notes.push(format!("{label}: the 3-D look is not kept"));
        }
        (ch.labels, ch.legend, ch.grid, ch.switch_rc) = (self.labels, self.legend, self.grid, by_row);
        let usual = if matches!(self.kind, ChartKind::Pie | ChartKind::Doughnut) { "r" } else { "b" };
        ch.legend_pos = if self.legend_pos == usual { String::new() } else { self.legend_pos.clone() };
        ch.skip = skip;
        if names.iter().any(|s| !s.is_empty()) {
            ch.series_names = names;
        }
        if matches!(self.kind, ChartKind::ScatterLine | ChartKind::Line) {
            let bare = self.kind == ChartKind::Line && !self.markers;
            let marks = list.iter().map(|(.., s)| match (s.unlined, s.unmarked || (bare && !s.symbol)) {
                (true, _) => Mark::Points,
                (_, true) => Mark::Line,
                _ => Mark::Usual,
            });
            ch.marks = marks.collect();
            if ch.marks.iter().all(|m| *m == Mark::Usual) {
                ch.marks.clear();
            }
        }
        let pie = matches!(self.kind, ChartKind::Pie | ChartKind::Doughnut);
        let lined = self.kind == ChartKind::Line || xy;
        let colors: Vec<Option<u32>> = if pie {
            let points = &list[0].3.points;
            let mut slices = vec![None; points.iter().map(|p| p.0 + 1).max().unwrap_or(0)];
            points.iter().for_each(|&(i, c)| slices[i] = c);
            slices
        } else {
            list.iter().map(|(.., s)| if lined { s.line.or(s.marker).or(s.fill) } else { s.fill.or(s.line) }).collect()
        };
        if colors.iter().any(Option::is_some) {
            ch.colors = colors;
        }
        // say where the titles are only when the values do not show it
        let titles = if by_row { (cats, named) } else { (named, cats) };
        if let Some(sh) = wb.sheet(&sheet) {
            let by_names = sh.titled_by_names(ch.data.r0, ch.data.c0, ch.data.c1);
            if Look::chart_shape(&ch, by_names, &|at| sh.value(at)) != titles {
                ch.titles = Some(titles);
            }
        }
        if !sheet.eq_ignore_ascii_case(own) {
            ch.sheet = sheet;
        }
        (Some(ch), notes)
    }
}

// ---- pivot tables ------------------------------------------------------------------------------

fn pivot_item(v: &Value) -> String {
    let (tag, text) = match v {
        Value::Empty => return "<m/>".into(),
        Value::Bool(b) => ("b", (*b as u8).to_string()),
        Value::Error(e) => ("e", e.as_str().to_string()),
        Value::Date(d) => ("d", format!("{}T00:00:00", d.date_only())),
        v if v.is_numeric() => ("n", file_number(v.as_f64().unwrap_or(0.0))),
        other => ("s", other.display()),
    };
    format!(r#"<{tag} v="{}"/>"#, escape_attr(&text))
}

/// The rows and columns of a pivot table as its part lists them.
struct Axes {
    rows: String,
    row_count: usize,
    cols: String,
    col_count: usize,
    titles: usize,
    beside: usize,
}

/// `<i>` elements for lines, each repeated for every value. `place(level, label)` numbers a label
/// among the items of its field; labels shared with the line before are only counted (`r`).
fn items_xml(lines: &[Line], values: usize, place: &dyn Fn(usize, usize) -> usize) -> String {
    let x = |v: usize| if v == 0 { "<x/>".to_string() } else { format!(r#"<x v="{v}"/>"#) };
    let mut out = String::new();
    let mut before: &[usize] = &[];
    for l in lines {
        let same = before.iter().zip(&l.key).take_while(|(a, b)| a == b).count();
        let same = if l.kind == LineKind::Subtotal { l.key.len() - 1 } else { same.min(l.key.len().saturating_sub(1)) };
        let kind = match l.kind {
            LineKind::Subtotal => r#" t="default""#,
            LineKind::Grand => r#" t="grand""#,
            _ => "",
        };
        let own: String = l.key.iter().enumerate().skip(same).map(|(level, k)| x(place(level, *k))).collect();
        let r = |n: usize| if n == 0 { String::new() } else { format!(r#" r="{n}""#) };
        let leaf = l.kind == LineKind::Leaf;
        for k in 0..values {
            let i = if k == 0 { String::new() } else { format!(r#" i="{k}""#) };
            out.push_str(&match () {
                _ if l.kind == LineKind::Grand => format!("<i{kind}{i}><x/></i>"),
                _ if leaf && values > 1 && k > 0 => format!("<i{}{i}>{}</i>", r(l.key.len()), x(k)),
                _ if leaf && values > 1 => format!("<i{}>{own}<x/></i>", r(same)),
                _ => format!("<i{kind}{}{i}>{own}</i>", r(same)),
            });
        }
        before = if matches!(l.kind, LineKind::Subtotal | LineKind::Grand) { &[] } else { &l.key };
    }
    out
}

/// What Excel wants to know about the labels of a cache field: their types, and the least and
/// greatest number or date. It does not open a file where these are missing.
fn item_kinds(labels: &[Value]) -> String {
    let has = |f: &dyn Fn(&Value) -> bool| labels.iter().any(f);
    let date = |v: &Value| matches!(v, Value::Date(_));
    let number = |v: &Value| v.is_numeric() && !matches!(v, Value::Date(_));
    let (blank, dates, numbers) = (has(&Value::is_empty), has(&date), has(&number));
    let text = has(&|v| !v.is_empty() && !date(v) && !number(v));
    let mut x = String::new();
    let mut flag = |name: &str, on: bool| x.push_str(&format!(r#" {name}="{}""#, u8::from(on)));
    if !text && !blank {
        flag("containsSemiMixedTypes", false);
    }
    if dates && !numbers && !text {
        flag("containsNonDate", false);
    }
    if dates {
        flag("containsDate", true);
    }
    if !text && (dates || numbers) {
        flag("containsString", false);
    }
    if blank {
        flag("containsBlank", true);
    }
    if usize::from(text) + usize::from(numbers) + usize::from(dates) > 1 {
        flag("containsMixedTypes", true);
    }
    if numbers {
        flag("containsNumber", true);
        let of = || labels.iter().filter(|v| number(v)).filter_map(Value::as_f64);
        if of().all(|v| v.fract() == 0.0) {
            flag("containsInteger", true);
        }
        let (lo, hi) = of().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
        x.push_str(&format!(r#" minValue="{}" maxValue="{}""#, file_number(lo), file_number(hi)));
    }
    if dates && !text {
        let mut days: Vec<String> = labels.iter().filter_map(|v| if let Value::Date(d) = v { Some(d.date_only().to_string()) } else { None }).collect();
        days.sort();
        if let (Some(lo), Some(hi)) = (days.first(), days.last()) {
            x.push_str(&format!(r#" minDate="{lo}T00:00:00" maxDate="{hi}T00:00:00""#));
        }
    }
    x
}

/// Tells Excel that nothing stands above the names of several values.
const HIDE_VALUES_ROW: &str = concat!(
    r#"<extLst><ext uri="{962EF5D1-5CA2-4c93-8EF4-DBF5C05439D2}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main">"#,
    r#"<x14:pivotTableDefinition hideValuesRow="1"/></ext></extLst>"#
);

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
    pub(crate) fn add(&mut self, wb: &Workbook, p: &PivotTable, secret: &SecretResults) -> Result<String, String> {
        let src = wb.sheet(&p.source_sheet).ok_or_else(|| format!("pivot '{}': source sheet '{}' is missing", p.name, p.source_sheet))?;
        let (a, b) = (p.source.start(), p.source.end());
        // the file would hold a copy of every source cell
        if (a.col..=b.col).any(|c| src.is_encrypted(c)) || secret.any_in(src, a, b) {
            return Err(format!("pivot '{}' reads an encrypted column and was written as values", p.name));
        }
        if p.names_as_titles {
            // only when the names were not written as a row: Excel needs one
            return Err(format!("pivot '{}' has no title row to read and was written as values", p.name));
        }
        let n = self.count + 1;
        let width = (b.col - a.col + 1) as usize;
        let more = &p.more;
        // the fields whose labels the parts list by number
        let sides: Vec<u32> = p.row_fields().into_iter().chain(more.cols.iter().copied()).chain(more.pages.iter().map(|x| x.0)).collect();
        let listed = |c: u32| sides.contains(&c) || more.hidden.iter().any(|h| h.0 == c);
        let mut labels: Vec<Vec<Value>> = vec![Vec::new(); width];
        let measures = p.measures();
        let mut lookup: Vec<HashMap<String, usize>> = vec![HashMap::new(); width];
        let mut items: Vec<Vec<String>> = vec![Vec::new(); width];
        let mut records = String::new();
        for r in a.row + 1..=b.row {
            records.push_str("<r>");
            for c in a.col..=b.col {
                let i = (c - a.col) as usize;
                let v = src.value(CellCoord::new(r, c));
                let item = pivot_item(&v);
                let k = match lookup[i].get(&item) {
                    Some(k) => *k,
                    None => {
                        lookup[i].insert(item.clone(), items[i].len());
                        items[i].push(item);
                        labels[i].push(v);
                        items[i].len() - 1
                    }
                };
                if listed(c) {
                    records.push_str(&format!(r#"<x v="{k}"/>"#));
                } else {
                    records.push_str(&items[i][k]);
                }
            }
            records.push_str("</r>");
        }
        // the items of a field in the order shown: as the records come for a plain table
        let order: Vec<Vec<usize>> = labels
            .iter()
            .zip(a.col..)
            .map(|(l, c)| {
                let mut o: Vec<usize> = (0..l.len()).collect();
                if !p.is_plain() {
                    let by = p.sorter(c);
                    o.sort_by(|x, y| by(&l[*x], &l[*y]));
                }
                o
            })
            .collect();
        let hidden = |c: u32, v: &Value| more.hidden.iter().any(|h| h.0 == c && h.1.eq_ignore_ascii_case(&label_text(v)));
        let tabular = if more.tabular { r#" compact="0" outline="0""# } else { "" };
        let (mut fields, mut cache_fields) = (String::new(), String::new());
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
            let group = listed(c);
            cache_fields.push_str(&format!(
                r#"<cacheField numFmtId="0" name="{}"><sharedItems{}{}>"#,
                escape_attr(&name),
                item_kinds(&labels[(c - a.col) as usize]),
                if group { format!(r#" count="{}""#, values.len()) } else { String::new() }
            ));
            if group {
                for v in values {
                    cache_fields.push_str(v);
                }
            }
            cache_fields.push_str("</sharedItems></cacheField>");
            if group {
                let i = (c - a.col) as usize;
                let axis = match () {
                    _ if more.cols.contains(&c) => r#" axis="axisCol""#,
                    _ if more.pages.iter().any(|x| x.0 == c) => r#" axis="axisPage""#,
                    _ if sides.contains(&c) => r#" axis="axisRow""#,
                    _ => "",
                };
                let no_total = if more.no_subtotals { r#" defaultSubtotal="0""# } else { "" };
                let value = if measures.iter().any(|m| m.col == c) { r#" dataField="1""# } else { "" };
                let total = usize::from(!more.no_subtotals);
                let sort = match p.order_of(c) {
                    Some(PivotOrder::Ascending) => r#" sortType="ascending""#,
                    Some(PivotOrder::Descending) => r#" sortType="descending""#,
                    Some(PivotOrder::Value { falling, .. }) => [r#" sortType="ascending""#, r#" sortType="descending""#][usize::from(*falling)],
                    _ => "",
                };
                fields.push_str(&format!(r#"<pivotField{axis}{value}{tabular} showAll="0"{sort}{no_total}><items count="{}">"#, values.len() + total));
                for x in &order[i] {
                    fields.push_str(&format!(r#"<item{} x="{x}"/>"#, if hidden(c, &labels[i][*x]) { r#" h="1""# } else { "" }));
                }
                fields.push_str(if total == 1 { r#"<item t="default"/></items>"# } else { "</items>" });
                if let Some(PivotOrder::Value { measure, .. }) = p.order_of(c) {
                    fields.push_str(&format!(r#"<autoSortScope><pivotArea dataOnly="0" outline="0" fieldPosition="0"><references count="1"><reference field="4294967294" count="1" selected="0"><x v="{measure}"/></reference></references></pivotArea></autoSortScope>"#));
                }
                fields.push_str("</pivotField>");
            } else if measures.iter().any(|m| m.col == c) {
                fields.push_str(&format!(r#"<pivotField dataField="1"{tabular} showAll="0"/>"#));
            } else {
                fields.push_str(&format!(r#"<pivotField{tabular} showAll="0"/>"#));
            }
        }
        let rows = b.row - a.row;
        // where each label of the table is among the items of its field
        let place = |c: u32, v: &Value| {
            let i = (c - a.col) as usize;
            let k = labels[i].iter().position(|l| l == v);
            k.and_then(|k| order[i].iter().position(|o| *o == k)).unwrap_or(0)
        };
        let (shown, axes) = if p.is_plain() {
            let c = p.group_col;
            let lines = order[(c - a.col) as usize].iter().map(|k| Line { key: vec![*k], kind: LineKind::Leaf });
            let lines: Vec<Line> = lines.chain([Line { key: Vec::new(), kind: LineKind::Grand }]).collect();
            let size = (lines.len() as u64, 1);
            let axes = Axes { rows: items_xml(&lines, 1, &|_, k| k), row_count: lines.len(), cols: "<i/>".into(), col_count: 1, titles: 1, beside: 1 };
            (size, axes)
        } else {
            let cube = wb.pivot_cube(p)?;
            let (row, col) = (cube.row_lines(p), cube.col_lines(p));
            let at = |side: &Side, level: usize, k: usize| place(side.fields[level], &side.labels[level][k]);
            let values = measures.len();
            let plain_cols = cube.cols.fields.is_empty();
            let cols = match (plain_cols, values) {
                (true, 1) => "<i/>".to_string(),
                (true, _) => (0..values).map(|k| if k == 0 { "<i><x/></i>".to_string() } else { format!(r#"<i i="{k}"><x v="{k}"/></i>"#) }).collect(),
                _ => items_xml(&col, values, &|level, k| at(&cube.cols, level, k)),
            };
            let axes = Axes {
                rows: items_xml(&row, 1, &|level, k| at(&cube.rows, level, k)),
                row_count: row.len(),
                cols,
                col_count: col.len() * values,
                // Excel puts another title above the names of several values
                titles: match (plain_cols, p.output.r1 - p.output.r0 + 1 == row.len() as u64 + 2) {
                    (true, above) => 1 + usize::from(above && values > 1),
                    _ => 1 + cube.cols.fields.len() + usize::from(values > 1),
                },
                beside: if more.tabular { cube.rows.fields.len() } else { 1 },
            };
            ((row.len() as u64, (col.len() * values) as u32), axes)
        };
        let start = p.output.start();
        let end = CellCoord::new(start.row + axes.titles as u64 + shown.0 - 1, start.col + axes.beside as u32 + shown.1 - 1);
        // tables of Excel 2007 have another title above the names of several values
        let version = if more.cols.is_empty() && measures.len() > 1 && axes.titles == 1 { 6 } else { 3 };
        let field = |c: u32| c - a.col;
        let pages = if more.pages.is_empty() { String::new() } else { format!(r#" rowPageCount="{}" colPageCount="1""#, more.pages.len()) };
        let loc = format!(
            r#"<location ref="{}:{}" firstHeaderRow="{}" firstDataRow="{}" firstDataCol="{}"{pages}/>"#,
            start.to_a1(),
            end.to_a1(),
            u8::from(version == 3),
            axes.titles,
            axes.beside
        );
        let list = |tag: &str, inside: Vec<String>| match inside.len() {
            0 => String::new(),
            n => format!(r#"<{tag} count="{n}">{}</{tag}>"#, inside.concat()),
        };
        let x = |v: i64| format!(r#"<field x="{v}"/>"#);
        let mut across: Vec<String> = more.cols.iter().map(|c| x(field(*c) as i64)).collect();
        if measures.len() > 1 {
            across.push(x(-2));
        }
        let page = |(c, only): &(u32, Option<String>)| {
            let i = field(*c) as usize;
            let k = only.as_ref().and_then(|only| order[i].iter().position(|o| label_text(&labels[i][*o]).eq_ignore_ascii_case(only)));
            format!(r#"<pageField fld="{i}"{} hier="-1"/>"#, k.map_or(String::new(), |k| format!(r#" item="{k}""#)))
        };
        let measure = |m: &PivotValue| {
            let op = if m.op == PivotOp::Sum { String::new() } else { format!(r#" subtotal="{}""#, m.op.excel_name()) };
            format!(r#"<dataField name="{}" fld="{}"{op} baseField="0" baseItem="0"/>"#, escape_attr(&m.caption), field(m.col))
        };
        let body = [
            loc,
            format!(r#"<pivotFields count="{width}">{fields}</pivotFields>"#),
            list("rowFields", p.row_fields().into_iter().map(|c| x(field(c) as i64)).collect()),
            format!(r#"<rowItems count="{}">{}</rowItems>"#, axes.row_count, axes.rows),
            list("colFields", across),
            format!(r#"<colItems count="{}">{}</colItems>"#, axes.col_count, axes.cols),
            list("pageFields", more.pages.iter().map(page).collect()),
            list("dataFields", measures.iter().map(measure).collect()),
        ]
        .concat();
        let mut layout = if more.tabular { r#" compact="0" compactData="0""# } else { r#" outline="1" outlineData="1""# }.to_string();
        for (off, name) in [(more.no_total_row, "rowGrandTotals"), (more.no_total_col, "colGrandTotals")] {
            if off {
                layout.push_str(&format!(r#" {name}="0""#));
            }
        }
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
                    r#"{}<pivotCacheDefinition{} xmlns:r="{}" r:id="records" minRefreshableVersion="3" createdVersion="{}" refreshedVersion="6" recordCount="{}">"#,
                    r#"<cacheSource type="worksheet"><worksheetSource ref="{}:{}" sheet="{}"/></cacheSource><cacheFields count="{}">{}</cacheFields></pivotCacheDefinition>"#
                ),
                XML_HEAD,
                ns,
                RELS_NS,
                version,
                rows,
                a.to_a1(),
                b.to_a1(),
                escape_attr(&p.source_sheet),
                width,
                cache_fields
            ),
        );
        let table_file = part(
            "pivotTables",
            "pivotTable",
            format!(
                concat!(
                    r#"{}<pivotTableDefinition{} name="{}" cacheId="{}" dataCaption="값" createdVersion="{}" updatedVersion="{}"{}>{}"#,
                    r#"<pivotTableStyleInfo name="PivotStyleLight16" showRowHeaders="1" showColHeaders="1"/>{}</pivotTableDefinition>"#
                ),
                XML_HEAD,
                ns,
                escape(&p.name, true),
                n,
                version,
                version,
                layout,
                body,
                if version == 6 { HIDE_VALUES_ROW } else { "" }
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

/// A pivot table as read from its part.
pub(crate) struct RawPivot {
    /// its source sheet as named in the file; the fields are counted from the source's first column
    pub table: PivotTable,
    /// the name of the table or area it reads, when the file gives that instead of cells
    pub source_name: Option<String>,
}

impl RawPivot {
    /// Puts the fields on the columns of the source; false when it has too few.
    pub(crate) fn place(&mut self, sheet: String, source: Area) -> bool {
        let width = source.c1 - source.c0 + 1;
        self.table.source_sheet = sheet;
        self.table.source = source;
        let fits = source.r1 > source.r0 && self.table.fields().iter().all(|c| *c < width);
        self.table.fields_mut().into_iter().for_each(|c| *c += source.c0);
        fits
    }
}

/// A field of a pivot table: which of the cache's labels its items are, and those left out.
#[derive(Default)]
struct RawField {
    items: Vec<Option<usize>>,
    hidden: Vec<usize>,
    /// by its labels
    sort: Option<PivotOrder>,
    tabular: bool,
    no_total: bool,
}

/// The value an `autoSortScope` sorts by; None when it is that of one column or row only.
fn sort_measure(scope: &Node) -> Option<usize> {
    let of = scope.item("pivotArea")?.item("references")?;
    match &of.items[..] {
        [one] if one.attr("field") == Some("4294967294") => one.item("x")?.attr("v")?.parse().ok(),
        _ => None,
    }
}

/// A pivot table part as this app's live pivot; None when its layout has no equivalent here
/// (values on rows, label filters, grouped dates, calculated fields, values shown as a share ...).
pub(crate) fn read_pivot(x: &Xlsx, table: &str) -> Result<Option<RawPivot>, String> {
    let Some(text) = x.text(table)? else { return Ok(None) };
    let mut name = String::new();
    let mut output: Option<Area> = None;
    let mut fields: Vec<RawField> = Vec::new();
    let (mut rows, mut cols, mut pages, mut values) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut more = PivotMore::default();
    let mut supported = true;
    let mut section = "";
    let mut r = Reader::new(&text);
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("pivotTableDefinition", a, _) => {
                name = attr(&a, "name").unwrap_or("").to_string();
                more.no_total_row = off(&a, "rowGrandTotals");
                more.no_total_col = off(&a, "colGrandTotals");
            }
            Event::Start("location", a, _) => output = attr(&a, "ref").and_then(xlsx_style::area_ref),
            Event::Start("pivotField", a, _) => {
                let sort = match attr(&a, "sortType") {
                    Some("ascending") => Some(PivotOrder::Ascending),
                    Some("descending") => Some(PivotOrder::Descending),
                    _ => None,
                };
                fields.push(RawField { sort, tabular: off(&a, "compact"), no_total: off(&a, "defaultSubtotal"), ..Default::default() });
            }
            Event::Start("autoSortScope", a, empty) => {
                let scope = read_node(&mut r, "autoSortScope", &a, empty)?;
                if let Some(f) = fields.last_mut() {
                    let falling = f.sort == Some(PivotOrder::Descending);
                    f.sort = sort_measure(&scope).map(|measure| PivotOrder::Value { falling, measure });
                }
            }
            Event::Start("item", a, _) => {
                let Some(f) = fields.last_mut() else { continue };
                let shared = attr(&a, "x").and_then(|v| v.parse::<usize>().ok());
                f.items.push(shared);
                if matches!(attr(&a, "h"), Some("1" | "true")) {
                    f.hidden.extend(shared);
                }
            }
            Event::Start("rowFields", _, false) => section = "rows",
            Event::Start("colFields", _, false) => section = "cols",
            Event::End("rowFields" | "colFields") => section = "",
            Event::Start("field", a, _) if !section.is_empty() => {
                let c = attr(&a, "x").and_then(|v| v.parse::<i64>().ok()).unwrap_or(-1);
                match (section, u32::try_from(c)) {
                    ("rows", Ok(c)) => rows.push(c),
                    ("cols", Ok(c)) => cols.push(c),
                    // the values side by side are the usual place for them
                    ("cols", _) => {}
                    _ => supported = false,
                }
            }
            Event::Start("pageField", a, _) => {
                let num = |k: &str| attr(&a, k).and_then(|v| v.parse::<u32>().ok());
                pages.push((num("fld").unwrap_or(u32::MAX), num("item")));
            }
            Event::Start("filters" | "calculatedItem" | "calculatedMember", _, _) => supported = false,
            Event::Start("dataField", a, _) => {
                let op = attr(&a, "subtotal").unwrap_or("sum");
                let op = PivotOp::ALL.into_iter().find(|o| o.excel_name() == op);
                supported &= op.is_some() && attr(&a, "showDataAs").is_none_or(|v| v == "normal");
                values.push(PivotValue {
                    col: attr(&a, "fld").and_then(|v| v.parse().ok()).unwrap_or(u32::MAX),
                    op: op.unwrap_or_default(),
                    caption: from_file_text(attr(&a, "name").unwrap_or("")),
                });
            }
            _ => {}
        }
    }
    let mut source: Option<(Option<String>, String, Area)> = None;
    // the labels of each field of the cache; None for a field that is not a column of the source
    let mut shared: Vec<Option<Vec<String>>> = Vec::new();
    for cache in rels_of(x, table)?.iter().filter(|r| r.ty.ends_with("/pivotCacheDefinition")) {
        let Some(ct) = x.text(&cache.target)? else { continue };
        let mut r = Reader::new(&ct);
        let mut in_items = false;
        while let Some(ev) = r.next() {
            match ev? {
                Event::Start("worksheetSource", a, _) if attr(&a, "id").is_none() => {
                    let sheet = from_file_text(attr(&a, "sheet").unwrap_or(""));
                    source = match (attr(&a, "ref").and_then(xlsx_style::area_ref), attr(&a, "name")) {
                        (Some(area), _) if !sheet.is_empty() => Some((None, sheet, area)),
                        (_, Some(n)) => Some((Some(n.to_string()), sheet, Area::default())),
                        _ => None,
                    };
                }
                Event::Start("cacheField", a, _) => {
                    let own = attr(&a, "formula").is_none() && !off(&a, "databaseField");
                    shared.push(own.then(Vec::new));
                }
                Event::Start("fieldGroup", _, _) => {
                    if let Some(f) = shared.last_mut() {
                        *f = None;
                    }
                }
                Event::Start("sharedItems", _, empty) => in_items = !empty,
                Event::End("sharedItems") => in_items = false,
                Event::Start(tag @ ("s" | "n" | "d" | "b" | "e" | "m"), a, _) if in_items => {
                    if let Some(Some(f)) = shared.last_mut() {
                        f.push(cache_label(tag, attr(&a, "v").unwrap_or("")));
                    }
                }
                _ => {}
            }
        }
    }
    let (Some(output), Some((source_name, source_sheet, source))) = (output, source) else { return Ok(None) };
    let label = |c: u32, k: usize| shared.get(c as usize)?.as_ref()?.get(k).cloned();
    for c in rows.iter().chain(&cols).copied().chain(pages.iter().map(|p| p.0)).chain(values.iter().map(|v| v.col)) {
        // a grouped, calculated or missing field
        supported &= matches!(shared.get(c as usize), Some(Some(_)));
    }
    for (c, f) in fields.iter().enumerate() {
        more.hidden.extend(f.hidden.iter().filter_map(|k| Some((c as u32, label(c as u32, *k)?))));
    }
    for (c, item) in pages {
        let only = item.and_then(|i| fields.get(c as usize)?.items.get(i as usize).copied().flatten()).and_then(|k| label(c, k));
        more.pages.push((c, only));
    }
    let (Some(&group_col), Some(first)) = (rows.first(), values.first().cloned()) else { return Ok(None) };
    if !supported {
        return Ok(None);
    }
    let outer = fields.get(group_col as usize);
    more.rows = rows[1..].to_vec();
    more.tabular = !more.rows.is_empty() && outer.is_some_and(|f| f.tabular);
    more.no_subtotals = (!more.rows.is_empty() || cols.len() > 1) && outer.is_some_and(|f| f.no_total);
    more.cols = cols;
    more.values = values[1..].to_vec();
    // a table of this app that says nothing else shows its labels as the records bring them
    let plain = more == PivotMore::default();
    let sides: Vec<u32> = std::iter::once(group_col).chain(more.rows.iter().chain(&more.cols).copied()).chain(more.pages.iter().map(|x| x.0)).collect();
    for c in sides {
        let Some(f) = fields.get_mut(c as usize) else { continue };
        let shown: Vec<usize> = f.items.iter().filter_map(|i| *i).collect();
        let texts: Vec<String> = shown.iter().filter_map(|k| label(c, *k)).collect();
        let rising = |l: &[String]| l.windows(2).all(|w| label_order(&label_value(&w[0]), &label_value(&w[1])).is_le());
        let usual = if plain { shown.is_sorted() } else { rising(&texts) };
        let order = f.sort.take().or_else(|| (!usual).then_some(PivotOrder::Listed(texts)));
        more.orders.extend(order.map(|o| (c, o)));
    }
    let table =
        PivotTable { name, source_sheet, source, names_as_titles: false, output, group_col, value_col: first.col, op: first.op, caption: first.caption, more };
    Ok(Some(RawPivot { table, source_name }))
}

fn off(a: &[(&str, String)], key: &str) -> bool {
    matches!(attr(a, key), Some("0" | "false"))
}

/// What a label was, as far as its text tells.
fn label_value(text: &str) -> Value {
    if text == label_text(&Value::Empty) {
        Value::Empty
    } else {
        parse_input(text)
    }
}

/// A label of the cache as the table shows it.
fn cache_label(tag: &str, v: &str) -> String {
    label_text(&match tag {
        "m" => Value::Empty,
        "n" => parse_input(v),
        "d" => parse_input(v.trim_end_matches("T00:00:00")),
        "b" => Value::Bool(v == "1" || v == "true"),
        _ => Value::text(from_file_text(v)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn criteria_become_rules_and_back() {
        let mut styles = StyleSheet::new(Default::default());
        let area = Area::new(CellCoord::new(1, 1), CellCoord::new(9, 1));
        let st = CellStyle { bold: true, fill_color: Some(0x00FF00), ..Default::default() };
        let rules = vec![
            CondRule::highlight(area, ">=1000|<0", st.clone()),
            CondRule::highlight(area, "*역*", st.clone()),
            CondRule { kind: CondKind::Formula, criterion: "=B2>A2".into(), ..CondRule::highlight(area, "", st.clone()) },
        ];
        let x = cond_xml(&rules, &mut styles, &|f, _| f.to_string());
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
        // Excel lists the rule that wins first; here it is the last one
        let crits: Vec<&str> = back.iter().map(|r| r.criterion.as_str()).collect();
        assert_eq!(crits, ["=B2>A2", "*역*", ">=1000", "<0"]);
        assert_eq!(back[0].kind, CondKind::Formula);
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
        let mut wb = Workbook::empty();
        let si = wb.add_sheet("Sales's").unwrap();
        wb.add_sheet("Board").unwrap();
        wb.sheets_mut()[si] = sh;
        let sh = &wb.sheets()[si];
        let known = |s: &str| wb.sheet(s).map(|s| s.name.clone());
        let trip = |ch: &Chart, own: &str| {
            let x = chart_xml(ch, sh, &|_| false);
            let (back, notes) = parse_chart(&x).unwrap().unwrap().resolve(&wb, own, &known);
            assert!(notes.is_empty(), "{notes:?}");
            let mut back = back.unwrap();
            back.anchor = ch.anchor;
            (x, back)
        };
        let (x, back) = trip(&ch, "Sales's");
        assert!(x.contains("&apos;Sales&apos;&apos;s&apos;!$B$2:$B$4") || x.contains("'Sales''s'!$B$2:$B$4"), "{x}");
        // what a viewer shows without reading the cells
        assert!(x.contains(r#"<c:ptCount val="3"/><c:pt idx="0"><c:v>11</c:v></c:pt>"#), "{x}");
        assert!(x.contains("<c:v>2월</c:v>") && x.contains(r#"<c:invertIfNegative val="0"/>"#));
        assert_eq!(back, ch);
        assert!(drawing_xml(&[&ch]).contains("<xdr:col>4</xdr:col>"));

        // one of the two series, in its own colour, legend on top, seen from another sheet
        let picked = Chart { skip: vec![1], colors: vec![Some(0x1F4E79)], legend: true, legend_pos: "t".into(), sheet: "Sales's".into(), ..ch.clone() };
        let (x, back) = trip(&picked, "Board");
        assert_eq!((x.matches("<c:ser>").count(), x.contains("$C$2:$C$4"), x.contains("$B$2")), (1, true, false));
        assert!(x.contains("1F4E79") && x.contains(r#"<c:legendPos val="t"/>"#));
        assert_eq!(back, picked);
        // series in rows, slices of a doughnut, lines, points
        for kind in [ChartKind::Line, ChartKind::Area, ChartKind::Bar] {
            let rows = Chart { kind, switch_rc: true, skip: vec![2], colors: vec![None, Some(0xC00000)], ..ch.clone() };
            let (x, back) = trip(&rows, "Sales's");
            assert!(x.contains("$B$4:$C$4") && !x.contains("$B$3:$C$3"), "{x}");
            assert_eq!(back, rows);
        }
        // points and lines side by side, and titles on the axes
        for marks in [vec![Mark::Points, Mark::Line], vec![Mark::Both, Mark::Points], vec![Mark::Line, Mark::Both]] {
            let mixed = Chart { kind: ChartKind::ScatterLine, marks, x_title: "시간 <s>".into(), y_title: "값 & 단위".into(), ..ch.clone() };
            let (_, back) = trip(&mixed, "Sales's");
            assert_eq!((back.x_title.as_str(), back.y_title.as_str(), back.title.as_str()), ("시간 <s>", "값 & 단위", "매출"));
            assert_eq!((0..2).map(|i| back.drawn(i)).collect::<Vec<_>>(), (0..2).map(|i| mixed.drawn(i)).collect::<Vec<_>>());
        }
        // a line chart without points keeps to it, also when only the chart says so
        let plain = Chart { kind: ChartKind::Line, marks: vec![Mark::Line, Mark::Usual], ..ch.clone() };
        let (x, back) = trip(&plain, "Sales's");
        assert_eq!((x.matches(r#"<c:symbol val="none"/>"#).count(), &back), (1, &plain));
        let ring = Chart {
            kind: ChartKind::Doughnut,
            data: Area::new(CellCoord::new(0, 0), CellCoord::new(3, 1)),
            colors: vec![Some(1), None, Some(0xABCDEF)],
            ..ch.clone()
        };
        let (x, back) = trip(&ring, "Sales's");
        assert!(x.matches("<c:dPt>").count() == 2 && !x.contains("invertIfNegative"));
        assert_eq!(back, Chart { grid: back.grid, ..ring });
        // series far apart: the near one is kept, and the rest does not keep the app busy
        let far = |row: u64| RawSeries { vals: Some(format!("'Sales''s'!$B${row}:$C${row}")), ..Default::default() };
        let mut raw = parse_chart(&chart_xml(&ch, sh, &|_| false)).unwrap().unwrap();
        raw.series = vec![far(1_000_000), far(2), far(19_000)];
        let (c, notes) = raw.resolve(&wb, "Board", &known);
        let c = c.unwrap();
        assert_eq!((c.data.r0, c.data.r1, c.lines(false, false)), (1, 18_999, vec![1, 18_999]));
        assert!(notes.len() == 1 && notes[0].contains("1 series not imported"), "{notes:?}");
        // a cell that is not exported leaves nothing in the chart either
        let x = chart_xml(&ch, sh, &|at| at.col == 2);
        assert!(x.contains("<c:v>11</c:v>") && !x.contains("<c:v>12</c:v>") && !x.contains("<c:v>B</c:v>"), "{x}");
    }

    #[test]
    fn scales_with_their_own_points_read_back() {
        let area = Area::new(CellCoord::new(0, 0), CellCoord::new(9, 0));
        let bar = CondRule {
            kind: CondKind::DataBar,
            low_color: 0x638EC6,
            ends: ScaleEnds { low: Some(ScalePoint::Number(0.0)), mid: None, high: Some(ScalePoint::Percentile(90.0)) },
            ..CondRule::highlight(area, "", CellStyle { fill_color: Some(0x638EC6), ..Default::default() })
        };
        let scale = CondRule {
            kind: CondKind::ColorScale,
            low_color: 0xF8696B,
            mid_color: Some(0xFFEB84),
            ends: ScaleEnds { mid: Some(ScalePoint::Percent(30.0)), ..Default::default() },
            ..bar.clone()
        };
        let mut styles = StyleSheet::new(Default::default());
        for rule in [bar, scale] {
            let x = cond_xml(std::slice::from_ref(&rule), &mut styles, &|f, _| f.to_string());
            let mut r = Reader::new(&x);
            let back = loop {
                if let Event::Start("cfRule", a, empty) = r.next().unwrap().unwrap() {
                    let c = read_cf_rule(&mut r, &a, empty).unwrap();
                    break cond_rules_from(&c, &[area], &[]).unwrap();
                }
            };
            assert_eq!(back, vec![rule], "{x}");
        }
        let arrows = IconRule { reverse: true, ..IconRule::new(icon_set("3Arrows").unwrap()) };
        let numbers = vec![(ScalePoint::Number(-2.5), false), (ScalePoint::Percentile(80.0), true)];
        for icons in [arrows.clone(), IconRule { from: numbers, only_icon: true, reverse: false, set: "3Stars".into() }] {
            let rule = CondRule::icons(area, icons);
            let newer = is_newer(&rule);
            let x = cond_xml(std::slice::from_ref(&rule), &mut styles, &|f, _| f.to_string()) + &cond_ext_xml(std::slice::from_ref(&rule));
            assert_eq!(newer, x.contains("x14:") && !x.contains("<cfRule"), "{x}");
            let mut r = Reader::new(&x);
            let back = loop {
                if let Event::Start("cfRule", a, empty) = r.next().unwrap().unwrap() {
                    break cond_rules_from(&read_cf_rule(&mut r, &a, empty).unwrap(), &[area], &[]).unwrap();
                }
            };
            assert_eq!(back, vec![rule], "{x}");
        }
        assert_eq!(scale_point("autoMin", ""), Some(ScalePoint::Min));
        assert_eq!(scale_point("formula", "$A$1"), None);
    }
}
