//! Painting: the toolbar, the formula bar strip, headers, cells with their formats (fills, fonts,
//! borders, data bars, merged blocks, notes, links, filter buttons), charts, sheet tabs and the
//! status bar.

use super::gfx::{Dash, Font, Gfx, Palette, TextSpec};
use super::inspect::{Hit, ID_INSPECTOR};
use super::menus::{Glyph, ID_ZOOM_100, ID_ZOOM_IN, ID_ZOOM_OUT, TOOLS};
use super::{App, Lay, Mode, COL_HDR_H, NAME_W, SB, STATUS_H, TAB_H, TOOL_H, TOP};
use super::{ID_SHEET_LIST, ID_STATUS_DETAILS, ID_TOOL_MORE};
use crate::model::Align;
use aegis_core::present::{Area, CellStyle, Chart, ChartData, ChartKind, HAlign, Look, BORDER_BOTTOM, BORDER_LEFT, BORDER_RIGHT, BORDER_TOP};
use aegis_core::{CellCoord, LOCKED_TEXT};
use std::collections::{HashMap, HashSet};

pub const FONT_BOX_W: f32 = 150.0;
pub const SIZE_BOX_W: f32 = 50.0;
const TOOL_W: f32 = 30.0;
const TOOL_TEXT_W: f32 = 34.0;
const SEP_W: f32 = 9.0;
/// Width of the filter and list buttons drawn in cells
pub const CELL_BUTTON_W: f32 = 16.0;

const SERIES_COLORS: [u32; 10] = [0x3466C2, 0xF5914B, 0x168378, 0xF4C654, 0x8861C5, 0x66C3D1, 0x264478, 0xBB4F73, 0x657083, 0x997300];

/// Toolbar buttons with their horizontal extent: (command, glyph, tooltip, x0, x1).
pub fn tool_layout() -> Vec<(usize, Glyph, &'static str, f32, f32)> {
    let mut x = 6.0 + FONT_BOX_W + 6.0 + SIZE_BOX_W + 10.0;
    let mut out = Vec::new();
    for &(id, glyph, tip) in TOOLS.iter() {
        let w = match glyph {
            Glyph::Sep => SEP_W,
            Glyph::Text(t) if t.chars().count() > 2 => TOOL_TEXT_W,
            _ => TOOL_W,
        };
        if glyph != Glyph::Sep {
            out.push((id, glyph, tip, x, x + w));
        }
        x += w + 1.0;
    }
    out
}

/// Painting and pointer input use exactly the same visible commands.
pub fn toolbar(width: f32) -> Vec<(usize, Glyph, &'static str, f32, f32)> {
    let mut tools = tool_layout();
    let inspector = width >= 760.0;
    let end = width - if inspector { 86.0 } else { 6.0 };
    if tools.last().is_some_and(|t| t.4 > end) {
        tools.retain(|t| t.4 <= end - 60.0);
        tools.push((ID_TOOL_MORE, Glyph::Text("더보기 ▾"), "숨겨진 도구 보기", end - 56.0, end));
    }
    if inspector {
        tools.push((ID_INSPECTOR, Glyph::Text("검사기"), "검사기 열기 또는 닫기 (Ctrl+Shift+I)", width - 76.0, width - 8.0));
    }
    tools
}

/// Reserve fixed space for the list and add buttons. Anchor at the
/// active tab, then fit its neighbours without measuring the whole book.
fn sheet_tabs(count: usize, active: usize, end: f32, width: impl Fn(usize) -> f32) -> Vec<(usize, f32, f32)> {
    let room = end - 100.0;
    if room < 32.0 || active >= count {
        return Vec::new();
    }
    let mut first = active;
    let mut used = width(active).min(room);
    while first > 0 {
        let w = width(first - 1) + 2.0;
        if used + w > room {
            break;
        }
        first -= 1;
        used += w;
    }
    let mut x = 62.0;
    let mut tabs = Vec::new();
    for i in first..count {
        let w = width(i).min(room);
        if x + w > end - 38.0 + 0.01 {
            break;
        }
        tabs.push((i, x, x + w));
        x += w + 2.0;
    }
    tabs
}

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

fn is_plain(st: &CellStyle) -> bool {
    st.font_name.is_empty() && st.font_tenths == 0 && !st.bold && !st.italic && !st.underline && !st.wrap
}

