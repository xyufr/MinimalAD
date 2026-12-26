//! The drawing commands of one frame, and what changed since the frame before.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::geometry::{Point, Rect, pt, rect};
use crate::text::TextStyle;

/// `0xAARRGGBB`, not premultiplied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Color(pub u32);

impl Color {
    pub const TRANSPARENT: Color = Color(0);
    pub const WHITE: Color = Color(0xFFFF_FFFF);
    pub const BLACK: Color = Color(0xFF00_0000);

    /// Opaque color from `0xRRGGBB`.
    pub const fn rgb(rgb: u32) -> Self {
        Color(0xFF00_0000 | rgb)
    }

    pub fn alpha(self) -> f32 {
        (self.0 >> 24) as f32 / 255.0
    }

    pub fn channels(self) -> [u8; 4] {
        self.0.to_be_bytes()
    }

    /// Same color with its opacity multiplied.
    pub fn fade(self, by: f32) -> Self {
        let alpha = ((self.0 >> 24) as f32 * by.clamp(0.0, 1.0)).round() as u32;
        Color(self.0 & 0x00FF_FFFF | alpha << 24)
    }

    /// Between this color (0) and `other` (1).
    pub fn mix(self, other: Color, amount: f32) -> Self {
        let amount = amount.clamp(0.0, 1.0);
        let (a, b) = (self.channels(), other.channels());
        let mut out = [0; 4];
        for i in 0..4 {
            out[i] = (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * amount).round() as u8;
        }
        Color(u32::from_be_bytes(out))
    }

    /// Relative luminance, 0 to 1 (WCAG).
    pub fn luminance(self) -> f32 {
        let [_, r, g, b] = self.channels().map(|c| {
            let c = f32::from(c) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// WCAG contrast ratio, 1 to 21.
    pub fn contrast(self, other: Color) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fill {
    Solid(Color),
    /// Linear gradient between two points given as shares of the shape's rectangle.
    Gradient {
        from: (f32, f32),
        to: (f32, f32),
        stops: [(f32, Color); 3],
    },
}

impl From<Color> for Fill {
    fn from(color: Color) -> Self {
        Fill::Solid(color)
    }
}

/// Memory that a picture can use without a copy of its own.
pub type SharedPixels = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// Pixels for [`Scene::picture`]: premultiplied BGRA. Uploaded to the GPU once and kept while in use.
pub struct Picture {
    pub(crate) id: u64,
    pub width: u32,
    pub height: u32,
    pub(crate) pixels: SharedPixels,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}: {} x {})", self.id, self.width, self.height)
    }
}

impl Picture {
    /// `pixels` holds `width * height * 4` bytes, premultiplied BGRA.
    pub fn new(width: u32, height: u32, pixels: Arc<[u8]>) -> Option<Rc<Self>> {
        Self::shared(width, height, Arc::new(pixels))
    }

