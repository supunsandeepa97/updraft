//! Direct2D + DirectWrite drawing for every Updraft surface: the orb at the
//! top of the screen, the task pill with its stop button, the warning pill,
//! subtitles, the AI pointer (Freefall's drop in blue, its label, trail and
//! ripple), the optional edge glow, the answer card, Guide marks, the
//! confirm pill and the command box.
//!
//! Everything is drawn in DIPs into a premultiplied BGRA target, anti-aliased
//! with grayscale text (ClearType fringes on a transparent surface). On
//! screen the target is a DC render target bound to a 32-bit DIB that
//! `UpdateLayeredWindow` presents with per-pixel alpha; for `--ui-demo-png`
//! it is a WIC bitmap that is saved as PNG. Same code, same pixels.
//!
//! The draw functions take plain views (no locks, no clocks), so the live
//! overlay, the demo and the PNG renders share them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_GAMMA_2_2, D2D1_LINE_JOIN_ROUND, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1LinearGradientBrush, ID2D1PathGeometry,
    ID2D1RadialGradientBrush, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteFontCollection, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapCacheOnLoad, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::StructuredStorage::IPropertyBag2;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows::core::{BOOL, PCWSTR, Result};

use super::anim::{self, OrbPose, OrbState, Tone};

#[path = "render_marks.rs"]
pub mod marks;

// ------------------------------------------------------------------ tokens

/// Colours (0xRRGGBB) and sizes, after Freefall's Theme.swift.
pub mod theme {
    pub const GLASS: u32 = 0x0F1115;
    pub const GLASS_A: f32 = 0.86;
    pub const INK: u32 = 0xF3F4F7;
    pub const INK2: u32 = 0xA4A9B5;
    pub const INK3: u32 = 0x8C919C;
    pub const BOX_BG: u32 = 0x17191F;
    pub const BOX_LINE: u32 = 0x2A2D35;
    pub const LABEL_H: f32 = 19.0;
    pub const CARD_MAX_W: f32 = 420.0;
    pub const PILL_W: f32 = 560.0;
    pub const PILL_H: f32 = 64.0;
    /// Room around a panel for its shadow.
    pub const PAD: f32 = 18.0;
    pub const BOX_W: f32 = 600.0;
    pub const BOX_H: f32 = 78.0;
    pub const BOX_EDIT_TOP: f32 = 12.0;
    pub const BOX_EDIT_H: f32 = 30.0;
    pub const BOX_EDIT_LEFT: f32 = 44.0;
    pub const BOX_FONT: f32 = 16.0;
    pub const GLOW_DEPTH: f32 = 14.0;
    pub const GLOW_MAX_A: f32 = 0.25;
}
use theme::*;

/// Semibold and medium, as DWRITE weights.
pub const SEMIBOLD: i32 = 600;
pub const MEDIUM: i32 = 500;
pub const REGULAR: i32 = 400;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub u32, pub f32);

fn cf(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((c.0 >> 16) & 0xFF) as f32 / 255.0,
        g: ((c.0 >> 8) & 0xFF) as f32 / 255.0,
        b: (c.0 & 0xFF) as f32 / 255.0,
        a: c.1,
    }
}

/// A `windows_numerics::Vector2` (the crate is not re-exported by `windows`).
fn v2<T: Copy>(x: f32, y: f32) -> T {
    assert_eq!(std::mem::size_of::<T>(), 8);
    // SAFETY: Vector2 is #[repr(C)] { X: f32, Y: f32 }; the size is checked.
    unsafe { std::mem::transmute_copy(&[x, y]) }
}

/// A `windows_numerics::Matrix3x2` from its six numbers.
fn m32<T: Copy>(m: [f32; 6]) -> T {
    assert_eq!(std::mem::size_of::<T>(), 24);
    // SAFETY: Matrix3x2 is #[repr(C)] { M11, M12, M21, M22, M31, M32: f32 }.
    unsafe { std::mem::transmute_copy(&m) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> RectF {
        RectF { x, y, w, h }
    }
    pub(crate) fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
    pub fn inflate(&self, d: f32) -> RectF {
        RectF::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    pub fn offset(&self, dx: f32, dy: f32) -> RectF {
        RectF::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

// ------------------------------------------------------------------ factories and text

pub struct Gfx {
    pub d2d: ID2D1Factory,
    dw: IDWriteFactory,
    family: Vec<u16>,
    formats: RefCell<HashMap<(u32, i32, bool), IDWriteTextFormat>>,
    round: ID2D1StrokeStyle,
}

/// Measured text, ready to draw.
pub struct Text {
    layout: IDWriteTextLayout,
    pub w: f32,
    pub h: f32,
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        // SAFETY: plain factory creation; the objects are COM-counted.
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let family = pick_family(&dw);
            let round = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 1.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                },
                None,
            )?;
            Ok(Gfx {
                d2d,
                dw,
                family,
                formats: RefCell::new(HashMap::new()),
                round,
            })
        }
    }

    /// The font family in use ("Segoe UI Variable Text" on Windows 11).
    pub fn family(&self) -> String {
        String::from_utf16_lossy(&self.family[..self.family.len().saturating_sub(1)])
    }

    fn format(&self, size: f32, weight: i32, wrap: bool) -> Result<IDWriteTextFormat> {
        let key = ((size * 100.0) as u32, weight, wrap);
        if let Some(f) = self.formats.borrow().get(&key) {
            return Ok(f.clone());
        }
        // SAFETY: DirectWrite calls with a NUL-terminated family name.
        let f = unsafe {
            let f = self.dw.CreateTextFormat(
                PCWSTR(self.family.as_ptr()),
                None::<&IDWriteFontCollection>,
                DWRITE_FONT_WEIGHT(weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                windows::core::w!("en-us"),
            )?;
            f.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            let sign = self.dw.CreateEllipsisTrimmingSign(&f)?;
            f.SetTrimming(
                &DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                },
                &sign,
            )?;
            f
        };
        self.formats.borrow_mut().insert(key, f.clone());
        Ok(f)
    }

    /// Lay out `s`: one line ending in "..." past `max_w`, or wrapped to
    /// `max_w` and cut with "..." past `max_h`.
    pub fn text(&self, s: &str, size: f32, weight: i32, max_w: f32, wrap: bool, max_h: f32) -> Result<Text> {
        let f = self.format(size, weight, wrap)?;
        let w: Vec<u16> = s.encode_utf16().collect();
        // SAFETY: DirectWrite layout of our own text.
        unsafe {
            let layout = self.dw.CreateTextLayout(&w, &f, max_w.max(1.0), max_h.max(1.0))?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            Ok(Text {
                layout,
                w: m.width.min(max_w),
                h: m.height.min(max_h),
            })
        }
    }

    /// Centre the text of a laid-out block (for buttons and numbers).
    fn centred(&self, s: &str, size: f32, weight: i32, w: f32) -> Result<Text> {
        let t = self.text(s, size, weight, w, false, 100.0)?;
        // SAFETY: a setting on our own layout.
        unsafe { t.layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)? };
        Ok(Text { w, ..t })
    }
}

fn pick_family(dw: &IDWriteFactory) -> Vec<u16> {
    for name in ["Segoe UI Variable Text", "Segoe UI"] {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: a read of the system font list.
        let found = unsafe {
            let mut coll: Option<IDWriteFontCollection> = None;
            if dw.GetSystemFontCollection(&mut coll, false).is_err() {
                continue;
            }
            let Some(coll) = coll else { continue };
            let (mut idx, mut exists) = (0u32, BOOL(0));
            coll.FindFamilyName(PCWSTR(wide.as_ptr()), &mut idx, &mut exists).is_ok() && exists.as_bool()
        };
        if found {
            return wide;
        }
    }
    "Segoe UI".encode_utf16().chain([0]).collect()
}

// ------------------------------------------------------------------ the pen

/// One drawing pass on a render target, in DIPs. `opacity` multiplies every
/// colour (whole-layer fades); `base` offsets everything (PNG composites).
pub struct Pen<'a> {
    pub rt: &'a ID2D1RenderTarget,
    pub g: &'a Gfx,
    brush: ID2D1SolidColorBrush,
    pub opacity: f32,
    pub base: (f32, f32),
    /// Extra magnification on top of the target's DPI (the PNG buddy sheet).
    pub zoom: f32,
}

