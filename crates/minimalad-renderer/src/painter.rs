use crate::d2d_color;
use crate::icons::{IconKind, draw_icon};
use crate::layout::Rect;
use minimalad_core::theme::ColorRgba;
use minimalad_win32::to_wide;
use std::collections::HashMap;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LINE_JOIN_ROUND,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    ID2D1DeviceContext, ID2D1Factory, ID2D1Factory1, ID2D1RenderTarget, ID2D1SolidColorBrush,
    ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP, IDWriteFactory, IDWriteTextFormat,
};
use windows_core::PCWSTR;
use windows_numerics::Vector2 as D2D_POINT_2F;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontWeight {
    Regular,
    SemiBold,
    Bold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TextFormatKey {
    size_tenths: u16,
    weight: FontWeight,
    align: TextAlign,
    wrap: bool,
    vcenter: bool,
}

/// Caches Direct2D solid color brushes by RGBA u32 to eliminate per-frame allocations.
pub struct BrushCache {
    map: HashMap<u32, ID2D1SolidColorBrush>,
}

impl BrushCache {
    pub fn new() -> Self {
        Self {
            map: HashMap::with_capacity(64),
        }
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    fn get_or_create(
        &mut self,
        ctx: &ID2D1DeviceContext,
        color: ColorRgba,
    ) -> Option<ID2D1SolidColorBrush> {
        let key = ((color.r as u32) << 24)
            | ((color.g as u32) << 16)
            | ((color.b as u32) << 8)
            | (color.a as u32);
        if let Some(b) = self.map.get(&key) {
            return Some(b.clone());
        }
        // SAFETY: Valid D2D device context.
        let brush = unsafe { ctx.CreateSolidColorBrush(&d2d_color(color), None).ok()? };
        if self.map.len() > 256 {
            self.map.clear();
        }
        self.map.insert(key, brush.clone());
        Some(brush)
    }
}

impl Default for BrushCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Caches DirectWrite text formats (Segoe UI Variable with automatic system fallback).
pub struct TextFormatCache {
    map: HashMap<TextFormatKey, IDWriteTextFormat>,
}

impl TextFormatCache {
    pub fn new() -> Self {
        Self {
            map: HashMap::with_capacity(32),
        }
    }

    fn get_or_create(
        &mut self,
        factory: &IDWriteFactory,
        size: f32,
        weight: FontWeight,
        align: TextAlign,
        wrap: bool,
        vcenter: bool,
    ) -> Option<IDWriteTextFormat> {
        let key = TextFormatKey {
            size_tenths: (size * 10.0).round().clamp(60.0, 960.0) as u16,
            weight,
            align,
            wrap,
            vcenter,
        };
        if let Some(fmt) = self.map.get(&key) {
            return Some(fmt.clone());
        }
        let family = to_wide("Segoe UI Variable");
        let locale = to_wide("en-US");
        let dw_weight: DWRITE_FONT_WEIGHT = match weight {
            FontWeight::Regular => DWRITE_FONT_WEIGHT_NORMAL,
            FontWeight::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            FontWeight::Bold => DWRITE_FONT_WEIGHT_BOLD,
        };
        // SAFETY: Valid DirectWrite factory and NUL-terminated UTF-16 font/locale strings.
        let fmt = unsafe {
            factory
                .CreateTextFormat(
                    PCWSTR(family.as_ptr()),
                    None,
                    dw_weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    key.size_tenths as f32 / 10.0,
                    PCWSTR(locale.as_ptr()),
                )
                .ok()?
        };
        let dw_align: DWRITE_TEXT_ALIGNMENT = match align {
            TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        unsafe {
            let _ = fmt.SetTextAlignment(dw_align);
            let _ = fmt.SetParagraphAlignment(if vcenter {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            });
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            if !wrap && let Ok(sign) = factory.CreateEllipsisTrimmingSign(&fmt) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = fmt.SetTrimming(&trim, &sign);
            }
        }
        self.map.insert(key, fmt.clone());
        Some(fmt)
    }
}

impl Default for TextFormatCache {
    fn default() -> Self {
        Self::new()
    }
}

/// High-level GPU-accelerated Direct2D + DirectWrite immediate-mode painter.
pub struct Painter<'a> {
    pub(crate) ctx: &'a ID2D1DeviceContext,
    pub(crate) factory: &'a ID2D1Factory1,
    pub(crate) dwrite: &'a IDWriteFactory,
    brushes: &'a mut BrushCache,
    formats: &'a mut TextFormatCache,
    pub dpi: f32,
}

impl<'a> Painter<'a> {
    pub(crate) fn new(
        ctx: &'a ID2D1DeviceContext,
        factory: &'a ID2D1Factory1,
        dwrite: &'a IDWriteFactory,
        brushes: &'a mut BrushCache,
        formats: &'a mut TextFormatCache,
        dpi: f32,
    ) -> Self {
        Self {
            ctx,
            factory,
            dwrite,
            brushes,
            formats,
            dpi,
        }
    }

    pub fn brush(&mut self, color: ColorRgba) -> Option<ID2D1SolidColorBrush> {
        self.brushes.get_or_create(self.ctx, color)
    }

    pub fn round_stroke(&self) -> Option<ID2D1StrokeStyle> {
        let props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            ..Default::default()
        };
        unsafe { ID2D1Factory::CreateStrokeStyle(self.factory, &props, None).ok() }
    }

    pub fn clear(&mut self, color: ColorRgba) {
        unsafe {
            self.ctx.Clear(Some(&d2d_color(color)));
        }
    }

    pub fn push_clip(&mut self, rect: Rect) {
        let rc = to_d2d_rect(rect);
        unsafe {
            self.ctx
                .PushAxisAlignedClip(&rc, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn pop_clip(&mut self) {
        unsafe {
            self.ctx.PopAxisAlignedClip();
        }
    }

    pub fn fill_rect(&mut self, rect: Rect, color: ColorRgba) {
        if let Some(b) = self.brush(color) {
            unsafe {
                self.ctx.FillRectangle(&to_d2d_rect(rect), &b);
            }
        }
    }

    pub fn fill_rounded_rect(&mut self, rect: Rect, radius: f32, color: ColorRgba) {
        if let Some(b) = self.brush(color) {
            let rr = D2D1_ROUNDED_RECT {
                rect: to_d2d_rect(rect),
                radiusX: radius,
                radiusY: radius,
            };
            unsafe {
                self.ctx.FillRoundedRectangle(&rr, &b);
            }
        }
    }

    pub fn stroke_rounded_rect(&mut self, rect: Rect, radius: f32, stroke: f32, color: ColorRgba) {
        if let Some(b) = self.brush(color) {
            let half = stroke * 0.5;
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: rect.x + half,
                    top: rect.y + half,
                    right: rect.right() - half,
                    bottom: rect.bottom() - half,
                },
                radiusX: radius,
                radiusY: radius,
            };
            unsafe {
                self.ctx.DrawRoundedRectangle(&rr, &b, stroke, None);
            }
        }
    }

    /// Renders a subtle 2-layer Fluent elevation shadow without expensive Gaussian blur passes.
    pub fn draw_card(
        &mut self,
        rect: Rect,
        radius: f32,
        bg: ColorRgba,
        border: ColorRgba,
        is_dark: bool,
    ) {
        let shadow_alpha = if is_dark { 36 } else { 14 };
        let shadow_rect = Rect::new(rect.x, rect.y + 2.0, rect.w, rect.h);
        self.fill_rounded_rect(
            shadow_rect,
            radius + 1.0,
            ColorRgba::rgba(0, 0, 0, shadow_alpha),
        );
        self.fill_rounded_rect(rect, radius, bg);
        self.stroke_rounded_rect(rect, radius, 1.0, border);
    }

    /// Draws a rounded card with a smooth 3-stop horizontal-diagonal linear gradient.
    pub fn fill_gradient_rounded_rect(
        &mut self,
        rect: Rect,
        radius: f32,
        c0: ColorRgba,
        c1: ColorRgba,
        c2: ColorRgba,
    ) {
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: d2d_color(c0),
            },
            D2D1_GRADIENT_STOP {
                position: 0.65,
                color: d2d_color(c1),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: d2d_color(c2),
            },
        ];
        // SAFETY: Valid D2D context and gradient stops.
        unsafe {
            let Ok(collection) = ID2D1RenderTarget::CreateGradientStopCollection(
                self.ctx,
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) else {
                self.fill_rounded_rect(rect, radius, c0);
                return;
            };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: D2D_POINT_2F {
                    X: rect.x,
                    Y: rect.y,
                },
                endPoint: D2D_POINT_2F {
                    X: rect.right(),
                    Y: rect.y + rect.h * 0.55,
                },
            };
            if let Ok(brush) = self
                .ctx
                .CreateLinearGradientBrush(&props, None, &collection)
            {
                let rr = D2D1_ROUNDED_RECT {
                    rect: to_d2d_rect(rect),
                    radiusX: radius,
                    radiusY: radius,
                };
                self.ctx.FillRoundedRectangle(&rr, &brush);
            }
        }
    }

    pub fn draw_line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, stroke: f32, color: ColorRgba) {
        if let Some(b) = self.brush(color) {
            unsafe {
                self.ctx.DrawLine(
                    D2D_POINT_2F { X: x1, Y: y1 },
                    D2D_POINT_2F { X: x2, Y: y2 },
                    &b,
                    stroke,
                    None,
                );
            }
        }
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: ColorRgba) {
        if let Some(b) = self.brush(color) {
            let el = D2D1_ELLIPSE {
                point: D2D_POINT_2F { X: cx, Y: cy },
                radiusX: r,
                radiusY: r,
            };
            unsafe {
                self.ctx.FillEllipse(&el, &b);
            }
        }
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, stroke: f32, color: ColorRgba) {
        if let Some(b) = self.brush(color) {
            let el = D2D1_ELLIPSE {
                point: D2D_POINT_2F { X: cx, Y: cy },
                radiusX: r,
                radiusY: r,
            };
            unsafe {
                self.ctx.DrawEllipse(&el, &b, stroke, None);
            }
        }
    }

    /// Renders a rounded horizontal progress bar.
    pub fn draw_linear_progress(
        &mut self,
        rect: Rect,
        fraction: f32,
        track: ColorRgba,
        fill: ColorRgba,
    ) {
        let r = (rect.h * 0.5).min(4.0);
        self.fill_rounded_rect(rect, r, track);
        let f = fraction.clamp(0.0, 1.0);
        if f > 0.005 {
            let fw = (rect.w * f).max(rect.h.min(rect.w));
            self.fill_rounded_rect(Rect::new(rect.x, rect.y, fw, rect.h), r, fill);
        }
    }

    /// Renders a smooth circular ring progress indicator (0.0..=1.0).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_ring_progress(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke: f32,
        fraction: f32,
        track: ColorRgba,
        fill: ColorRgba,
    ) {
        self.stroke_circle(cx, cy, radius, stroke, track);
        let f = fraction.clamp(0.0, 1.0);
        if f <= 0.001 {
            return;
        }
        let segments = 32usize;
        let sweep = f * std::f32::consts::TAU;
        let steps = ((segments as f32 * f).ceil() as usize).max(2);
        let start_angle = -std::f32::consts::FRAC_PI_2;
        if let (Some(brush), Some(style), Ok(geo)) =
            (self.brush(fill), self.round_stroke(), unsafe {
                self.factory.CreatePathGeometry()
            })
        {
            unsafe {
                if let Ok(sink) = geo.Open() {
                    let p0 = D2D_POINT_2F {
                        X: cx + radius * start_angle.cos(),
                        Y: cy + radius * start_angle.sin(),
                    };
                    sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
                    for i in 1..=steps {
                        let a = start_angle + sweep * (i as f32 / steps as f32);
                        sink.AddLine(D2D_POINT_2F {
                            X: cx + radius * a.cos(),
                            Y: cy + radius * a.sin(),
                        });
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    if sink.Close().is_ok() {
                        self.ctx.DrawGeometry(&geo, &brush, stroke, &style);
                    }
                }
            }
        }
    }

    /// Draws an anti-aliased live area + line telemetry chart (e.g., CPU/RAM/GPU/DEF history).
    pub fn draw_area_chart(
        &mut self,
        rect: Rect,
        samples: &[f32],
        max_val: f32,
        line_color: ColorRgba,
        grid_color: ColorRgba,
    ) {
        if rect.w < 4.0 || rect.h < 4.0 {
            return;
        }
        // Subtle 50% horizontal guide line
        self.draw_line(
            rect.x,
            rect.y + rect.h * 0.5,
            rect.right(),
            rect.y + rect.h * 0.5,
            1.0,
            grid_color,
        );
        if samples.len() < 2 {
            return;
        }
        let max_v = max_val.max(0.001);
        let n = samples.len();
        let dx = rect.w / (n - 1) as f32;

        let pts: Vec<D2D_POINT_2F> = samples
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let norm = (v / max_v).clamp(0.0, 1.0);
                D2D_POINT_2F {
                    X: rect.x + i as f32 * dx,
                    Y: rect.bottom() - norm * (rect.h - 2.0) - 1.0,
                }
            })
            .collect();

        // Filled translucent area
        if let (Some(fill_brush), Ok(area_geo)) = (self.brush(line_color.with_alpha(44)), unsafe {
            self.factory.CreatePathGeometry()
        }) {
            unsafe {
                if let Ok(sink) = area_geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            X: pts[0].X,
                            Y: rect.bottom(),
                        },
                        D2D1_FIGURE_BEGIN_FILLED,
                    );
                    for p in &pts {
                        sink.AddLine(*p);
                    }
                    sink.AddLine(D2D_POINT_2F {
                        X: pts[n - 1].X,
                        Y: rect.bottom(),
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    if sink.Close().is_ok() {
                        self.ctx.FillGeometry(&area_geo, &fill_brush, None);
                    }
                }
            }
        }

        // Crisp stroke polyline with slight Catmull-like smoothing
        if let (Some(line_brush), Some(style), Ok(line_geo)) =
            (self.brush(line_color), self.round_stroke(), unsafe {
                self.factory.CreatePathGeometry()
            })
        {
            unsafe {
                if let Ok(sink) = line_geo.Open() {
                    sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_HOLLOW);
                    for i in 1..n {
                        let prev = pts[i - 1];
                        let cur = pts[i];
                        let mx = (prev.X + cur.X) * 0.5;
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: D2D_POINT_2F { X: mx, Y: prev.Y },
                            point2: D2D_POINT_2F { X: mx, Y: cur.Y },
                            point3: cur,
                        });
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    if sink.Close().is_ok() {
                        self.ctx.DrawGeometry(&line_geo, &line_brush, 1.8, &style);
                    }
                }
            }
        }
    }

    pub fn draw_text(
        &mut self,
        text: &str,
        rect: Rect,
        size: f32,
        weight: FontWeight,
        color: ColorRgba,
        align: TextAlign,
    ) {
        self.draw_text_ex(text, rect, size, weight, color, align, false, true);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_ex(
        &mut self,
        text: &str,
        rect: Rect,
        size: f32,
        weight: FontWeight,
        color: ColorRgba,
        align: TextAlign,
        wrap: bool,
        vcenter: bool,
    ) {
        if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 {
            return;
        }
        let Some(fmt) = self
            .formats
            .get_or_create(self.dwrite, size, weight, align, wrap, vcenter)
        else {
            return;
        };
        let Some(brush) = self.brush(color) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        let rc = to_d2d_rect(rect);
        unsafe {
            self.ctx.DrawText(
                &wide,
                &fmt,
                &rc,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub fn draw_icon(&mut self, icon: IconKind, rect: Rect, color: ColorRgba) {
        draw_icon(self, icon, rect, color);
    }

    /// Draws an in-memory top-down 32bpp BGRA image scaled aspect-fit inside `dst`.
    pub fn draw_bgra_image(&mut self, bgra: &[u8], img_w: u32, img_h: u32, dst: Rect) {
        if img_w == 0
            || img_h == 0
            || dst.w <= 2.0
            || dst.h <= 2.0
            || bgra.len() < (img_w as usize * img_h as usize * 4)
        {
            return;
        }
        use windows::Win32::Graphics::Direct2D::Common::{
            D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT,
        };
        use windows::Win32::Graphics::Direct2D::{
            D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_LINEAR,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let Ok(bmp) = (unsafe {
            self.ctx.CreateBitmap(
                D2D_SIZE_U {
                    width: img_w,
                    height: img_h,
                },
                Some(bgra.as_ptr() as *const std::ffi::c_void),
                img_w * 4,
                &props,
            )
        }) else {
            return;
        };

        let sx = dst.w / img_w as f32;
        let sy = dst.h / img_h as f32;
        let scale = sx.min(sy);
        let draw_w = img_w as f32 * scale;
        let draw_h = img_h as f32 * scale;
        let dx = dst.x + (dst.w - draw_w) * 0.5;
        let dy = dst.y + (dst.h - draw_h) * 0.5;
        let target_rc = to_d2d_rect(Rect::new(dx, dy, draw_w, draw_h));
        unsafe {
            self.ctx.DrawBitmap(
                &bmp,
                Some(&target_rc),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
    }
}

#[inline]
pub(crate) fn to_d2d_rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.x + r.w,
        bottom: r.y + r.h,
    }
}
