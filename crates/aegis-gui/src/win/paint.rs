//! Painting the sheet: headers, cells with their formats (fills, fonts, borders, data bars, merged
//! blocks, notes, links, filter buttons) and charts. What surrounds them is painted by `frame`,
//! `ribbon`, `findbar`, `pop` and `start`, in the order given in [`App::paint`].

use super::frame::with_separators;
use super::gfx::{Dash, Font, Gfx, Palette, TextSpec};
use super::inspect::Hit;
use super::{App, Lay, Mode, COL_HDR_H, SB};
use crate::model::Align;
use aegis_core::formula::numfmt::shorter_number;
use aegis_core::icons::{Icon, Shape};
use aegis_core::present::{
    Area, AutoFilter, CellStyle, Chart, ChartData, ChartKind, HAlign, Mark, Stack, BORDER_BOTTOM, BORDER_LEFT, BORDER_RIGHT, BORDER_TOP,
};
use aegis_core::{CellCoord, LOCKED_TEXT};
use std::collections::HashSet;

/// Width of the filter and list buttons drawn in cells
pub const CELL_BUTTON_W: f32 = 16.0;

const SERIES_COLORS: [u32; 10] = [0x3466C2, 0xF5914B, 0x168378, 0xF4C654, 0x8861C5, 0x66C3D1, 0x264478, 0xBB4F73, 0x657083, 0x997300];

fn luminance(rgb: u32) -> f32 {
    let (r, g, b) = (((rgb >> 16) & 0xFF) as f32, ((rgb >> 8) & 0xFF) as f32, (rgb & 0xFF) as f32);
    (0.299 * r + 0.587 * g + 0.114 * b) / 255.0
}

fn label_ink(fill: u32) -> u32 {
    if luminance(fill) > 0.52 {
        0x101828
    } else {
        0xFFFFFF
    }
}

fn pen_look(pattern: u8) -> (f32, Dash) {
    match pattern {
        2 => (2.0, Dash::Solid),
        5 | 6 => (3.0, Dash::Solid),
        3 | 9 | 11 => (1.0, Dash::Dashed),
        8 | 10 | 12 | 13 => (2.0, Dash::Dashed),
        4 | 7 => (1.0, Dash::Dotted),
        _ => (1.0, Dash::Solid),
    }
}

/// Width of one step of an indent.
pub(super) const INDENT: f32 = 9.0;

/// How the text of a cell with this style is written.
fn cell_spec(st: &CellStyle, align: Align, link: bool, zoom: f32) -> TextSpec<'_> {
    TextSpec {
        family: &st.font_name,
        size: if st.font_tenths > 0 { st.font_tenths as f32 / 10.0 * 4.0 / 3.0 } else { 13.0 } * zoom,
        bold: st.bold,
        italic: st.italic,
        underline: st.underline || link,
        align: match align {
            Align::Left => 0,
            Align::Center => 1,
            Align::Right => 2,
        },
        wrap: st.wrap,
    }
}

fn is_plain(st: &CellStyle) -> bool {
    st.font_name.is_empty() && st.font_tenths == 0 && !st.bold && !st.italic && !st.underline && !st.wrap
}