    /// Like [`Picture::new`], for big pictures that somebody else holds already.
    pub fn shared(width: u32, height: u32, pixels: SharedPixels) -> Option<Rc<Self>> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        (expected > 0 && (*pixels).as_ref().len() == expected)
            .then(|| Rc::new(Self { id: NEXT.fetch_add(1, Ordering::Relaxed), width, height, pixels }))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub round: bool,
    /// Dash and gap length in multiples of the width. Zero means solid.
    pub dash: (f32, f32),
}

/// A shape that is filled with a picture, see [`Scene::brushed`].
#[derive(Clone, Debug, PartialEq)]
pub enum Brushed {
    /// A line with round ends through the points.
    Stroke {
        points: Rc<[Point]>,
        width: f32,
    },
    Ellipse(Rect),
    Rect(Rect),
}

impl Brushed {
    fn bounds(&self) -> Rect {
        match self {
            Brushed::Stroke { points, width } => bounds_of(points).outset(width / 2.0 + 1.0),
            Brushed::Ellipse(rect) | Brushed::Rect(rect) => rect.outset(1.0),
        }
    }
}

fn bounds_of(points: &[Point]) -> Rect {
    let Some(first) = points.first() else { return Rect::EMPTY };
    let (mut low, mut high) = (*first, *first);
    for p in points {
        low = pt(low.x.min(p.x), low.y.min(p.y));
        high = pt(high.x.max(p.x), high.y.max(p.y));
    }
    rect(low.x, low.y, high.x - low.x, high.y - low.y)
}

#[derive(Clone, Debug)]
pub(crate) enum Command {
    Box {
        rect: Rect,
        radius: f32,
        fill: Fill,
        border: Option<(f32, Color)>,
    },
    Shadow {
        rect: Rect,
        radius: f32,
        size: f32,
        color: Color,
    },
    Ellipse {
        rect: Rect,
        fill: Color,
        border: Option<(f32, Color)>,
    },
    Line {
        from: Point,
        to: Point,
        color: Color,
        stroke: Stroke,
    },
    Arc {
        center: Point,
        radius: f32,
        start: f32,
        sweep: f32,
        width: f32,
        color: Color,
    },
    /// A curve through the points. `area` also fills down to this y with the given color.
    Curve {
        points: Rc<[Point]>,
        smooth: bool,
        color: Color,
        width: f32,
        area: Option<(f32, Color)>,
        closed: bool,
    },
    Text {
        rect: Rect,
        text: Rc<str>,
        style: TextStyle,
        color: Color,
    },
    /// SVG path data in a `view` x `view` box, scaled into `rect`.
    Path {
        rect: Rect,
        view: f32,
        data: &'static str,
        fill: Option<Color>,
        stroke: Option<(f32, Color)>,
    },
    Picture {
        rect: Rect,
        picture: Rc<Picture>,
        source: Rect,
        smooth: bool,
        opacity: f32,
    },
    Brushed {
        shape: Brushed,
        picture: Rc<Picture>,
        origin: Point,
        scale: f32,
        smooth: bool,
        keep: Rc<[(Rect, bool)]>,
    },
    PushClip {
        rect: Rect,
        radius: f32,
    },
    PopClip,
}

impl PartialEq for Command {
    fn eq(&self, other: &Self) -> bool {
        use Command::*;
        match (self, other) {
            (Box { rect, radius, fill, border }, Box { rect: r2, radius: d2, fill: f2, border: b2 }) => {
                rect == r2 && radius == d2 && fill == f2 && border == b2
            }
            (Shadow { rect, radius, size, color }, Shadow { rect: r, radius: d, size: s, color: c }) => {
                rect == r && radius == d && size == s && color == c
            }
            (Ellipse { rect, fill, border }, Ellipse { rect: r, fill: f, border: b }) => {
                rect == r && fill == f && border == b
            }
            (Line { from, to, color, stroke }, Line { from: f, to: t, color: c, stroke: s }) => {
                from == f && to == t && color == c && stroke == s
            }
            (
                Arc { center, radius, start, sweep, width, color },
                Arc { center: a, radius: b, start: c, sweep: d, width: e, color: f },
            ) => center == a && radius == b && start == c && sweep == d && width == e && color == f,
            (
                Curve { points, smooth, color, width, area, closed },
                Curve { points: a, smooth: b, color: c, width: d, area: e, closed: f },
            ) => smooth == b && color == c && width == d && area == e && closed == f && points == a,
            (Text { rect, text, style, color }, Text { rect: a, text: b, style: c, color: d }) => {
                rect == a && color == d && style == c && text == b
            }
            (Path { rect, view, data, fill, stroke }, Path { rect: a, view: b, data: c, fill: d, stroke: e }) => {
                rect == a && view == b && std::ptr::eq(*data, *c) && fill == d && stroke == e
            }
            (
                Picture { rect, picture, source, smooth, opacity },
                Picture { rect: a, picture: b, source: c, smooth: d, opacity: e },
            ) => rect == a && picture.id == b.id && source == c && smooth == d && opacity == e,
            (
                Brushed { shape, picture, origin, scale, smooth, keep },
                Brushed { shape: a, picture: b, origin: c, scale: d, smooth: e, keep: f },
            ) => shape == a && picture.id == b.id && origin == c && scale == d && smooth == e && keep == f,
            (PushClip { rect, radius }, PushClip { rect: a, radius: b }) => rect == a && radius == b,
            (PopClip, PopClip) => true,
            _ => false,
        }
    }
}

impl Command {
    /// Everything this command can touch, a little generously because of anti-aliasing.
    fn bounds(&self) -> Rect {
        match self {
            Command::Box { rect, border, .. } => rect.outset(border.map_or(0.0, |b| b.0) + 1.0),
            Command::Shadow { rect, size, .. } => rect.outset(size * 2.0 + 2.0),
            Command::Ellipse { rect, border, .. } => rect.outset(border.map_or(0.0, |b| b.0) + 1.0),
            Command::Line { from, to, stroke, .. } => {
                let (x, y) = (from.x.min(to.x), from.y.min(to.y));
                rect(x, y, (from.x - to.x).abs(), (from.y - to.y).abs()).outset(stroke.width + 1.0)
            }
            Command::Arc { center, radius, width, .. } => {
                rect(center.x, center.y, 0.0, 0.0).outset(radius + width + 1.0)
            }
            Command::Curve { points, width, area, .. } => {
                let mut low = pt(f32::MAX, f32::MAX);
                let mut high = pt(f32::MIN, f32::MIN);
                for p in points.iter() {
                    low = pt(low.x.min(p.x), low.y.min(p.y));
                    high = pt(high.x.max(p.x), high.y.max(p.y));
                }
                if let Some((base, _)) = area {
                    high.y = high.y.max(*base);
                }
                if low.x > high.x {
                    return Rect::EMPTY;
                }
                rect(low.x, low.y, high.x - low.x, high.y - low.y).outset(width + 1.0)
            }
            // Glyphs may reach a little outside of their line box.
            Command::Text { rect, .. } => rect.outset(3.0),
            Command::Path { rect, stroke, .. } => rect.outset(stroke.map_or(0.0, |s| s.0) + 1.0),
            Command::Picture { rect, .. } => rect.outset(1.0),
            Command::Brushed { shape, .. } => shape.bounds(),
            Command::PushClip { .. } | Command::PopClip => Rect::EMPTY,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub command: Command,
    /// Bounds already cut to the clip that is active at this command.
    pub visible: Rect,
}

/// One frame. Building it costs no GPU work.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub(crate) items: Vec<Item>,
    clips: Vec<Rect>,
}

impl Scene {
    pub fn new() -> Self {
        Self::default()
    }

