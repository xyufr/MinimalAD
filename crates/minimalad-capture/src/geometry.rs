//! Creating, moving and resizing the selection, and placing the toolbar.

/// Integer rectangle in physical screen pixels.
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

    pub const fn right(self) -> i32 {
        self.x + self.width
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.height
    }

    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn contains(self, x: f64, y: f64) -> bool {
        x >= self.x as f64 && x < self.right() as f64 && y >= self.y as f64 && y < self.bottom() as f64
    }

    pub fn offset(self, dx: i32, dy: i32) -> Self {
        Self { x: self.x + dx, y: self.y + dy, ..self }
    }

    /// The common part. Empty when there is none.
    pub fn intersect(self, other: Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let (right, bottom) = (self.right().min(other.right()), self.bottom().min(other.bottom()));
        Self { x, y, width: (right - x).max(0), height: (bottom - y).max(0) }
    }
}

/// The edges a handle moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

const fn edges(left: bool, top: bool, right: bool, bottom: bool) -> Edges {
    Edges { left, top, right, bottom }
}

pub const HANDLES: [Edges; 8] = [
    edges(true, true, false, false),
    edges(false, true, false, false),
    edges(false, true, true, false),
    edges(true, false, false, false),
    edges(false, false, true, false),
    edges(true, false, false, true),
    edges(false, false, false, true),
    edges(false, false, true, true),
];

pub fn from_points(x1: f64, y1: f64, x2: f64, y2: f64, bounds: PixelRect) -> PixelRect {
    let left = clamp(x1.min(x2), bounds.x, bounds.right());
    let top = clamp(y1.min(y2), bounds.y, bounds.bottom());
    let right = clamp(x1.max(x2), bounds.x, bounds.right());
    let bottom = clamp(y1.max(y2), bounds.y, bounds.bottom());
    PixelRect::new(left, top, right - left, bottom - top)
}

/// Moves the selection without letting it leave `bounds`.
pub fn move_by(start: PixelRect, dx: f64, dy: f64, bounds: PixelRect) -> PixelRect {
    PixelRect {
        x: clamp(start.x as f64 + dx, bounds.x, bounds.x.max(bounds.right() - start.width)),
        y: clamp(start.y as f64 + dy, bounds.y, bounds.y.max(bounds.bottom() - start.height)),
        ..start
    }
}

/// Drags the given edges; dragging an edge past the opposite one flips the rectangle.
pub fn resize(start: PixelRect, edges: Edges, dx: f64, dy: f64, bounds: PixelRect) -> PixelRect {
    let moved = |position: i32, moves: bool, by: f64| position as f64 + if moves { by } else { 0.0 };
    from_points(
        moved(start.x, edges.left, dx),
        moved(start.y, edges.top, dy),
        moved(start.right(), edges.right, dx),
        moved(start.bottom(), edges.bottom, dy),
        bounds,
    )
}

pub fn handle_position(selection: PixelRect, handle: Edges) -> (f64, f64) {
    let place = |low: bool, high: bool, start: i32, size: i32| {
        start as f64
            + if low {
                0.0
            } else if high {
                size as f64
            } else {
                size as f64 / 2.0
            }
    };
    (
        place(handle.left, handle.right, selection.x, selection.width),
        place(handle.top, handle.bottom, selection.y, selection.height),
    )
}

/// Right-aligns the toolbar under the selection; when there is no room it goes above, then inside the selection.
pub fn place_toolbar(selection: PixelRect, width: f64, height: f64, gap: f64, monitor: PixelRect) -> (f64, f64) {
    let (left, top, bottom) = (monitor.x as f64, monitor.y as f64, monitor.bottom() as f64);
    let x = (selection.right() as f64 - width).min(monitor.right() as f64 - width).max(left);
    let mut y = selection.bottom() as f64 + gap;
    if y + height > bottom {
        y = selection.y as f64 - gap - height;
    }
    if y < top {
        y = (selection.bottom() as f64).min(bottom) - gap - height;
    }
    (x, y.max(top))
}

/// Rounds halves away from zero.
fn clamp(value: f64, min: i32, max: i32) -> i32 {
    value.round().max(min as f64).min(max as f64) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    // A secondary monitor to the left of the primary gives negative coordinates.
    const DESKTOP: PixelRect = PixelRect::new(-1920, 0, 3840, 1080);
    const RIGHT: Edges = HANDLES[4];
    const LEFT: Edges = HANDLES[3];

    #[test]
    fn from_points_normalizes_drag_direction_and_clamps_to_desktop() {
        assert_eq!(from_points(100.0, 200.0, 10.0, 20.0, DESKTOP), PixelRect::new(10, 20, 90, 180));
        assert_eq!(from_points(-5000.0, -5.0, 10.0, 5000.0, DESKTOP), PixelRect::new(-1920, 0, 1930, 1080));
    }

    #[test]
    fn move_keeps_size_and_stays_inside_desktop() {
        let start = PixelRect::new(100, 100, 400, 300);
        assert_eq!(move_by(start, -10.0, 30.0, DESKTOP), PixelRect::new(90, 130, 400, 300));
        assert_eq!(move_by(start, 9999.0, 9999.0, DESKTOP), PixelRect::new(1520, 780, 400, 300));
        assert_eq!(move_by(start, -9999.0, -9999.0, DESKTOP), PixelRect::new(-1920, 0, 400, 300));
    }

    #[test]
    fn resize_changes_only_dragged_edges_and_flips_past_opposite_edge() {
        let start = PixelRect::new(100, 100, 200, 200);
        assert_eq!(resize(start, RIGHT, 50.0, 999.0, DESKTOP), PixelRect::new(100, 100, 250, 200));
        assert_eq!(resize(start, HANDLES[0], -20.0, -10.0, DESKTOP), PixelRect::new(80, 90, 220, 210));
        assert_eq!(resize(start, LEFT, 250.0, 0.0, DESKTOP), PixelRect::new(300, 100, 50, 200));
    }

    #[test]
    fn handles_sit_on_corners_and_edge_centers() {
        let r = PixelRect::new(10, 20, 100, 51);
        let all: Vec<_> = HANDLES.iter().map(|h| handle_position(r, *h)).collect();
        assert_eq!(all[0], (10.0, 20.0));
        assert_eq!(all[1], (60.0, 20.0));
        assert_eq!(all[4], (110.0, 45.5));
        assert_eq!(all[7], (110.0, 71.0));
    }

    #[test]
    fn toolbar_prefers_below_then_above_then_inside() {
        let monitor = PixelRect::new(0, 0, 1920, 1080);
        let place = |r| place_toolbar(r, 500.0, 40.0, 8.0, monitor);
        assert_eq!(place(PixelRect::new(400, 200, 600, 400)), (500.0, 608.0));
        assert_eq!(place(PixelRect::new(400, 700, 600, 380)), (500.0, 652.0));
        assert_eq!(place(monitor), (1420.0, 1032.0));
        // A narrow selection at the left edge must not push the toolbar off screen.
        assert_eq!(place(PixelRect::new(0, 0, 50, 100)), (0.0, 108.0));
    }
}
