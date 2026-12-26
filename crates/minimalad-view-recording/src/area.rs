//! Where the parts around the recorded area go, and which of them the mouse is on. Everything is in physical pixels.

use minimalad_recording::{Edges, MIN_SIZE, Monitor, PixelRect, move_area, resize_area};

const NO_EDGE: Edges = Edges { left: false, top: false, right: false, bottom: false };

/// Clockwise from the top left corner.
const HANDLES: [Edges; 8] = [
    Edges { left: true, top: true, ..NO_EDGE },
    Edges { top: true, ..NO_EDGE },
    Edges { right: true, top: true, ..NO_EDGE },
    Edges { right: true, ..NO_EDGE },
    Edges { right: true, bottom: true, ..NO_EDGE },
    Edges { bottom: true, ..NO_EDGE },
    Edges { left: true, bottom: true, ..NO_EDGE },
    Edges { left: true, ..NO_EDGE },
];

/// How far the mouse may move for a click on a whole monitor.
const CLICK_TOLERANCE: i32 = 4;

pub fn scaled(value: f64, scale: f64) -> i32 {
    (value * scale).round() as i32
}

pub fn contains(r: &PixelRect, x: i32, y: i32) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

/// The monitor under a point, or else the first one.
pub fn monitor_at(monitors: &[Monitor], x: i32, y: i32) -> Option<Monitor> {
    monitors.iter().find(|m| contains(&m.bounds, x, y)).or(monitors.first()).copied()
}

/// The monitor that shows the middle of the area.
pub fn monitor_of(monitors: &[Monitor], area: &PixelRect) -> Option<Monitor> {
    monitor_at(monitors, area.x + area.width / 2, area.y + area.height / 2)
}

/// The area between two points, not leaving `bounds`.
pub fn between(from: (i32, i32), to: (i32, i32), bounds: &PixelRect) -> PixelRect {
    let x = |v: i32| v.clamp(bounds.x, bounds.right());
    let y = |v: i32| v.clamp(bounds.y, bounds.bottom());
    let (left, right) = (x(from.0.min(to.0)), x(from.0.max(to.0)));
    let (top, bottom) = (y(from.1.min(to.1)), y(from.1.max(to.1)));
    PixelRect::new(left, top, right - left, bottom - top)
}

/// What releasing the mouse chooses. `None` when the area is too small for a video.
pub fn chosen(from: (i32, i32), to: (i32, i32), monitors: &[Monitor], bounds: &PixelRect) -> Option<PixelRect> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    if dx * dx + dy * dy <= CLICK_TOLERANCE * CLICK_TOLERANCE {
        return monitor_at(monitors, to.0, to.1).map(|m| m.bounds.intersect(bounds));
    }
    Some(between(from, to, bounds)).filter(|a| a.width >= MIN_SIZE && a.height >= MIN_SIZE)
}

/// Width of the line around an area.
pub fn line_width(scale: f64) -> i32 {
    scaled(2.0, scale).max(2)
}

/// Four lines directly outside of `area`.
pub fn outline(area: &PixelRect, line: i32) -> [PixelRect; 4] {
    let (w, h) = (area.width + 2 * line, area.height);
    [
        PixelRect::new(area.x - line, area.y - line, w, line),
        PixelRect::new(area.x - line, area.bottom(), w, line),
        PixelRect::new(area.x - line, area.y, line, h),
        PixelRect::new(area.right(), area.y, line, h),
    ]
}

/// The parts of `bounds` around `hole`.
pub fn around(bounds: &PixelRect, hole: &PixelRect) -> [PixelRect; 4] {
    if hole.is_empty() {
        return [*bounds, PixelRect::default(), PixelRect::default(), PixelRect::default()];
    }
    [
        PixelRect::new(bounds.x, bounds.y, bounds.width, hole.y - bounds.y),
        PixelRect::new(bounds.x, hole.bottom(), bounds.width, bounds.bottom() - hole.bottom()),
        PixelRect::new(bounds.x, hole.y, hole.x - bounds.x, hole.height),
        PixelRect::new(hole.right(), hole.y, bounds.right() - hole.right(), hole.height),
    ]
}

/// What the mouse can grab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Move,
    Resize(Edges),
}