/// Axis labels: whole numbers plainly, others with at most four decimals.
fn tick_label(t: f64) -> String {
    if t.abs() >= 1e9 || (t != 0.0 && t.abs() < 1e-4) {
        return format!("{t:.2e}");
    }
    if (t - t.round()).abs() < 1e-9 {
        return format!("{}", t.round() as i64);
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
    fn draw_cell(&self, at: CellCoord, x0: f32, y0: f32, w: f32, h: f32, ext: &mut HashMap<usize, (f64, f64, f64)>, merged: bool) {
        let g = &self.gfx;
        let v = &self.view;
        let p = &self.pal;
        let look = v.look();
        let (st, bar) = v.paint_style(at, ext);
        if let Some(f) = st.fill_color {
            g.fill(x0, y0, x0 + w, y0 + h, f, 1.0);
        } else if merged {
            g.fill(x0, y0, x0 + w, y0 + h, p.bg, 1.0);
        }
        if let Some(b) = bar {
            let bw = ((w - 4.0) * b.fraction.clamp(0.0, 1.0) as f32).max(0.0);
            g.fill(x0 + 2.0, y0 + 3.0, x0 + 2.0 + bw, y0 + h - 3.0, b.color, 0.55);
        }
        if !(self.mode != Mode::Ready && at == v.cursor) {
            let (text, align) = v.shown(at);
            if !text.is_empty() {
                let link = look.links.contains_key(&at);
                let color = if text == LOCKED_TEXT { p.muted } else { self.text_color(&st, at, link) };
                // room for the filter button in a title cell
                let right = if self.filter_button(at) { x0 + w - CELL_BUTTON_W - 2.0 } else { x0 + w - 4.0 };
                if is_plain(&st) && !link {
                    let font = match align {
                        Align::Left => Font::CellLeft,
                        Align::Center => Font::CellCenter,
                        Align::Right => Font::CellRight,
                    };
                    g.text(&text, font, x0 + 4.0, y0, right, y0 + h, color);
                } else {
                    let size = if st.font_tenths > 0 { st.font_tenths as f32 / 10.0 * 4.0 / 3.0 } else { 13.0 } * v.zoom;
                    let spec = TextSpec {
                        family: &st.font_name,
                        size,
                        bold: st.bold,
                        italic: st.italic,
                        underline: st.underline || link,
                        align: match align {
                            Align::Left => 0,
                            Align::Center => 1,
                            Align::Right => 2,
                        },
                        wrap: st.wrap,
                    };
                    g.styled_text(&text, &spec, x0 + 4.0, y0 + 1.0, right, y0 + h - 1.0, color);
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

    /// True when a cell is a title of the AutoFilter (it shows a drop-down button).
    pub(super) fn filter_button(&self, at: CellCoord) -> bool {
        self.view.look().filter.as_ref().is_some_and(|f| at.row == f.header_row && (f.c0..=f.c1).contains(&at.col))
    }

    pub(super) fn paint(&mut self) -> windows::core::Result<()> {
        self.gfx.begin(self.hwnd)?;
        let l = self.lay();
        let p = self.pal;
        let g = &self.gfx;
        let v = &self.view;
        g.clear(p.bg);
        self.ui.hits.borrow_mut().clear();

        self.paint_toolbar(&l);
        // formula bar strip
        g.fill(0.0, TOOL_H, l.w, TOP, p.panel, 1.0);
        let fx = 6.0 + NAME_W;
        g.styled_text(
            "fx",
            &TextSpec { family: "Segoe UI", size: 14.0, bold: true, italic: true, underline: false, align: 1, wrap: false },
            fx + 4.0,
            TOOL_H + 6.0,
            fx + 30.0,
            TOOL_H + 30.0,
            p.sel_border,
        );
        g.line(0.0, TOP - 0.5, l.w, TOP - 0.5, p.strong, 1.0);
        self.paint_kpi(&l);
        self.paint_banner(&l);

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
            g.text(&label, Font::Header, x0 + 2.0, top, x0 + w - 2.0, hdr1, if on { p.text } else { p.muted });
            self.paint_profile_header(&l, c, x0, w);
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
            g.line(4.0, y0 + rh - 0.5, l.cells_x, y0 + rh - 0.5, p.strong, 1.0);
            let hidden_before = r > 0 && v.row_hidden(r - 1) && (i == 0 || rows[i - 1].0 != r - 1);
            if hidden_before {
                g.line(4.0, y0 + 1.0, l.cells_x - 4.0, y0 + 1.0, p.accent, 2.0);
            }
        }
        g.line(l.cells_x - 0.5, top, l.cells_x - 0.5, l.grid_bottom, p.strong, 1.0);
        g.line(0.0, l.cells_y - 0.5, gx1, l.cells_y - 0.5, p.strong, 1.0);
        self.paint_outline(&l, &rows, false);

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
        let mut ext = HashMap::new();
        for &(r, y, rh) in &rows {
            for &(c, x, w) in &cols {
                let at = CellCoord::new(r, c);
                if !covered.contains(&at) {
                    self.draw_cell(at, l.cells_x + x, l.cells_y + y, w, rh, &mut ext, false);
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
                self.draw_cell(m.start(), x0, y0, x1 - x0, y1 - y0, &mut ext, true);
                g.line(x1 - 0.5, y0, x1 - 0.5, y1, p.grid, 1.0);
                g.line(x0, y1 - 0.5, x1, y1 - 0.5, p.grid, 1.0);
            }
        }
        // filter buttons on the title row
        if let Some(f) = &look.filter {
            if let Some(&(_, y, rh)) = rows.iter().find(|r| r.0 == f.header_row) {
                for &(c, x, w) in cols.iter().filter(|c| c.0 >= f.c0 && c.0 <= f.c1) {
                    let (bx1, by0) = (l.cells_x + x + w - 2.0, l.cells_y + y + (rh - CELL_BUTTON_W) / 2.0);
                    let active = f.criteria.contains_key(&c) || f.values.contains_key(&c);
                    g.fill(bx1 - CELL_BUTTON_W, by0, bx1, by0 + CELL_BUTTON_W, if active { p.header_sel } else { p.header }, 1.0);
                    g.frame(bx1 - CELL_BUTTON_W + 0.5, by0 + 0.5, bx1 - 0.5, by0 + CELL_BUTTON_W - 0.5, p.strong, 1.0);
                    g.text(
                        if active { "▼" } else { "▾" },
                        Font::UiCenter,
                        bx1 - CELL_BUTTON_W,
                        by0,
                        bx1,
                        by0 + CELL_BUTTON_W,
                        if active { p.accent } else { p.muted },
                    );
                }
            }
        }
        self.paint_outline(&l, &rows, true);
        self.paint_outliers(&l, &rows, &cols);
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
                g.fill(bx, ay, bx + CELL_BUTTON_W, ay + ah.min(22.0), p.header, 1.0);
                g.frame(bx + 0.5, ay + 0.5, bx + CELL_BUTTON_W - 0.5, ay + ah.min(22.0) - 0.5, p.strong, 1.0);
                g.text("▾", Font::UiCenter, bx, ay, bx + CELL_BUTTON_W, ay + ah.min(22.0), p.text);
            }
        }
        // charts float over the cells
        let value = |c: CellCoord| v.sheet().value(c);
        for (i, ch) in look.charts.iter().enumerate() {
            if let Some((x, y, w, h)) = self.chart_rect(i) {
                if x > cx1 || y > cy1 || x + w < l.cells_x || y + h < l.cells_y {
                    continue;
                }
                let data = Look::chart_data(ch, &value);
                draw_chart(g, &p, ch, &data, x, y, w, h, self.chart_sel == Some(i));
            }
        }
        super::packages_ui::paint_bi_dashboard(self, g, &l);
        self.paint_xray(&l);
        self.paint_focus(&l);
        self.paint_tag(&l);
        g.pop_clip();
        // corner box
        g.fill(0.0, top, l.cells_x, l.cells_y, p.header, 1.0);
        g.line(l.cells_x - 0.5, top, l.cells_x - 0.5, l.cells_y, p.strong, 1.0);
        if self.painter.is_some() {
            g.text("🖌", Font::UiCenter, 0.0, top, l.cells_x, l.cells_y, p.accent);
        }

        // sheet tabs
        let ty = l.grid_bottom;
        g.fill(0.0, ty, l.w, ty + TAB_H, p.panel, 1.0);
        g.line(0.0, ty + 0.5, l.w, ty + 0.5, p.strong, 1.0);
        let tabs = sheet_tabs(v.wb.sheets().len(), v.sheet, l.tabs_w, |i| (g.measure(&v.wb.sheets()[i].name, Font::UiBold) + 26.0).clamp(64.0, 220.0));
        g.text("시트 ▾", Font::UiBold, 4.0, ty, 58.0, ty + TAB_H, p.text);
        self.ui.hit(4.0, ty, 58.0, ty + TAB_H, Hit::Cmd(ID_SHEET_LIST));
        for &(i, x, end) in &tabs {
            let s = &v.wb.sheets()[i];
            let w = end - x;
            let active = i == v.sheet;
            if active {
                g.rounded([x, ty + 4.0, x + w, ty + TAB_H - 3.0], 5.0, p.bg);
                g.fill(x, ty + TAB_H - 5.0, x + w, ty + TAB_H - 3.0, p.sel_border, 1.0);
            }
            g.text(
                &s.name,
                if active { Font::UiBold } else { Font::UiCenter },
                x + 6.0,
                ty + 1.0,
                x + w - 6.0,
                ty + TAB_H - 4.0,
                if active { p.sel_border } else { p.text },
            );
            g.line(x + w + 0.5, ty + 7.0, x + w + 0.5, ty + TAB_H - 7.0, p.strong, 1.0);
        }
        let x = tabs.last().map_or(58.0, |t| t.2);
        let plus = (x + 4.0, x + 32.0);
        g.rounded([plus.0, ty + 6.0, plus.1, ty + TAB_H - 6.0], 5.0, p.header_sel);
        g.text("＋", Font::UiBold, plus.0, ty, plus.1, ty + TAB_H, p.sel_border);

        self.paint_panel(&l);
        // status bar
        let sy = l.h - STATUS_H;
        g.fill(0.0, sy, l.w, l.h, p.panel, 1.0);
        g.line(0.0, sy + 0.5, l.w, sy + 0.5, p.strong, 1.0);
        let mode = match self.mode {
            Mode::Ready => "준비",
            Mode::Enter => "입력",
            Mode::Edit => "편집",
        };
        g.rounded([6.0, sy + 4.0, 56.0, l.h - 4.0], 5.0, p.header_sel);
        g.text(mode, Font::UiBold, 6.0, sy, 56.0, l.h, p.sel_border);
        let mut message_x = 66.0;
        if !self.ui.xray_summary.borrow().is_empty() && (l.panel_x == l.w || self.ui.tab != super::inspect::Tab::Dag) {
            g.rounded([62.0, sy + 4.0, 122.0, l.h - 4.0], 5.0, p.bg);
            g.text("X-Ray", Font::UiBold, 62.0, sy, 122.0, l.h, p.sel_border);
            self.ui.hit(62.0, sy, 122.0, l.h, Hit::Cmd(super::ID_XRAY_DETAILS));
            message_x = 130.0;
        }
        let zoom = format!("{}%", (v.zoom * 100.0).round());
        let z = l.w - 112.0;
        for (a, b, label, id) in [(0.0, 28.0, "−", ID_ZOOM_OUT), (28.0, 78.0, zoom.as_str(), ID_ZOOM_100), (78.0, 106.0, "＋", ID_ZOOM_IN)] {
            g.text(label, Font::UiBold, z + a, sy, z + b, l.h, p.text);
            self.ui.hit(z + a, sy, z + b, l.h, Hit::Cmd(id));
        }
        g.line(z - 4.5, sy + 6.0, z - 4.5, l.h - 6.0, p.strong, 1.0);
        let mut stats = v.stats().unwrap_or_default();
        if v.filtered_count() > 0 {
            stats = format!("필터로 {}행 숨김    {stats}", v.filtered_count());
        }
        let tip = self.hover_tool.and_then(|id| toolbar(l.w).into_iter().find(|t| t.0 == id).map(|t| t.2));
        let message = if self.status_err { self.status.as_str() } else { tip.unwrap_or(&self.status) };
        let mut right = z - 14.0;
        let sw = g.measure(&stats, Font::UiRight) + 6.0;
        if sw > 6.0 && right - sw >= message_x + if message.is_empty() { 0.0 } else { 120.0 } {
            g.text(&stats, Font::UiRight, right - sw, sy, right, l.h, p.text);
            right -= sw + 16.0;
        }
        let color = if self.status_err { p.red } else { p.muted };
        if (tip.is_none() || self.status_err) && (g.measure(message, Font::Ui) > right - message_x - 2.0 || message.contains('\n')) {
            g.text("자세히", Font::UiBold, right - 48.0, sy, right, l.h, p.sel_border);
            self.ui.hit(right - 48.0, sy, right, l.h, Hit::Cmd(ID_STATUS_DETAILS));
            right -= 52.0;
        }
        g.text(message.lines().next().unwrap_or(""), Font::Ui, message_x, sy, right, l.h, color);
        self.paint_assist(&l);
        self.gfx.end()?;
        self.tabs = tabs;
        self.plus_tab = plus;
        Ok(())
    }

    fn paint_toolbar(&self, l: &Lay) {
        let g = &self.gfx;
        let p = self.pal;
        g.fill(0.0, 0.0, l.w, TOOL_H, p.panel, 1.0);
        g.line(0.0, TOOL_H - 0.5, l.w, TOOL_H - 0.5, p.grid, 1.0);
        let st = self.view.style(self.view.cursor);
        let (y0, y1) = (5.0, TOOL_H - 5.0);
        let mut prev = 222.0;
        for (id, glyph, _, x0, x1) in toolbar(l.w) {
            if x0 - prev > 6.0 && id != ID_INSPECTOR && id != ID_TOOL_MORE {
                g.line(x0 - 5.5, 10.0, x0 - 5.5, TOOL_H - 10.0, p.strong, 1.0);
            }
            prev = x1;
            if x1 > l.w {
                break;
            }
            let on = match id {
                ID_INSPECTOR => self.ui.inspector,
                super::menus::ID_BOLD => st.bold,
                super::menus::ID_ITALIC => st.italic,
                super::menus::ID_UNDERLINE => st.underline,
                super::menus::ID_ALIGN_LEFT => st.align == HAlign::Left,
                super::menus::ID_ALIGN_CENTER => st.align == HAlign::Center,
                super::menus::ID_ALIGN_RIGHT => st.align == HAlign::Right,
                super::menus::ID_WRAP => st.wrap,
                super::menus::ID_MERGE => self.view.merge_at(self.view.cursor).is_some(),
                super::menus::ID_FILTER => self.view.look().filter.is_some(),
                super::assist::ID_PAINTER => self.painter.is_some(),
                _ => false,
            };
            if on {
                g.rounded([x0, y0, x1, y1], 5.0, p.header_sel);
            } else if self.hover_tool == Some(id) {
                g.rounded([x0, y0, x1, y1], 5.0, p.grid);
            } else if matches!(id, ID_INSPECTOR | ID_TOOL_MORE) {
                g.rounded([x0, y0, x1, y1], 5.0, p.bg);
            }
            let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
            let spec = |bold, italic, underline| TextSpec { family: "Segoe UI", size: 14.0, bold, italic, underline, align: 1, wrap: false };
            match glyph {
                Glyph::Bold => g.styled_text("B", &spec(true, false, false), x0, y0, x1, y1, p.text),
                Glyph::Italic => g.styled_text("I", &spec(false, true, false), x0, y0, x1, y1, p.text),
                Glyph::Underline => g.styled_text("U", &spec(false, false, true), x0, y0, x1, y1, p.text),
                Glyph::AlignLeft | Glyph::AlignCenter | Glyph::AlignRight => {
                    for (k, len) in [14.0, 9.0, 14.0, 9.0].iter().enumerate() {
                        let y = cy - 6.0 + k as f32 * 4.0;
                        let (a, b) = match glyph {
                            Glyph::AlignLeft => (cx - 7.0, cx - 7.0 + len),
                            Glyph::AlignRight => (cx + 7.0 - len, cx + 7.0),
                            _ => (cx - len / 2.0, cx + len / 2.0),
                        };
                        g.line(a, y, b, y, p.text, 1.5);
                    }
                }
                Glyph::Borders => {
                    g.frame(cx - 7.0, cy - 7.0, cx + 7.0, cy + 7.0, p.text, 1.0);
                    g.line_dashed(cx, cy - 7.0, cx, cy + 7.0, p.muted, 1.0, Dash::Dotted);
                    g.line_dashed(cx - 7.0, cy, cx + 7.0, cy, p.muted, 1.0, Dash::Dotted);
                    g.line(cx - 7.0, cy + 7.0, cx + 7.0, cy + 7.0, p.text, 2.0);
                }
                Glyph::FillColor => {
                    g.polygon(&[(cx - 6.0, cy - 3.0), (cx, cy - 9.0), (cx + 6.0, cy - 3.0), (cx, cy + 3.0)], p.muted, 1.0);
                    g.fill(cx - 8.0, cy + 5.0, cx + 8.0, cy + 9.0, self.last_fill, 1.0);
                }
                Glyph::FontColor => {
                    g.styled_text("A", &spec(true, false, false), x0, y0 - 3.0, x1, y1 - 3.0, p.text);
                    g.fill(cx - 8.0, cy + 5.0, cx + 8.0, cy + 9.0, self.last_font, 1.0);
                }
                Glyph::Chart => {
                    for (k, hgt) in [6.0, 12.0, 9.0].iter().enumerate() {
                        let bx = cx - 7.0 + k as f32 * 5.5;
                        g.fill(bx, cy + 7.0 - hgt, bx + 4.0, cy + 7.0, SERIES_COLORS[k], 1.0);
                    }
                }
                Glyph::Painter => {
                    // a paint brush: the bristles, the ferrule and the handle
                    g.fill(cx - 7.0, cy - 8.0, cx + 5.0, cy - 2.0, self.last_fill, 1.0);
                    g.frame(cx - 7.0, cy - 8.0, cx + 5.0, cy - 2.0, p.text, 1.0);
                    g.line(cx + 5.0, cy - 5.0, cx + 8.0, cy - 5.0, p.text, 1.2);
                    g.line(cx + 8.0, cy - 5.0, cx + 8.0, cy, p.text, 1.2);
                    g.line(cx + 8.0, cy, cx - 1.0, cy + 1.0, p.text, 1.2);
                    g.fill(cx - 2.5, cy + 1.0, cx + 0.5, cy + 9.0, p.text, 1.0);
                }
                Glyph::Text(t) => {
                    let enabled = match id {
                        super::menus::ID_NAV_BACK => self.view.nav.back_label().is_some(),
                        super::menus::ID_NAV_FORWARD => self.view.nav.forward_label().is_some(),
                        _ => true,
                    };
                    g.text(t, Font::UiCenter, x0, y0, x1, y1, if enabled { p.text } else { p.muted })
                }
                Glyph::Sep => {}
            }
        }
    }
}

/// Draws a chart into a box.
#[allow(clippy::too_many_arguments)]
pub fn draw_chart(g: &Gfx, p: &Palette, ch: &Chart, d: &ChartData, x: f32, y: f32, w: f32, h: f32, selected: bool) {
    g.fill(x, y, x + w, y + h, p.bg, 1.0);
    g.frame(x + 0.5, y + 0.5, x + w - 0.5, y + h - 0.5, if selected { p.sel_border } else { p.strong }, if selected { 2.0 } else { 1.0 });
    if selected {
        g.fill(x + w - 8.0, y + h - 8.0, x + w - 1.0, y + h - 1.0, p.sel_border, 1.0);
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
            g.fill(lx, ly + 4.0, lx + 10.0, ly + 14.0, SERIES_COLORS[i % SERIES_COLORS.len()], 1.0);
            g.text(n, Font::Ui, lx + 14.0, ly, x + w - 6.0, ly + 18.0, p.text);
        }
    }
    let (px0, px1) = (x + if pie { 12.0 } else { 52.0 }, x + w - 12.0 - legend_w);
    let headroom = if ch.labels && !pie && ch.kind != ChartKind::Bar { 16.0 } else { 4.0 };
    let (py0, py1) = (top + headroom, y + h - if pie { 12.0 } else { 26.0 });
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
            let fill = SERIES_COLORS[i % SERIES_COLORS.len()];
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
        draw_xy(g, p, ch, d, [x, px0, py0, px1, py1]);
        return;
    }
    let stacked = ch.kind == ChartKind::StackedColumn;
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
            g.text(&tick_label(t), Font::UiRight, x + 2.0, pos - 9.0, px0 - 6.0, pos + 9.0, p.muted);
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
            g.text(c, Font::UiRight, x + 2.0, mid - 9.0, px0 - 6.0, mid + 9.0, p.muted);
        } else {
            g.text(c, Font::UiCenter, mid - gw * every as f32 / 2.0, py1 + 2.0, mid + gw * every as f32 / 2.0, py1 + 20.0, p.muted);
        }
    }
    let s_count = d.series.len().max(1);
    let mut labels = Vec::new();
    match ch.kind {
        ChartKind::Column | ChartKind::Bar => {
            let bw = gw * 0.7 / s_count as f32;
            for (j, s) in d.series.iter().enumerate() {
                let color = SERIES_COLORS[j % SERIES_COLORS.len()];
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
        ChartKind::StackedColumn => {
            for i in 0..n {
                let (mut pos, mut neg) = (0.0f64, 0.0f64);
                let a = px0 + i as f32 * gw + gw * 0.2;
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
                    let color = SERIES_COLORS[j % SERIES_COLORS.len()];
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
                let color = SERIES_COLORS[j % SERIES_COLORS.len()];
                let pts: Vec<(f32, f32, f64)> =
                    s.1.iter().take(n).enumerate().filter_map(|(i, v)| v.map(|v| (px0 + (i as f32 + 0.5) * gw, vpos(v), v))).collect();
                if ch.kind == ChartKind::Area && pts.len() >= 2 {
                    let mut poly: Vec<(f32, f32)> = vec![(pts[0].0, zero)];
                    poly.extend(pts.iter().map(|p| (p.0, p.1)));
                    poly.push((pts[pts.len() - 1].0, zero));
                    g.polygon(&poly, color, 0.45);
                }
                for w2 in pts.windows(2) {
                    g.line(w2[0].0, w2[0].1, w2[1].0, w2[1].1, color, 2.0);
                }
                if ch.kind == ChartKind::Line && pts.len() <= 200 {
                    for pt in &pts {
                        g.circle(pt.0, pt.1, 3.0, color);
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
        let color = SERIES_COLORS[j % SERIES_COLORS.len()];
        let pts: Vec<(f32, f32, f64)> = d.x.iter().zip(&s.1).take(n).filter_map(|(a, b)| Some((xpos((*a)?), ypos((*b)?), (*b)?))).collect();
        if ch.kind == ChartKind::ScatterLine {
            for w2 in pts.windows(2) {
                g.line(w2[0].0, w2[0].1, w2[1].0, w2[1].1, color, 2.0);
            }
        }
        if ch.kind == ChartKind::Scatter || pts.len() <= 30 {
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
    fn narrow_layout_keeps_actions_and_active_sheet_visible() {
        for width in [320.0, 460.0, 759.0, 760.0, 980.0, 1280.0] {
            let tools = toolbar(width);
            assert!(tools.windows(2).all(|w| w[0].4 <= w[1].3));
            assert!(tools.iter().all(|t| t.3 >= 212.0 && t.4 <= width));
            assert_eq!(tools.iter().any(|t| t.0 == ID_TOOL_MORE), width < 1100.0);
            for active in [0, 5, 99] {
                let tabs = sheet_tabs(100, active, width * 0.6, |i| if i % 2 == 0 { 64.0 } else { 220.0 });
                assert!(tabs.iter().any(|t| t.0 == active));
                assert!(tabs.last().unwrap().2 + 32.0 <= width * 0.6);
            }
        }
    }

    #[test]
    fn axis_helpers() {
        assert_eq!(nice_step(23.0), 50.0);
        assert_eq!(nice_step(1.7), 2.0);
        assert_eq!(tick_label(20.0), "20");
        assert_eq!(tick_label(0.25), "0.25");
        assert_eq!(pen_look(5), (3.0, Dash::Solid));
        assert!(luminance(0xFFFFFF) > 0.99 && luminance(0) < 0.01);
        let tools = tool_layout();
        assert!(tools.windows(2).all(|w| w[0].4 <= w[1].3), "buttons do not overlap");
    }
}
