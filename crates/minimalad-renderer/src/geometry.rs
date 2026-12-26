//! Points and rectangles in device-independent pixels, with the cutting helpers all layouts are made of.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn pt(x: f32, y: f32) -> Point {
    Point { x, y }
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub const EMPTY: Rect = rect(0.0, 0.0, 0.0, 0.0);
    /// Larger than any window, for "no clip".
    pub const EVERYTHING: Rect = rect(-1e6, -1e6, 2e6, 2e6);

    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn center(&self) -> Point {
        pt(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    pub fn intersect(&self, other: &Rect) -> Rect {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let (r, b) = (self.right().min(other.right()), self.bottom().min(other.bottom()));
        rect(x, y, (r - x).max(0.0), (b - y).max(0.0))
    }

    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.right() && other.x < self.right() && self.y < other.bottom() && other.y < self.bottom()
    }

    /// Smallest rectangle around both. An empty one is ignored.
    pub fn union(&self, other: &Rect) -> Rect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        rect(x, y, self.right().max(other.right()) - x, self.bottom().max(other.bottom()) - y)
    }

    pub fn inset(&self, by: f32) -> Rect {
        self.inset_xy(by, by)
    }

    pub fn inset_xy(&self, x: f32, y: f32) -> Rect {
        rect(self.x + x, self.y + y, (self.w - 2.0 * x).max(0.0), (self.h - 2.0 * y).max(0.0))
    }

    pub fn outset(&self, by: f32) -> Rect {
        rect(self.x - by, self.y - by, self.w + 2.0 * by, self.h + 2.0 * by)
    }

    pub fn offset(&self, x: f32, y: f32) -> Rect {
        rect(self.x + x, self.y + y, self.w, self.h)
    }

    /// A smaller rectangle in the middle of this one.
    pub fn centered(&self, w: f32, h: f32) -> Rect {
        rect(self.x + (self.w - w) / 2.0, self.y + (self.h - h) / 2.0, w, h)
    }

    /// Cuts a strip off and keeps the rest.
    pub fn cut_top(&mut self, h: f32) -> Rect {
        let h = h.min(self.h).max(0.0);
        let strip = rect(self.x, self.y, self.w, h);
        self.y += h;
        self.h -= h;
        strip
    }

    pub fn cut_bottom(&mut self, h: f32) -> Rect {
        let h = h.min(self.h).max(0.0);
        self.h -= h;
        rect(self.x, self.bottom(), self.w, h)
    }

    pub fn cut_left(&mut self, w: f32) -> Rect {
        let w = w.min(self.w).max(0.0);
        let strip = rect(self.x, self.y, w, self.h);
        self.x += w;
        self.w -= w;
        strip
    }

    pub fn cut_right(&mut self, w: f32) -> Rect {
        let w = w.min(self.w).max(0.0);
        self.w -= w;
        rect(self.right(), self.y, w, self.h)
    }

    /// `count` equal columns with `gap` between them.
    pub fn columns(&self, count: usize, gap: f32) -> impl Iterator<Item = Rect> + use<> {
        let all = *self;
        let w = (all.w - gap * (count.max(1) - 1) as f32) / count.max(1) as f32;
        (0..count).map(move |i| rect(all.x + (w + gap) * i as f32, all.y, w, all.h))
    }

    /// Edges moved to whole device pixels, so that lines stay sharp.
    pub fn snapped(&self, scale: f32) -> Rect {
        let snap = |v: f32| (v * scale).round() / scale;
        let (x, y) = (snap(self.x), snap(self.y));
        rect(x, y, snap(self.right()) - x, snap(self.bottom()) - y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_and_columns_add_up() {
        let mut r = rect(10.0, 10.0, 100.0, 50.0);
        assert_eq!(r.cut_top(20.0), rect(10.0, 10.0, 100.0, 20.0));
        assert_eq!(r.cut_right(30.0), rect(80.0, 30.0, 30.0, 30.0));
        assert_eq!(r, rect(10.0, 30.0, 70.0, 30.0));
        assert_eq!(r.cut_left(500.0).w, 70.0);
        assert!(r.is_empty());
        let columns: Vec<_> = rect(0.0, 0.0, 100.0, 10.0).columns(3, 5.0).collect();
        assert_eq!(columns.len(), 3);
        assert!((columns[2].right() - 100.0).abs() < 1e-3);
    }

    #[test]
    fn unions_ignore_empty_rectangles() {
        let r = rect(5.0, 5.0, 5.0, 5.0);
        assert_eq!(Rect::EMPTY.union(&r), r);
        assert!(!r.intersects(&rect(10.0, 5.0, 5.0, 5.0)));
    }
}
