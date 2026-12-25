//! Direct2D / DirectWrite drawing in device-independent pixels.

use crate::recent::Recent;
use std::cell::{Cell, RefCell};
use std::hash::{DefaultHasher, Hash, Hasher};
use windows::core::{w, Interface, Result, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

pub use super::theme::Palette;

const D2DERR_RECREATE_TARGET: i32 = 0x8899_000Cu32 as i32;
/// Windows 11 and Windows 10 name their icon fonts differently; the code points are the same.
const ICON_FONTS: [(PCWSTR, &str); 2] = [(w!("Segoe Fluent Icons"), "Segoe Fluent Icons"), (w!("Segoe MDL2 Assets"), "Segoe MDL2 Assets")];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Font {
    CellLeft,
    CellCenter,
    CellRight,
    Header,
    Ui,
    UiCenter,
    UiRight,
    UiBold,
    /// what is typed in the boxes around the sheet; the same size as in the native edit boxes
    Field,
}

/// family, size in tenths of a DIP, bold, italic, alignment, wrap
type FormatKey = (String, u32, bool, bool, u8, bool);

pub struct Gfx {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    rt: Option<ID2D1RenderTarget>,
    /// the window's target (absent while drawing into a bitmap)
    hwnd_rt: Option<ID2D1HwndRenderTarget>,
    /// `--snapshot`: frames go into this bitmap instead of the window
    offscreen: Option<windows::Win32::Graphics::Imaging::IWICBitmap>,
    brush: Option<ID2D1SolidColorBrush>,
    formats: Vec<IDWriteTextFormat>,
    dpi: f32,
    /// colour of the brush now
    ink: Cell<Option<(u32, f32)>>,
    /// text formats of styled cells, by (family, size x 10, bold, italic, align, wrap)
    styled: RefCell<Vec<(FormatKey, IDWriteTextFormat)>>,
    /// texts laid out lately: finding the glyphs and their places takes most of the time of a frame
    texts: RefCell<Recent<u64, Laid>>,
    /// dashed and dotted pens
    strokes: Vec<ID2D1StrokeStyle>,
    icon_font: &'static str,
    /// frames are shown without waiting for the screen (to measure how long they take)
    pub immediate: bool,
    /// ms the last frame took to finish once everything was handed over
    pub finish_ms: f64,
}

/// Texts kept between frames before the older ones go
const KEPT_TEXTS: usize = 6000;

/// A text laid out in a box.
struct Laid {
    text: Box<str>,
    /// format (see [`Gfx::styled_format`]) and whether it is underlined
    look: (usize, bool),
    layout: IDWriteTextLayout,
    /// width and height of the box it is laid out in now
    room: Cell<(f32, f32)>,
    /// width of the text, once asked for
    width: Cell<Option<f32>>,
}

impl Laid {
    /// Lays the text out in a box of another size.
    fn fit(&self, size: (f32, f32)) {
        let was = self.room.replace(size);
        unsafe {
            if was.0 != size.0 {
                let _ = self.layout.SetMaxWidth(size.0);
            }
            if was.1 != size.1 {
                let _ = self.layout.SetMaxHeight(size.1);
            }
        }
    }
}

/// A part of a text in its own colour: start and length in UTF-16 units.
pub type Run = (u32, u32, u32);

/// Font and layout of a styled cell's text.
#[derive(Clone, Debug, PartialEq)]
pub struct TextSpec<'a> {
    pub family: &'a str,
    /// size in DIPs, zoom included
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// 0 left, 1 centre, 2 right
    pub align: u8,
    pub wrap: bool,
}

/// Line patterns of cell borders.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dash {
    Solid,
    Dashed,
    Dotted,
}

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: ((rgb >> 16) & 0xFF) as f32 / 255.0, g: ((rgb >> 8) & 0xFF) as f32 / 255.0, b: (rgb & 0xFF) as f32 / 255.0, a }
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x0, top: y0, right: x1, bottom: y1 }
}

