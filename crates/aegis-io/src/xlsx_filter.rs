//! `autoFilter` of a sheet or a table: its conditions, and the colours they refer to by the number
//! of a differential format.

use crate::xlsx_style::{color_of, StyleSheet};
use crate::xml::{attr, escape, Event, Reader};
use aegis_core::autofilter::{has_condition, held_node, AutoFilter, Held};
use aegis_core::keep::Node;
use aegis_core::present::Area;
use aegis_core::table::Table;
use aegis_core::Sheet;

/// The colour each `dxf` stands for in a `colorFilter`, as `RRGGBB` or `none`.
pub(crate) fn filter_colours(styles: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    let mut r = Reader::new(styles);
    let (mut in_dxfs, mut in_fill, mut plain) = (false, false, false);
    while let Some(ev) = r.next() {
        match ev? {
            Event::Start("dxfs", _, empty) => in_dxfs = !empty,
            Event::End("dxfs") => in_dxfs = false,
            Event::Start("dxf", ..) if in_dxfs => out.push("none".into()),
            Event::Start("fill", _, empty) if in_dxfs => in_fill = !empty,
            Event::End("fill") => in_fill = false,
            Event::Start("patternFill", a, _) if in_fill => plain = attr(&a, "patternType") != Some("none"),
            // Excel has the colour in front; other programs write the back only, as for a condition
            Event::Start(e @ ("fgColor" | "bgColor"), a, _) if in_fill && plain => {
                if let (Some(c), Some(last)) = (color_of(&a), out.last_mut()) {
                    if e == "fgColor" || last == "none" {
                        *last = format!("{c:06X}");
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// The conditions of an `autoFilter` whose first column is `c0`.
pub(crate) fn conditions(node: &Node, c0: u32, colours: &[String]) -> Held {
    let mut out = Held::new();
    for n in node.items.iter().filter(|n| has_condition(n)) {
        let Some(id) = n.attr("colId").and_then(|v| v.parse::<u32>().ok()).filter(|i| *i < 16_384) else { continue };
        let mut n = n.clone();
        n.items.retain(|i| i.name != "extLst");
        for part in n.items.iter_mut().filter(|p| p.name == "colorFilter") {
            let colour = part.attr("dxfId").and_then(|v| v.parse::<usize>().ok()).and_then(|i| colours.get(i)).cloned();
            part.attrs.retain(|(k, _)| k != "dxfId");
            part.attrs.push(("colour".into(), colour.unwrap_or_else(|| "none".into())));
        }
        out.insert(c0 + id, n);
    }
    out
}

fn node_xml(n: &Node, styles: &mut StyleSheet) -> String {
    let mut attrs = String::new();
    for (k, v) in &n.attrs {
        if n.name == "colorFilter" && k == "colour" {
            attrs.push_str(&format!(r#" dxfId="{}""#, styles.filter_dxf(u32::from_str_radix(v, 16).ok())));
        } else {
            attrs.push_str(&format!(r#" {k}="{}""#, escape(v, true)));
        }
    }
    if n.items.is_empty() && n.text.is_empty() {
        return format!("<{}{attrs}/>", n.name);
    }
    let inside: String = n.items.iter().map(|i| node_xml(i, styles)).collect();
    format!("<{0}{attrs}>{inside}{1}</{0}>", n.name, escape(&n.text, false))
}

fn filter_xml(area: Area, columns: &[Node], styles: &mut StyleSheet) -> String {
    if columns.is_empty() {
        return format!(r#"<autoFilter ref="{}"/>"#, area.label());
    }
    let inside: String = columns.iter().map(|n| node_xml(n, styles)).collect();
    format!(r#"<autoFilter ref="{}">{inside}</autoFilter>"#, area.label())
}

/// The cells of a filter now, titles included.
pub(crate) fn area_of(sh: &Sheet, f: &AutoFilter) -> Area {
    Area { r0: f.header_row, c0: f.c0, r1: sh.filter_end(f), c1: f.c1 }
}

/// Whether the sheet's filter is the one of the table `t`.
pub(crate) fn is_of(f: &AutoFilter, t: &Table) -> bool {
    t.header && t.filter && !f.names_as_titles && f.header_row == t.area.r0 && f.c0 >= t.area.c0 && f.c1 <= t.area.c1
}

/// The `autoFilter` of a sheet.
pub(crate) fn sheet_filter(sh: &Sheet, f: &AutoFilter, styles: &mut StyleSheet) -> String {
    filter_xml(area_of(sh, f), &sh.filter_nodes(f, f.c0), styles)
}

/// The `autoFilter` of a table; `own` is the filter of its sheet.
pub(crate) fn table_filter(sh: &Sheet, t: &Table, own: Option<&AutoFilter>, styles: &mut StyleSheet) -> String {
    let columns = match own.filter(|f| is_of(f, t)) {
        Some(f) => sh.filter_nodes(f, t.area.c0),
        None => t.held.iter().map(|(c, n)| held_node(n, *c, t.area.c0)).collect(),
    };
    filter_xml(Area { r1: t.body_end(), ..t.area }, &columns, styles)
}
