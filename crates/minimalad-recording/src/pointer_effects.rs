//! Makes the mouse easy to follow in a video. Decides what to draw; the shader `overlay` draws it.
//! Coordinates are pixels of the picture.

use std::time::Duration;

use crate::geometry::PixelRect;

/// How a video highlights the mouse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum MouseEffect {
    /// A halo around the pointer that changes color while a button is held, and a growing ring for every click.
    #[default]
    Colors,
    /// A lens without colors that enlarges the clicked place for a moment.
    Lens,
    None,
}

impl MouseEffect {
    pub(crate) fn from_index(index: u8) -> Self {
        match index {
            0 => Self::Colors,
            1 => Self::Lens,
            _ => Self::None,
        }
    }

    /// The effect after this one when the user clicks the button for it.
    pub fn next(self) -> Self {
        match self {
            Self::Colors => Self::Lens,
            Self::Lens => Self::None,
            Self::None => Self::Colors,
        }
    }
}

pub const RING_TIME: Duration = Duration::from_millis(500);
/// From the click until the lens starts to shrink.
pub const LENS_TIME: Duration = Duration::from_millis(1200);
pub const LENS_GROW_TIME: Duration = Duration::from_millis(250);

// 0xRRGGBB.
pub const HALO_COLOR: u32 = 0xFFD600;
pub const LEFT_COLOR: u32 = 0xF5222D;
pub const RIGHT_COLOR: u32 = 0x1A82FF;

/// Has to match the shader. Nobody clicks so often within `RING_TIME`; the oldest ring would be left out.
pub(crate) const MAX_RINGS: usize = 18;

const HALO_RADIUS: f64 = 24.0;
const HALO_OPACITY: f64 = 0.35;
const HELD_OPACITY: f64 = 0.45;
const RING_START: f64 = 12.0;
const RING_END: f64 = 42.0;
const RING_WIDTH: f64 = 4.0;

const LENS_RADIUS: f64 = 130.0;
const LENS_ZOOM: f64 = 1.8;
/// Large enough for a double click with a shaky hand, but the lens is gone when the pointer reaches the next target.
const LENS_LEAVE_DISTANCE: f64 = 60.0;

/// A smooth ring; an inner radius of 0 gives a disc.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ring {
    pub x: i32,
    pub y: i32,
    pub inner: f64,
    pub outer: f64,
    pub color: u32,
    pub opacity: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Lens {
    pub x: i32,
    pub y: i32,
    pub radius: f64,
    pub zoom: f64,
}

/// What to draw over one picture: the lens first, then the rings in their order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Highlights {
    pub lens: Option<Lens>,
    pub rings: Vec<Ring>,
}

impl Highlights {
    /// The part of the picture that changes.
    pub fn bounds(&self) -> PixelRect {
        let around = |x: i32, y: i32, radius: f64| {
            let reach = radius.ceil() as i32 + 1;
            PixelRect::new(x - reach, y - reach, 2 * reach + 1, 2 * reach + 1)
        };
        let lens = self.lens.map_or(PixelRect::default(), |l| around(l.x, l.y, l.radius));
        self.rings.iter().fold(lens, |all, r| all.union(&around(r.x, r.y, r.outer)))
    }
}

pub(crate) struct PointerEffects {
    scale: f64,
    effect: MouseEffect,
    lens_click: Option<(i32, i32, Duration)>,
    lens_center: (i32, i32),
    /// From 0 (no lens) to 1 (full size).
    lens_size: f64,
    last_draw: Duration,
    clicks: Vec<(i32, i32, u32, Duration)>,
}

impl PointerEffects {
    pub fn new(scale: f64) -> Self {
        Self {
            scale,
            effect: MouseEffect::Colors,
            lens_click: None,
            lens_center: (0, 0),
            lens_size: 0.0,
            last_draw: Duration::ZERO,
            clicks: Vec::new(),
        }
    }

    pub fn set_effect(&mut self, effect: MouseEffect) {
        if effect != self.effect {
            self.effect = effect;
            self.clicks.clear();
            self.lens_click = None;
            self.lens_size = 0.0;
        }
    }