impl Gfx {
    pub fn new(dpi: f32, zoom: f32) -> Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut strokes = Vec::new();
            for style in [D2D1_DASH_STYLE_DASH, D2D1_DASH_STYLE_DOT] {
                let props = D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_FLAT,
                    endCap: D2D1_CAP_STYLE_FLAT,
                    dashCap: D2D1_CAP_STYLE_FLAT,
                    lineJoin: D2D1_LINE_JOIN_MITER,
                    miterLimit: 10.0,
                    dashStyle: style,
                    dashOffset: 0.0,
                };
                strokes.push(d2d.CreateStrokeStyle(&props, None)?);
            }
            let mut fonts = None;
            dw.GetSystemFontCollection(&mut fonts, false)?;
            let installed = |name: PCWSTR| {
                let (mut at, mut found) = (0, BOOL(0));
                fonts.as_ref().is_some_and(|f| f.FindFamilyName(name, &mut at, &mut found).is_ok() && found.as_bool())
            };
            let icon_font = ICON_FONTS.iter().find(|f| installed(f.0)).unwrap_or(&ICON_FONTS[1]).1;
            let mut g = Gfx {
                d2d,
                dw,
                rt: None,
                hwnd_rt: None,
                offscreen: None,
                brush: None,
                formats: Vec::new(),
                dpi,
                ink: Cell::new(None),
                styled: RefCell::new(Vec::new()),
                texts: RefCell::default(),
                strokes,
                icon_font,
                immediate: false,
                finish_ms: 0.0,
            };
            g.make_formats(zoom)?;
            Ok(g)
        }
    }

    /// Whether a font family can show its own name (icon and symbol fonts cannot).
    pub fn has_letters(&self, family: &str) -> bool {
        if ICON_FONTS.iter().any(|f| unsafe { f.0.to_string() }.is_ok_and(|n| n == family)) {
            return false;
        }
        let name: Vec<u16> = family.encode_utf16().chain([0]).collect();
        let symbol = || unsafe {
            let mut fonts = None;
            self.dw.GetSystemFontCollection(&mut fonts, false).ok()?;
            let fonts = fonts?;
            let (mut at, mut found) = (0, BOOL(0));
            fonts.FindFamilyName(PCWSTR(name.as_ptr()), &mut at, &mut found).ok()?;
            if !found.as_bool() {
                return None;
            }
            let font =
                fonts.GetFontFamily(at).ok()?.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL).ok()?;
            Some(font.IsSymbolFont().as_bool())
        };
        !symbol().unwrap_or(false)
    }

    /// Text formats; the cell fonts follow the zoom.
    pub fn make_formats(&mut self, zoom: f32) -> Result<()> {
        let specs = [
            (13.0 * zoom, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_FONT_WEIGHT_NORMAL),
            (13.0 * zoom, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_FONT_WEIGHT_NORMAL),
            (13.0 * zoom, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_FONT_WEIGHT_NORMAL),
            (12.0 * zoom.min(1.5), DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_FONT_WEIGHT_NORMAL),
            (12.0, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_FONT_WEIGHT_NORMAL),
            (12.0, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_FONT_WEIGHT_NORMAL),
            (12.0, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_FONT_WEIGHT_NORMAL),
            (12.0, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            (14.0, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_FONT_WEIGHT_NORMAL),
        ];
        let mut out = Vec::new();
        for (size, align, weight) in specs {
            unsafe {
                let f = self.dw.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
                f.SetTextAlignment(align)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                out.push(f);
            }
        }
        self.formats = out;
        self.texts.borrow_mut().clear();
        Ok(())
    }

    fn format(&self, f: Font) -> &IDWriteTextFormat {
        &self.formats[f as usize]
    }

    pub fn set_dpi(&mut self, dpi: f32) {
        self.dpi = dpi;
        if let Some(rt) = &self.rt {
            unsafe { rt.SetDpi(dpi, dpi) };
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if let Some(rt) = &self.hwnd_rt {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U { width: w.max(1), height: h.max(1) });
            }
        }
    }

    /// Starts a frame; creates the render target on first use or after a device loss.
    pub fn begin(&mut self, hwnd: HWND) -> Result<()> {
        self.ink.set(None);
        self.texts.borrow_mut().turn(KEPT_TEXTS);
        unsafe {
            if self.rt.is_none() && self.offscreen.is_none() {
                let mut rc = RECT::default();
                GetClientRect(hwnd, &mut rc)?;
                let size = D2D_SIZE_U { width: (rc.right - rc.left).max(1) as u32, height: (rc.bottom - rc.top).max(1) as u32 };
                let props = D2D1_RENDER_TARGET_PROPERTIES::default();
                let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: size,
                    presentOptions: if self.immediate { D2D1_PRESENT_OPTIONS_IMMEDIATELY } else { D2D1_PRESENT_OPTIONS_NONE },
                };
                let rt = self.d2d.CreateHwndRenderTarget(&props, &hprops)?;
                rt.SetDpi(self.dpi, self.dpi);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
                self.brush = Some(rt.CreateSolidColorBrush(&color(0, 1.0), None)?);
                self.rt = Some(rt.cast()?);
                self.hwnd_rt = Some(rt);
            }
            self.rt.as_ref().unwrap().BeginDraw();
        }
        Ok(())
    }

    pub fn end(&mut self) -> Result<()> {
        let Some(rt) = &self.rt else { return Ok(()) };
        let t = std::time::Instant::now();
        let shown = unsafe { rt.EndDraw(None, None) };
        self.finish_ms = t.elapsed().as_secs_f64() * 1000.0;
        match shown {
            Err(e) if e.code().0 == D2DERR_RECREATE_TARGET => {
                self.rt = None;
                self.hwnd_rt = None;
                self.brush = None;
                Ok(())
            }
            r => r,
        }
    }

    fn rt(&self) -> &ID2D1RenderTarget {
        self.rt.as_ref().expect("begin() first")
    }

    fn brush(&self, rgb: u32, a: f32) -> &ID2D1SolidColorBrush {
        let b = self.brush.as_ref().expect("begin() first");
        if self.ink.replace(Some((rgb, a))) != Some((rgb, a)) {
            unsafe { b.SetColor(&color(rgb, a)) };
        }
        b
    }

    pub fn clear(&self, rgb: u32) {
        unsafe { self.rt().Clear(Some(&color(rgb, 1.0))) };
    }

    pub fn fill(&self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32, a: f32) {
        unsafe { self.rt().FillRectangle(&rect(x0, y0, x1, y1), self.brush(rgb, a)) };
    }

    pub fn rounded(&self, bounds: [f32; 4], radius: f32, rgb: u32) {
        self.rounded_alpha(bounds, radius, rgb, 1.0);
    }

    fn rounded_alpha(&self, bounds: [f32; 4], radius: f32, rgb: u32, a: f32) {
        let [x0, y0, x1, y1] = bounds;
        let shape = D2D1_ROUNDED_RECT { rect: rect(x0, y0, x1, y1), radiusX: radius, radiusY: radius };
        unsafe { self.rt().FillRoundedRectangle(&shape, self.brush(rgb, a)) };
    }

    /// The outline of a rounded box, drawn inside `bounds`.
    pub fn rounded_frame(&self, bounds: [f32; 4], radius: f32, rgb: u32, width: f32) {
        let [x0, y0, x1, y1] = bounds;
        let h = width / 2.0;
        let shape = D2D1_ROUNDED_RECT { rect: rect(x0 + h, y0 + h, x1 - h, y1 - h), radiusX: radius - h, radiusY: radius - h };
        unsafe { self.rt().DrawRoundedRectangle(&shape, self.brush(rgb, 1.0), width, None) };
    }

    /// Something that floats over the sheet: its shadow, surface and outline.
    pub fn floating(&self, bounds: [f32; 4], radius: f32, p: &Palette) {
        let [x0, y0, x1, y1] = bounds;
        for i in (1..=6).rev() {
            let d = i as f32 * 1.6;
            self.rounded_alpha([x0 - d, y0 - d + 3.0, x1 + d, y1 + d + 3.0], radius + d, 0x000000, 0.028);
        }
        self.rounded(bounds, radius, p.panel);
        self.rounded_frame(bounds, radius, p.strong, 1.0);
    }

    /// One character of the icon font in the middle of a box.
    pub fn icon(&self, code: u32, bounds: [f32; 4], size: f32, rgb: u32) {
        let Some(c) = char::from_u32(code) else { return };
        let spec = TextSpec { family: self.icon_font, size, bold: false, italic: false, underline: false, align: 1, wrap: false };
        self.styled_text(c.encode_utf8(&mut [0; 4]), &spec, bounds[0], bounds[1], bounds[2], bounds[3], rgb);
    }

    /// True while frames go into a picture, where native edit boxes do not show.
    pub fn is_picture(&self) -> bool {
        self.offscreen.is_some()
    }

    /// One line of text in which some parts have their own colour.
    pub fn text_runs(&self, s: &str, runs: &[Run], font: Font, bounds: [f32; 4], rgb: u32) {
        let [x0, y0, x1, y1] = bounds;
        if s.is_empty() || x1 <= x0 {
            return;
        }
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dw.CreateTextLayout(&w, self.format(font), x1 - x0, y1 - y0) else { return };
            for &(start, length, color_of) in runs {
                if let Ok(b) = self.rt().CreateSolidColorBrush(&color(color_of, 1.0), None) {
                    let _ = layout.SetDrawingEffect(&b, DWRITE_TEXT_RANGE { startPosition: start, length });
                }
            }
            self.rt().DrawTextLayout(D2D_POINT_2F { x: x0, y: y0 }, &layout, self.brush(rgb, 1.0), D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    pub fn frame(&self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32, width: f32) {
        unsafe { self.rt().DrawRectangle(&rect(x0, y0, x1, y1), self.brush(rgb, 1.0), width, None) };
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32, width: f32) {
        unsafe { self.rt().DrawLine(D2D_POINT_2F { x: x0, y: y0 }, D2D_POINT_2F { x: x1, y: y1 }, self.brush(rgb, 1.0), width, None) };
    }

    /// One centred line of text that reads upwards inside a box.
    pub fn text_up(&self, s: &str, [x0, y0, x1, y1]: [f32; 4], rgb: u32) {
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let (half_w, half_h) = ((y1 - y0) / 2.0, (x1 - x0) / 2.0);
        let turn = Matrix3x2 { M11: 0.0, M12: -1.0, M21: 1.0, M22: 0.0, M31: cx - cy, M32: cx + cy };
        let mut before = Matrix3x2::default();
        unsafe {
            self.rt().GetTransform(&mut before);
            // what is drawn is turned first and then placed as everything else is
            self.rt().SetTransform(&(turn * before));
        }
        self.text(s, Font::UiCenter, cx - half_w, cy - half_h, cx + half_w, cy + half_h, rgb);
        unsafe { self.rt().SetTransform(&before) };
    }

    /// Text inside a box, clipped to it.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, s: &str, font: Font, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32) {
        if s.is_empty() || x1 <= x0 {
            return;
        }
        self.draw_laid(s, font as usize, self.format(font), [x0, y0, x1, y1], false, rgb);
    }

    /// Drops the texts kept between frames.
    pub fn forget_texts(&self) {
        self.texts.borrow_mut().clear();
    }

    /// A text laid out in a format (`id` stands for it), from the cache if it was drawn lately.
    /// A new one is laid out in a box of `size`.
    fn laid<R>(&self, s: &str, id: usize, format: &IDWriteTextFormat, size: (f32, f32), underline: bool, f: impl FnOnce(&Laid) -> R) -> Option<R> {
        let look = (id, underline);
        let mut h = DefaultHasher::new();
        (s, look).hash(&mut h);
        let make = || {
            let w: Vec<u16> = s.encode_utf16().collect();
            let layout = unsafe {
                let layout = self.dw.CreateTextLayout(&w, format, size.0, size.1).ok()?;
                if underline {
                    let _ = layout.SetUnderline(true, DWRITE_TEXT_RANGE { startPosition: 0, length: w.len() as u32 });
                }
                layout
            };
            Some(Laid { text: s.into(), look, layout, room: Cell::new(size), width: Cell::new(None) })
        };
        self.texts.borrow_mut().get_or(h.finish(), |l| l.look == look && *l.text == *s, make).map(f)
    }

    fn draw_laid(&self, s: &str, id: usize, format: &IDWriteTextFormat, [x0, y0, x1, y1]: [f32; 4], underline: bool, rgb: u32) {
        let size = (x1 - x0, (y1 - y0).max(0.0));
        self.laid(s, id, format, size, underline, |l| unsafe {
            l.fit(size);
            self.rt().DrawTextLayout(D2D_POINT_2F { x: x0, y: y0 }, &l.layout, self.brush(rgb, 1.0), D2D1_DRAW_TEXT_OPTIONS_CLIP);
        });
    }

    /// Width of a single line of text in a format.
    fn width_of(&self, s: &str, id: usize, format: &IDWriteTextFormat) -> f32 {
        const ANY: (f32, f32) = (100_000.0, 1000.0);
        let width = |l: &Laid| {
            l.width.get().unwrap_or_else(|| {
                l.fit(ANY);
                let mut m = DWRITE_TEXT_METRICS::default();
                let w = if unsafe { l.layout.GetMetrics(&mut m) }.is_ok() { m.widthIncludingTrailingWhitespace } else { 0.0 };
                l.width.set(Some(w));
                w
            })
        };
        self.laid(s, id, format, ANY, false, width).unwrap_or(0.0)
    }

    pub fn push_clip(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        unsafe { self.rt().PushAxisAlignedClip(&rect(x0, y0, x1, y1), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn pop_clip(&self) {
        unsafe { self.rt().PopAxisAlignedClip() };
    }

    /// Width of a single line of text.
    pub fn measure(&self, s: &str, font: Font) -> f32 {
        self.width_of(s, font as usize, self.format(font))
    }

    /// DirectWrite wraps long words, Korean and explicit newlines with the
    /// same layout used for measuring the inspector's scroll extent.
    pub fn paragraph(&self, s: &str, x: f32, y: f32, width: f32, rgb: u32) -> f32 {
        let text: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dw.CreateTextLayout(&text, self.format(Font::Ui), width.max(1.0), 1_000_000.0) else { return 19.0 };
            let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            let h = (m.height.ceil() + 3.0).max(19.0);
            self.rt().DrawTextLayout(D2D_POINT_2F { x, y: y + 1.0 }, &layout, self.brush(rgb, 1.0), D2D1_DRAW_TEXT_OPTIONS_NONE);
            h
        }
    }

    /// A line drawn dashed or dotted.
    #[allow(clippy::too_many_arguments)]
    pub fn line_dashed(&self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32, width: f32, dash: Dash) {
        let stroke = match dash {
            Dash::Solid => None,
            Dash::Dashed => self.strokes.first(),
            Dash::Dotted => self.strokes.get(1),
        };
        unsafe { self.rt().DrawLine(D2D_POINT_2F { x: x0, y: y0 }, D2D_POINT_2F { x: x1, y: y1 }, self.brush(rgb, 1.0), width, stroke) };
    }

    /// Frame of a rectangle with a dashed pen.
    pub fn frame_dashed(&self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32, width: f32) {
        unsafe { self.rt().DrawRectangle(&rect(x0, y0, x1, y1), self.brush(rgb, 1.0), width, self.strokes.first()) };
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, rgb: u32) {
        let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: r, radiusY: r };
        unsafe { self.rt().FillEllipse(&e, self.brush(rgb, 1.0)) };
    }

    /// Fills a closed polygon.
    pub fn polygon(&self, pts: &[(f32, f32)], rgb: u32, a: f32) {
        if pts.len() < 3 {
            return;
        }
        let _ = self.path(rgb, a, |sink| unsafe {
            sink.BeginFigure(D2D_POINT_2F { x: pts[0].0, y: pts[0].1 }, D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts[1..] {
                sink.AddLine(D2D_POINT_2F { x: p.0, y: p.1 });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        });
    }

    /// A pie slice (`inner` > 0: a doughnut segment) from angle `a0` to `a1`, clockwise from 12 o'clock, in radians.
    #[allow(clippy::too_many_arguments)]
    pub fn slice(&self, cx: f32, cy: f32, r: f32, inner: f32, a0: f32, a1: f32, rgb: u32) {
        let at = |rad: f32, a: f32| D2D_POINT_2F { x: cx + rad * a.sin(), y: cy - rad * a.cos() };
        let sweep = a1 - a0;
        if sweep <= 0.0 {
            return;
        }
        if sweep >= std::f32::consts::TAU - 1e-4 {
            // a full circle cannot be one arc: two halves
            let mid = a0 + sweep / 2.0;
            self.slice(cx, cy, r, inner, a0, mid, rgb);
            self.slice(cx, cy, r, inner, mid, a1, rgb);
            return;
        }
        let big = if sweep > std::f32::consts::PI { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL };
        let _ = self.path(rgb, 1.0, |sink| unsafe {
            if inner > 0.0 {
                sink.BeginFigure(at(inner, a0), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(at(r, a0));
            } else {
                sink.BeginFigure(D2D_POINT_2F { x: cx, y: cy }, D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(at(r, a0));
            }
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: at(r, a1),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: big,
            });
            if inner > 0.0 {
                sink.AddLine(at(inner, a1));
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: at(inner, a0),
                    size: D2D_SIZE_F { width: inner, height: inner },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                    arcSize: big,
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        });
    }

    fn path(&self, rgb: u32, a: f32, build: impl FnOnce(&ID2D1GeometrySink)) -> Result<()> {
        unsafe {
            let geo = self.d2d.CreatePathGeometry()?;
            let sink = geo.Open()?;
            build(&sink);
            sink.Close()?;
            self.rt().FillGeometry(&geo, self.brush(rgb, a), None);
        }
        Ok(())
    }

    /// The format of a styled text and its number: those of [`Font`] come first.
    fn styled_format(&self, t: &TextSpec) -> Option<(usize, IDWriteTextFormat)> {
        let key = ((t.size * 10.0).round() as u32, t.bold, t.italic, t.align, t.wrap);
        let same = |(k, _): &(FormatKey, IDWriteTextFormat)| (k.1, k.2, k.3, k.4, k.5) == key && k.0 == t.family;
        let first = self.formats.len();
        if let Some((i, f)) = self.styled.borrow().iter().enumerate().find(|(_, f)| same(f)) {
            return Some((first + i, f.1.clone()));
        }
        let family: Vec<u16> = if t.family.is_empty() { "Segoe UI" } else { t.family }.encode_utf16().chain([0]).collect();
        let f = unsafe {
            let f = self
                .dw
                .CreateTextFormat(
                    windows::core::PCWSTR(family.as_ptr()),
                    None,
                    if t.bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL },
                    if t.italic { DWRITE_FONT_STYLE_ITALIC } else { DWRITE_FONT_STYLE_NORMAL },
                    DWRITE_FONT_STRETCH_NORMAL,
                    t.size.clamp(1.0, 400.0),
                    w!(""),
                )
                .ok()?;
            let _ = f.SetTextAlignment(match t.align {
                1 => DWRITE_TEXT_ALIGNMENT_CENTER,
                2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
                _ => DWRITE_TEXT_ALIGNMENT_LEADING,
            });
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(if t.wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP });
            f
        };
        let mut cache = self.styled.borrow_mut();
        if cache.len() > 256 {
            cache.clear();
            self.texts.borrow_mut().clear();
        }
        cache.push(((t.family.to_string(), key.0, key.1, key.2, key.3, key.4), f.clone()));
        Some((first + cache.len() - 1, f))
    }

    /// Text of a formatted cell, clipped to its box.
    #[allow(clippy::too_many_arguments)]
    pub fn styled_text(&self, s: &str, t: &TextSpec, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32) {
        if s.is_empty() || x1 <= x0 || y1 <= y0 {
            return;
        }
        let Some((id, format)) = self.styled_format(t) else { return };
        if t.underline {
            self.push_clip(x0, y0, x1, y1);
        }
        self.draw_laid(s, id, &format, [x0, y0, x1, y1], t.underline, rgb);
        if t.underline {
            self.pop_clip();
        }
    }

    /// Height of formatted cell contents including hard and soft line breaks.
    pub fn text_height(&self, s: &str, t: &TextSpec, width: f32) -> f32 {
        let Some((_, format)) = self.styled_format(t) else { return 0.0 };
        let text: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dw.CreateTextLayout(&text, &format, width.max(1.0), 100_000.0) else { return 0.0 };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            m.height
        }
    }

    /// Width of a line of text in a styled font.
    pub fn measure_styled(&self, s: &str, t: &TextSpec) -> f32 {
        let Some((id, format)) = self.styled_format(t) else { return 0.0 };
        self.width_of(s, id, &format)
    }

    /// Draws the following frames into a `w` x `h` pixel bitmap instead of the window.
    pub fn draw_to_bitmap(&mut self, w: u32, h: u32) -> Result<()> {
        use windows::Win32::Graphics::Imaging::*;
        unsafe {
            let wic: IWICImagingFactory =
                windows::Win32::System::Com::CoCreateInstance(&CLSID_WICImagingFactory, None, windows::Win32::System::Com::CLSCTX_INPROC_SERVER)?;
            let bmp = wic.CreateBitmap(w.max(1), h.max(1), &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES::default();
            let rt = self.d2d.CreateWicBitmapRenderTarget(&bmp, &props)?;
            rt.SetDpi(self.dpi, self.dpi);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.brush = Some(rt.CreateSolidColorBrush(&color(0, 1.0), None)?);
            self.rt = Some(rt);
            self.hwnd_rt = None;
            self.offscreen = Some(bmp);
        }
        Ok(())
    }

    /// Writes the bitmap of `draw_to_bitmap` as a PNG file.
    pub fn save_png(&self, path: &std::path::Path) -> Result<()> {
        use windows::Win32::Graphics::Imaging::*;
        let Some(bmp) = &self.offscreen else { return Ok(()) };
        let name: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
        unsafe {
            let wic: IWICImagingFactory =
                windows::Win32::System::Com::CoCreateInstance(&CLSID_WICImagingFactory, None, windows::Win32::System::Com::CLSCTX_INPROC_SERVER)?;
            let stream = wic.CreateStream()?;
            stream.InitializeFromFilename(windows::core::PCWSTR(name.as_ptr()), 0x4000_0000)?;
            let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
            enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
            let frame = frame.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            frame.Initialize(None)?;
            frame.WriteSource(bmp, std::ptr::null())?;
            frame.Commit()?;
            enc.Commit()?;
        }
        Ok(())
    }
}