impl<'a> Pen<'a> {
    /// A pen on the same target with `alpha` times the opacity, its origin
    /// moved by (dx, dy) and `zoom` times larger.
    pub fn sub(&self, alpha: f32, dx: f32, dy: f32, zoom: f32) -> Pen<'a> {
        let p = Pen {
            rt: self.rt,
            g: self.g,
            brush: self.brush.clone(),
            opacity: self.opacity * alpha,
            base: (self.base.0 + dx * self.zoom, self.base.1 + dy * self.zoom),
            zoom: self.zoom * zoom,
        };
        p.reset();
        p
    }

    pub fn new(rt: &'a ID2D1RenderTarget, g: &'a Gfx) -> Result<Pen<'a>> {
        // SAFETY: a brush on this target.
        let brush = unsafe { rt.CreateSolidColorBrush(&cf(Color(0, 1.0)), None)? };
        let p = Pen {
            rt,
            g,
            brush,
            opacity: 1.0,
            base: (0.0, 0.0),
            zoom: 1.0,
        };
        p.reset();
        Ok(p)
    }

    fn solid(&self, c: Color) -> &ID2D1SolidColorBrush {
        // SAFETY: our own brush.
        unsafe { self.brush.SetColor(&cf(Color(c.0, c.1 * self.opacity))) };
        &self.brush
    }

    /// Scale by `s` about (`ax`, `ay`), then move by (`dx`, `dy`), plus the base offset.
    pub fn transform(&self, s: f32, ax: f32, ay: f32, dx: f32, dy: f32) {
        let z = self.zoom;
        let m: [f32; 6] = [
            s * z,
            0.0,
            0.0,
            s * z,
            self.base.0 + z * (dx + ax * (1.0 - s)),
            self.base.1 + z * (dy + ay * (1.0 - s)),
        ];
        // SAFETY: a plain transform on our target.
        unsafe { self.rt.SetTransform(&m32(m)) };
    }

    pub fn reset(&self) {
        self.transform(1.0, 0.0, 0.0, 0.0, 0.0);
    }

    pub fn fill_rect(&self, r: RectF, c: Color) {
        // SAFETY: drawing on our target.
        unsafe { self.rt.FillRectangle(&r.d2d(), self.solid(c)) };
    }

    pub fn fill_round(&self, r: RectF, rad: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT {
            rect: r.d2d(),
            radiusX: rad,
            radiusY: rad,
        };
        // SAFETY: drawing on our target.
        unsafe { self.rt.FillRoundedRectangle(&rr, self.solid(c)) };
    }

    pub fn stroke_round(&self, r: RectF, rad: f32, c: Color, w: f32) {
        let rr = D2D1_ROUNDED_RECT {
            rect: r.d2d(),
            radiusX: rad,
            radiusY: rad,
        };
        // SAFETY: drawing on our target.
        unsafe { self.rt.DrawRoundedRectangle(&rr, self.solid(c), w, None::<&ID2D1StrokeStyle>) };
    }

    pub fn fill_circle(&self, x: f32, y: f32, r: f32, c: Color) {
        let e = D2D1_ELLIPSE {
            point: v2(x, y),
            radiusX: r,
            radiusY: r,
        };
        // SAFETY: drawing on our target.
        unsafe { self.rt.FillEllipse(&e, self.solid(c)) };
    }

    pub fn stroke_circle(&self, x: f32, y: f32, r: f32, c: Color, w: f32) {
        let e = D2D1_ELLIPSE {
            point: v2(x, y),
            radiusX: r,
            radiusY: r,
        };
        // SAFETY: drawing on our target.
        unsafe { self.rt.DrawEllipse(&e, self.solid(c), w, None::<&ID2D1StrokeStyle>) };
    }

    /// A linear gradient of 0xRRGGBB stops at `alpha` from (x0, y0) to (x1, y1).
    pub fn gradient(&self, stops: &[(f32, u32, f32)], x0: f32, y0: f32, x1: f32, y1: f32) -> Result<ID2D1LinearGradientBrush> {
        let s: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|&(pos, rgb, a)| D2D1_GRADIENT_STOP {
                position: pos,
                color: cf(Color(rgb, a * self.opacity)),
            })
            .collect();
        // SAFETY: a gradient brush on our target.
        unsafe {
            let coll = self.rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            self.rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: v2(x0, y0),
                    endPoint: v2(x1, y1),
                },
                None,
                &coll,
            )
        }
    }

    pub fn text(&self, t: &Text, x: f32, y: f32, c: Color) {
        // SAFETY: drawing our own layout.
        unsafe {
            self.rt
                .DrawTextLayout(v2(x, y), &t.layout, self.solid(c), D2D1_DRAW_TEXT_OPTIONS_NONE)
        };
    }

    /// A soft drop shadow under a rounded rect (stacked rings, no blur effect):
    /// about black 16% r9 y6 plus a tight 10% r1 y1, as Freefall's.
    pub fn shadow(&self, r: RectF, rad: f32, strength: f32) {
        const N: usize = 9;
        for i in 0..N {
            let k = (i as f32 + 1.0) / N as f32;
            let spread = 9.0 * k - 2.0;
            let a = 0.16 * strength * (1.0 - k).powf(1.6) * 0.42;
            self.fill_round(r.inflate(spread).offset(0.0, 6.0), rad + spread.max(0.0), Color(0, a));
        }
        self.fill_round(r.inflate(0.5).offset(0.0, 1.0), rad + 0.5, Color(0, 0.10 * strength));
    }

    /// The dark glass panel: shadow, #0F1115 at 86%, a faint top sheen and a
    /// 1 DIP white 10% hairline.
    pub fn glass(&self, r: RectF, rad: f32) -> Result<()> {
        self.shadow(r, rad, 1.0);
        self.fill_round(r, rad, Color(GLASS, GLASS_A));
        let sheen = self.gradient(&[(0.0, 0xFFFFFF, 0.07), (1.0, 0xFFFFFF, 0.0)], 0.0, r.y, 0.0, r.y + r.h * 0.6)?;
        let rr = D2D1_ROUNDED_RECT {
            rect: r.d2d(),
            radiusX: rad,
            radiusY: rad,
        };
        // SAFETY: drawing on our target.
        unsafe { self.rt.FillRoundedRectangle(&rr, &sheen) };
        self.stroke_round(r.inflate(-0.5), rad - 0.5, Color(0xFFFFFF, 0.10), 1.0);
        Ok(())
    }

    /// Holographic glass (pill, toasts, confirm pill): the dark glass plus a
    /// faint accent tint from the top left, a neon-blue hairline (bright on
    /// top, faint below) and, on appear only, one diagonal sheen (`sheen`:
    /// its phase 0..1).
    pub fn holo(&self, r: RectF, rad: f32, sheen: Option<f32>) -> Result<()> {
        self.glass(r, rad)?;
        self.holo_edge(r, rad, sheen, true)
    }

    /// The holo extras over a panel already drawn. The command box takes
    /// no tint: its edit control is a child window and would show a seam.
    pub fn holo_edge(&self, r: RectF, rad: f32, sheen: Option<f32>, tint_on: bool) -> Result<()> {
        let (acc, soft) = anim::glow_colors(anim::warm());
        let rr = |r: RectF, rad: f32| D2D1_ROUNDED_RECT {
            rect: r.d2d(),
            radiusX: rad,
            radiusY: rad,
        };
        let tint = self.gradient(
            &[(0.0, acc, 0.10), (0.5, acc, 0.025), (1.0, acc, 0.0)],
            r.x,
            r.y,
            r.x + r.w * 0.45,
            r.y + r.h * 1.6,
        )?;
        let edge = self.gradient(
            &[(0.0, soft, 0.62), (0.45, acc, 0.20), (1.0, acc, 0.34)],
            0.0,
            r.y,
            0.0,
            r.y + r.h,
        )?;
        // SAFETY: drawing on our target.
        unsafe {
            if tint_on {
                self.rt.FillRoundedRectangle(&rr(r, rad), &tint);
            }
            self.rt
                .DrawRoundedRectangle(&rr(r.inflate(-0.5), rad - 0.5), &edge, 1.0, None::<&ID2D1StrokeStyle>);
        }
        if let Some(k) = sheen {
            // A tilted band crossing once, brightest mid-way.
            let a = 0.16 * (std::f32::consts::PI * k).sin();
            let bx = r.x - 40.0 + (r.w + 80.0) * k;
            let cy = r.y + r.h / 2.0;
            let band = self.gradient(
                &[(0.0, 0xFFFFFF, 0.0), (0.5, 0xFFFFFF, a), (0.62, soft, a * 0.6), (1.0, soft, 0.0)],
                bx - 18.0,
                cy - 9.0,
                bx + 18.0,
                cy + 9.0,
            )?;
            // SAFETY: drawing on our target.
            unsafe { self.rt.FillRoundedRectangle(&rr(r, rad), &band) };
        }
        Ok(())
    }

    /// A neon edge glow round a rounded rect (`k` 0..1): a crisp line and
    /// two soft passes outside it (alpha only, never a blur).
    pub fn edge_glow(&self, r: RectF, rad: f32, k: f32) {
        if k <= 0.0 {
            return;
        }
        let (acc, soft) = anim::glow_colors(anim::warm());
        self.stroke_round(r.inflate(3.5), rad + 3.5, Color(acc, 0.08 * k), 4.0);
        self.stroke_round(r.inflate(1.5), rad + 1.5, Color(acc, 0.22 * k), 2.5);
        self.stroke_round(r.inflate(-0.5), rad - 0.5, Color(soft, 0.95 * k), 1.2);
    }

    /// A radial gradient of 0xRRGGBB stops centred on (cx, cy) with radius
    /// `r`; its origin moved by (ox, oy) for an off-centre light.
    pub fn radial(&self, stops: &[(f32, u32, f32)], cx: f32, cy: f32, r: f32, ox: f32, oy: f32) -> Result<ID2D1RadialGradientBrush> {
        let s: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|&(pos, rgb, a)| D2D1_GRADIENT_STOP {
                position: pos,
                color: cf(Color(rgb, a * self.opacity)),
            })
            .collect();
        // SAFETY: a gradient brush on our target.
        unsafe {
            let coll = self.rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            self.rt.CreateRadialGradientBrush(
                &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: v2(cx, cy),
                    gradientOriginOffset: v2(ox, oy),
                    radiusX: r,
                    radiusY: r,
                },
                None,
                &coll,
            )
        }
    }

    /// A circle filled with `brush`.
    pub fn fill_ellipse_with(&self, x: f32, y: f32, r: f32, brush: &ID2D1RadialGradientBrush) {
        let e = D2D1_ELLIPSE {
            point: v2(x, y),
            radiusX: r,
            radiusY: r,
        };
        // SAFETY: drawing on our target.
        unsafe { self.rt.FillEllipse(&e, brush) };
    }

    /// An open arc of the circle `(cx, cy, r)`: from angle `a` (radians,
    /// 0 = right, clockwise) over `sweep` radians, with round caps.
    pub fn arc(&self, (cx, cy, r): (f32, f32, f32), a: f32, sweep: f32, c: Color, w: f32) -> Result<()> {
        let p0 = (cx + r * a.cos(), cy + r * a.sin());
        let b = a + sweep;
        let p1 = (cx + r * b.cos(), cy + r * b.sin());
        // SAFETY: building and drawing our own geometry.
        unsafe {
            let g = self.g.d2d.CreatePathGeometry()?;
            let sink = g.Open()?;
            sink.BeginFigure(v2(p0.0, p0.1), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: v2(p1.0, p1.1),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if sweep > std::f32::consts::PI {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            self.rt.DrawGeometry(&g, self.solid(c), w, &self.g.round);
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ the pointer

/// Updraft's pointer (v4): Freefall's Drop, ported from `BuddyViews.swift`.
/// A circle (radius 9) with a point drawn to it along its two tangents from
/// the pointed corner, which is the hotspot. Freefall draws it in a 28 pt box
/// with the corner at (3, 3) and the centre at (16, 16); here the corner is
/// the origin, so the centre is at (13, 13). With the corner snapped to the
/// device grid (`anim::snap_tip`) it lands exactly where the action does.
pub const DROP_C: f32 = 13.0;
const DROP_R: f32 = 9.0;
/// The white outline (Freefall: white 95%, 1.6 pt, mitred at the corner).
const DROP_LINE: f32 = 1.6;
/// The click ripple's radius at scale 1.
pub const RIPPLE_R: f32 = 11.0;
/// The listening rings' and the done burst's base radius (Freefall's 22 pt circle).
const RING_R: f32 = 11.0;
const LABEL_FONT: f32 = 11.0;
const LABEL_FILL: u32 = 0x121418;
const LABEL_FILL_A: f32 = 0.82;
const LABEL_INK: u32 = 0xF4F5F7;

/// Everything around the AI pointer, in layer DIPs.
#[derive(Clone, Debug, Default)]
pub struct CursorView {
    /// The pointed corner (the hotspot).
    pub tip: (f32, f32),
    pub alpha: f32,
    /// Press squish about the corner (1 = none).
    pub squish: f32,
    pub tone: Tone,
    /// Config `pointer_color = "warm"` (Freefall's coral) instead of blue.
    pub warm: bool,
    /// The state's accent (0xRRGGBB): ripple, trail, rings, label dot.
    pub accent: u32,
    /// Thinking: the shimmer band's phase (0..1).
    pub shimmer: Option<f32>,
    /// Listening: the mic level (0..1); `rings_still` for reduced motion.
    pub rings: Option<f32>,
    pub rings_still: bool,
    /// Done: the green burst ring's scale and opacity.
    pub burst: Option<(f32, f32)>,
    /// In flight: the lean (degrees) and growth about the body's centre.
    pub tilt: f32,
    pub fly: f32,
    /// Error: the sideways shake (DIP).
    pub shake: f32,
    /// Working: the dotted trail (centre x, y, diameter, opacity), newest first.
    pub trail: Vec<(f32, f32, f32, f32)>,
    /// Label text, its top-left, its fade level (0..1).
    pub label: Option<(String, (f32, f32), f32)>,
    /// Ripple centre, scale, opacity.
    pub ripple: Option<(f32, f32, f32, f32)>,
}

impl CursorView {
    /// A calm pointer at `tip` in the colours of `tone`.
    pub fn new(tip: (f32, f32), tone: Tone, warm: bool) -> CursorView {
        CursorView {
            tip,
            alpha: 1.0,
            squish: 1.0,
            tone,
            warm,
            accent: tone.accent(warm),
            fly: 1.0,
            ..Default::default()
        }
    }

    /// The label's status dot: the accent, green once done (as Freefall's).
    pub fn dot(&self) -> u32 {
        if self.tone == Tone::Done { anim::landed(self.warm) } else { self.accent }
    }

    /// The glow under the body: colour, opacity, blur and drop (Freefall's
    /// `BuddyView.glow`; the larger one while it flies).
    fn glow(&self) -> (u32, f32, f32, f32) {
        let c = self.tone.body(self.warm)[1].0;
        match self.tone {
            Tone::Waiting => (c, 0.45, 7.0, 4.0),
            Tone::Error => (c, 0.40, 6.0, 4.0),
            _ if self.fly > 1.001 => (c, 0.55, 10.0, 6.0),
            _ => (c, 0.40, 6.0, 4.0),
        }
    }

    /// The body's centre in layer DIPs.
    fn centre(&self) -> (f32, f32) {
        let s = self.squish;
        (self.tip.0 + s * DROP_C + self.shake, self.tip.1 + s * DROP_C)
    }

    /// Drop space (corner at 0, 0) to layer DIPs: the squish about the
    /// corner, then the lean and growth about the centre, then the shake.
    fn matrix(&self) -> Mat {
        let s = self.squish;
        let k = self.fly * s;
        let (sn, cs) = self.tilt.to_radians().sin_cos();
        let (cx, cy) = (DROP_C, DROP_C);
        // p' = tip + shake + C + fR(s p - C)... with the lean anchored at s*C.
        let (ax, ay) = (s * cx, s * cy);
        let e = self.tip.0 + self.shake + ax - self.fly * (cs * ax - sn * ay);
        let f = self.tip.1 + ay - self.fly * (sn * ax + cs * ay);
        [k * cs, k * sn, -k * sn, k * cs, e, f]
    }
}

/// A 2D affine matrix as Direct2D's (M11, M12, M21, M22, dx, dy).
type Mat = [f32; 6];

/// `a` then `b`.
fn mat_mul(a: Mat, b: Mat) -> Mat {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// A rotation by `deg` (clockwise on screen) about (x, y).
fn mat_rot(deg: f32, x: f32, y: f32) -> Mat {
    let (sn, cs) = deg.to_radians().sin_cos();
    [cs, sn, -sn, cs, x - cs * x + sn * y, y - sn * x - cs * y]
}

/// The label pill's size for `text` (already cut to its length).
pub fn label_size(g: &Gfx, text: &str) -> Result<(f32, f32)> {
    let t = g.text(text, LABEL_FONT, MEDIUM, 260.0, false, 30.0)?;
    Ok((t.w.ceil() + 24.0, LABEL_H))
}

/// The rect (in the view's DIPs) that holds everything `v` draws: the
/// overlay sizes its window with it, so nothing is clipped.
pub fn cursor_bounds(v: &CursorView, label_wh: (f32, f32)) -> RectF {
    let (cx, cy) = v.centre();
    // The corner and its mitred outline, the lean's growth, the glow.
    let (_, _, blur, dy) = v.glow();
    let corner = (DROP_C * std::f32::consts::SQRT_2 + DROP_LINE * 1.3) * v.fly.max(1.0);
    let glow = DROP_R + 1.6 * blur + dy;
    let mut r = corner.max(glow) + 3.0;
    if let Some(lv) = v.rings {
        let k = if v.rings_still { 1.3 } else { 1.3 + 1.3 * lv.clamp(0.0, 1.0) };
        r = r.max(RING_R * k * v.fly.max(1.0) + 3.0);
    }
    if let Some((k, _)) = v.burst {
        r = r.max(RING_R * k * v.fly.max(1.0) + 3.0);
    }
    let (mut x0, mut y0, mut x1, mut y1) = (cx - r, cy - r, cx + r, cy + r);
    // The corner itself (and its outline) whatever the lean.
    x0 = x0.min(v.tip.0 - 3.0);
    y0 = y0.min(v.tip.1 - 3.0);
    let mut add = |a: f32, b_: f32, c: f32, d: f32| {
        x0 = x0.min(a);
        y0 = y0.min(b_);
        x1 = x1.max(c);
        y1 = y1.max(d);
    };
    for &(x, y, d, _) in &v.trail {
        add(x - d, y - d, x + d, y + d);
    }
    if let Some((_, (x, y), _)) = &v.label {
        // Shadow room and the 3 DIP slide-in.
        add(x - 8.0, y - 4.0, x + label_wh.0 + 6.0, y + label_wh.1 + 7.0);
    }
    if let Some((x, y, s, _)) = v.ripple {
        let rr = RIPPLE_R * s.max(1.0) + 2.0;
        add(x - rr, y - rr, x + rr, y + rr);
    }
    RectF::new(x0, y0, x1 - x0, y1 - y0)
}

impl Pen<'_> {
    /// Set the target's transform to `m` (in this pen's DIPs).
    fn set_m(&self, m: Mat) {
        let z = self.zoom;
        let out = mat_mul(m, [z, 0.0, 0.0, z, self.base.0, self.base.1]);
        // SAFETY: a plain transform on our target.
        unsafe { self.rt.SetTransform(&m32(out)) };
    }
}

/// The Drop's outline in drop space: the corner, the tangent to the circle,
/// round the far side of the circle (about 239 degrees), back to the corner.
fn drop_geometry(f: &ID2D1Factory) -> Result<ID2D1PathGeometry> {
    let d = DROP_C * std::f32::consts::SQRT_2;
    // The tangent points: the angle at the centre between the corner and
    // each tangent point is acos(r / d), either side of the corner's direction.
    let back = (-1.0f32).atan2(-1.0); // from the centre towards the corner
    let a = (DROP_R / d).acos();
    let p = |ang: f32| (DROP_C + DROP_R * ang.cos(), DROP_C + DROP_R * ang.sin());
    let t1 = p(back + a); // on the top edge (Freefall's 18.43, 7.34)
    let t2 = p(back - a); // on the left edge (7.34, 18.43)
    // SAFETY: building our own geometry.
    unsafe {
        let g = f.CreatePathGeometry()?;
        let sink = g.Open()?;
        sink.BeginFigure(v2(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(v2(t1.0, t1.1));
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: v2(t2.0, t2.1),
            size: D2D_SIZE_F { width: DROP_R, height: DROP_R },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_LARGE,
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(g)
    }
}

/// The state glyph in white at the body's centre: pause bars (waiting),
/// "!" (error) or a check (done). Shapes, not font glyphs, so they stay crisp.
fn glyph(p: &Pen, m: Mat, tone: Tone) -> Result<()> {
    let (cx, cy) = (DROP_C, DROP_C);
    p.set_m(m);
    let white = Color(0xFFFFFF, 1.0);
    match tone {
        Tone::Waiting => {
            // Two 2.2 x 7 bars, 2.2 apart.
            p.fill_round(RectF::new(cx - 3.3, cy - 3.5, 2.2, 7.0), 0.8, white);
            p.fill_round(RectF::new(cx + 1.1, cy - 3.5, 2.2, 7.0), 0.8, white);
        }
        Tone::Error => {
            // A heavy "!": a tapered stem and a dot.
            p.fill_round(RectF::new(cx - 1.1, cy - 4.6, 2.2, 5.6), 1.1, white);
            p.fill_circle(cx, cy + 3.2, 1.25, white);
        }
        Tone::Done => {
            // SAFETY: building and drawing our own geometry.
            unsafe {
                let g = p.g.d2d.CreatePathGeometry()?;
                let sink = g.Open()?;
                sink.BeginFigure(v2(cx - 3.4, cy + 0.2), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(v2(cx - 1.0, cy + 2.6));
                sink.AddLine(v2(cx + 3.5, cy - 2.6));
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.Close()?;
                p.rt.DrawGeometry(&g, p.solid(white), 1.8, &p.g.round);
            }
        }
        Tone::Working => {}
    }
    Ok(())
}

/// The Drop with its corner at `v.tip`, after Freefall's `BuddyView`:
/// listening rings and the done burst behind it, a soft coloured glow, the
/// gradient body, the thinking shimmer, a small white highlight, the white
/// outline and the state glyph.
pub fn draw_pointer(p: &Pen, v: &CursorView) -> Result<()> {
    let geo = drop_geometry(&p.g.d2d)?;
    let m = v.matrix();
    let body = v.tone.body(v.warm);
    // The dotted trail (layer space).
    p.reset();
    for &(x, y, d, a) in &v.trail {
        p.fill_circle(x, y, d / 2.0, Color(v.accent, a));
    }
    p.set_m(m);
    let (cx, cy) = (DROP_C, DROP_C);
    if let Some(lv) = v.rings {
        let lv = lv.clamp(0.0, 1.0);
        let (k, a) = if v.rings_still { (1.3, 0.2 + lv * 0.5) } else { (1.0 + lv * 0.9, 0.55) };
        p.stroke_circle(cx, cy, RING_R * k, Color(body[1].0, a), 1.6);
        if !v.rings_still {
            p.stroke_circle(cx, cy, RING_R * (1.3 + lv * 1.3), Color(body[1].0, 0.22), 1.2);
        }
    }
    if let Some((k, a)) = v.burst {
        p.stroke_circle(cx, cy, RING_R * k, Color(anim::landed(v.warm), a), 2.0);
    }
    // The glow: a soft radial light under the body, dropped a little.
    let (gc, ga, blur, dy) = v.glow();
    let gr = DROP_R + 1.6 * blur;
    let glow = p.radial(
        &[
            (0.0, gc, ga * 0.85),
            (DROP_R / gr, gc, ga * 0.62),
            ((DROP_R + 0.6 * blur) / gr, gc, ga * 0.22),
            (1.0, gc, 0.0),
        ],
        cx,
        cy + dy,
        gr,
        0.0,
        0.0,
    )?;
    p.fill_ellipse_with(cx, cy + dy, gr, &glow);
    // The body: top-left to bottom-right over Freefall's 28 pt box.
    let fill = p.gradient(
        &[(0.0, body[0].0, body[0].1), (0.5, body[1].0, body[1].1), (1.0, body[2].0, body[2].1)],
        -3.0,
        -3.0,
        25.0,
        25.0,
    )?;
    // SAFETY: drawing on our target.
    unsafe { p.rt.FillGeometry(&geo, &fill, None::<&ID2D1Brush>) };
    if let Some(ph) = v.shimmer {
        // A 14 DIP band at 25 degrees sweeping from left to right.
        let x = -24.0 + 48.0 * ph.clamp(0.0, 1.0);
        let (bx, by) = (11.0 + x, 11.0);
        let (dx, dy2) = (25f32.to_radians().cos() * 7.0, 25f32.to_radians().sin() * 7.0);
        let sky = anim::sky(v.warm);
        let band = p.gradient(
            &[(0.0, 0xFFFFFF, 0.0), (0.36, 0xFFFFFF, 0.8), (0.66, sky, 0.5), (1.0, sky, 0.0)],
            bx - dx,
            by - dy2,
            bx + dx,
            by + dy2,
        )?;
        // SAFETY: drawing on our target.
        unsafe { p.rt.FillGeometry(&geo, &band, None::<&ID2D1Brush>) };
    }
    // The highlight: a 9 x 6 ellipse at 35% white, turned -45 degrees.
    p.set_m(mat_mul(mat_rot(-45.0, 9.5, 9.5), m));
    // SAFETY: drawing on our target.
    unsafe {
        p.rt.FillEllipse(
            &D2D1_ELLIPSE { point: v2(9.5, 9.5), radiusX: 4.5, radiusY: 3.0 },
            p.solid(Color(0xFFFFFF, 0.35)),
        )
    };
    p.set_m(m);
    // The outline: a faint dark rim under the white line so the edge still
    // reads on a white page, then Freefall's white line (mitred corner).
    // SAFETY: drawing on our target.
    unsafe {
        p.rt.DrawGeometry(&geo, p.solid(Color(0x0B1020, 0.16)), DROP_LINE + 1.0, None::<&ID2D1StrokeStyle>);
        p.rt.DrawGeometry(&geo, p.solid(Color(0xFFFFFF, 0.95)), DROP_LINE, None::<&ID2D1StrokeStyle>);
    }
    glyph(p, m, v.tone)?;
    p.reset();
    Ok(())
}

pub fn draw_cursor(p: &Pen, v: &CursorView) -> Result<()> {
    if let Some((x, y, s, o)) = v.ripple {
        p.stroke_circle(x, y, RIPPLE_R * s, Color(v.accent, o), 1.4);
        p.fill_circle(x, y, RIPPLE_R * s, Color(v.accent, o * 0.10));
    }
    if v.alpha > 0.0 {
        let q = p.sub(v.alpha, 0.0, 0.0, 1.0);
        draw_pointer(&q, v)?;
    }
    if let Some((text, (x, y), k)) = &v.label
        && *k > 0.0
    {
        let q = p.sub(v.alpha * k, 0.0, 0.0, 1.0);
        draw_label(&q, text, *x, *y - 3.0 * (1.0 - k), v.dot())?;
    }
    Ok(())
}

/// The label pill (dark glass, a status dot, the words) with its top-left at (x, y).
pub fn draw_label(p: &Pen, text: &str, x: f32, y: f32, dot: u32) -> Result<()> {
    let t = p.g.text(text, LABEL_FONT, MEDIUM, 260.0, false, 30.0)?;
    let r = RectF::new(x, y, t.w.ceil() + 24.0, LABEL_H);
    let rad = LABEL_H / 2.0;
    p.fill_round(r.offset(0.0, 1.5).inflate(1.0), rad + 1.0, Color(0, 0.10));
    p.fill_round(r, rad, Color(LABEL_FILL, LABEL_FILL_A));
    p.stroke_round(r.inflate(-0.5), rad - 0.5, Color(0xFFFFFF, 0.09), 1.0);
    p.fill_circle(r.x + 10.0, r.y + rad, 2.75, Color(dot, 1.0));
    p.text(&t, r.x + 17.0, r.y + (LABEL_H - t.h) / 2.0, Color(LABEL_INK, 1.0));
    Ok(())
}

// ------------------------------------------------------------------ the orb

/// The orb's resting radius (44 DIP across).
pub const ORB_R: f32 = 22.0;
/// The orb layer's square side, room for the halo and the speaking rings.
pub const ORB_BOX: f32 = 112.0;

#[derive(Clone, Debug, PartialEq)]
pub struct OrbView {
    pub state: OrbState,
    pub pose: OrbPose,
}

/// The orb's motion extras: the colours crossfading from a previous
/// state (linear light), and the listening waveform ring.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OrbMotion {
    /// The state it comes from and how far the crossfade is (0..1).
    pub from: Option<(OrbState, f32)>,
    /// Listening: the smoothed mic level and the time (s) for the ring's shape.
    pub ring: Option<(f32, f32)>,
    pub reduce: bool,
    /// Watch and teach: the recording dot's halo phase (0..1; None: no dot).
    pub rec: Option<f32>,
    /// Futuristic: the birth on summon (ring, particles, scan, pulse).
    pub birth: Option<super::fx::Birth>,
    /// Futuristic: the collapse to a point on dismiss.
    pub dismiss: Option<super::fx::Dismiss>,
    /// Listening: the orbiting arc's angle (radians).
    pub orbit: Option<f32>,
    /// Listening: holo ripples on voice peaks (growth 0..1, alpha).
    pub ripples: [Option<(f64, f64)>; 3],
}

/// The orb centred on (cx, cy).
pub fn draw_orb(p: &Pen, cx: f32, cy: f32, v: &OrbView) -> Result<()> {
    draw_orb_m(p, cx, cy, v, &OrbMotion::default())
}

/// The orb with its crossfade and listening ring.
pub fn draw_orb_m(p: &Pen, cx: f32, cy: f32, v: &OrbView, m: &OrbMotion) -> Result<()> {
    let pose = &v.pose;
    // Birth and dismiss scale and fade the body; the rest is drawn round it.
    let (bs, ba) = match (&m.birth, &m.dismiss) {
        (_, Some(d)) => (d.body as f32, d.body_a as f32),
        (Some(b), _) => (b.body as f32, b.body_a as f32),
        _ => (1.0, 1.0),
    };
    let r = ORB_R * pose.scale as f32 * bs;
    let cx = cx + ORB_R * pose.shake as f32;
    let w = anim::warm();
    let mut pal = v.state.palette(w);
    let mut blobs = v.state.blobs(w);
    if let Some((from, k)) = m.from {
        let k = anim::ease_std(k as f64);
        let a = from.palette(w);
        let b = from.blobs(w);
        for i in 0..4 {
            pal[i] = anim::mix_linear(a[i], pal[i], k);
        }
        for i in 0..3 {
            blobs[i] = anim::mix_linear(b[i], blobs[i], k);
        }
    }
    let [light, warm, hot, deep] = pal;
    let [b0, b1, b2] = blobs;
    if let Some(b) = &m.birth {
        draw_birth_back(p, cx, cy, b, hot);
    }
    for (g, a) in m.ripples.iter().flatten() {
        // Holo ripples: a faint concentric pair leaving the body.
        let rr = ORB_R * pose.scale as f32 + 6.0 + 22.0 * *g as f32;
        p.stroke_circle(cx, cy, rr, Color(warm, *a as f32), 1.0);
        if rr - 5.0 > r + 4.0 {
            p.stroke_circle(cx, cy, rr - 5.0, Color(warm, *a as f32 * 0.5), 0.8);
        }
    }
    if bs <= 0.01 || ba <= 0.01 {
        if let Some(d) = &m.dismiss {
            draw_afterglow(p, cx, cy, d, light, hot);
        }
        return Ok(());
    }
    // Fading body (birth, dismiss): a pen at that opacity; otherwise this one
    // (a sub pen resets the transform, which the box's mark uses).
    let faded;
    let p = if ba < 0.999 {
        faded = p.sub(ba, 0.0, 0.0, 1.0);
        &faded
    } else {
        p
    };
    if let Some((level, t)) = m.ring {
        // 48 ticks round the body, their length from the mic level.
        for k in 0..48u32 {
            let len = anim::ring_tick(k, level as f64, t as f64, m.reduce) as f32;
            let a = k as f32 / 48.0 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            let (sn, cs) = a.sin_cos();
            let r0 = r + 5.0;
            let (x0, y0) = (cx + cs * r0, cy + sn * r0);
            let (x1, y1) = (cx + cs * (r0 + len), cy + sn * (r0 + len));
            // SAFETY: drawing on our target.
            unsafe {
                p.rt.DrawLine(v2(x0, y0), v2(x1, y1), p.solid(Color(hot, 0.55)), 2.0, &p.g.round);
            }
        }
    }
    // Halo: a warm glow around the body (the birth's pulse lifts it).
    let g = pose.glow as f32 + m.birth.map_or(0.0, |b| 0.7 * b.pulse as f32);
    let halo = p.radial(&[(0.0, hot, 0.34 * g), (0.55, warm, 0.16 * g), (1.0, warm, 0.0)], cx, cy, r * 2.2, 0.0, 0.0)?;
    p.fill_ellipse_with(cx, cy, r * 2.2, &halo);
    // Speaking: rings leave the body.
    for &(k, a) in &pose.ripples {
        p.stroke_circle(cx, cy, ORB_R * k as f32, Color(warm, a as f32), 1.6);
    }
    // A soft shadow so the orb reads on white.
    p.fill_circle(cx, cy + 2.0, r + 1.5, Color(0, 0.10));
    // The body: light at the top left, deep at the bottom right.
    let body = p.radial(
        &[(0.0, light, 1.0), (0.45, warm, 1.0), (0.8, hot, 1.0), (1.0, deep, 1.0)],
        cx,
        cy,
        r,
        -0.35 * r,
        -0.4 * r,
    )?;
    p.fill_ellipse_with(cx, cy, r, &body);
    // Drifting blobs (each fill is the body circle, so they stay inside).
    for (i, c) in [b0, b1, b2].into_iter().enumerate() {
        let (dx, dy) = pose.blobs[i];
        let (bx, by) = (cx + r * dx as f32, cy + r * dy as f32);
        let a = [0.8, 0.75, 0.7][i];
        let blob = p.radial(&[(0.0, c, a), (0.55, c, a * 0.45), (1.0, c, 0.0)], bx, by, r * 0.85, 0.0, 0.0)?;
        p.fill_ellipse_with(cx, cy, r, &blob);
    }
    // Glassy highlight and a fine rim.
    let shine = p.radial(
        &[(0.0, 0xFFFFFF, 0.55), (1.0, 0xFFFFFF, 0.0)],
        cx - r * 0.32,
        cy - r * 0.4,
        r * 0.45,
        0.0,
        0.0,
    )?;
    p.fill_ellipse_with(cx, cy, r, &shine);
    p.stroke_circle(cx, cy, r - 0.5, Color(0xFFFFFF, 0.28), 1.0);
    // Thinking: a bright arc circles the body.
    if let Some(a) = pose.arc {
        p.arc((cx, cy, r + 4.5), a as f32, 1.7, Color(hot, 0.95), 2.2)?;
        p.arc((cx, cy, r + 4.5), a as f32 + std::f32::consts::PI, 0.8, Color(warm, 0.65), 1.8)?;
    }
    if let Some(a) = m.orbit {
        // Listening: a thin arc orbits just outside the body, a faint track under it.
        let ro = r + 2.5;
        p.stroke_circle(cx, cy, ro, Color(light, 0.10), 0.8);
        p.arc((cx, cy, ro), a - 1.05, 0.45, Color(hot, 0.16), 1.2)?;
        p.arc((cx, cy, ro), a - 0.62, 0.40, Color(hot, 0.38), 1.2)?;
        p.arc((cx, cy, ro), a - 0.24, 0.24, Color(light, 0.85), 1.3)?;
        let (sn, cs) = a.sin_cos();
        p.fill_circle(cx + ro * cs, cy + ro * sn, 1.5, Color(0xFFFFFF, 0.95));
    }
    if let Some(ph) = m.rec {
        draw_rec_dot(p, cx + r * 0.72, cy - r * 0.72, ph);
    }
    if let Some(b) = &m.birth {
        draw_birth_front(p, cx, cy, r, b, light, hot);
    }
    if let Some(d) = &m.dismiss {
        draw_afterglow(p, cx, cy, d, light, hot);
    }
    Ok(())
}

/// The birth behind the body: the seed spark, the neon ring and the particles.
fn draw_birth_back(p: &Pen, cx: f32, cy: f32, b: &super::fx::Birth, hot: u32) {
    if b.spark > 0.0 {
        let a = b.spark as f32;
        p.fill_circle(cx, cy, 9.0, Color(hot, 0.22 * a));
        p.fill_circle(cx, cy, 4.0, Color(hot, 0.75 * a));
        p.fill_circle(cx, cy, 2.0, Color(0xFFFFFF, a));
    }
    let (rr, ra) = (b.ring.0 as f32, b.ring.1 as f32);
    if ra > 0.0 {
        // Neon: a soft wide pass under a crisp hairline.
        // Accent core so it reads on white; a white hairline inside it on dark.
        p.stroke_circle(cx, cy, rr, Color(hot, 0.18 * ra), 4.0);
        p.stroke_circle(cx, cy, rr, Color(hot, 0.9 * ra), 1.3);
        p.stroke_circle(cx, cy, rr, Color(0xFFFFFF, 0.55 * ra), 0.5);
    }
    for q in super::fx::particles() {
        if let Some((dx, dy, size, a)) = super::fx::particle_at(q, b.t) {
            let (x, y, s, a) = (cx + dx as f32, cy + dy as f32, size as f32, a as f32);
            p.fill_circle(x, y, s * 2.6, Color(hot, 0.20 * a));
            p.fill_circle(x, y, s, Color(hot, a));
            p.fill_circle(x, y, s * 0.5, Color(0xFFFFFF, 0.9 * a));
        }
    }
}

/// The birth over the body: the scan line and the pulse ring.
fn draw_birth_front(p: &Pen, cx: f32, cy: f32, r: f32, b: &super::fx::Birth, light: u32, hot: u32) {
    if let Some(k) = b.scan {
        // A chord of the body (no clip needed), with a faint trail above it.
        let edge = (std::f32::consts::PI * k as f32).sin();
        for (i, a) in [(0, 0.85f32), (2, 0.26), (4, 0.12), (6, 0.05)] {
            let y = cy - r + 2.0 * r * k as f32 - i as f32;
            let dy = y - cy;
            let half = (r * r - dy * dy).max(0.0).sqrt() - 1.0;
            if half > 1.0 {
                let c = if i == 0 { 0xFFFFFF } else { light };
                p.fill_rect(RectF::new(cx - half, y - 0.6, 2.0 * half, 1.2), Color(c, a * edge));
            }
        }
    }
    if b.pulse > 0.0 {
        let k = b.pulse_k as f32;
        p.stroke_circle(cx, cy, r + 2.0 + 9.0 * k, Color(hot, 0.55 * (1.0 - k)), 1.2);
        p.stroke_circle(cx, cy, r + 0.5, Color(light, 0.5 * b.pulse as f32), 1.0);
    }
}

/// The dismiss: the closing flare and the point's afterglow.
fn draw_afterglow(p: &Pen, cx: f32, cy: f32, d: &super::fx::Dismiss, light: u32, hot: u32) {
    let g = d.glow as f32;
    let f = d.flare as f32;
    if f > 0.5 {
        p.fill_round(RectF::new(cx - f, cy - 0.9, 2.0 * f, 1.8), 0.9, Color(hot, 0.85 * g.max(0.4)));
        p.fill_round(RectF::new(cx - f * 0.7, cy - 0.35, 1.4 * f, 0.7), 0.35, Color(light, 0.9 * g.max(0.4)));
    }
    if g > 0.0 {
        p.fill_circle(cx, cy, 10.0, Color(hot, 0.20 * g));
        p.fill_circle(cx, cy, 3.6, Color(hot, 0.85 * g));
        p.fill_circle(cx, cy, 1.6, Color(0xFFFFFF, g));
    }
}

/// The recording dot on the orb: a 5 DIP white disc with a 3.4 DIP accent
/// dot and a 9 DIP halo pulsing 25% -> 10% over 1.4 s (`ph` 0..1).
pub fn draw_rec_dot(p: &Pen, x: f32, y: f32, ph: f32) {
    let a = 0.10 + 0.15 * (0.5 + 0.5 * (ph * std::f32::consts::TAU).cos());
    p.fill_circle(x, y, 9.0, Color(anim::blue::MID, a));
    p.fill_circle(x, y, 5.0, Color(0xFFFFFF, 1.0));
    p.fill_circle(x, y, 3.4, Color(anim::blue::MID, 1.0));
}

// ------------------------------------------------------------------ task pill, warning, subtitles

/// The pill under the orb: the task (or "Listening") and a stop button.
#[derive(Clone, Debug, PartialEq)]
pub struct BarView {
    /// The task title, or the state word ("Listening").
    pub title: String,
    /// What it does now, after the title (may be empty).
    pub step: String,
    /// The stop button is there (something runs).
    pub stop: bool,
    pub stop_hover: bool,
    pub stop_pressed: bool,
    /// A warning pill under the task pill.
    pub warning: Option<String>,
    /// Watch and teach: the recording dot and the Pause / Resume chip.
    pub rec: Option<RecChip>,
}

/// The task pill while Updraft watches (teach-flow.png).
#[derive(Clone, Debug, PartialEq)]
pub struct RecChip {
    pub paused: bool,
    pub hover: bool,
}

pub const TASK_H: f32 = 34.0;
const PAUSE_W: f32 = 62.0;
const REC_DOT_W: f32 = 18.0;
pub const WARN_H: f32 = 26.0;
pub const BAR_MAX_W: f32 = 520.0;
const STOP_D: f32 = 24.0;

struct BarLayout {
    w: f32,
    title: Text,
    step: Option<Text>,
    warn: Option<(Text, f32)>,
}

fn bar_layout(g: &Gfx, v: &BarView) -> Result<BarLayout> {
    let fixed = 16.0 + if v.stop { STOP_D + 14.0 } else { 16.0 } + if v.rec.is_some() { REC_DOT_W + PAUSE_W + 6.0 } else { 0.0 };
    let title = g.text(&v.title, 13.0, SEMIBOLD, (BAR_MAX_W - fixed).min(300.0), false, 30.0)?;
    let room = BAR_MAX_W - fixed - title.w - 14.0;
    let step = if v.step.is_empty() || room < 40.0 {
        None
    } else {
        Some(g.text(&v.step, 13.0, REGULAR, room, false, 30.0)?)
    };
    let w = (fixed + title.w + step.as_ref().map_or(0.0, |t| t.w + 14.0)).clamp(140.0, BAR_MAX_W).ceil();
    let warn = match &v.warning {
        Some(s) => {
            let t = g.text(s, 12.0, MEDIUM, BAR_MAX_W - 40.0, false, 30.0)?;
            let ww = (t.w + 36.0).ceil();
            Some((t, ww))
        }
        None => None,
    };
    Ok(BarLayout { w, title, step, warn })
}

/// The task pill's own width (no warning pill).
pub fn task_w(g: &Gfx, v: &BarView) -> Result<f32> {
    Ok(bar_layout(g, v)?.w)
}

pub const TOAST_H: f32 = 52.0;

/// One job toast: a small glass card, a status dot, the job and its line.
pub fn draw_toast(p: &Pen, t: &super::toast::Toast, pose: &super::toast::Pose, x: f32, y: f32, warm: bool) -> Result<()> {
    if pose.alpha <= 0.01 {
        return Ok(());
    }
    let w = super::toast::W as f32 * pose.scale as f32;
    let h = TOAST_H * pose.scale as f32;
    let full = super::toast::W as f32;
    let r = RectF::new(x + (full - w) / 2.0 + pose.dx as f32, y + pose.y as f32, w, h);
    let op = p.sub(pose.alpha as f32, 0.0, 0.0, 1.0);
    op.holo(r, 12.0, pose.sheen.map(|k| k as f32))?;
    let dot = t.tone.dot(warm);
    op.fill_circle(r.x + 16.0, r.y + 18.0, 4.0, Color(dot, 1.0));
    if t.tone == super::toast::Tone::Working {
        op.stroke_circle(r.x + 16.0, r.y + 18.0, 7.0, Color(dot, 0.35), 1.5);
    }
    let title = p.g.text(&t.title, 12.0, SEMIBOLD, w - 44.0, false, 30.0)?;
    op.text(&title, r.x + 30.0, r.y + 10.0, Color(INK, 1.0));
    let line = p.g.text(&t.line, 12.0, REGULAR, w - 44.0, false, 30.0)?;
    op.text(&line, r.x + 30.0, r.y + 28.0, Color(INK2, 1.0));
    Ok(())
}

/// The bar's size: the widest pill and both heights with the gap.
pub fn bar_size(g: &Gfx, v: &BarView) -> Result<(f32, f32)> {
    let l = bar_layout(g, v)?;
    if v.title.is_empty() && !v.stop {
        let ww = l.warn.as_ref().map_or(0.0, |(_, ww)| *ww);
        return Ok((ww, WARN_H));
    }
    let w = l.warn.as_ref().map_or(l.w, |(_, ww)| l.w.max(*ww));
    let h = TASK_H + l.warn.as_ref().map_or(0.0, |_| 6.0 + WARN_H);
    Ok((w, h))
}

/// Where the stop button is, relative to the bar's top-left (for clicks).
pub fn stop_button(g: &Gfx, v: &BarView) -> Result<Option<RectF>> {
    if !v.stop {
        return Ok(None);
    }
    let l = bar_layout(g, v)?;
    let (bw, _) = bar_size(g, v)?;
    let x0 = (bw - l.w) / 2.0;
    Ok(Some(RectF::new(x0 + l.w - 5.0 - STOP_D, (TASK_H - STOP_D) / 2.0, STOP_D, STOP_D)))
}

/// Where the Pause / Resume chip is, relative to the bar's top-left (for clicks).
pub fn pause_button(g: &Gfx, v: &BarView) -> Result<Option<RectF>> {
    if v.rec.is_none() {
        return Ok(None);
    }
    let l = bar_layout(g, v)?;
    let (bw, _) = bar_size(g, v)?;
    let x0 = (bw - l.w) / 2.0;
    let right = x0 + l.w - 5.0 - if v.stop { STOP_D + 6.0 } else { 6.0 };
    Ok(Some(RectF::new(right - PAUSE_W, (TASK_H - 22.0) / 2.0, PAUSE_W, 22.0)))
}

/// The task pill's motion: its width now (springing to the new one), the
/// step text crossfade, the working shimmer and the progress hairline.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BarMotion {
    /// The pill's width now (None: its own width).
    pub w: Option<f32>,
    /// The step text it replaces and how far the change is (0..1).
    pub old_step: Option<(String, f32)>,
    /// The shimmer band's phase (0..1) while working.
    pub shimmer: Option<f32>,
    /// "step i of n": the hairline's fill (0..1).
    pub progress: Option<f32>,
    /// The glass sheen on appear (phase 0..1).
    pub sheen: Option<f32>,
    /// Gemini hands a job to Claude: the light trail from the orb and the edge glow.
    pub handoff: Option<super::fx::Handoff>,
}

/// The task pill (and the warning pill under it) with the bar's top-left at (x, y).
pub fn draw_bar(p: &Pen, v: &BarView, x: f32, y: f32) -> Result<()> {
    draw_bar_m(p, v, x, y, &BarMotion::default())
}

/// The task pill with its motion.
pub fn draw_bar_m(p: &Pen, v: &BarView, x: f32, y: f32, m: &BarMotion) -> Result<()> {
    let l = bar_layout(p.g, v)?;
    let (bw0, _) = bar_size(p.g, v)?;
    let pw = m.w.unwrap_or(l.w);
    let bw = bw0.max(pw);
    let r = RectF::new(x + (bw - pw) / 2.0, y, pw, TASK_H);
    p.holo(r, TASK_H / 2.0, m.sheen)?;
    if let Some(ph) = m.shimmer.filter(|_| m.sheen.is_none()) {
        // A soft band (white and #CFE6FF at 22%, 48 wide) sweeps the pill.
        let bx = r.x - 48.0 + (r.w + 96.0) * ph;
        let band = p.gradient(
            &[(0.0, 0xFFFFFF, 0.0), (0.45, 0xFFFFFF, 0.22), (0.6, 0xCFE6FF, 0.22), (1.0, 0xCFE6FF, 0.0)],
            bx - 24.0,
            0.0,
            bx + 24.0,
            0.0,
        )?;
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: TASK_H / 2.0, radiusY: TASK_H / 2.0 };
        // SAFETY: drawing on our target.
        unsafe { p.rt.FillRoundedRectangle(&rr, &band) };
    }
    if let Some(k) = m.progress {
        let hx = r.x + TASK_H / 2.0;
        let hw = r.w - TASK_H;
        p.fill_round(RectF::new(hx, r.y + TASK_H - 3.0, hw, 1.5), 0.75, Color(0xFFFFFF, 0.10));
        p.fill_round(RectF::new(hx, r.y + TASK_H - 3.0, hw * k.clamp(0.0, 1.0), 1.5), 0.75, Color(anim::blue::MID, 0.9));
    }
    // Text clipped to the pill while it springs.
    let chip_w = if v.rec.is_some() { PAUSE_W + 6.0 } else { 0.0 };
    let clip = RectF::new(r.x + 8.0, r.y, (r.w - 16.0 - chip_w - if v.stop { STOP_D + 6.0 } else { 0.0 }).max(0.0), TASK_H);
    let cy = r.y + TASK_H / 2.0;
    let mut cx = r.x + 16.0;
    if let Some(rc) = &v.rec {
        // The recording dot: accent with a soft halo (grey while paused).
        let c = if rc.paused { INK2 } else { anim::blue::MID };
        p.fill_circle(cx + 5.0, cy, 8.0, Color(c, 0.18));
        p.fill_circle(cx + 5.0, cy, 4.5, Color(c, 1.0));
        cx += REC_DOT_W;
        // The Pause / Resume chip before the stop button.
        let right = r.x + r.w - 5.0 - if v.stop { STOP_D + 6.0 } else { 6.0 };
        let pr = RectF::new(right - PAUSE_W, cy - 11.0, PAUSE_W, 22.0);
        p.fill_round(pr, 11.0, Color(0xFFFFFF, if rc.hover { 0.22 } else { 0.12 }));
        let t = p.g.text(if rc.paused { "Resume" } else { "Pause" }, 12.0, MEDIUM, PAUSE_W, false, 22.0)?;
        p.text(&t, pr.x + (PAUSE_W - t.w) / 2.0, cy - t.h / 2.0, Color(INK, 1.0));
    }
    // SAFETY: a clip on our target, popped below.
    unsafe { p.rt.PushAxisAlignedClip(&clip.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
    p.text(&l.title, cx, cy - l.title.h / 2.0, Color(INK, 1.0));
    cx += l.title.w;
    match (&l.step, &m.old_step) {
        (step, Some((old, k))) if *k < 1.0 => {
            // Old text up 6 and out over 140 ms; the new one from +6 after 60 ms.
            let kk = *k as f64;
            let total = anim::Motion::STEP_NEW_DELAY + anim::Motion::STEP_NEW;
            let t = kk * total;
            let out = anim::ease_in(anim::progress(t, anim::Motion::STEP_OUT)) as f32;
            let inn = anim::ease_out(anim::progress(t - anim::Motion::STEP_NEW_DELAY, anim::Motion::STEP_NEW)) as f32;
            p.fill_circle(cx + 7.0, cy, 1.4, Color(INK2, 0.9));
            if !old.is_empty() && out < 1.0 {
                let ot = p.g.text(old, 13.0, REGULAR, BAR_MAX_W, false, 30.0)?;
                p.text(&ot, cx + 14.0, cy - ot.h / 2.0 - 6.0 * out, Color(INK2, 1.0 - out));
            }
            if let Some(t) = step {
                p.text(t, cx + 14.0, cy - t.h / 2.0 + 6.0 * (1.0 - inn), Color(INK2, inn));
            }
        }
        (Some(t), _) => {
            p.fill_circle(cx + 7.0, cy, 1.4, Color(INK2, 0.9));
            p.text(t, cx + 14.0, cy - t.h / 2.0, Color(INK2, 1.0));
        }
        _ => {}
    }
    // SAFETY: the clip pushed above.
    unsafe { p.rt.PopAxisAlignedClip() };
    if v.stop {
        let sr = RectF::new(r.x + r.w - 5.0 - STOP_D, cy - STOP_D / 2.0, STOP_D, STOP_D);
        let a = if v.stop_pressed {
            0.30
        } else if v.stop_hover {
            0.22
        } else {
            0.12
        };
        let (scx, scy) = (sr.x + STOP_D / 2.0, sr.y + STOP_D / 2.0);
        p.fill_circle(scx, scy, STOP_D / 2.0, Color(0xFFFFFF, a));
        p.fill_round(RectF::new(scx - 4.5, scy - 4.5, 9.0, 9.0), 2.0, Color(0xFFFFFF, 0.95));
    }
    let _ = bw0;
    if let Some(h) = &m.handoff {
        draw_handoff(p, r, h);
    }
    if let Some((t, ww)) = &l.warn {
        warn_pill(p, t, x + (bw - ww) / 2.0, y + TASK_H + 6.0, *ww)?;
    }
    Ok(())
}

/// The orb's bottom edge, this far above the task pill's top (DIP).
pub fn orb_gap() -> f32 {
    place::bar_top() - (place::orb(0.0).1 + ORB_R)
}

/// The hand-off over the task pill `r`: a light streak drops from the orb
/// (`orb_gap` above), splits at the pill's top and runs round its outline
/// both ways with a fading tail; then the edge glows.
pub fn draw_handoff(p: &Pen, r: RectF, h: &super::fx::Handoff) {
    use super::fx::{capsule_half, capsule_point};
    let (acc, soft) = anim::glow_colors(anim::warm());
    const TAIL: usize = 44;
    let dot = |x: f32, y: f32, i: usize| {
        let f = 1.0 - i as f32 / TAIL as f32;
        let a = h.streak_a as f32 * f.powf(1.4);
        // Accent so it reads on white; the head's end is lighter (on dark).
        let c = if i < 10 { soft } else { acc };
        p.fill_circle(x, y, 0.55 + 1.15 * f, Color(c, 0.95 * a));
    };
    let head = |x: f32, y: f32| {
        let a = h.streak_a as f32;
        p.fill_circle(x, y, 6.5, Color(acc, 0.20 * a));
        p.fill_circle(x, y, 2.6, Color(acc, a));
        p.fill_circle(x, y, 1.2, Color(0xFFFFFF, a));
    };
    let mid = r.x + r.w / 2.0;
    let gap = orb_gap();
    if let Some(k) = h.drop {
        let hy = r.y - gap + gap * k as f32;
        for i in 0..TAIL {
            let y = hy - i as f32;
            if y < r.y - gap {
                break;
            }
            dot(mid, y, i);
        }
        head(mid, hy);
    }
    if let Some(k) = h.run {
        let (w, hh) = (r.w as f64, r.h as f64);
        let s = capsule_half(w, hh) * k;
        for dir in [1.0, -1.0] {
            for i in 0..TAIL {
                let si = s - i as f64;
                let (x, y) = if si >= 0.0 {
                    let (x, y) = capsule_point(w, hh, si, dir);
                    (r.x + x as f32, r.y + y as f32)
                } else {
                    // The tail still in the drop above the pill.
                    let y = r.y + si as f32;
                    if y < r.y - gap {
                        break;
                    }
                    (mid, y)
                };
                dot(x, y, i);
            }
            let (x, y) = capsule_point(w, hh, s, dir);
            head(r.x + x as f32, r.y + y as f32);
        }
    }
    p.edge_glow(r, r.h / 2.0, h.glow as f32);
}

fn warn_pill(p: &Pen, t: &Text, x: f32, y: f32, w: f32) -> Result<()> {
    let wr = RectF::new(x, y, w, WARN_H);
    p.glass(wr, WARN_H / 2.0)?;
    p.fill_circle(wr.x + 14.0, wr.y + WARN_H / 2.0, 3.5, Color(anim::hold(anim::warm()), 1.0));
    p.text(t, wr.x + 24.0, wr.y + (WARN_H - t.h) / 2.0, Color(anim::hold_text(anim::warm()), 1.0));
    Ok(())
}

/// A warning pill on its own (nothing runs), centred in a `w`-wide column at (x, y).
pub fn draw_warning(p: &Pen, text: &str, x: f32, y: f32, w: f32) -> Result<()> {
    let t = p.g.text(text, 12.0, MEDIUM, BAR_MAX_W - 40.0, false, 30.0)?;
    let ww = (t.w + 36.0).ceil();
    warn_pill(p, &t, x + (w - ww) / 2.0, y, ww)
}

/// Subtitles: white text with a soft dark edge, centred, at most two lines.
#[derive(Clone, Debug, PartialEq)]
pub struct SubView {
    pub text: String,
    /// The user's own words (dimmer, smaller), not Updraft's.
    pub user: bool,
}

pub const SUB_MAX_W: f32 = 640.0;

fn sub_text(g: &Gfx, v: &SubView) -> Result<Text> {
    let (size, weight) = if v.user { (14.0, MEDIUM) } else { (15.5, SEMIBOLD) };
    // Two lines at most: the layout stops past two line heights.
    let t = g.text(&v.text, size, weight, SUB_MAX_W - 2.0 * SUB_PAD_X, true, size * 1.36 * 2.0 + 1.0)?;
    // Lines centred within the widest one.
    // SAFETY: settings on our own layout.
    unsafe {
        t.layout.SetMaxWidth(t.w.ceil().max(1.0))?;
        t.layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
    }
    Ok(t)
}

const SUB_PAD_X: f32 = 14.0;
const SUB_PAD_Y: f32 = 6.0;

pub fn sub_size(g: &Gfx, v: &SubView) -> Result<(f32, f32)> {
    let t = sub_text(g, v)?;
    Ok((SUB_MAX_W, t.h.ceil() + 2.0 * SUB_PAD_Y))
}

/// Draw centred in a SUB_MAX_W column whose top-left is (x, y): white text
/// with a soft shadow on a faint dark backing, so it reads on white pages
/// and dark ones alike.
pub fn draw_sub(p: &Pen, v: &SubView, x: f32, y: f32) -> Result<()> {
    draw_sub_m(p, v, x, y, None)
}

/// Word ranges (UTF-16 start, length) of a subtitle.
fn word_ranges(s: &str) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut start: Option<u32> = None;
    let mut i = 0u32;
    for c in s.chars() {
        let n = c.len_utf16() as u32;
        if c.is_whitespace() {
            if let Some(a) = start.take() {
                out.push((a, i - a));
            }
        } else if start.is_none() {
            start = Some(i);
        }
        i += n;
    }
    if let Some(a) = start {
        out.push((a, i - a));
    }
    out
}

/// Each word's opacity `t` seconds after the subtitle came: 120 ms fade,
/// 30 ms apart.
pub fn word_alpha(i: usize, t: f64) -> f32 {
    anim::ease_out(anim::progress(t - i as f64 * anim::Motion::WORD_STAGGER, anim::Motion::WORD_IN)) as f32
}

/// The subtitle; with `words_t` (seconds since it came) its words fade in one by one.
pub fn draw_sub_m(p: &Pen, v: &SubView, x: f32, y: f32, words_t: Option<f64>) -> Result<()> {
    let t = sub_text(p.g, v)?;
    let w = t.w.ceil() + 2.0 * SUB_PAD_X;
    let h = t.h.ceil() + 2.0 * SUB_PAD_Y;
    let r = RectF::new(x + (SUB_MAX_W - w) / 2.0, y, w, h);
    let rad = (h / 2.0).min(16.0);
    p.fill_round(r.offset(0.0, 1.0).inflate(1.5), rad + 1.5, Color(0x000000, 0.10));
    p.fill_round(r, rad, Color(0x0B0C10, if v.user { 0.46 } else { 0.56 }));
    let (tx, ty) = (r.x + SUB_PAD_X, r.y + SUB_PAD_Y);
    let (rgb, a) = if v.user { (0xE6E8EE, 0.95) } else { (0xFFFFFF, 1.0) };
    let words = words_t.map(|wt| (wt, word_ranges(&v.text)));
    // Per-word brushes (D2D draws a range with its drawing-effect brush).
    let set = |c: u32, a: f32| -> Result<()> {
        if let Some((wt, ranges)) = &words {
            for (i, &(start, length)) in ranges.iter().enumerate() {
                // SAFETY: a brush on our target, set on our own layout.
                unsafe {
                    let b = p.rt.CreateSolidColorBrush(&cf(Color(c, a * word_alpha(i, *wt) * p.opacity)), None)?;
                    t.layout.SetDrawingEffect(&b, DWRITE_TEXT_RANGE { startPosition: start, length })?;
                }
            }
        }
        Ok(())
    };
    set(0x000000, 0.55)?;
    p.text(&t, tx, ty + 1.0, Color(0x000000, 0.55));
    set(rgb, a)?;
    p.text(&t, tx, ty, Color(rgb, a));
    Ok(())
}

// ------------------------------------------------------------------ glow

/// The working glow: a soft gradient (blue, or orange when warm) from each edge inward.
pub fn draw_glow(p: &Pen, w: f32, h: f32, strength: f32) -> Result<()> {
    let d = GLOW_DEPTH;
    let a = GLOW_MAX_A * strength;
    let (edge, soft) = anim::glow_colors(anim::warm());
    let stops = |_: ()| [(0.0, edge, a), (0.45, soft, a * 0.35), (1.0, soft, 0.0)];
    let edges = [
        (RectF::new(0.0, 0.0, w, d), (0.0, 0.0, 0.0, d)),
        (RectF::new(0.0, h - d, w, d), (0.0, h, 0.0, h - d)),
        (RectF::new(0.0, 0.0, d, h), (0.0, 0.0, d, 0.0)),
        (RectF::new(w - d, 0.0, d, h), (w, 0.0, w - d, 0.0)),
    ];
    for (r, (x0, y0, x1, y1)) in edges {
        let b = p.gradient(&stops(()), x0, y0, x1, y1)?;
        // SAFETY: drawing on our target.
        unsafe { p.rt.FillRectangle(&r.d2d(), &b) };
    }
    Ok(())
}

// ------------------------------------------------------------------ answer card

pub fn card_size(g: &Gfx, text: &str, max_h: f32) -> Result<(f32, f32)> {
    let t = g.text(text, 13.5, MEDIUM, CARD_MAX_W - 32.0, true, (max_h - 28.0).max(20.0))?;
    Ok(((t.w + 32.0).ceil().max(160.0), (t.h + 26.0).ceil()))
}

pub fn draw_card(p: &Pen, text: &str, x: f32, y: f32, max_h: f32, accent: u32) -> Result<()> {
    let (w, h) = card_size(p.g, text, max_h)?;
    let r = RectF::new(x, y, w, h);
    p.glass(r, 14.0)?;
    // A short accent bar on the left edge says whose card it is.
    p.fill_round(RectF::new(x + 7.0, y + 12.0, 3.0, (h - 24.0).max(8.0)), 1.5, Color(accent, 0.9));
    let t = p.g.text(text, 13.5, MEDIUM, CARD_MAX_W - 32.0, true, (max_h - 28.0).max(20.0))?;
    p.text(&t, x + 18.0, y + 13.0, Color(INK, 1.0));
    Ok(())
}


// ------------------------------------------------------------------ confirm pill

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Btn {
    Yes,
    No,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PillView {
    pub line: String,
    pub reason: String,
    pub secs: u64,
    /// Time left, 1 to 0.
    pub left: f32,
    pub hover: Option<Btn>,
    pub pressed: Option<Btn>,
}

/// The pill's buttons, relative to its panel's top-left.
pub fn pill_buttons() -> (RectF, RectF) {
    let h = 32.0;
    let y = (PILL_H - h) / 2.0;
    let yes = RectF::new(PILL_W - 22.0 - 76.0, y, 76.0, h);
    let no = RectF::new(yes.x - 8.0 - 64.0, y, 64.0, h);
    (yes, no)
}

pub fn draw_pill(p: &Pen, v: &PillView, x: f32, y: f32) -> Result<()> {
    let r = RectF::new(x, y, PILL_W, PILL_H);
    p.holo(r, PILL_H / 2.0, None)?;
    let (yes, no) = pill_buttons();
    let text_w = no.x - 26.0 - 40.0;
    let ask = p.g.text("Allow?", 13.5, SEMIBOLD, 80.0, false, 30.0)?;
    let line = p.g.text(&v.line, 13.5, SEMIBOLD, text_w - ask.w - 6.0, false, 30.0)?;
    p.text(&ask, x + 26.0, y + 12.0, Color(anim::hold(anim::warm()), 1.0));
    p.text(&line, x + 26.0 + ask.w + 6.0, y + 12.0, Color(INK, 1.0));
    let sub = format!("{}  ·  Ctrl+Shift+Y yes, Esc no  ·  {} s", v.reason, v.secs);
    let sub = p.g.text(&sub, 12.0, REGULAR, text_w, false, 30.0)?;
    p.text(&sub, x + 26.0, y + 34.0, Color(INK2, 1.0));
    // Buttons: No is a ghost, Yes is filled (blue, or orange when warm); hover lightens, press darkens and shrinks.
    for (b, rr) in [(Btn::No, no), (Btn::Yes, yes)] {
        let hover = v.hover == Some(b);
        let pressed = v.pressed == Some(b);
        let s = if pressed { 0.96 } else { 1.0 };
        let rr = rr.offset(x, y);
        p.transform(s, rr.x + rr.w / 2.0, rr.y + rr.h / 2.0, 0.0, 0.0);
        let rad = rr.h / 2.0;
        match b {
            Btn::Yes => {
                let (top, bottom) = anim::yes_colors(anim::warm(), hover, pressed);
                p.fill_round(rr.offset(0.0, 1.0), rad, Color(0, 0.18));
                let g = p.gradient(&[(0.0, top, 1.0), (1.0, bottom, 1.0)], 0.0, rr.y, 0.0, rr.y + rr.h)?;
                let rrr = D2D1_ROUNDED_RECT {
                    rect: rr.d2d(),
                    radiusX: rad,
                    radiusY: rad,
                };
                // SAFETY: drawing on our target.
                unsafe { p.rt.FillRoundedRectangle(&rrr, &g) };
                p.stroke_round(rr.inflate(-0.5), rad - 0.5, Color(0xFFFFFF, 0.18), 1.0);
            }
            Btn::No => {
                let a = if pressed { 0.16 } else if hover { 0.12 } else { 0.06 };
                p.fill_round(rr, rad, Color(0xFFFFFF, a));
                p.stroke_round(rr.inflate(-0.5), rad - 0.5, Color(0xFFFFFF, 0.16), 1.0);
            }
        }
        let label = if b == Btn::Yes { "Yes" } else { "No" };
        let t = p.g.centred(label, 13.0, SEMIBOLD, rr.w)?;
        p.text(&t, rr.x, rr.y + (rr.h - t.h) / 2.0, Color(0xFFFFFF, 1.0));
        p.reset();
    }
    // The countdown: a 12 DIP ring left of No, violet, rose in the last 3 s.
    let left = v.left.clamp(0.0, 1.0);
    let (rx, ry) = (x + no.x - 22.0, y + PILL_H / 2.0);
    p.stroke_circle(rx, ry, 9.0, Color(0xFFFFFF, 0.10), 2.0);
    if left > 0.0 {
        // `secs` is what is left (rounded up).
        let c = if v.secs <= 3 { anim::blue::ROSE } else { anim::hold(anim::warm()) };
        let sweep = (left * std::f32::consts::TAU).min(std::f32::consts::TAU - 0.001);
        p.arc((rx, ry, 9.0), -std::f32::consts::FRAC_PI_2, sweep, Color(c, 0.95), 2.0)?;
    }
    Ok(())
}

// ------------------------------------------------------------------ command box

#[derive(Clone, Debug, PartialEq)]
pub struct BoxView {
    pub status: String,
    /// Only for the PNG mock-up: what the edit control would show.
    pub typed: Option<String>,
}

/// The box's background, glyph, divider and status line (the edit control
/// is a real child window drawn on top).
pub fn draw_box(p: &Pen, v: &BoxView, w: f32, h: f32) -> Result<()> {
    if v.typed.is_some() {
        // The PNG mock-up: Windows rounds the real window's corners itself.
        p.fill_round(RectF::new(0.0, 0.0, w, h), 8.0, Color(BOX_BG, 1.0));
    } else {
        p.fill_rect(RectF::new(0.0, 0.0, w, h), Color(BOX_BG, 1.0));
    }
    let sheen = p.gradient(&[(0.0, 0xFFFFFF, 0.05), (1.0, 0xFFFFFF, 0.0)], 0.0, 0.0, 0.0, 40.0)?;
    let rr = D2D1_ROUNDED_RECT {
        rect: RectF::new(0.0, 0.0, w, 40.0).d2d(),
        radiusX: 8.0,
        radiusY: 8.0,
    };
    // SAFETY: drawing on our target.
    unsafe { p.rt.FillRoundedRectangle(&rr, &sheen) };
    let cy = BOX_EDIT_TOP + BOX_EDIT_H / 2.0;
    // A still orb as the box's mark.
    let q = p.sub(1.0, 0.0, 0.0, 1.0);
    let still = OrbView {
        state: OrbState::Idle,
        pose: anim::orb_pose(OrbState::Idle, 0.0, -1.0, 0.0, true),
    };
    q.transform(0.42, 24.0, cy, 0.0, 0.0);
    draw_orb(&q, 24.0, cy, &still)?;
    q.reset();
    if let Some(t) = &v.typed {
        let (s, c) = if t.is_empty() {
            ("Ask Updraft\u{2026}", INK3)
        } else {
            (t.as_str(), INK)
        };
        let t = p.g.text(s, BOX_FONT, REGULAR, w - BOX_EDIT_LEFT - 16.0, false, 40.0)?;
        p.text(&t, BOX_EDIT_LEFT + 2.0, cy - t.h / 2.0, Color(c, 1.0));
        if s.starts_with("Ask") {
            p.fill_rect(RectF::new(BOX_EDIT_LEFT + 1.0, cy - 9.0, 1.2, 18.0), Color(INK, 0.9));
        }
    }
    let line_y = BOX_EDIT_TOP + BOX_EDIT_H + 8.0;
    p.fill_rect(RectF::new(16.0, line_y, w - 32.0, 1.0), Color(0xFFFFFF, 0.07));
    let st = p.g.text(&v.status, 12.0, REGULAR, w - 32.0 - 90.0, false, 30.0)?;
    let sy = line_y + (h - line_y - st.h) / 2.0;
    p.text(&st, 18.0, sy, Color(INK2, 1.0));
    let keys = p.g.text("Enter \u{21B5}   Esc", 11.0, MEDIUM, 120.0, false, 30.0)?;
    p.text(&keys, w - 18.0 - keys.w, line_y + (h - line_y - keys.h) / 2.0, Color(INK3, 1.0));
    // The holo hairline (no tint: the edit control is a child window).
    p.holo_edge(RectF::new(0.0, 0.0, w, h), 8.0, None, false)
}

// ------------------------------------------------------------------ targets

fn rt_props(dpi: f32, software: bool) -> D2D1_RENDER_TARGET_PROPERTIES {
    D2D1_RENDER_TARGET_PROPERTIES {
        r#type: if software {
            D2D1_RENDER_TARGET_TYPE_SOFTWARE
        } else {
            D2D1_RENDER_TARGET_TYPE_DEFAULT
        },
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi,
        dpiY: dpi,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    }
}

fn begin(rt: &ID2D1RenderTarget) {
    // SAFETY: standard D2D frame setup on our target.
    unsafe {
        rt.BeginDraw();
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        rt.Clear(Some(&cf(Color(0, 0.0))));
    }
}

/// A 32-bit top-down DIB in a memory DC, the source for `UpdateLayeredWindow`.
pub struct Canvas {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

impl Canvas {
    pub fn new() -> Canvas {
        Canvas {
            dc: HDC::default(),
            bmp: HBITMAP::default(),
            old: HGDIOBJ::default(),
            w: 0,
            h: 0,
        }
    }

    /// Room for at least w x h pixels (grows in steps, never shrinks).
    fn ensure(&mut self, w: i32, h: i32) -> Result<()> {
        if w <= self.w && h <= self.h && !self.dc.is_invalid() {
            return Ok(());
        }
        self.free();
        let (w, h) = ((w + 63) / 64 * 64, (h + 63) / 64 * 64);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: a DIB and a DC we own until `free`.
        unsafe {
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            self.old = SelectObject(dc, HGDIOBJ(bmp.0));
            self.dc = dc;
            self.bmp = bmp;
        }
        self.w = w;
        self.h = h;
        Ok(())
    }

    pub fn free(&mut self) {
        if self.dc.is_invalid() {
            return;
        }
        // SAFETY: undoing `ensure`.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
        }
        self.dc = HDC::default();
        self.w = 0;
        self.h = 0;
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        self.free();
    }
}

/// The on-screen renderer: one DC render target, rebound per layer.
pub struct Screen {
    pub g: Gfx,
    rt: ID2D1DCRenderTarget,
    pub canvas: Canvas,
}

impl Screen {
    pub fn new() -> Result<Screen> {
        let g = Gfx::new()?;
        // SAFETY: a DC render target from our factory.
        let rt = unsafe { g.d2d.CreateDCRenderTarget(&rt_props(96.0, false))? };
        Ok(Screen {
            g,
            rt,
            canvas: Canvas::new(),
        })
    }

    /// Draw a w x h pixel layer at `dpi` and present it on `hwnd` at screen
    /// (x, y) with whole-window `alpha`.
    pub fn present(
        &mut self,
        hwnd: HWND,
        (x, y, w, h): (i32, i32, i32, i32),
        dpi: f32,
        alpha: u8,
        draw: impl FnOnce(&Pen) -> Result<()>,
    ) -> Result<()> {
        let (w, h) = (w.max(1), h.max(1));
        self.canvas.ensure(w, h)?;
        let rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        // SAFETY: binding our target to our DIB, drawing, presenting.
        unsafe {
            self.rt.BindDC(self.canvas.dc, &rect)?;
            self.rt.SetDpi(dpi, dpi);
            let rt: &ID2D1RenderTarget = &self.rt;
            begin(rt);
            let drawn = Pen::new(rt, &self.g).and_then(|p| draw(&p));
            let ended = rt.EndDraw(None, None);
            drawn?;
            ended?;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT { x, y }),
                Some(&SIZE { cx: w, cy: h }),
                Some(self.canvas.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    /// Draw on an ordinary window's paint DC (the command box).
    pub fn paint_dc(&self, hdc: HDC, w: i32, h: i32, dpi: f32, draw: impl FnOnce(&Pen) -> Result<()>) -> Result<()> {
        let rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        // SAFETY: binding our target to the window's paint DC for this paint.
        unsafe {
            self.rt.BindDC(hdc, &rect)?;
            self.rt.SetDpi(dpi, dpi);
            let rt: &ID2D1RenderTarget = &self.rt;
            begin(rt);
            let drawn = Pen::new(rt, &self.g).and_then(|p| draw(&p));
            let ended = rt.EndDraw(None, None);
            drawn?;
            ended
        }
    }
}

/// Change only a layered window's whole-window alpha (no redraw).
pub fn set_alpha(hwnd: HWND, alpha: u8) {
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    // SAFETY: our own layered window; a null source keeps its pixels.
    unsafe {
        let _ = UpdateLayeredWindow(hwnd, None, None, None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA);
    }
}

/// Render `w` x `h` DIPs at `scale` into a PNG file with WIC.
pub fn png(path: &std::path::Path, w: f32, h: f32, scale: f32, draw: impl FnOnce(&Pen) -> Result<()>) -> Result<()> {
    let g = Gfx::new()?;
    let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
    // SAFETY: WIC and D2D objects owned here; the path is NUL-terminated.
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bmp = wic.CreateBitmap(pw, ph, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let rt = g.d2d.CreateWicBitmapRenderTarget(&bmp, &rt_props(96.0 * scale, true))?;
        begin(&rt);
        let drawn = Pen::new(&rt, &g).and_then(|p| draw(&p));
        let ended = rt.EndDraw(None, None);
        drawn?;
        ended?;
        let stream = wic.CreateStream()?;
        let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
        stream.InitializeFromFilename(PCWSTR(wide.as_ptr()), 0x4000_0000)?; // GENERIC_WRITE
        let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
        frame.Initialize(None::<&IPropertyBag2>)?;
        frame.SetSize(pw, ph)?;
        let mut fmt = GUID_WICPixelFormat32bppPBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        frame.WriteSource(&bmp, std::ptr::null())?;
        frame.Commit()?;
        enc.Commit()?;
    }
    Ok(())
}

// ------------------------------------------------------------------ placement

/// Where each panel sits on its monitor (DIPs relative to the monitor's work
/// area, `mw` x `mh`). At the top centre, top-down: the orb, the task pill
/// (and warning), the confirm pill, the subtitles. The command box low and
/// centred; the answer card (long answers only) just above it.
pub mod place {
    use super::theme::*;

    /// The orb's centre.
    pub fn orb(mw: f32) -> (f32, f32) {
        (mw / 2.0, 12.0 + super::ORB_R + 6.0)
    }

    /// Top of the task pill.
    pub fn bar_top() -> f32 {
        orb(0.0).1 + super::ORB_R + 14.0
    }

    /// Top of the confirm pill, under a bar `bar_h` tall (0 if none).
    pub fn pill_top(bar_h: f32) -> f32 {
        bar_top() + if bar_h > 0.0 { bar_h + 10.0 } else { 0.0 }
    }

    pub fn pill(mw: f32, bar_h: f32) -> (f32, f32) {
        ((mw - PILL_W) / 2.0, pill_top(bar_h))
    }

    /// Top of the subtitles under the bar and the confirm pill.
    pub fn sub_top(bar_h: f32, pill: bool) -> f32 {
        pill_top(bar_h) + if pill { PILL_H + 12.0 } else { 4.0 }
    }

    pub fn boxed(mw: f32, mh: f32) -> (f32, f32) {
        ((mw - BOX_W) / 2.0, mh - 110.0 - BOX_H)
    }

    pub fn card(mw: f32, mh: f32, w: f32, h: f32) -> (f32, f32) {
        let (_, by) = boxed(mw, mh);
        ((mw - w) / 2.0, by - 16.0 - h)
    }

    /// The tallest a card may be.
    pub fn card_max_h(mh: f32) -> f32 {
        (mh * 0.4).max(80.0)
    }
}