/// An icon of a conditional format in a square of `size` around (`cx`, `cy`).
fn draw_icon(g: &Gfx, icon: Icon, cx: f32, cy: f32, size: f32) {
    let r = size / 2.0;
    let c = icon.color;
    let at = |pts: &[(f32, f32)]| pts.iter().map(|(x, y)| (cx + x * r, cy + y * r)).collect::<Vec<_>>();
    let poly = |pts: &[(f32, f32)], c: u32| g.polygon(&at(pts), c, 1.0);
    let line = |a: (f32, f32), b: (f32, f32), c: u32, w: f32| g.line(cx + a.0 * r, cy + a.1 * r, cx + b.0 * r, cy + b.1 * r, c, (w * r).max(1.0));
    let mark = |shape: Shape, c: u32, k: f32| match shape {
        Shape::Check | Shape::RoundCheck => {
            line((-0.6 * k, 0.05 * k), (-0.15 * k, 0.5 * k), c, 0.3 * k);
            line((-0.15 * k, 0.5 * k), (0.65 * k, -0.5 * k), c, 0.3 * k);
        }
        Shape::Cross | Shape::RoundCross => {
            line((-0.5 * k, -0.5 * k), (0.5 * k, 0.5 * k), c, 0.3 * k);
            line((-0.5 * k, 0.5 * k), (0.5 * k, -0.5 * k), c, 0.3 * k);
        }
        _ => {
            line((0.0, -0.7 * k), (0.0, 0.25 * k), c, 0.32 * k);
            line((0.0, 0.45 * k), (0.0, 0.75 * k), c, 0.32 * k);
        }
    };
    match icon.shape {
        Shape::Arrow(turn) => {
            let (s, k) = (turn as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            let pts = [(0.0, -0.95), (0.85, -0.05), (0.35, -0.05), (0.35, 0.9), (-0.35, 0.9), (-0.35, -0.05), (-0.85, -0.05)];
            poly(&pts.map(|(x, y): (f32, f32)| (x * k - y * s, x * s + y * k)), c);
        }
        Shape::Circle => g.circle(cx, cy, r * 0.9, c),
        Shape::Light => {
            g.rounded([cx - r, cy - r, cx + r, cy + r], r * 0.3, 0x404040);
            g.circle(cx, cy, r * 0.72, c);
        }
        Shape::Flag => {
            line((-0.6, -0.9), (-0.6, 0.95), 0x606060, 0.2);
            poly(&[(-0.5, -0.9), (0.85, -0.4), (-0.5, 0.15)], c);
        }
        Shape::Diamond => poly(&[(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)], c),
        Shape::Warning => {
            poly(&[(0.0, -0.95), (1.0, 0.85), (-1.0, 0.85)], c);
            line((0.0, -0.3), (0.0, 0.3), 0xFFFFFF, 0.2);
            line((0.0, 0.45), (0.0, 0.65), 0xFFFFFF, 0.2);
        }
        Shape::Check | Shape::Cross | Shape::Bang => mark(icon.shape, c, 1.1),
        Shape::RoundCheck | Shape::RoundCross | Shape::RoundBang => {
            g.circle(cx, cy, r * 0.95, c);
            mark(icon.shape, 0xFFFFFF, 0.72);
        }
        Shape::Bars(n) => {
            for i in 0..4u8 {
                let x = cx - r + i as f32 * r * 0.52;
                let top = cy + r * (0.35 - 0.42 * i as f32);
                g.fill(x, top, x + r * 0.4, cy + r * 0.9, if i < n { c } else { 0xC8CDD3 }, 1.0);
            }
        }
        Shape::Quarters(n) => {
            g.circle(cx, cy, r * 0.95, c);
            g.circle(cx, cy, r * 0.8, 0xFFFFFF);
            g.slice(cx, cy, r * 0.82, 0.0, 0.0, n as f32 * std::f32::consts::FRAC_PI_2, c);
        }
        Shape::Star(n) => {
            let star: Vec<(f32, f32)> = (0..10)
                .map(|i| {
                    let (s, k) = (i as f32 * std::f32::consts::PI / 5.0).sin_cos();
                    let rad = if i % 2 == 0 { 1.0 } else { 0.42 };
                    (s * rad, -k * rad)
                })
                .collect();
            poly(&star, if n == 2 { c } else { 0xD4D8DD });
            if n == 1 {
                // the left half
                poly(&[&[star[0]], &star[5..]].concat(), c);
            }
        }
        Shape::Boxes(n) => {
            // filled from the lower left
            for (i, (bx, by)) in [(0.0, 1.0), (1.0, 1.0), (0.0, 0.0), (1.0, 0.0)].into_iter().enumerate() {
                let (x, y) = (cx - r + bx * r * 1.05, cy - r + by * r * 1.05);
                g.fill(x, y, x + r * 0.9, y + r * 0.9, if (i as u8) < n { c } else { 0xC8CDD3 }, 1.0);
            }
        }
        Shape::TriangleUp => poly(&[(0.0, -0.8), (0.95, 0.75), (-0.95, 0.75)], c),
        Shape::TriangleDown => poly(&[(0.0, 0.8), (0.95, -0.75), (-0.95, -0.75)], c),
        Shape::Dash => g.fill(cx - r * 0.9, cy - r * 0.25, cx + r * 0.9, cy + r * 0.25, c, 1.0),
    }
}

/// Axis labels: whole numbers with thousands separators, others with at most four decimals.
fn tick_label(t: f64) -> String {
    if t.abs() >= 1e9 || (t != 0.0 && t.abs() < 1e-4) {
        return format!("{t:.2e}");
    }
    if (t - t.round()).abs() < 1e-9 {
        return with_separators(&(t.round() as i64).to_string());
    }
    format!("{t:.4}").trim_end_matches('0').trim_end_matches('.').to_string()
}

fn nice_step(range: f64) -> f64 {
    if range <= 0.0 || !range.is_finite() {
        return 1.0;
    }
    let mag = 10f64.powf(range.log10().floor());
    let f = range / mag;
    mag * if f <= 1.0 {
        1.0
    } else if f <= 2.0 {
        2.0
    } else if f <= 5.0 {
        5.0
    } else {
        10.0
    }
}

/// What `draw_cell` keeps for the whole sheet.
#[derive(Default)]
struct Pass {
    /// long texts that run over empty cells beside them; drawn after all cells
    long: Vec<Long>,
}

struct Long {
    text: String,
    style: CellStyle,
    /// the box the text may use, and the right edge of its own cell
    bounds: [f32; 4],
    own: f32,
    rgb: u32,
}

/// A number is never cut: digits that do not fit would read as another number.
fn too_wide(g: &Gfx, text: &str, size: f32, room: f32, measure: impl Fn(&Gfx) -> f32) -> bool {
    // digits are 0.54 em wide; most cells need no measuring
    text.chars().count() as f32 * size * 0.56 > room && measure(g) > room + 1.0
}

impl App {
    /// x of a column's left edge in the cell area (negative when scrolled past).
    pub(super) fn col_x(&self, c: u32) -> f32 {
        let v = &self.view;
        let (_, fc) = v.frozen();
        if c < fc {
            return (0..c).map(|k| v.col_w(k)).sum();
        }
        let fixed: f32 = (0..fc).map(|k| v.col_w(k)).sum();
        let left = v.left.max(fc);
        if c >= left {
            fixed + (left..c.min(left + 2000)).map(|k| v.col_w(k)).sum::<f32>()
        } else {
            fixed - (c..left).map(|k| v.col_w(k)).sum::<f32>()
        }
    }

    /// y of a row's top edge in the cell area; None when it is far off screen.
    pub(super) fn row_y(&self, r: u64) -> Option<f32> {
        let v = &self.view;
        let (fr, _) = v.frozen();
        if r < fr {
            return Some((0..r).map(|k| v.row_h(k)).sum());
        }
        let fixed: f32 = (0..fr).map(|k| v.row_h(k)).sum();
        let top = v.top.max(fr);
        if r >= top {
            (r - top <= 3000).then(|| fixed + (top..r).map(|k| v.row_h(k)).sum::<f32>())
        } else {
            (top - r <= 3000).then(|| fixed - (r..top).map(|k| v.row_h(k)).sum::<f32>())
        }
    }

    /// A chart's box in window DIPs (with the move or resize being dragged applied).
    pub(super) fn chart_rect(&self, i: usize) -> Option<(f32, f32, f32, f32)> {
        let ch = self.view.look().charts.get(i)?;
        let l = self.lay();
        let z = self.view.zoom;
        let (mut x, mut y) = (l.cells_x + self.col_x(ch.anchor.col), l.cells_y + self.row_y(ch.anchor.row)?);
        let (mut w, mut h) = (ch.width as f32 * z, ch.height as f32 * z);
        if let super::Drag::Chart { i: d, resize, .. } = self.drag {
            if d == i {
                let (dx, dy) = self.drag_delta;
                if resize {
                    (w, h) = ((w + dx).max(120.0), (h + dy).max(90.0));
                } else {
                    (x, y) = (x + dx, y + dy);
                }
            }
        }
        Some((x, y, w, h))
    }

    /// The chart under a point (topmost first) and whether the point is on its resize corner.
    pub(super) fn chart_at(&self, x: f32, y: f32) -> Option<(usize, bool)> {
        let n = self.view.look().charts.len();
        (0..n).rev().find_map(|i| {
            let (cx, cy, w, h) = self.chart_rect(i)?;
            (x >= cx && x < cx + w && y >= cy && y < cy + h).then_some((i, x >= cx + w - 14.0 && y >= cy + h - 14.0))
        })
    }

    /// Text colour of a cell given its style (dark text on light fills, light on dark).
    fn text_color(&self, st: &CellStyle, at: CellCoord, link: bool) -> u32 {
        let p = &self.pal;
        if link {
            return if self.settings.dark { 0x60A5FA } else { 0x0563C1 };
        }
        if self.view.is_error(at) && st.font_color.is_none() {
            return p.red;
        }
        match (st.font_color, st.fill_color) {
            (Some(c), Some(_)) => c,
            (Some(c), None) if self.settings.dark && luminance(c) < 0.3 => p.text,
            (Some(c), None) => c,
            (None, Some(f)) if luminance(f) > 0.55 => 0x111827,
            (None, Some(_)) => 0xF1F5F9,
            (None, None) => p.text,
        }
    }

    /// One cell (or merged block) with its fill, data bar, text, borders and note marker.
    #[allow(clippy::too_many_arguments)]
    fn draw_cell(&self, at: CellCoord, x0: f32, y0: f32, w: f32, h: f32, pass: &mut Pass, merged: bool) {
        let g = &self.gfx;
        let v = &self.view;
        let p = &self.pal;
        let look = v.look();
        let (st, extra) = v.paint_style(at);
        if let Some(f) = st.fill_color {
            g.fill(x0, y0, x0 + w, y0 + h, f, 1.0);
        } else if merged {
            g.fill(x0, y0, x0 + w, y0 + h, p.bg, 1.0);
        }
        if let Some(b) = extra.bar {
            let bw = ((w - 4.0) * b.fraction.clamp(0.0, 1.0) as f32).max(0.0);
            g.fill(x0 + 2.0, y0 + 3.0, x0 + 2.0 + bw, y0 + h - 3.0, b.color, 0.55);
        }
        let editing = self.mode != Mode::Ready && at == v.cursor;
        let mut left = x0 + 4.0;
        if let Some(icon) = extra.icon.filter(|_| !editing) {
            let size = (14.0 * v.zoom).min(h - 4.0).min(w - 4.0);
            if size > 3.0 {
                let cx = match (extra.no_text, st.align) {
                    (true, HAlign::Center) => x0 + w / 2.0,
                    (true, HAlign::Right) => x0 + w - 3.0 - size / 2.0,
                    _ => x0 + 3.0 + size / 2.0,
                };
                draw_icon(g, icon, cx, y0 + h / 2.0, size);
                left += size + 3.0;
            }
        }
        if !editing && !extra.no_text {
            let (mut text, align) = v.shown(at);
            if !text.is_empty() {
                let link = look.links.contains_key(&at);
                let color = if text == LOCKED_TEXT { p.muted } else { self.text_color(&st, at, link) };
                // room for the filter button in a title cell
                let filter = self.filter_button(at);
                let mut right = if filter { x0 + w - CELL_BUTTON_W - 2.0 } else { x0 + w - 4.0 };
                let step = INDENT * v.zoom * st.indent as f32;
                match align {
                    Align::Left => left = (left + step).min(right),
                    Align::Right => right = (right - step).max(left),
                    Align::Center => {}
                }
                let plain = is_plain(&st) && !link;
                let spec = cell_spec(&st, align, link, v.zoom);
                let font = match align {
                    Align::Left => Font::CellLeft,
                    Align::Center => Font::CellCenter,
                    Align::Right => Font::CellRight,
                };
                let measure = |g: &Gfx, t: &str| if plain { g.measure(t, font) } else { g.measure_styled(t, &spec) };
                let value = v.sheet().value(at);
                if (value.is_numeric() || matches!(value, aegis_core::Value::Date(_))) && !st.wrap {
                    if too_wide(g, &text, spec.size, right - left, |g| measure(g, &text)) {
                        let general = st.num_format.is_empty() && !matches!(value, aegis_core::Value::Date(_));
                        let shorter = general.then(|| shorter_number(&text, |t| !too_wide(g, t, spec.size, right - left, |g| measure(g, t)))).flatten();
                        text = shorter.unwrap_or_else(|| {
                            let n = ((right - left) / (spec.size * 0.6)).floor().max(1.0) as usize;
                            "#".repeat(n.min(200))
                        });
                    }
                } else if align == Align::Left
                    && !st.wrap
                    && !merged
                    && !filter
                    && !text.contains('\n')
                    && text.chars().count() as f32 * spec.size > right - left
                {
                    let need = measure(g, &text) + 4.0 + left - x0;
                    let room = self.empty_room(at, w, need);
                    if need > w && room > w {
                        pass.long.push(Long {
                            text: std::mem::take(&mut text),
                            style: st.clone(),
                            bounds: [left, y0, x0 + room - 3.0, y0 + h],
                            own: x0 + w,
                            rgb: color,
                        });
                    }
                }
                if plain {
                    g.text(&text, font, left, y0, right, y0 + h, color);
                } else {
                    g.styled_text(&text, &spec, left, y0 + 1.0, right, y0 + h - 1.0, color);
                }
            }
        }
        if st.borders != 0 {
            for (i, bit) in [BORDER_LEFT, BORDER_RIGHT, BORDER_TOP, BORDER_BOTTOM].into_iter().enumerate() {
                if st.borders & bit == 0 {
                    continue;
                }
                let pen = st.pens[i];
                let (width, dash) = pen_look(pen.pattern);
                let color = pen.rgb.unwrap_or(if self.settings.dark { 0xCBD5E1 } else { 0x000000 });
                let (ax, ay, bx, by) = match bit {
                    BORDER_LEFT => (x0, y0, x0, y0 + h),
                    BORDER_RIGHT => (x0 + w, y0, x0 + w, y0 + h),
                    BORDER_TOP => (x0, y0, x0 + w, y0),
                    _ => (x0, y0 + h, x0 + w, y0 + h),
                };
                if pen.pattern == 6 {
                    // double: two thin lines
                    let (ox, oy) = if ax == bx { (1.0, 0.0) } else { (0.0, 1.0) };
                    g.line(ax - ox, ay - oy, bx - ox, by - oy, color, 1.0);
                    g.line(ax + ox, ay + oy, bx + ox, by + oy, color, 1.0);
                } else {
                    g.line_dashed(ax, ay, bx, by, color, width, dash);
                }
            }
        }
        if look.notes.contains_key(&at) {
            let (tx, ty) = (x0 + w - 1.0, y0 + 1.0);
            g.polygon(&[(tx - 7.0, ty), (tx, ty), (tx, ty + 7.0)], 0xDC2626, 1.0);
        }
        // Top-left marker: blue when showing preserved cached result for a missing package,
        // amber when a formula uses a function from a hidden package.
        let sheet_name = self.view.sheet_name();
        if self.view.wb.missing_package_notice_for_cell(&sheet_name, at).is_some() {
            let (tx, ty) = (x0 + 1.0, y0 + 1.0);
            g.polygon(&[(tx, ty), (tx + 7.0, ty), (tx, ty + 7.0)], 0x2563EB, 1.0);
        } else if !self.view.wb.hidden_packages_for_cell(&sheet_name, at).is_empty() {
            let (tx, ty) = (x0 + 1.0, y0 + 1.0);
            g.polygon(&[(tx, ty), (tx + 7.0, ty), (tx, ty + 7.0)], 0xD97706, 1.0);
        }
    }

    /// How wide the text of a cell can get: its own width and that of the empty cells to its right,
    /// up to `need`.
    fn empty_room(&self, at: CellCoord, w: f32, need: f32) -> f32 {
        let v = &self.view;
        let mut room = w;
        let mut c = at.col + 1;
        while room < need && c < crate::model::MAX_COLS {
            let next = CellCoord::new(at.row, c);
            let editing = self.mode != Mode::Ready && next == v.cursor;
            if v.filled(next) || v.merge_at(next).is_some() || self.filter_button(next) || editing || self.view.style(next).fill_color.is_some() {
                break;
            }
            // the last column of the frozen part ends the text too
            if v.frozen().1 == c && v.left > c {
                break;
            }
            room += v.col_w(c);
            c += 1;
        }
        room
    }

    /// Draws the texts that run over their neighbours and hides the grid lines under them.
    fn draw_long(&self, l: &Lay, cols: &[(u32, f32, f32)], long: &[Long]) {
        let (g, p) = (&self.gfx, self.pal);
        for t in long {
            let [x0, y0, x1, y1] = t.bounds;
            let plain = is_plain(&t.style);
            let spec = cell_spec(&t.style, Align::Left, false, self.view.zoom);
            let end = x0 + if plain { g.measure(&t.text, Font::CellLeft) } else { g.measure_styled(&t.text, &spec) };
            for &(_, x, w) in cols {
                let edge = l.cells_x + x + w;
                if edge > t.own - 1.0 && edge < end.min(x1) && t.style.borders & BORDER_RIGHT == 0 {
                    g.fill(edge - 1.0, y0, edge, y1 - 1.0, p.bg, 1.0);
                }
            }
            if plain {
                g.text(&t.text, Font::CellLeft, x0, y0, x1, y1, t.rgb);
            } else {
                g.styled_text(&t.text, &spec, x0, y0 + 1.0, x1, y1 - 1.0, t.rgb);
            }
        }
    }

    /// True when a cell is a title of the AutoFilter (it shows a drop-down button).
    pub(super) fn filter_button(&self, at: CellCoord) -> bool {
        self.view.look().filter.as_ref().is_some_and(|f| !f.names_as_titles && at.row == f.header_row && (f.c0..=f.c1).contains(&at.col))
    }

    /// The button that opens the filter of a column; filled while the column is filtered.
    fn filter_mark(&self, f: &AutoFilter, col: u32, b: [f32; 4]) {
        let (g, p) = (&self.gfx, self.pal);
        let active = f.filters(col);
        g.rounded(b, 4.0, if active { p.accent } else { p.header });
        if !active {
            g.rounded_frame(b, 4.0, if self.hover == Some(Hit::Filter(col)) { p.accent } else { p.strong }, 1.0);
        }
        g.icon(if active { 0xE71C } else { 0xE70D }, b, if active { 9.0 } else { 7.0 }, if active { p.on_accent } else { p.muted });
    }

    /// One frame. Later parts lie over earlier ones, for the eye and for the mouse.
    pub(super) fn paint(&mut self) -> windows::core::Result<()> {
        self.gfx.begin(self.hwnd)?;
        let l = self.lay();
        self.gfx.clear(self.pal.bg);
        self.ui.hits.borrow_mut().clear();
        if self.start.is_none() {
            self.paint_sheet(&l);
            self.paint_tabs(&l);
            self.paint_panel(&l);
            self.paint_ribbon(&l);
            self.paint_bar(&l);
            self.paint_find(&l);
        }
        self.paint_strip(&l);
        self.paint_status(&l);
        self.paint_start(&l);
        self.paint_assist(&l);
        self.paint_pop(&l);
        self.paint_tip(&l);
        self.gfx.end()
    }

    /// The bars over the sheet, the headers, the cells and what floats over them.
    fn paint_sheet(&self, l: &Lay) {
        let p = self.pal;
        let g = &self.gfx;
        let v = &self.view;
        self.paint_kpi(l);
        self.paint_banner(l);

        let cols = v.visible_cols(l.cells_w);
        let rows = v.visible_rows(l.cells_h);
        let sel = v.selection();
        let (fr, fc) = v.frozen();

        // column headers
        let (top, hdr1) = (l.top, l.top + COL_HDR_H);
        let gx1 = l.panel_x - SB;
        g.push_clip(0.0, top, gx1, l.cells_y);
        g.fill(0.0, top, gx1, l.cells_y, p.header, 1.0);
        for (i, &(c, x, w)) in cols.iter().enumerate() {
            let x0 = l.cells_x + x;
            let on = c >= sel.c0 && c <= sel.c1;
            if on {
                g.fill(x0, top, x0 + w, l.cells_y, p.header_sel, 1.0);
                g.line(x0, l.cells_y - 1.0, x0 + w, l.cells_y - 1.0, p.sel_border, 2.0);
            }
            let sch = v.sheet().column(c);
            let mut label = aegis_core::value::col_name(c);
            if let Some(cs) = sch {
                if cs.name != label && !cs.name.is_empty() {
                    label = format!("{label} · {}", cs.name);
                }
                if cs.encrypted {
                    label.push_str(" 🔒");
                }
            }
            let mut x1 = x0 + w - 2.0;
            if let Some(f) = v.look().filter.as_ref().filter(|f| f.names_as_titles && (f.c0..=f.c1).contains(&c)) {
                // clear of the edge, which resizes the column
                x1 = x0 + w - 5.0;
                let b = [(x1 - CELL_BUTTON_W).max(x0), top + (COL_HDR_H - CELL_BUTTON_W) / 2.0, x1, top + (COL_HDR_H + CELL_BUTTON_W) / 2.0];
                self.filter_mark(f, c, b);
                self.ui.hit(b[0], b[1], b[2].min(gx1), b[3], Hit::Filter(c));
                x1 = b[0] - 2.0;
            }
            g.text(&label, Font::Header, x0 + 2.0, top, x1, hdr1, if on { p.text } else { p.muted });
            self.paint_profile_header(l, c, x0, w);
            // a hidden column before this one
            let hidden_before = c > 0 && v.col_hidden(c - 1) && (i == 0 || cols[i - 1].0 != c - 1);
            g.line(x0 + w - 0.5, top + 4.0, x0 + w - 0.5, l.cells_y, p.strong, 1.0);
            if hidden_before {
                g.line(x0 + 1.0, top + 3.0, x0 + 1.0, l.cells_y - 3.0, p.accent, 2.0);
            }
        }
        g.pop_clip();
        // row headers
        g.fill(0.0, l.cells_y, l.cells_x, l.grid_bottom, p.header, 1.0);
        for (i, &(r, y, rh)) in rows.iter().enumerate() {
            let y0 = l.cells_y + y;
            let on = r >= sel.r0 && r <= sel.r1;
            if on {
                g.fill(0.0, y0, l.cells_x, y0 + rh, p.header_sel, 1.0);
                g.line(l.cells_x - 1.0, y0, l.cells_x - 1.0, y0 + rh, p.sel_border, 2.0);
            }
            let filtered = v.look().filter.is_some() && v.filtered_count() > 0;
            g.text(
                &(r + 1).to_string(),
                Font::Header,
                2.0,
                y0,
                l.cells_x - 6.0,
                y0 + rh,
                if on {
                    p.text
                } else if filtered {
                    p.accent
                } else {
                    p.muted
                },
            );
            g.line(0.0, y0 + rh - 0.5, l.cells_x, y0 + rh - 0.5, p.strong, 1.0);
            let hidden_before = r > 0 && v.row_hidden(r - 1) && (i == 0 || rows[i - 1].0 != r - 1);
            if hidden_before {
                g.line(4.0, y0 + 1.0, l.cells_x - 4.0, y0 + 1.0, p.accent, 2.0);
            }
        }
        g.line(l.cells_x - 0.5, top, l.cells_x - 0.5, l.grid_bottom, p.strong, 1.0);
        g.line(0.0, l.cells_y - 0.5, gx1, l.cells_y - 0.5, p.strong, 1.0);
        self.paint_outline(l, &rows, false);

        // cells
        let (cx1, cy1) = (l.cells_x + l.cells_w, l.cells_y + l.cells_h);
        g.push_clip(l.cells_x, l.cells_y, cx1, cy1);
        for &(_, x, w) in &cols {
            let x0 = l.cells_x + x;
            g.line(x0 + w - 0.5, l.cells_y, x0 + w - 0.5, cy1, p.grid, 1.0);
        }
        for &(_, y, rh) in &rows {
            let y0 = l.cells_y + y;
            g.line(l.cells_x, y0 + rh - 0.5, cx1, y0 + rh - 0.5, p.grid, 1.0);
        }
        let look = v.look();
        let view_area = match (cols.first(), cols.last(), rows.first(), rows.last()) {
            (Some(c0), Some(c1), Some(r0), Some(r1)) => Some(Area { r0: r0.0, c0: c0.0, r1: r1.0, c1: c1.0 }),
            _ => None,
        };
        // cells covered by merged blocks are drawn with their block
        let merges: Vec<Area> = view_area.map_or_else(Vec::new, |va| look.merges.iter().filter(|m| m.overlaps(&va)).copied().collect());
        let mut covered: HashSet<CellCoord> = HashSet::new();
        // Frozen headers and distant scroll positions can be millions of
        // rows apart. Only mark cells that we can actually paint.
        for m in &merges {
            for &(r, _, _) in rows.iter().filter(|r| (m.r0..=m.r1).contains(&r.0)) {
                for &(c, _, _) in cols.iter().filter(|c| (m.c0..=m.c1).contains(&c.0)) {
                    covered.insert(CellCoord::new(r, c));
                }
            }
        }
        let mut pass = Pass::default();
        for &(r, y, rh) in &rows {
            for &(c, x, w) in &cols {
                let at = CellCoord::new(r, c);
                if !covered.contains(&at) {
                    self.draw_cell(at, l.cells_x + x, l.cells_y + y, w, rh, &mut pass, false);
                }
            }
        }
        for m in &merges {
            let xs: Vec<_> = cols.iter().filter(|c| c.0 >= m.c0 && c.0 <= m.c1).collect();
            let ys: Vec<_> = rows.iter().filter(|r| r.0 >= m.r0 && r.0 <= m.r1).collect();
            if let (Some(a), Some(b), Some(c), Some(d)) = (xs.first(), xs.last(), ys.first(), ys.last()) {
                // the block's full extent, even where it is scrolled out of view
                let x0 = l.cells_x + if a.0 == m.c0 { a.1 } else { self.col_x(m.c0) };
                let y0 = l.cells_y + if c.0 == m.r0 { c.1 } else { self.row_y(m.r0).unwrap_or(c.1) };
                let (x1, y1) = (l.cells_x + b.1 + b.2, l.cells_y + d.1 + d.2);
                self.draw_cell(m.start(), x0, y0, x1 - x0, y1 - y0, &mut pass, true);
                g.line(x1 - 0.5, y0, x1 - 0.5, y1, p.grid, 1.0);
                g.line(x0, y1 - 0.5, x1, y1 - 0.5, p.grid, 1.0);
            }
        }
        self.draw_long(l, &cols, &pass.long);
        // filter buttons on the title row
        if let Some(f) = look.filter.as_ref().filter(|f| !f.names_as_titles) {
            if let Some(&(_, y, rh)) = rows.iter().find(|r| r.0 == f.header_row) {
                for &(c, x, w) in cols.iter().filter(|c| c.0 >= f.c0 && c.0 <= f.c1) {
                    let (bx1, by0) = (l.cells_x + x + w - 2.0, l.cells_y + y + (rh - CELL_BUTTON_W) / 2.0);
                    self.filter_mark(f, c, [bx1 - CELL_BUTTON_W, by0, bx1, by0 + CELL_BUTTON_W]);
                }
            }
        }
        self.paint_outline(l, &rows, true);
        self.paint_outliers(l, &rows, &cols);
        if let Some(find) = &self.find {
            for &(r, y, rh) in &rows {
                for &(c, x, w) in cols.iter().filter(|c| find.marks(CellCoord::new(r, c.0))) {
                    g.fill(
                        l.cells_x + x,
                        l.cells_y + y,
                        l.cells_x + x + w - 1.0,
                        l.cells_y + y + rh - 1.0,
                        0xF5B301,
                        if c == v.cursor.col && r == v.cursor.row { 0.42 } else { 0.24 },
                    );
                }
            }
        }
        // selection tint (not over the active cell or its merged block)
        let active = v.merge_at(v.cursor).unwrap_or(Area::cell(v.cursor));
        for &(r, y, rh) in rows.iter().filter(|r| r.0 >= sel.r0 && r.0 <= sel.r1) {
            for &(c, x, w) in cols.iter().filter(|c| c.0 >= sel.c0 && c.0 <= sel.c1) {
                if !active.contains(CellCoord::new(r, c)) {
                    g.fill(l.cells_x + x, l.cells_y + y, l.cells_x + x + w, l.cells_y + y + rh, p.sel, p.sel_alpha);
                }
            }
        }
        // frozen pane dividers
        if fc > 0 {
            if let Some(&(_, x, w)) = cols.iter().find(|c| c.0 == fc - 1) {
                g.line(l.cells_x + x + w, l.cells_y, l.cells_x + x + w, cy1, p.strong, 2.0);
            }
        }
        if fr > 0 {
            if let Some(&(_, y, rh)) = rows.iter().find(|r| r.0 == fr - 1) {
                g.line(l.cells_x, l.cells_y + y + rh, cx1, l.cells_y + y + rh, p.strong, 2.0);
            }
        }
        // selection outline (clipped to what is on screen)
        let in_c: Vec<_> = cols.iter().filter(|c| c.0 >= sel.c0 && c.0 <= sel.c1).collect();
        let in_r: Vec<_> = rows.iter().filter(|r| r.0 >= sel.r0 && r.0 <= sel.r1).collect();
        if let (Some(c0), Some(c1), Some(r0), Some(r1)) = (in_c.first(), in_c.last(), in_r.first(), in_r.last()) {
            let (x0, x1) = (l.cells_x + c0.1, l.cells_x + c1.1 + c1.2);
            let (y0, y1) = (l.cells_y + r0.1, l.cells_y + r1.1 + r1.2);
            if self.chart_sel.is_none() {
                g.frame(x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0, p.sel_border, 2.0);
            }
            if sel.cell_count() > 1 {
                if let Some((ax, ay, aw, ah)) = self.cell_rect(v.cursor) {
                    g.frame(ax + 1.5, ay + 1.5, ax + aw - 1.5, ay + ah - 1.5, p.sel_border, 1.0);
                }
            }
            if self.mode == Mode::Ready && self.chart_sel.is_none() {
                g.fill(x1 - 4.0, y1 - 4.0, x1 + 2.0, y1 + 2.0, p.sel_border, 1.0);
            }
        }
        // fill-handle drag: the target outline
        if let Some(t) = self.fill_to {
            let xs: Vec<_> = cols.iter().filter(|c| c.0 >= t.c0 && c.0 <= t.c1).collect();
            let ys: Vec<_> = rows.iter().filter(|r| r.0 >= t.r0 && r.0 <= t.r1).collect();
            if let (Some(a), Some(b), Some(c), Some(d)) = (xs.first(), xs.last(), ys.first(), ys.last()) {
                g.frame_dashed(l.cells_x + a.1 + 1.0, l.cells_y + c.1 + 1.0, l.cells_x + b.1 + b.2 - 1.0, l.cells_y + d.1 + d.2 - 1.0, p.sel_border, 1.5);
            }
        }
        // list button beside the active cell
        if self.mode == Mode::Ready && self.view.list_choices(v.cursor).is_some() {
            if let Some((ax, ay, aw, ah)) = self.cell_rect(v.cursor) {
                let bx = ax + aw + 1.0;
                let b = [bx, ay + 1.0, bx + CELL_BUTTON_W, ay + ah.min(22.0) - 1.0];
                g.rounded(b, 4.0, p.header);
                g.rounded_frame(b, 4.0, p.strong, 1.0);
                g.icon(0xE70D, b, 7.0, p.text);
            }
        }
        // charts float over the cells
        for (i, ch) in look.charts.iter().enumerate() {
            if let Some((x, y, w, h)) = self.chart_rect(i) {
                if x > cx1 || y > cy1 || x + w < l.cells_x || y + h < l.cells_y {
                    continue;
                }
                let data = v.plotted(ch);
                draw_chart(g, &p, ch, &data, x, y, w, h, self.chart_sel == Some(i));
            }
        }
        super::packages_ui::paint_bi_dashboard(self, g, l);
        self.paint_xray(l);
        self.paint_focus(l);
        self.paint_typing(l);
        self.paint_tag(l);
        g.pop_clip();
        self.paint_scroll_bar(l, true);
        // corner box
        g.fill(0.0, top, l.cells_x, l.cells_y, p.header, 1.0);
        g.line(l.cells_x - 0.5, top, l.cells_x - 0.5, l.cells_y, p.strong, 1.0);
        if self.painter.is_some() {
            g.icon(0xE771, [0.0, top, l.cells_x, l.cells_y], 13.0, p.accent);
        } else {
            // a click on the corner selects everything
            let (x, y) = (l.cells_x - 6.0, l.cells_y - 5.0);
            g.polygon(&[(x, y - 9.0), (x, y), (x - 9.0, y)], p.strong, 1.0);
        }
    }
}

/// The colour of a series (of a slice of a pie): the chart's own, or the usual one.
fn series_color(ch: &Chart, i: usize) -> u32 {
    ch.colors.get(i).copied().flatten().unwrap_or(SERIES_COLORS[i % SERIES_COLORS.len()])
}

/// Draws a chart into a box.
#[allow(clippy::too_many_arguments)]
pub fn draw_chart(g: &Gfx, p: &Palette, ch: &Chart, d: &ChartData, x: f32, y: f32, w: f32, h: f32, selected: bool) {
    g.rounded([x, y, x + w, y + h], 7.0, p.bg);
    g.rounded_frame([x + 0.5, y + 0.5, x + w - 0.5, y + h - 0.5], 7.0, if selected { p.sel_border } else { p.strong }, if selected { 2.0 } else { 1.0 });
    if selected {
        g.rounded([x + w - 10.0, y + h - 10.0, x + w + 1.0, y + h + 1.0], 3.0, p.sel_border);
    }
    let pie = matches!(ch.kind, ChartKind::Pie | ChartKind::Doughnut);
    let title = if !ch.title.is_empty() {
        ch.title.clone()
    } else if d.series.len() == 1 {
        d.series[0].0.clone()
    } else {
        String::new()
    };
    let mut top = y + 8.0;
    if !title.is_empty() {
        g.text(&title, Font::UiBold, x + 8.0, y + 4.0, x + w - 8.0, y + 28.0, p.text);
        top = y + 30.0;
    }
    let names: Vec<String> = if pie { d.categories.clone() } else { d.series.iter().map(|s| s.0.clone()).collect() };
    let legend_w = if ch.legend && !names.is_empty() { (w * 0.28).clamp(60.0, 150.0) } else { 0.0 };
    if legend_w > 0.0 {
        let lx = x + w - legend_w;
        for (i, n) in names.iter().enumerate().take(((h - (top - y) - 10.0) / 18.0).max(0.0) as usize) {
            let ly = top + 4.0 + i as f32 * 18.0;
            g.rounded([lx, ly + 4.0, lx + 10.0, ly + 14.0], 2.5, series_color(ch, i));
            g.text(n, Font::Ui, lx + 14.0, ly, x + w - 6.0, ly + 18.0, p.text);
        }
    }
    // titles of the axes: left of and below everything else (the bars of a bar chart lie down)
    let (below, beside) = if ch.kind == ChartKind::Bar { (&ch.y_title, &ch.x_title) } else { (&ch.x_title, &ch.y_title) };
    let (below, beside) = if pie { ("", "") } else { (below.as_str(), beside.as_str()) };
    let bottom_edge = y + h - if below.is_empty() { 0.0 } else { 18.0 };
    let left_edge = x + if beside.is_empty() { 0.0 } else { 18.0 };
    g.text(below, Font::UiCenter, x + 8.0, bottom_edge - 6.0, x + w - 8.0 - legend_w, bottom_edge + 14.0, p.text);
    if !beside.is_empty() {
        g.text_up(beside, [x + 2.0, top, x + 22.0, bottom_edge - 8.0], p.text);
    }
    let (mut px0, px1) = (left_edge + if pie { 12.0 } else { 52.0 }, x + w - 12.0 - legend_w);
    let headroom = if ch.labels && !pie && ch.kind != ChartKind::Bar { 16.0 } else { 4.0 };
    let (py0, py1) = (top + headroom, bottom_edge - if pie { 12.0 } else { 26.0 });
    if px1 - px0 < 30.0 || py1 - py0 < 30.0 {
        return;
    }
    let n = d.categories.len().min(2000);
    if pie {
        let values: Vec<f64> = d.series.first().map_or_else(Vec::new, |s| s.1.iter().take(n).map(|v| v.unwrap_or(0.0).max(0.0)).collect());
        let total: f64 = values.iter().sum();
        if total <= 0.0 {
            return;
        }
        let (cx, cy) = ((px0 + px1) / 2.0, (py0 + py1) / 2.0);
        let r = ((px1 - px0).min(py1 - py0) / 2.0 - 4.0).max(10.0);
        let inner = if ch.kind == ChartKind::Doughnut { r * 0.5 } else { 0.0 };
        let mut a = 0.0f32;
        for (i, v) in values.iter().enumerate() {
            let sweep = (v / total) as f32 * std::f32::consts::TAU;
            let fill = series_color(ch, i);
            g.slice(cx, cy, r, inner, a, a + sweep, fill);
            if ch.labels && v / total > 0.04 {
                let mid = a + sweep / 2.0;
                let lr = if inner > 0.0 { (r + inner) / 2.0 } else { r * 0.62 };
                let (lx, ly) = (cx + lr * mid.sin(), cy - lr * mid.cos());
                g.text(&format!("{:.0}%", v / total * 100.0), Font::UiBold, lx - 24.0, ly - 9.0, lx + 24.0, ly + 9.0, label_ink(fill));
            }
            a += sweep;
        }
        return;
    }
    if n == 0 {
        return;
    }
    if ch.kind.is_xy() {
        draw_xy(g, p, ch, d, [left_edge, px0, py0, px1, py1]);
        return;
    }
    let stacked = ch.kind == ChartKind::StackedColumn || ch.stack != Stack::Usual;
    let mut own;
    let d = if stacked && (ch.stack == Stack::Percent || matches!(ch.kind, ChartKind::Line | ChartKind::Area)) {
        own = d.clone();
        for i in 0..n {
            let total: f64 = d.series.iter().filter_map(|s| s.1.get(i).copied().flatten()).map(f64::abs).sum();
            let mut below = 0.0;
            for s in own.series.iter_mut() {
                let Some(Some(v)) = s.1.get_mut(i) else { continue };
                if ch.stack == Stack::Percent && total > 0.0 {
                    *v = *v / total * 100.0;
                }
                if matches!(ch.kind, ChartKind::Line | ChartKind::Area) {
                    below += *v;
                    *v = below;
                }
            }
        }
        &own
    } else {
        d
    };
    let stacked = stacked && !matches!(ch.kind, ChartKind::Line | ChartKind::Area);
    let (mut lo, mut hi) = (0.0f64, 0.0f64);
    if stacked {
        for i in 0..n {
            let (mut pos, mut neg) = (0.0, 0.0);
            for s in &d.series {
                let v = s.1.get(i).copied().flatten().unwrap_or(0.0);
                if v >= 0.0 {
                    pos += v;
                } else {
                    neg += v;
                }
            }
            hi = hi.max(pos);
            lo = lo.min(neg);
        }
    } else {
        for s in &d.series {
            for v in s.1.iter().take(n).flatten() {
                hi = hi.max(*v);
                lo = lo.min(*v);
            }
        }
    }
    if hi - lo <= 0.0 {
        hi = lo + 1.0;
    }
    let step = nice_step((hi - lo) / 5.0);
    let (lo, hi) = ((lo / step).floor() * step, (hi / step).ceil() * step);
    let horizontal = ch.kind == ChartKind::Bar;
    // room for the labels left of the plot
    let widest = if horizontal {
        d.categories.iter().take(n.min(60)).map(|c| g.measure(c, Font::Ui)).fold(0.0, f32::max)
    } else {
        g.measure(&tick_label(lo), Font::Ui).max(g.measure(&tick_label(hi), Font::Ui))
    };
    px0 = (left_edge + (widest + 16.0).clamp(36.0, w * 0.35)).min(px1 - 20.0);
    // value -> pixel along the value axis
    let vpos = |v: f64| -> f32 {
        let t = ((v - lo) / (hi - lo)) as f32;
        if horizontal {
            px0 + t * (px1 - px0)
        } else {
            py1 - t * (py1 - py0)
        }
    };
    let mut t = lo;
    let mut guard = 0;
    while t <= hi + step * 0.5 && guard < 50 {
        let pos = vpos(t);
        if horizontal {
            if ch.grid {
                g.line(pos, py0, pos, py1, p.grid, 1.0);
            }
            g.text(&tick_label(t), Font::UiCenter, pos - 30.0, py1 + 2.0, pos + 30.0, py1 + 20.0, p.muted);
        } else {
            if ch.grid {
                g.line(px0, pos, px1, pos, p.grid, 1.0);
            }
            g.text(&tick_label(t), Font::UiRight, left_edge + 2.0, pos - 9.0, px0 - 6.0, pos + 9.0, p.muted);
        }
        t += step;
        guard += 1;
    }
    // category axis
    let span = if horizontal { py1 - py0 } else { px1 - px0 };
    let gw = span / n as f32;
    // skip labels only when they would overlap
    let need = if horizontal { 18.0 } else { d.categories.iter().take(n).map(|c| c.chars().count()).max().unwrap_or(1).min(12) as f32 * 8.0 + 8.0 };
    let every = ((need / gw).ceil() as usize).max(1);
    let zero = vpos(0.0f64.clamp(lo, hi));
    if horizontal {
        g.line(zero, py0, zero, py1, p.strong, 1.0);
    } else {
        g.line(px0, zero, px1, zero, p.strong, 1.0);
    }
    for (i, c) in d.categories.iter().take(n).enumerate().step_by(every) {
        let mid = if horizontal { py0 + (i as f32 + 0.5) * gw } else { px0 + (i as f32 + 0.5) * gw };
        if horizontal {
            g.text(c, Font::UiRight, left_edge + 2.0, mid - 9.0, px0 - 6.0, mid + 9.0, p.muted);
        } else {
            g.text(c, Font::UiCenter, mid - gw * every as f32 / 2.0, py1 + 2.0, mid + gw * every as f32 / 2.0, py1 + 20.0, p.muted);
        }
    }
    let s_count = d.series.len().max(1);
    let mut labels = Vec::new();
    match ch.kind {
        ChartKind::Column | ChartKind::Bar if !stacked => {
            let bw = gw * 0.7 / s_count as f32;
            for (j, s) in d.series.iter().enumerate() {
                let color = series_color(ch, j);
                for (i, v) in s.1.iter().take(n).enumerate() {
                    let Some(v) = v else { continue };
                    let a = (if horizontal { py0 } else { px0 }) + i as f32 * gw + gw * 0.15 + j as f32 * bw;
                    let (b0, b1) = (zero.min(vpos(*v)), zero.max(vpos(*v)));
                    if horizontal {
                        g.fill(b0, a, b1, a + (bw - 1.0).max(0.5), color, 1.0);
                        if ch.labels && bw >= 17.0 {
                            let text = tick_label(*v);
                            if g.measure(&text, Font::UiBold) + 6.0 < b1 - b0 {
                                g.text(&text, Font::UiBold, b0, a, b1, a + bw, label_ink(color));
                            }
                        }
                    } else {
                        g.fill(a, b0, a + (bw - 1.0).max(0.5), b1, color, 1.0);
                        if ch.labels && bw > 6.0 {
                            labels.push((a + bw / 2.0, vpos(*v), *v)); // place after the series
                        }
                    }
                }
            }
        }
        ChartKind::StackedColumn | ChartKind::Column | ChartKind::Bar => {
            for i in 0..n {
                let (mut pos, mut neg) = (0.0f64, 0.0f64);
                let a = (if horizontal { py0 } else { px0 }) + i as f32 * gw + gw * 0.2;
                for (j, s) in d.series.iter().enumerate() {
                    let v = s.1.get(i).copied().flatten().unwrap_or(0.0);
                    let (from, to) = if v >= 0.0 {
                        pos += v;
                        (pos - v, pos)
                    } else {
                        neg += v;
                        (neg - v, neg)
                    };
                    let (b0, b1) = (vpos(from).min(vpos(to)), vpos(from).max(vpos(to)));
                    let color = series_color(ch, j);
                    if horizontal {
                        g.fill(b0, a, b1, a + gw * 0.6, color, 1.0);
                        let text = tick_label(v);
                        if ch.labels && gw * 0.6 >= 17.0 && g.measure(&text, Font::UiBold) + 6.0 < b1 - b0 {
                            g.text(&text, Font::UiBold, b0, a, b1, a + gw * 0.6, label_ink(color));
                        }
                        continue;
                    }
                    g.fill(a, b0, a + gw * 0.6, b1, color, 1.0);
                    if ch.labels && b1 - b0 > 17.0 {
                        let text = tick_label(v);
                        if g.measure(&text, Font::UiBold) + 4.0 < gw * 0.6 {
                            g.text(&text, Font::UiBold, a, b0, a + gw * 0.6, b1, label_ink(color));
                        }
                    }
                }
            }
        }
        ChartKind::Line | ChartKind::Area => {
            for (j, s) in d.series.iter().enumerate() {
                let color = series_color(ch, j);
                let pts: Vec<(f32, f32, f64)> =
                    s.1.iter().take(n).enumerate().filter_map(|(i, v)| v.map(|v| (px0 + (i as f32 + 0.5) * gw, vpos(v), v))).collect();
                if ch.kind == ChartKind::Area && pts.len() >= 2 {
                    let mut poly: Vec<(f32, f32)> = vec![(pts[0].0, zero)];
                    poly.extend(pts.iter().map(|p| (p.0, p.1)));
                    poly.push((pts[pts.len() - 1].0, zero));
                    g.polygon(&poly, color, 0.45);
                }
                let (dots, line) = ch.drawn(j);
                for w2 in pts.windows(2).filter(|_| line) {
                    g.line(w2[0].0, w2[0].1, w2[1].0, w2[1].1, color, 2.0);
                }
                if ch.kind == ChartKind::Line && pts.len() <= 200 {
                    for pt in &pts {
                        if dots {
                            g.circle(pt.0, pt.1, 3.0, color);
                        }
                        if ch.labels {
                            labels.push(*pt);
                        }
                    }
                }
            }
        }
        ChartKind::Pie | ChartKind::Doughnut | ChartKind::Scatter | ChartKind::ScatterLine => {}
    }
    draw_labels(g, p, labels, [px0, top - 4.0, px1, py1]);
}

/// Draw after all series so a later line never paints across earlier numbers.
/// Place the upper point's label first, moving close neighbours below the point.
fn draw_labels(g: &Gfx, p: &Palette, mut points: Vec<(f32, f32, f64)>, plot: [f32; 4]) {
    let [left, top, right, bottom] = plot;
    points.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut boxes: Vec<[f32; 4]> = Vec::new();
    for (x, y, value) in points {
        let text = tick_label(value);
        let half = (g.measure(&text, Font::Ui) + 4.0) / 2.0;
        let (x0, x1) = (x - half, x + half);
        if x0 < left - 4.0 || x1 > right + 4.0 {
            continue;
        }
        let offsets = if value < 0.0 { [13.0, -13.0] } else { [-13.0, 13.0] };
        for dy in offsets {
            let (y0, y1) = (y + dy - 8.5, y + dy + 8.5);
            if y0 < top || y1 > bottom || boxes.iter().any(|b| x0 < b[2] && x1 > b[0] && y0 < b[3] && y1 > b[1]) {
                continue;
            }
            boxes.push([x0, y0, x1, y1]);
            g.fill(x0, y0, x1, y1, p.bg, 0.9);
            g.text(&text, Font::UiCenter, x0, y0, x1, y1, p.text);
            break;
        }
    }
}

/// The plot area of an XY chart: both axes are numeric. `area` is [chart left, plot x0, y0, x1, y1].
fn draw_xy(g: &Gfx, p: &Palette, ch: &Chart, d: &ChartData, area: [f32; 5]) {
    let [x, px0, py0, px1, py1] = area;
    let n = d.x.len().min(5000);
    let bounds = |values: &mut dyn Iterator<Item = f64>| -> Option<(f64, f64, f64)> {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for v in values {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        if !lo.is_finite() || !hi.is_finite() {
            return None;
        }
        if hi - lo <= 0.0 {
            (lo, hi) = (lo - 0.5, hi + 0.5);
        }
        let step = nice_step((hi - lo) / 5.0);
        Some(((lo / step).floor() * step, (hi / step).ceil() * step, step))
    };
    let Some((xlo, xhi, xstep)) = bounds(&mut d.x.iter().take(n).flatten().copied()) else { return };
    let Some((ylo, yhi, ystep)) = bounds(&mut d.series.iter().flat_map(|s| s.1.iter().take(n).flatten().copied())) else { return };
    let xpos = |v: f64| px0 + ((v - xlo) / (xhi - xlo)) as f32 * (px1 - px0);
    let ypos = |v: f64| py1 - ((v - ylo) / (yhi - ylo)) as f32 * (py1 - py0);
    let ticks = |lo: f64, hi: f64, step: f64| (0..50).map(move |i| lo + step * i as f64).take_while(move |t| *t <= hi + step * 0.5);
    for t in ticks(ylo, yhi, ystep) {
        let pos = ypos(t);
        if ch.grid {
            g.line(px0, pos, px1, pos, p.grid, 1.0);
        }
        g.text(&tick_label(t), Font::UiRight, x + 2.0, pos - 9.0, px0 - 6.0, pos + 9.0, p.muted);
    }
    for t in ticks(xlo, xhi, xstep) {
        let pos = xpos(t);
        if ch.grid {
            g.line(pos, py0, pos, py1, p.grid, 1.0);
        }
        g.text(&tick_label(t), Font::UiCenter, pos - 30.0, py1 + 2.0, pos + 30.0, py1 + 20.0, p.muted);
    }
    g.line(px0, ypos(0.0f64.clamp(ylo, yhi)), px1, ypos(0.0f64.clamp(ylo, yhi)), p.strong, 1.0);
    g.line(xpos(0.0f64.clamp(xlo, xhi)), py0, xpos(0.0f64.clamp(xlo, xhi)), py1, p.strong, 1.0);
    let mut labels = Vec::new();
    for (j, s) in d.series.iter().enumerate() {
        let color = series_color(ch, j);
        let pts: Vec<(f32, f32, f64)> = d.x.iter().zip(&s.1).take(n).filter_map(|(a, b)| Some((xpos((*a)?), ypos((*b)?), (*b)?))).collect();
        let (points, line) = ch.drawn(j);
        if line {
            let mut last: Option<(f32, f32)> = None;
            for (a, b) in d.x.iter().zip(&s.1).take(n) {
                match (a, b) {
                    (Some(a), Some(b)) => {
                        let now = (xpos(*a), ypos(*b));
                        if let Some(from) = last.replace(now) {
                            g.line(from.0, from.1, now.0, now.1, color, 2.0);
                        }
                    }
                    // a row without an x value ends the line; one without a y value does not
                    (None, _) => last = None,
                    _ => {}
                }
            }
        }
        if points && (!line || pts.len() <= 30 || ch.marks.get(j) == Some(&Mark::Both)) {
            for pt in &pts {
                g.circle(pt.0, pt.1, 3.0, color);
                if ch.labels && pts.len() <= 30 {
                    labels.push(*pt);
                }
            }
        }
    }
    draw_labels(g, p, labels, [px0 - 24.0, py0 - 20.0, px1 + 8.0, py1]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_helpers() {
        assert_eq!(nice_step(23.0), 50.0);
        assert_eq!(nice_step(1.7), 2.0);
        assert_eq!(tick_label(20.0), "20");
        assert_eq!((tick_label(-1234567.0).as_str(), tick_label(400000.0).as_str(), tick_label(999.0).as_str()), ("-1,234,567", "400,000", "999"));
        assert_eq!(tick_label(0.25), "0.25");
        assert_eq!(pen_look(5), (3.0, Dash::Solid));
        assert!(luminance(0xFFFFFF) > 0.99 && luminance(0) < 0.01);
    }
}
