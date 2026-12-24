//! Icon sets of conditional formats: which icon a value gets, and what each icon looks like.
//!
//! The rules are kept in the sheet's JSON under `icon_rules`, a key older versions carry along
//! unchanged (their `cond_rules` have no kind for them).

use crate::json::Json;
use crate::present::ScalePoint;

/// What an icon shows; screens draw it from these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// an arrow, turned by eighths of a circle from "up" (0 up, 1 up right, 2 right, 3 down right, 4 down)
    Arrow(u8),
    Circle,
    /// a circle in a dark frame
    Light,
    Flag,
    Diamond,
    Warning,
    Check,
    Cross,
    Bang,
    /// a mark in a filled circle
    RoundCheck,
    RoundCross,
    RoundBang,
    /// four bars, this many filled
    Bars(u8),
    /// a circle filled by quarters
    Quarters(u8),
    /// a star filled by halves
    Star(u8),
    /// four boxes, this many filled
    Boxes(u8),
    TriangleUp,
    TriangleDown,
    Dash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Icon {
    pub shape: Shape,
    pub color: u32,
}

const RED: u32 = 0xD65532;
const YELLOW: u32 = 0xEAC282;
const AMBER: u32 = 0xE8A33D;
const GREEN: u32 = 0x68A490;
const GRAY: u32 = 0x808080;
const BLACK: u32 = 0x404040;
const PINK: u32 = 0xE3A3A3;
const BLUE: u32 = 0x4F81BD;

const fn icon(shape: Shape, color: u32) -> Icon {
    Icon { shape, color }
}

use Shape::*;

/// An icon set: its name in Excel files, its name on screen and its icons, lowest value first.
pub struct IconSet {
    pub name: &'static str,
    pub label: &'static str,
    pub icons: &'static [Icon],
    /// Excel keeps it in the newer part of a file
    pub newer: bool,
}

const fn set(name: &'static str, label: &'static str, icons: &'static [Icon]) -> IconSet {
    IconSet { name, label, icons, newer: false }
}

pub const SETS: &[IconSet] = &[
    set("3TrafficLights1", "신호등 3개", &[icon(Circle, RED), icon(Circle, AMBER), icon(Circle, GREEN)]),
    set("3Arrows", "화살표 3개", &[icon(Arrow(4), RED), icon(Arrow(2), AMBER), icon(Arrow(0), GREEN)]),
    set("3ArrowsGray", "회색 화살표 3개", &[icon(Arrow(4), GRAY), icon(Arrow(2), GRAY), icon(Arrow(0), GRAY)]),
    set("3Flags", "깃발 3개", &[icon(Flag, RED), icon(Flag, AMBER), icon(Flag, GREEN)]),
    set("3TrafficLights2", "테두리 신호등 3개", &[icon(Light, RED), icon(Light, AMBER), icon(Light, GREEN)]),
    set("3Signs", "표지 3개", &[icon(Diamond, RED), icon(Warning, AMBER), icon(Circle, GREEN)]),
    set("3Symbols", "원 안의 기호 3개", &[icon(RoundCross, RED), icon(RoundBang, AMBER), icon(RoundCheck, GREEN)]),
    set("3Symbols2", "기호 3개", &[icon(Cross, RED), icon(Bang, AMBER), icon(Check, GREEN)]),
    set("4Arrows", "화살표 4개", &[icon(Arrow(4), RED), icon(Arrow(3), AMBER), icon(Arrow(1), AMBER), icon(Arrow(0), GREEN)]),
    set("4ArrowsGray", "회색 화살표 4개", &[icon(Arrow(4), GRAY), icon(Arrow(3), GRAY), icon(Arrow(1), GRAY), icon(Arrow(0), GRAY)]),
    set("4RedToBlack", "빨강에서 검정 4개", &[icon(Circle, BLACK), icon(Circle, GRAY), icon(Circle, PINK), icon(Circle, RED)]),
    set("4Rating", "막대 4단계", &[icon(Bars(1), BLUE), icon(Bars(2), BLUE), icon(Bars(3), BLUE), icon(Bars(4), BLUE)]),
    set("4TrafficLights", "신호등 4개", &[icon(Circle, BLACK), icon(Circle, RED), icon(Circle, AMBER), icon(Circle, GREEN)]),
    set("5Arrows", "화살표 5개", &[icon(Arrow(4), RED), icon(Arrow(3), AMBER), icon(Arrow(2), AMBER), icon(Arrow(1), AMBER), icon(Arrow(0), GREEN)]),
    set("5ArrowsGray", "회색 화살표 5개", &[icon(Arrow(4), GRAY), icon(Arrow(3), GRAY), icon(Arrow(2), GRAY), icon(Arrow(1), GRAY), icon(Arrow(0), GRAY)]),
    set("5Rating", "막대 5단계", &[icon(Bars(0), BLUE), icon(Bars(1), BLUE), icon(Bars(2), BLUE), icon(Bars(3), BLUE), icon(Bars(4), BLUE)]),
    set(
        "5Quarters",
        "4분원 5단계",
        &[icon(Quarters(0), BLACK), icon(Quarters(1), BLACK), icon(Quarters(2), BLACK), icon(Quarters(3), BLACK), icon(Quarters(4), BLACK)],
    ),
    IconSet { name: "3Stars", label: "별 3단계", icons: &[icon(Star(0), YELLOW), icon(Star(1), AMBER), icon(Star(2), AMBER)], newer: true },
    IconSet { name: "3Triangles", label: "삼각형 3개", icons: &[icon(TriangleDown, RED), icon(Dash, AMBER), icon(TriangleUp, GREEN)], newer: true },
    IconSet {
        name: "5Boxes",
        label: "상자 5단계",
        icons: &[icon(Boxes(0), BLUE), icon(Boxes(1), BLUE), icon(Boxes(2), BLUE), icon(Boxes(3), BLUE), icon(Boxes(4), BLUE)],
        newer: true,
    },
];