    pub fn click(&mut self, x: i32, y: i32, right: bool, now: Duration) {
        match self.effect {
            MouseEffect::Colors => {
                if self.clicks.len() + 1 >= MAX_RINGS {
                    self.clicks.remove(0);
                }
                self.clicks.push((x, y, if right { RIGHT_COLOR } else { LEFT_COLOR }, now));
            }
            MouseEffect::Lens => {
                self.lens_click = Some((x, y, now));
                self.lens_center = (x, y);
            }
            MouseEffect::None => {}
        }
    }

    /// Fills `out` for a picture of the given size. `pointer` is `None` while the pointer is hidden, and `held` is the
    /// color of the button that is held down.
    pub fn draw(
        &mut self,
        out: &mut Highlights,
        (width, height): (i32, i32),
        pointer: Option<(i32, i32)>,
        held: Option<u32>,
        now: Duration,
    ) {
        out.lens = None;
        out.rings.clear();
        match self.effect {
            MouseEffect::Lens => {
                self.update_lens(pointer, now);
                self.draw_lens(out, width, height);
            }
            MouseEffect::Colors => {
                if let Some((x, y)) = pointer {
                    let opacity = if held.is_some() { HELD_OPACITY } else { HALO_OPACITY };
                    let color = held.unwrap_or(HALO_COLOR);
                    out.rings.push(Ring { x, y, inner: 0.0, outer: HALO_RADIUS * self.scale, color, opacity });
                }
                self.clicks.retain(|c| now.saturating_sub(c.3) < RING_TIME);
                for &(x, y, color, start) in &self.clicks {
                    let part = now.saturating_sub(start).as_secs_f64() / RING_TIME.as_secs_f64();
                    // Fast at first, then slowing down.
                    let outer =
                        (RING_START + (RING_END - RING_START) * (1.0 - (1.0 - part) * (1.0 - part))) * self.scale;
                    let inner = outer - RING_WIDTH * self.scale;
                    out.rings.push(Ring { x, y, inner, outer, color, opacity: 1.0 - part * part });
                }
            }
            MouseEffect::None => {}
        }
    }

    fn update_lens(&mut self, pointer: Option<(i32, i32)>, now: Duration) {
        if let Some(p) = pointer {
            // The place under the pointer is the one that does not shift, so the pointer always shows what it really points at.
            self.lens_center = p;
        }
        if let Some((x, y, time)) = self.lens_click {
            let (dx, dy) = (f64::from(self.lens_center.0 - x), f64::from(self.lens_center.1 - y));
            if now.saturating_sub(time) >= LENS_TIME || dx.hypot(dy) > LENS_LEAVE_DISTANCE * self.scale {
                self.lens_click = None;
            }
        }
        // Continues from the current size, so that several clicks in a row do not make the lens jump.
        let change = now.saturating_sub(self.last_draw).as_secs_f64() / LENS_GROW_TIME.as_secs_f64();
        self.lens_size = (self.lens_size + if self.lens_click.is_none() { -change } else { change }).clamp(0.0, 1.0);
        self.last_draw = now;
    }

    fn draw_lens(&self, out: &mut Highlights, width: i32, height: i32) {
        let (x, y) = self.lens_center;
        if self.lens_size <= 0.0 || x < 0 || y < 0 || x >= width || y >= height {
            return;
        }
        // Slow at both ends.
        let size = self.lens_size * self.lens_size * (3.0 - 2.0 * self.lens_size);
        let zoom = 1.0 + (LENS_ZOOM - 1.0) * size;
        let radius = (LENS_RADIUS * self.scale).min(0.35 * f64::from(width.min(height))) * (0.6 + 0.4 * size);
        out.lens = Some(Lens { x, y, radius, zoom });
        // A white rim with a dark line around it is visible on every background.
        let s = self.scale;
        out.rings.push(Ring {
            x,
            y,
            inner: radius - 1.5 * s,
            outer: radius + 3.0 * s,
            color: 0x000000,
            opacity: 0.45 * size,
        });
        out.rings.push(Ring { x, y, inner: radius - 2.0 * s, outer: radius + 1.5 * s, color: 0xFFFFFF, opacity: size });
    }
}
