use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MouseEffect {
    #[default]
    Colors,
    Lens,
    None,
}

impl MouseEffect {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "lens" => Self::Lens,
            "none" | "off" => Self::None,
            _ => Self::Colors,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Colors => "Colors",
            Self::Lens => "Lens",
            Self::None => "None",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Colors => Self::Lens,
            Self::Lens => Self::None,
            Self::None => Self::Colors,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickKind {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy)]
struct ClickEvent {
    x: f32,
    y: f32,
    kind: ClickKind,
    time_ms: f64,
}

/// Renders live mouse pointer demonstration effects onto captured BGRA frames:
/// - `Colors`: yellow halo + red/blue press tint + 500ms expanding click rings
/// - `Lens`: 1.8x circular bilinear magnifier enlarging clicked spot with smooth 250ms ease
pub struct PointerEffects {
    effect: MouseEffect,
    clicks: Vec<ClickEvent>,
    active_lens: Option<ClickEvent>,
}

impl PointerEffects {
    const RING_DURATION_MS: f64 = 500.0;
    const LENS_GROW_MS: f64 = 250.0;
    const LENS_HOLD_MS: f64 = 1200.0;

    pub fn new(effect: MouseEffect) -> Self {
        Self {
            effect,
            clicks: Vec::new(),
            active_lens: None,
        }
    }

    pub fn set_effect(&mut self, effect: MouseEffect) {
        self.effect = effect;
        if effect != MouseEffect::Lens {
            self.active_lens = None;
        }
    }

