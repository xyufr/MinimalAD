//! Rectangles in physical screen pixels, and how the area of a recording is changed before it starts.

use crate::MIN_SIZE;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl PixelRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }

    pub const fn right(&self) -> i32 {
        self.x + self.width
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub const fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub const fn moved(&self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.width, self.height)
    }

    /// The common part; empty if there is none.
    pub fn intersect(&self, other: &Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let width = self.right().min(other.right()) - x;
        let height = self.bottom().min(other.bottom()) - y;
        if width <= 0 || height <= 0 { Self::default() } else { Self::new(x, y, width, height) }
    }

    /// The smallest rectangle around both. Empty ones do not count.
    pub fn union(&self, other: &Self) -> Self {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self::new(x, y, self.right().max(other.right()) - x, self.bottom().max(other.bottom()) - y)
    }
}

/// The edges of an area that the user drags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

/// Drags the given edges. They stop at `bounds` and where the area would become too small for the encoder.
pub fn resize_area(start: PixelRect, edges: Edges, dx: i32, dy: i32, bounds: PixelRect) -> PixelRect {
    let (mut left, mut top, mut right, mut bottom) = (start.x, start.y, start.right(), start.bottom());
    if edges.left {
        left = (left + dx).min(right - MIN_SIZE).max(bounds.x);
    }
    if edges.right {
        right = (right + dx).max(left + MIN_SIZE).min(bounds.right());
    }
    if edges.top {
        top = (top + dy).min(bottom - MIN_SIZE).max(bounds.y);
    }
    if edges.bottom {
        bottom = (bottom + dy).max(top + MIN_SIZE).min(bounds.bottom());
    }
    PixelRect::new(left, top, right - left, bottom - top)
}

/// Moves the area without leaving `bounds`.
pub fn move_area(start: PixelRect, dx: i32, dy: i32, bounds: PixelRect) -> PixelRect {
    let limit = |position: i32, size: i32, low: i32, high: i32| position.min(high - size).max(low);
    PixelRect {
        x: limit(start.x + dx, start.width, bounds.x, bounds.right()),
        y: limit(start.y + dy, start.height, bounds.y, bounds.bottom()),
        ..start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_stays_on_the_screen_and_large_enough_for_the_encoder() {
        let top_left = Edges { left: true, top: true, ..Default::default() };
        let bottom_right = Edges { right: true, bottom: true, ..Default::default() };
        let right = Edges { right: true, ..Default::default() };
        for (edges, dx, dy, expected) in [
            (top_left, -30, 20, PixelRect::new(70, 220, 330, 180)),
            (right, 50, 999, PixelRect::new(100, 200, 350, 200)),
            // Stops at the screen.
            (top_left, -900, -900, PixelRect::new(-500, 0, 900, 400)),
            (bottom_right, 9000, 9000, PixelRect::new(100, 200, 1900, 800)),
            // Stops at the smallest video.
            (top_left, 900, 900, PixelRect::new(336, 336, 64, 64)),
            (bottom_right, -900, -900, PixelRect::new(100, 200, 64, 64)),
        ] {
            // A second monitor to the left gives negative coordinates.
            let area =
                resize_area(PixelRect::new(100, 200, 300, 200), edges, dx, dy, PixelRect::new(-500, 0, 2500, 1000));
            assert_eq!(expected, area);
        }
    }

    #[test]
    fn moving_stops_at_the_screen() {
        let (area, bounds) = (PixelRect::new(100, 200, 300, 200), PixelRect::new(-500, 0, 2500, 1000));
        assert_eq!(PixelRect::new(90, 230, 300, 200), move_area(area, -10, 30, bounds));
        assert_eq!(PixelRect::new(-500, 0, 300, 200), move_area(area, -9000, -9000, bounds));
        assert_eq!(PixelRect::new(1700, 800, 300, 200), move_area(area, 9000, 9000, bounds));
    }

    #[test]
    fn intersection_and_union() {
        let a = PixelRect::new(-10, 0, 20, 20);
        let b = PixelRect::new(5, 10, 20, 20);
        assert_eq!(PixelRect::new(5, 10, 5, 10), a.intersect(&b));
        assert_eq!(PixelRect::new(-10, 0, 35, 30), a.union(&b));
        assert!(a.intersect(&PixelRect::new(10, 0, 5, 5)).is_empty());
        assert_eq!(a, a.union(&PixelRect::default()));
    }
}
