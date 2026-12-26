use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionEdge {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl PixelRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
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

    /// Normalizes arbitrary drag start/end points and clamps inside `bounds`.
    pub fn from_points(x1: i32, y1: i32, x2: i32, y2: i32, bounds: PixelRect) -> Self {
        let l = x1.min(x2).clamp(bounds.x, bounds.right());
        let r = x1.max(x2).clamp(bounds.x, bounds.right());
        let t = y1.min(y2).clamp(bounds.y, bounds.bottom());
        let b = y1.max(y2).clamp(bounds.y, bounds.bottom());
        Self::new(l, t, (r - l).max(0), (b - t).max(0))
    }

    /// Moves the selection preserving its size and clamping inside `bounds`.
    pub fn move_by(self, dx: i32, dy: i32, bounds: PixelRect) -> Self {
        let max_x = (bounds.right() - self.width).max(bounds.x);
        let max_y = (bounds.bottom() - self.height).max(bounds.y);
        let nx = (self.x + dx).clamp(bounds.x, max_x);
        let ny = (self.y + dy).clamp(bounds.y, max_y);
        Self::new(nx, ny, self.width, self.height)
    }

    /// Resizes dragged edges, allowing flipping past the opposite edge (matches C# `SelectionGeometry`).
    pub fn resize(self, edge: SelectionEdge, dx: i32, dy: i32, bounds: PixelRect) -> Self {
        let mut l = self.x;
        let mut r = self.right();
        let mut t = self.y;
        let mut b = self.bottom();
        match edge {
            SelectionEdge::Left => l += dx,
            SelectionEdge::Right => r += dx,
            SelectionEdge::Top => t += dy,
            SelectionEdge::Bottom => b += dy,
            SelectionEdge::TopLeft => {
                l += dx;
                t += dy;
            }
            SelectionEdge::TopRight => {
                r += dx;
                t += dy;
            }
            SelectionEdge::BottomLeft => {
                l += dx;
                b += dy;
            }
            SelectionEdge::BottomRight => {
                r += dx;
                b += dy;
            }
        }
        Self::from_points(l, t, r, b, bounds)
    }
}

/// Places the floating screenshot toolbar right-aligned below the selection,
/// falling back to above, then inside bottom-right.
pub fn place_toolbar(
    selection: PixelRect,
    toolbar_w: i32,
    toolbar_h: i32,
    gap: i32,
    bounds: PixelRect,
) -> (i32, i32) {
    let x = (selection.right() - toolbar_w).clamp(
        bounds.x + gap,
        (bounds.right() - toolbar_w - gap).max(bounds.x),
    );
    let below_y = selection.bottom() + gap;
    if below_y + toolbar_h <= bounds.bottom() - gap {
        return (x, below_y);
    }
    let above_y = selection.y - gap - toolbar_h;
    if above_y >= bounds.y + gap {
        return (x, above_y);
    }
    let inside_y = (selection.bottom() - toolbar_h - gap).clamp(
        bounds.y + gap,
        (bounds.bottom() - toolbar_h - gap).max(bounds.y),
    );
    (x, inside_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_geometry_matches_csharp_behavior() {
        let desktop = PixelRect::new(-1920, 0, 3840, 1080);
        let r = PixelRect::from_points(100, 200, -50, 50, desktop);
        assert_eq!(r, PixelRect::new(-50, 50, 150, 150));

        let moved = r.move_by(-5000, 2000, desktop);
        assert_eq!(moved.x, -1920);
        assert_eq!(moved.bottom(), 1080);
        assert_eq!(moved.width, 150);

        let flipped = r.resize(SelectionEdge::Left, 250, 0, desktop);
        assert_eq!(flipped.x, 100);
        assert_eq!(flipped.width, 100);

        let (tx, ty) = place_toolbar(PixelRect::new(100, 100, 300, 200), 200, 40, 8, desktop);
        assert_eq!(tx, 200);
        assert_eq!(ty, 308);
    }
}