pub fn icon_set(name: &str) -> Option<&'static IconSet> {
    SETS.iter().find(|s| s.name.eq_ignore_ascii_case(name))
}

/// Which icons a rule shows and from which value on.
#[derive(Clone, Debug, PartialEq)]
pub struct IconRule {
    /// name of the set (`3Arrows`)
    pub set: String,
    /// where the second and later icons start; `true`: at the point itself, `false`: above it
    pub from: Vec<(ScalePoint, bool)>,
    pub reverse: bool,
    /// the icon without the value
    pub only_icon: bool,
}

impl IconRule {
    /// The usual rule: equal parts of the way from the lowest to the highest value.
    pub fn new(set: &IconSet) -> IconRule {
        let n = set.icons.len();
        let part = |i: usize| match (n, i) {
            (3, 1) => 33.0,
            (3, _) => 67.0,
            _ => (100 / n * i) as f64,
        };
        IconRule { set: set.name.to_string(), from: (1..n).map(|i| (ScalePoint::Percent(part(i)), true)).collect(), reverse: false, only_icon: false }
    }

    /// The icon of `x`, given the values of the points in `from`.
    pub fn icon(&self, x: f64, points: &[f64]) -> Option<Icon> {
        let icons = icon_set(&self.set)?.icons;
        let passed = points.iter().zip(&self.from).rposition(|(p, (_, at))| if *at { x >= *p } else { x > *p }).map_or(0, |i| i + 1);
        let i = passed.min(icons.len() - 1);
        icons.get(if self.reverse { icons.len() - 1 - i } else { i }).copied()
    }

    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        o.set("set", Json::str(&self.set));
        o.set("points", Json::Arr(self.from.iter().map(|(p, at)| Json::Arr(vec![p.to_json(), Json::Bool(*at)])).collect()));
        if self.reverse {
            o.set("reverse", Json::Bool(true));
        }
        if self.only_icon {
            o.set("only_icon", Json::Bool(true));
        }
        o
    }

    pub fn from_json(o: &Json) -> Option<IconRule> {
        let set = icon_set(o.str_of("set")?)?;
        let point = |p: &Json| {
            let p = p.as_arr()?;
            Some((ScalePoint::from_json(p.first()?)?, p.get(1).and_then(Json::as_bool).unwrap_or(true)))
        };
        let from: Vec<_> = o.get("points")?.as_arr()?.iter().map(point).collect::<Option<_>>()?;
        let flag = |k: &str| o.get(k).and_then(Json::as_bool).unwrap_or(false);
        (from.len() + 1 == set.icons.len()).then(|| IconRule { set: set.name.to_string(), from, reverse: flag("reverse"), only_icon: flag("only_icon") })
    }
}
