//! Shapes, sizes and snapping of the annotation tools, in picture pixels. The UI draws them with its own renderer.

use crate::effects::{Effect, Mask};
use crate::geometry::PixelRect;

/// Order and names are those saved by the C# version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    Shape,
    Line,
    Pencil,
    Marker,
    Mosaic,
    Text,
    Eraser,
    ColorPicker,
}

impl Tool {
    pub const ALL: [Tool; 8] = [
        Tool::Shape,
        Tool::Line,
        Tool::Pencil,
        Tool::Marker,
        Tool::Mosaic,
        Tool::Text,
        Tool::Eraser,
        Tool::ColorPicker,
    ];

    /// Key in the saved tool choices.
    pub fn name(self) -> &'static str {
        match self {
            Tool::Shape => "Shape",
            Tool::Line => "Line",
            Tool::Pencil => "Pencil",
            Tool::Marker => "Marker",
            Tool::Mosaic => "Mosaic",
            Tool::Text => "Text",
            Tool::Eraser => "Eraser",
            Tool::ColorPicker => "ColorPicker",
        }
    }

    pub fn default_color(self) -> Color {
        if self == Tool::Marker { PALETTE[2] } else { PALETTE[0] }
    }

    /// Line width for size 0 to 2 on a monitor with this scale.
    pub fn stroke_width(self, size: usize, scale: f64) -> f64 {
        let width = [2.0, 4.0, 8.0][size.min(2)] * scale;
        match self {
            Tool::Marker => width * 4.0,
            Tool::Mosaic | Tool::Eraser => width * 6.0,
            _ => width,
        }
    }
}

pub fn text_size(size: usize, scale: f64) -> f64 {
    [16.0, 24.0, 40.0][size.min(2)] * scale
}

pub type Color = (u8, u8, u8);

pub const DEFAULT_SIZE: usize = 1;
/// The marker lets the picture shine through.
pub const MARKER_ALPHA: u8 = 0x66;
/// Fonts for text annotations, the second one for Chinese.
pub const TEXT_FONTS: [&str; 2] = ["Segoe UI", "Microsoft YaHei UI"];

pub const PALETTE: [Color; 8] = [
    (0xF5, 0x22, 0x2D),
    (0xFA, 0x8C, 0x16),
    (0xFF, 0xD6, 0x00),
    (0x2F, 0xB3, 0x44),
    (0x1A, 0x82, 0xFF),
    (0x8E, 0x44, 0xEC),
    (0x1F, 0x1F, 0x1F),
    (0xFF, 0xFF, 0xFF),
];

/// Order as in the saved tool choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MosaicMode {
    #[default]
    Brush,
    Rectangle,
    Ellipse,
    Blackout,
    Blur,
    SolidRectangle,
    SolidEllipse,
}

impl MosaicMode {
    pub const ALL: [MosaicMode; 7] = [
        MosaicMode::Brush,
        MosaicMode::Rectangle,
        MosaicMode::Ellipse,
        MosaicMode::Blackout,
        MosaicMode::Blur,
        MosaicMode::SolidRectangle,
        MosaicMode::SolidEllipse,
    ];

    /// The colour is chosen by the user.
    pub fn is_solid(self) -> bool {
        matches!(self, MosaicMode::SolidRectangle | MosaicMode::SolidEllipse)
    }

    /// Hides what is below completely. A later mosaic must leave such an area alone.
    pub fn is_opaque(self) -> bool {
        self.is_solid() || self == MosaicMode::Blackout
    }

    /// The area to change when dragging from one point to the other. `None` for the brush and for tiny areas.
    pub fn mask(self, from: Point, to: Point) -> Option<Mask> {
        if self == MosaicMode::Brush {
            return None;
        }
        let (left, top) = (from.x.min(to.x), from.y.min(to.y));
        let (right, bottom) = (from.x.max(to.x), from.y.max(to.y));
        if right - left < 1.0 || bottom - top < 1.0 {
            return None;
        }
        // Rounded outward, so that no smoothed edge can leave a partly visible pixel in a blackout.
        let (x, y) = (left.floor() as i32, top.floor() as i32);
        let area = PixelRect::new(x, y, right.ceil() as i32 - x, bottom.ceil() as i32 - y);
        Some(Mask { area, ellipse: matches!(self, MosaicMode::Ellipse | MosaicMode::SolidEllipse) })
    }

    pub fn effect(self, block: usize, (r, g, b): Color) -> Effect {
        match self {
            MosaicMode::Blackout => Effect::Solid(0),
            MosaicMode::Blur => Effect::SoftBlur { block },
            mode if mode.is_solid() => Effect::Solid(u32::from_be_bytes([0, r, g, b])),
            _ => Effect::Mosaic { block },
        }
    }
}