impl Grab {
    pub fn apply(self, start: PixelRect, dx: i32, dy: i32, bounds: PixelRect) -> PixelRect {
        match self {
            Self::Move => move_area(start, dx, dy, bounds),
            Self::Resize(edges) => resize_area(start, edges, dx, dy, bounds),
        }
    }
}

/// The frame with its handles.
pub struct Frame {
    pub lines: [PixelRect; 4],
    pub marks: [PixelRect; 8],
    /// Corners before sides, because they overlap.
    pub grabs: [(PixelRect, Edges); 8],
    pub grip: PixelRect,
}

impl Frame {
    pub fn new(area: &PixelRect, scale: f64, screen: &PixelRect) -> Self {
        let (outside, inside) = (scaled(9.0, scale), scaled(4.0, scale));
        let mark = scaled(11.0, scale);
        let span = |low: bool, high: bool, start: i32, end: i32| {
            if low {
                (start - outside, outside + inside)
            } else if high {
                (end - inside, outside + inside)
            } else {
                // Along the sides everything between the corners can be grabbed.
                (start, end - start)
            }
        };
        let middle = |low: bool, high: bool, start: i32, end: i32| {
            if low {
                start
            } else if high {
                end
            } else {
                (start + end) / 2
            }
        };
        let marks = HANDLES.map(|e| {
            let x = middle(e.left, e.right, area.x, area.right()) - mark / 2;
            let y = middle(e.top, e.bottom, area.y, area.bottom()) - mark / 2;
            // At the edge of the screen the handles stay visible.
            let x = x.min(screen.right() - mark).max(screen.x);
            let y = y.min(screen.bottom() - mark).max(screen.y);
            PixelRect::new(x, y, mark, mark)
        });
        let mut grabs = HANDLES.map(|e| {
            let (x, width) = span(e.left, e.right, area.x, area.right());
            let (y, height) = span(e.top, e.bottom, area.y, area.bottom());
            (PixelRect::new(x, y, width, height), e)
        });
        grabs.sort_by_key(|(_, e)| (e.left || e.right) as u8 + (e.top || e.bottom) as u8 != 2);
        let grip = scaled(32.0, scale);
        Self {
            lines: outline(area, line_width(scale)),
            marks,
            grabs,
            grip: PixelRect::new(area.x + (area.width - grip) / 2, area.y + (area.height - grip) / 2, grip, grip),
        }
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Grab> {
        let mark = self.marks.iter().position(|m| contains(m, x, y)).map(|i| HANDLES[i]);
        let side = || self.grabs.iter().find(|(r, _)| contains(r, x, y)).map(|(_, e)| *e);
        mark.or_else(side).map(Grab::Resize).or_else(|| contains(&self.grip, x, y).then_some(Grab::Move))
    }
}

/// Above the area at its left, or inside when there is no room.
pub fn place_label(area: &PixelRect, size: (i32, i32), gap: i32, monitor: &PixelRect) -> PixelRect {
    let above = area.y - size.1 - gap;
    let inside = above < monitor.y;
    let x = if inside { area.x + gap } else { area.x };
    let y = if inside { area.y.max(monitor.y) + gap } else { above };
    PixelRect::new(x.min(monitor.right() - size.0).max(monitor.x), y, size.0, size.1)
}

/// Right-aligned under the area; when there is no room it goes above, then inside.
pub fn place_bar(area: &PixelRect, size: (i32, i32), gap: i32, monitor: &PixelRect) -> (i32, i32) {
    let x = (area.right() - size.0).min(monitor.right() - size.0).max(monitor.x);
    let mut y = area.bottom() + gap;
    if y + size.1 > monitor.bottom() {
        y = area.y - gap - size.1;
    }
    if y < monitor.y {
        y = area.bottom().min(monitor.bottom()) - gap - size.1;
    }
    (x, y.max(monitor.y))
}

/// Moves a rectangle back into `bounds`.
pub fn keep_inside(r: PixelRect, bounds: &PixelRect) -> PixelRect {
    move_area(r, 0, 0, *bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: PixelRect = PixelRect::new(-1920, 0, 5360, 1440);

    fn screens() -> [Monitor; 2] {
        [
            Monitor { bounds: PixelRect::new(0, 0, 3440, 1440), scale: 1.0, is_primary: true },
            Monitor { bounds: PixelRect::new(-1920, 200, 1920, 1080), scale: 1.5, is_primary: false },
        ]
    }

    #[test]
    fn a_click_chooses_the_monitor_and_a_drag_the_area() {
        let choose = |from, to| chosen(from, to, &screens(), &SCREEN);
        assert_eq!(choose((-50, 500), (-52, 503)), Some(PixelRect::new(-1920, 200, 1920, 1080)));
        assert_eq!(choose((10, 10), (10, 10)), Some(PixelRect::new(0, 0, 3440, 1440)));
        assert_eq!(choose((300, 400), (100, 200)), Some(PixelRect::new(100, 200, 200, 200)));
        assert_eq!(choose((100, 200), (163, 400)), None, "too small for a video");
        assert_eq!(choose((3300, 1300), (9999, 9999)), Some(PixelRect::new(3300, 1300, 140, 140)));
        // Where no monitor is, because they differ in height.
        assert_eq!(choose((-50, 10), (-50, 10)), Some(PixelRect::new(0, 0, 3440, 1440)));
    }

    #[test]
    fn the_dimmed_parts_cover_everything_but_the_area_once() {
        let sum = |parts: [PixelRect; 4]| parts.iter().map(|r| i64::from(r.width) * i64::from(r.height)).sum::<i64>();
        let all = 5360 * 1440;
        assert_eq!(sum(around(&SCREEN, &PixelRect::default())), all);
        let hole = PixelRect::new(-10, 20, 300, 200);
        let parts = around(&SCREEN, &hole);
        assert_eq!(sum(parts), all - 300 * 200);
        assert!(parts.iter().all(|p| p.intersect(&hole).is_empty()));
        assert_eq!(sum(around(&SCREEN, &SCREEN)), 0);
    }

    #[test]
    fn handles_can_be_grabbed_and_the_inside_cannot() {
        let area = PixelRect::new(100, 100, 400, 300);
        let frame = Frame::new(&area, 1.0, &SCREEN);
        let left_top = Edges { left: true, top: true, ..NO_EDGE };
        assert_eq!(frame.hit(95, 95), Some(Grab::Resize(left_top)));
        assert_eq!(frame.hit(200, 97), Some(Grab::Resize(Edges { top: true, ..NO_EDGE })));
        assert_eq!(frame.hit(503, 380), Some(Grab::Resize(Edges { right: true, ..NO_EDGE })));
        assert_eq!(frame.hit(300, 250), Some(Grab::Move));
        assert_eq!(frame.hit(200, 200), None, "programs below stay usable");
        assert_eq!(frame.hit(80, 200), None);
        assert_eq!(Grab::Move.apply(area, 5, -200, SCREEN), PixelRect::new(105, 0, 400, 300));
    }

    #[test]
    fn handles_stay_on_the_screen() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let frame = Frame::new(&SCREEN, scale, &SCREEN);
            assert!(frame.marks.iter().all(|m| m.intersect(&SCREEN) == *m));
            let corner = frame.hit(SCREEN.right() - 1, SCREEN.bottom() - 1);
            assert_eq!(corner, Some(Grab::Resize(Edges { right: true, bottom: true, ..NO_EDGE })));
        }
    }

    #[test]
    fn the_bar_goes_below_then_above_then_inside() {
        let monitor = PixelRect::new(0, 0, 1920, 1080);
        let place = |area| place_bar(&area, (500, 80), 12, &monitor);
        assert_eq!(place(PixelRect::new(700, 100, 600, 400)), (800, 512));
        assert_eq!(place(PixelRect::new(700, 600, 600, 450)), (800, 508));
        assert_eq!(place(monitor), (1420, 988));
        assert_eq!(place(PixelRect::new(0, 100, 64, 64)), (0, 176));
        assert_eq!(keep_inside(PixelRect::new(1900, -20, 500, 80), &monitor), PixelRect::new(1420, 0, 500, 80));
    }

    #[test]
    fn the_size_label_stays_visible() {
        let monitor = PixelRect::new(0, 0, 1920, 1080);
        let place = |area| place_label(&area, (100, 26), 8, &monitor);
        assert_eq!(place(PixelRect::new(50, 100, 600, 400)), PixelRect::new(50, 66, 100, 26));
        assert_eq!(place(monitor), PixelRect::new(8, 8, 100, 26));
        assert_eq!(place(PixelRect::new(1850, 100, 70, 70)).x, 1820);
    }
}
