//! Turns the commands of a [`Scene`] into Direct2D calls.

use std::collections::HashMap;
use std::rc::Rc;

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::{Interface, Result};
use windows_numerics::{Matrix3x2, Vector2};

use crate::geometry::{Point, Rect};
use crate::gpu::d2d_factory;
use crate::path::{Segment, parse};
use crate::scene::{Brushed, Color, Command, Fill, Picture, Scene, Stroke};
use crate::text::TextEngine;

pub(crate) fn color_f(color: Color) -> D2D1_COLOR_F {
    let [a, r, g, b] = color.channels().map(|c| f32::from(c) / 255.0);
    D2D1_COLOR_F { r, g, b, a }
}

pub(crate) fn rect_f(r: &Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}

fn vec2(p: Point) -> Vector2 {
    Vector2 { x: p.x, y: p.y }
}

struct Uploaded {
    bitmap: ID2D1Bitmap,
    /// Keeps the picture alive, so its id cannot be reused by accident and unused ones can be told apart.
    picture: Rc<Picture>,
}

/// Device-dependent resources of one render target.
pub(crate) struct Painter {
    target: ID2D1RenderTarget,
    text: Rc<TextEngine>,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    dashed: HashMap<(u32, u32, bool), ID2D1StrokeStyle>,
    paths: HashMap<usize, ID2D1PathGeometry>,
    pictures: HashMap<u64, Uploaded>,
}

fn stroke_style(round: bool, dash: Option<(f32, f32)>) -> Result<ID2D1StrokeStyle> {
    let cap = if round { D2D1_CAP_STYLE_ROUND } else { D2D1_CAP_STYLE_FLAT };
    let properties = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: cap,
        endCap: cap,
        dashCap: cap,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 10.0,
        dashStyle: if dash.is_some() { D2D1_DASH_STYLE_CUSTOM } else { D2D1_DASH_STYLE_SOLID },
        dashOffset: 0.0,
    };
    let dashes = dash.map(|(on, off)| [on, off]);
    let factory: ID2D1Factory = d2d_factory()?.cast()?;
    // SAFETY: the properties and dashes live during the call.
    unsafe { factory.CreateStrokeStyle(&properties, dashes.as_ref().map(|d| d.as_slice())) }
}

impl Painter {
    pub fn new(target: ID2D1RenderTarget, text: Rc<TextEngine>) -> Result<Self> {
        // SAFETY: plain COM calls on a live target.
        unsafe {
            // Text sits on see-through and animated surfaces, where ClearType would show colored edges.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = target.CreateSolidColorBrush(&color_f(Color::BLACK), None)?;
            Ok(Self {
                target,
                text,
                brush,
                round: stroke_style(true, None)?,
                dashed: HashMap::new(),
                paths: HashMap::new(),
                pictures: HashMap::new(),
            })
        }
    }

    /// Draws everything that touches `area`. The caller has begun drawing and handles `EndDraw`.
    pub fn draw(&mut self, scene: &Scene, area: &Rect, clear: Color) -> Result<()> {
        // SAFETY (whole block): the target is between BeginDraw and EndDraw, every pointer refers to a local that
        // outlives its call, and each push is matched by a pop below.
        unsafe {
            self.target.PushAxisAlignedClip(&rect_f(area), D2D1_ANTIALIAS_MODE_ALIASED);
            self.target.Clear(Some(&color_f(clear)));
            let mut layers: Vec<bool> = Vec::new();
            let mut outcome = Ok(());
            for item in &scene.items {
                let step = match &item.command {
                    Command::PushClip { rect, radius } => {
                        let layer = *radius > 0.0 && rect.intersects(area);
                        layers.push(layer);
                        if layer {
                            self.push_rounded_clip(rect, *radius)
                        } else {
                            self.target.PushAxisAlignedClip(&rect_f(rect), D2D1_ANTIALIAS_MODE_ALIASED);
                            Ok(())
                        }
                    }
                    Command::PopClip => {
                        match layers.pop() {
                            Some(true) => self.target.PopLayer(),
                            Some(false) => self.target.PopAxisAlignedClip(),
                            None => {}
                        }
                        Ok(())
                    }
                    command if item.visible.intersects(area) => self.command(command),
                    _ => Ok(()),
                };
                if step.is_err() && outcome.is_ok() {
                    // Keep going, so that pushes and pops stay balanced. The first error is reported.
                    outcome = step;
                }
            }
            while let Some(layer) = layers.pop() {
                if layer { self.target.PopLayer() } else { self.target.PopAxisAlignedClip() }
            }
            self.target.PopAxisAlignedClip();
            if self.pictures.len() > 1 {
                self.pictures.retain(|_, p| Rc::strong_count(&p.picture) > 1);
            }
            outcome
        }
    }