    /// Empties the scene and keeps its memory.
    pub fn clear(&mut self) {
        self.items.clear();
        self.clips.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// The area drawing is currently limited to.
    pub fn clip(&self) -> Rect {
        self.clips.last().copied().unwrap_or(Rect::EVERYTHING)
    }

    fn push(&mut self, command: Command) {
        let visible = command.bounds().intersect(&self.clip());
        if !visible.is_empty() {
            self.items.push(Item { command, visible });
        }
    }

    pub fn push_clip(&mut self, rect: Rect, radius: f32) {
        self.clips.push(rect.intersect(&self.clip()));
        self.items.push(Item { command: Command::PushClip { rect, radius }, visible: Rect::EMPTY });
    }

    pub fn pop_clip(&mut self) {
        debug_assert!(!self.clips.is_empty(), "pop_clip without push_clip");
        self.clips.pop();
        self.items.push(Item { command: Command::PopClip, visible: Rect::EMPTY });
    }

    pub fn fill(&mut self, rect: Rect, color: impl Into<Fill>) {
        self.rounded(rect, 0.0, color, None);
    }

    pub fn rounded(&mut self, rect: Rect, radius: f32, fill: impl Into<Fill>, border: Option<(f32, Color)>) {
        self.push(Command::Box { rect, radius, fill: fill.into(), border });
    }

    pub fn shadow(&mut self, rect: Rect, radius: f32, size: f32, color: Color) {
        self.push(Command::Shadow { rect, radius, size, color });
    }

    pub fn ellipse(&mut self, rect: Rect, fill: Color, border: Option<(f32, Color)>) {
        self.push(Command::Ellipse { rect, fill, border });
    }

    pub fn line(&mut self, from: Point, to: Point, width: f32, color: Color) {
        self.line_styled(from, to, color, Stroke { width, ..Stroke::default() });
    }

    pub fn line_styled(&mut self, from: Point, to: Point, color: Color, stroke: Stroke) {
        self.push(Command::Line { from, to, color, stroke });
    }

    /// Part of a ring. Angles are in turns: 0 is at the top and 0.25 on the right.
    pub fn arc(&mut self, center: Point, radius: f32, start: f32, sweep: f32, width: f32, color: Color) {
        self.push(Command::Arc { center, radius, start, sweep, width, color });
    }

    pub fn curve(&mut self, points: Rc<[Point]>, smooth: bool, width: f32, color: Color, area: Option<(f32, Color)>) {
        self.push(Command::Curve { points, smooth, color, width, area, closed: false });
    }

    /// Straight closed outline, filled when `fill` is visible.
    pub fn polygon(&mut self, points: Rc<[Point]>, fill: Color, width: f32, color: Color) {
        self.push(Command::Curve { points, smooth: false, color, width, area: Some((f32::MIN, fill)), closed: true });
    }

    pub fn text(&mut self, rect: Rect, text: impl Into<Rc<str>>, style: TextStyle, color: Color) {
        let text = text.into();
        if !text.is_empty() {
            self.push(Command::Text { rect, text, style, color });
        }
    }

    pub fn path(
        &mut self,
        rect: Rect,
        view: f32,
        data: &'static str,
        fill: Option<Color>,
        stroke: Option<(f32, Color)>,
    ) {
        self.push(Command::Path { rect, view, data, fill, stroke });
    }

    /// Draws the part `source` (in picture pixels) into `rect`.
    pub fn picture(&mut self, rect: Rect, picture: &Rc<Picture>, source: Rect, smooth: bool, opacity: f32) {
        self.push(Command::Picture { rect, picture: picture.clone(), source, smooth, opacity });
    }

    /// Fills a shape with a picture whose top left corner lies at `origin` and whose pixels are `scale` units wide.
    /// Nothing is drawn inside the areas in `keep`: rectangles, or the ellipses in them when the flag is set.
    pub fn brushed(
        &mut self,
        shape: Brushed,
        picture: &Rc<Picture>,
        origin: Point,
        scale: f32,
        smooth: bool,
        keep: Rc<[(Rect, bool)]>,
    ) {
        self.push(Command::Brushed { shape, picture: picture.clone(), origin, scale, smooth, keep });
    }

    /// What has to be drawn again after `previous`. Empty when both look the same.
    pub fn changed_since(&self, previous: &Scene) -> Rect {
        let (old, new) = (&previous.items, &self.items);
        let same = |a: &Item, b: &Item| a.visible == b.visible && a.command == b.command;
        if old.len() == new.len() {
            // The usual case: the same widgets with a few new values.
            let mut area = Rect::EMPTY;
            let mut depth_changed = false;
            for (a, b) in old.iter().zip(new) {
                if !same(a, b) {
                    depth_changed |= matches!(a.command, Command::PushClip { .. } | Command::PopClip)
                        || matches!(b.command, Command::PushClip { .. } | Command::PopClip);
                    area = area.union(&a.visible).union(&b.visible);
                }
            }
            if !depth_changed {
                return area;
            }
        }
        let start = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
        let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| same(a, b)).count();
        old[start..old.len() - end]
            .iter()
            .chain(&new[start..new.len() - end])
            .fold(Rect::EMPTY, |area, item| area.union(&item.visible))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(value: &str, extra: bool) -> Scene {
        let mut s = Scene::new();
        s.fill(rect(0.0, 0.0, 200.0, 200.0), Color::WHITE);
        if extra {
            s.fill(rect(150.0, 150.0, 10.0, 10.0), Color::BLACK);
        }
        s.text(rect(10.0, 10.0, 50.0, 20.0), value, TextStyle::default(), Color::BLACK);
        s
    }

    #[test]
    fn finds_only_what_changed() {
        let before = scene("1", false);
        assert!(scene("1", false).changed_since(&before).is_empty());
        assert_eq!(scene("2", false).changed_since(&before), rect(7.0, 7.0, 56.0, 26.0));
        assert_eq!(scene("1", true).changed_since(&before), rect(149.0, 149.0, 12.0, 12.0));
        assert_eq!(before.changed_since(&scene("1", true)), rect(149.0, 149.0, 12.0, 12.0));
    }

    #[test]
    fn leaves_out_what_the_clip_hides() {
        let mut s = Scene::new();
        s.push_clip(rect(0.0, 0.0, 50.0, 50.0), 0.0);
        s.fill(rect(60.0, 60.0, 10.0, 10.0), Color::BLACK);
        assert_eq!(s.len(), 1);
        s.fill(rect(40.0, 40.0, 100.0, 100.0), Color::BLACK);
        s.pop_clip();
        assert_eq!(s.items[1].visible, rect(39.0, 39.0, 11.0, 11.0));
    }

    #[test]
    fn mixes_and_measures_colors() {
        assert_eq!(Color::BLACK.mix(Color::WHITE, 0.5), Color::rgb(0x808080));
        assert!((Color::BLACK.contrast(Color::WHITE) - 21.0).abs() < 0.1);
        assert_eq!(Color::WHITE.fade(0.5).0 >> 24, 128);
    }
}
