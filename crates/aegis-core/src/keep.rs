//! What an .xlsx file says that AegisSheet itself does not use: outlines, text in several formats,
//! links inside the workbook, the rules for input it does not check and sparklines. It is kept with
//! the sheet, follows inserted and deleted rows and columns, and goes back into Excel files.

use crate::formula::rewrite::{shift_line, Axis, LAST_COL, LAST_ROW};
use crate::json::Json;
use crate::present::{shift_coord, Area, CellStyle};
use crate::value::CellCoord;
use std::collections::BTreeMap;

/// An element with its attributes, without the prefixes of their names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub items: Vec<Node>,
}

/// The character a `_xHHHH_` at the start of `s` stands for in the strings of an .xlsx file.
fn escaped_char(s: &str) -> Option<char> {
    let hex = s.strip_prefix("_x")?.get(..5)?.strip_suffix('_')?;
    let digits = hex.bytes().all(|b| b.is_ascii_hexdigit());
    u32::from_str_radix(hex, 16).ok().filter(|_| digits).and_then(char::from_u32)
}

/// What a string of an .xlsx file says: `_x000a_` is a line break, `_x005F_` an underscore.
pub fn from_file_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find("_x") {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        match escaped_char(rest) {
            Some(c) => {
                out.push(c);
                rest = &rest[7..];
            }
            None => {
                out.push('_');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// `s` as a string of an .xlsx file; an attribute (`attr`) has no line breaks or tabs of its own.
pub fn to_file_text(s: &str, attr: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        match c {
            '_' if escaped_char(&s[i..]).is_some() => out.push_str("_x005F_"),
            '\r' => out.push_str("_x000D_"),
            '\n' if attr => out.push_str("_x000a_"),
            '\t' if attr => out.push_str("_x0009_"),
            c => out.push(c),
        }
    }
    out
}

fn word(s: &str) -> bool {
    !s.is_empty() && s.len() <= 60 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn item(&self, name: &str) -> Option<&Node> {
        self.items.iter().find(|n| n.name == name)
    }

    /// The text of an item, or of what the item holds.
    pub fn text_of(&self, name: &str) -> &str {
        self.item(name).map_or("", |n| n.items.first().map_or(n.text.as_str(), |f| f.text.as_str()))
    }

    /// Changes the formulas and the places links go to.
    pub fn map_formulas(&mut self, f: &dyn Fn(&str) -> String) {
        let change = |t: &mut String| {
            let new = f(&format!("={t}"));
            if new[1..] != *t {
                *t = new[1..].to_string();
            }
        };
        if matches!(self.name.as_str(), "f" | "formula1" | "formula2") && !self.text.trim().is_empty() {
            change(&mut self.text);
        }
        for (_, v) in self.attrs.iter_mut().filter(|(k, _)| k == "location") {
            change(v);
        }
        self.items.iter_mut().for_each(|n| n.map_formulas(f));
    }

    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        o.set("name", Json::str(&self.name));
        if !self.attrs.is_empty() {
            let mut a = Json::obj();
            self.attrs.iter().for_each(|(k, v)| a.set(k, Json::str(v)));
            o.set("attrs", a);
        }
        if !self.text.is_empty() {
            o.set("text", Json::str(&self.text));
        }
        if !self.items.is_empty() {
            o.set("items", Json::Arr(self.items.iter().map(Node::to_json).collect()));
        }
        o
    }

    /// Reads a node back; a name that is not a plain word makes it None.
    pub fn from_json(o: &Json) -> Option<Node> {
        let attrs = match o.get("attrs") {
            Some(Json::Obj(l)) => l.iter().filter(|(k, _)| word(k)).filter_map(|(k, v)| Some((k.to_string(), v.as_str()?.to_string()))).collect(),
            _ => Vec::new(),
        };
        Some(Node {
            name: o.str_of("name").filter(|n| word(n))?.to_string(),
            attrs,
            text: o.str_of("text").unwrap_or_default().to_string(),
            items: o.get("items").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Node::from_json).collect(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptKind {
    /// a `dataValidation` this app does not check
    Validation,
    /// a `hyperlink` to a place in the workbook, or the tip of any link
    Link,
    /// a `sparklineGroup`; its areas are the cells of its sparklines, in order
    Sparklines,
}

impl KeptKind {
    const ALL: [(KeptKind, &'static str); 3] = [(KeptKind::Validation, "validation"), (KeptKind::Link, "link"), (KeptKind::Sparklines, "sparklines")];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptItem {
    pub kind: KeptKind,
    pub areas: Vec<Area>,
    pub node: Node,
}

/// A part of a text in a format of its own (None = the format of the cell).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// characters it covers; the text itself stays in the cell alone, which may be encrypted later
    pub len: usize,
    pub style: Option<CellStyle>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub items: Vec<KeptItem>,
    /// level in the outline (1 to 7) and whether the button of a closed group is here
    pub row_levels: BTreeMap<u64, (u8, bool)>,
    pub col_levels: BTreeMap<u32, (u8, bool)>,
    /// texts in several formats, which a new text in the cell ends
    pub rich: BTreeMap<CellCoord, Vec<Run>>,
}

impl Kept {
    pub fn is_empty(&self) -> bool {
        *self == Kept::default()
    }

    pub fn of(&self, kind: KeptKind) -> impl Iterator<Item = &KeptItem> {
        self.items.iter().filter(move |i| i.kind == kind)
    }

    /// The formats of the text `shown` in a cell.
    pub fn runs(&self, at: CellCoord, shown: &str) -> Option<&[Run]> {
        let runs = self.rich.get(&at)?;
        (runs.iter().map(|r| r.len).sum::<usize>() == shown.chars().count()).then_some(runs)
    }

    pub fn shift(&mut self, axis: Axis, at: u64, count: i64) {
        self.items.retain_mut(|i| {
            let moved: Vec<Option<Area>> = i.areas.iter().map(|a| a.shifted(axis, at, count)).collect();
            if i.kind == KeptKind::Sparklines {
                if let Some(list) = i.node.items.iter_mut().find(|n| n.name == "sparklines") {
                    let mut k = 0;
                    list.items.retain(|_| {
                        k += 1;
                        moved.get(k - 1).is_some_and(Option::is_some)
                    });
                }
            }
            i.areas = moved.into_iter().flatten().collect();
            !i.areas.is_empty()
        });
        self.rich = std::mem::take(&mut self.rich).into_iter().filter_map(|(k, v)| Some((shift_coord(k, axis, at, count)?, v))).collect();
        match axis {
            Axis::Rows => {
                self.row_levels = std::mem::take(&mut self.row_levels).into_iter().filter_map(|(r, v)| Some((shift_line(r, at, count, LAST_ROW)?, v))).collect()
            }
            Axis::Cols => {
                let mv = |c: u32| shift_line(u64::from(c), at, count, u64::from(LAST_COL)).map(|c| c as u32);
                self.col_levels = std::mem::take(&mut self.col_levels).into_iter().filter_map(|(c, v)| Some((mv(c)?, v))).collect();
            }
        }
    }

    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        if !self.items.is_empty() {
            let one = |i: &KeptItem| {
                let mut e = Json::obj();
                let kind = KeptKind::ALL.iter().find(|k| k.0 == i.kind).map_or("", |k| k.1);
                e.set("kind", Json::str(kind));
                e.set("areas", Json::Arr(i.areas.iter().map(|a| Json::str(a.label())).collect()));
                e.set("node", i.node.to_json());
                e
            };
            o.set("items", Json::Arr(self.items.iter().map(one).collect()));
        }
        let level = |line: i64, (n, closed): (u8, bool)| Json::Arr(vec![Json::Int(line), Json::Int(i64::from(n)), Json::Bool(closed)]);
        if !self.row_levels.is_empty() {
            o.set("row_levels", Json::Arr(self.row_levels.iter().map(|(r, v)| level(*r as i64, *v)).collect()));
        }
        if !self.col_levels.is_empty() {
            o.set("col_levels", Json::Arr(self.col_levels.iter().map(|(c, v)| level(i64::from(*c), *v)).collect()));
        }
        if !self.rich.is_empty() {
            let run = |r: &Run| Json::Arr(vec![Json::Int(r.len as i64), r.style.as_ref().map_or(Json::Null, CellStyle::to_json)]);
            let cell = |(at, runs): (&CellCoord, &Vec<Run>)| Json::Arr(vec![Json::str(at.to_a1()), Json::Arr(runs.iter().map(run).collect())]);
            o.set("rich", Json::Arr(self.rich.iter().map(cell).collect()));
        }
        o
    }

    pub fn from_json(o: &Json) -> Kept {
        let arr = |k: &str| o.get(k).and_then(Json::as_arr).unwrap_or(&[]);
        let area = |s: &Json| {
            let s = s.as_str()?;
            let (a, b) = s.split_once(':').unwrap_or((s, s));
            Some(Area::new(CellCoord::from_a1(a)?, CellCoord::from_a1(b)?))
        };
        let item = |e: &Json| {
            let kind = KeptKind::ALL.iter().find(|k| Some(k.1) == e.str_of("kind"))?.0;
            let areas: Vec<Area> = e.get("areas")?.as_arr()?.iter().filter_map(area).collect();
            (!areas.is_empty()).then_some(KeptItem { kind, areas, node: Node::from_json(e.get("node")?)? })
        };
        let level = |e: &Json| {
            let a = e.as_arr()?;
            Some((u64::try_from(a.first()?.as_i64()?).ok()?, (a.get(1)?.as_i64()?.clamp(0, 7) as u8, a.get(2)?.as_bool()?)))
        };
        let run = |r: &Json| {
            let a = r.as_arr()?;
            let style = a.get(1).filter(|s| matches!(s, Json::Obj(_))).map(CellStyle::from_json);
            Some(Run { len: a.first()?.as_i64()?.clamp(0, 1 << 20) as usize, style })
        };
        let rich = |e: &Json| {
            let a = e.as_arr()?;
            Some((CellCoord::from_a1(a.first()?.as_str()?)?, a.get(1)?.as_arr()?.iter().filter_map(run).collect()))
        };
        Kept {
            items: arr("items").iter().filter_map(item).collect(),
            row_levels: arr("row_levels").iter().filter_map(level).filter(|(r, _)| *r <= LAST_ROW).collect(),
            col_levels: arr("col_levels").iter().filter_map(level).filter(|(c, _)| *c <= u64::from(LAST_COL)).map(|(c, v)| (c as u32, v)).collect(),
            rich: arr("rich").iter().filter_map(rich).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_things_move_and_survive_a_save() {
        let at = |a: &str| CellCoord::from_a1(a).unwrap();
        let area = |a: &str, b: &str| Area::new(at(a), at(b));
        let leaf = |name: &str, text: &str| Node { name: name.into(), text: text.into(), ..Default::default() };
        let spark = |f: &str| Node { name: "sparkline".into(), items: vec![leaf("f", f)], ..Default::default() };
        let mut k = Kept::default();
        let group = Node { name: "sparklines".into(), items: vec![spark("S!A1:C1"), spark("S!A2:C2")], ..Default::default() };
        let node = Node { name: "sparklineGroup".into(), attrs: vec![("type".into(), "column".into())], items: vec![group], ..Default::default() };
        k.items.push(KeptItem { kind: KeptKind::Sparklines, areas: vec![area("D1", "D1"), area("D2", "D2")], node });
        k.row_levels.insert(4, (1, false));
        k.col_levels.insert(6, (2, true));
        let bold = CellStyle { bold: true, ..Default::default() };
        k.rich.insert(at("A5"), vec![Run { len: 1, style: None }, Run { len: 1, style: Some(bold) }]);
        assert_eq!(Kept::from_json(&k.to_json()), k);
        k.shift(Axis::Rows, 0, -1);
        assert_eq!(k.items[0].areas, [area("D1", "D1")]);
        assert_eq!(k.items[0].node.items[0].items.len(), 1);
        assert!(k.row_levels.contains_key(&3));
        assert!(k.runs(at("A4"), "가나").is_some() && k.runs(at("A4"), "가나다").is_none());
        k.items[0].node.map_formulas(&|f| f.replace("S!", "T!"));
        assert_eq!(k.items[0].node.items[0].items[0].text_of("f"), "T!A2:C2");
        k.shift(Axis::Rows, 0, -1);
        assert!(k.items.is_empty());
    }
}