    fn solid(&self, color: Color) -> &ID2D1SolidColorBrush {
        // SAFETY: changing the color only affects drawing calls that follow.
        unsafe { self.brush.SetColor(&color_f(color)) };
        &self.brush
    }

    unsafe fn push_rounded_clip(&self, rect: &Rect, radius: f32) -> Result<()> {
        // SAFETY: see `draw`.
        unsafe {
            let factory: ID2D1Factory = d2d_factory()?.cast()?;
            let shape = factory.CreateRoundedRectangleGeometry(&rounded(rect, radius))?;
            let mut parameters = D2D1_LAYER_PARAMETERS {
                contentBounds: rect_f(rect),
                geometricMask: std::mem::ManuallyDrop::new(Some(shape.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            self.target.PushLayer(&parameters, None::<&ID2D1Layer>);
            std::mem::ManuallyDrop::drop(&mut parameters.geometricMask);
            Ok(())
        }
    }

    /// Limits drawing to everything outside of the areas. Without soft edges, so that nothing shines through.
    unsafe fn push_outside(&self, areas: &[(Rect, bool)]) -> Result<()> {
        // SAFETY: see `draw`; the sink is closed before its geometry is used.
        unsafe {
            let factory: ID2D1Factory = d2d_factory()?.cast()?;
            let mut shapes: Vec<Option<ID2D1Geometry>> = Vec::with_capacity(areas.len());
            for (rect, ellipse) in areas {
                shapes.push(Some(if *ellipse {
                    let (x, y) = (rect.w / 2.0, rect.h / 2.0);
                    let shape = D2D1_ELLIPSE { point: vec2(rect.center()), radiusX: x, radiusY: y };
                    factory.CreateEllipseGeometry(&shape)?.cast()?
                } else {
                    factory.CreateRectangleGeometry(&rect_f(rect))?.cast()?
                }));
            }
            let group = factory.CreateGeometryGroup(D2D1_FILL_MODE_WINDING, &shapes)?;
            let all = factory.CreateRectangleGeometry(&rect_f(&Rect::EVERYTHING))?;
            let rest = factory.CreatePathGeometry()?;
            let sink = rest.Open()?;
            all.CombineWithGeometry(&group, D2D1_COMBINE_MODE_EXCLUDE, None, 0.1, &sink)?;
            sink.Close()?;
            let mut parameters = D2D1_LAYER_PARAMETERS {
                contentBounds: rect_f(&Rect::EVERYTHING),
                geometricMask: std::mem::ManuallyDrop::new(Some(rest.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            self.target.PushLayer(&parameters, None::<&ID2D1Layer>);
            std::mem::ManuallyDrop::drop(&mut parameters.geometricMask);
            Ok(())
        }
    }

    unsafe fn fill_brushed(&self, shape: &Brushed, brush: &ID2D1BitmapBrush) -> Result<()> {
        // SAFETY: see `draw`.
        unsafe {
            match shape {
                Brushed::Stroke { points, width } if points.len() > 1 => {
                    self.target.DrawGeometry(&curve(points, false, None, false)?, brush, *width, &self.round);
                }
                Brushed::Stroke { .. } => {}
                Brushed::Ellipse(rect) => {
                    let (x, y) = (rect.w / 2.0, rect.h / 2.0);
                    let shape = D2D1_ELLIPSE { point: vec2(rect.center()), radiusX: x, radiusY: y };
                    self.target.FillEllipse(&shape, brush);
                }
                Brushed::Rect(rect) => self.target.FillRectangle(&rect_f(rect), brush),
            }
            Ok(())
        }
    }

    unsafe fn command(&mut self, command: &Command) -> Result<()> {
        // SAFETY: see `draw`.
        unsafe {
            match command {
                Command::Box { rect, radius, fill, border } => {
                    let radius = radius.min(rect.w / 2.0).min(rect.h / 2.0);
                    match fill {
                        Fill::Solid(color) if color.alpha() > 0.0 => {
                            let brush = self.solid(*color);
                            if radius > 0.0 {
                                self.target.FillRoundedRectangle(&rounded(rect, radius), brush);
                            } else {
                                self.target.FillRectangle(&rect_f(rect), brush);
                            }
                        }
                        Fill::Solid(_) => {}
                        Fill::Gradient { from, to, stops } => {
                            let brush = self.gradient(rect, *from, *to, stops)?;
                            self.target.FillRoundedRectangle(&rounded(rect, radius), &brush);
                        }
                    }
                    if let Some((width, color)) = border {
                        // Inside the edge, so that neighbours with and without a border line up.
                        let inner = rect.inset(width / 2.0);
                        let shape = rounded(&inner, (radius - width / 2.0).max(0.0));
                        self.target.DrawRoundedRectangle(&shape, self.solid(*color), *width, None::<&ID2D1StrokeStyle>);
                    }
                }
                Command::Shadow { rect, radius, size, color } => {
                    // Stacked see-through outlines. Looks like a blur and needs no off-screen surface.
                    const STEPS: i32 = 8;
                    for step in 0..STEPS {
                        let share = (step as f32 + 0.5) / STEPS as f32;
                        let grow = size * (1.0 - share);
                        let shape = rounded(&rect.outset(grow).offset(0.0, size * 0.25), radius + grow);
                        self.target
                            .FillRoundedRectangle(&shape, self.solid(color.fade(share * share / STEPS as f32 * 2.0)));
                    }
                }
                Command::Ellipse { rect, fill, border } => {
                    let shape = |inset: f32| D2D1_ELLIPSE {
                        point: vec2(rect.center()),
                        radiusX: (rect.w / 2.0 - inset).max(0.0),
                        radiusY: (rect.h / 2.0 - inset).max(0.0),
                    };
                    if fill.alpha() > 0.0 {
                        self.target.FillEllipse(&shape(0.0), self.solid(*fill));
                    }
                    if let Some((width, color)) = border {
                        let shape = shape(width / 2.0);
                        self.target.DrawEllipse(&shape, self.solid(*color), *width, None::<&ID2D1StrokeStyle>);
                    }
                }
                Command::Line { from, to, color, stroke } => {
                    let style = self.stroke(stroke)?;
                    self.target.DrawLine(vec2(*from), vec2(*to), self.solid(*color), stroke.width, style.as_ref());
                }
                Command::Arc { center, radius, start, sweep, width, color } => {
                    let sweep = sweep.clamp(-1.0, 1.0);
                    if sweep.abs() > 0.998 {
                        let ring = D2D1_ELLIPSE { point: vec2(*center), radiusX: *radius, radiusY: *radius };
                        self.target.DrawEllipse(&ring, self.solid(*color), *width, None::<&ID2D1StrokeStyle>);
                    } else if sweep != 0.0 {
                        let at = |turn: f32| {
                            let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
                            Vector2 { x: center.x + radius * sin, y: center.y - radius * cos }
                        };
                        let geometry = d2d_factory()?.cast::<ID2D1Factory>()?.CreatePathGeometry()?;
                        let sink = geometry.Open()?;
                        sink.BeginFigure(at(*start), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddArc(&D2D1_ARC_SEGMENT {
                            point: at(start + sweep),
                            size: D2D_SIZE_F { width: *radius, height: *radius },
                            rotationAngle: 0.0,
                            sweepDirection: if sweep > 0.0 {
                                D2D1_SWEEP_DIRECTION_CLOCKWISE
                            } else {
                                D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                            },
                            arcSize: if sweep.abs() > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                        });
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        sink.Close()?;
                        self.target.DrawGeometry(&geometry, self.solid(*color), *width, &self.round);
                    }
                }
                Command::Curve { points, smooth, color, width, area, closed } if points.len() > 1 => {
                    if let Some((base, fill)) = area.filter(|a| a.1.alpha() > 0.0) {
                        let base = (!closed).then_some(base);
                        self.target.FillGeometry(
                            &curve(points, *smooth, base, true)?,
                            self.solid(fill),
                            None::<&ID2D1Brush>,
                        );
                    }
                    if *width > 0.0 && color.alpha() > 0.0 {
                        let line = curve(points, *smooth, None, *closed)?;
                        self.target.DrawGeometry(&line, self.solid(*color), *width, &self.round);
                    }
                }
                Command::Text { rect, text, style, color } => {
                    let layout = self.text.layout(text, style, rect.w, rect.h)?;
                    self.target.DrawTextLayout(
                        Vector2 { x: rect.x, y: rect.y },
                        &layout,
                        self.solid(*color),
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
                Command::Path { rect, view, data, fill, stroke } => {
                    let scale = rect.w.min(rect.h) / view;
                    let geometry = match self.paths.get(&(data.as_ptr() as usize)) {
                        Some(geometry) => geometry.clone(),
                        None => {
                            let geometry = path_geometry(data)?;
                            self.paths.insert(data.as_ptr() as usize, geometry.clone());
                            geometry
                        }
                    };
                    let mut before = Matrix3x2::default();
                    self.target.GetTransform(&mut before);
                    let place = Matrix3x2 { m11: scale, m12: 0.0, m21: 0.0, m22: scale, m31: rect.x, m32: rect.y };
                    self.target.SetTransform(&multiply(&place, &before));
                    if let Some(color) = fill {
                        self.target.FillGeometry(&geometry, self.solid(*color), None::<&ID2D1Brush>);
                    }
                    if let Some((width, color)) = stroke {
                        self.target.DrawGeometry(&geometry, self.solid(*color), width / scale, &self.round);
                    }
                    self.target.SetTransform(&before);
                }
                Command::Picture { rect, picture, source, smooth, opacity } => {
                    let bitmap = self.upload(picture)?;
                    self.target.DrawBitmap(
                        &bitmap,
                        Some(&rect_f(rect)),
                        *opacity,
                        if *smooth {
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR
                        } else {
                            D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR
                        },
                        Some(&rect_f(source)),
                    );
                }
                Command::Brushed { shape, picture, origin, scale, smooth, keep } => {
                    let bitmap = self.upload(picture)?;
                    let mode = if *smooth {
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR
                    } else {
                        D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR
                    };
                    let look = D2D1_BITMAP_BRUSH_PROPERTIES {
                        extendModeX: D2D1_EXTEND_MODE_CLAMP,
                        extendModeY: D2D1_EXTEND_MODE_CLAMP,
                        interpolationMode: mode,
                    };
                    let transform =
                        Matrix3x2 { m11: *scale, m12: 0.0, m21: 0.0, m22: *scale, m31: origin.x, m32: origin.y };
                    let place = D2D1_BRUSH_PROPERTIES { opacity: 1.0, transform };
                    let brush = self.target.CreateBitmapBrush(&bitmap, Some(&look), Some(&place))?;
                    if !keep.is_empty() {
                        self.push_outside(keep)?;
                    }
                    let drawn = self.fill_brushed(shape, &brush);
                    if !keep.is_empty() {
                        self.target.PopLayer();
                    }
                    drawn?;
                }
                Command::Curve { .. } | Command::PushClip { .. } | Command::PopClip => {}
            }
            Ok(())
        }
    }

    fn stroke(&mut self, stroke: &Stroke) -> Result<Option<ID2D1StrokeStyle>> {
        if stroke.dash.0 <= 0.0 {
            return Ok(stroke.round.then(|| self.round.clone()));
        }
        let key = (stroke.dash.0.to_bits(), stroke.dash.1.to_bits(), stroke.round);
        if let Some(style) = self.dashed.get(&key) {
            return Ok(Some(style.clone()));
        }
        let style = stroke_style(stroke.round, Some(stroke.dash))?;
        self.dashed.insert(key, style.clone());
        Ok(Some(style))
    }

    unsafe fn gradient(
        &self,
        rect: &Rect,
        from: (f32, f32),
        to: (f32, f32),
        stops: &[(f32, Color); 3],
    ) -> Result<ID2D1LinearGradientBrush> {
        let stops = stops.map(|(position, color)| D2D1_GRADIENT_STOP { position, color: color_f(color) });
        let at = |p: (f32, f32)| Vector2 { x: rect.x + rect.w * p.0, y: rect.y + rect.h * p.1 };
        // SAFETY: see `draw`.
        unsafe {
            let stops = self.target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let line = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: at(from), endPoint: at(to) };
            self.target.CreateLinearGradientBrush(&line, None, &stops)
        }
    }

    unsafe fn upload(&mut self, picture: &Rc<Picture>) -> Result<ID2D1Bitmap> {
        if let Some(found) = self.pictures.get(&picture.id) {
            return Ok(found.bitmap.clone());
        }
        let properties = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U { width: picture.width, height: picture.height };
        // SAFETY: `Picture::new` checked that the buffer holds `width * 4 * height` bytes.
        let bitmap = unsafe {
            self.target.CreateBitmap(
                size,
                Some((*picture.pixels).as_ref().as_ptr().cast()),
                picture.width * 4,
                &properties,
            )
        }?;
        self.pictures.insert(picture.id, Uploaded { bitmap: bitmap.clone(), picture: picture.clone() });
        Ok(bitmap)
    }
}

fn rounded(rect: &Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: rect_f(rect), radiusX: radius, radiusY: radius }
}

fn multiply(a: &Matrix3x2, b: &Matrix3x2) -> Matrix3x2 {
    Matrix3x2 {
        m11: a.m11 * b.m11 + a.m12 * b.m21,
        m12: a.m11 * b.m12 + a.m12 * b.m22,
        m21: a.m21 * b.m11 + a.m22 * b.m21,
        m22: a.m21 * b.m12 + a.m22 * b.m22,
        m31: a.m31 * b.m11 + a.m32 * b.m21 + b.m31,
        m32: a.m31 * b.m12 + a.m32 * b.m22 + b.m32,
    }
}

/// With `base`, the shape also goes down to that height, for filled charts.
fn curve(points: &[Point], smooth: bool, base: Option<f32>, closed: bool) -> Result<ID2D1PathGeometry> {
    // SAFETY: the sink is closed before the geometry is used, and the slice has at least two points.
    unsafe {
        let geometry = d2d_factory()?.cast::<ID2D1Factory>()?.CreatePathGeometry()?;
        let sink = geometry.Open()?;
        let (first, last) = (points[0], points[points.len() - 1]);
        let begin = if closed { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW };
        match base {
            Some(base) => {
                sink.BeginFigure(Vector2 { x: first.x, y: base }, begin);
                sink.AddLine(vec2(first));
            }
            None => sink.BeginFigure(vec2(first), begin),
        }
        if smooth {
            for (index, pair) in points.windows(2).enumerate() {
                let third = (pair[1].x - pair[0].x) / 3.0;
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: Vector2 { x: pair[0].x + third, y: pair[0].y + third * slope(points, index) },
                    point2: Vector2 { x: pair[1].x - third, y: pair[1].y - third * slope(points, index + 1) },
                    point3: vec2(pair[1]),
                });
            }
        } else {
            for p in &points[1..] {
                sink.AddLine(vec2(*p));
            }
        }
        if let Some(base) = base {
            sink.AddLine(Vector2 { x: last.x, y: base });
        }
        sink.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
        sink.Close()?;
        Ok(geometry)
    }
}

/// Slope of a smooth curve at a sample, for x that only grows. It is level at peaks and limited elsewhere, so that the
/// curve never shows more or less than was measured (Fritsch-Carlson).
fn slope(points: &[Point], at: usize) -> f32 {
    let between = |a: Point, b: Point| {
        if b.x > a.x { (b.y - a.y) / (b.x - a.x) } else { 0.0 }
    };
    let before = at.checked_sub(1).map(|i| between(points[i], points[at]));
    let after = points.get(at + 1).map(|p| between(points[at], *p));
    match (before, after) {
        (Some(a), Some(b)) if a * b <= 0.0 => 0.0,
        (Some(a), Some(b)) => 2.0 * a * b / (a + b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => 0.0,
    }
}

fn path_geometry(data: &str) -> Result<ID2D1PathGeometry> {
    // SAFETY: figures are begun before segments are added and ended before the sink is closed.
    unsafe {
        let geometry = d2d_factory()?.cast::<ID2D1Factory>()?.CreatePathGeometry()?;
        let sink = geometry.Open()?;
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        let mut open = false;
        let mut at = Vector2 { x: 0.0, y: 0.0 };
        for segment in parse(data) {
            if !open && !matches!(segment, Segment::Move(_) | Segment::Close) {
                sink.BeginFigure(at, D2D1_FIGURE_BEGIN_FILLED);
                open = true;
            }
            match segment {
                Segment::Move(p) => {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    }
                    at = vec2(p);
                    sink.BeginFigure(at, D2D1_FIGURE_BEGIN_FILLED);
                    open = true;
                }
                Segment::Line(p) => sink.AddLine(vec2(p)),
                Segment::Cubic(a, b, c) => {
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: vec2(a), point2: vec2(b), point3: vec2(c) })
                }
                Segment::Quadratic(a, b) => {
                    sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: vec2(a), point2: vec2(b) })
                }
                Segment::Arc { to, radius, rotation, large, clockwise } => sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: vec2(to),
                    size: D2D_SIZE_F { width: radius.0, height: radius.1 },
                    rotationAngle: rotation,
                    sweepDirection: if clockwise {
                        D2D1_SWEEP_DIRECTION_CLOCKWISE
                    } else {
                        D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                    },
                    arcSize: if large { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                }),
                Segment::Close => {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                    }
                }
            }
        }
        if open {
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        sink.Close()?;
        Ok(geometry)
    }
}