/// Block size for strength 0 to 2. `scale` is the largest one of all monitors.
pub fn mosaic_block(strength: usize, scale: f64) -> usize {
    (((6 << strength.min(2)) as f64 * scale).round_ties_even() as usize).max(4)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    fn distance(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// What to draw for a line.
#[derive(Clone, Debug, PartialEq)]
pub struct LineShape {
    /// Drawn with round caps and joins.
    pub shaft: Vec<Point>,
    /// Filled triangle, starting with the tip.
    pub head: Option<[Point; 3]>,
}

/// Straight line through all points, optionally ending in an arrow head.
pub fn line(points: &[Point], arrow: bool, width: f64) -> LineShape {
    let plain = || LineShape { shaft: points.to_vec(), head: None };
    let Some((tip, rest)) = points.split_last() else { return plain() };
    // A head needs a direction, so points right at the tip do not count.
    let Some(previous) = rest.iter().rposition(|p| p.distance(*tip) >= 1.0).filter(|_| arrow) else { return plain() };

    let from = points[previous];
    let length = tip.distance(from);
    let (dx, dy) = ((tip.x - from.x) / length, (tip.y - from.y) / length);
    let head = (width * 2.5 + 8.0).min(length);
    let base = Point::new(tip.x - dx * head, tip.y - dy * head);
    let (nx, ny) = (-dy * head * 0.5, dx * head * 0.5);
    // The shaft stops inside the head so its round cap never pokes out of the tip.
    let mut shaft = points[..=previous].to_vec();
    shaft.push(Point::new(tip.x - dx * head * 0.8, tip.y - dy * head * 0.8));
    let head = [*tip, Point::new(base.x + nx, base.y + ny), Point::new(base.x - nx, base.y - ny)];
    LineShape { shaft, head: Some(head) }
}

/// The corner that makes a square or circle, for dragging with Shift.
pub fn snap_square(from: Point, to: Point) -> Point {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let side = dx.abs().max(dy.abs());
    Point::new(from.x + if dx < 0.0 { -side } else { side }, from.y + if dy < 0.0 { -side } else { side })
}

/// Turns a line to the next multiple of 45 degrees, for dragging with Shift.
pub fn snap_line(from: Point, to: Point) -> Point {
    let step = std::f64::consts::FRAC_PI_4;
    let angle = ((to.y - from.y).atan2(to.x - from.x) / step).round_ties_even() * step;
    let length = from.distance(to);
    Point::new(from.x + angle.cos() * length, from.y + angle.sin() * length)
}

/// Adds a point to a freehand stroke, unless it is closer than one pixel to the last one.
pub fn extend_stroke(points: &mut Vec<Point>, to: Point) -> bool {
    let far = points.last().is_none_or(|last| last.distance(to) >= 1.0);
    if far {
        points.push(to);
    }
    far
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Point, x: f64, y: f64) {
        assert!((a.x - x).abs() < 1e-9 && (a.y - y).abs() < 1e-9, "{a:?} is not {x}, {y}");
    }

    #[test]
    fn arrow_head_follows_the_last_long_part() {
        let p = Point::new;
        let shape = line(&[p(0.0, 0.0), p(100.0, 0.0), p(100.5, 0.0)], true, 4.0);
        let head = shape.head.unwrap();
        assert_eq!(head[0], p(100.5, 0.0));
        near(head[1], 82.5, 9.0);
        near(head[2], 82.5, -9.0);
        assert_eq!(shape.shaft.len(), 2);
        near(shape.shaft[1], 100.5 - 18.0 * 0.8, 0.0);
        // Too short for a direction, or no head wanted.
        assert_eq!(line(&[p(0.0, 0.0), p(0.5, 0.0)], true, 4.0).head, None);
        assert_eq!(line(&[p(0.0, 0.0), p(50.0, 0.0)], false, 4.0).shaft.len(), 2);
        // The head is never longer than the line.
        near(line(&[p(0.0, 0.0), p(0.0, 5.0)], true, 8.0).head.unwrap()[1], -2.5, 0.0);
        assert!(line(&[], true, 1.0).shaft.is_empty());
    }

    #[test]
    fn shift_snaps() {
        let p = Point::new;
        near(snap_square(p(10.0, 10.0), p(4.0, 30.0)), -10.0, 30.0);
        near(snap_line(p(0.0, 0.0), p(10.0, 1.0)), 101f64.sqrt(), 0.0);
        let diagonal = snap_line(p(0.0, 0.0), p(9.0, 10.0));
        near(diagonal, diagonal.y, diagonal.x);
    }

    #[test]
    fn mosaic_sizes_and_masks() {
        assert_eq!([0, 1, 2].map(|s| mosaic_block(s, 1.0)), [6, 12, 24]);
        assert_eq!(mosaic_block(0, 1.75), 10); // 10.5 rounds to even, as in .NET.
        assert_eq!(mosaic_block(0, 0.5), 4);
        let p = Point::new;
        let mask = MosaicMode::Blackout.mask(p(20.2, 9.0), p(10.7, 3.5)).unwrap();
        assert_eq!(mask, Mask::rectangle(PixelRect::new(10, 3, 11, 6)));
        assert!(MosaicMode::SolidEllipse.mask(p(0.0, 0.0), p(5.0, 5.0)).unwrap().ellipse);
        assert!(MosaicMode::Blur.mask(p(0.0, 0.0), p(5.0, 0.5)).is_none());
        assert!(MosaicMode::Brush.mask(p(0.0, 0.0), p(5.0, 5.0)).is_none());
        assert_eq!(MosaicMode::SolidRectangle.effect(6, (1, 2, 3)), Effect::Solid(0x01_0203));
        assert_eq!(Tool::Marker.stroke_width(1, 1.5), 24.0);
    }
}
