use std::time::{Duration, Instant};

/// Unified 4px / 8px Fluent Design spacing scale.
pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;
pub const SPACE_5: f32 = 20.0;
pub const SPACE_6: f32 = 24.0;

pub const RADIUS_SM: f32 = 8.0;
pub const RADIUS_MD: f32 = 12.0;
pub const RADIUS_LG: f32 = 16.0;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn inset(self, pad: f32) -> Self {
        Self {
            x: self.x + pad,
            y: self.y + pad,
            w: (self.w - 2.0 * pad).max(0.0),
            h: (self.h - 2.0 * pad).max(0.0),
        }
    }

    pub fn inset_xy(self, pad_x: f32, pad_y: f32) -> Self {
        Self {
            x: self.x + pad_x,
            y: self.y + pad_y,
            w: (self.w - 2.0 * pad_x).max(0.0),
            h: (self.h - 2.0 * pad_y).max(0.0),
        }
    }

    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
}

/// Lightweight 120-220ms cubic ease-out transition tween that cleanly deactivates when finished
/// so the UI returns to 0 FPS event-driven idle mode.
#[derive(Debug, Clone, Copy)]
pub struct Tween {
    from: f32,
    to: f32,
    started: Instant,
    duration: Duration,
    active: bool,
}

impl Tween {
    pub fn settled(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            started: Instant::now(),
            duration: Duration::from_millis(160),
            active: false,
        }
    }

    pub fn animate_to(&mut self, target: f32, duration_ms: u64, reduced_motion: bool) {
        if (self.to - target).abs() < 1e-4 {
            return;
        }
        if reduced_motion || duration_ms == 0 {
            self.from = target;
            self.to = target;
            self.active = false;
            return;
        }
        self.from = self.value();
        self.to = target;
        self.started = Instant::now();
        self.duration = Duration::from_millis(duration_ms);
        self.active = true;
    }

    pub fn is_active(&self) -> bool {
        self.active && self.started.elapsed() < self.duration
    }

    pub fn value(&mut self) -> f32 {
        if !self.active {
            return self.to;
        }
        let elapsed = self.started.elapsed().as_secs_f32();
        let dur = self.duration.as_secs_f32().max(0.001);
        if elapsed >= dur {
            self.active = false;
            self.from = self.to;
            return self.to;
        }
        let t = elapsed / dur;
        // Cubic ease-out
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * eased
    }
}