    pub fn record_click(&mut self, x: f32, y: f32, kind: ClickKind, now: Duration) {
        let t = now.as_secs_f64() * 1000.0;
        let ev = ClickEvent {
            x,
            y,
            kind,
            time_ms: t,
        };
        self.clicks.push(ev);
        if self.effect == MouseEffect::Lens {
            self.active_lens = Some(ev);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &mut self,
        bgra: &mut [u8],
        w: u32,
        h: u32,
        cursor_x: f32,
        cursor_y: f32,
        held: Option<ClickKind>,
        now: Duration,
        scale: f32,
    ) {
        let t = now.as_secs_f64() * 1000.0;
        self.clicks
            .retain(|c| t - c.time_ms < Self::RING_DURATION_MS);

        match self.effect {
            MouseEffect::None => {}
            MouseEffect::Colors => {
                // Halo around cursor
                let (r, g, b, alpha) = match held {
                    Some(ClickKind::Left) => (0xF5, 0x22, 0x2D, 0.45f32),
                    Some(ClickKind::Right) => (0x1A, 0x82, 0xFF, 0.45f32),
                    None => (0xFF, 0xD6, 0x00, 0.35f32),
                };
                blend_filled_circle(bgra, w, h, cursor_x, cursor_y, 24.0 * scale, r, g, b, alpha);

                // Expanding click rings
                for c in &self.clicks {
                    let frac = ((t - c.time_ms) / Self::RING_DURATION_MS).clamp(0.0, 1.0) as f32;
                    let eased = 1.0 - (1.0 - frac).powi(2);
                    let radius = (12.0 + 30.0 * eased) * scale;
                    let ring_alpha = (1.0 - eased) * 0.85;
                    let (cr, cg, cb) = match c.kind {
                        ClickKind::Left => (0xF5, 0x22, 0x2D),
                        ClickKind::Right => (0x1A, 0x82, 0xFF),
                    };
                    blend_ring(
                        bgra,
                        w,
                        h,
                        c.x,
                        c.y,
                        radius,
                        4.0 * scale,
                        cr,
                        cg,
                        cb,
                        ring_alpha,
                    );
                }
            }
            MouseEffect::Lens => {
                if let Some(lens) = self.active_lens {
                    let age = t - lens.time_ms;
                    let dist = (cursor_x - lens.x).hypot(cursor_y - lens.y);
                    let total = Self::LENS_GROW_MS * 2.0 + Self::LENS_HOLD_MS;
                    if age >= total || (age > Self::LENS_GROW_MS && dist > 60.0 * scale) {
                        self.active_lens = None;
                        return;
                    }
                    let grow = if age < Self::LENS_GROW_MS {
                        (age / Self::LENS_GROW_MS) as f32
                    } else if age > Self::LENS_GROW_MS + Self::LENS_HOLD_MS {
                        ((total - age) / Self::LENS_GROW_MS) as f32
                    } else {
                        1.0
                    };
                    let max_r = (130.0 * scale).min(0.35 * w.min(h) as f32);
                    let rad = max_r * grow.clamp(0.0, 1.0);
                    if rad > 4.0 {
                        draw_magnifier_lens(bgra, w, h, lens.x, lens.y, rad, 1.8);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blend_filled_circle(
    bgra: &mut [u8],
    w: u32,
    h: u32,
    cx: f32,
    cy: f32,
    radius: f32,
    r: u8,
    g: u8,
    b: u8,
    alpha: f32,
) {
    let x0 = (cx - radius).floor().max(0.0) as i32;
    let x1 = (cx + radius).ceil().min(w as f32) as i32;
    let y0 = (cy - radius).floor().max(0.0) as i32;
    let y1 = (cy + radius).ceil().min(h as f32) as i32;
    let r2 = radius * radius;
    let stride = (w * 4) as usize;
    let inv = 1.0 - alpha;
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            if dx * dx + dy * dy <= r2 {
                let off = y as usize * stride + x as usize * 4;
                bgra[off] = (b as f32 * alpha + bgra[off] as f32 * inv) as u8;
                bgra[off + 1] = (g as f32 * alpha + bgra[off + 1] as f32 * inv) as u8;
                bgra[off + 2] = (r as f32 * alpha + bgra[off + 2] as f32 * inv) as u8;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blend_ring(
    bgra: &mut [u8],
    w: u32,
    h: u32,
    cx: f32,
    cy: f32,
    radius: f32,
    width: f32,
    r: u8,
    g: u8,
    b: u8,
    alpha: f32,
) {
    let outer = radius + width * 0.5;
    let inner = (radius - width * 0.5).max(0.0);
    let x0 = (cx - outer).floor().max(0.0) as i32;
    let x1 = (cx + outer).ceil().min(w as f32) as i32;
    let y0 = (cy - outer).floor().max(0.0) as i32;
    let y1 = (cy + outer).ceil().min(h as f32) as i32;
    let o2 = outer * outer;
    let i2 = inner * inner;
    let stride = (w * 4) as usize;
    let inv = 1.0 - alpha;
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let d2 = dx * dx + dy * dy;
            if d2 <= o2 && d2 >= i2 {
                let off = y as usize * stride + x as usize * 4;
                bgra[off] = (b as f32 * alpha + bgra[off] as f32 * inv) as u8;
                bgra[off + 1] = (g as f32 * alpha + bgra[off + 1] as f32 * inv) as u8;
                bgra[off + 2] = (r as f32 * alpha + bgra[off + 2] as f32 * inv) as u8;
            }
        }
    }
}

fn draw_magnifier_lens(bgra: &mut [u8], w: u32, h: u32, cx: f32, cy: f32, radius: f32, zoom: f32) {
    let x0 = (cx - radius - 2.0).floor().max(0.0) as i32;
    let x1 = (cx + radius + 2.0).ceil().min(w as f32) as i32;
    let y0 = (cy - radius - 2.0).floor().max(0.0) as i32;
    let y1 = (cy + radius + 2.0).ceil().min(h as f32) as i32;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let bw = (x1 - x0) as usize;
    let bh = (y1 - y0) as usize;
    let stride = (w * 4) as usize;
    let mut snap = vec![0u8; bw * bh * 4];
    for ly in 0..bh {
        let src_off = (y0 as usize + ly) * stride + x0 as usize * 4;
        snap[ly * bw * 4..(ly + 1) * bw * 4].copy_from_slice(&bgra[src_off..src_off + bw * 4]);
    }

    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let dist = dx.hypot(dy);
            let dst_off = y as usize * stride + x as usize * 4;
            if dist <= radius {
                let sx = (cx + dx / zoom).clamp(x0 as f32, (x1 - 1) as f32) - x0 as f32;
                let sy = (cy + dy / zoom).clamp(y0 as f32, (y1 - 1) as f32) - y0 as f32;
                let ix = (sx as usize).min(bw - 1);
                let iy = (sy as usize).min(bh - 1);
                let s_off = (iy * bw + ix) * 4;
                bgra[dst_off..dst_off + 4].copy_from_slice(&snap[s_off..s_off + 4]);
            } else if dist <= radius + 2.0 {
                // Crisp subtle white/dark rim
                bgra[dst_off] = 240;
                bgra[dst_off + 1] = 240;
                bgra[dst_off + 2] = 240;
            }
        }
    }
}
