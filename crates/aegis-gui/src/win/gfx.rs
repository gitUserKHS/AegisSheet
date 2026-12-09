//! Direct2D / DirectWrite drawing in device-independent pixels.

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

const D2DERR_RECREATE_TARGET: i32 = 0x8899_000Cu32 as i32;

/// Colours of one theme (0xRRGGBB).
#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: u32,
    pub panel: u32,
    pub header: u32,
    pub header_sel: u32,
    pub grid: u32,
    pub strong: u32,
    pub sel: u32,
    pub sel_alpha: f32,
    pub sel_border: u32,
    pub accent: u32,
    pub text: u32,
    pub muted: u32,
    pub red: u32,
}

pub const LIGHT: Palette = Palette {
    bg: 0xFFFFFF,
    panel: 0xF3F5F8,
    header: 0xF7F9FB,
    header_sel: 0xD7EBDD,
    grid: 0xE2E7EE,
    strong: 0xCBD5E1,
    sel: 0x107C41,
    sel_alpha: 0.11,
    sel_border: 0x107C41,
    accent: 0x0F766E,
    text: 0x111827,
    muted: 0x64748B,
    red: 0xDC2626,
};

pub const DARK: Palette = Palette {
    bg: 0x10151D,
    panel: 0x161D28,
    header: 0x1B2331,
    header_sel: 0x1F4D3A,
    grid: 0x232E40,
    strong: 0x334155,
    sel: 0x10B981,
    sel_alpha: 0.18,
    sel_border: 0x34D399,
    accent: 0x0D9488,
    text: 0xF1F5F9,
    muted: 0x94A3B8,
    red: 0xF87171,
};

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
}

pub struct Gfx {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    rt: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    formats: Vec<IDWriteTextFormat>,
    dpi: f32,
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
            let mut g = Gfx { d2d, dw, rt: None, brush: None, formats: Vec::new(), dpi };
            g.make_formats(zoom)?;
            Ok(g)
        }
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
        if let Some(rt) = &self.rt {
            unsafe {
                let _ = rt.Resize(&D2D_SIZE_U { width: w.max(1), height: h.max(1) });
            }
        }
    }

    /// Starts a frame; creates the render target on first use or after a device loss.
    pub fn begin(&mut self, hwnd: HWND) -> Result<()> {
        unsafe {
            if self.rt.is_none() {
                let mut rc = RECT::default();
                GetClientRect(hwnd, &mut rc)?;
                let size = D2D_SIZE_U { width: (rc.right - rc.left).max(1) as u32, height: (rc.bottom - rc.top).max(1) as u32 };
                let props = D2D1_RENDER_TARGET_PROPERTIES::default();
                let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd, pixelSize: size, presentOptions: D2D1_PRESENT_OPTIONS_NONE };
                let rt = self.d2d.CreateHwndRenderTarget(&props, &hprops)?;
                rt.SetDpi(self.dpi, self.dpi);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
                self.brush = Some(rt.CreateSolidColorBrush(&color(0, 1.0), None)?);
                self.rt = Some(rt);
            }
            self.rt.as_ref().unwrap().BeginDraw();
        }
        Ok(())
    }

    pub fn end(&mut self) -> Result<()> {
        let Some(rt) = &self.rt else { return Ok(()) };
        match unsafe { rt.EndDraw(None, None) } {
            Err(e) if e.code().0 == D2DERR_RECREATE_TARGET => {
                self.rt = None;
                self.brush = None;
                Ok(())
            }
            r => r,
        }
    }

    fn rt(&self) -> &ID2D1HwndRenderTarget {
        self.rt.as_ref().expect("begin() first")
    }

    fn brush(&self, rgb: u32, a: f32) -> &ID2D1SolidColorBrush {
        let b = self.brush.as_ref().expect("begin() first");
        unsafe { b.SetColor(&color(rgb, a)) };
        b
    }

    pub fn clear(&self, rgb: u32) {
        unsafe { self.rt().Clear(Some(&color(rgb, 1.0))) };
    }

    pub fn fill(&self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32, a: f32) {
        unsafe { self.rt().FillRectangle(&rect(x0, y0, x1, y1), self.brush(rgb, a)) };
    }

    pub fn frame(&self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32, width: f32) {
        unsafe { self.rt().DrawRectangle(&rect(x0, y0, x1, y1), self.brush(rgb, 1.0), width, None) };
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32, width: f32) {
        unsafe { self.rt().DrawLine(D2D_POINT_2F { x: x0, y: y0 }, D2D_POINT_2F { x: x1, y: y1 }, self.brush(rgb, 1.0), width, None) };
    }

    /// Text inside a box, clipped to it.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, s: &str, font: Font, x0: f32, y0: f32, x1: f32, y1: f32, rgb: u32) {
        if s.is_empty() || x1 <= x0 {
            return;
        }
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            self.rt().DrawText(&w, self.format(font), &rect(x0, y0, x1, y1), self.brush(rgb, 1.0), D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    pub fn push_clip(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        unsafe { self.rt().PushAxisAlignedClip(&rect(x0, y0, x1, y1), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn pop_clip(&self) {
        unsafe { self.rt().PopAxisAlignedClip() };
    }

    /// Width of a single line of text.
    pub fn measure(&self, s: &str, font: Font) -> f32 {
        let w: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dw.CreateTextLayout(&w, self.format(font), 100_000.0, 1000.0) else { return 0.0 };
            let mut m = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut m).is_ok() {
                m.widthIncludingTrailingWhitespace
            } else {
                0.0
            }
        }
    }
}
